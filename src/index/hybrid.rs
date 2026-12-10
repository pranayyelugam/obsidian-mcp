#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use regex::RegexBuilder;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};
use crate::index::bloom::{
    BlockedTrigramBloom, TrigramQuery, extract_trigram_query_for_exact,
    extract_trigram_query_for_regex,
};
use crate::index::bm25::{Bm25Index, tokenize_text};
use crate::index::graph::{DocKind, VaultGraph};
use crate::index::vector::{Embedder, VectorSlab};
use crate::parsers::markdown::{BlockRefInfo, HeadingInfo, TaskItem};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const HYBRID_CANDIDATES: usize = 120;
const PPR_SEED_DOCS: usize = 20;
const PPR_ITERATIONS: usize = 8;
const PPR_ALPHA: f32 = 0.85;
const RRF_K: f32 = 60.0;
const W_BM25: f32 = 1.0;
const W_VEC: f32 = 0.75;
const W_GRAPH: f32 = 0.35;
const MIN_HYBRID_VEC_COSINE: f32 = 0.30;
const MIN_SEMANTIC_COSINE: f32 = 0.05;
const MAX_SNIPPET_CHARS: usize = 240;
const CURSOR_PREFIX: &str = "v1.";
const VAULT_HASH_FP_LEN: usize = 12;

/// Supported vault search modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchMode {
    Hybrid,
    Bm25,
    Semantic,
    Exact,
    Regex,
}

/// Filter on Markdown task completion state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskFilter {
    Open,
    Completed,
}

/// Structured metadata and path filters applied before/during search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilters {
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub frontmatter: BTreeMap<String, serde_json::Value>,
    pub doc_type: Option<DocKind>,
    pub tasks: Option<TaskFilter>,
    pub modified_after: Option<i128>,
    pub modified_before: Option<i128>,
}

/// Search request executed against the vault index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub query: String,
    pub mode: SearchMode,
    pub filters: SearchFilters,
    pub limit: usize,
    pub cursor: Option<String>,
    pub max_matches_per_file: usize,
    pub include_snippets: bool,
}

/// Calibrated confidence level for a [`SearchHit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchConfidence {
    High,
    Medium,
    Low,
}

/// Per-modality ranking and score signals explaining a [`SearchHit`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchSignals {
    pub bm25_rank: Option<usize>,
    pub bm25_score: Option<f32>,
    pub semantic_rank: Option<usize>,
    pub semantic_cosine: Option<f32>,
    pub graph_rank: Option<usize>,
}

/// Single ranked document hit returned by [`execute_search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub rel_path: String,
    pub doc_kind: DocKind,
    pub title: String,
    pub score: f32,
    pub confidence: SearchConfidence,
    pub signals: SearchSignals,
    pub heading_path: String,
    pub snippet: String,
    pub tags: Vec<String>,
    pub matched_lines: Vec<usize>,
}

/// Paginated search response returned by [`execute_search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    pub total_candidates: usize,
    pub next_cursor: Option<String>,
    pub pruned_by_bloom: usize,
    pub used_semantic: bool,
    pub vault_hash: String,
}

/// Indexed chunk record stored in memory for search and snippet extraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedChunkRecord {
    pub chunk_id: u32,
    pub doc_id: u32,
    pub heading_path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub raw_text: String,
    pub contextual_text: String,
}

/// Indexed document metadata and Bloom filter stored in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedDocRecord {
    pub doc_id: u32,
    pub rel_path: String,
    pub kind: DocKind,
    pub title: String,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub frontmatter: Option<serde_json::Map<String, serde_json::Value>>,
    pub tasks: Vec<TaskItem>,
    pub headings: Vec<HeadingInfo>,
    pub blocks: Vec<BlockRefInfo>,
    pub size: u64,
    pub mtime_ns: i128,
    pub content_hash: String,
    pub bloom: BlockedTrigramBloom,
    pub chunk_start: usize,
    pub chunk_end: usize,
}

#[derive(Serialize, Deserialize)]
struct OpaqueCursorPayload {
    o: usize,
    q: String,
    v: String,
}

fn vault_hash_prefix(vault_hash: &str) -> &str {
    let end = floor_char_boundary(vault_hash, vault_hash.len().min(VAULT_HASH_FP_LEN));
    &vault_hash[..end]
}

fn hash_str_field(hasher: &mut blake3::Hasher, s: &str) {
    hasher.update(&(s.len() as u64).to_le_bytes());
    hasher.update(s.as_bytes());
}

/// Computes a deterministic 16-hex-char BLAKE3 fingerprint binding pagination cursors
/// to the search query, mode, and canonical filter specification.
pub fn compute_search_scope_fp(query: &str, mode: SearchMode, filters: &SearchFilters) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"obsidian-mcp:search-scope:v1");

    let mode_str = match mode {
        SearchMode::Hybrid => "hybrid",
        SearchMode::Bm25 => "bm25",
        SearchMode::Semantic => "semantic",
        SearchMode::Exact => "exact",
        SearchMode::Regex => "regex",
    };
    hash_str_field(&mut hasher, mode_str);
    hash_str_field(&mut hasher, query);

    match filters
        .folder
        .as_deref()
        .map(|f| f.trim().replace('\\', "/").trim_matches('/').to_string())
    {
        Some(folder) => {
            hasher.update(&[1]);
            hash_str_field(&mut hasher, &folder);
        }
        None => {
            hasher.update(&[0]);
        }
    }

    let mut norm_tags: Vec<String> = filters
        .tags
        .iter()
        .map(|t| t.trim().trim_start_matches('#').to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    norm_tags.sort();
    norm_tags.dedup();
    hasher.update(&(norm_tags.len() as u64).to_le_bytes());
    for tag in &norm_tags {
        hash_str_field(&mut hasher, tag);
    }

    let fm_bytes = serde_json::to_vec(&filters.frontmatter).unwrap_or_default();
    hasher.update(&(fm_bytes.len() as u64).to_le_bytes());
    hasher.update(&fm_bytes);

    let doc_type_byte = match filters.doc_type {
        None => 0_u8,
        Some(DocKind::Markdown) => 1_u8,
        Some(DocKind::Excalidraw) => 2_u8,
        Some(DocKind::Canvas) => 3_u8,
        Some(DocKind::Base) => 4_u8,
    };
    hasher.update(&[doc_type_byte]);

    let task_byte = match filters.tasks {
        None => 0_u8,
        Some(TaskFilter::Open) => 1_u8,
        Some(TaskFilter::Completed) => 2_u8,
    };
    hasher.update(&[task_byte]);

    match filters.modified_after {
        Some(after) => {
            hasher.update(&[1]);
            hasher.update(&after.to_le_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }

    match filters.modified_before {
        Some(before) => {
            hasher.update(&[1]);
            hasher.update(&before.to_le_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }

    hasher.finalize().to_hex()[..16].to_string()
}

/// Encodes an opaque, query-bound, vault-hash-bound pagination cursor.
pub fn encode_opaque_cursor(offset: usize, scope_fp: &str, vault_hash: &str) -> String {
    let payload = OpaqueCursorPayload {
        o: offset,
        q: scope_fp.to_string(),
        v: vault_hash_prefix(vault_hash).to_string(),
    };
    let json = serde_json::to_vec(&payload).unwrap_or_default();
    format!("{CURSOR_PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
}

/// Decodes and validates an opaque pagination cursor against the current query scope and vault hash.
pub fn decode_opaque_cursor(
    cursor: &str,
    expected_scope_fp: &str,
    current_vault_hash: &str,
) -> VaultResult<usize> {
    let encoded = cursor.trim().strip_prefix(CURSOR_PREFIX).ok_or_else(|| {
        VaultError::validation("invalid pagination cursor; omit cursor to restart from page 1")
    })?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
        VaultError::validation("invalid pagination cursor; omit cursor to restart from page 1")
    })?;
    let payload: OpaqueCursorPayload = serde_json::from_slice(&bytes).map_err(|_| {
        VaultError::validation("invalid pagination cursor; omit cursor to restart from page 1")
    })?;

    if payload.q != expected_scope_fp {
        return Err(VaultError::validation(
            "pagination cursor does not match the current query or filters",
        ));
    }
    if payload.v != vault_hash_prefix(current_vault_hash) {
        return Err(VaultError::conflict(
            "vault contents changed since this pagination cursor was issued",
        )
        .with_hint("Re-run the search without cursor to paginate against the latest vault state"));
    }

    Ok(payload.o)
}

/// Executes a filtered search query across the vault index using the requested [`SearchMode`].
#[allow(clippy::too_many_arguments)]
pub fn execute_search(
    req: &SearchRequest,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    bm25: &Bm25Index,
    graph: &VaultGraph,
    vector_slab: &VectorSlab,
    embedder: &dyn Embedder,
    vault_hash: &str,
) -> VaultResult<SearchResponse> {
    let limit = if req.limit == 0 {
        DEFAULT_LIMIT
    } else {
        req.limit.clamp(1, MAX_LIMIT)
    };

    let scope_fp = compute_search_scope_fp(&req.query, req.mode, &req.filters);
    let offset = match req.cursor.as_deref() {
        Some(raw) => decode_opaque_cursor(raw, &scope_fp, vault_hash)?,
        None => 0,
    };

    let has_filters = has_any_filter(&req.filters);
    let trimmed_query = req.query.trim();

    match req.mode {
        SearchMode::Bm25 | SearchMode::Hybrid => {
            if trimmed_query.is_empty() && !has_filters {
                return Err(VaultError::validation(
                    "search query must not be empty when no filters are provided",
                ));
            }
        }
        SearchMode::Semantic | SearchMode::Exact | SearchMode::Regex => {
            if req.query.is_empty()
                || (req.mode == SearchMode::Semantic && trimmed_query.is_empty())
            {
                return Err(VaultError::validation(
                    "search query must not be empty for this search mode",
                ));
            }
        }
    }

    let (allowed_docs, allowed_chunks) = build_filter_masks(docs, chunks, &req.filters);
    let allowed_chunks_opt = if has_filters {
        Some(allowed_chunks.as_slice())
    } else {
        None
    };

    let mut pruned_by_bloom = 0_usize;
    let mut used_semantic = false;

    let all_hits =
        if trimmed_query.is_empty() && matches!(req.mode, SearchMode::Bm25 | SearchMode::Hybrid) {
            execute_filter_only_listing(docs, chunks, &allowed_docs, req.include_snippets)
        } else {
            match req.mode {
                SearchMode::Bm25 => execute_bm25(
                    &req.query,
                    docs,
                    chunks,
                    bm25,
                    allowed_chunks_opt,
                    req.include_snippets,
                ),
                SearchMode::Semantic => {
                    if !embedder.is_enabled() {
                        return Err(VaultError::validation(
                            "semantic search is disabled because no embedding model is loaded",
                        ));
                    }
                    used_semantic = true;
                    execute_semantic(
                        &req.query,
                        docs,
                        chunks,
                        vector_slab,
                        embedder,
                        allowed_chunks_opt,
                        req.include_snippets,
                    )?
                }
                SearchMode::Hybrid => {
                    let (hits, sem_used) = execute_hybrid(
                        &req.query,
                        docs,
                        chunks,
                        bm25,
                        graph,
                        vector_slab,
                        embedder,
                        &allowed_docs,
                        allowed_chunks_opt,
                        req.include_snippets,
                    )?;
                    used_semantic = sem_used;
                    hits
                }
                SearchMode::Exact => {
                    let (hits, pruned) = execute_exact(
                        &req.query,
                        docs,
                        chunks,
                        &allowed_docs,
                        req.max_matches_per_file,
                        req.include_snippets,
                    );
                    pruned_by_bloom = pruned;
                    hits
                }
                SearchMode::Regex => {
                    let (hits, pruned) = execute_regex(
                        &req.query,
                        docs,
                        chunks,
                        &allowed_docs,
                        req.max_matches_per_file,
                        req.include_snippets,
                    )?;
                    pruned_by_bloom = pruned;
                    hits
                }
            }
        };

    let total_candidates = all_hits.len();
    let end = offset.saturating_add(limit).min(total_candidates);
    let hits = if offset >= total_candidates {
        Vec::new()
    } else {
        all_hits[offset..end].to_vec()
    };
    let next_cursor = if end < total_candidates {
        Some(encode_opaque_cursor(end, &scope_fp, vault_hash))
    } else {
        None
    };

    Ok(SearchResponse {
        hits,
        total_candidates,
        next_cursor,
        pruned_by_bloom,
        used_semantic,
        vault_hash: vault_hash.to_string(),
    })
}

fn has_any_filter(filters: &SearchFilters) -> bool {
    filters.folder.is_some()
        || !filters.tags.is_empty()
        || !filters.frontmatter.is_empty()
        || filters.doc_type.is_some()
        || filters.tasks.is_some()
        || filters.modified_after.is_some()
        || filters.modified_before.is_some()
}

fn build_filter_masks(
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    filters: &SearchFilters,
) -> (Vec<bool>, Vec<bool>) {
    if !has_any_filter(filters) {
        return (vec![true; docs.len()], vec![true; chunks.len()]);
    }

    let normalized_folder = filters
        .folder
        .as_deref()
        .map(|f| f.trim().replace('\\', "/").trim_matches('/').to_string());

    let normalized_tags: Vec<String> = filters
        .tags
        .iter()
        .map(|t| t.trim().trim_start_matches('#').to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut allowed_docs = vec![false; docs.len()];
    for (idx, doc) in docs.iter().enumerate() {
        let matches =
            doc_matches_filters(doc, normalized_folder.as_deref(), &normalized_tags, filters);
        allowed_docs[idx] = matches;
        if let Some(slot) = allowed_docs.get_mut(doc.doc_id as usize) {
            *slot = matches;
        }
    }

    let mut allowed_chunks = vec![false; chunks.len()];
    for (idx, chunk) in chunks.iter().enumerate() {
        let doc_ok = allowed_docs
            .get(chunk.doc_id as usize)
            .copied()
            .unwrap_or(false);
        allowed_chunks[idx] = doc_ok;
        if let Some(slot) = allowed_chunks.get_mut(chunk.chunk_id as usize) {
            *slot = doc_ok;
        }
    }

    (allowed_docs, allowed_chunks)
}

fn doc_matches_filters(
    doc: &IndexedDocRecord,
    normalized_folder: Option<&str>,
    normalized_tags: &[String],
    filters: &SearchFilters,
) -> bool {
    if let Some(folder) = normalized_folder
        && !folder.is_empty()
    {
        let prefix = format!("{folder}/");
        if !doc.rel_path.starts_with(&prefix) && doc.rel_path != folder {
            return false;
        }
    }

    for q_tag in normalized_tags {
        let prefix = format!("{q_tag}/");
        let has_tag = doc.tags.iter().any(|dt| {
            let norm = dt.trim().trim_start_matches('#').to_lowercase();
            norm == *q_tag || norm.starts_with(&prefix)
        });
        if !has_tag {
            return false;
        }
    }

    if !filters.frontmatter.is_empty() {
        let Some(fm) = doc.frontmatter.as_ref() else {
            return false;
        };
        for (k, expected) in &filters.frontmatter {
            let Some(actual) = lookup_frontmatter_key(fm, k) else {
                return false;
            };
            if !frontmatter_value_matches(actual, expected) {
                return false;
            }
        }
    }

    if let Some(doc_type) = filters.doc_type
        && doc.kind != doc_type
    {
        return false;
    }

    if let Some(task_filter) = filters.tasks {
        let matched = match task_filter {
            TaskFilter::Open => doc.tasks.iter().any(|t| !t.completed),
            TaskFilter::Completed => doc.tasks.iter().any(|t| t.completed),
        };
        if !matched {
            return false;
        }
    }

    if let Some(after) = filters.modified_after
        && doc.mtime_ns < after
    {
        return false;
    }

    if let Some(before) = filters.modified_before
        && doc.mtime_ns > before
    {
        return false;
    }

    true
}

fn lookup_frontmatter_key<'a>(
    fm: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<&'a serde_json::Value> {
    if let Some(direct) = fm.get(key) {
        return Some(direct);
    }
    if !key.contains('.') {
        return None;
    }
    let mut parts = key.split('.');
    let first = parts.next()?;
    let mut cur = fm.get(first)?;
    for part in parts {
        match cur {
            serde_json::Value::Object(map) => cur = map.get(part)?,
            _ => return None,
        }
    }
    Some(cur)
}

fn frontmatter_value_matches(actual: &serde_json::Value, expected: &serde_json::Value) -> bool {
    match actual {
        serde_json::Value::Array(items) => {
            json_values_equal(actual, expected)
                || items.iter().any(|item| json_values_equal(item, expected))
        }
        _ => json_values_equal(actual, expected),
    }
}

fn json_values_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a, b) {
        (serde_json::Value::Null, serde_json::Value::Null) => true,
        (serde_json::Value::Bool(x), serde_json::Value::Bool(y)) => x == y,
        (serde_json::Value::Number(x), serde_json::Value::Number(y)) => {
            if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                xi == yi
            } else if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                xu == yu
            } else {
                x.as_f64() == y.as_f64()
            }
        }
        (serde_json::Value::String(x), serde_json::Value::String(y)) => x == y,
        (serde_json::Value::Array(x), serde_json::Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| json_values_equal(l, r))
        }
        _ => a == b,
    }
}

fn execute_filter_only_listing(
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    allowed_docs: &[bool],
    include_snippets: bool,
) -> Vec<SearchHit> {
    let mut matching_docs: Vec<&IndexedDocRecord> = docs
        .iter()
        .enumerate()
        .filter(|&(idx, _)| allowed_docs.get(idx).copied().unwrap_or(false))
        .map(|(_, d)| d)
        .collect();

    matching_docs.sort_by(|a, b| {
        b.mtime_ns
            .cmp(&a.mtime_ns)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    matching_docs
        .into_iter()
        .map(|doc| {
            let first_chunk = first_chunk_for_doc(doc, chunks);
            let heading_path = first_chunk
                .map(|c| c.heading_path.clone())
                .unwrap_or_default();
            let snippet = if include_snippets {
                first_chunk
                    .map(|c| bounded_snippet_start(&c.raw_text, MAX_SNIPPET_CHARS))
                    .unwrap_or_default()
            } else {
                String::new()
            };

            SearchHit {
                rel_path: doc.rel_path.clone(),
                doc_kind: doc.kind,
                title: doc.title.clone(),
                score: 1.0,
                confidence: SearchConfidence::High,
                signals: SearchSignals::default(),
                heading_path,
                snippet,
                tags: doc.tags.clone(),
                matched_lines: Vec::new(),
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum SingleModalKind {
    Bm25,
    Semantic,
}

fn execute_bm25(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    bm25: &Bm25Index,
    allowed_chunks: Option<&[bool]>,
    include_snippets: bool,
) -> Vec<SearchHit> {
    let chunk_hits = bm25.search(query, allowed_chunks, chunks.len().max(1));
    let query_tokens = tokenize_text(query);
    aggregate_best_chunk_per_doc(
        chunk_hits,
        docs,
        chunks,
        &query_tokens,
        include_snippets,
        SingleModalKind::Bm25,
    )
}

fn execute_semantic(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    vector_slab: &VectorSlab,
    embedder: &dyn Embedder,
    allowed_chunks: Option<&[bool]>,
    include_snippets: bool,
) -> VaultResult<Vec<SearchHit>> {
    let q_vec = embedder.embed_query(query)?;
    if vector_slab.is_empty() {
        return Ok(Vec::new());
    }
    let chunk_hits: Vec<(u32, f32)> = vector_slab
        .search(&q_vec, allowed_chunks, chunks.len().max(1))
        .into_iter()
        .filter(|&(_, score)| score >= MIN_SEMANTIC_COSINE)
        .collect();
    let query_tokens = tokenize_text(query);
    Ok(aggregate_best_chunk_per_doc(
        chunk_hits,
        docs,
        chunks,
        &query_tokens,
        include_snippets,
        SingleModalKind::Semantic,
    ))
}

fn aggregate_best_chunk_per_doc(
    chunk_hits: Vec<(u32, f32)>,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    query_tokens: &[String],
    include_snippets: bool,
    modality: SingleModalKind,
) -> Vec<SearchHit> {
    let chunk_lookup = build_chunk_lookup(chunks);
    let doc_lookup = build_doc_lookup(docs);
    let mut best_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();

    for (chunk_id, score) in chunk_hits {
        let Some(&chunk_idx) = chunk_lookup.get(&chunk_id) else {
            continue;
        };
        let chunk = &chunks[chunk_idx];
        best_by_doc
            .entry(chunk.doc_id)
            .and_modify(|existing| {
                if score > existing.1 || (score == existing.1 && chunk_idx < existing.0) {
                    *existing = (chunk_idx, score);
                }
            })
            .or_insert((chunk_idx, score));
    }

    let mut ranked: Vec<(u32, usize, f32)> = best_by_doc
        .into_iter()
        .map(|(doc_id, (chunk_idx, score))| (doc_id, chunk_idx, score))
        .collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    ranked
        .into_iter()
        .enumerate()
        .filter_map(|(rank0, (doc_id, chunk_idx, score))| {
            let doc = doc_lookup.get(&doc_id).map(|&idx| &docs[idx])?;
            let chunk = &chunks[chunk_idx];
            let snippet = if include_snippets {
                snippet_around_tokens(&chunk.raw_text, query_tokens, MAX_SNIPPET_CHARS)
            } else {
                String::new()
            };
            let rank = rank0 + 1;
            let (confidence, signals) = match modality {
                SingleModalKind::Bm25 => {
                    let conf = if rank <= 3 {
                        SearchConfidence::High
                    } else if rank <= 15 {
                        SearchConfidence::Medium
                    } else {
                        SearchConfidence::Low
                    };
                    let sig = SearchSignals {
                        bm25_rank: Some(rank),
                        bm25_score: Some(score),
                        ..SearchSignals::default()
                    };
                    (conf, sig)
                }
                SingleModalKind::Semantic => {
                    let conf = if score >= 0.55 {
                        SearchConfidence::High
                    } else if score >= 0.35 {
                        SearchConfidence::Medium
                    } else {
                        SearchConfidence::Low
                    };
                    let sig = SearchSignals {
                        semantic_rank: Some(rank),
                        semantic_cosine: Some(score),
                        ..SearchSignals::default()
                    };
                    (conf, sig)
                }
            };
            Some(SearchHit {
                rel_path: doc.rel_path.clone(),
                doc_kind: doc.kind,
                title: doc.title.clone(),
                score,
                confidence,
                signals,
                heading_path: chunk.heading_path.clone(),
                snippet,
                tags: doc.tags.clone(),
                matched_lines: Vec::new(),
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn execute_hybrid(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    bm25: &Bm25Index,
    graph: &VaultGraph,
    vector_slab: &VectorSlab,
    embedder: &dyn Embedder,
    allowed_docs: &[bool],
    allowed_chunks: Option<&[bool]>,
    include_snippets: bool,
) -> VaultResult<(Vec<SearchHit>, bool)> {
    let bm25_hits = bm25.search(query, allowed_chunks, HYBRID_CANDIDATES);

    let used_semantic = embedder.is_enabled() && !vector_slab.is_empty();
    let vec_hits = if used_semantic {
        let q_vec = embedder.embed_query(query)?;
        vector_slab.search(&q_vec, allowed_chunks, HYBRID_CANDIDATES)
    } else {
        Vec::new()
    };

    let chunk_lookup = build_chunk_lookup(chunks);
    let doc_lookup = build_doc_lookup(docs);
    let mut path_to_doc_idx: FxHashMap<&str, usize> =
        FxHashMap::with_capacity_and_hasher(docs.len(), Default::default());
    for (idx, doc) in docs.iter().enumerate() {
        path_to_doc_idx.insert(doc.rel_path.as_str(), idx);
    }

    // Deduplicate to best chunk per doc_id before assigning doc-level RRF ranks
    // so multi-chunk documents don't starve other docs, and filter low-cosine semantic noise.
    let mut best_bm25_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();
    let mut bm25_doc_order: Vec<u32> = Vec::new();
    for &(chunk_id, score) in &bm25_hits {
        let Some(&chunk_idx) = chunk_lookup.get(&chunk_id) else {
            continue;
        };
        let doc_id = chunks[chunk_idx].doc_id;
        if let Some(entry) = best_bm25_by_doc.get_mut(&doc_id) {
            if score > entry.1 {
                *entry = (chunk_idx, score);
            }
        } else {
            best_bm25_by_doc.insert(doc_id, (chunk_idx, score));
            bm25_doc_order.push(doc_id);
        }
    }

    let mut best_vec_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();
    let mut vec_doc_order: Vec<u32> = Vec::new();
    if used_semantic {
        for &(chunk_id, score) in &vec_hits {
            if score < MIN_HYBRID_VEC_COSINE {
                continue;
            }
            let Some(&chunk_idx) = chunk_lookup.get(&chunk_id) else {
                continue;
            };
            let doc_id = chunks[chunk_idx].doc_id;
            if let Some(entry) = best_vec_by_doc.get_mut(&doc_id) {
                if score > entry.1 {
                    *entry = (chunk_idx, score);
                }
            } else {
                best_vec_by_doc.insert(doc_id, (chunk_idx, score));
                vec_doc_order.push(doc_id);
            }
        }
    }

    let mut doc_scores: FxHashMap<u32, (Option<usize>, f32)> = FxHashMap::default();
    let mut seed_scores: FxHashMap<u32, f32> = FxHashMap::default();
    let mut bm25_rank_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();
    let mut vec_rank_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();

    for (rank0, &doc_id) in bm25_doc_order.iter().enumerate() {
        let (chunk_idx, bm25_score) = best_bm25_by_doc[&doc_id];
        let rank1 = rank0 + 1;
        bm25_rank_by_doc.insert(doc_id, (rank1, bm25_score));
        let rrf = W_BM25 / (RRF_K + rank1 as f32);
        doc_scores
            .entry(doc_id)
            .and_modify(|e| {
                e.0.get_or_insert(chunk_idx);
                e.1 += rrf;
            })
            .or_insert((Some(chunk_idx), rrf));
        *seed_scores.entry(doc_id).or_insert(0.0) += rrf;
    }

    if used_semantic {
        for (rank0, &doc_id) in vec_doc_order.iter().enumerate() {
            let (chunk_idx, best_cos) = best_vec_by_doc[&doc_id];
            let rank1 = rank0 + 1;
            vec_rank_by_doc.insert(doc_id, (rank1, best_cos));
            let rrf = (W_VEC * best_cos.clamp(0.0, 1.0)) / (RRF_K + rank1 as f32);
            doc_scores
                .entry(doc_id)
                .and_modify(|e| {
                    if e.0.is_none() {
                        e.0 = Some(chunk_idx);
                    }
                    e.1 += rrf;
                })
                .or_insert((Some(chunk_idx), rrf));
            *seed_scores.entry(doc_id).or_insert(0.0) += rrf;
        }
    }

    // Seed Personalized PageRank with top 20 unique docs from BM25 + gated Vector.
    let mut seed_pairs: Vec<(u32, f32)> = seed_scores.into_iter().collect();
    seed_pairs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    seed_pairs.truncate(PPR_SEED_DOCS);

    let ppr_seeds: Vec<(u32, f32)> = seed_pairs
        .into_iter()
        .filter_map(|(doc_id, weight)| {
            let doc_idx = *doc_lookup.get(&doc_id)?;
            let graph_id = graph.doc_id(&docs[doc_idx].rel_path)?;
            Some((graph_id, weight))
        })
        .collect();

    let mut graph_rrf_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();
    if !ppr_seeds.is_empty() {
        let ppr_raw = graph.personalized_pagerank(&ppr_seeds, PPR_ITERATIONS, PPR_ALPHA);
        let mut ppr_rank = 0_usize;
        for (graph_doc_id, _) in ppr_raw {
            let Some(path) = graph.doc_path(graph_doc_id) else {
                continue;
            };
            let Some(&doc_idx) = path_to_doc_idx.get(path) else {
                continue;
            };
            if !allowed_docs.get(doc_idx).copied().unwrap_or(false) {
                continue;
            }
            ppr_rank += 1;
            let doc_id = docs[doc_idx].doc_id;
            graph_rrf_by_doc.insert(doc_id, (ppr_rank, W_GRAPH / (RRF_K + ppr_rank as f32)));
            if ppr_rank >= HYBRID_CANDIDATES {
                break;
            }
        }
    }

    let mut best_by_doc = doc_scores;
    for (&doc_id, &(_, g_score)) in &graph_rrf_by_doc {
        best_by_doc
            .entry(doc_id)
            .and_modify(|existing| {
                existing.1 += g_score;
            })
            .or_insert((None, g_score));
    }

    let mut ranked: Vec<(u32, Option<usize>, f32)> = best_by_doc
        .into_iter()
        .map(|(doc_id, (chunk_idx, score))| (doc_id, chunk_idx, score))
        .collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    let query_tokens = tokenize_text(query);
    let hits = ranked
        .into_iter()
        .filter_map(|(doc_id, chunk_idx_opt, score)| {
            let &doc_idx = doc_lookup.get(&doc_id)?;
            let doc = &docs[doc_idx];
            let chunk_opt = chunk_idx_opt
                .and_then(|ci| chunks.get(ci))
                .or_else(|| first_chunk_for_doc(doc, chunks));

            let heading_path = chunk_opt
                .map(|c| c.heading_path.clone())
                .unwrap_or_default();
            let snippet = if include_snippets {
                chunk_opt
                    .map(|c| snippet_around_tokens(&c.raw_text, &query_tokens, MAX_SNIPPET_CHARS))
                    .unwrap_or_default()
            } else {
                String::new()
            };

            let bm25_info = bm25_rank_by_doc.get(&doc_id).copied();
            let vec_info = vec_rank_by_doc.get(&doc_id).copied();
            let graph_rank = graph_rrf_by_doc.get(&doc_id).map(|&(r, _)| r);

            let bm25_rank = bm25_info.map(|(r, _)| r);
            let bm25_score = bm25_info.map(|(_, s)| s);
            let semantic_rank = vec_info.map(|(r, _)| r);
            let semantic_cosine = vec_info.map(|(_, c)| c);

            let confidence = if (bm25_rank.is_some_and(|r| r <= 5)
                && semantic_cosine.is_some_and(|c| c >= 0.45))
                || bm25_rank.is_some_and(|r| r <= 3)
                || semantic_cosine.is_some_and(|c| c >= 0.65)
            {
                SearchConfidence::High
            } else if bm25_rank.is_some() || semantic_cosine.is_some_and(|c| c >= 0.40) {
                SearchConfidence::Medium
            } else {
                SearchConfidence::Low
            };

            let signals = SearchSignals {
                bm25_rank,
                bm25_score,
                semantic_rank,
                semantic_cosine,
                graph_rank,
            };

            Some(SearchHit {
                rel_path: doc.rel_path.clone(),
                doc_kind: doc.kind,
                title: doc.title.clone(),
                score,
                confidence,
                signals,
                heading_path,
                snippet,
                tags: doc.tags.clone(),
                matched_lines: Vec::new(),
            })
        })
        .collect();

    Ok((hits, used_semantic))
}

fn execute_exact(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    allowed_docs: &[bool],
    max_matches_per_file: usize,
    include_snippets: bool,
) -> (Vec<SearchHit>, usize) {
    let tri_query: TrigramQuery = extract_trigram_query_for_exact(query);
    let needle_lower = query.to_lowercase();
    let mut pruned_by_bloom = 0_usize;
    let mut scored_hits: Vec<(u32, SearchHit)> = Vec::new();

    for (idx, doc) in docs.iter().enumerate() {
        if !allowed_docs.get(idx).copied().unwrap_or(false) {
            continue;
        }
        if !tri_query.matches(&doc.bloom) {
            pruned_by_bloom += 1;
            continue;
        }

        let title_matched = doc.title.to_lowercase().contains(&needle_lower);
        let doc_chunks = doc_chunk_slice(doc, chunks);

        let mut matched_lines_set: FxHashSet<usize> = FxHashSet::default();
        let mut total_occurrences = usize::from(title_matched);
        let mut best_chunk: Option<(&IndexedChunkRecord, usize, usize)> = None;

        for chunk in doc_chunks {
            let chunk_lower = chunk.raw_text.to_lowercase();
            let Some(first_byte_pos) = chunk_lower.find(&needle_lower) else {
                continue;
            };

            let mut chunk_line_matches = 0_usize;
            for (line_offset, line) in chunk.raw_text.lines().enumerate() {
                if line.to_lowercase().contains(&needle_lower) {
                    matched_lines_set.insert(chunk.start_line + line_offset);
                    chunk_line_matches += 1;
                }
            }
            if chunk_line_matches == 0 {
                matched_lines_set.insert(chunk.start_line);
                chunk_line_matches = 1;
            }
            total_occurrences += chunk_line_matches;

            if best_chunk.is_none_or(|(_, best_count, _)| chunk_line_matches > best_count) {
                best_chunk = Some((chunk, chunk_line_matches, first_byte_pos));
            }
        }

        if total_occurrences == 0 {
            continue;
        }

        let mut matched_lines: Vec<usize> = matched_lines_set.into_iter().collect();
        matched_lines.sort_unstable();
        if max_matches_per_file > 0 {
            matched_lines.truncate(max_matches_per_file);
        }

        let (heading_path, snippet) = if let Some((chunk, _, byte_pos)) = best_chunk {
            let snip = if include_snippets {
                snippet_around_byte_range(
                    &chunk.raw_text,
                    byte_pos,
                    byte_pos.saturating_add(needle_lower.len()),
                    MAX_SNIPPET_CHARS,
                )
            } else {
                String::new()
            };
            (chunk.heading_path.clone(), snip)
        } else {
            let snip = if include_snippets {
                bounded_snippet_start(&doc.title, MAX_SNIPPET_CHARS)
            } else {
                String::new()
            };
            ("(title)".to_string(), snip)
        };

        let score = total_occurrences as f32 + if title_matched { 10.0 } else { 0.0 };
        let confidence = if score >= 2.0 {
            SearchConfidence::High
        } else {
            SearchConfidence::Medium
        };
        scored_hits.push((
            doc.doc_id,
            SearchHit {
                rel_path: doc.rel_path.clone(),
                doc_kind: doc.kind,
                title: doc.title.clone(),
                score,
                confidence,
                signals: SearchSignals::default(),
                heading_path,
                snippet,
                tags: doc.tags.clone(),
                matched_lines,
            },
        ));
    }

    scored_hits.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    let hits = scored_hits.into_iter().map(|(_, h)| h).collect();
    (hits, pruned_by_bloom)
}

fn execute_regex(
    pattern: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    allowed_docs: &[bool],
    max_matches_per_file: usize,
    include_snippets: bool,
) -> VaultResult<(Vec<SearchHit>, usize)> {
    let re = RegexBuilder::new(pattern)
        .nest_limit(64)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| VaultError::validation(format!("invalid regex pattern: {e}")))?;

    let tri_query: TrigramQuery = extract_trigram_query_for_regex(pattern)?;
    let mut pruned_by_bloom = 0_usize;
    let mut scored_hits: Vec<(u32, SearchHit)> = Vec::new();

    for (idx, doc) in docs.iter().enumerate() {
        if !allowed_docs.get(idx).copied().unwrap_or(false) {
            continue;
        }
        if !tri_query.matches(&doc.bloom) {
            pruned_by_bloom += 1;
            continue;
        }

        let title_matched = re.is_match(&doc.title);
        let doc_chunks = doc_chunk_slice(doc, chunks);

        let mut matched_lines_set: FxHashSet<usize> = FxHashSet::default();
        let mut total_occurrences = usize::from(title_matched);
        let mut best_chunk: Option<(&IndexedChunkRecord, usize, usize, usize)> = None;

        for chunk in doc_chunks {
            let Some(m) = re.find(&chunk.raw_text) else {
                continue;
            };

            let mut chunk_line_matches = 0_usize;
            for (line_offset, line) in chunk.raw_text.lines().enumerate() {
                if re.is_match(line) {
                    matched_lines_set.insert(chunk.start_line + line_offset);
                    chunk_line_matches += 1;
                }
            }
            if chunk_line_matches == 0 {
                matched_lines_set.insert(chunk.start_line);
                chunk_line_matches = 1;
            }
            total_occurrences += chunk_line_matches;

            if best_chunk.is_none_or(|(_, best_count, _, _)| chunk_line_matches > best_count) {
                best_chunk = Some((chunk, chunk_line_matches, m.start(), m.end()));
            }
        }

        if total_occurrences == 0 {
            continue;
        }

        let mut matched_lines: Vec<usize> = matched_lines_set.into_iter().collect();
        matched_lines.sort_unstable();
        if max_matches_per_file > 0 {
            matched_lines.truncate(max_matches_per_file);
        }

        let (heading_path, snippet) = if let Some((chunk, _, m_start, m_end)) = best_chunk {
            let snip = if include_snippets {
                snippet_around_byte_range(&chunk.raw_text, m_start, m_end, MAX_SNIPPET_CHARS)
            } else {
                String::new()
            };
            (chunk.heading_path.clone(), snip)
        } else {
            let snip = if include_snippets {
                bounded_snippet_start(&doc.title, MAX_SNIPPET_CHARS)
            } else {
                String::new()
            };
            ("(title)".to_string(), snip)
        };

        let score = total_occurrences as f32 + if title_matched { 10.0 } else { 0.0 };
        let confidence = if score >= 2.0 {
            SearchConfidence::High
        } else {
            SearchConfidence::Medium
        };
        scored_hits.push((
            doc.doc_id,
            SearchHit {
                rel_path: doc.rel_path.clone(),
                doc_kind: doc.kind,
                title: doc.title.clone(),
                score,
                confidence,
                signals: SearchSignals::default(),
                heading_path,
                snippet,
                tags: doc.tags.clone(),
                matched_lines,
            },
        ));
    }

    scored_hits.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    let hits = scored_hits.into_iter().map(|(_, h)| h).collect();
    Ok((hits, pruned_by_bloom))
}

fn build_chunk_lookup(chunks: &[IndexedChunkRecord]) -> HashMap<u32, usize> {
    let mut map = HashMap::with_capacity(chunks.len());
    for (idx, chunk) in chunks.iter().enumerate() {
        map.insert(chunk.chunk_id, idx);
    }
    map
}

fn build_doc_lookup(docs: &[IndexedDocRecord]) -> HashMap<u32, usize> {
    let mut map = HashMap::with_capacity(docs.len());
    for (idx, doc) in docs.iter().enumerate() {
        map.insert(doc.doc_id, idx);
    }
    map
}

fn doc_chunk_slice<'a>(
    doc: &IndexedDocRecord,
    chunks: &'a [IndexedChunkRecord],
) -> &'a [IndexedChunkRecord] {
    if doc.chunk_start < doc.chunk_end && doc.chunk_end <= chunks.len() {
        &chunks[doc.chunk_start..doc.chunk_end]
    } else {
        &[]
    }
}

fn first_chunk_for_doc<'a>(
    doc: &IndexedDocRecord,
    chunks: &'a [IndexedChunkRecord],
) -> Option<&'a IndexedChunkRecord> {
    doc_chunk_slice(doc, chunks)
        .first()
        .or_else(|| chunks.iter().find(|c| c.doc_id == doc.doc_id))
}

fn bounded_snippet_start(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let char_count = trimmed.chars().count();
    if char_count <= max_chars {
        return trimmed.to_string();
    }
    let end_byte = trimmed
        .char_indices()
        .nth(max_chars)
        .map_or(trimmed.len(), |(idx, _)| idx);
    trimmed[..end_byte].to_string()
}

fn snippet_around_tokens(text: &str, query_tokens: &[String], max_chars: usize) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.trim().to_string();
    }

    let lower = text.to_lowercase();
    for tok in query_tokens {
        if tok.is_empty() {
            continue;
        }
        if let Some(pos) = lower.find(tok.as_str()) {
            return snippet_around_byte_range(text, pos, pos + tok.len(), max_chars);
        }
    }
    bounded_snippet_start(text, max_chars)
}

fn snippet_around_byte_range(
    text: &str,
    match_start: usize,
    match_end: usize,
    max_chars: usize,
) -> String {
    if text.is_empty() || max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.trim().to_string();
    }

    let clamped_start = floor_char_boundary(text, match_start.min(text.len()));
    let clamped_end = ceil_char_boundary(text, match_end.min(text.len()));

    let prefix_chars = max_chars / 3;
    let mut start = clamped_start;
    let mut chars_before = 0_usize;
    for (idx, _) in text[..clamped_start].char_indices().rev() {
        start = idx;
        chars_before += 1;
        if chars_before >= prefix_chars {
            break;
        }
    }

    let mut end = start;
    for (taken, (rel_idx, ch)) in text[start..].char_indices().enumerate() {
        if taken >= max_chars {
            break;
        }
        end = start + rel_idx + ch.len_utf8();
    }

    // If match was longer or shifted, ensure at least match_start is inside window.
    if end < clamped_end && clamped_end - start <= max_chars {
        end = clamped_end;
    }

    text[start..end].trim().to_string()
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::index::bm25::IndexedChunkInput;
    use crate::index::graph::{GraphDocInput, GraphRawLink, LinkSource};
    use crate::index::vector::{DeterministicTestEmbedder, NoopEmbedder};

    struct TestCorpus {
        docs: Vec<IndexedDocRecord>,
        chunks: Vec<IndexedChunkRecord>,
        bm25: Bm25Index,
        graph: VaultGraph,
        slab: VectorSlab,
        embedder: DeterministicTestEmbedder,
    }

    fn make_corpus() -> TestCorpus {
        struct RawDoc<'a> {
            path: &'a str,
            kind: DocKind,
            title: &'a str,
            tags: &'a [&'a str],
            fm: Option<serde_json::Map<String, serde_json::Value>>,
            tasks: Vec<TaskItem>,
            mtime_ns: i128,
            links: Vec<&'a str>,
            sections: &'a [(&'a str, usize, &'a str)],
        }

        let mut fm_proj = serde_json::Map::new();
        fm_proj.insert("status".into(), serde_json::json!("active"));
        fm_proj.insert("owners".into(), serde_json::json!(["alice", "bob"]));

        let mut fm_done = serde_json::Map::new();
        fm_done.insert("status".into(), serde_json::json!("archived"));

        let raw_docs = [
            RawDoc {
                path: "Projects/RustEngine.md",
                kind: DocKind::Markdown,
                title: "Rust Search Engine",
                tags: &["systems/rust", "search"],
                fm: Some(fm_proj),
                tasks: vec![TaskItem {
                    line: 5,
                    completed: false,
                    text: "Implement hybrid RRF".into(),
                }],
                mtime_ns: 300,
                links: vec!["Concepts/RRF"],
                sections: &[(
                    "Architecture",
                    3,
                    "Rust SIMD vector search and BM25F inverted index.\n- [ ] Implement hybrid RRF",
                )],
            },
            RawDoc {
                path: "Concepts/RRF.md",
                kind: DocKind::Markdown,
                title: "Reciprocal Rank Fusion",
                tags: &["search/ranking"],
                fm: None,
                tasks: vec![TaskItem {
                    line: 2,
                    completed: true,
                    text: "Verify k=60 formula".into(),
                }],
                mtime_ns: 200,
                links: vec![],
                sections: &[(
                    "Formula",
                    2,
                    "Combines lexical rankings with graph centrality via Personalized PageRank.",
                )],
            },
            RawDoc {
                path: "Notes/Gardening.md",
                kind: DocKind::Markdown,
                title: "Tomato Gardening",
                tags: &["hobby/plants"],
                fm: Some(fm_done),
                tasks: vec![],
                mtime_ns: 100,
                links: vec![],
                sections: &[(
                    "Soil",
                    2,
                    "Organic compost and sunlight help heirloom tomatoes grow.",
                )],
            },
            RawDoc {
                path: "Diagrams/Flow.excalidraw.md",
                kind: DocKind::Excalidraw,
                title: "Flow",
                tags: &["diagrams"],
                fm: None,
                tasks: vec![],
                mtime_ns: 250,
                links: vec!["Projects/RustEngine"],
                sections: &[(
                    "Frame: Pipeline",
                    1,
                    "Frame: Pipeline | [Parser] --> [Bloom Filter]",
                )],
            },
        ];

        let embedder = DeterministicTestEmbedder::default();
        let mut docs = Vec::new();
        let mut chunks = Vec::new();
        let mut graph_inputs = Vec::new();
        let mut slab = VectorSlab::new(embedder.model_id(), embedder.dim());

        for (doc_idx, rd) in raw_docs.iter().enumerate() {
            let doc_id = doc_idx as u32;
            let chunk_start = chunks.len();
            let mut bloom_text = format!("{}\n", rd.title);

            for &(heading, start_line, body) in rd.sections {
                let chunk_id = chunks.len() as u32;
                bloom_text.push_str(body);
                bloom_text.push('\n');
                let ctx = format!("Note: {} | Section: {heading}\n{body}", rd.title);
                let vec_f32 = embedder.embed_query(&ctx).unwrap();
                let hash = *blake3::hash(ctx.as_bytes()).as_bytes();
                slab.push_f32(&vec_f32, hash).unwrap();
                chunks.push(IndexedChunkRecord {
                    chunk_id,
                    doc_id,
                    heading_path: heading.to_string(),
                    start_line,
                    end_line: start_line + body.lines().count().saturating_sub(1),
                    raw_text: body.to_string(),
                    contextual_text: ctx,
                });
            }

            let chunk_end = chunks.len();
            let tags: Vec<String> = rd.tags.iter().map(|s| s.to_string()).collect();

            docs.push(IndexedDocRecord {
                doc_id,
                rel_path: rd.path.to_string(),
                kind: rd.kind,
                title: rd.title.to_string(),
                aliases: Vec::new(),
                tags: tags.clone(),
                frontmatter: rd.fm.clone(),
                tasks: rd.tasks.clone(),
                headings: Vec::new(),
                blocks: Vec::new(),
                size: 128,
                mtime_ns: rd.mtime_ns,
                content_hash: format!("hash-{doc_id}"),
                bloom: BlockedTrigramBloom::build_from_text(&bloom_text),
                chunk_start,
                chunk_end,
            });

            graph_inputs.push(GraphDocInput {
                rel_path: rd.path.to_string(),
                kind: rd.kind,
                aliases: Vec::new(),
                tags,
                outlinks: rd
                    .links
                    .iter()
                    .map(|t| GraphRawLink {
                        target: (*t).to_string(),
                        subpath: None,
                        is_embed: false,
                        is_markdown_link: false,
                        line: 1,
                        context: String::new(),
                        source: LinkSource::Body,
                    })
                    .collect(),
            });
        }

        let mut bm25 = Bm25Index::default();
        bm25.rebuild(chunks.iter().map(|c| {
            let doc = &docs[c.doc_id as usize];
            IndexedChunkInput {
                chunk_id: c.chunk_id,
                doc_id: c.doc_id,
                title: &doc.title,
                aliases: &doc.aliases,
                heading_path: &c.heading_path,
                tags: &doc.tags,
                body: &c.raw_text,
            }
        }));

        let graph = VaultGraph::build(&graph_inputs);

        TestCorpus {
            docs,
            chunks,
            bm25,
            graph,
            slab,
            embedder,
        }
    }

    fn base_req(query: &str, mode: SearchMode) -> SearchRequest {
        SearchRequest {
            query: query.to_string(),
            mode,
            filters: SearchFilters::default(),
            limit: 20,
            cursor: None,
            max_matches_per_file: 10,
            include_snippets: true,
        }
    }

    #[test]
    fn hybrid_bm25_semantic_and_graph_boost() {
        let c = make_corpus();

        // Hybrid query for "SIMD" directly hits RustEngine; Concepts/RRF is linked from RustEngine
        // so PPR boosts Concepts/RRF above unrelated Gardening.
        let req = base_req("SIMD vector", SearchMode::Hybrid);
        let resp = execute_search(
            &req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();

        assert!(resp.used_semantic);
        assert_eq!(resp.vault_hash, "vhash");
        assert_eq!(resp.hits[0].rel_path, "Projects/RustEngine.md");
        // Concepts/RRF is boosted via PPR link from RustEngine!
        assert!(resp.hits.iter().any(|h| h.rel_path == "Concepts/RRF.md"));

        // Hybrid gracefully degrades when embedder is disabled.
        let noop = NoopEmbedder;
        let empty_slab = VectorSlab::new("none", 0);
        let degraded = execute_search(
            &req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &empty_slab,
            &noop,
            "vhash",
        )
        .unwrap();
        assert!(!degraded.used_semantic);
        assert_eq!(degraded.hits[0].rel_path, "Projects/RustEngine.md");

        // Semantic mode fails clearly when embedder is disabled.
        let sem_req = base_req("SIMD vector", SearchMode::Semantic);
        let err = execute_search(
            &sem_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &empty_slab,
            &noop,
            "vhash",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn exact_and_regex_bloom_pruning_and_matched_lines() {
        let c = make_corpus();

        let exact_req = base_req("Bloom Filter", SearchMode::Exact);
        let exact_resp = execute_search(
            &exact_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(exact_resp.hits.len(), 1);
        assert_eq!(exact_resp.hits[0].rel_path, "Diagrams/Flow.excalidraw.md");
        assert_eq!(exact_resp.hits[0].matched_lines, vec![1]);
        assert!(exact_resp.hits[0].snippet.len() <= MAX_SNIPPET_CHARS);
        assert!(exact_resp.pruned_by_bloom >= 2);

        let regex_req = base_req(r"(?i)organic\s+compost", SearchMode::Regex);
        let regex_resp = execute_search(
            &regex_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(regex_resp.hits.len(), 1);
        assert_eq!(regex_resp.hits[0].rel_path, "Notes/Gardening.md");
        assert_eq!(regex_resp.hits[0].matched_lines, vec![2]);
        assert!(regex_resp.pruned_by_bloom >= 2);

        // Invalid regex returns ValidationError.
        let bad_regex = base_req("[unclosed", SearchMode::Regex);
        let err = execute_search(
            &bad_regex,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn filters_nested_tags_frontmatter_tasks_dates_and_pagination() {
        let c = make_corpus();

        // Filter-only listing sorted by mtime_ns desc.
        let mut list_req = base_req("", SearchMode::Bm25);
        list_req.filters.modified_after = Some(200);
        list_req.limit = 2;
        let page1 = execute_search(
            &list_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(page1.total_candidates, 3);
        assert_eq!(page1.hits.len(), 2);
        assert_eq!(page1.hits[0].rel_path, "Projects/RustEngine.md");
        assert_eq!(page1.hits[1].rel_path, "Diagrams/Flow.excalidraw.md");
        assert_eq!(page1.hits[0].confidence, SearchConfidence::High);
        assert_eq!(page1.hits[0].signals, SearchSignals::default());
        let cursor = page1.next_cursor.as_deref().expect("opaque cursor");
        assert!(cursor.starts_with("v1."));

        list_req.cursor = page1.next_cursor.clone();
        let page2 = execute_search(
            &list_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(page2.hits.len(), 1);
        assert_eq!(page2.hits[0].rel_path, "Concepts/RRF.md");
        assert_eq!(page2.hits[0].confidence, SearchConfidence::High);
        assert_eq!(page2.next_cursor, None);

        // Nested tag prefix + frontmatter array containment + open task filter.
        let mut fm_req = base_req("", SearchMode::Hybrid);
        fm_req.filters.tags = vec!["#systems".into()];
        fm_req
            .filters
            .frontmatter
            .insert("owners".into(), serde_json::json!("bob"));
        fm_req.filters.tasks = Some(TaskFilter::Open);
        fm_req.filters.doc_type = Some(DocKind::Markdown);
        let fm_resp = execute_search(
            &fm_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(fm_resp.hits.len(), 1);
        assert_eq!(fm_resp.hits[0].rel_path, "Projects/RustEngine.md");

        // Empty query without filters is rejected.
        let empty_req = base_req("   ", SearchMode::Hybrid);
        let err = execute_search(
            &empty_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn hybrid_gates_low_cosine_vector_noise_and_deduplicates_doc_ranks() {
        let mut docs = Vec::new();
        let mut chunks = Vec::new();
        let mut graph_inputs = Vec::new();
        let mut slab = VectorSlab::new("test-low-cos", 4);

        // Doc 0: exact BM25 match for "mtls" and high cosine (1.0)
        docs.push(IndexedDocRecord {
            doc_id: 0,
            rel_path: "Security/mTLS.md".into(),
            kind: DocKind::Markdown,
            title: "mTLS Handshake".into(),
            aliases: Vec::new(),
            tags: Vec::new(),
            frontmatter: None,
            tasks: Vec::new(),
            headings: Vec::new(),
            blocks: Vec::new(),
            size: 100,
            mtime_ns: 10,
            content_hash: "h0".into(),
            bloom: BlockedTrigramBloom::build_from_text("mTLS mutual authentication certificates"),
            chunk_start: 0,
            chunk_end: 1,
        });
        slab.push_f32(&[1.0, 0.0, 0.0, 0.0], [1; 32]).unwrap();
        chunks.push(IndexedChunkRecord {
            chunk_id: 0,
            doc_id: 0,
            heading_path: "Overview".into(),
            start_line: 1,
            end_line: 3,
            raw_text: "mTLS mutual TLS handshake".into(),
            contextual_text: "mTLS mutual TLS handshake".into(),
        });
        graph_inputs.push(GraphDocInput {
            rel_path: "Security/mTLS.md".into(),
            kind: DocKind::Markdown,
            aliases: Vec::new(),
            tags: Vec::new(),
            outlinks: Vec::new(),
        });

        // Doc 1: unrelated doc with low positive vector similarity (~0.20 < MIN_HYBRID_VEC_COSINE)
        docs.push(IndexedDocRecord {
            doc_id: 1,
            rel_path: "ML/FlashAttention.md".into(),
            kind: DocKind::Markdown,
            title: "FlashAttention-2".into(),
            aliases: Vec::new(),
            tags: Vec::new(),
            frontmatter: None,
            tasks: Vec::new(),
            headings: Vec::new(),
            blocks: Vec::new(),
            size: 100,
            mtime_ns: 10,
            content_hash: "h1".into(),
            bloom: BlockedTrigramBloom::build_from_text("GPU SRAM tiling IO aware attention"),
            chunk_start: 1,
            chunk_end: 2,
        });
        slab.push_f32(&[0.20, 0.98, 0.0, 0.0], [2; 32]).unwrap();
        chunks.push(IndexedChunkRecord {
            chunk_id: 1,
            doc_id: 1,
            heading_path: "Overview".into(),
            start_line: 1,
            end_line: 3,
            raw_text: "GPU SRAM tiling attention".into(),
            contextual_text: "GPU SRAM tiling attention".into(),
        });
        graph_inputs.push(GraphDocInput {
            rel_path: "ML/FlashAttention.md".into(),
            kind: DocKind::Markdown,
            aliases: Vec::new(),
            tags: Vec::new(),
            outlinks: Vec::new(),
        });

        struct FixedQueryEmbedder;
        impl Embedder for FixedQueryEmbedder {
            fn model_id(&self) -> &str {
                "test-low-cos"
            }
            fn dim(&self) -> usize {
                4
            }
            fn is_enabled(&self) -> bool {
                true
            }
            fn embed_batch(&self, texts: &[String]) -> VaultResult<Vec<Vec<f32>>> {
                Ok(vec![vec![1.0, 0.0, 0.0, 0.0]; texts.len()])
            }
            fn embed_query(&self, _query: &str) -> VaultResult<Vec<f32>> {
                Ok(vec![1.0, 0.0, 0.0, 0.0])
            }
        }

        let mut bm25 = Bm25Index::default();
        bm25.rebuild(chunks.iter().map(|c| {
            let doc = &docs[c.doc_id as usize];
            IndexedChunkInput {
                chunk_id: c.chunk_id,
                doc_id: c.doc_id,
                title: &doc.title,
                aliases: &doc.aliases,
                heading_path: &c.heading_path,
                tags: &doc.tags,
                body: &c.raw_text,
            }
        }));
        let graph = VaultGraph::build(&graph_inputs);

        let req = base_req("mTLS", SearchMode::Hybrid);
        let resp = execute_search(
            &req,
            &docs,
            &chunks,
            &bm25,
            &graph,
            &slab,
            &FixedQueryEmbedder,
            "vhash",
        )
        .unwrap();

        assert_eq!(resp.hits.len(), 1);
        assert_eq!(resp.hits[0].rel_path, "Security/mTLS.md");
        assert_eq!(resp.hits[0].confidence, SearchConfidence::High);
        assert_eq!(resp.hits[0].signals.bm25_rank, Some(1));
        assert!(resp.hits[0].signals.bm25_score.is_some());
        assert_eq!(resp.hits[0].signals.semantic_rank, Some(1));
        assert!(
            resp.hits[0]
                .signals
                .semantic_cosine
                .is_some_and(|cos| cos >= 0.99)
        );
        assert_eq!(resp.hits[0].signals.graph_rank, Some(1));
    }

    #[test]
    fn opaque_cursor_roundtrip_rejects_invalid_mismatch_and_stale_vault() {
        let c = make_corpus();

        // Scope fingerprint is deterministic and normalizes tag order/case/# and folder slashes.
        let mut f1 = SearchFilters {
            folder: Some("Projects/".into()),
            tags: vec!["#Search".into(), "systems/rust".into()],
            ..SearchFilters::default()
        };
        f1.frontmatter
            .insert("status".into(), serde_json::json!("active"));
        let mut f2 = SearchFilters {
            folder: Some("Projects".into()),
            tags: vec!["systems/rust".into(), "search".into()],
            ..SearchFilters::default()
        };
        f2.frontmatter
            .insert("status".into(), serde_json::json!("active"));
        assert_eq!(
            compute_search_scope_fp("rust", SearchMode::Hybrid, &f1),
            compute_search_scope_fp("rust", SearchMode::Hybrid, &f2)
        );

        let fp = compute_search_scope_fp("rust", SearchMode::Hybrid, &f1);
        let cursor = encode_opaque_cursor(10, &fp, "0123456789abcdef9999");
        assert!(cursor.starts_with("v1."));
        assert_eq!(
            decode_opaque_cursor(&cursor, &fp, "0123456789abcdef0000").unwrap(),
            10
        );

        // Missing v1. prefix or malformed payload -> ValidationError.
        let bad = decode_opaque_cursor("2", &fp, "0123456789abcdef").unwrap_err();
        assert_eq!(bad.code, ErrorCode::ValidationError);
        let bad_b64 = decode_opaque_cursor("v1.!!!", &fp, "0123456789abcdef").unwrap_err();
        assert_eq!(bad_b64.code, ErrorCode::ValidationError);

        // Execute search pagination and verify filter mismatch + stale vault checks.
        let mut req = base_req("", SearchMode::Bm25);
        req.filters.modified_after = Some(200);
        req.limit = 2;
        let vault_hash = "abcdef1234567890";
        let page1 = execute_search(
            &req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            vault_hash,
        )
        .unwrap();
        let next_cursor = page1.next_cursor.expect("page 1 cursor");

        // Filter mismatch -> ValidationError.
        let mut changed_filter_req = req.clone();
        changed_filter_req.cursor = Some(next_cursor.clone());
        changed_filter_req.filters.doc_type = Some(DocKind::Markdown);
        let mismatch_err = execute_search(
            &changed_filter_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            vault_hash,
        )
        .unwrap_err();
        assert_eq!(mismatch_err.code, ErrorCode::ValidationError);

        // Stale vault hash -> Conflict with hint.
        let mut stale_req = req;
        stale_req.cursor = Some(next_cursor);
        let stale_err = execute_search(
            &stale_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "ffffffffffff9999",
        )
        .unwrap_err();
        assert_eq!(stale_err.code, ErrorCode::Conflict);
        assert!(stale_err.hint.is_some());
    }

    #[test]
    fn signals_and_confidence_populated_across_all_modes() {
        let c = make_corpus();

        // BM25 mode: rank 1 -> High, bm25_rank/bm25_score set.
        let bm25_req = base_req("SIMD vector", SearchMode::Bm25);
        let bm25_resp = execute_search(
            &bm25_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert!(!bm25_resp.hits.is_empty());
        assert_eq!(bm25_resp.hits[0].confidence, SearchConfidence::High);
        assert_eq!(bm25_resp.hits[0].signals.bm25_rank, Some(1));
        assert!(bm25_resp.hits[0].signals.bm25_score.is_some());
        assert_eq!(bm25_resp.hits[0].signals.semantic_rank, None);
        assert_eq!(bm25_resp.hits[0].signals.graph_rank, None);

        // Semantic mode: semantic_rank & semantic_cosine populated, calibrated confidence.
        let sem_req = base_req("Rust SIMD vector search", SearchMode::Semantic);
        let sem_resp = execute_search(
            &sem_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert!(!sem_resp.hits.is_empty());
        assert_eq!(sem_resp.hits[0].signals.semantic_rank, Some(1));
        assert!(sem_resp.hits[0].signals.semantic_cosine.is_some());
        assert_eq!(sem_resp.hits[0].signals.bm25_rank, None);
        let top_cos = sem_resp.hits[0].signals.semantic_cosine.unwrap();
        let expected_conf = if top_cos >= 0.55 {
            SearchConfidence::High
        } else if top_cos >= 0.35 {
            SearchConfidence::Medium
        } else {
            SearchConfidence::Low
        };
        assert_eq!(sem_resp.hits[0].confidence, expected_conf);

        // Exact mode: single body match -> Medium (score 1.0), title match -> High (score >= 11.0).
        let exact_body_req = base_req("Bloom Filter", SearchMode::Exact);
        let exact_body_resp = execute_search(
            &exact_body_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(exact_body_resp.hits[0].confidence, SearchConfidence::Medium);
        assert_eq!(exact_body_resp.hits[0].signals, SearchSignals::default());

        let exact_title_req = base_req("Tomato Gardening", SearchMode::Exact);
        let exact_title_resp = execute_search(
            &exact_title_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(exact_title_resp.hits[0].confidence, SearchConfidence::High);

        // Regex mode: single body match -> Medium.
        let regex_req = base_req(r"(?i)organic\s+compost", SearchMode::Regex);
        let regex_resp = execute_search(
            &regex_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &c.slab,
            &c.embedder,
            "vhash",
        )
        .unwrap();
        assert_eq!(regex_resp.hits[0].confidence, SearchConfidence::Medium);

        // Hybrid mode: graph-only propagated doc has Low confidence when neither bm25 nor cosine >= 0.40.
        let noop = NoopEmbedder;
        let empty_slab = VectorSlab::new("none", 0);
        let hybrid_req = base_req("SIMD vector", SearchMode::Hybrid);
        let hybrid_resp = execute_search(
            &hybrid_req,
            &c.docs,
            &c.chunks,
            &c.bm25,
            &c.graph,
            &empty_slab,
            &noop,
            "vhash",
        )
        .unwrap();
        let top_hit = &hybrid_resp.hits[0];
        assert_eq!(top_hit.rel_path, "Projects/RustEngine.md");
        assert_eq!(top_hit.confidence, SearchConfidence::High);
        assert_eq!(top_hit.signals.bm25_rank, Some(1));
        assert!(top_hit.signals.graph_rank.is_some());

        let rrf_hit = hybrid_resp
            .hits
            .iter()
            .find(|h| h.rel_path == "Concepts/RRF.md")
            .expect("PPR boosted Concepts/RRF.md");
        assert_eq!(rrf_hit.signals.bm25_rank, None);
        assert_eq!(rrf_hit.signals.semantic_cosine, None);
        assert!(rrf_hit.signals.graph_rank.is_some());
        assert_eq!(rrf_hit.confidence, SearchConfidence::Low);
    }
}
