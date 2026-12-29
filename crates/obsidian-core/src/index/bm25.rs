use std::borrow::Cow;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

const WEIGHT_TITLE: f32 = 3.0;
const WEIGHT_ALIASES: f32 = 2.5;
const WEIGHT_HEADINGS: f32 = 2.0;
const WEIGHT_TAGS: f32 = 1.5;
const WEIGHT_BODY: f32 = 1.0;

const FIELD_WEIGHTS: [f32; 5] = [
    WEIGHT_TITLE,
    WEIGHT_ALIASES,
    WEIGHT_HEADINGS,
    WEIGHT_TAGS,
    WEIGHT_BODY,
];
const FIELD_B: [f32; 5] = [0.4, 0.4, 0.5, 0.3, 0.75];

const BM25_K1: f32 = 1.2;
const STOPWORD_QUERY_WEIGHT: f32 = 0.15;
const STEM_QUERY_WEIGHT: f32 = 0.45;
const STEM_PREFIX: &str = "$s:";

const MAX_DENSE_CHUNK_VEC: usize = 1_000_000;

/// Input chunk fields passed to [`Bm25Index::rebuild`].
#[derive(Debug, Clone, Copy)]
pub struct IndexedChunkInput<'a> {
    pub chunk_id: u32,
    pub doc_id: u32,
    pub title: &'a str,
    pub aliases: &'a [String],
    pub heading_path: &'a str,
    pub tags: &'a [String],
    pub body: &'a str,
}

/// BM25F inverted index with per-field normalization, document-level DF,
/// camelCase/snake_case dual-emission, English suffix stemming, stopword
/// downweighting, and incremental single-document updates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Bm25Index {
    postings: FxHashMap<String, Vec<(u32, f32)>>,
    #[serde(default)]
    doc_freq: FxHashMap<String, u32>,
    chunk_doc_ids: FxHashMap<u32, u32>,
    chunk_field_lens: FxHashMap<u32, [f32; 5]>,
    chunk_terms: FxHashMap<u32, Vec<String>>,
    chunk_norm_lens: Vec<f32>,
    extra_norm_lens: FxHashMap<u32, f32>,
    avg_doc_len: f32,
    #[serde(default)]
    avg_field_lens: [f32; 5],
    #[serde(default)]
    field_non_empty_counts: [usize; 5],
    #[serde(default)]
    field_total_lens: [f64; 5],
    num_chunks: usize,
    #[serde(default)]
    num_docs: usize,
}

impl Bm25Index {
    /// Rebuilds the entire BM25F index from an iterator of chunk inputs.
    pub fn rebuild<'a, I>(&mut self, chunks: I)
    where
        I: IntoIterator<Item = IndexedChunkInput<'a>>,
    {
        self.postings.clear();
        self.doc_freq.clear();
        self.chunk_doc_ids.clear();
        self.chunk_field_lens.clear();
        self.chunk_terms.clear();
        self.chunk_norm_lens.clear();
        self.extra_norm_lens.clear();
        self.avg_doc_len = 0.0;
        self.avg_field_lens = [1.0; 5];
        self.field_non_empty_counts = [0; 5];
        self.field_total_lens = [0.0; 5];
        self.num_chunks = 0;
        self.num_docs = 0;

        struct StagedChunk {
            chunk_id: u32,
            doc_id: u32,
            field_lens: [f32; 5],
            term_field_counts: FxHashMap<String, [u16; 5]>,
        }

        let mut staged: Vec<StagedChunk> = Vec::new();
        let mut doc_terms: FxHashMap<u32, FxHashSet<String>> = FxHashMap::default();
        let mut max_chunk_id = 0_u32;

        for chunk in chunks {
            self.num_chunks += 1;
            max_chunk_id = max_chunk_id.max(chunk.chunk_id);

            let mut term_field_counts: FxHashMap<String, [u16; 5]> = FxHashMap::default();
            let mut field_lens = [0.0_f32; 5];

            field_lens[0] = accumulate_field_tokens(chunk.title, 0, false, &mut term_field_counts);
            for alias in chunk.aliases {
                field_lens[1] += accumulate_field_tokens(alias, 1, false, &mut term_field_counts);
            }
            field_lens[2] =
                accumulate_field_tokens(chunk.heading_path, 2, false, &mut term_field_counts);
            for tag in chunk.tags {
                let trimmed = tag.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with('#') {
                    field_lens[3] +=
                        accumulate_field_tokens(trimmed, 3, false, &mut term_field_counts);
                } else {
                    let prefixed = format!("#{trimmed}");
                    field_lens[3] +=
                        accumulate_field_tokens(&prefixed, 3, false, &mut term_field_counts);
                }
            }
            field_lens[4] = accumulate_field_tokens(chunk.body, 4, true, &mut term_field_counts);

            for (f, &len) in field_lens.iter().enumerate() {
                if len > 0.0 {
                    self.field_non_empty_counts[f] += 1;
                    self.field_total_lens[f] += f64::from(len);
                }
            }

            let dt_entry = doc_terms.entry(chunk.doc_id).or_default();
            let mut terms_in_chunk = Vec::with_capacity(term_field_counts.len());
            for term in term_field_counts.keys() {
                dt_entry.insert(term.clone());
                terms_in_chunk.push(term.clone());
            }
            self.chunk_doc_ids.insert(chunk.chunk_id, chunk.doc_id);
            self.chunk_field_lens.insert(chunk.chunk_id, field_lens);
            self.chunk_terms.insert(chunk.chunk_id, terms_in_chunk);

            staged.push(StagedChunk {
                chunk_id: chunk.chunk_id,
                doc_id: chunk.doc_id,
                field_lens,
                term_field_counts,
            });
        }

        if self.num_chunks == 0 {
            return;
        }

        self.num_docs = doc_terms.len();
        for terms in doc_terms.into_values() {
            for term in terms {
                *self.doc_freq.entry(term).or_insert(0) += 1;
            }
        }

        for f in 0..5 {
            let denom = self.field_non_empty_counts[f].max(1) as f64;
            let avg = (self.field_total_lens[f] / denom) as f32;
            self.avg_field_lens[f] = if avg > 0.0 { avg } else { 1.0 };
        }

        let mut total_weighted_len = 0.0_f64;
        for item in &staged {
            let wlen: f32 = item
                .field_lens
                .iter()
                .zip(FIELD_WEIGHTS.iter())
                .map(|(&l, &w)| l * w)
                .sum();
            total_weighted_len += f64::from(wlen);
        }
        self.avg_doc_len = (total_weighted_len / self.num_chunks as f64) as f32;

        for item in staged {
            let _ = item.doc_id;
            let mut field_norm_denoms = [1.0_f32; 5];
            for f in 0..5 {
                let avg = self.avg_field_lens[f];
                let ratio = if item.field_lens[f] > 0.0 && avg > 0.0 {
                    item.field_lens[f] / avg
                } else {
                    1.0
                };
                field_norm_denoms[f] = (1.0 - FIELD_B[f] + FIELD_B[f] * ratio).max(0.25);
            }

            for (term, counts) in item.term_field_counts {
                let mut pseudo_tf = 0.0_f32;
                for f in 0..5 {
                    let c = f32::from(counts[f]);
                    if c > 0.0 {
                        pseudo_tf += (FIELD_WEIGHTS[f] * c) / field_norm_denoms[f];
                    }
                }
                if pseudo_tf > 0.0 {
                    self.postings
                        .entry(term)
                        .or_default()
                        .push((item.chunk_id, pseudo_tf));
                }
            }
        }

        for list in self.postings.values_mut() {
            list.sort_by_key(|&(chunk_id, _)| chunk_id);
        }

        self.rebuild_chunk_norm_lens(max_chunk_id);
    }

    fn rebuild_chunk_norm_lens(&mut self, max_chunk_id: u32) {
        self.chunk_norm_lens.clear();
        self.extra_norm_lens.clear();
        if self.chunk_field_lens.is_empty() {
            return;
        }
        let max_id_usize = max_chunk_id as usize;
        let use_dense = max_id_usize < MAX_DENSE_CHUNK_VEC
            && max_id_usize <= self.num_chunks.saturating_mul(8).saturating_add(64);
        if use_dense {
            self.chunk_norm_lens.resize(max_id_usize + 1, 1.0);
        }
        let avg_dl = if self.avg_doc_len > 0.0 {
            self.avg_doc_len
        } else {
            1.0
        };
        for (&chunk_id, lens) in &self.chunk_field_lens {
            let dl: f32 = lens
                .iter()
                .zip(FIELD_WEIGHTS.iter())
                .map(|(&l, &w)| l * w)
                .sum();
            let norm = dl / avg_dl;
            if use_dense && (chunk_id as usize) < self.chunk_norm_lens.len() {
                self.chunk_norm_lens[chunk_id as usize] = norm;
            } else {
                self.extra_norm_lens.insert(chunk_id, norm);
            }
        }
    }

    /// Incrementally removes all chunks belonging to `doc_id` from the BM25F index.
    pub fn remove_doc_chunks(&mut self, doc_id: u32) {
        let target_chunks: Vec<u32> = self
            .chunk_doc_ids
            .iter()
            .filter_map(|(&cid, &did)| if did == doc_id { Some(cid) } else { None })
            .collect();
        if target_chunks.is_empty() {
            return;
        }
        let chunk_set: FxHashSet<u32> = target_chunks.iter().copied().collect();
        let mut removed_terms: FxHashSet<String> = FxHashSet::default();

        for cid in &target_chunks {
            self.chunk_doc_ids.remove(cid);
            if let Some(lens) = self.chunk_field_lens.remove(cid) {
                for (f, &l) in lens.iter().enumerate() {
                    if l > 0.0 {
                        self.field_non_empty_counts[f] =
                            self.field_non_empty_counts[f].saturating_sub(1);
                        self.field_total_lens[f] =
                            (self.field_total_lens[f] - f64::from(l)).max(0.0);
                    }
                }
            }
            if let Some(terms) = self.chunk_terms.remove(cid) {
                for term in terms {
                    removed_terms.insert(term);
                }
            }
            self.extra_norm_lens.remove(cid);
            self.num_chunks = self.num_chunks.saturating_sub(1);
        }

        // Rebuild remaining term set for `doc_id` (if any partial removal occurred).
        let mut remaining_doc_terms: FxHashSet<&str> = FxHashSet::default();
        for (&cid, &did) in &self.chunk_doc_ids {
            if did == doc_id
                && let Some(terms) = self.chunk_terms.get(&cid)
            {
                for t in terms {
                    remaining_doc_terms.insert(t.as_str());
                }
            }
        }
        if remaining_doc_terms.is_empty() {
            self.num_docs = self.num_docs.saturating_sub(1);
        }

        for term in removed_terms {
            if let Some(list) = self.postings.get_mut(&term) {
                list.retain(|(cid, _)| !chunk_set.contains(cid));
                if list.is_empty() {
                    self.postings.remove(&term);
                }
            }
            if !remaining_doc_terms.contains(term.as_str())
                && let Some(df) = self.doc_freq.get_mut(&term)
            {
                *df = df.saturating_sub(1);
                if *df == 0 {
                    self.doc_freq.remove(&term);
                }
            }
        }

        for f in 0..5 {
            let denom = self.field_non_empty_counts[f].max(1) as f64;
            let avg = (self.field_total_lens[f] / denom) as f32;
            self.avg_field_lens[f] = if avg > 0.0 { avg } else { 1.0 };
        }
    }

    /// Incrementally replaces all chunks belonging to `doc_id` with `chunks`.
    pub fn upsert_doc_chunks<'a, I>(&mut self, doc_id: u32, chunks: I)
    where
        I: IntoIterator<Item = IndexedChunkInput<'a>>,
    {
        self.remove_doc_chunks(doc_id);

        let mut added_doc_terms: FxHashSet<String> = FxHashSet::default();
        let mut added_any = false;
        let mut max_chunk_id = self.chunk_doc_ids.keys().copied().max().unwrap_or(0);

        for chunk in chunks {
            added_any = true;
            self.num_chunks += 1;
            max_chunk_id = max_chunk_id.max(chunk.chunk_id);

            let mut term_field_counts: FxHashMap<String, [u16; 5]> = FxHashMap::default();
            let mut field_lens = [0.0_f32; 5];

            field_lens[0] = accumulate_field_tokens(chunk.title, 0, false, &mut term_field_counts);
            for alias in chunk.aliases {
                field_lens[1] += accumulate_field_tokens(alias, 1, false, &mut term_field_counts);
            }
            field_lens[2] =
                accumulate_field_tokens(chunk.heading_path, 2, false, &mut term_field_counts);
            for tag in chunk.tags {
                let trimmed = tag.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with('#') {
                    field_lens[3] +=
                        accumulate_field_tokens(trimmed, 3, false, &mut term_field_counts);
                } else {
                    let prefixed = format!("#{trimmed}");
                    field_lens[3] +=
                        accumulate_field_tokens(&prefixed, 3, false, &mut term_field_counts);
                }
            }
            field_lens[4] = accumulate_field_tokens(chunk.body, 4, true, &mut term_field_counts);

            for (f, &len) in field_lens.iter().enumerate() {
                if len > 0.0 {
                    self.field_non_empty_counts[f] += 1;
                    self.field_total_lens[f] += f64::from(len);
                    let denom = self.field_non_empty_counts[f].max(1) as f64;
                    let avg = (self.field_total_lens[f] / denom) as f32;
                    self.avg_field_lens[f] = if avg > 0.0 { avg } else { 1.0 };
                }
            }

            let mut field_norm_denoms = [1.0_f32; 5];
            for f in 0..5 {
                let avg = self.avg_field_lens[f];
                let ratio = if field_lens[f] > 0.0 && avg > 0.0 {
                    field_lens[f] / avg
                } else {
                    1.0
                };
                field_norm_denoms[f] = (1.0 - FIELD_B[f] + FIELD_B[f] * ratio).max(0.25);
            }

            let mut terms_in_chunk = Vec::with_capacity(term_field_counts.len());
            for (term, counts) in term_field_counts {
                added_doc_terms.insert(term.clone());
                terms_in_chunk.push(term.clone());
                let mut pseudo_tf = 0.0_f32;
                for f in 0..5 {
                    let c = f32::from(counts[f]);
                    if c > 0.0 {
                        pseudo_tf += (FIELD_WEIGHTS[f] * c) / field_norm_denoms[f];
                    }
                }
                if pseudo_tf > 0.0 {
                    let list = self.postings.entry(term).or_default();
                    match list.binary_search_by_key(&chunk.chunk_id, |&(cid, _)| cid) {
                        Ok(pos) => list[pos].1 = pseudo_tf,
                        Err(pos) => list.insert(pos, (chunk.chunk_id, pseudo_tf)),
                    }
                }
            }
            self.chunk_doc_ids.insert(chunk.chunk_id, doc_id);
            self.chunk_field_lens.insert(chunk.chunk_id, field_lens);
            self.chunk_terms.insert(chunk.chunk_id, terms_in_chunk);
        }

        if added_any {
            self.num_docs += 1;
            for term in added_doc_terms {
                *self.doc_freq.entry(term).or_insert(0) += 1;
            }
            let total_weighted: f64 = self
                .field_total_lens
                .iter()
                .zip(FIELD_WEIGHTS.iter())
                .map(|(&tl, &w)| tl * f64::from(w))
                .sum();
            self.avg_doc_len = if self.num_chunks > 0 {
                (total_weighted / self.num_chunks as f64) as f32
            } else {
                0.0
            };
            self.rebuild_chunk_norm_lens(max_chunk_id);
        }
    }

    /// Searches the BM25F index and returns `(chunk_id, score)` sorted descending by score
    /// with deterministic `chunk_id` ascending tie-breaking.
    pub fn search(
        &self,
        query: &str,
        allowed_chunks: Option<&[bool]>,
        limit: usize,
    ) -> Vec<(u32, f32)> {
        if limit == 0 || self.num_chunks == 0 {
            return Vec::new();
        }

        let raw_tokens = tokenize_text(query);
        if raw_tokens.is_empty() {
            return Vec::new();
        }

        let has_non_stopword = raw_tokens.iter().any(|t| !is_stopword(t));
        let mut seen_terms: FxHashSet<String> = FxHashSet::default();
        let mut query_terms: Vec<(String, f32)> = Vec::with_capacity(raw_tokens.len() * 2);

        for tok in raw_tokens {
            if !seen_terms.insert(tok.clone()) {
                continue;
            }
            let base_weight = if has_non_stopword && is_stopword(&tok) {
                STOPWORD_QUERY_WEIGHT
            } else {
                1.0
            };
            query_terms.push((tok.clone(), base_weight));

            if !tok.starts_with('#') && !tok.starts_with(STEM_PREFIX) {
                if let Some(stem) = stem_english_token(&tok) {
                    let stem_key = format!("{STEM_PREFIX}{stem}");
                    if seen_terms.insert(stem_key.clone()) {
                        query_terms.push((stem_key, base_weight * STEM_QUERY_WEIGHT));
                    }
                    // Also allow a suffixed query like `embeddings` or `databases` to match an unstemmed root
                    // (`embed` or `database`) in the postings.
                    if seen_terms.insert(stem.clone()) {
                        query_terms.push((stem, base_weight * STEM_QUERY_WEIGHT));
                    }
                } else {
                    // Allow a root query (`embed`, `database`) to match stemmed document variants (`$s:embed`, `$s:database`).
                    let stem_key = format!("{STEM_PREFIX}{tok}");
                    if seen_terms.insert(stem_key.clone()) {
                        query_terms.push((stem_key, base_weight * STEM_QUERY_WEIGHT));
                    }
                }
            }
        }

        let n_docs = self.num_docs.max(1) as f32;
        let mut scores: FxHashMap<u32, f32> = FxHashMap::default();
        let mut stem_ids: FxHashMap<String, usize> = FxHashMap::default();
        let mut exact_matched: FxHashSet<(u32, usize)> = FxHashSet::default();

        for (term, q_weight) in &query_terms {
            let Some(posting_list) = self.postings.get(term) else {
                continue;
            };
            let is_stem = term.starts_with(STEM_PREFIX);
            let stem_id = if is_stem {
                let stem_root = term.strip_prefix(STEM_PREFIX).unwrap_or("");
                if let Some(&id) = stem_ids.get(stem_root) {
                    Some(id)
                } else {
                    let id = stem_ids.len();
                    stem_ids.insert(stem_root.to_string(), id);
                    Some(id)
                }
            } else {
                stem_english_token(term).map(|s| {
                    if let Some(&id) = stem_ids.get(&s) {
                        id
                    } else {
                        let id = stem_ids.len();
                        stem_ids.insert(s, id);
                        id
                    }
                })
            };

            let df = self
                .doc_freq
                .get(term)
                .copied()
                .unwrap_or(posting_list.len() as u32)
                .min(self.num_docs.max(1) as u32) as f32;
            let idf = (((n_docs - df + 0.5) / (df + 0.5)) + 1.0).ln();

            for &(chunk_id, pseudo_tf) in posting_list {
                if let Some(mask) = allowed_chunks
                    && !mask.get(chunk_id as usize).copied().unwrap_or(false)
                {
                    continue;
                }
                if is_stem
                    && let Some(sid) = stem_id
                    && exact_matched.contains(&(chunk_id, sid))
                {
                    continue;
                }

                let denom = pseudo_tf + BM25_K1;
                if denom > 0.0 {
                    let contrib = q_weight * idf * ((pseudo_tf * (BM25_K1 + 1.0)) / denom);
                    *scores.entry(chunk_id).or_insert(0.0) += contrib;
                    if !is_stem
                        && let Some(sid) = stem_id
                    {
                        exact_matched.insert((chunk_id, sid));
                    }
                }
            }
        }

        let mut results: Vec<(u32, f32)> = scores
            .into_iter()
            .filter(|(_, score)| *score > 0.0 && score.is_finite())
            .collect();

        results.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        results.truncate(limit);
        results
    }

    /// Returns the number of unique indexed non-stem terms.
    pub fn term_count(&self) -> usize {
        self.postings
            .keys()
            .filter(|k| !k.starts_with(STEM_PREFIX))
            .count()
    }

    /// Returns the number of indexed chunks.
    pub fn chunk_count(&self) -> usize {
        self.num_chunks
    }

    /// Returns the number of indexed documents.
    pub fn doc_count(&self) -> usize {
        self.num_docs
    }
}

fn accumulate_field_tokens(
    text: &str,
    field_idx: usize,
    skip_code_tags: bool,
    term_field_counts: &mut FxHashMap<String, [u16; 5]>,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let tokens = tokenize_text_with_options(text, skip_code_tags);
    let count = tokens.len() as f32;
    for token in tokens {
        let is_tag = token.starts_with('#');
        let entry = term_field_counts.entry(token.clone()).or_insert([0; 5]);
        entry[field_idx] = entry[field_idx].saturating_add(1);

        if !is_tag && let Some(stem) = stem_english_token(&token) {
            let stem_key = format!("{STEM_PREFIX}{stem}");
            let stem_entry = term_field_counts.entry(stem_key).or_insert([0; 5]);
            stem_entry[field_idx] = stem_entry[field_idx].saturating_add(1);
        }
    }
    count
}

/// Tokenizes text for Obsidian search:
/// - preserves `#tag` and `#nested/tag` (and emits split segments),
/// - preserves `[[wikilink]]` targets (and emits split segments, subpath, and alias tokens),
/// - emits both full lowercased identifiers AND split `camelCase`/`snake_case` sub-tokens,
/// - lowercases Unicode tokens,
/// - drops single-character punctuation.
pub fn tokenize_text(text: &str) -> Vec<String> {
    tokenize_text_with_options(text, false)
}

fn tokenize_text_with_options(text: &str, skip_code_tags: bool) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }

    let normalized: Cow<'_, str> = if text.is_ascii() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    };
    let s = normalized.as_ref();
    let bytes = s.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0_usize;
    let mut fence_marker: Option<(u8, usize)> = None;
    let mut at_line_start = true;

    while i < s.len() {
        if at_line_start {
            if skip_code_tags {
                let line_slice = &s[i..];
                let trimmed = line_slice.trim_start_matches(' ');
                let leading_spaces = line_slice.len() - trimmed.len();
                if leading_spaces <= 3
                    && let Some(first) = trimmed.as_bytes().first().copied()
                    && (first == b'`' || first == b'~')
                {
                    let run = trimmed.bytes().take_while(|&b| b == first).count();
                    if run >= 3 {
                        match fence_marker {
                            None => fence_marker = Some((first, run)),
                            Some((ch_f, min_len))
                                if ch_f == first
                                    && run >= min_len
                                    && trimmed[run..]
                                        .split('\n')
                                        .next()
                                        .is_none_or(|rest| rest.trim().is_empty()) =>
                            {
                                fence_marker = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
            at_line_start = false;
        }

        let in_fence = fence_marker.is_some();

        // 1. Wikilinks: `![[...]]` or `[[...]]`
        let is_embed_wiki = bytes[i..].starts_with(b"![[");
        if !in_fence && (is_embed_wiki || bytes[i..].starts_with(b"[[")) {
            let open_end = i + if is_embed_wiki { 3 } else { 2 };
            if let Some(close_rel) = s[open_end..].find("]]") {
                let inner = &s[open_end..open_end + close_rel];
                if !inner.contains('\n') && !inner.contains('[') {
                    emit_wikilink_tokens(inner, &mut tokens);
                    i = open_end + close_rel + 2;
                    continue;
                }
            }
        }

        let ch = match s[i..].chars().next() {
            Some(c) => c,
            None => break,
        };

        if ch == '\n' {
            at_line_start = true;
            i += 1;
            continue;
        }

        // 2. Inline tags: `#tag` or `#nested/tag` (skip inside fenced code blocks and CSS 6/8-char hex colors)
        if !in_fence && ch == '#' && is_tag_boundary(s, i) {
            let body_start = i + 1;
            let body_end = scan_tag_body_end(s, body_start);
            if body_end > body_start {
                let raw_tag = s[body_start..body_end].trim_end_matches('/');
                if is_valid_tag_body(raw_tag) && !is_hex_color_literal(raw_tag) {
                    emit_tag_tokens(raw_tag, &mut tokens);
                    i = body_start + raw_tag.len();
                    continue;
                }
            }
        }

        // 3. Word / identifier run (`alphanumeric` + `_`)
        if is_ident_char(ch) {
            let start = i;
            i += ch.len_utf8();
            while i < s.len() {
                let Some(next_ch) = s[i..].chars().next() else {
                    break;
                };
                if is_ident_char(next_ch) {
                    i += next_ch.len_utf8();
                } else {
                    break;
                }
            }
            emit_identifier_tokens(&s[start..i], &mut tokens);
            continue;
        }

        // 4. Everything else (whitespace, punctuation, single-char symbols) is skipped.
        i += ch.len_utf8();
    }

    tokens
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '/'
}

fn is_tag_boundary(s: &str, hash_idx: usize) -> bool {
    if hash_idx == 0 {
        return true;
    }
    let Some(prev) = s[..hash_idx].chars().next_back() else {
        return true;
    };
    !prev.is_alphanumeric() && prev != '_' && prev != '/' && prev != '#'
}

fn scan_tag_body_end(s: &str, start: usize) -> usize {
    let mut end = start;
    for ch in s[start..].chars() {
        if is_tag_char(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn is_valid_tag_body(tag_body: &str) -> bool {
    !tag_body.is_empty()
        && !tag_body.starts_with('/')
        && !tag_body.ends_with('/')
        && !tag_body.contains("//")
        && tag_body.chars().any(|c| !c.is_ascii_digit() && c != '/')
        && tag_body.chars().any(char::is_alphanumeric)
}

fn emit_tag_tokens(raw_tag: &str, out: &mut Vec<String>) {
    let lowered = raw_tag.to_lowercase();
    out.push(format!("#{lowered}"));

    for seg in raw_tag.split('/') {
        for part in seg.split('-') {
            if !part.is_empty() {
                emit_identifier_tokens(part, out);
            }
        }
    }
}

fn emit_wikilink_tokens(inner: &str, out: &mut Vec<String>) {
    let (raw_dest, raw_alias) = match inner.find('|') {
        Some(idx) => (&inner[..idx], Some(&inner[idx + 1..])),
        None => (inner, None),
    };

    let (raw_target, raw_subpath) = match raw_dest.split_once('#') {
        Some((t, sub)) => (t.trim(), Some(sub.trim())),
        None => (raw_dest.trim(), None),
    };

    if !raw_target.is_empty() {
        let mut target_parts = Vec::new();
        tokenize_plain_words(raw_target, &mut target_parts);

        let norm_target = raw_target.to_lowercase();
        let preserve_whole = !norm_target.contains(char::is_whitespace)
            && !(target_parts.len() == 1 && target_parts[0] == norm_target);
        if preserve_whole && is_valid_token(&norm_target) {
            out.push(norm_target);
        }
        out.extend(target_parts);
    }

    if let Some(sub) = raw_subpath {
        let cleaned = sub.trim_start_matches(['#', '^']);
        if !cleaned.is_empty() {
            tokenize_plain_words(cleaned, out);
        }
    }

    if let Some(alias) = raw_alias {
        let trimmed = alias.trim();
        if !trimmed.is_empty() {
            tokenize_plain_words(trimmed, out);
        }
    }
}

fn tokenize_plain_words(s: &str, out: &mut Vec<String>) {
    let mut i = 0_usize;
    while i < s.len() {
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        if is_ident_char(ch) {
            let start = i;
            i += ch.len_utf8();
            while i < s.len() {
                let Some(next_ch) = s[i..].chars().next() else {
                    break;
                };
                if is_ident_char(next_ch) {
                    i += next_ch.len_utf8();
                } else {
                    break;
                }
            }
            emit_identifier_tokens(&s[start..i], out);
        } else {
            i += ch.len_utf8();
        }
    }
}

fn is_hex_color_literal(raw_tag: &str) -> bool {
    (raw_tag.len() == 6 || raw_tag.len() == 8) && raw_tag.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "a" | "an"
            | "and"
            | "are"
            | "as"
            | "at"
            | "be"
            | "been"
            | "but"
            | "by"
            | "can"
            | "could"
            | "do"
            | "for"
            | "from"
            | "had"
            | "has"
            | "have"
            | "how"
            | "if"
            | "in"
            | "into"
            | "is"
            | "it"
            | "its"
            | "no"
            | "not"
            | "of"
            | "on"
            | "only"
            | "or"
            | "our"
            | "over"
            | "should"
            | "so"
            | "than"
            | "that"
            | "the"
            | "their"
            | "them"
            | "then"
            | "there"
            | "these"
            | "they"
            | "this"
            | "those"
            | "through"
            | "to"
            | "under"
            | "up"
            | "was"
            | "were"
            | "what"
            | "when"
            | "where"
            | "which"
            | "who"
            | "why"
            | "will"
            | "with"
            | "would"
            | "your"
    )
}

fn stem_english_token(tok: &str) -> Option<String> {
    if !tok.is_ascii() || tok.len() < 4 || !tok.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    // Step 1: peel regular plural endings cleanly (`databases` -> `database`, `queries` -> `query`, `boxes` -> `box`).
    let after_plural: String = if let Some(base) = tok.strip_suffix("ies")
        && base.len() >= 3
    {
        format!("{base}y")
    } else if let Some(base) = tok.strip_suffix("es")
        && (base.ends_with('s')
            || base.ends_with('x')
            || base.ends_with('z')
            || base.ends_with("ch")
            || base.ends_with("sh"))
        && base.len() >= 3
    {
        base.to_string()
    } else if let Some(base) = tok.strip_suffix('s')
        && !tok.ends_with("ss")
        && !tok.ends_with("us")
        && base.len() >= 3
    {
        base.to_string()
    } else {
        tok.to_string()
    };

    // Step 2: peel derivational/inflectional suffix on the de-pluralized base.
    let stem = if let Some(base) = after_plural.strip_suffix("ization")
        && base.len() >= 3
    {
        format!("{base}ize")
    } else if let Some(base) = after_plural.strip_suffix("ation")
        && base.len() >= 3
    {
        base.to_string()
    } else if let Some(base) = after_plural.strip_suffix("ment")
        && base.len() >= 4
    {
        base.to_string()
    } else if let Some(base) = after_plural.strip_suffix("ness")
        && base.len() >= 4
    {
        base.to_string()
    } else if let Some(base) = after_plural.strip_suffix("ing")
        && base.len() >= 3
    {
        dedup_trailing_consonant(base)
    } else if let Some(base) = after_plural.strip_suffix("ed")
        && base.len() >= 3
    {
        dedup_trailing_consonant(base)
    } else if let Some(base) = after_plural.strip_suffix("ly")
        && base.len() >= 4
    {
        base.to_string()
    } else {
        after_plural
    };

    if stem.len() >= 3 && stem != tok {
        Some(stem)
    } else {
        None
    }
}

fn dedup_trailing_consonant(base: &str) -> String {
    let bytes = base.as_bytes();
    if bytes.len() >= 4 {
        let last = bytes[bytes.len() - 1];
        let prev = bytes[bytes.len() - 2];
        if last == prev && !matches!(last, b'l' | b's' | b'z') {
            return base[..base.len() - 1].to_string();
        }
    }
    base.to_string()
}

fn emit_identifier_tokens(ident: &str, out: &mut Vec<String>) {
    let start_len = out.len();
    let full_lower = ident.to_lowercase();
    for snake_seg in ident.split('_') {
        if snake_seg.is_empty() {
            continue;
        }
        split_camel_case(snake_seg, out);
    }
    // Always preserve the full lowercased identifier when splitting occurred (e.g. `mTLS` -> `mtls`,
    // `TypeScript` -> `typescript`, `GraphQL` -> `graphql`) so lowercase queries match cleanly.
    if out.len() > start_len + 1
        && is_valid_token(&full_lower)
        && !out[start_len..].iter().any(|t| t == &full_lower)
    {
        out.push(full_lower);
    }
}

fn split_camel_case(seg: &str, out: &mut Vec<String>) {
    let chars: Vec<(usize, char)> = seg.char_indices().collect();
    if chars.is_empty() {
        return;
    }

    let mut start = 0_usize;
    for idx in 1..chars.len() {
        let (_, prev) = chars[idx - 1];
        let (byte_pos, curr) = chars[idx];
        let next = chars.get(idx + 1).map(|&(_, c)| c);

        let is_boundary = ((prev.is_lowercase() || prev.is_numeric()) && curr.is_uppercase())
            || (prev.is_uppercase() && curr.is_uppercase() && next.is_some_and(char::is_lowercase));

        if is_boundary && byte_pos > start {
            push_normalized_token(&seg[start..byte_pos], out);
            start = byte_pos;
        }
    }

    if start < seg.len() {
        push_normalized_token(&seg[start..], out);
    }
}

fn push_normalized_token(raw: &str, out: &mut Vec<String>) {
    let lowered = raw.to_lowercase();
    if is_valid_token(&lowered) {
        out.push(lowered);
    }
}

fn is_valid_token(tok: &str) -> bool {
    if tok.is_empty() {
        return false;
    }
    let mut chars = tok.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // Drop single-character punctuation; keep single alphanumeric characters.
        return c.is_alphanumeric();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk<'a>(
        chunk_id: u32,
        doc_id: u32,
        title: &'a str,
        aliases: &'a [String],
        heading_path: &'a str,
        tags: &'a [String],
        body: &'a str,
    ) -> IndexedChunkInput<'a> {
        IndexedChunkInput {
            chunk_id,
            doc_id,
            title,
            aliases,
            heading_path,
            tags,
            body,
        }
    }

    #[test]
    fn tokenizer_handles_tags_wikilinks_camel_snake_unicode_and_punct() {
        let tokens = tokenize_text(
            "Explore #rust and #projects/obsidian_mcp with [[folder/MyNote#Section|Alias]] \
             getFirstLinkpathDest HTMLParser snake_case_var Café Über . ! ?",
        );

        assert!(tokens.contains(&"#rust".to_string()));
        assert!(tokens.contains(&"rust".to_string()));
        assert!(tokens.contains(&"#projects/obsidian_mcp".to_string()));
        assert!(tokens.contains(&"projects".to_string()));
        assert!(tokens.contains(&"obsidian".to_string()));
        assert!(tokens.contains(&"mcp".to_string()));

        assert!(tokens.contains(&"folder/mynote".to_string()));
        assert!(tokens.contains(&"folder".to_string()));
        assert!(tokens.contains(&"my".to_string()));
        assert!(tokens.contains(&"note".to_string()));
        assert!(tokens.contains(&"section".to_string()));
        assert!(tokens.contains(&"alias".to_string()));
        assert!(!tokens.contains(&"#section".to_string()));

        assert!(tokens.contains(&"get".to_string()));
        assert!(tokens.contains(&"first".to_string()));
        assert!(tokens.contains(&"linkpath".to_string()));
        assert!(tokens.contains(&"dest".to_string()));
        assert!(tokens.contains(&"html".to_string()));
        assert!(tokens.contains(&"parser".to_string()));
        assert!(tokens.contains(&"snake".to_string()));
        assert!(tokens.contains(&"case".to_string()));
        assert!(tokens.contains(&"var".to_string()));
        assert!(tokens.contains(&"café".to_string()));
        assert!(tokens.contains(&"über".to_string()));

        assert!(!tokens.contains(&".".to_string()));
        assert!(!tokens.contains(&"!".to_string()));
        assert!(!tokens.contains(&"?".to_string()));
    }

    #[test]
    fn bm25f_ranks_title_higher_than_body_and_respects_field_weights() {
        let mut idx = Bm25Index::default();
        let empty: Vec<String> = Vec::new();
        let alias_rust = vec!["rust".to_string()];
        let tag_rust = vec!["rust".to_string()];
        let nested_tag = vec!["systems/cargo".to_string()];

        // Keep total weighted doc lengths balanced so field weights determine rank:
        // Title (3.0) > Aliases (2.5) > Headings (2.0) > Tags (1.5) > Body (1.0).
        idx.rebuild([
            chunk(0, 0, "alpha", &empty, "", &empty, "rust beta gamma delta"),
            chunk(1, 1, "rust", &empty, "", &empty, "alpha beta gamma delta"),
            chunk(2, 2, "alpha", &alias_rust, "", &empty, "beta gamma"),
            chunk(3, 3, "alpha", &empty, "rust", &empty, "beta gamma"),
            chunk(4, 4, "alpha", &empty, "", &tag_rust, "beta"),
            chunk(5, 5, "alpha", &empty, "", &nested_tag, "beta"),
        ]);

        assert_eq!(idx.chunk_count(), 6);
        assert!(idx.term_count() > 0);

        let hits = idx.search("rust", None, 10);
        assert_eq!(hits.len(), 5);
        assert_eq!(hits[0].0, 1); // Title (3.0)
        assert_eq!(hits[1].0, 2); // Alias (2.5)
        assert_eq!(hits[2].0, 3); // Heading (2.0)
        assert_eq!(hits[3].0, 4); // Tag (1.5)
        assert_eq!(hits[4].0, 0); // Body (1.0)
        assert!(hits.windows(2).all(|w| w[0].1 > w[1].1));

        // Nested tag query matches frontmatter/metadata tags even without leading `#`.
        let tag_hits = idx.search("#systems/cargo", None, 5);
        assert_eq!(tag_hits[0].0, 5);
    }

    #[test]
    fn bm25f_respects_allowed_mask_limit_and_deterministic_tie_break() {
        let mut idx = Bm25Index::default();
        let empty: Vec<String> = Vec::new();

        idx.rebuild([
            chunk(0, 0, "Alpha", &empty, "", &empty, "obsidian graph"),
            chunk(1, 1, "Beta", &empty, "", &empty, "obsidian graph"),
            chunk(2, 2, "Gamma", &empty, "", &empty, "obsidian graph"),
        ]);

        let all = idx.search("obsidian", None, 10);
        assert_eq!(
            all.iter().map(|&(id, _)| id).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );

        let masked = idx.search("obsidian", Some(&[false, true, true]), 1);
        assert_eq!(masked.len(), 1);
        assert_eq!(masked[0].0, 1);

        assert!(idx.search("", None, 10).is_empty());
        assert!(idx.search("obsidian", None, 0).is_empty());
    }

    #[test]
    fn bm25f_roundtrips_serde_and_handles_sparse_chunk_ids() {
        let mut idx = Bm25Index::default();
        let empty: Vec<String> = Vec::new();
        idx.rebuild([
            chunk(10_000_000, 0, "Sparse", &empty, "", &empty, "merkle tree"),
            chunk(42, 1, "Dense", &empty, "", &empty, "merkle"),
        ]);

        let bytes = serde_json::to_vec(&idx).expect("serialize");
        let restored: Bm25Index = serde_json::from_slice(&bytes).expect("deserialize");

        let hits = restored.search("merkle tree", None, 5);
        assert_eq!(hits[0].0, 10_000_000);
        assert_eq!(hits[1].0, 42);

        // Rebuild replaces previous index contents cleanly.
        restored_rebuild_check();
    }

    fn restored_rebuild_check() {
        let mut idx = Bm25Index::default();
        let empty: Vec<String> = Vec::new();
        idx.rebuild([chunk(0, 0, "Old", &empty, "", &empty, "legacy token")]);
        assert_eq!(idx.search("legacy", None, 5).len(), 1);

        idx.rebuild([chunk(0, 0, "New", &empty, "", &empty, "fresh token")]);
        assert!(idx.search("legacy", None, 5).is_empty());
        assert_eq!(idx.search("fresh", None, 5).len(), 1);

        // NFD vs NFC Unicode equivalence.
        let nfd = "Cafe\u{0301}";
        let nfc = "café";
        assert_eq!(tokenize_text(nfd), tokenize_text(nfc));

        // Dual-emitted lowercase camelCase identifiers (`mtls`, `typescript`, `graphql`) match.
        let mut camel_idx = Bm25Index::default();
        camel_idx.rebuild([
            chunk(
                0,
                0,
                "Service Mesh Architecture",
                &empty,
                "Security",
                &empty,
                "Configure mTLS and TypeScript client over GraphQL.",
            ),
            chunk(
                1,
                1,
                "Caching Guide",
                &empty,
                "",
                &empty,
                "Databases optimize embedding queries.",
            ),
        ]);
        assert_eq!(camel_idx.search("mtls", None, 5)[0].0, 0);
        assert_eq!(camel_idx.search("typescript", None, 5)[0].0, 0);
        assert_eq!(camel_idx.search("graphql", None, 5)[0].0, 0);
        // Stemming & stopword downweighting.
        assert_eq!(camel_idx.search("the database embeddings", None, 5)[0].0, 1);

        // Incremental upsert / remove updates BM25 cleanly without full rebuild.
        camel_idx.upsert_doc_chunks(
            1,
            [chunk(
                1,
                1,
                "Caching v2",
                &empty,
                "",
                &empty,
                "PostgreSQL indexing works great.",
            )],
        );
        assert_eq!(camel_idx.search("postgresql", None, 5)[0].0, 1);
        camel_idx.remove_doc_chunks(1);
        assert!(camel_idx.search("postgresql", None, 5).is_empty());
    }
}
