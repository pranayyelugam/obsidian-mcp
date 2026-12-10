use std::path::Path;

use model2vec_rs::model::StaticModel;
use pulp::{Arch, Simd, WithSimd, bytemuck};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};

/// Abstraction over local or test text embedding providers.
pub trait Embedder: Send + Sync {
    /// Stable identifier of the embedding model (used for cache validation).
    fn model_id(&self) -> &str;

    /// Output vector dimensionality (`0` when disabled).
    fn dim(&self) -> usize;

    /// Whether semantic embedding is active.
    fn is_enabled(&self) -> bool;

    /// Embed a batch of chunk texts into L2-normalized vectors.
    fn embed_batch(&self, texts: &[String]) -> VaultResult<Vec<Vec<f32>>>;

    /// Embed a single search query into an L2-normalized vector.
    fn embed_query(&self, query: &str) -> VaultResult<Vec<f32>>;
}

/// Disabled embedder used when semantic indexing is turned off or no local model is configured.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopEmbedder;

impl Embedder for NoopEmbedder {
    fn model_id(&self) -> &str {
        "none"
    }

    fn dim(&self) -> usize {
        0
    }

    fn is_enabled(&self) -> bool {
        false
    }

    fn embed_batch(&self, texts: &[String]) -> VaultResult<Vec<Vec<f32>>> {
        Ok(vec![Vec::new(); texts.len()])
    }

    fn embed_query(&self, _query: &str) -> VaultResult<Vec<f32>> {
        Ok(Vec::new())
    }
}

/// Local static Model2Vec embedder loaded strictly from disk (`local-only` mode).
#[derive(Debug, Clone)]
pub struct PotionLocalEmbedder {
    model: StaticModel,
    model_id: String,
}

impl PotionLocalEmbedder {
    /// Load and int8-quantize a local Model2Vec model directory without network access.
    pub fn load_from_dir(model_dir: &Path, model_id: &str) -> VaultResult<Self> {
        let model = StaticModel::from_pretrained(model_dir, None, None, None)
            .map_err(|e| {
                VaultError::internal(format!(
                    "failed to load local embedding model '{model_id}': {e}"
                ))
            })?
            .quantize_int8();

        Ok(Self {
            model,
            model_id: model_id.to_string(),
        })
    }

    /// Encode a batch of texts into L2-normalized `f32` embeddings.
    pub fn encode(&self, texts: &[String]) -> Vec<Vec<f32>> {
        if texts.is_empty() {
            return Vec::new();
        }
        let mut embeddings = self.model.encode(texts);
        for vec in &mut embeddings {
            l2_normalize(vec);
        }
        embeddings
    }

    /// Encode a single text into an L2-normalized `f32` embedding.
    pub fn encode_single(&self, text: &str) -> Vec<f32> {
        let mut embedding = self.model.encode_single(text);
        l2_normalize(&mut embedding);
        embedding
    }
}

impl Embedder for PotionLocalEmbedder {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn dim(&self) -> usize {
        self.model.dim()
    }

    fn is_enabled(&self) -> bool {
        true
    }

    fn embed_batch(&self, texts: &[String]) -> VaultResult<Vec<Vec<f32>>> {
        Ok(self.encode(texts))
    }

    fn embed_query(&self, query: &str) -> VaultResult<Vec<f32>> {
        Ok(self.encode_single(query))
    }
}

/// Pure-Rust deterministic feature-hashed embedder for offline tests.
///
/// Combines lowercased word tokens, stem prefixes, and character trigrams via
/// deterministic BLAKE3 signed projections into an L2-normalized `dim`-dimensional vector.
#[derive(Debug, Clone, Copy)]
pub struct DeterministicTestEmbedder {
    dim: usize,
}

impl Default for DeterministicTestEmbedder {
    fn default() -> Self {
        Self { dim: 256 }
    }
}

impl DeterministicTestEmbedder {
    /// Create a deterministic test embedder with the specified dimensionality.
    pub fn new(dim: usize) -> Self {
        Self { dim }
    }

    fn project_feature(out: &mut [f32], prefix: u8, feature: &[u8], weight: f32) {
        let dim = out.len();
        if dim == 0 {
            return;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(&[prefix]);
        hasher.update(feature);
        let digest = *hasher.finalize().as_bytes();

        // Use 4 independent signed bucket projections per feature to reduce hash collisions
        // while keeping shared-feature cosine similarity exact in expectation.
        let per_probe_weight = weight * 0.5;
        for probe in 0..4 {
            let base = probe * 8;
            let bucket_raw = u32::from_le_bytes([
                digest[base],
                digest[base + 1],
                digest[base + 2],
                digest[base + 3],
            ]);
            let sign_byte = digest[base + 4];
            let idx = (bucket_raw as usize) % dim;
            let sign = if (sign_byte & 1) == 0 {
                1.0_f32
            } else {
                -1.0_f32
            };
            out[idx] += sign * per_probe_weight;
        }
    }

    fn embed_one(&self, text: &str) -> Vec<f32> {
        if self.dim == 0 {
            return Vec::new();
        }
        let mut out = vec![0.0_f32; self.dim];
        let lower = text.to_lowercase();

        for token in lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            Self::project_feature(&mut out, b'W', token.as_bytes(), 2.0);

            // 4-char stem prefix helps morphological variants share similarity.
            let prefix_end = token
                .char_indices()
                .nth(4)
                .map_or(token.len(), |(idx, _)| idx);
            if prefix_end < token.len() {
                Self::project_feature(&mut out, b'P', &token.as_bytes()[..prefix_end], 1.0);
            }

            let mut padded = String::with_capacity(token.len() + 2);
            padded.push('^');
            padded.push_str(token);
            padded.push('$');

            let chars: Vec<char> = padded.chars().collect();
            for window in chars.windows(3) {
                let mut buf = [0_u8; 12];
                let mut len = 0;
                for &ch in window {
                    let encoded = ch.encode_utf8(&mut buf[len..]);
                    len += encoded.len();
                }
                Self::project_feature(&mut out, b'G', &buf[..len], 1.0);
            }
        }

        l2_normalize(&mut out);
        out
    }
}

impl Embedder for DeterministicTestEmbedder {
    fn model_id(&self) -> &str {
        "deterministic-test-v1"
    }

    fn dim(&self) -> usize {
        self.dim
    }

    fn is_enabled(&self) -> bool {
        self.dim > 0
    }

    fn embed_batch(&self, texts: &[String]) -> VaultResult<Vec<Vec<f32>>> {
        Ok(texts.par_iter().map(|t| self.embed_one(t)).collect())
    }

    fn embed_query(&self, query: &str) -> VaultResult<Vec<f32>> {
        Ok(self.embed_one(query))
    }
}

/// Normalize `v` in-place to unit L2 norm; leaves zero vectors unchanged.
pub fn l2_normalize(v: &mut [f32]) {
    let norm_sq: f64 = v.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    let norm = norm_sq.sqrt();
    if norm > 0.0 && norm.is_finite() {
        let inv = (1.0 / norm) as f32;
        for x in v.iter_mut() {
            *x *= inv;
        }
    }
}

/// Symmetrically quantize an `f32` vector into `i8` with `scale = max_abs / 127.0`.
///
/// Zero or non-finite vectors produce all zeros with `scale = 1.0`.
pub fn quantize_i8_symmetric(v: &[f32]) -> (Vec<i8>, f32) {
    let max_abs = v.iter().copied().map(f32::abs).fold(0.0_f32, f32::max);
    if max_abs == 0.0 || !max_abs.is_finite() {
        return (vec![0_i8; v.len()], 1.0);
    }

    let scale = max_abs / 127.0_f32;
    let inv_scale = 127.0_f32 / max_abs;
    let quantized = v
        .iter()
        .map(|&x| (x * inv_scale).round().clamp(-127.0, 127.0) as i8)
        .collect();
    (quantized, scale)
}

struct SimdDotI8<'a>(&'a [i8], &'a [i8]);

impl WithSimd for SimdDotI8<'_> {
    type Output = i32;

    #[inline(always)]
    fn with_simd<S: Simd>(self, simd: S) -> Self::Output {
        let n = self.0.len().min(self.1.len());
        let a = &self.0[..n];
        let b = &self.1[..n];

        let lanes = S::I32_LANES;
        let mut acc = simd.splat_i32s(0);
        let mut a_chunks = a.chunks_exact(lanes);
        let mut b_chunks = b.chunks_exact(lanes);

        for (ca, cb) in a_chunks.by_ref().zip(b_chunks.by_ref()) {
            let mut va = simd.splat_i32s(0);
            let mut vb = simd.splat_i32s(0);
            let sa = bytemuck::cast_slice_mut::<S::i32s, i32>(std::slice::from_mut(&mut va));
            let sb = bytemuck::cast_slice_mut::<S::i32s, i32>(std::slice::from_mut(&mut vb));
            for i in 0..lanes {
                sa[i] = i32::from(ca[i]);
                sb[i] = i32::from(cb[i]);
            }
            let prod = simd.mul_i32s(va, vb);
            acc = simd.add_i32s(acc, prod);
        }

        let mut sum: i32 = bytemuck::cast_slice::<S::i32s, i32>(std::slice::from_ref(&acc))
            .iter()
            .copied()
            .fold(0_i32, i32::wrapping_add);
        for (&xa, &xb) in a_chunks.remainder().iter().zip(b_chunks.remainder()) {
            sum = sum.wrapping_add(i32::from(xa) * i32::from(xb));
        }
        sum
    }
}

/// Compute the integer dot product of two `i8` slices using runtime-dispatched SIMD.
pub fn simd_dot_i8(a: &[i8], b: &[i8]) -> i32 {
    Arch::new().dispatch(SimdDotI8(a, b))
}

/// Contiguous `i8`-quantized vector slab with per-row scales and content hashes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VectorSlab {
    pub dim: usize,
    pub model_id: String,
    pub data: Vec<i8>,
    pub scales: Vec<f32>,
    pub embed_hashes: Vec<[u8; 32]>,
}

impl VectorSlab {
    /// Create an empty slab for vectors of dimension `dim`.
    pub fn new(model_id: impl Into<String>, dim: usize) -> Self {
        Self {
            dim,
            model_id: model_id.into(),
            data: Vec::new(),
            scales: Vec::new(),
            embed_hashes: Vec::new(),
        }
    }

    /// Number of stored vectors in the slab.
    pub fn len(&self) -> usize {
        self.scales.len()
    }

    /// Whether the slab contains zero vectors.
    pub fn is_empty(&self) -> bool {
        self.scales.is_empty()
    }

    /// L2-normalize, symmetrically quantize to `i8`, and append a vector with its hash.
    pub fn push_f32(&mut self, vec_f32: &[f32], embed_hash: [u8; 32]) -> VaultResult<()> {
        if self.dim == 0 {
            return Err(VaultError::validation(
                "cannot push vector into zero-dimension VectorSlab",
            ));
        }
        if vec_f32.len() != self.dim {
            return Err(VaultError::validation(format!(
                "vector dimension mismatch: expected {}, got {}",
                self.dim,
                vec_f32.len()
            )));
        }

        let mut normalized = vec_f32.to_vec();
        l2_normalize(&mut normalized);
        let (quantized, scale) = quantize_i8_symmetric(&normalized);

        self.data.extend_from_slice(&quantized);
        self.scales.push(scale);
        self.embed_hashes.push(embed_hash);
        Ok(())
    }

    /// Return the `i8` row slice for chunk `idx`, if in bounds and dimension is non-zero.
    pub fn row_i8(&self, idx: usize) -> Option<&[i8]> {
        if self.dim == 0 || idx >= self.scales.len() {
            return None;
        }
        let start = idx.checked_mul(self.dim)?;
        let end = start.checked_add(self.dim)?;
        self.data.get(start..end)
    }

    /// Parallel SIMD scan over the slab, returning top `limit` `(chunk_id, cosine_score)` pairs.
    pub fn search(
        &self,
        query_f32: &[f32],
        allowed_chunks: Option<&[bool]>,
        limit: usize,
    ) -> Vec<(u32, f32)> {
        if limit == 0 || self.is_empty() || self.dim == 0 || query_f32.len() != self.dim {
            return Vec::new();
        }

        let mut q_norm = query_f32.to_vec();
        l2_normalize(&mut q_norm);
        let (q_i8, q_scale) = quantize_i8_symmetric(&q_norm);

        let num_chunks = self.len();
        let mut scored: Vec<(u32, f32)> = (0..num_chunks)
            .into_par_iter()
            .filter_map(|idx| {
                if let Some(mask) = allowed_chunks
                    && !mask.get(idx).copied().unwrap_or(false)
                {
                    return None;
                }
                let row = self.row_i8(idx)?;
                let chunk_id = u32::try_from(idx).ok()?;
                let dot = simd_dot_i8(row, &q_i8);
                let score = (dot as f32) * self.scales[idx] * q_scale;
                Some((chunk_id, score))
            })
            .collect();

        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored.truncate(limit);
        scored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scalar_dot_i8(a: &[i8], b: &[i8]) -> i32 {
        a.iter()
            .zip(b.iter())
            .map(|(&x, &y)| i32::from(x) * i32::from(y))
            .sum()
    }

    #[test]
    fn test_simd_dot_i8_matches_scalar_across_lengths() {
        for len in [0, 1, 7, 16, 64, 256, 384] {
            let a: Vec<i8> = (0..len)
                .map(|i| (((i * 37 + 13) % 255) - 127) as i8)
                .collect();
            let b: Vec<i8> = (0..len)
                .map(|i| (((i * 53 + 7) % 255) - 127) as i8)
                .collect();

            let expected = scalar_dot_i8(&a, &b);
            let actual = simd_dot_i8(&a, &b);
            assert_eq!(actual, expected, "mismatch at len={len}");
        }
    }

    #[test]
    fn test_quantize_zero_vector_cleanly() {
        let zeros = vec![0.0_f32; 16];
        let (q, scale) = quantize_i8_symmetric(&zeros);
        assert_eq!(q, vec![0_i8; 16]);
        assert_eq!(scale, 1.0_f32);
    }

    #[test]
    fn test_noop_embedder() {
        let noop = NoopEmbedder;
        assert_eq!(noop.model_id(), "none");
        assert_eq!(noop.dim(), 0);
        assert!(!noop.is_enabled());
        assert_eq!(noop.embed_query("hello").unwrap(), Vec::<f32>::new());
        assert_eq!(
            noop.embed_batch(&["a".to_string(), "b".to_string()])
                .unwrap(),
            vec![Vec::<f32>::new(), Vec::<f32>::new()]
        );
    }

    #[test]
    fn test_potion_local_embedder_missing_dir_returns_err() {
        let missing = Path::new("/nonexistent/obsidian-mcp/model-dir");
        let res = PotionLocalEmbedder::load_from_dir(missing, "potion-missing");
        assert!(res.is_err());
    }

    #[test]
    fn test_deterministic_embedder_similarity_and_vector_slab_recall() {
        let embedder = DeterministicTestEmbedder::default();
        assert_eq!(embedder.dim(), 256);
        assert!(embedder.is_enabled());

        // Semantic correlation: related phrases score well above unrelated phrases.
        let v_rust_a = embedder
            .embed_query("rust memory safety ownership borrowing")
            .unwrap();
        let v_rust_b = embedder
            .embed_query("memory safety and ownership in rust")
            .unwrap();
        let v_garden = embedder
            .embed_query("growing tomatoes in organic garden soil")
            .unwrap();
        let sim_related: f32 = v_rust_a
            .iter()
            .zip(v_rust_b.iter())
            .map(|(a, b)| a * b)
            .sum();
        let sim_unrelated: f32 = v_rust_a
            .iter()
            .zip(v_garden.iter())
            .map(|(a, b)| a * b)
            .sum();
        assert!(
            sim_related > 0.65 && sim_related > sim_unrelated + 0.5,
            "expected high correlation for related text: related={sim_related}, unrelated={sim_unrelated}"
        );

        let vocab = [
            "rust",
            "ownership",
            "borrowing",
            "lifetimes",
            "memory",
            "safety",
            "simd",
            "pulp",
            "obsidian",
            "markdown",
            "wikilinks",
            "backlinks",
            "vault",
            "notes",
            "frontmatter",
            "excalidraw",
            "canvas",
            "diagrams",
            "shapes",
            "arrows",
            "geometry",
            "visual",
            "merkle",
            "blake3",
            "integrity",
            "cryptographic",
            "hashing",
            "bloom",
            "filter",
            "gardening",
            "tomatoes",
            "soil",
            "compost",
            "sunlight",
            "watering",
            "botany",
        ];

        // Build 200 diverse documents with varying keyword overlap and filler words.
        let docs: Vec<String> = (0..200)
            .map(|i| {
                let w1 = vocab[(i * 7) % vocab.len()];
                let w2 = vocab[(i * 11 + 3) % vocab.len()];
                let w3 = vocab[(i * 17 + 5) % vocab.len()];
                let w4 = vocab[(i * 23 + 9) % vocab.len()];
                let w5 = vocab[(i * 29 + 13) % vocab.len()];
                format!(
                    "document_{i} topic_{w1} {w2} {w3} {w4} {w5} section_{}",
                    i % 19
                )
            })
            .collect();

        let doc_vecs = embedder.embed_batch(&docs).unwrap();
        let mut slab = VectorSlab::new(embedder.model_id(), embedder.dim());
        for (i, v) in doc_vecs.iter().enumerate() {
            let hash = *blake3::hash(docs[i].as_bytes()).as_bytes();
            slab.push_f32(v, hash).unwrap();
        }
        assert_eq!(slab.len(), docs.len());

        let queries = [
            "rust ownership borrowing memory safety",
            "obsidian vault markdown wikilinks backlinks",
            "blake3 merkle cryptographic hashing bloom",
            "excalidraw canvas diagrams arrows shapes",
        ];

        let mut total_hits = 0usize;
        let total_possible = queries.len() * 10;
        for query in queries {
            let q_vec = embedder.embed_query(query).unwrap();

            // Brute-force f32 top-10
            let mut exact: Vec<(u32, f32)> = doc_vecs
                .iter()
                .enumerate()
                .map(|(idx, dv)| {
                    let dot: f32 = dv.iter().zip(q_vec.iter()).map(|(&x, &y)| x * y).sum();
                    (idx as u32, dot)
                })
                .collect();
            exact.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let exact_top10: Vec<u32> = exact.iter().take(10).map(|&(id, _)| id).collect();

            let approx = slab.search(&q_vec, None, 10);
            assert_eq!(approx.len(), 10);
            let hits = approx
                .iter()
                .filter(|&&(id, _)| exact_top10.contains(&id))
                .count();
            total_hits += hits;
        }

        let recall = total_hits as f64 / total_possible as f64;
        assert!(
            recall >= 0.99,
            "expected >= 0.99 top-10 recall across queries, got {recall} ({total_hits}/{total_possible})"
        );

        // Verify allowed_chunks filtering works as expected.
        let mut allowed = vec![false; docs.len()];
        allowed[4] = true;
        allowed[9] = true;
        let q_vec = embedder.embed_query("gardening tomatoes soil").unwrap();
        let filtered = slab.search(&q_vec, Some(&allowed), 10);
        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().all(|&(id, _)| id == 4 || id == 9));
    }
}
