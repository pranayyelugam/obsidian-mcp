use std::io::{BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};
use crate::index::vector::VectorSlab;

/// On-disk binary cache format version.
pub const CACHE_SCHEMA_VERSION: u32 = 1;

const CACHE_MAGIC: &[u8; 8] = b"OBSMCP01";
const SPLIT_DOC_MAGIC: &[u8; 8] = b"OBSDOC02";
const SPLIT_MERKLE_MAGIC: &[u8; 8] = b"OBSMRK02";
const SPLIT_VEC_MAGIC: &[u8; 8] = b"OBSVEC02";
const CACHE_FILENAME: &str = "index.bin";
const DOCS_CACHE_FILENAME: &str = "docs.bin";
const MERKLE_CACHE_FILENAME: &str = "merkle.bin";
const CACHE_LOCK_FILENAME: &str = ".cache.lock";
const MIN_CACHE_BYTES: usize = 44;
const MAX_CACHE_FILE_BYTES: usize = 256 * 1024 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[allow(clippy::disallowed_methods)]
struct CacheFileLock {
    file: std::fs::File,
}

impl Drop for CacheFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[allow(clippy::disallowed_methods)]
fn lock_cache_dir(dir: &Path, exclusive: bool) -> VaultResult<Option<CacheFileLock>> {
    if !exclusive && !dir.exists() {
        return Ok(None);
    }
    if exclusive {
        ensure_cache_dir(dir)?;
    }
    let lock_path = dir.join(CACHE_LOCK_FILENAME);
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(exclusive).create(exclusive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = match opts.open(&lock_path) {
        Ok(f) => f,
        Err(e) if !exclusive && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(VaultError::internal(format!(
                "failed to open cache lock file: {e}"
            )));
        }
    };
    let res = if exclusive {
        file.lock()
    } else {
        file.lock_shared()
    };
    res.map_err(|e| VaultError::internal(format!("failed to acquire cache lock: {e}")))?;
    Ok(Some(CacheFileLock { file }))
}

#[allow(clippy::disallowed_methods)]
fn sync_cache_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

struct StdIoHashedWriter<'a, W: Write> {
    inner: &'a mut HashedWriter<W>,
}

impl<W: Write> Write for StdIoHashedWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write_bytes(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.writer.flush()
    }
}

/// Computes the deterministic filename for a model's separate vector cache slab
/// (`vectors-<16-char-blake3>.bin`), allowing multiple embedding models to coexist without
/// clobbering parsed docs or each other's vectors.
pub fn vectors_cache_filename(model_id: &str) -> String {
    let hex = blake3::hash(model_id.as_bytes()).to_hex();
    format!("vectors-{}.bin", &hex.as_str()[..16])
}

/// Return the default out-of-vault cache root directory (`<cache_dir>/obsidian-mcp`).
pub fn default_cache_root() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("obsidian-mcp"))
}

/// Derive a deterministic per-vault cache directory using a 16-char hex BLAKE3 slug
/// of the canonical vault path.
pub fn vault_cache_dir(cache_root: &Path, canonical_vault_path: &Path) -> PathBuf {
    let path_str = canonical_vault_path.to_string_lossy();
    let hash = blake3::hash(path_str.as_bytes());
    let hex_full = hash.to_hex();
    cache_root.join(&hex_full.as_str()[..16])
}

struct HashedWriter<W: Write> {
    writer: BufWriter<W>,
    hasher: blake3::Hasher,
}

impl<W: Write> HashedWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            writer: BufWriter::new(inner),
            hasher: blake3::Hasher::new(),
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.hasher.update(bytes);
        self.writer.write_all(bytes)
    }

    fn finish_and_into_inner(mut self) -> std::io::Result<W> {
        let checksum = self.hasher.finalize();
        self.writer.write_all(checksum.as_bytes())?;
        self.writer.flush()?;
        self.writer.into_inner().map_err(|e| e.into_error())
    }
}

#[allow(clippy::disallowed_methods)]
fn ensure_cache_dir(dir: &Path) -> VaultResult<()> {
    std::fs::create_dir_all(dir)
        .map_err(|e| VaultError::internal(format!("failed to create cache directory: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| {
            VaultError::internal(format!("failed to set cache directory permissions: {e}"))
        })?;
    }
    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn open_temp_cache_file(dir: &Path) -> VaultResult<(PathBuf, std::fs::File)> {
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(".tmp-{pid}-{seq}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&tmp_path) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Err(e) = file.set_permissions(std::fs::Permissions::from_mode(0o600)) {
                        drop(file);
                        let _ = std::fs::remove_file(&tmp_path);
                        return Err(VaultError::internal(format!(
                            "failed to set cache file permissions: {e}"
                        )));
                    }
                }
                return Ok((tmp_path, file));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(VaultError::internal(format!(
                    "failed to create temporary cache file: {e}"
                )));
            }
        }
    }
    Err(VaultError::internal(
        "exhausted attempts to allocate temporary cache file",
    ))
}

#[allow(clippy::disallowed_methods)]
fn commit_temp_cache_file(tmp_path: &Path, final_path: &Path) -> VaultResult<()> {
    std::fs::rename(tmp_path, final_path).map_err(|e| {
        let _ = std::fs::remove_file(tmp_path);
        VaultError::internal(format!("failed to rename cache file: {e}"))
    })?;
    if let Some(parent) = final_path.parent() {
        sync_cache_dir(parent);
    }
    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn cleanup_temp_file(tmp_path: &Path) {
    let _ = std::fs::remove_file(tmp_path);
}

/// Atomically persist metadata `meta` and `vector_slab` into `dir/index.bin`.
///
/// Enforces `0o700` permissions on `dir` and `0o600` on `index.bin` on Unix,
/// writing via `.tmp-<pid>-<seq>` + `sync_all()` + `rename()` with a trailing
/// 32-byte BLAKE3 integrity checksum.
pub fn save_vault_cache<T: Serialize>(
    dir: &Path,
    model_id: &str,
    meta: &T,
    vector_slab: &VectorSlab,
) -> VaultResult<()> {
    let num_vecs = vector_slab.scales.len();
    if vector_slab.embed_hashes.len() != num_vecs {
        return Err(VaultError::validation(
            "vector slab embed_hashes length does not match scales length",
        ));
    }
    let expected_data_len = num_vecs
        .checked_mul(vector_slab.dim)
        .ok_or_else(|| VaultError::limit_exceeded("vector slab dimensions overflow usize"))?;
    if vector_slab.data.len() != expected_data_len {
        return Err(VaultError::validation(
            "vector slab data length does not match num_vecs * dim",
        ));
    }

    let model_id_bytes = model_id.as_bytes();
    let model_id_len = u32::try_from(model_id_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("model_id exceeds u32::MAX bytes"))?;
    let dim_u32 = u32::try_from(vector_slab.dim)
        .map_err(|_| VaultError::limit_exceeded("vector dimension exceeds u32::MAX"))?;
    let num_vecs_u64 = u64::try_from(num_vecs)
        .map_err(|_| VaultError::limit_exceeded("vector count exceeds u64::MAX"))?;

    let meta_bytes = postcard::to_allocvec(meta)
        .map_err(|e| VaultError::internal(format!("failed to serialize cache metadata: {e}")))?;
    let meta_len = u64::try_from(meta_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("cache metadata exceeds u64::MAX bytes"))?;

    ensure_cache_dir(dir)?;
    let (tmp_path, file) = open_temp_cache_file(dir)?;

    let write_res = (|| -> std::io::Result<std::fs::File> {
        let mut hw = HashedWriter::new(file);
        hw.write_bytes(CACHE_MAGIC)?;
        hw.write_bytes(&CACHE_SCHEMA_VERSION.to_le_bytes())?;
        hw.write_bytes(&model_id_len.to_le_bytes())?;
        hw.write_bytes(model_id_bytes)?;
        hw.write_bytes(&meta_len.to_le_bytes())?;
        hw.write_bytes(&meta_bytes)?;
        hw.write_bytes(&dim_u32.to_le_bytes())?;
        hw.write_bytes(&num_vecs_u64.to_le_bytes())?;

        for &scale in &vector_slab.scales {
            hw.write_bytes(&scale.to_le_bytes())?;
        }
        for hash in &vector_slab.embed_hashes {
            hw.write_bytes(hash)?;
        }
        // Write `i8` slab in chunks without unsafe casting.
        let mut buf = [0_u8; 4096];
        for chunk in vector_slab.data.chunks(buf.len()) {
            for (dst, &src) in buf.iter_mut().zip(chunk.iter()) {
                *dst = src as u8;
            }
            hw.write_bytes(&buf[..chunk.len()])?;
        }

        hw.finish_and_into_inner()
    })();

    let file = match write_res {
        Ok(file) => file,
        Err(e) => {
            cleanup_temp_file(&tmp_path);
            return Err(VaultError::internal(format!(
                "failed to write cache file: {e}"
            )));
        }
    };

    if let Err(e) = file.sync_all() {
        drop(file);
        cleanup_temp_file(&tmp_path);
        return Err(VaultError::internal(format!(
            "failed to fsync cache file: {e}"
        )));
    }
    drop(file);

    let final_path = dir.join(CACHE_FILENAME);
    commit_temp_cache_file(&tmp_path, &final_path)
}

#[allow(clippy::disallowed_methods)]
fn read_cache_file_bytes(path: &Path) -> VaultResult<Option<Vec<u8>>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(VaultError::internal(format!(
                "failed to stat cache file: {e}"
            )));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        eprintln!(
            "[obsidian-mcp] warning: ignoring non-regular/symlink cache file '{}'",
            path.display()
        );
        return Ok(None);
    }
    if meta.len() > MAX_CACHE_FILE_BYTES as u64 {
        eprintln!(
            "[obsidian-mcp] warning: ignoring oversized cache file '{}' ({} bytes > limit {MAX_CACHE_FILE_BYTES})",
            path.display(),
            meta.len()
        );
        return Ok(None);
    }

    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(VaultError::internal(format!(
                "failed to open cache file: {e}"
            )));
        }
    };

    let mut bytes = Vec::with_capacity((meta.len() as usize).min(16 * 1024 * 1024));
    file.take(MAX_CACHE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| VaultError::internal(format!("failed to read cache file: {e}")))?;
    if bytes.len() > MAX_CACHE_FILE_BYTES {
        eprintln!(
            "[obsidian-mcp] warning: cache file '{}' exceeded {MAX_CACHE_FILE_BYTES} bytes while reading; invalidating",
            path.display()
        );
        return Ok(None);
    }
    Ok(Some(bytes))
}

struct SliceCursor<'a> {
    buf: &'a [u8],
}

impl<'a> SliceCursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.buf.split_at_checked(len)?;
        self.buf = tail;
        Some(head)
    }

    fn read_u32_le(&mut self) -> Option<u32> {
        let bytes: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    fn read_u64_le(&mut self) -> Option<u64> {
        let bytes: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    fn remaining(&self) -> usize {
        self.buf.len()
    }
}

fn parse_cache_payload<T: for<'de> Deserialize<'de>>(
    payload: &[u8],
    expected_model_id: &str,
) -> Option<(T, VectorSlab)> {
    let mut cursor = SliceCursor::new(payload);

    let magic = cursor.take(8)?;
    if magic != CACHE_MAGIC {
        return None;
    }

    let version = cursor.read_u32_le()?;
    if version != CACHE_SCHEMA_VERSION {
        return None;
    }

    let model_id_len = usize::try_from(cursor.read_u32_le()?).ok()?;
    let model_id_bytes = cursor.take(model_id_len)?;
    let model_id = std::str::from_utf8(model_id_bytes).ok()?;
    if model_id != expected_model_id {
        return None;
    }

    let meta_len = usize::try_from(cursor.read_u64_le()?).ok()?;
    let meta_bytes = cursor.take(meta_len)?;
    let meta: T = postcard::from_bytes(meta_bytes).ok()?;

    let dim = usize::try_from(cursor.read_u32_le()?).ok()?;
    let num_vecs = usize::try_from(cursor.read_u64_le()?).ok()?;

    let scales_bytes_len = num_vecs.checked_mul(4)?;
    let hashes_bytes_len = num_vecs.checked_mul(32)?;
    let data_bytes_len = num_vecs.checked_mul(dim)?;
    let expected_remaining = scales_bytes_len
        .checked_add(hashes_bytes_len)?
        .checked_add(data_bytes_len)?;
    if cursor.remaining() != expected_remaining {
        return None;
    }

    let scales_bytes = cursor.take(scales_bytes_len)?;
    let (scale_chunks, scale_rem) = scales_bytes.as_chunks::<4>();
    if !scale_rem.is_empty() {
        return None;
    }
    let scales: Vec<f32> = scale_chunks
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();

    let hashes_bytes = cursor.take(hashes_bytes_len)?;
    let (hash_chunks, hash_rem) = hashes_bytes.as_chunks::<32>();
    if !hash_rem.is_empty() {
        return None;
    }
    let embed_hashes: Vec<[u8; 32]> = hash_chunks.to_vec();

    let data_bytes = cursor.take(data_bytes_len)?;
    let data: Vec<i8> = data_bytes.iter().map(|&b| b as i8).collect();

    if cursor.remaining() != 0 {
        return None;
    }

    let slab = VectorSlab::from_parts(model_id, dim, data, scales, embed_hashes);

    Some((meta, slab))
}

fn save_split_postcard_file<T: Serialize>(
    dir: &Path,
    filename: &str,
    magic: &[u8; 8],
    payload: &T,
) -> VaultResult<()> {
    let _lock = lock_cache_dir(dir, true)?;
    let (tmp_path, file) = open_temp_cache_file(dir)?;

    let write_res = (|| -> VaultResult<std::fs::File> {
        let mut hw = HashedWriter::new(file);
        hw.write_bytes(magic)
            .map_err(|e| VaultError::internal(format!("failed to write cache magic: {e}")))?;
        hw.write_bytes(&CACHE_SCHEMA_VERSION.to_le_bytes())
            .map_err(|e| VaultError::internal(format!("failed to write cache version: {e}")))?;
        {
            let mut sio = StdIoHashedWriter { inner: &mut hw };
            postcard::to_io(payload, &mut sio).map_err(|e| {
                VaultError::internal(format!("failed to stream cache payload '{filename}': {e}"))
            })?;
        }
        hw.finish_and_into_inner().map_err(|e| {
            VaultError::internal(format!("failed to finalize cache '{filename}': {e}"))
        })
    })();

    let file = match write_res {
        Ok(f) => f,
        Err(e) => {
            cleanup_temp_file(&tmp_path);
            return Err(e);
        }
    };
    if let Err(e) = file.sync_all() {
        drop(file);
        cleanup_temp_file(&tmp_path);
        return Err(VaultError::internal(format!(
            "failed to fsync cache file '{filename}': {e}"
        )));
    }
    drop(file);
    commit_temp_cache_file(&tmp_path, &dir.join(filename))
}

fn load_split_postcard_file<T: for<'de> Deserialize<'de>>(
    dir: &Path,
    filename: &str,
    expected_magic: &[u8; 8],
) -> VaultResult<Option<T>> {
    let _lock = lock_cache_dir(dir, false)?;
    let path = dir.join(filename);
    let Some(bytes) = read_cache_file_bytes(&path)? else {
        return Ok(None);
    };
    if bytes.len() < 8 + 4 + 32 {
        eprintln!("[obsidian-mcp] warning: split cache '{filename}' truncated; invalidating");
        return Ok(None);
    }
    let (payload, checksum) = bytes.split_at(bytes.len() - 32);
    if blake3::hash(payload).as_bytes() != checksum {
        eprintln!("[obsidian-mcp] warning: split cache '{filename}' checksum mismatch; rebuilding");
        return Ok(None);
    }
    let (magic, rest) = payload.split_at(8);
    if magic != expected_magic {
        eprintln!("[obsidian-mcp] warning: split cache '{filename}' magic mismatch; rebuilding");
        return Ok(None);
    }
    let (ver_bytes, body) = rest.split_at(4);
    let ver = u32::from_le_bytes(ver_bytes.try_into().unwrap_or([0; 4]));
    if ver != CACHE_SCHEMA_VERSION {
        eprintln!(
            "[obsidian-mcp] info: split cache '{filename}' version {ver} differs from {CACHE_SCHEMA_VERSION}; rebuilding"
        );
        return Ok(None);
    }
    match postcard::from_bytes::<T>(body) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            eprintln!("[obsidian-mcp] warning: failed to decode split cache '{filename}': {e}");
            Ok(None)
        }
    }
}

/// Persists parsed document metadata (`docs.bin`) independently of any embedding model.
pub fn save_docs_cache<T: Serialize>(dir: &Path, payload: &T) -> VaultResult<()> {
    save_split_postcard_file(dir, DOCS_CACHE_FILENAME, SPLIT_DOC_MAGIC, payload)
}

/// Loads parsed document metadata (`docs.bin`), returning `Ok(None)` if absent or stale.
pub fn load_docs_cache<T: for<'de> Deserialize<'de>>(dir: &Path) -> VaultResult<Option<T>> {
    load_split_postcard_file(dir, DOCS_CACHE_FILENAME, SPLIT_DOC_MAGIC)
}

/// Persists compact delta-compressed Merkle history (`merkle.bin`).
pub fn save_merkle_cache<T: Serialize>(dir: &Path, payload: &T) -> VaultResult<()> {
    save_split_postcard_file(dir, MERKLE_CACHE_FILENAME, SPLIT_MERKLE_MAGIC, payload)
}

/// Loads compact Merkle history (`merkle.bin`), returning `Ok(None)` if absent or stale.
pub fn load_merkle_cache<T: for<'de> Deserialize<'de>>(dir: &Path) -> VaultResult<Option<T>> {
    load_split_postcard_file(dir, MERKLE_CACHE_FILENAME, SPLIT_MERKLE_MAGIC)
}

/// Persists a [`VectorSlab`] to its model-specific file (`vectors-<16hex>.bin`), so switching
/// to another model or `NoopEmbedder` never destroys existing cached embeddings.
pub fn save_vectors_cache(dir: &Path, model_id: &str, vector_slab: &VectorSlab) -> VaultResult<()> {
    if vector_slab.dim == 0 {
        return Ok(());
    }
    let num_vecs = vector_slab.scales.len();
    if vector_slab.embed_hashes.len() != num_vecs {
        return Err(VaultError::validation(
            "vector slab embed_hashes length does not match scales length",
        ));
    }
    let expected_data_len = num_vecs
        .checked_mul(vector_slab.dim)
        .ok_or_else(|| VaultError::limit_exceeded("vector slab dimensions overflow usize"))?;
    if vector_slab.data.len() != expected_data_len {
        return Err(VaultError::validation(
            "vector slab data length does not match num_vecs * dim",
        ));
    }

    let filename = vectors_cache_filename(model_id);
    let _lock = lock_cache_dir(dir, true)?;
    let (tmp_path, file) = open_temp_cache_file(dir)?;

    let model_id_bytes = model_id.as_bytes();
    let model_id_len = u32::try_from(model_id_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("model_id exceeds u32::MAX bytes"))?;
    let dim_u32 = u32::try_from(vector_slab.dim)
        .map_err(|_| VaultError::limit_exceeded("vector dimension exceeds u32::MAX"))?;
    let num_vecs_u64 = u64::try_from(num_vecs)
        .map_err(|_| VaultError::limit_exceeded("vector count exceeds u64::MAX"))?;

    let write_res = (|| -> std::io::Result<std::fs::File> {
        let mut hw = HashedWriter::new(file);
        hw.write_bytes(SPLIT_VEC_MAGIC)?;
        hw.write_bytes(&CACHE_SCHEMA_VERSION.to_le_bytes())?;
        hw.write_bytes(&model_id_len.to_le_bytes())?;
        hw.write_bytes(model_id_bytes)?;
        hw.write_bytes(&dim_u32.to_le_bytes())?;
        hw.write_bytes(&num_vecs_u64.to_le_bytes())?;
        for &scale in &vector_slab.scales {
            hw.write_bytes(&scale.to_le_bytes())?;
        }
        for hash in &vector_slab.embed_hashes {
            hw.write_bytes(hash)?;
        }
        let mut buf = [0_u8; 4096];
        for chunk in vector_slab.data.chunks(buf.len()) {
            for (dst, &src) in buf.iter_mut().zip(chunk.iter()) {
                *dst = src as u8;
            }
            hw.write_bytes(&buf[..chunk.len()])?;
        }
        hw.finish_and_into_inner()
    })();

    let file = match write_res {
        Ok(f) => f,
        Err(e) => {
            cleanup_temp_file(&tmp_path);
            return Err(VaultError::internal(format!(
                "failed to write vector cache '{filename}': {e}"
            )));
        }
    };
    if let Err(e) = file.sync_all() {
        drop(file);
        cleanup_temp_file(&tmp_path);
        return Err(VaultError::internal(format!(
            "failed to fsync vector cache '{filename}': {e}"
        )));
    }
    drop(file);
    commit_temp_cache_file(&tmp_path, &dir.join(filename))
}

/// Loads the model-specific vector slab cache (`vectors-<16hex>.bin`), rebuilding 1-bit binary
/// shortlist codes on load.
pub fn load_vectors_cache(dir: &Path, expected_model_id: &str) -> VaultResult<Option<VectorSlab>> {
    let filename = vectors_cache_filename(expected_model_id);
    let _lock = lock_cache_dir(dir, false)?;
    let Some(bytes) = read_cache_file_bytes(&dir.join(&filename))? else {
        return Ok(None);
    };
    if bytes.len() < 8 + 4 + 4 + 4 + 8 + 32 {
        return Ok(None);
    }
    let (payload, checksum) = bytes.split_at(bytes.len() - 32);
    if blake3::hash(payload).as_bytes() != checksum {
        eprintln!(
            "[obsidian-mcp] warning: vector cache '{filename}' checksum mismatch; rebuilding"
        );
        return Ok(None);
    }

    let mut cursor = SliceCursor::new(payload);
    if cursor.take(8) != Some(SPLIT_VEC_MAGIC) {
        return Ok(None);
    }
    if cursor.read_u32_le() != Some(CACHE_SCHEMA_VERSION) {
        return Ok(None);
    }
    let Some(model_len) = cursor.read_u32_le().and_then(|v| usize::try_from(v).ok()) else {
        return Ok(None);
    };
    let Some(model_bytes) = cursor.take(model_len) else {
        return Ok(None);
    };
    let Ok(model_id) = std::str::from_utf8(model_bytes) else {
        return Ok(None);
    };
    if model_id != expected_model_id {
        return Ok(None);
    }
    let Some(dim) = cursor.read_u32_le().and_then(|v| usize::try_from(v).ok()) else {
        return Ok(None);
    };
    let Some(num_vecs) = cursor.read_u64_le().and_then(|v| usize::try_from(v).ok()) else {
        return Ok(None);
    };
    let Some(scales_len) = num_vecs.checked_mul(4) else {
        return Ok(None);
    };
    let Some(hashes_len) = num_vecs.checked_mul(32) else {
        return Ok(None);
    };
    let Some(data_len) = num_vecs.checked_mul(dim) else {
        return Ok(None);
    };
    let Some(expected_rem) = scales_len
        .checked_add(hashes_len)
        .and_then(|v| v.checked_add(data_len))
    else {
        return Ok(None);
    };
    if cursor.remaining() != expected_rem {
        return Ok(None);
    }

    let scales_bytes = cursor.take(scales_len).expect("verified remaining");
    let (scale_chunks, _) = scales_bytes.as_chunks::<4>();
    let scales: Vec<f32> = scale_chunks
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    let hashes_bytes = cursor.take(hashes_len).expect("verified remaining");
    let (hash_chunks, _) = hashes_bytes.as_chunks::<32>();
    let embed_hashes: Vec<[u8; 32]> = hash_chunks.to_vec();
    let data_bytes = cursor.take(data_len).expect("verified remaining");
    let data: Vec<i8> = data_bytes.iter().map(|&b| b as i8).collect();

    Ok(Some(VectorSlab::from_parts(
        model_id,
        dim,
        data,
        scales,
        embed_hashes,
    )))
}

/// Load and verify `dir/index.bin`.
///
/// Cleanly returns `Ok(None)` if the cache does not exist or fails any size,
/// BLAKE3 checksum, magic, schema version, model ID, or decoding check.
pub fn load_vault_cache<T: for<'de> Deserialize<'de>>(
    dir: &Path,
    expected_model_id: &str,
) -> VaultResult<Option<(T, VectorSlab)>> {
    let path = dir.join(CACHE_FILENAME);
    let Some(bytes) = read_cache_file_bytes(&path)? else {
        return Ok(None);
    };

    if bytes.len() < MIN_CACHE_BYTES {
        return Ok(None);
    }

    let (payload, checksum) = bytes.split_at(bytes.len() - 32);
    let actual_checksum = blake3::hash(payload);
    if actual_checksum.as_bytes() != checksum {
        return Ok(None);
    }

    Ok(parse_cache_payload(payload, expected_model_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct DummyMeta {
        generation: u64,
        note_count: usize,
        root_hash: [u8; 32],
    }

    #[test]
    fn test_default_cache_root_ends_with_obsidian_mcp() {
        if let Some(root) = default_cache_root() {
            assert_eq!(
                root.file_name().and_then(|s| s.to_str()),
                Some("obsidian-mcp")
            );
        }
    }

    #[test]
    fn test_vault_cache_dir_uses_16_char_hex_slug() {
        let root = Path::new("/tmp/cache-root");
        let dir1 = vault_cache_dir(root, Path::new("/Users/alice/VaultA"));
        let dir2 = vault_cache_dir(root, Path::new("/Users/alice/VaultB"));
        assert_ne!(dir1, dir2);
        let slug = dir1.file_name().unwrap().to_str().unwrap();
        assert_eq!(slug.len(), 16);
        assert!(
            slug.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_uppercase())
        );
        assert_eq!(
            dir1,
            vault_cache_dir(root, Path::new("/Users/alice/VaultA"))
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn test_save_and_load_vault_cache_roundtrip_and_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("vault-slug");

        let meta = DummyMeta {
            generation: 42,
            note_count: 3,
            root_hash: [0xAB; 32],
        };
        let mut slab = VectorSlab::new("potion-test", 4);
        slab.push_f32(&[1.0, 2.0, 3.0, 4.0], [0x11; 32]).unwrap();
        slab.push_f32(&[-1.0, 0.5, 0.0, 2.0], [0x22; 32]).unwrap();

        save_vault_cache(&cache_dir, "potion-test", &meta, &slab).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&cache_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            let file_mode = std::fs::metadata(cache_dir.join(CACHE_FILENAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600);
        }

        let loaded: Option<(DummyMeta, VectorSlab)> =
            load_vault_cache(&cache_dir, "potion-test").unwrap();
        let (loaded_meta, loaded_slab) = loaded.expect("cache should load");
        assert_eq!(loaded_meta, meta);
        assert_eq!(loaded_slab.dim, slab.dim);
        assert_eq!(loaded_slab.model_id, "potion-test");
        assert_eq!(loaded_slab.scales, slab.scales);
        assert_eq!(loaded_slab.embed_hashes, slab.embed_hashes);
        assert_eq!(loaded_slab.data, slab.data);

        // Wrong model_id returns Ok(None) cleanly.
        let wrong_model: Option<(DummyMeta, VectorSlab)> =
            load_vault_cache(&cache_dir, "other-model").unwrap();
        assert!(wrong_model.is_none());
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn test_load_vault_cache_rejects_missing_truncated_and_corrupted() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("vault-corrupt");

        // Missing cache file -> Ok(None)
        let missing: Option<(DummyMeta, VectorSlab)> = load_vault_cache(&cache_dir, "m1").unwrap();
        assert!(missing.is_none());

        let meta = DummyMeta {
            generation: 1,
            note_count: 1,
            root_hash: [0xCD; 32],
        };
        let mut slab = VectorSlab::new("m1", 2);
        slab.push_f32(&[0.6, 0.8], [0x33; 32]).unwrap();
        save_vault_cache(&cache_dir, "m1", &meta, &slab).unwrap();

        let index_path = cache_dir.join(CACHE_FILENAME);
        let original = std::fs::read(&index_path).unwrap();

        // Corrupt a payload byte -> checksum fails -> Ok(None)
        let mut corrupted = original.clone();
        corrupted[10] ^= 0xFF;
        std::fs::write(&index_path, &corrupted).unwrap();
        assert!(
            load_vault_cache::<DummyMeta>(&cache_dir, "m1")
                .unwrap()
                .is_none()
        );

        // Corrupt trailing checksum -> Ok(None)
        let mut bad_sum = original.clone();
        let last = bad_sum.len() - 1;
        bad_sum[last] ^= 0x01;
        std::fs::write(&index_path, &bad_sum).unwrap();
        assert!(
            load_vault_cache::<DummyMeta>(&cache_dir, "m1")
                .unwrap()
                .is_none()
        );

        // Too short (< 44 bytes) -> Ok(None)
        std::fs::write(&index_path, &original[..30]).unwrap();
        assert!(
            load_vault_cache::<DummyMeta>(&cache_dir, "m1")
                .unwrap()
                .is_none()
        );

        // Valid BLAKE3 checksum over wrong magic -> Ok(None)
        let mut wrong_magic_payload = original[..original.len() - 32].to_vec();
        wrong_magic_payload[0] = b'X';
        let sum = blake3::hash(&wrong_magic_payload);
        wrong_magic_payload.extend_from_slice(sum.as_bytes());
        std::fs::write(&index_path, &wrong_magic_payload).unwrap();
        assert!(
            load_vault_cache::<DummyMeta>(&cache_dir, "m1")
                .unwrap()
                .is_none()
        );

        // Valid BLAKE3 checksum over stale schema version -> Ok(None)
        let mut stale_schema_payload = original[..original.len() - 32].to_vec();
        stale_schema_payload[8..12].copy_from_slice(&99_u32.to_le_bytes());
        let sum = blake3::hash(&stale_schema_payload);
        stale_schema_payload.extend_from_slice(sum.as_bytes());
        std::fs::write(&index_path, &stale_schema_payload).unwrap();
        assert!(
            load_vault_cache::<DummyMeta>(&cache_dir, "m1")
                .unwrap()
                .is_none()
        );
    }
}
