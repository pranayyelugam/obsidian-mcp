use std::borrow::Cow;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

const WEIGHT_TITLE: f32 = 3.0;
const WEIGHT_ALIASES: f32 = 2.5;
const WEIGHT_HEADINGS: f32 = 2.0;
const WEIGHT_TAGS: f32 = 1.5;
const WEIGHT_BODY: f32 = 1.0;

const BM25_K1: f32 = 1.2;
const BM25_B: f32 = 0.75;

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

/// BM25F inverted index with field-weighted postings and deterministic scoring.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Bm25Index {
    postings: FxHashMap<String, Vec<(u32, f32)>>,
    chunk_norm_lens: Vec<f32>,
    extra_norm_lens: FxHashMap<u32, f32>,
    avg_doc_len: f32,
    num_chunks: usize,
}

impl Bm25Index {
    /// Rebuilds the entire BM25F index from an iterator of chunk inputs.
    pub fn rebuild<'a, I>(&mut self, chunks: I)
    where
        I: IntoIterator<Item = IndexedChunkInput<'a>>,
    {
        self.postings.clear();
        self.chunk_norm_lens.clear();
        self.extra_norm_lens.clear();
        self.avg_doc_len = 0.0;
        self.num_chunks = 0;

        let mut chunk_lengths: Vec<(u32, f32)> = Vec::new();
        let mut total_doc_len = 0.0_f64;
        let mut max_chunk_id = 0_u32;

        for chunk in chunks {
            self.num_chunks += 1;
            max_chunk_id = max_chunk_id.max(chunk.chunk_id);

            let mut term_weights: FxHashMap<String, f32> = FxHashMap::default();
            let mut doc_len = 0.0_f32;

            doc_len += accumulate_field_tokens(chunk.title, WEIGHT_TITLE, &mut term_weights);
            for alias in chunk.aliases {
                doc_len += accumulate_field_tokens(alias, WEIGHT_ALIASES, &mut term_weights);
            }
            doc_len +=
                accumulate_field_tokens(chunk.heading_path, WEIGHT_HEADINGS, &mut term_weights);
            for tag in chunk.tags {
                let trimmed = tag.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with('#') {
                    doc_len += accumulate_field_tokens(trimmed, WEIGHT_TAGS, &mut term_weights);
                } else {
                    let prefixed = format!("#{trimmed}");
                    doc_len += accumulate_field_tokens(&prefixed, WEIGHT_TAGS, &mut term_weights);
                }
            }
            doc_len += accumulate_field_tokens(chunk.body, WEIGHT_BODY, &mut term_weights);

            total_doc_len += f64::from(doc_len);
            chunk_lengths.push((chunk.chunk_id, doc_len));

            for (term, weighted_tf) in term_weights {
                self.postings
                    .entry(term)
                    .or_default()
                    .push((chunk.chunk_id, weighted_tf));
            }
        }

        if self.num_chunks == 0 {
            return;
        }

        self.avg_doc_len = (total_doc_len / self.num_chunks as f64) as f32;

        for list in self.postings.values_mut() {
            list.sort_by_key(|&(chunk_id, _)| chunk_id);
        }

        let max_id_usize = max_chunk_id as usize;
        let use_dense = max_id_usize < MAX_DENSE_CHUNK_VEC
            && max_id_usize <= self.num_chunks.saturating_mul(8).saturating_add(64);

        if use_dense {
            self.chunk_norm_lens.resize(max_id_usize + 1, 1.0);
        }

        for (chunk_id, dl) in chunk_lengths {
            let norm = if self.avg_doc_len > 0.0 {
                dl / self.avg_doc_len
            } else {
                1.0
            };
            if use_dense {
                self.chunk_norm_lens[chunk_id as usize] = norm;
            } else {
                self.extra_norm_lens.insert(chunk_id, norm);
            }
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

        let query_tokens = tokenize_text(query);
        if query_tokens.is_empty() {
            return Vec::new();
        }

        let n = self.num_chunks as f32;
        let mut scores: FxHashMap<u32, f32> = FxHashMap::default();

        for term in &query_tokens {
            let Some(posting_list) = self.postings.get(term) else {
                continue;
            };
            let df = posting_list.len() as f32;
            let idf = (((n - df + 0.5) / (df + 0.5)) + 1.0).ln();

            for &(chunk_id, weighted_tf) in posting_list {
                if let Some(mask) = allowed_chunks
                    && !mask.get(chunk_id as usize).copied().unwrap_or(false)
                {
                    continue;
                }

                let norm_len = self
                    .chunk_norm_lens
                    .get(chunk_id as usize)
                    .copied()
                    .or_else(|| self.extra_norm_lens.get(&chunk_id).copied())
                    .unwrap_or(1.0);

                let denom = weighted_tf + BM25_K1 * (1.0 - BM25_B + BM25_B * norm_len);
                if denom > 0.0 {
                    let contrib = idf * ((weighted_tf * (BM25_K1 + 1.0)) / denom);
                    *scores.entry(chunk_id).or_insert(0.0) += contrib;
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

    /// Returns the number of unique indexed terms.
    pub fn term_count(&self) -> usize {
        self.postings.len()
    }

    /// Returns the number of indexed chunks.
    pub fn chunk_count(&self) -> usize {
        self.num_chunks
    }
}

fn accumulate_field_tokens(
    text: &str,
    weight: f32,
    term_weights: &mut FxHashMap<String, f32>,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let tokens = tokenize_text(text);
    let count = tokens.len() as f32;
    for token in tokens {
        *term_weights.entry(token).or_insert(0.0) += weight;
    }
    count * weight
}

/// Tokenizes text for Obsidian search:
/// - preserves `#tag` and `#nested/tag` (and emits split segments),
/// - preserves `[[wikilink]]` targets (and emits split segments, subpath, and alias tokens),
/// - splits `camelCase` and `snake_case`,
/// - lowercases Unicode tokens,
/// - drops single-character punctuation.
pub fn tokenize_text(text: &str) -> Vec<String> {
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

    while i < s.len() {
        // 1. Wikilinks: `![[...]]` or `[[...]]`
        let is_embed_wiki = bytes[i..].starts_with(b"![[");
        if is_embed_wiki || bytes[i..].starts_with(b"[[") {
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

        // 2. Inline tags: `#tag` or `#nested/tag`
        if ch == '#' && is_tag_boundary(s, i) {
            let body_start = i + 1;
            let body_end = scan_tag_body_end(s, body_start);
            if body_end > body_start {
                let raw_tag = s[body_start..body_end].trim_end_matches('/');
                if is_valid_tag_body(raw_tag) {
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

fn emit_identifier_tokens(ident: &str, out: &mut Vec<String>) {
    for snake_seg in ident.split('_') {
        if snake_seg.is_empty() {
            continue;
        }
        split_camel_case(snake_seg, out);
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
    }
}
