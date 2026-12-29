use crate::error::{VaultError, VaultResult};
use crate::security::path_gate::{PathGate, PathOp, ValidatedDirPath, ValidatedRelPath};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, Metadata, OpenOptions};
use jiff::Timestamp;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;
use unicode_normalization::UnicodeNormalization;

pub const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_BINARY_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_OBSP_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_WALK_DEPTH: usize = 32;
pub const MAX_WALK_FILES: usize = 100_000;
pub const OBSIDIAN_MCP_DIR: &str = ".obsidian-mcp";
pub const OBSP_STORE_FILENAME: &str = "store.obsp";
pub const OBSP_BACKUP_FILENAME: &str = "store.obsp.bak";
const OBSP_LOCK_FILENAME: &str = "store.lock";

const MAX_CONFIG_BYTES: usize = 1024 * 1024;
const MAX_MCPIGNORE_BYTES: usize = 256 * 1024;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Cross-process OS advisory file lock guard on `.obsidian-mcp/store.lock`.
#[derive(Debug)]
pub struct StoreFileLock {
    file: std::fs::File,
}

impl Drop for StoreFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadTextFile {
    pub rel_path: String,
    pub content: String,
    pub content_hash: String,
    pub size: u64,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadBinaryFile {
    pub rel_path: String,
    pub bytes: Vec<u8>,
    pub content_hash: String,
    pub size: u64,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStat {
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i128,
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteResult {
    pub rel_path: String,
    pub content_hash: String,
    pub size: u64,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteResult {
    pub rel_path: String,
    pub trashed_to: Option<String>,
    pub permanent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VaultFileEntry {
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashEntryInfo {
    pub trash_rel_path: String,
    pub original_rel_path: String,
    pub size: u64,
    pub mtime_ns: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveDirResult {
    pub from_rel: String,
    pub to_rel: String,
    pub moved_files: Vec<(String, String)>,
}

/// Capability-sandboxed filesystem jail rooted at the canonical Obsidian vault directory.
/// All operations validate relative paths via `PathGate`, refuse symlinks at every traversal
/// step, use `FollowSymlinks::No`, and never expose `canonical_root` in error messages.
pub struct VaultJail {
    root: Dir,
    canonical_root: PathBuf,
    path_gate: PathGate,
    read_only: bool,
    allow_permanent_delete: bool,
    write_lock: Mutex<()>,
}

impl VaultJail {
    /// Opens a vault root directory inside a `cap_std::fs::Dir` capability handle.
    pub fn open(
        vault_root: impl AsRef<Path>,
        path_gate: PathGate,
        read_only: bool,
        allow_permanent_delete: bool,
    ) -> VaultResult<Self> {
        let canonical_root = canonicalize_vault_root(vault_root.as_ref())?;
        let root = Dir::open_ambient_dir(&canonical_root, cap_std::ambient_authority())
            .map_err(|e| map_io_err("open vault root directory", e))?;
        let meta = root
            .dir_metadata()
            .map_err(|e| map_io_err("inspect vault root directory", e))?;
        if !meta.is_dir() {
            return Err(VaultError::validation(
                "vault root must point to a directory",
            ));
        }

        let jail = Self {
            root,
            canonical_root,
            path_gate,
            read_only,
            allow_permanent_delete,
            write_lock: Mutex::new(()),
        };
        if !read_only
            && matches!(jail.open_obsp_dir_if_exists(), Ok(Some(_)))
            && let Ok(Some(_lock)) = jail.try_lock_store_exclusive()
        {
            let _ = jail.sweep_stale_tmp_files();
        }
        Ok(jail)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn allow_permanent_delete(&self) -> bool {
        self.allow_permanent_delete
    }

    pub fn canonical_root(&self) -> &Path {
        &self.canonical_root
    }

    pub fn path_gate(&self) -> &PathGate {
        &self.path_gate
    }

    pub fn set_ignore_filters(&mut self, user_ignore: Vec<Regex>, mcpignore: Vec<Regex>) {
        self.path_gate = PathGate::new(user_ignore, mcpignore);
    }

    /// Reads an allowlisted Obsidian config file (`"app.json"` or `"daily-notes.json"`)
    /// from `.obsidian/`, verifying neither `.obsidian` nor the file is a symlink.
    pub fn read_obsidian_config_file(&self, filename: &str) -> VaultResult<Option<String>> {
        if filename != "app.json" && filename != "daily-notes.json" {
            return Err(VaultError::policy_denied(
                "only allowlisted .obsidian config files may be read",
            ));
        }

        let obs_meta = match self.root.symlink_metadata(".obsidian") {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err("inspect .obsidian directory", e)),
        };

        if obs_meta.file_type().is_symlink() || !obs_meta.is_dir() {
            return Err(VaultError::policy_denied(
                ".obsidian must be a real non-symlink directory",
            ));
        }

        let obs_dir = self
            .root
            .open_dir(".obsidian")
            .map_err(|e| map_io_err("open .obsidian directory", e))?;

        match Self::read_optional_utf8_no_symlink(&obs_dir, filename, MAX_CONFIG_BYTES)? {
            Some((text, _, _)) => Ok(Some(text)),
            None => Ok(None),
        }
    }

    /// Reads the root `.mcpignore` file if present as a regular non-symlink file (max 256 KiB).
    pub fn read_root_mcpignore(&self) -> VaultResult<Option<String>> {
        match Self::read_optional_utf8_no_symlink(&self.root, ".mcpignore", MAX_MCPIGNORE_BYTES)? {
            Some((text, _, _)) => Ok(Some(text)),
            None => Ok(None),
        }
    }

    /// Opens `.obsidian-mcp/store.obsp` read-only without following symlinks, returning `Ok(None)`
    /// if the `.obsidian-mcp` directory or `store.obsp` file does not exist.
    pub fn open_obsp_store_read(&self) -> VaultResult<Option<cap_std::fs::File>> {
        let Some(dir) = self.open_obsp_dir_if_exists()? else {
            return Ok(None);
        };
        let Some(meta) = Self::inspect_obsp_store_in_dir(&dir)? else {
            return Ok(None);
        };
        let file = Self::open_checked_obsp_file(
            &dir,
            std::ffi::OsStr::new(OBSP_STORE_FILENAME),
            &meta,
            "store.obsp",
        )?;
        Ok(Some(file))
    }

    /// Opens `.obsidian-mcp/store.obsp.bak` read-only without following symlinks, or returns
    /// `Ok(None)` if no backup generation exists.
    pub fn open_obsp_backup_read(&self) -> VaultResult<Option<cap_std::fs::File>> {
        let Some(dir) = self.open_obsp_dir_if_exists()? else {
            return Ok(None);
        };
        let meta = match dir.symlink_metadata(OBSP_BACKUP_FILENAME) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err("inspect store.obsp.bak", e)),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(VaultError::policy_denied(
                "store.obsp.bak must be a regular non-symlink file",
            ));
        }
        if meta.len() > MAX_OBSP_BYTES as u64 {
            return Err(VaultError::limit_exceeded(format!(
                "store.obsp.bak exceeds maximum size of {MAX_OBSP_BYTES} bytes"
            )));
        }
        let file = Self::open_checked_obsp_file(
            &dir,
            std::ffi::OsStr::new(OBSP_BACKUP_FILENAME),
            &meta,
            "store.obsp.bak",
        )?;
        Ok(Some(file))
    }

    /// Returns the byte size of `.obsidian-mcp/store.obsp` without following symlinks,
    /// or `Ok(None)` if the `.obsidian-mcp` directory or `store.obsp` file does not exist.
    pub fn obsp_store_size(&self) -> VaultResult<Option<u64>> {
        let Some(dir) = self.open_obsp_dir_if_exists()? else {
            return Ok(None);
        };
        let Some(meta) = Self::inspect_obsp_store_in_dir(&dir)? else {
            return Ok(None);
        };
        Ok(Some(meta.len()))
    }

    /// Returns `(size, mtime_ns, dev, ino)` for `.obsidian-mcp/store.obsp` without following
    /// symlinks (using `(0, 0)` for `(dev, ino)` on non-Unix platforms), or `Ok(None)` if absent.
    pub fn obsp_file_fingerprint(&self) -> VaultResult<Option<(u64, i128, u64, u64)>> {
        let Some(dir) = self.open_obsp_dir_if_exists()? else {
            return Ok(None);
        };
        let Some(meta) = Self::inspect_obsp_store_in_dir(&dir)? else {
            return Ok(None);
        };
        let size = meta.len();
        let mtime_ns = metadata_mtime_ns(&meta)?;
        #[cfg(unix)]
        let (dev, ino) = {
            use cap_std::fs::MetadataExt as _;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let (dev, ino) = (0u64, 0u64);
        Ok(Some((size, mtime_ns, dev, ino)))
    }

    /// Reads the 32-byte footer BLAKE3 hash from `.obsidian-mcp/store.obsp`'s 48-byte
    /// trailer without deserializing the footer, or returns `Ok(None)` if absent or invalid.
    pub fn obsp_trailer_merkle(&self) -> VaultResult<Option<[u8; 32]>> {
        use std::io::{Seek, SeekFrom};
        const TRAILER_LEN: u64 = 48;

        let Some(mut file) = self.open_obsp_store_read()? else {
            return Ok(None);
        };
        let len = file
            .seek(SeekFrom::End(0))
            .map_err(|e| map_io_err("seek store.obsp trailer", e))?;
        if len < TRAILER_LEN {
            return Ok(None);
        }
        file.seek(SeekFrom::End(-(TRAILER_LEN as i64)))
            .map_err(|e| map_io_err("seek store.obsp trailer", e))?;
        let mut trailer = [0u8; 48];
        file.read_exact(&mut trailer)
            .map_err(|e| map_io_err("read store.obsp trailer", e))?;
        if &trailer[44..48] != b"OBSP" {
            return Ok(None);
        }
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&trailer[12..44]);
        Ok(Some(hash))
    }

    fn open_store_lock_file(&self, exclusive: bool) -> VaultResult<std::fs::File> {
        let (dir, write_create) = if exclusive {
            if self.read_only {
                return Err(VaultError::read_only("vault is open in read-only mode"));
            }
            (self.ensure_obsp_dir()?, true)
        } else if self.read_only {
            let Some(dir) = self.open_obsp_dir_if_exists()? else {
                return Err(VaultError::not_found(
                    "store.lock directory does not exist in read-only vault",
                ));
            };
            (dir, false)
        } else {
            (self.ensure_obsp_dir()?, true)
        };

        Self::check_lock_file_target(&dir)?;

        let mut opts = OpenOptions::new();
        opts.read(true).follow(FollowSymlinks::No);
        if write_create {
            opts.write(true).create(true);
        }
        let file = dir
            .open_with(OBSP_LOCK_FILENAME, &opts)
            .map_err(|e| map_io_err("open store.lock", e))?;
        let fstat = file
            .metadata()
            .map_err(|e| map_io_err("inspect store.lock metadata", e))?;
        if !fstat.is_file() {
            return Err(VaultError::policy_denied(
                "store.lock must be a regular non-symlink file",
            ));
        }

        Ok(file.into_std())
    }

    /// Acquires an exclusive cross-process OS advisory lock on `.obsidian-mcp/store.lock`.
    pub fn lock_store_exclusive(&self) -> VaultResult<StoreFileLock> {
        let std_file = self.open_store_lock_file(true)?;
        std_file
            .lock()
            .map_err(|e| map_io_err("acquire exclusive store lock", e))?;
        Ok(StoreFileLock { file: std_file })
    }

    /// Non-blocking attempt to acquire an exclusive cross-process OS advisory lock on
    /// `.obsidian-mcp/store.lock`, returning `Ok(None)` if another process holds the lock.
    pub fn try_lock_store_exclusive(&self) -> VaultResult<Option<StoreFileLock>> {
        let std_file = self.open_store_lock_file(true)?;
        match std_file.try_lock() {
            Ok(()) => Ok(Some(StoreFileLock { file: std_file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => {
                Err(map_io_err("try-acquire exclusive store lock", e))
            }
        }
    }

    /// Acquires a shared cross-process OS advisory lock on `.obsidian-mcp/store.lock`.
    pub fn lock_store_shared(&self) -> VaultResult<StoreFileLock> {
        let std_file = self.open_store_lock_file(false)?;
        std_file
            .lock_shared()
            .map_err(|e| map_io_err("acquire shared store lock", e))?;
        Ok(StoreFileLock { file: std_file })
    }

    /// Removes stale `.obsidian-mcp-tmp-*` regular files inside `.obsidian-mcp/`.
    pub fn sweep_stale_tmp_files(&self) -> VaultResult<usize> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let Some(dir) = self.open_obsp_dir_if_exists()? else {
            return Ok(0);
        };

        let mut removed = 0usize;
        let dir_iter = dir
            .entries()
            .map_err(|e| map_io_err("scan .obsidian-mcp for stale temp files", e))?;

        for entry_res in dir_iter {
            let entry = entry_res.map_err(|e| map_io_err("read .obsidian-mcp entry", e))?;
            let Ok(raw_name) = entry.file_name().into_string() else {
                continue;
            };
            if !raw_name.starts_with(".obsidian-mcp-tmp-") {
                continue;
            }
            let meta = match dir.symlink_metadata(&raw_name) {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(_) => continue,
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            match dir.remove_file(&raw_name) {
                Ok(()) => removed += 1,
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(map_io_err("remove stale temp file", e)),
            }
        }

        Ok(removed)
    }

    /// Atomically writes `.obsidian-mcp/store.obsp` inside the vault using a temporary file,
    /// `sync_all`, `.bak` generation rotation, and rename without following symlinks.
    pub fn write_obsp_store_atomic(&self, bytes: &[u8]) -> VaultResult<()> {
        if bytes.len() > MAX_OBSP_BYTES {
            return Err(VaultError::limit_exceeded(format!(
                "store.obsp payload exceeds maximum size of {MAX_OBSP_BYTES} bytes"
            )));
        }
        self.write_obsp_store_streaming(|writer| {
            writer
                .write_all(bytes)
                .map_err(|e| map_io_err("write atomic store temp file", e))
        })
    }

    /// Streams `.obsidian-mcp/store.obsp` atomically through a bounded writer into a temporary
    /// file, calls `sync_all`, rotates any existing `store.obsp` to `store.obsp.bak`, renames
    /// into place, and fsyncs `.obsidian-mcp/`.
    pub fn write_obsp_store_streaming<F>(&self, write_fn: F) -> VaultResult<()>
    where
        F: FnOnce(&mut dyn Write) -> VaultResult<()>,
    {
        self.write_obsp_store_streaming_opts(true, write_fn)
    }

    /// Streams `.obsidian-mcp/store.obsp` atomically through a bounded writer, optionally
    /// rotating any existing `store.obsp` to `store.obsp.bak` before replacing it.
    pub fn write_obsp_store_streaming_opts<F>(
        &self,
        rotate_backup: bool,
        write_fn: F,
    ) -> VaultResult<()>
    where
        F: FnOnce(&mut dyn Write) -> VaultResult<()>,
    {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let dir = self.ensure_obsp_dir()?;

        let has_existing = match dir.symlink_metadata(OBSP_STORE_FILENAME) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(VaultError::policy_denied(
                        "store.obsp must be a regular non-symlink file",
                    ));
                }
                true
            }
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(map_io_err("inspect store.obsp", e)),
        };

        let tmp_name = next_tmp_filename();
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true).follow(FollowSymlinks::No);

        let tmp_file = dir
            .open_with(&tmp_name, &opts)
            .map_err(|e| map_io_err("create atomic store temp file", e))?;

        let mut bounded = BoundedObspWriter {
            inner: std::io::BufWriter::with_capacity(64 * 1024, tmp_file),
            written: 0,
            limit: MAX_OBSP_BYTES,
        };

        let write_res = (|| -> VaultResult<()> {
            write_fn(&mut bounded)?;
            bounded
                .inner
                .flush()
                .map_err(|e| map_io_err("flush atomic store temp file", e))?;
            bounded
                .inner
                .get_ref()
                .sync_all()
                .map_err(|e| map_io_err("sync atomic store temp file", e))?;
            Ok(())
        })();

        drop(bounded);
        if let Err(e) = write_res {
            let _ = dir.remove_file(&tmp_name);
            return Err(e);
        }

        if rotate_backup && has_existing {
            let bak_tmp = format!("{OBSP_BACKUP_FILENAME}.{}", next_tmp_filename());
            if dir.hard_link(OBSP_STORE_FILENAME, &dir, &bak_tmp).is_ok()
                && dir.rename(&bak_tmp, &dir, OBSP_BACKUP_FILENAME).is_err()
            {
                let _ = dir.remove_file(&bak_tmp);
            }
        }

        if let Err(e) = dir.rename(&tmp_name, &dir, OBSP_STORE_FILENAME) {
            let _ = dir.remove_file(&tmp_name);
            return Err(map_io_err("commit atomic store rename", e));
        }
        sync_dir(&dir)?;

        let final_meta = dir
            .symlink_metadata(OBSP_STORE_FILENAME)
            .map_err(|e| map_io_err("stat written store.obsp", e))?;
        if final_meta.file_type().is_symlink() || !final_meta.is_file() {
            return Err(VaultError::policy_denied(
                "written store.obsp unexpectedly became non-regular",
            ));
        }

        Ok(())
    }

    /// Opens an external `.obsp` file read-only without following symlinks at the leaf.
    pub fn open_external_obsp_read(path: &Path) -> VaultResult<cap_std::fs::File> {
        let file_name = path
            .file_name()
            .ok_or_else(|| VaultError::validation("external .obsp path must have a file name"))?;
        let parent_path = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            Some(_) => Path::new("."),
            None => {
                return Err(VaultError::validation(
                    "external .obsp path must have a parent directory",
                ));
            }
        };

        let parent = Dir::open_ambient_dir(parent_path, cap_std::ambient_authority())
            .map_err(|e| map_io_err("open external .obsp parent directory", e))?;
        let meta = parent
            .symlink_metadata(file_name)
            .map_err(|e| map_io_err("inspect external .obsp file", e))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(VaultError::policy_denied(
                "external .obsp file must be a regular non-symlink file",
            ));
        }

        Self::open_checked_obsp_file(&parent, file_name, &meta, "external .obsp file")
    }

    pub fn read_text(&self, raw_path: &str) -> VaultResult<ReadTextFile> {
        let validated = self.path_gate.validate(raw_path, PathOp::ReadText)?;
        let (parent, file_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;
        let (resolved_name, _) =
            Self::resolve_segment_with_meta(&parent, file_name)?.ok_or_else(|| {
                VaultError::not_found(format!("file not found: '{}'", validated.as_str()))
            })?;
        let (bytes, size, mtime_ns) =
            Self::read_bounded_file_no_symlink_opts(&parent, &resolved_name, MAX_TEXT_BYTES, true)
                .map_err(|e| map_not_found(e, "file", validated.as_str()))?;

        if bytes.contains(&0) {
            return Err(VaultError::validation(
                "binary or non-UTF-8 file cannot be read as text",
            ));
        }
        let content = String::from_utf8(bytes).map_err(|_| {
            VaultError::validation("binary or non-UTF-8 file cannot be read as text")
        })?;
        let content_hash = short_sha256(content.as_bytes());

        Ok(ReadTextFile {
            rel_path: validated.as_str().to_string(),
            content,
            content_hash,
            size,
            mtime_ns,
        })
    }

    pub fn read_binary(&self, raw_path: &str) -> VaultResult<ReadBinaryFile> {
        let validated = self.path_gate.validate(raw_path, PathOp::ReadBinary)?;
        let (parent, file_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;
        let (resolved_name, _) =
            Self::resolve_segment_with_meta(&parent, file_name)?.ok_or_else(|| {
                VaultError::not_found(format!("file not found: '{}'", validated.as_str()))
            })?;
        let (bytes, size, mtime_ns) = Self::read_bounded_file_no_symlink_opts(
            &parent,
            &resolved_name,
            MAX_BINARY_BYTES,
            true,
        )
        .map_err(|e| map_not_found(e, "file", validated.as_str()))?;
        let content_hash = short_sha256(&bytes);

        Ok(ReadBinaryFile {
            rel_path: validated.as_str().to_string(),
            bytes,
            content_hash,
            size,
            mtime_ns,
        })
    }

    pub fn exists(&self, raw_path: &str) -> VaultResult<bool> {
        let validated = self.path_gate.validate(raw_path, PathOp::ReadText)?;
        let segments = validated.segments();
        let Some((file_name, parent_segs)) = segments.split_last() else {
            return Ok(false);
        };

        let parent = match self.open_parent_dir_no_symlink(parent_segs, false) {
            Ok(dir) => dir,
            Err(e) if e.code == crate::error::ErrorCode::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };

        match Self::resolve_segment_with_meta(&parent, file_name)? {
            Some((_, meta)) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied("symlink target is forbidden"));
                }
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub fn stat(&self, raw_path: &str, compute_hash: bool) -> VaultResult<FileStat> {
        let validated = self.path_gate.validate(raw_path, PathOp::ReadText)?;
        let (parent, file_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;

        let (resolved_name, meta) = Self::resolve_segment_with_meta(&parent, file_name)?
            .ok_or_else(|| {
                VaultError::not_found(format!("file not found: '{}'", validated.as_str()))
            })?;
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied("symlink file is forbidden"));
        }
        if !meta.is_file() {
            return Err(VaultError::validation("target path is not a regular file"));
        }

        if compute_hash {
            let (bytes, size, mtime_ns) = Self::read_bounded_file_no_symlink_opts(
                &parent,
                &resolved_name,
                MAX_BINARY_BYTES,
                true,
            )?;
            Ok(FileStat {
                rel_path: validated.as_str().to_string(),
                size,
                mtime_ns,
                content_hash: Some(short_sha256(&bytes)),
            })
        } else {
            let mut opts = OpenOptions::new();
            opts.read(true).follow(FollowSymlinks::No);
            let file = parent
                .open_with(&resolved_name, &opts)
                .map_err(|e| map_io_err("open file for stat", e))?;
            let fstat = file
                .metadata()
                .map_err(|e| map_io_err("read file metadata", e))?;
            if !fstat.is_file() {
                return Err(VaultError::validation("target path is not a regular file"));
            }
            reject_hardlinks_if_unix(&fstat)?;
            let size = fstat.len();
            let mtime_ns = metadata_mtime_ns(&fstat)?;
            Ok(FileStat {
                rel_path: validated.as_str().to_string(),
                size,
                mtime_ns,
                content_hash: None,
            })
        }
    }

    pub fn write_atomic(
        &self,
        raw_path: &str,
        content: &str,
        create_only: bool,
        expected_hash: Option<&str>,
    ) -> VaultResult<WriteResult> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let validated = self.path_gate.validate(raw_path, PathOp::WriteText)?;
        let bytes = content.as_bytes();
        if bytes.len() > MAX_TEXT_BYTES {
            return Err(VaultError::limit_exceeded(format!(
                "text write exceeds maximum size of {MAX_TEXT_BYTES} bytes"
            )));
        }
        if bytes.contains(&0) {
            return Err(VaultError::validation(
                "text content must not contain NUL bytes",
            ));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let (parent, file_name) = self.open_validated_parent(&validated, true)?;

        let target_name = match Self::resolve_segment_with_meta(&parent, file_name)? {
            Some((existing_name, meta)) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied(
                        "refusing to write through a symlink",
                    ));
                }
                if !meta.is_file() {
                    return Err(VaultError::validation("target path is not a regular file"));
                }
                if create_only {
                    return Err(VaultError::conflict("file already exists"));
                }
                if let Some(expected) = expected_hash {
                    let (existing_bytes, _, _) = Self::read_bounded_file_no_symlink(
                        &parent,
                        &existing_name,
                        MAX_TEXT_BYTES,
                    )?;
                    let actual = short_sha256(&existing_bytes);
                    if actual != expected {
                        return Err(VaultError::conflict(
                            "expected_hash mismatch; file was modified concurrently",
                        ));
                    }
                }
                existing_name
            }
            None => {
                if expected_hash.is_some() {
                    return Err(VaultError::conflict(
                        "expected_hash provided but target file does not exist",
                    ));
                }
                file_name.to_string()
            }
        };

        let tmp_name = next_tmp_filename();
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true).follow(FollowSymlinks::No);

        let mut tmp_file = parent
            .open_with(&tmp_name, &opts)
            .map_err(|e| map_io_err("create atomic temp file", e))?;

        let write_res = (|| -> VaultResult<()> {
            tmp_file
                .write_all(bytes)
                .map_err(|e| map_io_err("write atomic temp file", e))?;
            tmp_file
                .sync_all()
                .map_err(|e| map_io_err("sync atomic temp file", e))?;
            Ok(())
        })();

        drop(tmp_file);
        if let Err(e) = write_res {
            let _ = parent.remove_file(&tmp_name);
            return Err(e);
        }

        if create_only {
            if let Err(e) = parent.hard_link(&tmp_name, &parent, &target_name) {
                let _ = parent.remove_file(&tmp_name);
                if e.kind() == ErrorKind::AlreadyExists {
                    return Err(VaultError::conflict("file already exists"));
                }
                return Err(map_io_err("commit atomic create_only hard_link", e));
            }
            parent
                .remove_file(&tmp_name)
                .map_err(|e| map_io_err("remove atomic create_only temp file", e))?;
        } else if let Err(e) = parent.rename(&tmp_name, &parent, &target_name) {
            let _ = parent.remove_file(&tmp_name);
            return Err(map_io_err("commit atomic rename", e));
        }
        sync_dir(&parent)?;

        let meta = parent
            .symlink_metadata(&target_name)
            .map_err(|e| map_io_err("stat written file", e))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(VaultError::policy_denied(
                "written target unexpectedly became non-regular",
            ));
        }

        Ok(WriteResult {
            rel_path: validated.as_str().to_string(),
            content_hash: short_sha256(bytes),
            size: meta.len(),
            mtime_ns: metadata_mtime_ns(&meta)?,
        })
    }

    pub fn move_file(
        &self,
        from_raw: &str,
        to_raw: &str,
        overwrite: bool,
        expected_src_hash: Option<&str>,
    ) -> VaultResult<WriteResult> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let from_val = self.path_gate.validate(from_raw, PathOp::MoveSource)?;
        let to_val = self.path_gate.validate(to_raw, PathOp::MoveDest)?;
        if from_val.as_str() == to_val.as_str() {
            return Err(VaultError::validation(
                "source and destination paths must differ",
            ));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let (from_parent, from_name) = self
            .open_validated_parent(&from_val, false)
            .map_err(|e| map_not_found(e, "source file", from_val.as_str()))?;
        let (resolved_from_name, from_meta) =
            Self::resolve_segment_with_meta(&from_parent, from_name)?.ok_or_else(|| {
                VaultError::not_found(format!("source file not found: '{}'", from_val.as_str()))
            })?;
        if from_meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied(
                "refusing to move a symlink source",
            ));
        }
        if !from_meta.is_file() {
            return Err(VaultError::validation("move source is not a regular file"));
        }
        if from_meta.len() > MAX_BINARY_BYTES as u64 {
            return Err(VaultError::limit_exceeded(format!(
                "source file exceeds maximum allowed size of {MAX_BINARY_BYTES} bytes"
            )));
        }
        if let Some(expected) = expected_src_hash {
            let (existing_bytes, _, _) = Self::read_bounded_file_no_symlink(
                &from_parent,
                &resolved_from_name,
                MAX_BINARY_BYTES,
            )?;
            let actual = short_sha256(&existing_bytes);
            if actual != expected {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; source file was modified concurrently",
                ));
            }
        }

        let (to_parent, to_name) = self.open_validated_parent(&to_val, true)?;
        let resolved_to_name = match Self::resolve_segment_with_meta(&to_parent, to_name)? {
            Some((existing_to, meta)) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied(
                        "refusing to overwrite a symlink destination",
                    ));
                }
                if !meta.is_file() {
                    return Err(VaultError::validation(
                        "move destination exists and is not a regular file",
                    ));
                }
                if !overwrite {
                    return Err(VaultError::conflict("destination file already exists"));
                }
                existing_to
            }
            None => to_name.to_string(),
        };

        from_parent
            .rename(&resolved_from_name, &to_parent, &resolved_to_name)
            .map_err(|e| map_io_err("move file", e))?;

        let (bytes, size, mtime_ns) =
            Self::read_bounded_file_no_symlink(&to_parent, &resolved_to_name, MAX_BINARY_BYTES)?;

        Ok(WriteResult {
            rel_path: to_val.as_str().to_string(),
            content_hash: short_sha256(&bytes),
            size,
            mtime_ns,
        })
    }

    /// Atomically moves/renames a non-root, non-symlink vault directory and all its nested
    /// contents, refusing cycles, conflicts, and any symlinks or blocked/secret/ignored items
    /// inside the directory tree.
    pub fn move_dir(&self, from_raw: &str, to_raw: &str) -> VaultResult<MoveDirResult> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let from_val = self.path_gate.validate_dir(from_raw)?;
        let to_val = self.path_gate.validate_dir(to_raw)?;
        let from_rel = from_val.as_str().to_string();
        let to_rel = to_val.as_str().to_string();

        if from_val.is_root() || to_val.is_root() {
            return Err(VaultError::validation(
                "source and destination folders must not be empty or root",
            ));
        }
        if from_rel == to_rel {
            return Err(VaultError::validation(
                "source and destination folders must differ",
            ));
        }
        if to_rel.starts_with(&format!("{from_rel}/")) {
            return Err(VaultError::validation("cannot move a folder inside itself"));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let (src_parent, src_name, src_dir) =
            self.open_existing_dir_with_parent(&from_val, "source folder")?;

        let mut sub_files = Vec::new();
        Self::collect_dir_files_no_symlink(
            &self.path_gate,
            &src_dir,
            "",
            &from_rel,
            &to_rel,
            0,
            &mut sub_files,
        )?;
        sub_files.sort();
        drop(src_dir);

        let moved_files = sub_files
            .into_iter()
            .map(|sub| (format!("{from_rel}/{sub}"), format!("{to_rel}/{sub}")))
            .collect();

        let dest_segs = to_val.segments();
        let (&dest_name, dest_parent_segs) = dest_segs
            .split_last()
            .ok_or_else(|| VaultError::validation("destination folder must not be empty"))?;
        let dest_parent = Self::open_dir_no_symlink(&self.root, dest_parent_segs, true)?;

        if Self::resolve_segment_with_meta(&dest_parent, dest_name)?.is_some() {
            return Err(VaultError::conflict("destination already exists"));
        }

        src_parent
            .rename(&src_name, &dest_parent, dest_name)
            .map_err(|e| map_io_err("move folder", e))?;

        Ok(MoveDirResult {
            from_rel,
            to_rel,
            moved_files,
        })
    }

    pub fn soft_delete(
        &self,
        raw_path: &str,
        expected_hash: Option<&str>,
    ) -> VaultResult<DeleteResult> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let validated = self.path_gate.validate(raw_path, PathOp::Delete)?;

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let (src_parent, src_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;
        let (resolved_src_name, src_meta) = Self::resolve_segment_with_meta(&src_parent, src_name)?
            .ok_or_else(|| {
                VaultError::not_found(format!("file not found: '{}'", validated.as_str()))
            })?;
        if src_meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied("refusing to delete a symlink"));
        }
        if !src_meta.is_file() {
            return Err(VaultError::validation(
                "soft delete target is not a regular file",
            ));
        }
        if let Some(expected) = expected_hash {
            let (existing_bytes, _, _) = Self::read_bounded_file_no_symlink(
                &src_parent,
                &resolved_src_name,
                MAX_BINARY_BYTES,
            )?;
            let actual = short_sha256(&existing_bytes);
            if actual != expected {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; file was modified concurrently",
                ));
            }
        }

        let segs = validated.segments();
        let (_, parent_segs) = segs
            .split_last()
            .ok_or_else(|| VaultError::validation("cannot delete empty path"))?;
        let mut trash_parent_segs = Vec::with_capacity(1 + parent_segs.len());
        trash_parent_segs.push(".trash");
        trash_parent_segs.extend_from_slice(parent_segs);

        let trash_parent = self.open_parent_dir_no_symlink(&trash_parent_segs, true)?;
        let trash_name = unique_trash_filename(&trash_parent, src_name)?;

        src_parent
            .rename(&resolved_src_name, &trash_parent, &trash_name)
            .map_err(|e| map_io_err("move file to .trash", e))?;

        let trashed_to = if parent_segs.is_empty() {
            format!(".trash/{trash_name}")
        } else {
            format!(".trash/{}/{trash_name}", parent_segs.join("/"))
        };

        Ok(DeleteResult {
            rel_path: validated.as_str().to_string(),
            trashed_to: Some(trashed_to),
            permanent: false,
        })
    }

    pub fn permanent_delete(
        &self,
        raw_path: &str,
        confirm_path: &str,
        expected_hash: Option<&str>,
    ) -> VaultResult<DeleteResult> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }
        if !self.allow_permanent_delete {
            return Err(VaultError::policy_denied(
                "permanent delete is disabled by vault policy",
            ));
        }

        let validated = self.path_gate.validate(raw_path, PathOp::Delete)?;
        if confirm_path != raw_path && confirm_path != validated.as_str() {
            return Err(VaultError::validation(
                "confirm_path must exactly match path for permanent deletion",
            ));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let (parent, file_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;
        let (resolved_name, meta) = Self::resolve_segment_with_meta(&parent, file_name)?
            .ok_or_else(|| {
                VaultError::not_found(format!("file not found: '{}'", validated.as_str()))
            })?;
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied("refusing to delete a symlink"));
        }
        if !meta.is_file() {
            return Err(VaultError::validation(
                "permanent delete target is not a regular file",
            ));
        }
        if let Some(expected) = expected_hash {
            let (existing_bytes, _, _) =
                Self::read_bounded_file_no_symlink(&parent, &resolved_name, MAX_BINARY_BYTES)?;
            let actual = short_sha256(&existing_bytes);
            if actual != expected {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; file was modified concurrently",
                ));
            }
        }

        parent
            .remove_file(&resolved_name)
            .map_err(|e| map_io_err("permanently delete file", e))?;

        Ok(DeleteResult {
            rel_path: validated.as_str().to_string(),
            trashed_to: None,
            permanent: true,
        })
    }

    /// Returns `true` if `raw_path` resolves to an existing non-symlink directory inside the vault.
    pub fn is_dir(&self, raw_path: &str) -> VaultResult<bool> {
        let validated = self.path_gate.validate_dir(raw_path)?;
        if validated.is_root() {
            return Ok(true);
        }
        let segs = validated.segments();
        let Some((dir_name, parent_segs)) = segs.split_last() else {
            return Ok(true);
        };
        let parent = match self.open_parent_dir_no_symlink(parent_segs, false) {
            Ok(dir) => dir,
            Err(e) if e.code == crate::error::ErrorCode::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        match Self::resolve_segment_with_meta(&parent, dir_name)? {
            Some((_, meta)) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied(
                        "symlink directory component is forbidden",
                    ));
                }
                Ok(meta.is_dir())
            }
            None => Ok(false),
        }
    }

    /// Removes an empty non-root, non-symlink directory inside the vault.
    pub fn remove_empty_dir(&self, raw_path: &str) -> VaultResult<String> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let validated = self.path_gate.validate_dir(raw_path)?;
        if validated.is_root() {
            return Err(VaultError::policy_denied(
                "cannot delete vault root directory",
            ));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let segs = validated.segments();
        let (dir_name, parent_segs) = segs
            .split_last()
            .ok_or_else(|| VaultError::policy_denied("cannot delete vault root directory"))?;
        let parent = self
            .open_parent_dir_no_symlink(parent_segs, false)
            .map_err(|e| map_not_found(e, "directory", validated.as_str()))?;

        let (resolved_dir_name, meta) = Self::resolve_segment_with_meta(&parent, dir_name)?
            .ok_or_else(|| {
                VaultError::not_found(format!("directory not found: '{}'", validated.as_str()))
            })?;
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied(
                "refusing to delete a symlink directory",
            ));
        }
        if !meta.is_dir() {
            return Err(VaultError::validation(format!(
                "'{}' is not a directory",
                validated.as_str()
            )));
        }

        parent
            .remove_dir(&resolved_dir_name)
            .map_err(|e| match e.kind() {
                ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists => {
                    VaultError::conflict(format!(
                        "directory '{}' is not empty; delete files and subfolders inside it first",
                        validated.as_str()
                    ))
                }
                ErrorKind::NotFound => {
                    VaultError::not_found(format!("directory not found: '{}'", validated.as_str()))
                }
                _ => map_io_err("remove empty directory", e),
            })?;

        Ok(validated.as_str().to_string())
    }

    /// Removes empty ancestor folders above `rel_path` from deepest to shallowest,
    /// stopping at the first non-empty ancestor or before the vault root.
    pub fn remove_empty_parents(&self, rel_path: &str) -> VaultResult<Vec<String>> {
        let mut removed = Vec::new();
        let mut current = rel_path.trim().trim_end_matches('/');
        while let Some((parent, _)) = current.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            match self.remove_empty_dir(parent) {
                Ok(dir_rel) => {
                    removed.push(dir_rel);
                    current = parent;
                }
                Err(e)
                    if matches!(
                        e.code,
                        crate::error::ErrorCode::Conflict | crate::error::ErrorCode::NotFound
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(removed)
    }

    /// Safely delete an auto-generated `Spaces/.../_board.{md,canvas}` projection file after
    /// verifying it carries the `obsidian-mcp-generated` marker, leaving all user notes untouched.
    pub fn remove_generated_projection_file(&self, raw_path: &str) -> VaultResult<bool> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let validated = self.path_gate.validate(raw_path, PathOp::Delete)?;
        let rel = validated.as_str();
        let is_board_md = rel.starts_with("Spaces/") && rel.ends_with("/_board.md");
        let is_board_canvas = rel.starts_with("Spaces/") && rel.ends_with("/_board.canvas");
        if !is_board_md && !is_board_canvas {
            return Err(VaultError::policy_denied(
                "refusing to delete non-projection file during board move cleanup",
            ));
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let (parent, file_name) = match self.open_validated_parent(&validated, false) {
            Ok(pair) => pair,
            Err(e) if e.code == crate::error::ErrorCode::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let (resolved_name, meta) = match Self::resolve_segment_with_meta(&parent, file_name)? {
            Some(pair) => pair,
            None => return Ok(false),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(VaultError::policy_denied(
                "refusing to remove non-regular or symlink projection file",
            ));
        }

        let (bytes, _, _) =
            Self::read_bounded_file_no_symlink(&parent, &resolved_name, MAX_TEXT_BYTES)?;
        if bytes.contains(&0) {
            return Err(VaultError::policy_denied(
                "projection file contains NUL bytes; refusing removal",
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            VaultError::policy_denied("projection file is not valid UTF-8; refusing removal")
        })?;
        let is_generated = if is_board_md {
            is_generated_markdown_frontmatter(&text)
        } else {
            serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.as_object()
                        .and_then(|obj| obj.get("obsidian-mcp-generated"))
                        .and_then(|b| b.as_bool())
                })
                == Some(true)
        };
        if !is_generated {
            return Err(VaultError::policy_denied(
                "refusing to remove projection path without obsidian-mcp-generated marker",
            ));
        }

        parent
            .remove_file(&resolved_name)
            .map_err(|e| map_io_err("remove stale generated projection", e))?;
        Ok(true)
    }

    /// Returns `true` if `content` for `rel_path` carries the strict `obsidian-mcp-generated: true`
    /// marker (YAML frontmatter for `.md`, top-level JSON boolean for `.canvas`).
    #[must_use]
    pub fn is_generated_projection_content(rel_path: &str, content: &str) -> bool {
        if rel_path.ends_with(".md") {
            is_generated_markdown_frontmatter(content)
        } else if rel_path.ends_with(".canvas") {
            serde_json::from_str::<serde_json::Value>(content)
                .ok()
                .and_then(|v| {
                    v.as_object()
                        .and_then(|obj| obj.get("obsidian-mcp-generated"))
                        .and_then(|b| b.as_bool())
                })
                == Some(true)
        } else {
            false
        }
    }

    /// Lists all generated project board files (`Spaces/<space>/.../_board.md` and legacy
    /// `Spaces/<space>/.../_board.canvas` for upgrade cleanup, excluding top-level
    /// `Spaces/_board.canvas` and `Spaces/_dashboard.md`) under `Spaces/` without
    /// following symlinks.
    pub fn list_generated_project_boards_under_spaces(&self) -> VaultResult<Vec<String>> {
        let spaces_dir = match Self::open_dir_no_symlink(&self.root, &["Spaces"], false) {
            Ok(dir) => dir,
            Err(e) if e.code == crate::error::ErrorCode::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        Self::collect_generated_project_boards(&spaces_dir, "Spaces", 1, &mut out)?;
        Ok(out)
    }

    fn collect_generated_project_boards(
        dir: &Dir,
        prefix: &str,
        depth: usize,
        out: &mut Vec<String>,
    ) -> VaultResult<()> {
        if depth >= MAX_WALK_DEPTH {
            return Ok(());
        }
        let entries = dir
            .entries()
            .map_err(|e| map_io_err("scan Spaces directory for generated boards", e))?;
        for entry_res in entries {
            let entry = entry_res.map_err(|e| map_io_err("read Spaces entry", e))?;
            let Ok(raw_name) = entry.file_name().into_string() else {
                continue;
            };
            if PathGate::is_blocked_dir_segment(&raw_name) {
                continue;
            }
            let Ok(meta) = dir.symlink_metadata(&raw_name) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name_nfc: String = raw_name.nfc().collect();
            let rel = format!("{prefix}/{name_nfc}");
            if meta.is_dir() {
                if let Ok(sub) = dir.open_dir(&raw_name) {
                    Self::collect_generated_project_boards(&sub, &rel, depth + 1, out)?;
                }
            } else if meta.is_file()
                && depth >= 2
                && (name_nfc == "_board.md" || name_nfc == "_board.canvas")
                && let Ok((bytes, _, _)) =
                    Self::read_bounded_file_no_symlink(dir, &raw_name, MAX_TEXT_BYTES)
                && !bytes.contains(&0)
                && let Ok(text) = String::from_utf8(bytes)
                && Self::is_generated_projection_content(&rel, &text)
            {
                out.push(rel);
            }
        }
        Ok(())
    }

    /// Remove empty directories starting at `dir_rel_path` and walking up to (excluding) `stop_at`.
    pub fn remove_empty_dirs_under(
        &self,
        dir_rel_path: &str,
        stop_at: &str,
    ) -> VaultResult<Vec<String>> {
        let mut removed = Vec::new();
        let stop_norm = stop_at.trim().trim_end_matches('/');
        let mut current = dir_rel_path.trim().trim_end_matches('/').to_string();

        while !current.is_empty() && current != stop_norm {
            match self.remove_empty_dir(&current) {
                Ok(dir_rel) => {
                    removed.push(dir_rel);
                    match current.rsplit_once('/') {
                        Some((parent, _)) => current = parent.to_string(),
                        None => break,
                    }
                }
                Err(e)
                    if matches!(
                        e.code,
                        crate::error::ErrorCode::Conflict | crate::error::ErrorCode::NotFound
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(removed)
    }

    /// Walks the vault up to `MAX_WALK_DEPTH` levels and `MAX_WALK_FILES` files,
    /// skipping symlinks, hidden/dot entries, and ignored paths.
    pub fn walk_vault_files(&self) -> VaultResult<Vec<VaultFileEntry>> {
        let mut results = Vec::new();
        self.walk_dir_recursive(&self.root, "", 0, &mut results)?;
        results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        Ok(results)
    }

    /// Recursively lists indexed vault files inside `raw_dir` up to `MAX_WALK_DEPTH` levels
    /// and `MAX_WALK_FILES` files, skipping symlinks, hidden/dot entries, and ignored paths.
    pub fn list_dir_files_recursive(&self, raw_dir: &str) -> VaultResult<Vec<VaultFileEntry>> {
        let validated = self.path_gate.validate_dir(raw_dir)?;
        if validated.is_root() {
            return Err(VaultError::validation(
                "directory path must not be empty or root",
            ));
        }

        let (_parent, _dir_name, dir) =
            self.open_existing_dir_with_parent(&validated, "directory")?;
        let mut results = Vec::new();
        self.walk_dir_recursive(&dir, validated.as_str(), 0, &mut results)?;
        results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        Ok(results)
    }

    /// Lists non-hidden, non-symlink entries in a validated vault directory.
    pub fn list_dir_entries(&self, rel_dir: &str) -> VaultResult<Vec<DirEntryInfo>> {
        let validated = self.path_gate.validate_dir(rel_dir)?;
        let segs = validated.segments();
        let dir = self
            .open_parent_dir_no_symlink(&segs, false)
            .map_err(|e| map_not_found(e, "directory", validated.as_str()))?;

        let mut entries = Vec::new();
        let dir_iter = dir
            .entries()
            .map_err(|e| map_io_err("list directory entries", e))?;

        for entry_res in dir_iter {
            let entry = entry_res.map_err(|e| map_io_err("read directory entry", e))?;
            let Ok(raw_name) = entry.file_name().into_string() else {
                continue;
            };
            if PathGate::is_blocked_dir_segment(&raw_name) {
                continue;
            }
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }

            let name_nfc: String = raw_name.nfc().collect();
            let rel_path = if validated.is_root() {
                name_nfc.clone()
            } else {
                format!("{}/{name_nfc}", validated.as_str())
            };

            if ft.is_dir() {
                if self.path_gate.validate_dir(&rel_path).is_err() {
                    continue;
                }
                let meta = match dir.symlink_metadata(&raw_name) {
                    Ok(m) if !m.file_type().is_symlink() && m.is_dir() => m,
                    _ => continue,
                };
                let mtime_ns = metadata_mtime_ns(&meta)?;
                entries.push(DirEntryInfo {
                    name: name_nfc,
                    rel_path,
                    is_dir: true,
                    size: 0,
                    mtime_ns,
                });
            } else if ft.is_file() {
                if self
                    .path_gate
                    .validate(&rel_path, PathOp::ReadText)
                    .is_err()
                {
                    continue;
                }
                let meta = match dir.symlink_metadata(&raw_name) {
                    Ok(m) if !m.file_type().is_symlink() && m.is_file() => m,
                    _ => continue,
                };
                let mtime_ns = metadata_mtime_ns(&meta)?;
                entries.push(DirEntryInfo {
                    name: name_nfc,
                    rel_path,
                    is_dir: false,
                    size: meta.len(),
                    mtime_ns,
                });
            }
        }

        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(entries)
    }

    /// Lists non-hidden, non-symlink, non-secret, non-ignored files inside `.trash/`, sorted
    /// newest-first (`mtime_ns` descending, tie-breaking by `original_rel_path` ascending).
    pub fn list_trash(&self) -> VaultResult<Vec<TrashEntryInfo>> {
        let Some(trash_dir) = self.open_trash_dir_if_exists()? else {
            return Ok(Vec::new());
        };

        let mut results = Vec::new();
        self.walk_trash_recursive(&trash_dir, "", 0, &mut results)?;
        results.sort_by(|a, b| {
            b.mtime_ns
                .cmp(&a.mtime_ns)
                .then_with(|| a.original_rel_path.cmp(&b.original_rel_path))
        });
        Ok(results)
    }

    /// Restores a trashed file out of `.trash/` to its original relative path or `dest_override`.
    pub fn restore_from_trash(
        &self,
        trash_rel_path: &str,
        dest_override: Option<&str>,
        overwrite: bool,
    ) -> VaultResult<WriteResult> {
        if self.read_only {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let stripped = trash_rel_path
            .strip_prefix(".trash/")
            .unwrap_or(trash_rel_path);
        let had_trailing_slash = stripped.ends_with('/');
        let candidate = stripped.strip_suffix('/').unwrap_or(stripped);
        let (normalized_original_rel, _, _) = PathGate::normalize_rel_segments(candidate)?;
        self.path_gate
            .validate(&normalized_original_rel, PathOp::MoveSource)?;
        let mut prefix_end = 0usize;
        while let Some(rel_slash) = normalized_original_rel[prefix_end..].find('/') {
            let slash_idx = prefix_end + rel_slash;
            if self
                .path_gate
                .is_ignored(&normalized_original_rel[..slash_idx], true)
            {
                return Err(VaultError::policy_denied(
                    "trashed source path is excluded by ignore policy",
                ));
            }
            prefix_end = slash_idx + 1;
        }
        let full_trash_rel = format!(".trash/{normalized_original_rel}");

        let dest_raw = match dest_override {
            Some(s) if !s.trim().is_empty() => s.trim(),
            _ => normalized_original_rel.as_str(),
        };

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| VaultError::internal("write lock poisoned"))?;

        let Some(trash_dir) = self.open_trash_dir_if_exists()? else {
            let _ = self.path_gate.validate(dest_raw, PathOp::MoveDest)?;
            return Err(VaultError::not_found(format!(
                "trashed file not found: '{full_trash_rel}'"
            )));
        };

        let trash_segs: Vec<&str> = normalized_original_rel.split('/').collect();
        let (src_name, src_parent_segs) = trash_segs
            .split_last()
            .ok_or_else(|| VaultError::validation("trash path must not be empty"))?;

        let src_parent = match Self::open_dir_no_symlink(&trash_dir, src_parent_segs, false) {
            Ok(dir) => dir,
            Err(err) => {
                let _ = self.path_gate.validate(dest_raw, PathOp::MoveDest)?;
                return Err(map_not_found(err, "trashed file", &full_trash_rel));
            }
        };
        let Some((resolved_src_name, src_meta)) =
            Self::resolve_segment_with_meta(&src_parent, src_name)?
        else {
            let _ = self.path_gate.validate(dest_raw, PathOp::MoveDest)?;
            return Err(VaultError::not_found(format!(
                "trashed file not found: '{full_trash_rel}'"
            )));
        };
        if src_meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied(
                "refusing to restore a symlink from .trash",
            ));
        }
        if src_meta.is_dir() {
            return Err(VaultError::validation(format!(
                "trashed path '{full_trash_rel}' is a directory, not a file"
            ))
            .with_hint(
                "Use manage_trash(action='list') to see files inside this folder and restore individual files.",
            ));
        }
        if had_trailing_slash {
            return Err(VaultError::validation(
                "file path must not end with a directory separator",
            ));
        }
        if !src_meta.is_file() {
            return Err(VaultError::validation(
                "trashed source is not a regular file",
            ));
        }
        if src_meta.len() > MAX_BINARY_BYTES as u64 {
            return Err(VaultError::limit_exceeded(format!(
                "trashed file exceeds maximum allowed size of {MAX_BINARY_BYTES} bytes"
            )));
        }

        let dest_val = self.path_gate.validate(dest_raw, PathOp::MoveDest)?;

        let (dest_parent, dest_name) = self.open_validated_parent(&dest_val, true)?;
        let resolved_dest_name = match Self::resolve_segment_with_meta(&dest_parent, dest_name)? {
            Some((existing_dest, meta)) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied(
                        "refusing to overwrite a symlink destination",
                    ));
                }
                if !meta.is_file() {
                    return Err(VaultError::validation(
                        "restore destination exists and is not a regular file",
                    ));
                }
                if !overwrite {
                    return Err(VaultError::conflict("destination file already exists"));
                }
                existing_dest
            }
            None => dest_name.to_string(),
        };

        src_parent
            .rename(&resolved_src_name, &dest_parent, &resolved_dest_name)
            .map_err(|e| map_io_err("restore file from .trash", e))?;
        drop(src_parent);

        let (bytes, size, mtime_ns) = Self::read_bounded_file_no_symlink(
            &dest_parent,
            &resolved_dest_name,
            MAX_BINARY_BYTES,
        )?;

        // Best-effort cleanup of empty subdirectories inside `.trash` (never `.trash` itself).
        for depth in (1..=src_parent_segs.len()).rev() {
            let parent_segs = &src_parent_segs[..depth - 1];
            let dir_name = src_parent_segs[depth - 1];
            let Ok(parent_dir) = Self::open_dir_no_symlink(&trash_dir, parent_segs, false) else {
                break;
            };
            let Ok(Some((resolved_dir, meta))) =
                Self::resolve_segment_with_meta(&parent_dir, dir_name)
            else {
                break;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                break;
            }
            if parent_dir.remove_dir(&resolved_dir).is_err() {
                break;
            }
        }

        Ok(WriteResult {
            rel_path: dest_val.as_str().to_string(),
            content_hash: short_sha256(&bytes),
            size,
            mtime_ns,
        })
    }

    fn open_trash_dir_if_exists(&self) -> VaultResult<Option<Dir>> {
        let meta = match self.root.symlink_metadata(".trash") {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err("inspect .trash directory", e)),
        };
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied(
                ".trash must be a real non-symlink directory",
            ));
        }
        if !meta.is_dir() {
            return Err(VaultError::validation(".trash is not a directory"));
        }
        let dir = self
            .root
            .open_dir(".trash")
            .map_err(|e| map_io_err("open .trash directory", e))?;
        Ok(Some(dir))
    }

    fn walk_trash_recursive(
        &self,
        dir: &Dir,
        prefix: &str,
        depth: usize,
        out: &mut Vec<TrashEntryInfo>,
    ) -> VaultResult<()> {
        if depth >= MAX_WALK_DEPTH {
            return Ok(());
        }

        let dir_iter = dir
            .entries()
            .map_err(|e| map_io_err("walk .trash directory", e))?;

        for entry_res in dir_iter {
            let entry = entry_res.map_err(|e| map_io_err("read .trash entry", e))?;
            let Ok(raw_name) = entry.file_name().into_string() else {
                continue;
            };
            if PathGate::is_blocked_dir_segment(&raw_name)
                || PathGate::is_secret_filename(&raw_name)
            {
                continue;
            }
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }

            let name_nfc: String = raw_name.nfc().collect();
            let orig_rel = if prefix.is_empty() {
                name_nfc
            } else {
                format!("{prefix}/{name_nfc}")
            };

            if ft.is_dir() {
                if self.path_gate.is_ignored(&orig_rel, true) {
                    continue;
                }
                if depth + 1 >= MAX_WALK_DEPTH {
                    continue;
                }
                let Ok(sub_meta) = dir.symlink_metadata(&raw_name) else {
                    continue;
                };
                if sub_meta.file_type().is_symlink() || !sub_meta.is_dir() {
                    continue;
                }
                let Ok(sub_dir) = dir.open_dir(&raw_name) else {
                    continue;
                };
                self.walk_trash_recursive(&sub_dir, &orig_rel, depth + 1, out)?;
            } else if ft.is_file() {
                if self.path_gate.is_ignored(&orig_rel, false)
                    || self
                        .path_gate
                        .validate(&orig_rel, PathOp::ReadText)
                        .is_err()
                {
                    continue;
                }
                if out.len() >= MAX_WALK_FILES {
                    return Err(VaultError::limit_exceeded(format!(
                        "trash file count exceeds limit of {MAX_WALK_FILES}"
                    )));
                }
                let Ok(meta) = dir.symlink_metadata(&raw_name) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                let mtime_ns = metadata_mtime_ns(&meta)?;
                out.push(TrashEntryInfo {
                    trash_rel_path: format!(".trash/{orig_rel}"),
                    original_rel_path: orig_rel,
                    size: meta.len(),
                    mtime_ns,
                });
            }
        }

        Ok(())
    }

    fn walk_dir_recursive(
        &self,
        dir: &Dir,
        prefix: &str,
        depth: usize,
        out: &mut Vec<VaultFileEntry>,
    ) -> VaultResult<()> {
        if depth >= MAX_WALK_DEPTH {
            return Ok(());
        }

        let dir_iter = dir
            .entries()
            .map_err(|e| map_io_err("walk vault directory", e))?;

        for entry_res in dir_iter {
            let entry = entry_res.map_err(|e| map_io_err("read walk entry", e))?;
            let Ok(raw_name) = entry.file_name().into_string() else {
                continue;
            };
            if PathGate::is_blocked_dir_segment(&raw_name) {
                continue;
            }
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }

            let name_nfc: String = raw_name.nfc().collect();
            let rel_path = if prefix.is_empty() {
                name_nfc
            } else {
                format!("{prefix}/{name_nfc}")
            };

            if ft.is_dir() {
                if self.path_gate.validate_dir(&rel_path).is_err() {
                    continue;
                }
                if depth + 1 >= MAX_WALK_DEPTH {
                    continue;
                }
                let sub_meta = match dir.symlink_metadata(&raw_name) {
                    Ok(m) if !m.file_type().is_symlink() && m.is_dir() => m,
                    _ => continue,
                };
                let _ = sub_meta;
                let sub_dir = match dir.open_dir(&raw_name) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                self.walk_dir_recursive(&sub_dir, &rel_path, depth + 1, out)?;
            } else if ft.is_file() {
                if !self.path_gate.is_indexed_rel_path(&rel_path) {
                    continue;
                }
                if out.len() >= MAX_WALK_FILES {
                    return Err(VaultError::limit_exceeded(format!(
                        "vault file count exceeds limit of {MAX_WALK_FILES}"
                    )));
                }
                let meta = match dir.symlink_metadata(&raw_name) {
                    Ok(m) if !m.file_type().is_symlink() && m.is_file() => m,
                    _ => continue,
                };
                let mtime_ns = metadata_mtime_ns(&meta)?;
                out.push(VaultFileEntry {
                    rel_path,
                    size: meta.len(),
                    mtime_ns,
                });
            }
        }

        Ok(())
    }

    fn open_existing_dir_with_parent(
        &self,
        validated: &ValidatedDirPath,
        kind: &str,
    ) -> VaultResult<(Dir, String, Dir)> {
        let segs = validated.segments();
        let (&dir_name, parent_segs) = segs.split_last().ok_or_else(|| {
            VaultError::validation(format!("{kind} path must not be empty or root"))
        })?;
        let parent = Self::open_dir_no_symlink(&self.root, parent_segs, false)
            .map_err(|e| map_not_found(e, kind, validated.as_str()))?;
        let (resolved_name, meta) = Self::resolve_segment_with_meta(&parent, dir_name)?
            .ok_or_else(|| {
                VaultError::not_found(format!("{kind} not found: '{}'", validated.as_str()))
            })?;
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied(
                "symlink directory component is forbidden",
            ));
        }
        if !meta.is_dir() {
            return Err(VaultError::validation(
                "source path is a file, not a directory",
            ));
        }
        let dir = parent
            .open_dir(&resolved_name)
            .map_err(|e| map_io_err(&format!("open {kind}"), e))?;
        Ok((parent, resolved_name, dir))
    }

    /// Recursively collects relative paths of all regular files inside `dir`,
    /// refusing any symlink, hidden/blocked segment, secret filename, or ignored path
    /// on either source or destination prefixes, and enforcing `MAX_WALK_DEPTH` and `MAX_WALK_FILES`.
    fn collect_dir_files_no_symlink(
        path_gate: &PathGate,
        dir: &Dir,
        sub_prefix: &str,
        from_prefix: &str,
        to_prefix: &str,
        depth: usize,
        out: &mut Vec<String>,
    ) -> VaultResult<()> {
        if depth >= MAX_WALK_DEPTH {
            return Err(VaultError::limit_exceeded(format!(
                "folder nesting exceeds maximum depth of {MAX_WALK_DEPTH}"
            )));
        }

        let dir_iter = dir
            .entries()
            .map_err(|e| map_io_err("walk folder contents", e))?;

        for entry_res in dir_iter {
            let entry = entry_res.map_err(|e| map_io_err("read folder entry", e))?;
            let raw_name = entry
                .file_name()
                .into_string()
                .map_err(|_| VaultError::validation("non-UTF-8 entry name inside folder"))?;
            if PathGate::is_blocked_dir_segment(&raw_name) {
                return Err(VaultError::policy_denied(
                    "refusing to move folder containing hidden or blocked entry",
                ));
            }
            if PathGate::is_secret_filename(&raw_name) {
                return Err(VaultError::policy_denied(
                    "refusing to move folder containing secret or credential entry",
                ));
            }
            let meta = dir
                .symlink_metadata(&raw_name)
                .map_err(|e| map_io_err("inspect folder entry", e))?;
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(
                    "refusing to move folder containing a symlink",
                ));
            }

            let name_nfc: String = raw_name.nfc().collect();
            let sub_rel = if sub_prefix.is_empty() {
                name_nfc
            } else {
                format!("{sub_prefix}/{name_nfc}")
            };
            let src_rel = format!("{from_prefix}/{sub_rel}");
            let dst_rel = format!("{to_prefix}/{sub_rel}");

            if meta.is_dir() {
                if path_gate.is_ignored(&src_rel, true) || path_gate.is_ignored(&dst_rel, true) {
                    return Err(VaultError::policy_denied(
                        "refusing to move folder containing ignored directory",
                    ));
                }
                let sub_dir = dir
                    .open_dir(&raw_name)
                    .map_err(|e| map_io_err("open subfolder", e))?;
                Self::collect_dir_files_no_symlink(
                    path_gate,
                    &sub_dir,
                    &sub_rel,
                    from_prefix,
                    to_prefix,
                    depth + 1,
                    out,
                )?;
            } else if meta.is_file() {
                if path_gate.is_ignored(&src_rel, false) || path_gate.is_ignored(&dst_rel, false) {
                    return Err(VaultError::policy_denied(
                        "refusing to move folder containing ignored file",
                    ));
                }
                if out.len() >= MAX_WALK_FILES {
                    return Err(VaultError::limit_exceeded(format!(
                        "folder file count exceeds limit of {MAX_WALK_FILES}"
                    )));
                }
                out.push(sub_rel);
            } else {
                return Err(VaultError::policy_denied(
                    "refusing to move folder containing special file",
                ));
            }
        }

        Ok(())
    }

    fn open_validated_parent<'a>(
        &self,
        validated: &'a ValidatedRelPath,
        create_missing: bool,
    ) -> VaultResult<(Dir, &'a str)> {
        let segs = validated.segments();
        let (file_name, parent_segs) = segs
            .split_last()
            .ok_or_else(|| VaultError::validation("validated path has no file segment"))?;
        let parent = self.open_parent_dir_no_symlink(parent_segs, create_missing)?;
        Ok((parent, file_name))
    }

    /// Traverses `segments` one component at a time from `self.root`, rejecting any
    /// symlink component and optionally creating missing directories safely.
    fn open_parent_dir_no_symlink(
        &self,
        segments: &[&str],
        create_missing: bool,
    ) -> VaultResult<Dir> {
        Self::open_dir_no_symlink(&self.root, segments, create_missing)
    }

    /// Resolves a single directory/file segment inside `dir` with unambiguous NFD fallback
    /// on `NotFound` for byte-exact filesystems.
    fn resolve_segment_with_meta(dir: &Dir, seg: &str) -> VaultResult<Option<(String, Metadata)>> {
        match dir.symlink_metadata(seg) {
            Ok(meta) => return Ok(Some((seg.to_string(), meta))),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(map_io_err("inspect path segment", e)),
        }

        let target_nfc: String = seg.nfc().collect();
        let mut matches = Vec::new();
        let dir_iter = dir
            .entries()
            .map_err(|e| map_io_err("scan directory for NFC segment fallback", e))?;

        for entry_res in dir_iter {
            let entry =
                entry_res.map_err(|e| map_io_err("read directory entry for NFC fallback", e))?;
            let Ok(raw_name) = entry.file_name().into_string() else {
                continue;
            };
            if raw_name.nfc().eq(target_nfc.chars()) {
                matches.push(raw_name);
                if matches.len() > 1 {
                    return Err(VaultError::ambiguous(format!(
                        "multiple Unicode-equivalent entries match '{target_nfc}'"
                    )));
                }
            }
        }

        let Some(resolved) = matches.into_iter().next() else {
            return Ok(None);
        };
        match dir.symlink_metadata(&resolved) {
            Ok(meta) => Ok(Some((resolved, meta))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(map_io_err("inspect resolved path segment", e)),
        }
    }

    /// Traverses `segments` one component at a time from `base`, rejecting any
    /// symlink component (including TOCTOU verification on Unix) and optionally creating
    /// missing directories safely.
    fn open_dir_no_symlink(
        base: &Dir,
        segments: &[&str],
        create_missing: bool,
    ) -> VaultResult<Dir> {
        let mut curr = base
            .try_clone()
            .map_err(|e| map_io_err("clone directory handle", e))?;

        for &seg in segments {
            let (resolved_seg, expected_meta) = match Self::resolve_segment_with_meta(&curr, seg)? {
                Some((resolved, meta)) => {
                    if meta.file_type().is_symlink() {
                        return Err(VaultError::policy_denied(
                            "symlink directory component is forbidden",
                        ));
                    }
                    if !meta.is_dir() {
                        return Err(VaultError::validation(
                            "non-directory component encountered in path",
                        ));
                    }
                    (resolved, meta)
                }
                None => {
                    if !create_missing {
                        return Err(VaultError::not_found("parent directory does not exist"));
                    }
                    match curr.create_dir(seg) {
                        Ok(()) => {}
                        Err(ce) if ce.kind() == ErrorKind::AlreadyExists => {}
                        Err(ce) => return Err(map_io_err("create parent directory", ce)),
                    }
                    let meta = curr
                        .symlink_metadata(seg)
                        .map_err(|me| map_io_err("verify created directory", me))?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(VaultError::policy_denied(
                            "created directory component is not a real directory",
                        ));
                    }
                    (seg.to_string(), meta)
                }
            };

            let next_dir = curr
                .open_dir(&resolved_seg)
                .map_err(|e| map_io_err("open directory component", e))?;
            let opened_meta = next_dir
                .dir_metadata()
                .map_err(|e| map_io_err("verify opened directory metadata", e))?;
            if !opened_meta.is_dir() {
                return Err(VaultError::policy_denied(
                    "opened directory component is not a directory",
                ));
            }
            #[cfg(unix)]
            {
                use cap_std::fs::MetadataExt as _;
                if expected_meta.dev() != opened_meta.dev()
                    || expected_meta.ino() != opened_meta.ino()
                {
                    return Err(VaultError::policy_denied(
                        "directory component changed during open",
                    ));
                }
            }
            curr = next_dir;
        }

        Ok(curr)
    }

    fn read_optional_utf8_no_symlink(
        dir: &Dir,
        file_name: &str,
        max_bytes: usize,
    ) -> VaultResult<Option<(String, u64, i128)>> {
        match dir.symlink_metadata(file_name) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(VaultError::policy_denied(
                        "target config/ignore file must be a regular non-symlink file",
                    ));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err("inspect optional file", e)),
        }

        let (bytes, size, mtime_ns) =
            Self::read_bounded_file_no_symlink(dir, file_name, max_bytes)?;
        if bytes.contains(&0) {
            return Err(VaultError::validation("file contains NUL bytes"));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| VaultError::validation("file is not valid UTF-8"))?;
        Ok(Some((text, size, mtime_ns)))
    }

    fn read_bounded_file_no_symlink(
        parent: &Dir,
        file_name: &str,
        max_bytes: usize,
    ) -> VaultResult<(Vec<u8>, u64, i128)> {
        Self::read_bounded_file_no_symlink_opts(parent, file_name, max_bytes, false)
    }

    fn read_bounded_file_no_symlink_opts(
        parent: &Dir,
        file_name: &str,
        max_bytes: usize,
        reject_hardlinks: bool,
    ) -> VaultResult<(Vec<u8>, u64, i128)> {
        let meta = parent
            .symlink_metadata(file_name)
            .map_err(|e| map_io_err("inspect file metadata", e))?;
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied("symlink file is forbidden"));
        }
        if !meta.is_file() {
            return Err(VaultError::validation("target path is not a regular file"));
        }

        let mut opts = OpenOptions::new();
        opts.read(true).follow(FollowSymlinks::No);
        let file = parent
            .open_with(file_name, &opts)
            .map_err(|e| map_io_err("open file", e))?;

        let fstat = file
            .metadata()
            .map_err(|e| map_io_err("fstat opened file", e))?;
        if !fstat.is_file() {
            return Err(VaultError::validation(
                "opened target is not a regular file",
            ));
        }
        if reject_hardlinks {
            reject_hardlinks_if_unix(&fstat)?;
        }
        let size = fstat.len();
        if size > max_bytes as u64 {
            return Err(VaultError::limit_exceeded(format!(
                "file exceeds maximum allowed size of {max_bytes} bytes"
            )));
        }
        let mtime_ns = metadata_mtime_ns(&fstat)?;

        let cap = (size as usize).min(max_bytes);
        let mut buf = Vec::with_capacity(cap);
        let mut limited = file.take((max_bytes + 1) as u64);
        limited
            .read_to_end(&mut buf)
            .map_err(|e| map_io_err("read file contents", e))?;
        if buf.len() > max_bytes {
            return Err(VaultError::limit_exceeded(format!(
                "file exceeds maximum allowed size of {max_bytes} bytes"
            )));
        }

        Ok((buf, size, mtime_ns))
    }

    fn ensure_obsp_dir(&self) -> VaultResult<Dir> {
        let dir_existed = match self.root.symlink_metadata(OBSIDIAN_MCP_DIR) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(VaultError::policy_denied(
                        ".obsidian-mcp must be a real non-symlink directory",
                    ));
                }
                true
            }
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(map_io_err("inspect .obsidian-mcp directory", e)),
        };

        let dir = Self::open_dir_no_symlink(&self.root, &[OBSIDIAN_MCP_DIR], true)?;
        let root_dir_meta = self
            .root
            .symlink_metadata(OBSIDIAN_MCP_DIR)
            .map_err(|e| map_io_err("verify .obsidian-mcp directory", e))?;
        if root_dir_meta.file_type().is_symlink() || !root_dir_meta.is_dir() {
            return Err(VaultError::policy_denied(
                ".obsidian-mcp must be a real non-symlink directory",
            ));
        }

        if !dir_existed {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms =
                    cap_std::fs::Permissions::from_std(std::fs::Permissions::from_mode(0o700));
                let _ = self.root.set_permissions(OBSIDIAN_MCP_DIR, perms);
            }
            sync_dir(&self.root)?;
        }

        Ok(dir)
    }

    fn check_lock_file_target(dir: &Dir) -> VaultResult<()> {
        match dir.symlink_metadata(OBSP_LOCK_FILENAME) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(VaultError::policy_denied(
                        "store.lock must be a regular non-symlink file",
                    ));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(map_io_err("inspect store.lock", e)),
        }
        Ok(())
    }

    fn open_obsp_dir_if_exists(&self) -> VaultResult<Option<Dir>> {
        let meta = match self.root.symlink_metadata(OBSIDIAN_MCP_DIR) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err("inspect .obsidian-mcp directory", e)),
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(VaultError::policy_denied(
                ".obsidian-mcp must be a real non-symlink directory",
            ));
        }
        let dir = Self::open_dir_no_symlink(&self.root, &[OBSIDIAN_MCP_DIR], false)?;
        Ok(Some(dir))
    }

    fn inspect_obsp_store_in_dir(dir: &Dir) -> VaultResult<Option<Metadata>> {
        let meta = match dir.symlink_metadata(OBSP_STORE_FILENAME) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err("inspect store.obsp", e)),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(VaultError::policy_denied(
                "store.obsp must be a regular non-symlink file",
            ));
        }
        Ok(Some(meta))
    }

    fn open_checked_obsp_file(
        dir: &Dir,
        file_name: &std::ffi::OsStr,
        meta: &Metadata,
        label: &str,
    ) -> VaultResult<cap_std::fs::File> {
        if meta.len() > MAX_OBSP_BYTES as u64 {
            return Err(VaultError::limit_exceeded(format!(
                "{label} exceeds maximum allowed size of {MAX_OBSP_BYTES} bytes"
            )));
        }

        let mut opts = OpenOptions::new();
        opts.read(true).follow(FollowSymlinks::No);
        let file = dir
            .open_with(file_name, &opts)
            .map_err(|e| map_io_err(&format!("open {label}"), e))?;

        let fstat = file
            .metadata()
            .map_err(|e| map_io_err(&format!("fstat {label}"), e))?;
        if !fstat.is_file() {
            return Err(VaultError::policy_denied(format!(
                "opened {label} is not a regular file"
            )));
        }
        if fstat.len() > MAX_OBSP_BYTES as u64 {
            return Err(VaultError::limit_exceeded(format!(
                "{label} exceeds maximum allowed size of {MAX_OBSP_BYTES} bytes"
            )));
        }

        Ok(file)
    }
}

#[allow(clippy::disallowed_methods)]
fn canonicalize_vault_root(path: &Path) -> VaultResult<PathBuf> {
    std::fs::canonicalize(path).map_err(|e| map_io_err("canonicalize vault root", e))
}

fn map_not_found(err: VaultError, kind: &str, rel_path: &str) -> VaultError {
    if err.code == crate::error::ErrorCode::NotFound {
        VaultError::not_found(format!("{kind} not found: '{rel_path}'"))
    } else {
        err
    }
}

fn map_io_err(context: &str, err: std::io::Error) -> VaultError {
    match err.kind() {
        ErrorKind::NotFound => VaultError::not_found(format!("{context}: not found")),
        ErrorKind::AlreadyExists => VaultError::conflict(format!("{context}: already exists")),
        ErrorKind::PermissionDenied => {
            VaultError::policy_denied(format!("{context}: permission denied"))
        }
        kind => VaultError::internal(format!("{context}: I/O error ({kind})")),
    }
}

fn short_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(12);
    for b in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn metadata_mtime_ns(meta: &Metadata) -> VaultResult<i128> {
    let modified = meta
        .modified()
        .map_err(|e| map_io_err("read modification timestamp", e))?;
    let std_time = modified.into_std();
    match std_time.duration_since(UNIX_EPOCH) {
        Ok(d) => Ok(d.as_nanos() as i128),
        Err(err) => Ok(-(err.duration().as_nanos() as i128)),
    }
}

fn reject_hardlinks_if_unix(meta: &Metadata) -> VaultResult<()> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt as _;
        if meta.nlink() > 1 {
            return Err(VaultError::policy_denied(
                "hardlinked files (nlink > 1) are forbidden",
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
    }
    Ok(())
}

fn sync_dir(dir: &Dir) -> VaultResult<()> {
    #[cfg(unix)]
    {
        // On Linux, `cap_std::fs::Dir` opens handles with `O_PATH`, which rejects
        // `fsync(2)` with `EBADF`. Opening `.` via `Dir::open` uses `O_RDONLY | O_CLOEXEC`
        // (no `O_PATH`) inside the capability sandbox so `sync_all()` works on both Linux
        // and macOS.
        dir.open(".")
            .map_err(|e| map_io_err("open directory handle for sync", e))?
            .sync_all()
            .map_err(|e| map_io_err("sync parent directory", e))?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

fn is_generated_markdown_frontmatter(text: &str) -> bool {
    let Ok((Some(yaml), _, _)) = crate::parsers::markdown::split_frontmatter(text) else {
        return false;
    };
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_documents: 1,
            max_anchors: 0,
            max_aliases: 0,
            max_depth: 16,
            flow_nesting_limit: 16,
            max_nodes: 2048,
            max_events: 4096,
            max_total_scalar_bytes: crate::parsers::markdown::MAX_FRONTMATTER_BYTES,
            max_merge_keys: 0,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 0,
            max_replay_stack_depth: 0,
            max_alias_expansions_per_anchor: 0,
        },
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::FirstWins,
    };
    serde_saphyr::from_str_with_options::<serde_json::Value>(yaml, options)
        .ok()
        .and_then(|v| {
            v.as_object()
                .and_then(|obj| obj.get("obsidian-mcp-generated"))
                .and_then(|b| b.as_bool())
        })
        == Some(true)
}

fn next_tmp_filename() -> String {
    let pid = std::process::id();
    let ts = Timestamp::now().as_nanosecond();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(".obsidian-mcp-tmp-{pid}-{ts}-{seq}")
}

struct BoundedObspWriter<W: Write> {
    inner: W,
    written: usize,
    limit: usize,
}

impl<W: Write> Write for BoundedObspWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let next = self.written.saturating_add(buf.len());
        if next > self.limit {
            return Err(std::io::Error::other(format!(
                "store.obsp payload exceeds maximum size of {} bytes",
                self.limit
            )));
        }
        let n = self.inner.write(buf)?;
        self.written = self.written.saturating_add(n);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn unique_trash_filename(trash_parent: &Dir, file_name: &str) -> VaultResult<String> {
    match trash_parent.symlink_metadata(file_name) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(file_name.to_string()),
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(VaultError::policy_denied(
                "symlink detected inside .trash directory",
            ));
        }
        Ok(_) => {}
        Err(e) => return Err(map_io_err("inspect .trash destination", e)),
    }

    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((s, e)) => (s, Some(e)),
        None => (file_name, None),
    };

    for _ in 0..16 {
        let ts = Timestamp::now().as_nanosecond();
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = match ext {
            Some(e) => format!("{stem}-{ts}-{seq}.{e}"),
            None => format!("{stem}-{ts}-{seq}"),
        };
        match trash_parent.symlink_metadata(&candidate) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(candidate),
            Ok(_) => continue,
            Err(e) => return Err(map_io_err("inspect .trash candidate", e)),
        }
    }

    Err(VaultError::conflict(
        "could not allocate unique filename in .trash",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn setup_vault() -> (TempDir, VaultJail) {
        let tmp = TempDir::new().unwrap();
        let jail = VaultJail::open(tmp.path(), PathGate::default(), false, false).unwrap();
        (tmp, jail)
    }

    fn ambient_dir(path: &Path) -> Dir {
        Dir::open_ambient_dir(path, cap_std::ambient_authority()).unwrap()
    }

    #[test]
    fn write_read_stat_move_and_soft_delete() {
        let (tmp, jail) = setup_vault();

        let wr = jail
            .write_atomic("Notes/Hello.md", "# Hello\nWorld\n", true, None)
            .unwrap();
        assert_eq!(wr.rel_path, "Notes/Hello.md");
        assert_eq!(wr.content_hash.len(), 12);

        // create_only conflict
        assert_eq!(
            jail.write_atomic("Notes/Hello.md", "dup", true, None)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::Conflict
        );

        // conditional write mismatch
        assert_eq!(
            jail.write_atomic("Notes/Hello.md", "new", false, Some("000000000000"))
                .unwrap_err()
                .code,
            crate::error::ErrorCode::Conflict
        );

        // conditional write match
        let wr2 = jail
            .write_atomic(
                "Notes/Hello.md",
                "# Updated\n",
                false,
                Some(&wr.content_hash),
            )
            .unwrap();
        assert_ne!(wr2.content_hash, wr.content_hash);

        let rd = jail.read_text("Notes/Hello.md").unwrap();
        assert_eq!(rd.content, "# Updated\n");
        assert_eq!(rd.content_hash, wr2.content_hash);

        let st = jail.stat("Notes/Hello.md", true).unwrap();
        assert_eq!(st.content_hash.as_deref(), Some(wr2.content_hash.as_str()));

        let mv = jail
            .move_file(
                "Notes/Hello.md",
                "Archive/Moved.md",
                false,
                Some(&wr2.content_hash),
            )
            .unwrap();
        assert_eq!(mv.rel_path, "Archive/Moved.md");
        assert!(!jail.exists("Notes/Hello.md").unwrap());
        assert!(jail.exists("Archive/Moved.md").unwrap());

        let del = jail
            .soft_delete("Archive/Moved.md", Some(&mv.content_hash))
            .unwrap();
        assert!(!del.permanent);
        assert_eq!(del.trashed_to.as_deref(), Some(".trash/Archive/Moved.md"));
        assert!(!jail.exists("Archive/Moved.md").unwrap());
        assert!(tmp.path().join(".trash/Archive/Moved.md").exists());
    }

    #[test]
    fn blocks_symlinks_and_never_leaks_canonical_root() {
        let (tmp, jail) = setup_vault();
        let outside = TempDir::new().unwrap();
        let out_dir = ambient_dir(outside.path());
        out_dir.write("secret.md", b"top secret").unwrap();
        symlink(
            outside.path().join("secret.md"),
            tmp.path().join("escape.md"),
        )
        .unwrap();
        symlink(outside.path(), tmp.path().join("dir_escape")).unwrap();

        let err1 = jail.read_text("escape.md").unwrap_err();
        assert_eq!(err1.code, crate::error::ErrorCode::PolicyDenied);
        assert!(
            !err1
                .to_string()
                .contains(&jail.canonical_root().display().to_string())
        );

        let err2 = jail
            .write_atomic("dir_escape/new.md", "x", false, None)
            .unwrap_err();
        assert_eq!(err2.code, crate::error::ErrorCode::PolicyDenied);
        assert!(
            !err2
                .to_string()
                .contains(&jail.canonical_root().display().to_string())
        );
    }

    #[test]
    fn reads_allowlisted_obsidian_configs_and_mcpignore() {
        let (tmp, jail) = setup_vault();
        let root_dir = ambient_dir(tmp.path());
        root_dir.create_dir(".obsidian").unwrap();
        let obs_dir = root_dir.open_dir(".obsidian").unwrap();
        obs_dir.write("app.json", b"{\"tabSize\":4}").unwrap();
        obs_dir.write("secret.json", b"{}").unwrap();
        root_dir.write(".mcpignore", b"^Private/\n").unwrap();

        assert_eq!(
            jail.read_obsidian_config_file("app.json")
                .unwrap()
                .as_deref(),
            Some("{\"tabSize\":4}")
        );
        assert_eq!(
            jail.read_obsidian_config_file("daily-notes.json").unwrap(),
            None
        );
        assert_eq!(
            jail.read_obsidian_config_file("secret.json")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.read_root_mcpignore().unwrap().as_deref(),
            Some("^Private/\n")
        );
    }

    #[test]
    fn walks_and_lists_without_hidden_or_symlinks() {
        let (tmp, jail) = setup_vault();
        let root_dir = ambient_dir(tmp.path());
        jail.write_atomic("a.md", "A", true, None).unwrap();
        jail.write_atomic("sub/b.excalidraw.md", "B", true, None)
            .unwrap();
        root_dir.create_dir(".git").unwrap();
        root_dir
            .open_dir(".git")
            .unwrap()
            .write("HEAD", b"ref: refs/heads/main")
            .unwrap();
        symlink(tmp.path().join("a.md"), tmp.path().join("link.md")).unwrap();

        let walked = jail.walk_vault_files().unwrap();
        let rels: Vec<&str> = walked.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["a.md", "sub/b.excalidraw.md"]);

        let listed = jail.list_dir_entries("").unwrap();
        let names: Vec<&str> = listed.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "a.md"]);
    }

    #[test]
    fn enforces_read_only_permanent_delete_and_binary_validation() {
        let tmp = TempDir::new().unwrap();
        let root_dir = ambient_dir(tmp.path());
        root_dir
            .write("image.png", b"\x89PNG\r\n\x1a\n\x00")
            .unwrap();
        root_dir.write("bad.md", b"\xff\xfe\x00").unwrap();

        let ro_jail = VaultJail::open(tmp.path(), PathGate::default(), true, false).unwrap();
        assert!(ro_jail.is_read_only());
        assert_eq!(
            ro_jail
                .write_atomic("note.md", "hi", true, None)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ReadOnly
        );

        let bin = ro_jail.read_binary("image.png").unwrap();
        assert_eq!(bin.bytes, b"\x89PNG\r\n\x1a\n\x00");
        assert_eq!(
            ro_jail.read_text("bad.md").unwrap_err().code,
            crate::error::ErrorCode::ValidationError
        );

        let rw_no_perm = VaultJail::open(tmp.path(), PathGate::default(), false, false).unwrap();
        assert_eq!(
            rw_no_perm
                .permanent_delete("bad.md", "bad.md", None)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );

        let rw_perm = VaultJail::open(tmp.path(), PathGate::default(), false, true).unwrap();
        assert!(rw_perm.allow_permanent_delete());
        assert_eq!(
            rw_perm
                .permanent_delete("bad.md", "wrong.md", None)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ValidationError
        );
        let del = rw_perm.permanent_delete("bad.md", "bad.md", None).unwrap();
        assert!(del.permanent);
        assert!(del.trashed_to.is_none());
        assert!(!rw_perm.exists("bad.md").unwrap());
    }

    #[test]
    fn missing_file_errors_say_file_not_found_and_empty_dir_removal_is_safe() {
        let (_tmp, jail) = setup_vault();

        // Missing file in missing folder and missing file in existing folder both say "file not found:"
        let err_missing_parent = jail.read_text("missing_dir/no_such_file.md").unwrap_err();
        assert_eq!(err_missing_parent.code, crate::error::ErrorCode::NotFound);
        assert!(
            err_missing_parent.message.starts_with("file not found:"),
            "unexpected error: {}",
            err_missing_parent.message
        );
        assert!(
            !err_missing_parent
                .message
                .contains("parent directory does not exist")
        );

        jail.write_atomic("folder/nested/temp.md", "hi", true, None)
            .unwrap();
        let err_missing_leaf = jail.read_text("folder/nested/missing.md").unwrap_err();
        assert_eq!(err_missing_leaf.code, crate::error::ErrorCode::NotFound);
        assert!(err_missing_leaf.message.starts_with("file not found:"));

        // Non-empty directory removal fails with Conflict
        let non_empty_err = jail.remove_empty_dir("folder").unwrap_err();
        assert_eq!(non_empty_err.code, crate::error::ErrorCode::Conflict);

        // Vault root cannot be deleted
        let root_err = jail.remove_empty_dir("").unwrap_err();
        assert_eq!(root_err.code, crate::error::ErrorCode::PolicyDenied);

        // After soft-deleting file, cleanup_empty_parents removes folder/nested and folder
        let del = jail.soft_delete("folder/nested/temp.md", None).unwrap();
        let removed_parents = jail.remove_empty_parents(&del.rel_path).unwrap();
        assert_eq!(removed_parents, vec!["folder/nested", "folder"]);
        assert!(!jail.is_dir("folder/nested").unwrap());
        assert!(!jail.is_dir("folder").unwrap());
    }

    #[test]
    fn list_trash_handles_missing_and_populated_trash_safely() {
        let (tmp, jail) = setup_vault();

        // Missing .trash returns empty Vec
        assert!(jail.list_trash().unwrap().is_empty());

        // Populate files, soft delete them, and add hidden/symlink noise inside .trash
        jail.write_atomic("Notes/Alpha.md", "alpha", true, None)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        jail.write_atomic("Beta.md", "beta-content", true, None)
            .unwrap();
        jail.soft_delete("Notes/Alpha.md", None).unwrap();
        jail.soft_delete("Beta.md", None).unwrap();

        let root_dir = ambient_dir(tmp.path());
        let trash_dir = root_dir.open_dir(".trash").unwrap();
        trash_dir.create_dir(".obsidian").unwrap();
        trash_dir
            .open_dir(".obsidian")
            .unwrap()
            .write("app.json", b"{}")
            .unwrap();
        trash_dir.write(".DS_Store", b"ignored").unwrap();
        symlink(
            tmp.path().join("Notes"),
            tmp.path().join(".trash/symlink_dir"),
        )
        .unwrap();
        let outside = TempDir::new().unwrap();
        ambient_dir(outside.path())
            .write("leak.md", b"secret")
            .unwrap();
        symlink(
            outside.path().join("leak.md"),
            tmp.path().join(".trash/leak.md"),
        )
        .unwrap();

        let entries = jail.list_trash().unwrap();
        assert_eq!(entries.len(), 2);
        // Sorted newest-first (Beta.md was written after Notes/Alpha.md; tie-breaks ascending)
        let orig_paths: Vec<&str> = entries
            .iter()
            .map(|e| e.original_rel_path.as_str())
            .collect();
        assert!(orig_paths.contains(&"Beta.md"));
        assert!(orig_paths.contains(&"Notes/Alpha.md"));
        for entry in &entries {
            assert_eq!(
                entry.trash_rel_path,
                format!(".trash/{}", entry.original_rel_path)
            );
        }
        assert!(
            entries[0].mtime_ns > entries[1].mtime_ns
                || (entries[0].mtime_ns == entries[1].mtime_ns
                    && entries[0].original_rel_path <= entries[1].original_rel_path)
        );
    }

    #[test]
    fn restore_from_trash_restores_overrides_conflicts_and_prunes_empty_subdirs() {
        let (tmp, jail) = setup_vault();

        // Missing .trash returns NotFound
        let missing_err = jail
            .restore_from_trash(".trash/Notes/Missing.md", None, false)
            .unwrap_err();
        assert_eq!(missing_err.code, crate::error::ErrorCode::NotFound);
        assert!(missing_err.message.starts_with("trashed file not found:"));

        // Soft-delete nested file and restore using original path (without .trash/ prefix)
        jail.write_atomic("Deep/Sub/Note.md", "original content", true, None)
            .unwrap();
        jail.soft_delete("Deep/Sub/Note.md", None).unwrap();
        let restored = jail
            .restore_from_trash("Deep/Sub/Note.md", None, false)
            .unwrap();
        assert_eq!(restored.rel_path, "Deep/Sub/Note.md");
        assert_eq!(
            jail.read_text("Deep/Sub/Note.md").unwrap().content,
            "original content"
        );

        // Empty subdirs inside .trash should be pruned, while .trash itself remains
        let root_dir = ambient_dir(tmp.path());
        assert!(root_dir.symlink_metadata(".trash").unwrap().is_dir());
        let trash_dir = root_dir.open_dir(".trash").unwrap();
        assert!(trash_dir.symlink_metadata("Deep").is_err());

        // Restore with .trash/ prefix and custom dest_override
        jail.soft_delete("Deep/Sub/Note.md", None).unwrap();
        let custom = jail
            .restore_from_trash(
                ".trash/Deep/Sub/Note.md",
                Some("  Recovered/Item.md  "),
                false,
            )
            .unwrap();
        assert_eq!(custom.rel_path, "Recovered/Item.md");
        assert_eq!(
            jail.read_text("Recovered/Item.md").unwrap().content,
            "original content"
        );

        // Conflict when destination exists and overwrite = false; succeeds with overwrite = true
        jail.write_atomic("Deep/Sub/Note.md", "newer version", true, None)
            .unwrap();
        jail.soft_delete("Deep/Sub/Note.md", None).unwrap();
        jail.write_atomic("Deep/Sub/Note.md", "blocking file", true, None)
            .unwrap();

        let conflict_err = jail
            .restore_from_trash(".trash/Deep/Sub/Note.md", None, false)
            .unwrap_err();
        assert_eq!(conflict_err.code, crate::error::ErrorCode::Conflict);
        assert_eq!(
            jail.read_text("Deep/Sub/Note.md").unwrap().content,
            "blocking file"
        );

        let overwritten = jail
            .restore_from_trash(".trash/Deep/Sub/Note.md", None, true)
            .unwrap();
        assert_eq!(overwritten.rel_path, "Deep/Sub/Note.md");
        assert_eq!(
            jail.read_text("Deep/Sub/Note.md").unwrap().content,
            "newer version"
        );
    }

    #[test]
    fn restore_from_trash_rejects_traversal_hidden_and_symlinks() {
        let (tmp, jail) = setup_vault();
        let root_dir = ambient_dir(tmp.path());
        root_dir.create_dir(".trash").unwrap();
        let trash_dir = root_dir.open_dir(".trash").unwrap();
        trash_dir.create_dir(".obsidian").unwrap();
        trash_dir
            .open_dir(".obsidian")
            .unwrap()
            .write("app.json", b"{}")
            .unwrap();

        let outside = TempDir::new().unwrap();
        ambient_dir(outside.path())
            .write("secret.md", b"nope")
            .unwrap();
        symlink(
            outside.path().join("secret.md"),
            tmp.path().join(".trash/sym.md"),
        )
        .unwrap();

        for bad in [
            "",
            ".trash/",
            ".trash",
            "../secret.md",
            ".trash/../secret.md",
            "a\\b.md",
            "a\0b.md",
            "a\nb.md",
            ".obsidian/app.json",
            ".trash/.obsidian/app.json",
            ".hidden.md",
        ] {
            assert!(
                jail.restore_from_trash(bad, None, false).is_err(),
                "expected rejection for {bad:?}"
            );
        }

        let sym_err = jail
            .restore_from_trash(".trash/sym.md", None, false)
            .unwrap_err();
        assert_eq!(sym_err.code, crate::error::ErrorCode::PolicyDenied);

        // Restoring a trashed folder returns a clear ValidationError instead of a misleading extension PolicyDenied.
        trash_dir.create_dir("_mcp_test").unwrap();
        for dir_arg in ["_mcp_test", ".trash/_mcp_test", ".trash/_mcp_test/"] {
            let dir_err = jail.restore_from_trash(dir_arg, None, false).unwrap_err();
            assert_eq!(
                dir_err.code,
                crate::error::ErrorCode::ValidationError,
                "expected ValidationError for directory {dir_arg:?}, got {dir_err:?}"
            );
            assert!(
                dir_err.message.contains("directory"),
                "expected 'directory' in message for {dir_arg:?}: {dir_err:?}"
            );
        }

        // Disallowed destination extensions still fail with PolicyDenied.
        let ext_err = jail
            .restore_from_trash("missing.exe", None, false)
            .unwrap_err();
        assert_eq!(ext_err.code, crate::error::ErrorCode::PolicyDenied);
    }

    #[test]
    fn obsp_store_missing_returns_none() {
        let (tmp, jail) = setup_vault();
        assert!(jail.open_obsp_store_read().unwrap().is_none());
        assert_eq!(jail.obsp_store_size().unwrap(), None);

        // Directory exists without store.obsp -> still None
        ambient_dir(tmp.path())
            .create_dir(OBSIDIAN_MCP_DIR)
            .unwrap();
        assert!(jail.open_obsp_store_read().unwrap().is_none());
        assert_eq!(jail.obsp_store_size().unwrap(), None);
    }

    #[test]
    fn obsp_store_write_read_roundtrip_and_readonly_refusal() {
        let (tmp, jail) = setup_vault();
        let payload = b"OBSP\x01\x00test-store-payload";
        jail.write_obsp_store_atomic(payload).unwrap();

        assert_eq!(jail.obsp_store_size().unwrap(), Some(payload.len() as u64));

        let mut file = jail.open_obsp_store_read().unwrap().unwrap();
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).unwrap();
        assert_eq!(buf, payload);

        // Overwrite atomically
        let updated = b"OBSP\x01\x00updated";
        jail.write_obsp_store_atomic(updated).unwrap();
        assert_eq!(jail.obsp_store_size().unwrap(), Some(updated.len() as u64));

        let mut file2 = jail.open_obsp_store_read().unwrap().unwrap();
        let mut buf2 = Vec::new();
        file2.read_to_end(&mut buf2).unwrap();
        assert_eq!(buf2, updated);

        // Read-only jail refuses writes but allows reads
        let ro_jail = VaultJail::open(tmp.path(), PathGate::default(), true, false).unwrap();
        let ro_err = ro_jail.write_obsp_store_atomic(b"nope").unwrap_err();
        assert_eq!(ro_err.code, crate::error::ErrorCode::ReadOnly);
        assert_eq!(
            ro_jail.obsp_store_size().unwrap(),
            Some(updated.len() as u64)
        );
        assert!(ro_jail.open_obsp_store_read().unwrap().is_some());
    }

    #[test]
    fn obsp_store_rejects_symlinks_and_non_regular_entries() {
        // 1. Symlinked .obsidian-mcp directory is rejected on read, size, and write
        let (tmp, jail) = setup_vault();
        let outside = TempDir::new().unwrap();
        symlink(outside.path(), tmp.path().join(OBSIDIAN_MCP_DIR)).unwrap();

        let err_read = jail.open_obsp_store_read().unwrap_err();
        assert_eq!(err_read.code, crate::error::ErrorCode::PolicyDenied);
        let err_size = jail.obsp_store_size().unwrap_err();
        assert_eq!(err_size.code, crate::error::ErrorCode::PolicyDenied);
        let err_write = jail.write_obsp_store_atomic(b"data").unwrap_err();
        assert_eq!(err_write.code, crate::error::ErrorCode::PolicyDenied);

        // 2. Symlinked store.obsp file is rejected on read, size, and write
        let (tmp2, jail2) = setup_vault();
        let outside2 = TempDir::new().unwrap();
        ambient_dir(outside2.path())
            .write("evil.obsp", b"evil")
            .unwrap();
        ambient_dir(tmp2.path())
            .create_dir(OBSIDIAN_MCP_DIR)
            .unwrap();
        symlink(
            outside2.path().join("evil.obsp"),
            tmp2.path().join(OBSIDIAN_MCP_DIR).join(OBSP_STORE_FILENAME),
        )
        .unwrap();

        let err_read2 = jail2.open_obsp_store_read().unwrap_err();
        assert_eq!(err_read2.code, crate::error::ErrorCode::PolicyDenied);
        let err_size2 = jail2.obsp_store_size().unwrap_err();
        assert_eq!(err_size2.code, crate::error::ErrorCode::PolicyDenied);
        let err_write2 = jail2.write_obsp_store_atomic(b"data").unwrap_err();
        assert_eq!(err_write2.code, crate::error::ErrorCode::PolicyDenied);

        // 3. External .obsp read works for regular file and rejects symlink
        let mut ext_file =
            VaultJail::open_external_obsp_read(&outside2.path().join("evil.obsp")).unwrap();
        let mut ext_buf = Vec::new();
        ext_file.read_to_end(&mut ext_buf).unwrap();
        assert_eq!(ext_buf, b"evil");

        symlink(
            outside2.path().join("evil.obsp"),
            outside2.path().join("link.obsp"),
        )
        .unwrap();
        let ext_sym_err =
            VaultJail::open_external_obsp_read(&outside2.path().join("link.obsp")).unwrap_err();
        assert_eq!(ext_sym_err.code, crate::error::ErrorCode::PolicyDenied);
    }

    #[test]
    fn path_gate_still_rejects_direct_agent_access_to_obsp_store() {
        let (_tmp, jail) = setup_vault();
        jail.write_obsp_store_atomic(b"OBSP").unwrap();

        let rel = format!("{OBSIDIAN_MCP_DIR}/{OBSP_STORE_FILENAME}");
        for op in [
            PathOp::ReadText,
            PathOp::ReadBinary,
            PathOp::WriteText,
            PathOp::Delete,
            PathOp::MoveSource,
            PathOp::MoveDest,
        ] {
            let err = jail.path_gate().validate(&rel, op).unwrap_err();
            assert_eq!(err.code, crate::error::ErrorCode::PolicyDenied);
        }

        assert_eq!(
            jail.read_binary(&rel).unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.write_atomic(&rel, "hack", true, None)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert!(jail.walk_vault_files().unwrap().is_empty());
    }

    #[test]
    fn move_dir_moves_nested_files_and_rejects_cycles_conflicts_and_symlinks() {
        let (tmp, jail) = setup_vault();

        // Populate nested files inside Projects/Alpha and sibling Projects/Beta
        jail.write_atomic("Projects/Alpha/README.md", "# Alpha", true, None)
            .unwrap();
        jail.write_atomic("Projects/Alpha/Sub/Task.md", "- [ ] Do it", true, None)
            .unwrap();
        ambient_dir(tmp.path())
            .write("Projects/Alpha/Sub/pic.png", b"PNG")
            .unwrap();
        jail.write_atomic("Projects/Beta/Other.md", "# Beta", true, None)
            .unwrap();

        // Scoped recursive listing on Projects/Alpha excludes Projects/Beta
        let listed = jail.list_dir_files_recursive("Projects/Alpha/").unwrap();
        let listed_paths: Vec<&str> = listed.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            listed_paths,
            vec![
                "Projects/Alpha/README.md",
                "Projects/Alpha/Sub/Task.md",
                "Projects/Alpha/Sub/pic.png",
            ]
        );

        // list_dir_files_recursive rejects root/empty, missing dirs, and regular files
        for root_arg in ["", ".", "/"] {
            assert_eq!(
                jail.list_dir_files_recursive(root_arg).unwrap_err().code,
                crate::error::ErrorCode::ValidationError
            );
        }
        assert_eq!(
            jail.list_dir_files_recursive("Projects/Missing")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::NotFound
        );
        assert_eq!(
            jail.list_dir_files_recursive("Projects/Beta/Other.md")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ValidationError
        );

        // Move Projects/Alpha -> Archive/2026/Alpha (creating Archive/2026)
        let moved = jail
            .move_dir("Projects/Alpha", "Archive/2026/Alpha")
            .unwrap();
        assert_eq!(moved.from_rel, "Projects/Alpha");
        assert_eq!(moved.to_rel, "Archive/2026/Alpha");
        assert_eq!(
            moved.moved_files,
            vec![
                (
                    "Projects/Alpha/README.md".to_string(),
                    "Archive/2026/Alpha/README.md".to_string()
                ),
                (
                    "Projects/Alpha/Sub/Task.md".to_string(),
                    "Archive/2026/Alpha/Sub/Task.md".to_string()
                ),
                (
                    "Projects/Alpha/Sub/pic.png".to_string(),
                    "Archive/2026/Alpha/Sub/pic.png".to_string()
                ),
            ]
        );

        assert!(!jail.is_dir("Projects/Alpha").unwrap());
        assert!(jail.is_dir("Archive/2026/Alpha").unwrap());
        let moved_listed: Vec<String> = jail
            .list_dir_files_recursive("Archive/2026/Alpha")
            .unwrap()
            .into_iter()
            .map(|e| e.rel_path)
            .collect();
        assert_eq!(
            moved_listed,
            vec![
                "Archive/2026/Alpha/README.md",
                "Archive/2026/Alpha/Sub/Task.md",
                "Archive/2026/Alpha/Sub/pic.png",
            ]
        );
        assert_eq!(
            jail.list_dir_files_recursive("Projects/Alpha")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::NotFound
        );

        // Rejects empty/root, same path, self-descendant cycle, missing source, and file source
        assert_eq!(
            jail.move_dir("", "Archive/Dest").unwrap_err().code,
            crate::error::ErrorCode::ValidationError
        );
        assert_eq!(
            jail.move_dir("Archive/2026/Alpha", "").unwrap_err().code,
            crate::error::ErrorCode::ValidationError
        );
        assert_eq!(
            jail.move_dir("Archive/2026/Alpha", "Archive/2026/Alpha")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ValidationError
        );
        assert_eq!(
            jail.move_dir("Archive/2026/Alpha", "Archive/2026/Alpha/Sub/Nested")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ValidationError
        );
        assert_eq!(
            jail.move_dir("Projects/DoesNotExist", "Archive/Dest")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::NotFound
        );
        assert_eq!(
            jail.move_dir("Projects/Beta/Other.md", "Archive/FileAsDir")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ValidationError
        );

        // Rejects conflicts against existing directory or existing file
        assert_eq!(
            jail.move_dir("Projects/Beta", "Archive/2026/Alpha")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::Conflict
        );
        assert_eq!(
            jail.move_dir("Projects/Beta", "Archive/2026/Alpha/README.md")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::Conflict
        );

        // Rejects symlinks: file inside source folder, dir inside source folder, symlink source, symlink dest parent
        let outside = TempDir::new().unwrap();
        ambient_dir(outside.path())
            .write("secret.md", "top secret")
            .unwrap();
        symlink(
            outside.path().join("secret.md"),
            tmp.path().join("Projects/Beta/leak.md"),
        )
        .unwrap();
        assert_eq!(
            jail.move_dir("Projects/Beta", "Archive/BetaMoved")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert!(jail.is_dir("Projects/Beta").unwrap());
        assert!(!jail.is_dir("Archive/BetaMoved").unwrap());

        jail.write_atomic("Projects/Gamma/Note.md", "# Gamma", true, None)
            .unwrap();
        symlink(outside.path(), tmp.path().join("Projects/Gamma/link_dir")).unwrap();
        assert_eq!(
            jail.move_dir("Projects/Gamma", "Archive/GammaMoved")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert!(jail.is_dir("Projects/Gamma").unwrap());
        assert!(!jail.is_dir("Archive/GammaMoved").unwrap());

        symlink(outside.path(), tmp.path().join("SymlinkFolder")).unwrap();
        assert_eq!(
            jail.list_dir_files_recursive("SymlinkFolder")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.move_dir("SymlinkFolder", "Archive/SymMoved")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.move_dir("Projects/Alpha", "SymlinkFolder/Dest")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::NotFound
        );
        jail.write_atomic("Projects/Clean/Item.md", "# Clean", true, None)
            .unwrap();
        assert_eq!(
            jail.move_dir("Projects/Clean", "SymlinkFolder/Dest")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );

        // Read-only vault rejects move_dir
        let ro_jail = VaultJail::open(tmp.path(), PathGate::default(), true, false).unwrap();
        assert_eq!(
            ro_jail
                .move_dir("Projects/Clean", "Archive/Clean")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::ReadOnly
        );
    }

    #[test]
    fn trash_hides_and_blocks_restore_of_secret_and_ignored_files() {
        let gate = PathGate::new(vec![Regex::new(r"(?i)^Private/").unwrap()], Vec::new());
        let tmp = TempDir::new().unwrap();
        let jail = VaultJail::open(tmp.path(), gate, false, false).unwrap();

        jail.write_atomic("Notes/Visible.md", "ok", true, None)
            .unwrap();
        jail.soft_delete("Notes/Visible.md", None).unwrap();

        let root_dir = ambient_dir(tmp.path());
        let trash_dir = root_dir.open_dir(".trash").unwrap();
        trash_dir.create_dir("Private").unwrap();
        trash_dir
            .open_dir("Private")
            .unwrap()
            .write("diary.md", b"ignored secret")
            .unwrap();
        trash_dir.write("id_rsa", b"PRIVATE KEY").unwrap();

        let entries = jail.list_trash().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].original_rel_path, "Notes/Visible.md");

        assert_eq!(
            jail.restore_from_trash(".trash/Private/diary.md", Some("Public/leak.md"), false)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.restore_from_trash(".trash/id_rsa", Some("Public/leak.md"), false)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
    }

    #[test]
    fn move_dir_rejects_blocked_secret_and_ignored_descendants() {
        let gate = PathGate::new(
            vec![Regex::new(r"(?i)^Archive/Blocked/").unwrap()],
            Vec::new(),
        );
        let tmp = TempDir::new().unwrap();
        let jail = VaultJail::open(tmp.path(), gate, false, false).unwrap();
        let root_dir = ambient_dir(tmp.path());

        jail.write_atomic("Work/Note.md", "hi", true, None).unwrap();
        root_dir.create_dir("Work/.hidden").unwrap();
        assert_eq!(
            jail.move_dir("Work", "Dest/Work").unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );

        jail.write_atomic("Keys/Note.md", "hi", true, None).unwrap();
        root_dir.write("Keys/app.p8", b"secret").unwrap();
        assert_eq!(
            jail.move_dir("Keys", "Dest/Keys").unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );

        jail.write_atomic("Clean/Blocked/Note.md", "hi", true, None)
            .unwrap();
        assert_eq!(
            jail.move_dir("Clean", "Archive").unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn rejects_hardlinks_on_read_and_stat_while_allowing_atomic_replace() {
        let (tmp, jail) = setup_vault();
        let outside = TempDir::new().unwrap();
        let ext = outside.path().join("external.md");
        std::fs::write(&ext, "external secret").unwrap();
        std::fs::hard_link(&ext, tmp.path().join("linked.md")).unwrap();

        assert_eq!(
            jail.read_text("linked.md").unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.read_binary("linked.md").unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.stat("linked.md", false).unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );
        assert_eq!(
            jail.stat("linked.md", true).unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );

        jail.write_atomic("linked.md", "# Replaced\n", false, None)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&ext).unwrap(), "external secret");
        assert_eq!(jail.read_text("linked.md").unwrap().content, "# Replaced\n");
    }

    #[test]
    fn remove_generated_projection_file_requires_strict_frontmatter_or_json() {
        let (_tmp, jail) = setup_vault();
        jail.write_atomic(
            "Spaces/Demo/_board.md",
            "# User Note\nMentioning obsidian-mcp-generated: true in body\n",
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            jail.remove_generated_projection_file("Spaces/Demo/_board.md")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );

        jail.write_atomic(
            "Spaces/Demo/_board.md",
            "---\nobsidian-mcp-generated: true\n---\n# Board\n",
            false,
            None,
        )
        .unwrap();
        assert!(
            jail.remove_generated_projection_file("Spaces/Demo/_board.md")
                .unwrap()
        );
        assert!(!jail.exists("Spaces/Demo/_board.md").unwrap());

        jail.write_atomic(
            "Spaces/Demo/_board.canvas",
            r#"{"nodes":[],"obsidian-mcp-generated":"true"}"#,
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            jail.remove_generated_projection_file("Spaces/Demo/_board.canvas")
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );
    }

    #[test]
    fn sweep_stale_tmp_files_locks_and_fingerprint_work() {
        let (tmp, jail) = setup_vault();
        assert_eq!(jail.obsp_file_fingerprint().unwrap(), None);
        assert!(next_tmp_filename().contains(&format!("-{}-", std::process::id())));

        {
            let _shared = jail.lock_store_shared().unwrap();
        }
        {
            let _excl = jail.lock_store_exclusive().unwrap();
        }

        let obs_dir = ambient_dir(tmp.path()).open_dir(OBSIDIAN_MCP_DIR).unwrap();
        obs_dir
            .write(".obsidian-mcp-tmp-99999-1-0", b"stale")
            .unwrap();
        assert_eq!(jail.sweep_stale_tmp_files().unwrap(), 1);
        assert!(
            obs_dir
                .symlink_metadata(".obsidian-mcp-tmp-99999-1-0")
                .is_err()
        );

        jail.write_obsp_store_atomic(b"OBSP-DATA").unwrap();
        let fp = jail.obsp_file_fingerprint().unwrap().unwrap();
        assert_eq!(fp.0, 9);
    }

    #[test]
    fn try_lock_open_does_not_sweep_live_tmp_files_and_opts_preserves_backup() {
        let (tmp, jail) = setup_vault();

        // Create initial store and backup.
        jail.write_obsp_store_atomic(b"GEN-1").unwrap();
        jail.write_obsp_store_atomic(b"GEN-2").unwrap();

        let obs_dir = ambient_dir(tmp.path()).open_dir(OBSIDIAN_MCP_DIR).unwrap();
        let mut bak_before = Vec::new();
        obs_dir
            .open(OBSP_BACKUP_FILENAME)
            .unwrap()
            .read_to_end(&mut bak_before)
            .unwrap();
        assert_eq!(bak_before, b"GEN-1");

        // write_obsp_store_streaming_opts(false, ...) must NOT overwrite store.obsp.bak.
        jail.write_obsp_store_streaming_opts(false, |w| {
            w.write_all(b"RECOVERED")
                .map_err(|e| map_io_err("write recovered", e))
        })
        .unwrap();
        let mut bak_after = Vec::new();
        obs_dir
            .open(OBSP_BACKUP_FILENAME)
            .unwrap()
            .read_to_end(&mut bak_after)
            .unwrap();
        assert_eq!(bak_after, b"GEN-1");

        // While an exclusive lock is held, try_lock_store_exclusive returns Ok(None)
        // and VaultJail::open must NOT sweep in-progress .obsidian-mcp-tmp-* files.
        let excl = jail.lock_store_exclusive().unwrap();
        obs_dir
            .write(".obsidian-mcp-tmp-live-writer-1", b"in-progress")
            .unwrap();

        let jail2 = VaultJail::open(tmp.path(), PathGate::default(), false, false).unwrap();
        assert!(jail2.try_lock_store_exclusive().unwrap().is_none());
        assert!(
            obs_dir
                .symlink_metadata(".obsidian-mcp-tmp-live-writer-1")
                .is_ok(),
            "VaultJail::open must not delete tmp file while another session holds store.lock"
        );

        drop(excl);
        let _jail3 = VaultJail::open(tmp.path(), PathGate::default(), false, false).unwrap();
        assert!(
            obs_dir
                .symlink_metadata(".obsidian-mcp-tmp-live-writer-1")
                .is_err(),
            "VaultJail::open should sweep stale tmp file once store.lock is uncontended"
        );
    }

    #[test]
    fn obsp_trailer_merkle_reads_trailer_hash_and_detects_edits() {
        let (_tmp, jail) = setup_vault();
        assert_eq!(jail.obsp_trailer_merkle().unwrap(), None);

        let mut store = crate::store::VaultStore::new_empty();
        store
            .create_task(
                "Trailer Check 1",
                None,
                crate::store::TaskPriority::Medium,
                None,
                None,
                None,
                Vec::new(),
                None,
                None,
                Vec::new(),
            )
            .unwrap();
        store.commit(&jail).unwrap();
        let h1 = jail.obsp_trailer_merkle().unwrap().expect("trailer hash 1");

        store
            .create_task(
                "Trailer Check 2",
                None,
                crate::store::TaskPriority::Medium,
                None,
                None,
                None,
                Vec::new(),
                None,
                None,
                Vec::new(),
            )
            .unwrap();
        store.commit(&jail).unwrap();
        let h2 = jail.obsp_trailer_merkle().unwrap().expect("trailer hash 2");
        assert_ne!(h1, h2);
    }

    #[test]
    fn sync_dir_succeeds_on_vault_root_and_subdir() {
        let (_tmp, jail) = setup_vault();
        sync_dir(&jail.root).unwrap();

        jail.root.create_dir_all("Nested/Subdir").unwrap();
        let subdir = jail.root.open_dir("Nested/Subdir").unwrap();
        sync_dir(&subdir).unwrap();
    }
}
