#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

const DOMAIN_CHUNK: &[u8] = b"v1:chunk\0";
const DOMAIN_EMBED: &[u8] = b"v1:embed\0";
const DOMAIN_FRONTMATTER: &[u8] = b"v1:frontmatter\0";
const DOMAIN_FILE: &[u8] = b"v1:file\0";
const DOMAIN_DIR: &[u8] = b"v1:dir\0";
const DOMAIN_VAULT: &[u8] = b"v1:vault\0";

/// Maximum number of Merkle snapshots retained in [`MerkleHistory`].
pub const MAX_MERKLE_HISTORY: usize = 50;

/// Per-chunk text input used to build a [`FileMerkleMeta`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkMerkleInput {
    pub heading_path: String,
    pub raw_text: String,
    pub contextual_text: String,
}

/// Content-addressed Merkle metadata for a single vault file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMerkleMeta {
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i128,
    pub frontmatter_hash: [u8; 32],
    pub chunk_hashes: Vec<[u8; 32]>,
    pub embed_hashes: Vec<[u8; 32]>,
    pub file_hash: [u8; 32],
}

/// Chunk-level change summary for a modified file between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChunkDiff {
    pub rel_path: String,
    pub changed_chunks: usize,
    pub total_chunks: usize,
}

/// Immutable Merkle tree snapshot of the entire vault at a point in time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleTreeSnapshot {
    pub root_hash: [u8; 32],
    pub root_hex: String,
    pub files: BTreeMap<String, FileMerkleMeta>,
    pub dirs: BTreeMap<String, [u8; 32]>,
    pub created_at_ns: i128,
}

/// Structural diff between two [`MerkleTreeSnapshot`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleDiffReport {
    pub since_hash: String,
    pub current_hash: String,
    pub added_files: Vec<String>,
    pub modified_files: Vec<FileChunkDiff>,
    pub deleted_files: Vec<String>,
    pub unchanged_files: usize,
}

/// Chunk-level diff metadata stored inside compact history deltas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleDeltaFile {
    pub rel_path: String,
    pub old_meta: Option<FileMerkleMeta>,
    pub new_meta: Option<FileMerkleMeta>,
}

/// Compact delta between two consecutive vault Merkle roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleDelta {
    pub from_root_hex: String,
    pub to_root_hex: String,
    pub created_at_ns: i128,
    pub file_changes: Vec<MerkleDeltaFile>,
}

/// Delta-compressed ring buffer retaining the latest [`MerkleTreeSnapshot`] and up to
/// `MAX_MERKLE_HISTORY - 1` compact file-level deltas (50 reachable roots total) without
/// duplicating full-vault snapshots in RAM or on disk.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MerkleHistory {
    latest: Option<MerkleTreeSnapshot>,
    deltas: VecDeque<MerkleDelta>,
    roots: VecDeque<String>,
}

impl MerkleHistory {
    /// Creates an empty [`MerkleHistory`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            latest: None,
            deltas: VecDeque::with_capacity(MAX_MERKLE_HISTORY),
            roots: VecDeque::with_capacity(MAX_MERKLE_HISTORY),
        }
    }

    /// Records a new snapshot, delta-compressing against the previous snapshot and keeping at
    /// most `MAX_MERKLE_HISTORY` reachable roots.
    pub fn push(&mut self, snap: MerkleTreeSnapshot) {
        if let Some(prev) = self.latest.take() {
            if prev.root_hash == snap.root_hash {
                self.latest = Some(prev);
                return;
            }
            let file_changes = compute_snapshot_file_changes(&prev, &snap);
            if self.deltas.len() >= MAX_MERKLE_HISTORY.saturating_sub(1) {
                self.deltas.pop_front();
            }
            self.deltas.push_back(MerkleDelta {
                from_root_hex: prev.root_hex,
                to_root_hex: snap.root_hex.clone(),
                created_at_ns: snap.created_at_ns,
                file_changes,
            });
        }
        if self.roots.len() >= MAX_MERKLE_HISTORY {
            self.roots.pop_front();
        }
        self.roots.push_back(snap.root_hex.clone());
        self.latest = Some(snap);
    }

    /// Returns the list of reachable root hashes ordered oldest-to-newest.
    #[must_use]
    pub fn root_hashes(&self) -> &VecDeque<String> {
        &self.roots
    }

    /// Returns the immediate predecessor root hex before `latest`, if at least 2 roots exist.
    #[must_use]
    pub fn previous_root_hex(&self) -> Option<&str> {
        if self.roots.len() >= 2 {
            self.roots.get(self.roots.len() - 2).map(String::as_str)
        } else {
            None
        }
    }

    /// Reconstructs the most recent snapshot matching `hash_prefix` (ASCII case-insensitive).
    #[must_use]
    pub fn get_by_prefix(&self, hash_prefix: &str) -> Option<MerkleTreeSnapshot> {
        let prefix = hash_prefix.trim().to_ascii_lowercase();
        if prefix.is_empty() {
            return None;
        }
        let latest = self.latest.as_ref()?;
        let target_pos = self.roots.iter().rposition(|r| r.starts_with(&prefix))?;
        let latest_pos = self.roots.len().checked_sub(1)?;
        if target_pos == latest_pos {
            return Some(latest.clone());
        }

        let target_hex = &self.roots[target_pos];
        let mut files = latest.files.clone();
        let mut created_at_ns = latest.created_at_ns;
        for delta in self.deltas.iter().rev() {
            created_at_ns = delta.created_at_ns;
            for ch in &delta.file_changes {
                match &ch.old_meta {
                    Some(old) => {
                        files.insert(ch.rel_path.clone(), old.clone());
                    }
                    None => {
                        files.remove(&ch.rel_path);
                    }
                }
            }
            if &delta.from_root_hex == target_hex {
                break;
            }
        }
        Some(build_merkle_snapshot(files, created_at_ns))
    }

    /// Computes a [`MerkleDiffReport`] from the newest reachable root matching `hash_prefix` to
    /// `latest` in O(changed) time without cloning unchanged vault entries.
    #[must_use]
    pub fn diff_since_prefix(&self, hash_prefix: &str) -> Option<MerkleDiffReport> {
        let prefix = hash_prefix.trim().to_ascii_lowercase();
        if prefix.is_empty() {
            return None;
        }
        let latest = self.latest.as_ref()?;
        let target_pos = self.roots.iter().rposition(|r| r.starts_with(&prefix))?;
        let since_hex = self.roots[target_pos].clone();
        let latest_pos = self.roots.len().checked_sub(1)?;

        if target_pos == latest_pos {
            return Some(MerkleDiffReport {
                since_hash: since_hex,
                current_hash: latest.root_hex.clone(),
                added_files: Vec::new(),
                modified_files: Vec::new(),
                deleted_files: Vec::new(),
                unchanged_files: latest.files.len(),
            });
        }

        // Walk deltas backward from `latest` to `since_hex` recording the state of every touched
        // path as it existed at `since_hex`.
        let mut state_at_since: BTreeMap<String, Option<FileMerkleMeta>> = BTreeMap::new();
        for delta in self.deltas.iter().rev() {
            for ch in &delta.file_changes {
                state_at_since.insert(ch.rel_path.clone(), ch.old_meta.clone());
            }
            if delta.from_root_hex == since_hex {
                break;
            }
        }

        let mut added_files = Vec::new();
        let mut modified_files = Vec::new();
        let mut deleted_files = Vec::new();
        let mut unchanged_touched = 0usize;

        for (rel_path, old_opt) in &state_at_since {
            let new_opt = latest.files.get(rel_path);
            match (old_opt, new_opt) {
                (None, Some(_)) => added_files.push(rel_path.clone()),
                (Some(_), None) => deleted_files.push(rel_path.clone()),
                (Some(old_meta), Some(new_meta)) => {
                    if old_meta.file_hash == new_meta.file_hash {
                        unchanged_touched += 1;
                    } else {
                        let changed_chunks =
                            count_changed_chunks(&old_meta.chunk_hashes, &new_meta.chunk_hashes);
                        modified_files.push(FileChunkDiff {
                            rel_path: rel_path.clone(),
                            changed_chunks,
                            total_chunks: new_meta.chunk_hashes.len(),
                        });
                    }
                }
                (None, None) => {}
            }
        }

        let unchanged_files = latest
            .files
            .len()
            .saturating_sub(added_files.len() + modified_files.len());
        let _ = unchanged_touched;

        Some(MerkleDiffReport {
            since_hash: since_hex,
            current_hash: latest.root_hex.clone(),
            added_files,
            modified_files,
            deleted_files,
            unchanged_files,
        })
    }

    /// Returns the most recently pushed snapshot, if any.
    #[must_use]
    pub fn latest(&self) -> Option<&MerkleTreeSnapshot> {
        self.latest.as_ref()
    }

    /// Returns the number of reachable roots currently tracked.
    #[must_use]
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    /// Returns `true` if no snapshots are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.latest.is_none()
    }
}

/// Encodes a 32-byte BLAKE3 digest as 64 lowercase hexadecimal characters.
#[must_use]
pub fn blake3_hex(hash: &[u8; 32]) -> String {
    blake3::Hash::from_bytes(*hash).to_hex().to_string()
}

fn update_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Computes the domain-separated BLAKE3 hash of optional raw YAML frontmatter.
#[must_use]
pub fn hash_frontmatter(raw_fm: Option<&str>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_FRONTMATTER);
    match raw_fm {
        Some(fm) => {
            hasher.update(&[1u8]);
            update_len_prefixed(&mut hasher, fm.as_bytes());
        }
        None => {
            hasher.update(&[0u8]);
        }
    }
    *hasher.finalize().as_bytes()
}

/// Computes the domain-separated BLAKE3 hash of a chunk's raw text.
#[must_use]
pub fn hash_chunk_content(raw_text: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_CHUNK);
    update_len_prefixed(&mut hasher, raw_text.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Computes the domain-separated BLAKE3 embedding cache key for a chunk from its
/// heading path and content hash.
#[must_use]
pub fn hash_chunk_embed(model_id: &str, heading_path: &str, content_hash: &[u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_EMBED);
    update_len_prefixed(&mut hasher, model_id.as_bytes());
    update_len_prefixed(&mut hasher, heading_path.as_bytes());
    hasher.update(content_hash);
    *hasher.finalize().as_bytes()
}

/// Computes the domain-separated BLAKE3 embedding cache key directly from `model_id` and
/// the full `contextual_text` actually fed into the embedder (capturing title, heading, tags,
/// and raw text so note renames or tag edits invalidate stale embeddings).
#[must_use]
pub fn hash_chunk_embed_contextual(model_id: &str, contextual_text: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_EMBED);
    update_len_prefixed(&mut hasher, model_id.as_bytes());
    update_len_prefixed(&mut hasher, contextual_text.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Builds a [`FileMerkleMeta`] from parsed frontmatter and chunk inputs.
///
/// Note: `file_hash` intentionally excludes model-dependent `embed_hashes` so switching or
/// disabling local embedding models does not mutate cryptographic vault file hashes.
#[must_use]
pub fn build_file_meta(
    rel_path: &str,
    size: u64,
    mtime_ns: i128,
    raw_fm: Option<&str>,
    chunks: &[ChunkMerkleInput],
    model_id: &str,
) -> FileMerkleMeta {
    let frontmatter_hash = hash_frontmatter(raw_fm);
    let mut chunk_hashes = Vec::with_capacity(chunks.len());
    let mut embed_hashes = Vec::with_capacity(chunks.len());

    for chunk in chunks {
        let content_hash = hash_chunk_content(&chunk.raw_text);
        let contextual_src = if chunk.contextual_text.is_empty() {
            chunk.raw_text.as_str()
        } else {
            chunk.contextual_text.as_str()
        };
        let embed_hash = hash_chunk_embed_contextual(model_id, contextual_src);
        chunk_hashes.push(content_hash);
        embed_hashes.push(embed_hash);
    }

    let mut file_hasher = blake3::Hasher::new();
    file_hasher.update(DOMAIN_FILE);
    file_hasher.update(&frontmatter_hash);
    file_hasher.update(&(chunk_hashes.len() as u64).to_le_bytes());
    for ch in &chunk_hashes {
        file_hasher.update(ch);
    }
    let file_hash = *file_hasher.finalize().as_bytes();

    FileMerkleMeta {
        rel_path: rel_path.to_string(),
        size,
        mtime_ns,
        frontmatter_hash,
        chunk_hashes,
        embed_hashes,
        file_hash,
    }
}

/// Builds a deterministic [`MerkleTreeSnapshot`] by hashing directories bottom-up
/// in UTF-8 segment order and computing the vault root hash.
#[must_use]
pub fn build_merkle_snapshot(
    files: BTreeMap<String, FileMerkleMeta>,
    created_at_ns: i128,
) -> MerkleTreeSnapshot {
    // Map each directory path ("" for vault root) -> direct child files & subdirs.
    let mut dir_files: HashMap<String, Vec<(String, [u8; 32])>> = HashMap::new();
    let mut dir_subdirs: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    let mut all_dirs: Vec<String> = Vec::new();

    for (rel_path, meta) in &files {
        let clean = rel_path.trim_matches('/');
        if let Some((parent, file_name)) = clean.rsplit_once('/') {
            dir_files
                .entry(parent.to_string())
                .or_default()
                .push((file_name.to_string(), meta.file_hash));

            // Register every ancestor directory chain up to "".
            let mut cur = parent;
            while !cur.is_empty() {
                let (anc_parent, seg) = match cur.rsplit_once('/') {
                    Some((p, s)) => (p, s),
                    None => ("", cur),
                };
                let sub_map = dir_subdirs.entry(anc_parent.to_string()).or_default();
                let inserted_new = !sub_map.contains_key(seg);
                if inserted_new {
                    sub_map.insert(seg.to_string(), cur.to_string());
                    all_dirs.push(cur.to_string());
                }
                cur = anc_parent;
            }
        } else {
            dir_files
                .entry(String::new())
                .or_default()
                .push((clean.to_string(), meta.file_hash));
        }
    }

    // Sort directories deepest-first, then lexicographically by UTF-8 path for determinism.
    all_dirs.sort_by(|a, b| {
        let depth_a = a.bytes().filter(|&c| c == b'/').count();
        let depth_b = b.bytes().filter(|&c| c == b'/').count();
        depth_b.cmp(&depth_a).then_with(|| a.cmp(b))
    });

    let mut dirs: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    for dir_path in all_dirs {
        let mut entries: Vec<(String, bool, [u8; 32])> = Vec::new();
        if let Some(child_files) = dir_files.get(&dir_path) {
            for (name, hash) in child_files {
                entries.push((name.clone(), false, *hash));
            }
        }
        if let Some(child_dirs) = dir_subdirs.get(&dir_path) {
            for (seg, full_child) in child_dirs {
                if let Some(&child_hash) = dirs.get(full_child) {
                    entries.push((seg.clone(), true, child_hash));
                }
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut hasher = blake3::Hasher::new();
        hasher.update(DOMAIN_DIR);
        update_len_prefixed(&mut hasher, dir_path.as_bytes());
        hasher.update(&(entries.len() as u64).to_le_bytes());
        for (name, is_dir, child_hash) in &entries {
            hasher.update(&[u8::from(*is_dir)]);
            update_len_prefixed(&mut hasher, name.as_bytes());
            hasher.update(child_hash);
        }
        dirs.insert(dir_path, *hasher.finalize().as_bytes());
    }

    let mut root_entries: Vec<(String, bool, [u8; 32])> = Vec::new();
    if let Some(root_files) = dir_files.get("") {
        for (name, hash) in root_files {
            root_entries.push((name.clone(), false, *hash));
        }
    }
    if let Some(root_dirs) = dir_subdirs.get("") {
        for (seg, full_child) in root_dirs {
            if let Some(&child_hash) = dirs.get(full_child) {
                root_entries.push((seg.clone(), true, child_hash));
            }
        }
    }
    root_entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut vault_hasher = blake3::Hasher::new();
    vault_hasher.update(DOMAIN_VAULT);
    vault_hasher.update(&(root_entries.len() as u64).to_le_bytes());
    for (name, is_dir, child_hash) in &root_entries {
        vault_hasher.update(&[u8::from(*is_dir)]);
        update_len_prefixed(&mut vault_hasher, name.as_bytes());
        vault_hasher.update(child_hash);
    }
    let root_hash = *vault_hasher.finalize().as_bytes();
    let root_hex = blake3_hex(&root_hash);

    MerkleTreeSnapshot {
        root_hash,
        root_hex,
        files,
        dirs,
        created_at_ns,
    }
}

/// Finds the shallowest ancestor directory of `rel_path` whose Merkle hash is
/// identical in both `old` and `new`, returning its trailing-slash prefix (`"dir/"`).
fn unchanged_ancestor_prefix(
    rel_path: &str,
    old: &MerkleTreeSnapshot,
    new: &MerkleTreeSnapshot,
) -> Option<String> {
    let clean = rel_path.trim_matches('/');
    for (idx, ch) in clean.match_indices('/') {
        let dir = &clean[..idx];
        if !dir.is_empty()
            && let (Some(old_h), Some(new_h)) = (old.dirs.get(dir), new.dirs.get(dir))
            && old_h == new_h
        {
            return Some(format!("{dir}/"));
        }
        let _ = ch;
    }
    None
}

fn count_changed_chunks(old_chunks: &[[u8; 32]], new_chunks: &[[u8; 32]]) -> usize {
    let mut old_counts: HashMap<&[u8; 32], usize> = HashMap::with_capacity(old_chunks.len());
    for h in old_chunks {
        *old_counts.entry(h).or_insert(0) += 1;
    }
    let mut new_counts: HashMap<&[u8; 32], usize> = HashMap::with_capacity(new_chunks.len());
    for h in new_chunks {
        *new_counts.entry(h).or_insert(0) += 1;
    }

    let added_or_modified: usize = new_counts
        .iter()
        .map(|(h, &new_c)| new_c.saturating_sub(old_counts.get(h).copied().unwrap_or(0)))
        .sum();
    let removed: usize = old_counts
        .iter()
        .map(|(h, &old_c)| old_c.saturating_sub(new_counts.get(h).copied().unwrap_or(0)))
        .sum();

    added_or_modified.max(removed)
}

fn compute_snapshot_file_changes(
    old: &MerkleTreeSnapshot,
    new: &MerkleTreeSnapshot,
) -> Vec<MerkleDeltaFile> {
    let mut changes = Vec::new();
    let mut old_iter = old.files.iter().peekable();
    let mut new_iter = new.files.iter().peekable();

    loop {
        match (old_iter.peek().copied(), new_iter.peek().copied()) {
            (Some((old_path, old_meta)), Some((new_path, new_meta))) => {
                match old_path.cmp(new_path) {
                    std::cmp::Ordering::Equal => {
                        if let Some(prefix) = unchanged_ancestor_prefix(old_path, old, new) {
                            while old_iter.peek().is_some_and(|(k, _)| k.starts_with(&prefix))
                                && new_iter.peek().is_some_and(|(k, _)| k.starts_with(&prefix))
                            {
                                old_iter.next();
                                new_iter.next();
                            }
                            continue;
                        }
                        old_iter.next();
                        new_iter.next();
                        if old_meta.file_hash != new_meta.file_hash {
                            changes.push(MerkleDeltaFile {
                                rel_path: new_path.clone(),
                                old_meta: Some(old_meta.clone()),
                                new_meta: Some(new_meta.clone()),
                            });
                        }
                    }
                    std::cmp::Ordering::Less => {
                        changes.push(MerkleDeltaFile {
                            rel_path: old_path.clone(),
                            old_meta: Some(old_meta.clone()),
                            new_meta: None,
                        });
                        old_iter.next();
                    }
                    std::cmp::Ordering::Greater => {
                        changes.push(MerkleDeltaFile {
                            rel_path: new_path.clone(),
                            old_meta: None,
                            new_meta: Some(new_meta.clone()),
                        });
                        new_iter.next();
                    }
                }
            }
            (Some((old_path, old_meta)), None) => {
                changes.push(MerkleDeltaFile {
                    rel_path: old_path.clone(),
                    old_meta: Some(old_meta.clone()),
                    new_meta: None,
                });
                old_iter.next();
            }
            (None, Some((new_path, new_meta))) => {
                changes.push(MerkleDeltaFile {
                    rel_path: new_path.clone(),
                    old_meta: None,
                    new_meta: Some(new_meta.clone()),
                });
                new_iter.next();
            }
            (None, None) => break,
        }
    }
    changes
}

/// Computes a structural diff between `old` and `new`, skipping identical
/// directory subtrees whenever `old.dirs.get(d) == new.dirs.get(d)`.
#[must_use]
pub fn diff_snapshots(old: &MerkleTreeSnapshot, new: &MerkleTreeSnapshot) -> MerkleDiffReport {
    if old.root_hash == new.root_hash {
        return MerkleDiffReport {
            since_hash: old.root_hex.clone(),
            current_hash: new.root_hex.clone(),
            added_files: Vec::new(),
            modified_files: Vec::new(),
            deleted_files: Vec::new(),
            unchanged_files: new.files.len(),
        };
    }

    let mut added_files = Vec::new();
    let mut modified_files = Vec::new();
    let mut deleted_files = Vec::new();
    let mut unchanged_files = 0usize;

    let mut old_iter = old.files.iter().peekable();
    let mut new_iter = new.files.iter().peekable();

    loop {
        match (old_iter.peek().copied(), new_iter.peek().copied()) {
            (Some((old_path, old_meta)), Some((new_path, new_meta))) => {
                match old_path.cmp(new_path) {
                    std::cmp::Ordering::Equal => {
                        if let Some(prefix) = unchanged_ancestor_prefix(old_path, old, new) {
                            while old_iter.peek().is_some_and(|(k, _)| k.starts_with(&prefix))
                                && new_iter.peek().is_some_and(|(k, _)| k.starts_with(&prefix))
                            {
                                old_iter.next();
                                new_iter.next();
                                unchanged_files += 1;
                            }
                            continue;
                        }

                        old_iter.next();
                        new_iter.next();

                        if old_meta.file_hash == new_meta.file_hash {
                            unchanged_files += 1;
                        } else {
                            let changed_chunks = count_changed_chunks(
                                &old_meta.chunk_hashes,
                                &new_meta.chunk_hashes,
                            );
                            modified_files.push(FileChunkDiff {
                                rel_path: new_path.clone(),
                                changed_chunks,
                                total_chunks: new_meta.chunk_hashes.len(),
                            });
                        }
                    }
                    std::cmp::Ordering::Less => {
                        deleted_files.push(old_path.clone());
                        old_iter.next();
                    }
                    std::cmp::Ordering::Greater => {
                        added_files.push(new_path.clone());
                        new_iter.next();
                    }
                }
            }
            (Some((old_path, _)), None) => {
                deleted_files.push(old_path.clone());
                old_iter.next();
            }
            (None, Some((new_path, _))) => {
                added_files.push(new_path.clone());
                new_iter.next();
            }
            (None, None) => break,
        }
    }

    MerkleDiffReport {
        since_hash: old.root_hex.clone(),
        current_hash: new.root_hex.clone(),
        added_files,
        modified_files,
        deleted_files,
        unchanged_files,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(heading: &str, raw: &str) -> ChunkMerkleInput {
        ChunkMerkleInput {
            heading_path: heading.to_string(),
            raw_text: raw.to_string(),
            contextual_text: format!("{heading}\n{raw}"),
        }
    }

    #[test]
    fn domain_separation_prevents_collisions() {
        let fm_some_empty = hash_frontmatter(Some(""));
        let fm_none = hash_frontmatter(None);
        assert_ne!(fm_some_empty, fm_none);

        let c_empty = hash_chunk_content("");
        assert_ne!(c_empty, fm_some_empty);

        let e1 = hash_chunk_embed("model-a", "H1", &c_empty);
        let e2 = hash_chunk_embed("model-b", "H1", &c_empty);
        let e3 = hash_chunk_embed("model-a", "H2", &c_empty);
        assert_ne!(e1, e2);
        assert_ne!(e1, e3);
        assert_ne!(e1, c_empty);
    }

    #[test]
    fn snapshot_is_deterministic_and_ignores_mtime() {
        let m1 = build_file_meta(
            "notes/a.md",
            120,
            1000,
            Some("title: A"),
            &[chunk("Intro", "hello"), chunk("Body", "world")],
            "minilm",
        );
        let m2 = build_file_meta(
            "notes/b.md",
            45,
            2000,
            None,
            &[chunk("Top", "alpha")],
            "minilm",
        );
        let mut map1 = BTreeMap::new();
        map1.insert("notes/a.md".to_string(), m1.clone());
        map1.insert("notes/b.md".to_string(), m2.clone());

        let m1_newer = build_file_meta(
            "notes/a.md",
            120,
            999_999_999,
            Some("title: A"),
            &[chunk("Intro", "hello"), chunk("Body", "world")],
            "minilm",
        );
        let mut map2 = BTreeMap::new();
        map2.insert("notes/b.md".to_string(), m2);
        map2.insert("notes/a.md".to_string(), m1_newer);

        let s1 = build_merkle_snapshot(map1, 1);
        let s2 = build_merkle_snapshot(map2, 2);

        assert_eq!(s1.root_hash, s2.root_hash);
        assert_eq!(s1.root_hex, s2.root_hex);
        assert_eq!(s1.root_hex.len(), 64);
        assert_eq!(s1.dirs, s2.dirs);
        assert!(s1.dirs.contains_key("notes"));
    }

    #[test]
    fn diff_skips_identical_subtrees_and_counts_changed_chunks() {
        let mut old_files = BTreeMap::new();
        old_files.insert(
            "archive/2025/a.md".to_string(),
            build_file_meta("archive/2025/a.md", 10, 1, None, &[chunk("H1", "one")], "m"),
        );
        old_files.insert(
            "archive/2025/b.md".to_string(),
            build_file_meta("archive/2025/b.md", 10, 1, None, &[chunk("H1", "two")], "m"),
        );
        old_files.insert(
            "active/note.md".to_string(),
            build_file_meta(
                "active/note.md",
                50,
                1,
                Some("tags: [a]"),
                &[chunk("H1", "c1"), chunk("H2", "c2"), chunk("H3", "c3")],
                "m",
            ),
        );
        old_files.insert(
            "active/old.md".to_string(),
            build_file_meta("active/old.md", 10, 1, None, &[chunk("H1", "bye")], "m"),
        );

        let mut new_files = old_files.clone();
        new_files.remove("active/old.md");
        new_files.insert(
            "active/new.md".to_string(),
            build_file_meta("active/new.md", 12, 2, None, &[chunk("H1", "hi")], "m"),
        );
        new_files.insert(
            "active/note.md".to_string(),
            build_file_meta(
                "active/note.md",
                52,
                2,
                Some("tags: [a]"),
                &[
                    chunk("H1", "c1"),
                    chunk("H2", "c2-edited"),
                    chunk("H3", "c3"),
                ],
                "m",
            ),
        );

        let old_snap = build_merkle_snapshot(old_files, 100);
        let new_snap = build_merkle_snapshot(new_files, 200);

        assert_eq!(old_snap.dirs.get("archive"), new_snap.dirs.get("archive"));
        assert_eq!(
            old_snap.dirs.get("archive/2025"),
            new_snap.dirs.get("archive/2025")
        );
        assert_ne!(old_snap.dirs.get("active"), new_snap.dirs.get("active"));

        let diff = diff_snapshots(&old_snap, &new_snap);
        assert_eq!(diff.added_files, vec!["active/new.md"]);
        assert_eq!(diff.deleted_files, vec!["active/old.md"]);
        assert_eq!(diff.unchanged_files, 2);
        assert_eq!(
            diff.modified_files,
            vec![FileChunkDiff {
                rel_path: "active/note.md".to_string(),
                changed_chunks: 1,
                total_chunks: 3,
            }]
        );
    }

    #[test]
    fn history_ring_buffer_bounds_and_prefix_lookup() {
        let mut hist = MerkleHistory::new();
        assert!(hist.is_empty());
        assert_eq!(hist.len(), 0);
        assert!(hist.latest().is_none());

        for i in 0..60u64 {
            let mut files = BTreeMap::new();
            files.insert(
                "n.md".to_string(),
                build_file_meta(
                    "n.md",
                    i,
                    i128::from(i),
                    None,
                    &[chunk("H", &format!("body-{i}"))],
                    "m",
                ),
            );
            hist.push(build_merkle_snapshot(files, i128::from(i)));
        }

        assert_eq!(hist.len(), MAX_MERKLE_HISTORY);
        assert!(!hist.is_empty());

        let latest = hist.latest().expect("latest exists");
        let prefix = &latest.root_hex[..8];
        let found = hist.get_by_prefix(&prefix.to_uppercase()).expect("found");
        assert_eq!(found.root_hash, latest.root_hash);
        assert!(hist.get_by_prefix("").is_none());

        // Verify delta diff against an older root reconstructs exact diff cleanly.
        let prev_hex = hist.previous_root_hex().expect("previous root");
        let prev_diff = hist.diff_since_prefix(&prev_hex[..8]).expect("delta diff");
        assert_eq!(prev_diff.modified_files.len(), 1);
        assert_eq!(prev_diff.modified_files[0].rel_path, "n.md");

        // Verify model_id swap does NOT mutate file_hash, while contextual_text DOES update embed_hash.
        let m_a = build_file_meta(
            "Notes/Alpha.md",
            10,
            1,
            None,
            &[ChunkMerkleInput {
                heading_path: "Intro".to_string(),
                raw_text: "shared body".to_string(),
                contextual_text: "Alpha\nIntro\nshared body".to_string(),
            }],
            "model-a",
        );
        let m_b = build_file_meta(
            "Notes/Alpha.md",
            10,
            1,
            None,
            &[ChunkMerkleInput {
                heading_path: "Intro".to_string(),
                raw_text: "shared body".to_string(),
                contextual_text: "Alpha\nIntro\nshared body".to_string(),
            }],
            "model-b",
        );
        assert_eq!(m_a.file_hash, m_b.file_hash);
        assert_ne!(m_a.embed_hashes, m_b.embed_hashes);

        let m_renamed = build_file_meta(
            "Notes/Beta.md",
            10,
            1,
            None,
            &[ChunkMerkleInput {
                heading_path: "Intro".to_string(),
                raw_text: "shared body".to_string(),
                contextual_text: "Beta\nIntro\nshared body".to_string(),
            }],
            "model-a",
        );
        assert_ne!(m_a.embed_hashes, m_renamed.embed_hashes);
    }
}
