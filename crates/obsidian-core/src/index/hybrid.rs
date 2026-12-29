#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use memchr::memmem;
use regex::{Regex, RegexBuilder};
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
const MAX_GRAPH_ONLY_EXPANSION: usize = 5;
const PPR_SEED_DOCS: usize = 20;
const PPR_ITERATIONS: usize = 8;
const PPR_ALPHA: f32 = 0.85;
const RRF_K: f32 = 60.0;
const W_BM25: f32 = 1.0;
const W_VEC: f32 = 0.85;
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

/// Computes a deterministic 16-hex-char BLAKE3 fingerprint binding pagination cursors
/// to the search request including `max_matches_per_file`.
pub fn compute_search_scope_fp_for_request(req: &SearchRequest) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"obsidian-mcp:search-scope:v2");
    hash_str_field(
        &mut hasher,
        &compute_search_scope_fp(&req.query, req.mode, &req.filters),
    );
    hasher.update(&(req.max_matches_per_file as u64).to_le_bytes());
    hasher.finalize().to_hex()[..16].to_string()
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

    let scope_fp = compute_search_scope_fp_for_request(req);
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

    let filter_masks = if has_filters {
        Some(build_filter_masks(docs, chunks, &req.filters))
    } else {
        None
    };
    let allowed_docs_opt = filter_masks.as_ref().map(|(d, _)| d.as_slice());
    let allowed_chunks_opt = filter_masks.as_ref().map(|(_, c)| c.as_slice());

    let mut pruned_by_bloom = 0_usize;
    let mut used_semantic = false;

    let ranked =
        if trimmed_query.is_empty() && matches!(req.mode, SearchMode::Bm25 | SearchMode::Hybrid) {
            execute_filter_only_candidates(docs, allowed_docs_opt)
        } else {
            match req.mode {
                SearchMode::Bm25 => {
                    execute_bm25_candidates(&req.query, docs, chunks, bm25, allowed_chunks_opt)
                }
                SearchMode::Semantic => {
                    if !embedder.is_enabled() {
                        return Err(VaultError::validation(
                            "semantic search is disabled because no embedding model is loaded",
                        ));
                    }
                    used_semantic = true;
                    execute_semantic_candidates(
                        &req.query,
                        docs,
                        chunks,
                        vector_slab,
                        embedder,
                        allowed_chunks_opt,
                    )?
                }
                SearchMode::Hybrid => {
                    let (cands, sem_used) = execute_hybrid_candidates(
                        &req.query,
                        docs,
                        chunks,
                        bm25,
                        graph,
                        vector_slab,
                        embedder,
                        allowed_docs_opt,
                        allowed_chunks_opt,
                    )?;
                    used_semantic = sem_used;
                    cands
                }
                SearchMode::Exact => {
                    let (cands, pruned) = execute_exact_candidates(
                        &req.query,
                        docs,
                        chunks,
                        allowed_docs_opt,
                        req.max_matches_per_file,
                    );
                    pruned_by_bloom = pruned;
                    cands
                }
                SearchMode::Regex => {
                    let (cands, pruned) = execute_regex_candidates(
                        &req.query,
                        docs,
                        chunks,
                        allowed_docs_opt,
                        req.max_matches_per_file,
                    )?;
                    pruned_by_bloom = pruned;
                    cands
                }
            }
        };

    let total_candidates = ranked.len();
    let end = offset.saturating_add(limit).min(total_candidates);
    let query_token_regexes: Vec<Regex> = if req.include_snippets && !trimmed_query.is_empty() {
        tokenize_text(&req.query)
            .into_iter()
            .filter(|tok| !tok.is_empty())
            .filter_map(|tok| {
                RegexBuilder::new(&regex::escape(&tok))
                    .case_insensitive(true)
                    .size_limit(256 * 1024)
                    .build()
                    .ok()
            })
            .collect()
    } else {
        Vec::new()
    };

    let hits = if offset >= total_candidates {
        Vec::new()
    } else {
        ranked[offset..end]
            .iter()
            .map(|cand| {
                materialize_search_hit(cand, docs, chunks, &query_token_regexes, req.include_snippets)
            })
            .collect()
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

struct RankedCandidate {
    doc_idx: usize,
    chunk_idx_opt: Option<usize>,
    score: f32,
    confidence: SearchConfidence,
    signals: SearchSignals,
    matched_lines: Vec<usize>,
    heading_override: Option<String>,
    snippet_byte_range: Option<(usize, usize)>,
}

fn materialize_search_hit(
    cand: &RankedCandidate,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    query_token_regexes: &[Regex],
    include_snippets: bool,
) -> SearchHit {
    let doc = &docs[cand.doc_idx];
    let chunk_opt = cand
        .chunk_idx_opt
        .and_then(|ci| chunks.get(ci))
        .or_else(|| first_chunk_for_doc(doc, chunks));

    let heading_path = cand
        .heading_override
        .clone()
        .or_else(|| chunk_opt.map(|c| c.heading_path.clone()))
        .unwrap_or_default();

    let snippet = if include_snippets {
        if let Some((start, end)) = cand.snippet_byte_range {
            if let Some(chunk) = cand.chunk_idx_opt.and_then(|ci| chunks.get(ci)) {
                snippet_around_byte_range(&chunk.raw_text, start, end, MAX_SNIPPET_CHARS)
            } else {
                bounded_snippet_start(&doc.title, MAX_SNIPPET_CHARS)
            }
        } else if let Some(chunk) = chunk_opt {
            if query_token_regexes.is_empty() {
                bounded_snippet_start(&chunk.raw_text, MAX_SNIPPET_CHARS)
            } else {
                snippet_around_tokens(&chunk.raw_text, query_token_regexes, MAX_SNIPPET_CHARS)
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    SearchHit {
        rel_path: doc.rel_path.clone(),
        doc_kind: doc.kind,
        title: doc.title.clone(),
        score: cand.score,
        confidence: cand.confidence,
        signals: cand.signals.clone(),
        heading_path,
        snippet,
        tags: doc.tags.clone(),
        matched_lines: cand.matched_lines.clone(),
    }
}

fn resolve_chunk_idx(
    chunks: &[IndexedChunkRecord],
    fallback: Option<&FxHashMap<u32, usize>>,
    chunk_id: u32,
) -> Option<usize> {
    let direct = chunk_id as usize;
    if let Some(ch) = chunks.get(direct)
        && ch.chunk_id == chunk_id
    {
        return Some(direct);
    }
    fallback.and_then(|m| m.get(&chunk_id).copied())
}

fn resolve_doc_idx(
    docs: &[IndexedDocRecord],
    fallback: Option<&FxHashMap<u32, usize>>,
    doc_id: u32,
) -> Option<usize> {
    let direct = doc_id as usize;
    if let Some(d) = docs.get(direct)
        && d.doc_id == doc_id
    {
        return Some(direct);
    }
    fallback.and_then(|m| m.get(&doc_id).copied())
}

fn maybe_sparse_chunk_map(chunks: &[IndexedChunkRecord]) -> Option<FxHashMap<u32, usize>> {
    let is_dense = chunks
        .iter()
        .enumerate()
        .all(|(idx, c)| c.chunk_id as usize == idx);
    if is_dense {
        None
    } else {
        let mut map = FxHashMap::with_capacity_and_hasher(chunks.len(), Default::default());
        for (idx, c) in chunks.iter().enumerate() {
            map.insert(c.chunk_id, idx);
        }
        Some(map)
    }
}

fn maybe_sparse_doc_map(docs: &[IndexedDocRecord]) -> Option<FxHashMap<u32, usize>> {
    let is_dense = docs
        .iter()
        .enumerate()
        .all(|(idx, d)| d.doc_id as usize == idx);
    if is_dense {
        None
    } else {
        let mut map = FxHashMap::with_capacity_and_hasher(docs.len(), Default::default());
        for (idx, d) in docs.iter().enumerate() {
            map.insert(d.doc_id, idx);
        }
        Some(map)
    }
}

fn execute_filter_only_candidates(
    docs: &[IndexedDocRecord],
    allowed_docs: Option<&[bool]>,
) -> Vec<RankedCandidate> {
    let mut matching_idxs: Vec<usize> = (0..docs.len())
        .filter(|&idx| allowed_docs.is_none_or(|m| m.get(idx).copied().unwrap_or(false)))
        .collect();

    matching_idxs.sort_by(|&a, &b| {
        docs[b]
            .mtime_ns
            .cmp(&docs[a].mtime_ns)
            .then_with(|| docs[a].rel_path.cmp(&docs[b].rel_path))
    });

    matching_idxs
        .into_iter()
        .map(|doc_idx| RankedCandidate {
            doc_idx,
            chunk_idx_opt: None,
            score: 1.0,
            confidence: SearchConfidence::High,
            signals: SearchSignals::default(),
            matched_lines: Vec::new(),
            heading_override: None,
            snippet_byte_range: None,
        })
        .collect()
}

#[derive(Clone, Copy)]
enum SingleModalKind {
    Bm25,
    Semantic,
}

fn execute_bm25_candidates(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    bm25: &Bm25Index,
    allowed_chunks: Option<&[bool]>,
) -> Vec<RankedCandidate> {
    let chunk_hits = bm25.search(query, allowed_chunks, chunks.len().max(1));
    aggregate_best_chunk_per_doc(chunk_hits, docs, chunks, SingleModalKind::Bm25)
}

fn execute_semantic_candidates(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    vector_slab: &VectorSlab,
    embedder: &dyn Embedder,
    allowed_chunks: Option<&[bool]>,
) -> VaultResult<Vec<RankedCandidate>> {
    let q_vec = embedder.embed_query(query)?;
    if vector_slab.is_empty() {
        return Ok(Vec::new());
    }
    let chunk_hits: Vec<(u32, f32)> = vector_slab
        .search(&q_vec, allowed_chunks, chunks.len().max(1))
        .into_iter()
        .filter(|&(_, score)| score >= MIN_SEMANTIC_COSINE)
        .collect();
    Ok(aggregate_best_chunk_per_doc(
        chunk_hits,
        docs,
        chunks,
        SingleModalKind::Semantic,
    ))
}

fn aggregate_best_chunk_per_doc(
    chunk_hits: Vec<(u32, f32)>,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    modality: SingleModalKind,
) -> Vec<RankedCandidate> {
    let sparse_chunks = maybe_sparse_chunk_map(chunks);
    let sparse_docs = maybe_sparse_doc_map(docs);
    let mut best_by_doc: FxHashMap<u32, (usize, usize, f32)> = FxHashMap::default();

    for (chunk_id, score) in chunk_hits {
        let Some(chunk_idx) = resolve_chunk_idx(chunks, sparse_chunks.as_ref(), chunk_id) else {
            continue;
        };
        let chunk = &chunks[chunk_idx];
        let Some(doc_idx) = resolve_doc_idx(docs, sparse_docs.as_ref(), chunk.doc_id) else {
            continue;
        };
        best_by_doc
            .entry(chunk.doc_id)
            .and_modify(|existing| {
                if score > existing.2 || (score == existing.2 && chunk_idx < existing.1) {
                    *existing = (doc_idx, chunk_idx, score);
                }
            })
            .or_insert((doc_idx, chunk_idx, score));
    }

    let mut ranked: Vec<(u32, usize, usize, f32)> = best_by_doc
        .into_iter()
        .map(|(doc_id, (doc_idx, chunk_idx, score))| (doc_id, doc_idx, chunk_idx, score))
        .collect();
    ranked.sort_by(|a, b| b.3.total_cmp(&a.3).then_with(|| a.0.cmp(&b.0)));

    ranked
        .into_iter()
        .enumerate()
        .map(|(rank0, (_doc_id, doc_idx, chunk_idx, score))| {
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
            RankedCandidate {
                doc_idx,
                chunk_idx_opt: Some(chunk_idx),
                score,
                confidence,
                signals,
                matched_lines: Vec::new(),
                heading_override: None,
                snippet_byte_range: None,
            }
        })
        .collect()
}

fn compute_doc_query_coverage(
    doc: &IndexedDocRecord,
    chunk_opt: Option<&IndexedChunkRecord>,
    unique_query_tokens: &[String],
    phrase_lower: Option<&str>,
) -> (f32, f32) {
    if unique_query_tokens.is_empty() {
        return (0.0, 0.0);
    }
    let mut doc_tok_set: FxHashSet<String> = FxHashSet::default();
    for tok in tokenize_text(&doc.title) {
        doc_tok_set.insert(tok);
    }
    for tag in &doc.tags {
        for tok in tokenize_text(tag) {
            doc_tok_set.insert(tok);
        }
    }
    if let Some(c) = chunk_opt {
        for tok in tokenize_text(&c.heading_path) {
            doc_tok_set.insert(tok);
        }
        for tok in tokenize_text(&c.raw_text) {
            doc_tok_set.insert(tok);
        }
    }
    let matched = unique_query_tokens
        .iter()
        .filter(|t| doc_tok_set.contains(t.as_str()))
        .count();
    let coverage = matched as f32 / unique_query_tokens.len() as f32;

    let phrase_bonus = if let Some(phrase) = phrase_lower {
        let in_title = doc.title.to_lowercase().contains(phrase);
        let in_chunk = chunk_opt.is_some_and(|c| c.raw_text.to_lowercase().contains(phrase));
        if in_title {
            0.12
        } else if in_chunk {
            0.08
        } else {
            0.0
        }
    } else {
        0.0
    };
    (coverage, phrase_bonus)
}

#[allow(clippy::too_many_arguments)]
fn execute_hybrid_candidates(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    bm25: &Bm25Index,
    graph: &VaultGraph,
    vector_slab: &VectorSlab,
    embedder: &dyn Embedder,
    allowed_docs: Option<&[bool]>,
    allowed_chunks: Option<&[bool]>,
) -> VaultResult<(Vec<RankedCandidate>, bool)> {
    // Fetch extra chunks so multi-chunk documents don't crowd out unique documents before dedup.
    let fetch_chunks = (HYBRID_CANDIDATES * 4).min(chunks.len().max(1));
    let bm25_hits = bm25.search(query, allowed_chunks, fetch_chunks);

    let used_semantic = embedder.is_enabled() && !vector_slab.is_empty();
    let vec_hits = if used_semantic {
        let q_vec = embedder.embed_query(query)?;
        vector_slab.search(&q_vec, allowed_chunks, fetch_chunks)
    } else {
        Vec::new()
    };

    let sparse_chunks = maybe_sparse_chunk_map(chunks);
    let sparse_docs = maybe_sparse_doc_map(docs);

    // Deduplicate to best chunk per doc_id FIRST, capping at HYBRID_CANDIDATES unique docs per leg.
    let mut best_bm25_by_doc: FxHashMap<u32, (usize, usize, f32)> = FxHashMap::default();
    let mut bm25_doc_order: Vec<u32> = Vec::new();
    for &(chunk_id, score) in &bm25_hits {
        let Some(chunk_idx) = resolve_chunk_idx(chunks, sparse_chunks.as_ref(), chunk_id) else {
            continue;
        };
        let doc_id = chunks[chunk_idx].doc_id;
        let Some(doc_idx) = resolve_doc_idx(docs, sparse_docs.as_ref(), doc_id) else {
            continue;
        };
        if let Some(entry) = best_bm25_by_doc.get_mut(&doc_id) {
            if score > entry.2 {
                *entry = (doc_idx, chunk_idx, score);
            }
        } else if bm25_doc_order.len() < HYBRID_CANDIDATES {
            best_bm25_by_doc.insert(doc_id, (doc_idx, chunk_idx, score));
            bm25_doc_order.push(doc_id);
        }
    }

    let mut best_vec_by_doc: FxHashMap<u32, (usize, usize, f32)> = FxHashMap::default();
    let mut vec_doc_order: Vec<u32> = Vec::new();
    if used_semantic {
        for &(chunk_id, score) in &vec_hits {
            if score < MIN_HYBRID_VEC_COSINE {
                continue;
            }
            let Some(chunk_idx) = resolve_chunk_idx(chunks, sparse_chunks.as_ref(), chunk_id)
            else {
                continue;
            };
            let doc_id = chunks[chunk_idx].doc_id;
            let Some(doc_idx) = resolve_doc_idx(docs, sparse_docs.as_ref(), doc_id) else {
                continue;
            };
            if let Some(entry) = best_vec_by_doc.get_mut(&doc_id) {
                if score > entry.2 {
                    *entry = (doc_idx, chunk_idx, score);
                }
            } else if vec_doc_order.len() < HYBRID_CANDIDATES {
                best_vec_by_doc.insert(doc_id, (doc_idx, chunk_idx, score));
                vec_doc_order.push(doc_id);
            }
        }
    }

    let mut direct_docs: FxHashMap<u32, (usize, Option<usize>)> = FxHashMap::default();
    let mut seed_scores: FxHashMap<u32, f32> = FxHashMap::default();
    let mut bm25_rank_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();
    let mut vec_rank_by_doc: FxHashMap<u32, (usize, f32)> = FxHashMap::default();

    for (rank0, &doc_id) in bm25_doc_order.iter().enumerate() {
        let (doc_idx, chunk_idx, bm25_score) = best_bm25_by_doc[&doc_id];
        let rank1 = rank0 + 1;
        bm25_rank_by_doc.insert(doc_id, (rank1, bm25_score));
        let rrf = W_BM25 / (RRF_K + rank1 as f32);
        direct_docs.insert(doc_id, (doc_idx, Some(chunk_idx)));
        *seed_scores.entry(doc_id).or_insert(0.0) += rrf;
    }

    if used_semantic {
        for (rank0, &doc_id) in vec_doc_order.iter().enumerate() {
            let (doc_idx, chunk_idx, best_cos) = best_vec_by_doc[&doc_id];
            let rank1 = rank0 + 1;
            vec_rank_by_doc.insert(doc_id, (rank1, best_cos));
            let rrf = (W_VEC * best_cos.clamp(0.0, 1.0)) / (RRF_K + rank1 as f32);
            direct_docs
                .entry(doc_id)
                .and_modify(|e| {
                    if e.1.is_none() {
                        e.1 = Some(chunk_idx);
                    }
                })
                .or_insert((doc_idx, Some(chunk_idx)));
            *seed_scores.entry(doc_id).or_insert(0.0) += rrf;
        }
    }

    // Seed Personalized PageRank with top 20 direct matches (HippoRAG 2-style passage-grounded seeding).
    let mut seed_pairs: Vec<(u32, f32)> = seed_scores.into_iter().collect();
    seed_pairs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    seed_pairs.truncate(PPR_SEED_DOCS);

    let ppr_seeds: Vec<(u32, f32)> = seed_pairs
        .iter()
        .filter_map(|&(doc_id, weight)| {
            let &(doc_idx, _) = direct_docs.get(&doc_id)?;
            let graph_id = graph.doc_id(&docs[doc_idx].rel_path)?;
            Some((graph_id, weight))
        })
        .collect();

    let mut path_fallback: Option<FxHashMap<&str, usize>> = None;
    let mut ppr_by_doc: FxHashMap<u32, (usize, usize, f32)> = FxHashMap::default();
    let mut max_ppr_score = 0.0_f32;
    if !ppr_seeds.is_empty() {
        let ppr_raw = graph.personalized_pagerank_top_k(
            &ppr_seeds,
            PPR_ITERATIONS,
            PPR_ALPHA,
            HYBRID_CANDIDATES,
        );
        let mut ppr_rank = 0_usize;
        for (graph_doc_id, ppr_score) in ppr_raw {
            let Some(path) = graph.doc_path(graph_doc_id) else {
                continue;
            };
            let doc_idx = if let Some(d) = docs.get(graph_doc_id as usize)
                && d.rel_path == path
            {
                graph_doc_id as usize
            } else {
                let map = path_fallback.get_or_insert_with(|| {
                    docs.iter()
                        .enumerate()
                        .map(|(idx, d)| (d.rel_path.as_str(), idx))
                        .collect()
                });
                let Some(&idx) = map.get(path) else {
                    continue;
                };
                idx
            };
            if let Some(mask) = allowed_docs
                && !mask.get(doc_idx).copied().unwrap_or(false)
            {
                continue;
            }
            ppr_rank += 1;
            max_ppr_score = max_ppr_score.max(ppr_score);
            let doc_id = docs[doc_idx].doc_id;
            ppr_by_doc.insert(doc_id, (doc_idx, ppr_rank, ppr_score));
        }
    }

    // Build deduplicated query tokens for Stage-2 calibrated reranking.
    let mut unique_q_tokens: Vec<String> = Vec::new();
    let mut seen_q = FxHashSet::default();
    for t in tokenize_text(query) {
        if seen_q.insert(t.clone()) {
            unique_q_tokens.push(t);
        }
    }
    let phrase_trim = query.trim().to_lowercase();
    let phrase_lower = if phrase_trim.contains(char::is_whitespace) && phrase_trim.len() >= 4 {
        Some(phrase_trim.as_str())
    } else {
        None
    };

    // Score direct lexical/semantic candidates first with calibrated 0.0..=1.0 multi-signal fusion.
    let mut direct_candidates: Vec<(u32, RankedCandidate)> = Vec::with_capacity(direct_docs.len());
    let mut min_direct_score = 1.0_f32;
    let max_bm25_score = bm25_rank_by_doc
        .values()
        .map(|&(_, s)| s)
        .fold(0.0_f32, f32::max);

    for (doc_id, (doc_idx, chunk_idx_opt)) in direct_docs {
        let doc = &docs[doc_idx];
        let chunk_opt = chunk_idx_opt
            .and_then(|ci| chunks.get(ci))
            .or_else(|| first_chunk_for_doc(doc, chunks));

        let bm25_info = bm25_rank_by_doc.get(&doc_id).copied();
        let vec_info = vec_rank_by_doc.get(&doc_id).copied();
        let ppr_info = ppr_by_doc.get(&doc_id).copied();

        let bm25_rank = bm25_info.map(|(r, _)| r);
        let bm25_score = bm25_info.map(|(_, s)| s);
        let semantic_rank = vec_info.map(|(r, _)| r);
        let semantic_cosine = vec_info.map(|(_, c)| c);
        let graph_rank = ppr_info.map(|(_, r, _)| r);

        let rrf_bm25 = bm25_rank.map_or(0.0, |r| (RRF_K + 1.0) / (RRF_K + r as f32));
        let rrf_vec = semantic_rank.map_or(0.0, |r| (RRF_K + 1.0) / (RRF_K + r as f32));
        let bm25_rel = bm25_score.map_or(0.0, |s| {
            let denom = max_bm25_score.max(2.0);
            (s / denom).clamp(0.0, 1.0)
        });
        let vec_rel = semantic_cosine.map_or(0.0, |c| c.clamp(0.0, 1.0));
        let ppr_rel = ppr_info.map_or(0.0, |(_, _, p)| {
            if max_ppr_score > 0.0 {
                (p / max_ppr_score).clamp(0.0, 1.0)
            } else {
                0.0
            }
        });
        let (coverage, phrase_bonus) =
            compute_doc_query_coverage(doc, chunk_opt, &unique_q_tokens, phrase_lower);

        let raw_score = 0.30 * bm25_rel
            + 0.28 * vec_rel
            + 0.14 * rrf_bm25
            + 0.10 * rrf_vec
            + 0.14 * coverage
            + 0.06 * ppr_rel
            + phrase_bonus;
        let score = raw_score.clamp(0.01, 1.0);
        min_direct_score = min_direct_score.min(score);

        let confidence = if (bm25_rank.is_some_and(|r| r <= 5)
            && semantic_cosine.is_some_and(|c| c >= 0.45))
            || (coverage >= 0.65
                && (bm25_rank.is_some_and(|r| r <= 3) || bm25_rel >= 0.45 || vec_rel >= 0.60))
            || semantic_cosine.is_some_and(|c| c >= 0.65)
        {
            SearchConfidence::High
        } else if (coverage >= 0.35 && (bm25_rank.is_some() || semantic_cosine.is_some()))
            || bm25_score.is_some_and(|s| s >= 1.5)
            || semantic_cosine.is_some_and(|c| c >= 0.40)
        {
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

        direct_candidates.push((
            doc_id,
            RankedCandidate {
                doc_idx,
                chunk_idx_opt,
                score,
                confidence,
                signals,
                matched_lines: Vec::new(),
                heading_override: None,
                snippet_byte_range: None,
            },
        ));
    }

    // Add at most `MAX_GRAPH_ONLY_EXPANSION` graph-only neighbors (1-hop or top PPR), strictly
    // capped below the lowest direct match so zero-relevance hubs NEVER outrank genuine matches!
    let mut graph_only: Vec<(u32, RankedCandidate)> = Vec::new();
    let graph_only_ceiling = if direct_candidates.is_empty() {
        0.25
    } else {
        (min_direct_score * 0.65).clamp(0.005, 0.22)
    };
    let mut ppr_sorted: Vec<(u32, usize, usize, f32)> = ppr_by_doc
        .into_iter()
        .filter(|(doc_id, _)| {
            !bm25_rank_by_doc.contains_key(doc_id) && !vec_rank_by_doc.contains_key(doc_id)
        })
        .map(|(doc_id, (doc_idx, rank, ppr_score))| (doc_id, doc_idx, rank, ppr_score))
        .collect();
    ppr_sorted.sort_by_key(|a| a.2);

    for (doc_id, doc_idx, ppr_rank, ppr_score) in
        ppr_sorted.into_iter().take(MAX_GRAPH_ONLY_EXPANSION)
    {
        let norm_ppr = if max_ppr_score > 0.0 {
            (ppr_score / max_ppr_score).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let score = (graph_only_ceiling * norm_ppr.max(0.2)).min(graph_only_ceiling);
        graph_only.push((
            doc_id,
            RankedCandidate {
                doc_idx,
                chunk_idx_opt: None,
                score,
                confidence: SearchConfidence::Low,
                signals: SearchSignals {
                    graph_rank: Some(ppr_rank),
                    ..SearchSignals::default()
                },
                matched_lines: Vec::new(),
                heading_override: None,
                snippet_byte_range: None,
            },
        ));
    }

    let mut all = direct_candidates;
    all.extend(graph_only);
    all.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));

    Ok((all.into_iter().map(|(_, c)| c).collect(), used_semantic))
}

fn frontmatter_contains_case_insensitive(
    fm: Option<&serde_json::Map<String, serde_json::Value>>,
    re: &regex::Regex,
) -> bool {
    let Some(map) = fm else {
        return false;
    };
    fn value_matches(v: &serde_json::Value, re: &regex::Regex) -> bool {
        match v {
            serde_json::Value::String(s) => re.is_match(s),
            serde_json::Value::Number(n) => re.is_match(&n.to_string()),
            serde_json::Value::Bool(b) => re.is_match(if *b { "true" } else { "false" }),
            serde_json::Value::Array(items) => items.iter().any(|x| value_matches(x, re)),
            serde_json::Value::Object(obj) => obj
                .iter()
                .any(|(k, val)| re.is_match(k) || value_matches(val, re)),
            serde_json::Value::Null => false,
        }
    }
    map.iter()
        .any(|(k, v)| re.is_match(k) || value_matches(v, re))
}

fn execute_exact_candidates(
    query: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    allowed_docs: Option<&[bool]>,
    max_matches_per_file: usize,
) -> (Vec<RankedCandidate>, usize) {
    let tri_query: TrigramQuery = extract_trigram_query_for_exact(query);
    let needle_lower = query.to_lowercase();
    let ascii_finder = if needle_lower.is_ascii() {
        Some(memmem::Finder::new(needle_lower.as_bytes()))
    } else {
        None
    };
    let case_insensitive_re = RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()
        .ok();

    let mut pruned_by_bloom = 0_usize;
    let mut scored_hits: Vec<(u32, RankedCandidate)> = Vec::new();

    for (idx, doc) in docs.iter().enumerate() {
        if allowed_docs.is_some_and(|m| !m.get(idx).copied().unwrap_or(false)) {
            continue;
        }
        if !tri_query.matches(&doc.bloom) {
            pruned_by_bloom += 1;
            continue;
        }

        let title_matched = if let Some(ref re) = case_insensitive_re {
            re.is_match(&doc.title)
        } else {
            doc.title.to_lowercase().contains(&needle_lower)
        };
        let fm_matched = case_insensitive_re
            .as_ref()
            .is_some_and(|re| frontmatter_contains_case_insensitive(doc.frontmatter.as_ref(), re));

        let doc_chunks = doc_chunk_slice(doc, chunks);
        let mut matched_lines_set: FxHashSet<usize> = FxHashSet::default();
        let mut total_occurrences = usize::from(title_matched) + usize::from(fm_matched);
        let mut best_chunk: Option<(usize, usize, usize, usize)> = None;

        for (local_i, chunk) in doc_chunks.iter().enumerate() {
            let chunk_idx = doc.chunk_start + local_i;
            let matched_span = if let Some(ref re) = case_insensitive_re {
                re.find(&chunk.raw_text).map(|m| (m.start(), m.end()))
            } else if let Some(ref finder) = ascii_finder
                && chunk.raw_text.is_ascii()
            {
                let lower = chunk.raw_text.to_ascii_lowercase();
                finder
                    .find(lower.as_bytes())
                    .map(|p| (p, p + needle_lower.len()))
            } else {
                chunk
                    .raw_text
                    .to_lowercase()
                    .find(&needle_lower)
                    .map(|p| (p, p + needle_lower.len()))
            };

            let Some((m_start, m_end)) = matched_span else {
                continue;
            };

            let mut new_line_hits = 0_usize;
            for (line_offset, line) in chunk.raw_text.lines().enumerate() {
                let line_matches = if let Some(ref re) = case_insensitive_re {
                    re.is_match(line)
                } else {
                    line.to_lowercase().contains(&needle_lower)
                };
                if line_matches && matched_lines_set.insert(chunk.start_line + line_offset) {
                    new_line_hits += 1;
                }
            }
            if new_line_hits == 0 && matched_lines_set.insert(chunk.start_line) {
                new_line_hits = 1;
            }
            total_occurrences += new_line_hits;

            if best_chunk.is_none_or(|(_, best_count, _, _)| new_line_hits > best_count) {
                best_chunk = Some((chunk_idx, new_line_hits, m_start, m_end));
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

        let (chunk_idx_opt, heading_override, snippet_byte_range) =
            if let Some((chunk_idx, _, m_start, m_end)) = best_chunk {
                (Some(chunk_idx), None, Some((m_start, m_end)))
            } else if title_matched {
                (None, Some("(title)".to_string()), None)
            } else {
                (None, Some("(frontmatter)".to_string()), None)
            };

        let score = total_occurrences as f32 + if title_matched { 10.0 } else { 0.0 };
        let confidence = if score >= 2.0 {
            SearchConfidence::High
        } else {
            SearchConfidence::Medium
        };
        scored_hits.push((
            doc.doc_id,
            RankedCandidate {
                doc_idx: idx,
                chunk_idx_opt,
                score,
                confidence,
                signals: SearchSignals::default(),
                matched_lines,
                heading_override,
                snippet_byte_range,
            },
        ));
    }

    scored_hits.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    (
        scored_hits.into_iter().map(|(_, c)| c).collect(),
        pruned_by_bloom,
    )
}

fn execute_regex_candidates(
    pattern: &str,
    docs: &[IndexedDocRecord],
    chunks: &[IndexedChunkRecord],
    allowed_docs: Option<&[bool]>,
    max_matches_per_file: usize,
) -> VaultResult<(Vec<RankedCandidate>, usize)> {
    let re = RegexBuilder::new(pattern)
        .nest_limit(64)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| VaultError::validation(format!("invalid regex pattern: {e}")))?;

    let tri_query: TrigramQuery = extract_trigram_query_for_regex(pattern)?;
    let mut pruned_by_bloom = 0_usize;
    let mut scored_hits: Vec<(u32, RankedCandidate)> = Vec::new();

    for (idx, doc) in docs.iter().enumerate() {
        if allowed_docs.is_some_and(|m| !m.get(idx).copied().unwrap_or(false)) {
            continue;
        }
        if !tri_query.matches(&doc.bloom) {
            pruned_by_bloom += 1;
            continue;
        }

        let title_matched = re.is_match(&doc.title);
        let fm_matched = frontmatter_contains_case_insensitive(doc.frontmatter.as_ref(), &re);
        let doc_chunks = doc_chunk_slice(doc, chunks);

        let mut matched_lines_set: FxHashSet<usize> = FxHashSet::default();
        let mut total_occurrences = usize::from(title_matched) + usize::from(fm_matched);
        let mut best_chunk: Option<(usize, usize, usize, usize)> = None;

        for (local_i, chunk) in doc_chunks.iter().enumerate() {
            let chunk_idx = doc.chunk_start + local_i;
            let Some(m) = re.find(&chunk.raw_text) else {
                continue;
            };

            let mut new_line_hits = 0_usize;
            for (line_offset, line) in chunk.raw_text.lines().enumerate() {
                if re.is_match(line) && matched_lines_set.insert(chunk.start_line + line_offset) {
                    new_line_hits += 1;
                }
            }
            if new_line_hits == 0 && matched_lines_set.insert(chunk.start_line) {
                new_line_hits = 1;
            }
            total_occurrences += new_line_hits;

            if best_chunk.is_none_or(|(_, best_count, _, _)| new_line_hits > best_count) {
                best_chunk = Some((chunk_idx, new_line_hits, m.start(), m.end()));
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

        let (chunk_idx_opt, heading_override, snippet_byte_range) =
            if let Some((chunk_idx, _, m_start, m_end)) = best_chunk {
                (Some(chunk_idx), None, Some((m_start, m_end)))
            } else if title_matched {
                (None, Some("(title)".to_string()), None)
            } else {
                (None, Some("(frontmatter)".to_string()), None)
            };

        let score = total_occurrences as f32 + if title_matched { 10.0 } else { 0.0 };
        let confidence = if score >= 2.0 {
            SearchConfidence::High
        } else {
            SearchConfidence::Medium
        };
        scored_hits.push((
            doc.doc_id,
            RankedCandidate {
                doc_idx: idx,
                chunk_idx_opt,
                score,
                confidence,
                signals: SearchSignals::default(),
                matched_lines,
                heading_override,
                snippet_byte_range,
            },
        ));
    }

    scored_hits.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    Ok((
        scored_hits.into_iter().map(|(_, c)| c).collect(),
        pruned_by_bloom,
    ))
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

fn snippet_around_tokens(text: &str, query_regexes: &[Regex], max_chars: usize) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.trim().to_string();
    }

    for re in query_regexes {
        if let Some(m) = re.find(text) {
            return snippet_around_byte_range(text, m.start(), m.end(), max_chars);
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
