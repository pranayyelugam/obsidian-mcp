use crate::error::{VaultError, VaultResult};
use crate::security::path_gate::{PathGate, PathOp, ValidatedRelPath};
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
pub const MAX_WALK_DEPTH: usize = 32;
pub const MAX_WALK_FILES: usize = 100_000;

const MAX_CONFIG_BYTES: usize = 1024 * 1024;
const MAX_MCPIGNORE_BYTES: usize = 256 * 1024;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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

#[derive(Debug, Clone, PartialEq, Eq)]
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

        Ok(Self {
            root,
            canonical_root,
            path_gate,
            read_only,
            allow_permanent_delete,
            write_lock: Mutex::new(()),
        })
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

    pub fn read_text(&self, raw_path: &str) -> VaultResult<ReadTextFile> {
        let validated = self.path_gate.validate(raw_path, PathOp::ReadText)?;
        let (parent, file_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;
        let (bytes, size, mtime_ns) =
            Self::read_bounded_file_no_symlink(&parent, file_name, MAX_TEXT_BYTES)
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
        let (bytes, size, mtime_ns) =
            Self::read_bounded_file_no_symlink(&parent, file_name, MAX_BINARY_BYTES)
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

        match parent.symlink_metadata(file_name) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied("symlink target is forbidden"));
                }
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(map_io_err("inspect path existence", e)),
        }
    }

    pub fn stat(&self, raw_path: &str, compute_hash: bool) -> VaultResult<FileStat> {
        let validated = self.path_gate.validate(raw_path, PathOp::ReadText)?;
        let (parent, file_name) = self
            .open_validated_parent(&validated, false)
            .map_err(|e| map_not_found(e, "file", validated.as_str()))?;

        let meta = parent.symlink_metadata(file_name).map_err(|e| {
            map_not_found(map_io_err("stat vault file", e), "file", validated.as_str())
        })?;
        if meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied("symlink file is forbidden"));
        }
        if !meta.is_file() {
            return Err(VaultError::validation("target path is not a regular file"));
        }

        if compute_hash {
            let (bytes, size, mtime_ns) =
                Self::read_bounded_file_no_symlink(&parent, file_name, MAX_BINARY_BYTES)?;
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
                .open_with(file_name, &opts)
                .map_err(|e| map_io_err("open file for stat", e))?;
            let fstat = file
                .metadata()
                .map_err(|e| map_io_err("read file metadata", e))?;
            if !fstat.is_file() {
                return Err(VaultError::validation("target path is not a regular file"));
            }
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

        match parent.symlink_metadata(file_name) {
            Ok(meta) => {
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
                    let (existing_bytes, _, _) =
                        Self::read_bounded_file_no_symlink(&parent, file_name, MAX_TEXT_BYTES)?;
                    let actual = short_sha256(&existing_bytes);
                    if actual != expected {
                        return Err(VaultError::conflict(
                            "expected_hash mismatch; file was modified concurrently",
                        ));
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if expected_hash.is_some() {
                    return Err(VaultError::conflict(
                        "expected_hash provided but target file does not exist",
                    ));
                }
            }
            Err(e) => return Err(map_io_err("inspect write target", e)),
        }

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

        if let Err(e) = parent.rename(&tmp_name, &parent, file_name) {
            let _ = parent.remove_file(&tmp_name);
            return Err(map_io_err("commit atomic rename", e));
        }

        let meta = parent
            .symlink_metadata(file_name)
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
        let from_meta = from_parent.symlink_metadata(from_name).map_err(|e| {
            map_not_found(
                map_io_err("inspect move source", e),
                "source file",
                from_val.as_str(),
            )
        })?;
        if from_meta.file_type().is_symlink() {
            return Err(VaultError::policy_denied(
                "refusing to move a symlink source",
            ));
        }
        if !from_meta.is_file() {
            return Err(VaultError::validation("move source is not a regular file"));
        }
        if let Some(expected) = expected_src_hash {
            let (existing_bytes, _, _) =
                Self::read_bounded_file_no_symlink(&from_parent, from_name, MAX_BINARY_BYTES)?;
            let actual = short_sha256(&existing_bytes);
            if actual != expected {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; source file was modified concurrently",
                ));
            }
        }

        let (to_parent, to_name) = self.open_validated_parent(&to_val, true)?;
        match to_parent.symlink_metadata(to_name) {
            Ok(meta) => {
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
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(map_io_err("inspect move destination", e)),
        }

        from_parent
            .rename(from_name, &to_parent, to_name)
            .map_err(|e| map_io_err("move file", e))?;

        let (bytes, size, mtime_ns) =
            Self::read_bounded_file_no_symlink(&to_parent, to_name, MAX_BINARY_BYTES)?;

        Ok(WriteResult {
            rel_path: to_val.as_str().to_string(),
            content_hash: short_sha256(&bytes),
            size,
            mtime_ns,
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
        let src_meta = src_parent.symlink_metadata(src_name).map_err(|e| {
            map_not_found(
                map_io_err("inspect file for soft delete", e),
                "file",
                validated.as_str(),
            )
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
            let (existing_bytes, _, _) =
                Self::read_bounded_file_no_symlink(&src_parent, src_name, MAX_BINARY_BYTES)?;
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
            .rename(src_name, &trash_parent, &trash_name)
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
        let meta = parent.symlink_metadata(file_name).map_err(|e| {
            map_not_found(
                map_io_err("inspect file for permanent delete", e),
                "file",
                validated.as_str(),
            )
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
                Self::read_bounded_file_no_symlink(&parent, file_name, MAX_BINARY_BYTES)?;
            let actual = short_sha256(&existing_bytes);
            if actual != expected {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; file was modified concurrently",
                ));
            }
        }

        parent
            .remove_file(file_name)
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
        match parent.symlink_metadata(dir_name) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied(
                        "symlink directory component is forbidden",
                    ));
                }
                Ok(meta.is_dir())
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(map_io_err("inspect directory", e)),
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

        let meta = parent.symlink_metadata(dir_name).map_err(|e| {
            map_not_found(
                map_io_err("inspect directory for deletion", e),
                "directory",
                validated.as_str(),
            )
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

        parent.remove_dir(dir_name).map_err(|e| match e.kind() {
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

    /// Walks the vault up to `MAX_WALK_DEPTH` levels and `MAX_WALK_FILES` files,
    /// skipping symlinks, hidden/dot entries, and ignored paths.
    pub fn walk_vault_files(&self) -> VaultResult<Vec<VaultFileEntry>> {
        let mut results = Vec::new();
        self.walk_dir_recursive(&self.root, "", 0, &mut results)?;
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
        let mut curr = self
            .root
            .try_clone()
            .map_err(|e| map_io_err("clone vault root handle", e))?;

        for &seg in segments {
            match curr.symlink_metadata(seg) {
                Ok(meta) => {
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
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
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
                }
                Err(e) => return Err(map_io_err("inspect directory component", e)),
            }

            curr = curr
                .open_dir(seg)
                .map_err(|e| map_io_err("open directory component", e))?;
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

fn next_tmp_filename() -> String {
    let ts = Timestamp::now().as_nanosecond();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(".obsidian-mcp-tmp-{ts}-{seq}")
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
}
