use crate::common::TestVault;
use obsidian_mcp::config::VaultDescriptor;
use obsidian_mcp::index::VaultEngine;
use obsidian_mcp::index::bloom::{BlockedTrigramBloom, extract_trigram_query_for_regex};
use obsidian_mcp::index::cache::vault_cache_dir;
use obsidian_mcp::index::graph::DocKind;
use obsidian_mcp::index::hybrid::{SearchFilters, SearchMode, SearchRequest};
use obsidian_mcp::index::vector::{DeterministicTestEmbedder, Embedder, VectorSlab};
use obsidian_mcp::parsers::canvas::{CanvasNodeType, CanvasOp, apply_canvas_ops};
use obsidian_mcp::parsers::excalidraw::{
    ExcalidrawEdgeSpec, ExcalidrawNodeSpec, create_excalidraw_md,
};
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::TempDir;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_1000_note_vault_merkle_bloom_simd_rrf_excalidraw_and_cache() {
    let mut vault = TestVault::new();

    // 1. Build 1,000 synthetic Markdown notes + multi-hop graph + Excalidraw + Canvas
    for i in 0..1000 {
        let folder = match i % 5 {
            0 => "Engineering",
            1 => "Product",
            2 => "Research",
            3 => "Operations",
            _ => "Journal",
        };
        let topic = match i % 4 {
            0 => "distributed consensus raft quorum replication",
            1 => "frontend rendering canvas viewport latency",
            2 => "billing invoices ledger reconciliation",
            _ => "observability metrics tracing alerts",
        };
        let content = format!(
            "---\ntags:\n  - {folder}\n  - batch-{}\n---\n# Note {i:04}\nTopic summary: {topic}.\n\n## Details\nFiller paragraph number {i} covering routine daily work.\n",
            i % 10
        );
        vault = vault.write_file(&format!("{folder}/Note_{i:04}.md"), &content);
    }

    // Add a multi-paragraph note for chunk-level Merkle diff testing
    let long_note = "\
# Multi Section Spec

## Paragraph One
Introduction to local-first security boundaries and zero-copy caching.

## Paragraph Two
Detailed discussion of quantum_photon_flux_calibration and telemetry pipelines.

## Paragraph Three
Closing checklist for production rollout and rollback procedures.
";
    vault = vault.write_file("Engineering/LongSpec.md", long_note);

    // Add a multi-hop graph cluster + needle for Bloom/PPR testing
    vault = vault
        .write_file(
            "Engineering/AuthGateway.md",
            "---\ntags:\n  - security\n  - auth\n---\n# Auth Gateway\nRoutes incoming JWT tokens to [[TokenValidator]] and logs audit events.\n",
        )
        .write_file(
            "Engineering/TokenValidator.md",
            "---\ntags:\n  - security\n---\n# Token Validator\nVerifies Ed25519 signatures and delegates session revocation to [[RevocationStore]].\n",
        )
        .write_file(
            "Engineering/RevocationStore.md",
            "# Revocation Store\nStores revoked jti claims in Redis with ZEROTRUST_NEEDLE_MARKER_991.\n",
        );

    // Add an Excalidraw diagram referencing AuthGateway
    let excalidraw = create_excalidraw_md(
        "Auth Diagram",
        &[
            ExcalidrawNodeSpec {
                id: Some("edge_proxy".into()),
                kind: "rectangle".into(),
                label: "Edge Proxy".into(),
                frame: Some("Authentication Mesh".into()),
                link: Some("[[AuthGateway]]".into()),
                color: None,
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("signer".into()),
                kind: "diamond".into(),
                label: "Token Signer".into(),
                frame: Some("Authentication Mesh".into()),
                link: None,
                color: None,
                ..Default::default()
            },
        ],
        &[ExcalidrawEdgeSpec {
            from: "edge_proxy".into(),
            to: "signer".into(),
            label: Some("mTLS handshake".into()),
            bidirectional: Some(false),
        }],
        &["Authentication Mesh".into()],
        Some("Visual architecture of the JWT edge proxy and mTLS token signer."),
        true,
    )
    .unwrap();
    vault = vault.write_file("Diagrams/AuthMesh.excalidraw.md", &excalidraw);

    // Add a Canvas referencing LongSpec
    let canvas = apply_canvas_ops(
        None,
        &[
            CanvasOp::Create,
            CanvasOp::AddNode {
                id: Some("c1".into()),
                kind: CanvasNodeType::File,
                text_or_file_or_url: "Engineering/LongSpec.md".into(),
                label: None,
                color: None,
                group: None,
                subpath: None,
                x: None,
                y: None,
                width: None,
                height: None,
            },
        ],
    )
    .unwrap();
    vault = vault.write_file("Boards/Roadmap.canvas", &canvas);

    let cache_root = TempDir::new().unwrap();
    let desc = VaultDescriptor {
        id: "e2e-1000".into(),
        name: "TestVault".into(),
        path: vault.root_path().to_path_buf(),
        ts: 1,
        open: true,
    };
    let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());

    // Cold open + cache persistence
    let engine = VaultEngine::open(
        &desc,
        false,
        false,
        Some(cache_root.path()),
        Arc::clone(&embedder),
        true,
    )
    .unwrap();

    let stats = engine.stats();
    assert_eq!(stats.note_count, 1004);
    assert_eq!(stats.excalidraw_count, 1);
    assert_eq!(stats.canvas_count, 1);
    assert!(stats.semantic_enabled);
    assert!(stats.vector_count >= stats.chunk_count);

    let initial_hash = engine.vault_hash();
    assert_eq!(initial_hash.len(), 64);

    // Verify split cache files & permissions (0600 on Unix)
    let vcache = vault_cache_dir(cache_root.path(), engine.jail().canonical_root());
    let docs_bin = vcache.join("docs.bin");
    let merkle_bin = vcache.join("merkle.bin");
    let vectors_bin = vcache.join(obsidian_mcp::index::cache::vectors_cache_filename(
        embedder.model_id(),
    ));
    assert!(docs_bin.exists());
    assert!(merkle_bin.exists());
    assert!(vectors_bin.exists());
    #[cfg(unix)]
    {
        for p in [&docs_bin, &merkle_bin, &vectors_bin] {
            let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    // Warm reload hits 100% cache (0 reparsed files, 0 reembedded chunks)
    drop(engine);
    let warm_engine = VaultEngine::open(
        &desc,
        false,
        false,
        Some(cache_root.path()),
        Arc::clone(&embedder),
        true,
    )
    .unwrap();
    let warm_stats = warm_engine.last_refresh_stats();
    assert_eq!(warm_stats.reparsed_files, 0);
    assert_eq!(warm_stats.reembedded_chunks, 0);
    assert_eq!(warm_stats.reused_files, 1006);
    assert_eq!(warm_engine.vault_hash(), initial_hash);

    // 2. Single-paragraph edit invalidates ONLY 1 chunk hash!
    let edited_long = long_note.replace(
        "Closing checklist for production rollout and rollback procedures.",
        "Closing checklist with canary promotion and automated rollback.",
    );
    warm_engine
        .jail()
        .write_atomic("Engineering/LongSpec.md", &edited_long, false, None)
        .unwrap();
    warm_engine.refresh().unwrap();

    let edit_stats = warm_engine.last_refresh_stats();
    assert_eq!(edit_stats.reparsed_files, 1);
    assert_eq!(edit_stats.reembedded_chunks, 1);

    // 3. Merkle diff(since_hash) detects modified + added + deleted files accurately
    warm_engine
        .jail()
        .write_atomic(
            "Engineering/NewAdded.md",
            "# Brand New\nAdded after snapshot.\n",
            true,
            None,
        )
        .unwrap();
    warm_engine
        .jail()
        .soft_delete("Journal/Note_0004.md", None)
        .unwrap();
    warm_engine.refresh().unwrap();

    let diff = warm_engine.diff_since(Some(&initial_hash[..12])).unwrap();
    assert_eq!(diff.added_files, vec!["Engineering/NewAdded.md"]);
    assert_eq!(diff.deleted_files, vec!["Journal/Note_0004.md"]);
    assert_eq!(diff.modified_files.len(), 1);
    assert_eq!(diff.modified_files[0].rel_path, "Engineering/LongSpec.md");
    assert_eq!(diff.modified_files[0].changed_chunks, 1);

    // 4. Bloom + HIR regex pruning: 0 false negatives & >90% prune rate across 1,000+ notes!
    let regex_pattern = r"ZEROTRUST_NEEDLE_[A-Z]+_991";
    let regex_res = warm_engine
        .search(&SearchRequest {
            query: regex_pattern.into(),
            mode: SearchMode::Regex,
            filters: SearchFilters::default(),
            limit: 10,
            cursor: None,
            max_matches_per_file: 3,
            include_snippets: true,
        })
        .unwrap();
    assert_eq!(regex_res.hits.len(), 1);
    assert_eq!(regex_res.hits[0].rel_path, "Engineering/RevocationStore.md");
    assert!(
        regex_res.pruned_by_bloom >= 950,
        "expected >950 notes pruned by Bloom, got {}",
        regex_res.pruned_by_bloom
    );

    // Also cross-check HIR trigram query directly against brute-force regex over synthetic docs
    let tq = extract_trigram_query_for_regex(regex_pattern).unwrap();
    let re = Regex::new(regex_pattern).unwrap();
    let sample_texts = [
        "No needle here at all",
        "Contains ZEROTRUST_NEEDLE_MARKER_991 inside",
        "Another unrelated engineering document",
    ];
    for txt in sample_texts {
        let bloom = BlockedTrigramBloom::build_from_text(txt);
        if re.is_match(txt) {
            assert!(tq.matches(&bloom), "false negative on matching text!");
        }
    }

    // 5. 3-Way Hybrid RRF retrieves prose notes, multi-hop graph neighbors, AND Excalidraw diagrams
    let hybrid_res = warm_engine
        .search(&SearchRequest {
            query: "JWT edge proxy mTLS token signer".into(),
            mode: SearchMode::Hybrid,
            filters: SearchFilters::default(),
            limit: 10,
            cursor: None,
            max_matches_per_file: 3,
            include_snippets: true,
        })
        .unwrap();
    assert!(hybrid_res.used_semantic);
    let hit_paths: Vec<&str> = hybrid_res
        .hits
        .iter()
        .map(|h| h.rel_path.as_str())
        .collect();
    assert!(
        hit_paths.contains(&"Diagrams/AuthMesh.excalidraw.md"),
        "expected Excalidraw diagram in hybrid results, got {hit_paths:?}"
    );
    assert!(
        hit_paths.contains(&"Engineering/AuthGateway.md"),
        "expected AuthGateway in hybrid results, got {hit_paths:?}"
    );

    // Excalidraw links participate in the vault graph!
    let gw_backlinks = warm_engine.backlinks("Engineering/AuthGateway.md").unwrap();
    assert!(
        gw_backlinks
            .iter()
            .any(|b| b.source_path == "Diagrams/AuthMesh.excalidraw.md"
                && b.source_kind == DocKind::Excalidraw),
        "expected Excalidraw backlink to AuthGateway, got {gw_backlinks:?}"
    );

    // Shortest path across markdown + excalidraw graph
    let sp = warm_engine
        .shortest_path(
            "Diagrams/AuthMesh.excalidraw.md",
            "Engineering/RevocationStore.md",
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        sp,
        vec![
            "Diagrams/AuthMesh.excalidraw.md",
            "Engineering/AuthGateway.md",
            "Engineering/TokenValidator.md",
            "Engineering/RevocationStore.md"
        ]
    );

    // 6. Corrupted cache file triggers safe automatic rebuild without panic
    drop(warm_engine);
    std::fs::write(&docs_bin, b"CORRUPTED_GARBAGE_PAYLOAD_12345").unwrap();
    let recovered = VaultEngine::open(
        &desc,
        false,
        false,
        Some(cache_root.path()),
        Arc::clone(&embedder),
        true,
    )
    .unwrap();
    assert_eq!(recovered.stats().note_count, 1004);
    assert!(recovered.last_refresh_stats().reparsed_files >= 1004);

    // Verify tag + frontmatter filtering on search
    let mut fm_filter: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    fm_filter.insert("tags".into(), serde_json::json!("security"));
    let filtered = recovered
        .search(&SearchRequest {
            query: "".into(),
            mode: SearchMode::Bm25,
            filters: SearchFilters {
                folder: Some("Engineering".into()),
                tags: vec!["security".into()],
                frontmatter: fm_filter,
                doc_type: Some(DocKind::Markdown),
                tasks: None,
                modified_after: None,
                modified_before: None,
            },
            limit: 10,
            cursor: None,
            max_matches_per_file: 2,
            include_snippets: true,
        })
        .unwrap();
    assert_eq!(filtered.hits.len(), 2);
}

#[test]
fn e2e_simd_i8_top_k_recall_vs_f32_brute_force() {
    let embedder = DeterministicTestEmbedder::default();
    let mut slab = VectorSlab::new(embedder.model_id(), embedder.dim());
    let mut raw_vecs = Vec::new();

    let corpus: Vec<String> = (0..250)
        .map(|i| {
            format!(
                "document {i} about {} and {}",
                if i % 7 == 0 {
                    "cryptographic merkle integrity"
                } else {
                    "daily journal notes"
                },
                if i % 11 == 0 {
                    "excalidraw architecture diagrams"
                } else {
                    "routine tasks"
                }
            )
        })
        .collect();

    let embs = embedder.embed_batch(&corpus).unwrap();
    for (i, vec) in embs.iter().enumerate() {
        let mut h = [0u8; 32];
        h[0..8].copy_from_slice(&(i as u64).to_le_bytes());
        slab.push_f32(vec, h).unwrap();
        raw_vecs.push(vec.clone());
    }

    let q = embedder
        .embed_query("cryptographic merkle integrity excalidraw")
        .unwrap();

    // f32 brute-force ground truth top 10
    let mut exact_scores: Vec<(u32, f32)> = raw_vecs
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let dot: f32 = v.iter().zip(q.iter()).map(|(a, b)| a * b).sum();
            (i as u32, dot)
        })
        .collect();
    exact_scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let gt: std::collections::HashSet<u32> = exact_scores.iter().take(10).map(|x| x.0).collect();

    let simd_hits = slab.search(&q, None, 10);
    let simd_set: std::collections::HashSet<u32> = simd_hits.iter().map(|x| x.0).collect();
    let overlap = gt.intersection(&simd_set).count();
    assert!(
        overlap >= 9,
        "expected >= 90% top-10 recall for SIMD i8 vs f32, got {overlap}/10"
    );
}
