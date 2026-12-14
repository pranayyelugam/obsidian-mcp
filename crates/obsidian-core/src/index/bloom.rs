#![forbid(unsafe_code)]

use crate::error::{VaultError, VaultResult};
use regex_syntax::ParserBuilder;
use regex_syntax::hir::{Class, Hir, HirKind};
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};

const BLOOM_K: u8 = 4;
const BITS_PER_TRIGRAM: f64 = 6.24;
const BITS_PER_BLOCK: usize = 512;
const BYTES_PER_BLOCK: usize = 64;
const MIN_BLOCKS: usize = 1;
const MAX_BLOCKS: usize = 256;
const MAX_CLASS_EXPAND: usize = 8;
const MAX_CONCAT_PATHS: usize = 16;
const MAX_REGEX_NEST_LIMIT: u32 = 64;

const SEED_H1: u64 = 0x9e37_79b9_7f4a_7c15;
const SEED_H2: u64 = 0xbf58_476d_1ce4_e5b9;

/// Pure-safe 512-bit (`[u64; 8]`) cache-line-blocked trigram Bloom filter.
///
/// Targets ~5% false-positive rate per single trigram (`k = 4`, ~6.24 bits/trigram),
/// yielding `< 0.02%` FPR for 3-trigram substrings with zero false negatives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedTrigramBloom {
    blocks: Vec<[u64; 8]>,
    k: u8,
}

#[inline]
const fn pack_trigram(tri: [u8; 3]) -> u32 {
    (tri[0] as u32) | ((tri[1] as u32) << 8) | ((tri[2] as u32) << 16)
}

#[inline]
const fn fmix64(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

#[inline]
fn trigram_hashes(tri: [u8; 3]) -> (u64, u64) {
    let packed = u64::from(pack_trigram(tri));
    let h1 = fmix64(packed ^ SEED_H1);
    let h2 = fmix64(h1 ^ SEED_H2);
    (h1, h2)
}

impl BlockedTrigramBloom {
    /// Builds a blocked Bloom filter over all unique lowercased UTF-8 3-byte trigrams of `text`.
    #[must_use]
    pub fn build_from_text(text: &str) -> Self {
        let lower = text.to_lowercase();
        let bytes = lower.as_bytes();
        let mut unique: FxHashSet<u32> = FxHashSet::default();
        if bytes.len() >= 3 {
            unique.reserve(bytes.len().saturating_sub(2).min(40_960));
            for window in bytes.windows(3) {
                unique.insert(pack_trigram([window[0], window[1], window[2]]));
            }
        }
        let unique_count = unique.len();

        let bits_needed = (unique_count as f64 * BITS_PER_TRIGRAM).ceil() as usize;
        let block_count = bits_needed
            .div_ceil(BITS_PER_BLOCK)
            .clamp(MIN_BLOCKS, MAX_BLOCKS);

        let mut bloom = Self {
            blocks: vec![[0u64; 8]; block_count],
            k: BLOOM_K,
        };

        for packed in unique {
            bloom.insert_trigram([
                (packed & 0xff) as u8,
                ((packed >> 8) & 0xff) as u8,
                ((packed >> 16) & 0xff) as u8,
            ]);
        }

        bloom
    }

    #[inline]
    fn insert_trigram(&mut self, tri: [u8; 3]) {
        let (h1, h2) = trigram_hashes(tri);
        let block_idx = (h1 as usize) % self.blocks.len();
        let block = &mut self.blocks[block_idx];
        let mut x = h2 as usize;
        let mut y = ((h2 >> 32) as usize) | 1;
        for i in 0..usize::from(self.k) {
            let bit = x & 511;
            block[bit >> 6] |= 1u64 << (bit & 63);
            x = x.wrapping_add(y);
            y = y.wrapping_add(i);
        }
    }

    /// Returns `true` if `tri` may be present in the indexed text (`false` guarantees absence).
    #[must_use]
    pub fn contains_trigram(&self, tri: [u8; 3]) -> bool {
        if self.blocks.is_empty() {
            return true;
        }
        let (h1, h2) = trigram_hashes(tri);
        let block_idx = (h1 as usize) % self.blocks.len();
        let block = &self.blocks[block_idx];
        let mut x = h2 as usize;
        let mut y = ((h2 >> 32) as usize) | 1;
        for i in 0..usize::from(self.k) {
            let bit = x & 511;
            if (block[bit >> 6] & (1u64 << (bit & 63))) == 0 {
                return false;
            }
            x = x.wrapping_add(y);
            y = y.wrapping_add(i);
        }
        true
    }

    /// Returns `true` if every 3-byte trigram in `lower_utf8` may be present.
    /// Slices shorter than 3 bytes return `true` (cannot be pruned).
    #[must_use]
    pub fn contains_literal_bytes(&self, lower_utf8: &[u8]) -> bool {
        lower_utf8
            .windows(3)
            .all(|w| self.contains_trigram([w[0], w[1], w[2]]))
    }

    /// Returns the serialized filter payload size in bytes (`block_count() * 64`).
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.blocks.len() * BYTES_PER_BLOCK
    }

    /// Returns the number of 512-bit cache-line blocks allocated.
    #[must_use]
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
}

/// Boolean trigram query extracted from an exact needle or regex HIR for Stage-1 pruning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrigramQuery {
    Any,
    All(Vec<[u8; 3]>),
    And(Vec<TrigramQuery>),
    Or(Vec<TrigramQuery>),
}

impl TrigramQuery {
    /// Evaluates whether a note's [`BlockedTrigramBloom`] can possibly satisfy this query.
    #[must_use]
    pub fn matches(&self, bloom: &BlockedTrigramBloom) -> bool {
        match self {
            Self::Any => true,
            Self::All(tris) => tris.iter().all(|&tri| bloom.contains_trigram(tri)),
            Self::And(subs) => subs.iter().all(|q| q.matches(bloom)),
            Self::Or(subs) => subs.iter().any(|q| q.matches(bloom)),
        }
    }

    /// Returns `true` if this query is [`TrigramQuery::Any`] (performs no pruning).
    #[must_use]
    pub fn is_any(&self) -> bool {
        matches!(self, Self::Any)
    }
}

fn trigrams_from_lower_bytes(lower_bytes: &[u8]) -> TrigramQuery {
    if lower_bytes.len() < 3 {
        return TrigramQuery::Any;
    }
    let tris = lower_bytes.windows(3).map(|w| [w[0], w[1], w[2]]).collect();
    TrigramQuery::All(tris)
}

/// Extracts a [`TrigramQuery`] for exact (case-insensitive) substring search.
#[must_use]
pub fn extract_trigram_query_for_exact(needle: &str) -> TrigramQuery {
    let lower = needle.to_lowercase();
    trigrams_from_lower_bytes(lower.as_bytes())
}

/// Returns `true` if `c` has context-independent, predictable lowercase mapping
/// for class expansion (`K` -> `'k'` matches `text.to_lowercase()`).
fn is_safe_trigram_char(c: char) -> bool {
    if c.is_ascii() {
        return true;
    }
    if matches!(c, 'ß' | 'ẞ' | 'İ' | 'Σ' | 'σ' | 'ς') {
        return false;
    }
    // Kelvin sign U+212A lowercases deterministically to ASCII 'k' in Rust `str::to_lowercase()`,
    // matching how `BlockedTrigramBloom::build_from_text` indexes source text.
    if c == '\u{212A}' {
        return true;
    }
    let mut iter = c.to_lowercase();
    match (iter.next(), iter.next()) {
        (Some(lc), None) => lc.len_utf8() == c.len_utf8(),
        _ => false,
    }
}

/// Converts a regex `Literal` byte slice into safe lowercased UTF-8 bytes, or `None`
/// if non-UTF-8 or containing characters whose case folding can alter byte lengths/context.
fn safe_literal_lower_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let s = std::str::from_utf8(bytes).ok()?;
    if s.is_ascii() {
        return Some(bytes.iter().map(u8::to_ascii_lowercase).collect());
    }
    if !s.chars().all(is_safe_trigram_char) {
        return None;
    }
    Some(s.to_lowercase().into_bytes())
}

/// Expands a `Class` into deduplicated lowercased UTF-8 byte alternatives if it has `<= 8`
/// single-character alternatives and all characters are safe for trigram extraction.
fn expand_small_class(class: &Class) -> Option<Vec<Vec<u8>>> {
    let mut alts: Vec<Vec<u8>> = Vec::new();
    match class {
        Class::Unicode(cls) => {
            let mut total: usize = 0;
            for range in cls.iter() {
                let count = (u32::from(range.end()) - u32::from(range.start()) + 1) as usize;
                total = total.saturating_add(count);
                if total > MAX_CLASS_EXPAND {
                    return None;
                }
            }
            for range in cls.iter() {
                for ch in range.start()..=range.end() {
                    if !is_safe_trigram_char(ch) {
                        return None;
                    }
                    let lower_bytes = if ch.is_ascii() {
                        vec![(ch as u8).to_ascii_lowercase()]
                    } else {
                        ch.to_lowercase().to_string().into_bytes()
                    };
                    if !alts.contains(&lower_bytes) {
                        alts.push(lower_bytes);
                    }
                }
            }
        }
        Class::Bytes(cls) => {
            let mut total: usize = 0;
            for range in cls.iter() {
                let count = usize::from(range.end()) - usize::from(range.start()) + 1;
                total = total.saturating_add(count);
                if total > MAX_CLASS_EXPAND {
                    return None;
                }
            }
            for range in cls.iter() {
                for b in range.start()..=range.end() {
                    if !b.is_ascii() {
                        return None;
                    }
                    let lower = vec![b.to_ascii_lowercase()];
                    if !alts.contains(&lower) {
                        alts.push(lower);
                    }
                }
            }
        }
    }

    if alts.is_empty() { None } else { Some(alts) }
}

fn flush_concat_buffers(bufs: &mut Vec<Vec<u8>>) -> TrigramQuery {
    let taken = std::mem::replace(bufs, vec![Vec::new()]);
    if taken.is_empty() || taken.iter().any(|b| b.len() < 3) {
        return TrigramQuery::Any;
    }
    if taken.len() == 1 {
        return trigrams_from_lower_bytes(&taken[0]);
    }
    let branches: Vec<TrigramQuery> = taken.iter().map(|b| trigrams_from_lower_bytes(b)).collect();
    if branches.iter().any(TrigramQuery::is_any) {
        TrigramQuery::Any
    } else {
        TrigramQuery::Or(branches)
    }
}

fn push_query(and_items: &mut Vec<TrigramQuery>, q: TrigramQuery) {
    match q {
        TrigramQuery::Any => {}
        TrigramQuery::And(nested) => {
            for item in nested {
                push_query(and_items, item);
            }
        }
        other => and_items.push(other),
    }
}

fn process_concat_slice(items: &[Hir], bufs: &mut Vec<Vec<u8>>, and_items: &mut Vec<TrigramQuery>) {
    for item in items {
        match item.kind() {
            HirKind::Capture(cap) => {
                process_concat_node(&cap.sub, bufs, and_items);
            }
            HirKind::Concat(inner) => {
                process_concat_slice(inner, bufs, and_items);
            }
            HirKind::Literal(lit) => {
                if let Some(lower) = safe_literal_lower_bytes(&lit.0) {
                    for b in bufs.iter_mut() {
                        b.extend_from_slice(&lower);
                    }
                } else {
                    let flushed = flush_concat_buffers(bufs);
                    push_query(and_items, flushed);
                }
            }
            HirKind::Class(cls) => {
                if let Some(alts) = expand_small_class(cls) {
                    if bufs.len().saturating_mul(alts.len()) <= MAX_CONCAT_PATHS {
                        let mut next = Vec::with_capacity(bufs.len() * alts.len());
                        for prefix in bufs.iter() {
                            for alt in &alts {
                                let mut combined = Vec::with_capacity(prefix.len() + alt.len());
                                combined.extend_from_slice(prefix);
                                combined.extend_from_slice(alt);
                                next.push(combined);
                            }
                        }
                        *bufs = next;
                    } else {
                        let flushed = flush_concat_buffers(bufs);
                        push_query(and_items, flushed);
                        *bufs = alts;
                    }
                } else {
                    let flushed = flush_concat_buffers(bufs);
                    push_query(and_items, flushed);
                }
            }
            _ => {
                let flushed = flush_concat_buffers(bufs);
                push_query(and_items, flushed);
                let sub_q = extract_from_hir(item);
                push_query(and_items, sub_q);
            }
        }
    }
}

fn process_concat_node(node: &Hir, bufs: &mut Vec<Vec<u8>>, and_items: &mut Vec<TrigramQuery>) {
    process_concat_slice(std::slice::from_ref(node), bufs, and_items);
}

fn extract_from_hir(hir: &Hir) -> TrigramQuery {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => TrigramQuery::Any,
        HirKind::Literal(lit) => match safe_literal_lower_bytes(&lit.0) {
            Some(lower) => trigrams_from_lower_bytes(&lower),
            None => TrigramQuery::Any,
        },
        HirKind::Class(cls) => match expand_small_class(cls) {
            Some(alts) if alts.len() == 1 => trigrams_from_lower_bytes(&alts[0]),
            _ => TrigramQuery::Any,
        },
        HirKind::Capture(cap) => extract_from_hir(&cap.sub),
        HirKind::Repetition(rep) => {
            if rep.min == 0 {
                TrigramQuery::Any
            } else {
                extract_from_hir(&rep.sub)
            }
        }
        HirKind::Alternation(subs) => {
            if subs.is_empty() {
                return TrigramQuery::Any;
            }
            let mut branches = Vec::with_capacity(subs.len());
            for sub in subs {
                let q = extract_from_hir(sub);
                if q.is_any() {
                    return TrigramQuery::Any;
                }
                branches.push(q);
            }
            if branches.len() == 1 {
                branches.pop().unwrap_or(TrigramQuery::Any)
            } else {
                TrigramQuery::Or(branches)
            }
        }
        HirKind::Concat(subs) => {
            let mut bufs = vec![Vec::new()];
            let mut and_items = Vec::new();
            process_concat_slice(subs, &mut bufs, &mut and_items);
            let tail = flush_concat_buffers(&mut bufs);
            push_query(&mut and_items, tail);

            match and_items.len() {
                0 => TrigramQuery::Any,
                1 => and_items.pop().unwrap_or(TrigramQuery::Any),
                _ => TrigramQuery::And(and_items),
            }
        }
    }
}

/// Parses `pattern` via `regex_syntax` (nest limit 64) and extracts a conservative
/// [`TrigramQuery`] for Stage-1 Bloom pruning with zero false negatives.
pub fn extract_trigram_query_for_regex(pattern: &str) -> VaultResult<TrigramQuery> {
    let hir = ParserBuilder::new()
        .nest_limit(MAX_REGEX_NEST_LIMIT)
        .build()
        .parse(pattern)
        .map_err(|e| VaultError::validation(format!("Invalid regex pattern: {e}")))?;
    Ok(extract_from_hir(&hir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn bloom_sizing_and_fpr_targets() {
        let empty = BlockedTrigramBloom::build_from_text("");
        assert_eq!(empty.block_count(), 1);
        assert_eq!(empty.byte_len(), 64);

        // ~1,038 unique trigrams -> 13 blocks = 832 bytes (~6.24 bits/trigram).
        let mut text_1k = String::with_capacity(1100);
        for a in 0..26u8 {
            for d in 0..10u8 {
                text_1k.push((b'a' + a) as char);
                text_1k.push((b'a' + (a + d * 3) % 26) as char);
                text_1k.push((b'0' + d) as char);
                text_1k.push(' ');
            }
        }
        let bloom_1k = BlockedTrigramBloom::build_from_text(&text_1k);
        assert!(bloom_1k.block_count() >= 12 && bloom_1k.block_count() <= 16);
        assert!(bloom_1k.byte_len() >= 768 && bloom_1k.byte_len() <= 1024);

        // Repeated 26-char pattern only has 26 unique trigrams -> stays tiny (1 block).
        let repeating_26: String = (0..1002).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        assert_eq!(
            BlockedTrigramBloom::build_from_text(&repeating_26).block_count(),
            1
        );

        // Repetitive text with only 4 unique trigrams stays tiny (1 block).
        let repetitive = "abcd".repeat(20_000);
        assert_eq!(
            BlockedTrigramBloom::build_from_text(&repetitive).block_count(),
            1
        );

        // Truly huge note with >21,000 unique trigrams clamps at 256 blocks = 16 KiB.
        let mut huge = String::with_capacity(60_000);
        for i in 0..17_576usize {
            let c0 = (b'a' + (i % 26) as u8) as char;
            let c1 = (b'a' + ((i / 26) % 26) as u8) as char;
            let c2 = (b'a' + ((i / 676) % 26) as u8) as char;
            let c3 = (b'0' + (i % 10) as u8) as char;
            huge.push(c0);
            huge.push(c1);
            huge.push(c2);
            huge.push(c3);
            huge.push(' ');
        }
        let bloom_huge = BlockedTrigramBloom::build_from_text(&huge);
        assert_eq!(bloom_huge.block_count(), 256);
        assert_eq!(bloom_huge.byte_len(), 16 * 1024);
    }

    #[test]
    fn bloom_zero_false_negatives_and_low_fpr() {
        // Build a ~1,038-unique-trigram note using distinct 3-char tokens separated by spaces.
        let mut note = String::with_capacity(1100);
        for a in 0..26u8 {
            for d in 0..10u8 {
                note.push((b'a' + a) as char);
                note.push((b'a' + (a + d * 3) % 26) as char);
                note.push((b'0' + d) as char);
                note.push(' ');
            }
        }
        let bloom = BlockedTrigramBloom::build_from_text(&note);
        assert!(bloom.byte_len() >= 832 && bloom.byte_len() <= 1024);

        // Every trigram present in note must match.
        let lower = note.to_lowercase();
        for w in lower.as_bytes().windows(3) {
            assert!(bloom.contains_trigram([w[0], w[1], w[2]]));
        }
        assert!(bloom.contains_literal_bytes(&lower.as_bytes()[..12]));
        assert!(bloom.contains_literal_bytes(b"a0")); // < 3 bytes never prunes

        // Measure empirical single-trigram FPR on disjoint symbols.
        let mut fp = 0usize;
        let trials = 2000usize;
        for i in 0..trials {
            let b0 = b'A' + (i % 26) as u8;
            let b1 = b'A' + ((i / 26) % 26) as u8;
            let b2 = b'!' + ((i / 676) % 10) as u8;
            if bloom.contains_trigram([b0, b1, b2]) {
                fp += 1;
            }
        }
        let fpr = fp as f64 / trials as f64;
        assert!(fpr < 0.08, "unexpectedly high single-trigram FPR: {fpr}");
    }

    #[test]
    fn exact_query_extraction() {
        assert_eq!(extract_trigram_query_for_exact("ab"), TrigramQuery::Any);
        assert_eq!(
            extract_trigram_query_for_exact("Rust"),
            TrigramQuery::All(vec![*b"rus", *b"ust"])
        );

        let bloom = BlockedTrigramBloom::build_from_text("Learning Rust programming");
        assert!(extract_trigram_query_for_exact("RUST").matches(&bloom));
        assert!(extract_trigram_query_for_exact("ru").matches(&bloom));
        assert!(!extract_trigram_query_for_exact("python").matches(&bloom));
    }

    #[test]
    fn regex_hir_extraction_and_pruning() {
        let bloom = BlockedTrigramBloom::build_from_text("Note about Obsidian Vault and ſtop");

        // Pure ASCII-folding case-insensitive pattern fuses into single All(trigrams).
        let q_ci_vault = extract_trigram_query_for_regex(r"(?i)vault").unwrap();
        assert_eq!(
            q_ci_vault,
            TrigramQuery::All(vec![*b"vau", *b"aul", *b"ult"])
        );
        assert!(q_ci_vault.matches(&bloom));

        // Case-insensitive 's' includes Unicode long-s 'ſ', preserving zero false negatives.
        let q_ci_obs = extract_trigram_query_for_regex(r"(?i)obsidian").unwrap();
        assert!(q_ci_obs.matches(&bloom));
        let bloom_long_s = BlockedTrigramBloom::build_from_text("obſidian");
        assert!(q_ci_obs.matches(&bloom_long_s));

        // Concat with wildcard & lookaround.
        let q_concat = extract_trigram_query_for_regex(r"^Note.*vault\s+\w+").unwrap();
        assert!(q_concat.matches(&bloom));
        let q_miss = extract_trigram_query_for_regex(r"^Note.*missing").unwrap();
        assert!(!q_miss.matches(&bloom));

        // Alternation: collapses to Any if a branch has < 3 bytes.
        let q_alt_any = extract_trigram_query_for_regex(r"obsidian|ok").unwrap();
        assert!(q_alt_any.is_any());

        // Alternation with long branches.
        let q_alt = extract_trigram_query_for_regex(r"obsidian|python").unwrap();
        assert!(q_alt.matches(&bloom));
        let q_alt_miss = extract_trigram_query_for_regex(r"haskell|python").unwrap();
        assert!(!q_alt_miss.matches(&bloom));

        // Tiny class fusion.
        let q_cls = extract_trigram_query_for_regex(r"va[uw]lt").unwrap();
        assert!(q_cls.matches(&bloom));

        // Long-s (?i)stop must not falsely prune "ſtop".
        let q_long_s = extract_trigram_query_for_regex(r"(?i)stop").unwrap();
        assert!(q_long_s.matches(&bloom));

        // Case-insensitive 'k'/'K' (including Kelvin sign U+212A in regex_syntax) must keep full pruning.
        let q_ci_wiki = extract_trigram_query_for_regex(r"(?i)wiki").unwrap();
        assert_eq!(q_ci_wiki, TrigramQuery::All(vec![*b"wik", *b"iki"]));
        let q_ci_k8s = extract_trigram_query_for_regex(r"(?i)k8s").unwrap();
        assert!(!q_ci_k8s.is_any());
        assert!(q_ci_k8s.matches(&BlockedTrigramBloom::build_from_text(
            "Kubernetes k8s cluster"
        )));
        assert!(!q_ci_k8s.matches(&BlockedTrigramBloom::build_from_text(
            "Unrelated Python doc"
        )));

        // Unsafe Unicode expansion like İ / ß safely degrades to Any (0 false negatives).
        let bloom_tr = BlockedTrigramBloom::build_from_text("İstanbul Straße");
        let q_i_dot = extract_trigram_query_for_regex("İst").unwrap();
        assert!(q_i_dot.is_any());
        assert!(q_i_dot.matches(&bloom_tr));
        let q_ss = extract_trigram_query_for_regex("Straße").unwrap();
        assert!(q_ss.is_any());
        assert!(q_ss.matches(&bloom_tr));
    }

    #[test]
    fn regex_validation_and_nest_limit_errors() {
        let err = extract_trigram_query_for_regex(r"[unclosed").unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);

        let deep = format!("{}a{}", "(".repeat(70), ")".repeat(70));
        let deep_err = extract_trigram_query_for_regex(&deep).unwrap_err();
        assert_eq!(deep_err.code, ErrorCode::ValidationError);
    }
}
