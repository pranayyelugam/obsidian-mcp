//! Discovery of Obsidian vaults via CLI arguments, environment variables, or
//! Obsidian's global `obsidian.json` registry.

use crate::error::{VaultError, VaultResult};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Metadata describing a discovered Obsidian vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VaultDescriptor {
    /// Stable vault identifier (from `obsidian.json` key or deterministic BLAKE3 hex prefix).
    pub id: String,
    /// Human-readable vault name derived from the vault directory basename (disambiguated if needed).
    pub name: String,
    /// Filesystem path to the vault root directory.
    pub path: PathBuf,
    /// Last-opened timestamp in milliseconds from `obsidian.json` (0 when unspecified).
    pub ts: u64,
    /// Whether the vault was marked open in `obsidian.json`.
    pub open: bool,
}

#[derive(Debug, Deserialize)]
struct RawObsidianRegistry {
    #[serde(default)]
    vaults: HashMap<String, RawVaultEntry>,
}

#[derive(Debug, Deserialize)]
struct RawVaultEntry {
    path: PathBuf,
    #[serde(default)]
    ts: u64,
    #[serde(default)]
    open: bool,
}

/// Returns the platform-specific default path to Obsidian's global `obsidian.json`.
///
/// - macOS: `$HOME/Library/Application Support/obsidian/obsidian.json`
/// - Linux: `$XDG_CONFIG_HOME/obsidian/obsidian.json` or `~/.config/obsidian/obsidian.json`
/// - Windows: `%APPDATA%\obsidian\obsidian.json`
pub fn default_obsidian_json_path() -> Option<PathBuf> {
    let base_dir = if cfg!(target_os = "macos") {
        dirs::config_dir().or_else(dirs::data_dir).or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join("Library/Application Support"))
        })
    } else {
        dirs::config_dir()
    };

    base_dir.map(|dir| dir.join("obsidian").join("obsidian.json"))
}

/// Parses raw JSON text from `obsidian.json` into a deterministically sorted list of [`VaultDescriptor`]s.
///
/// Unknown fields are ignored. Vaults are sorted by `(open desc, ts desc, path asc, id asc)`.
pub fn parse_obsidian_json(raw: &str) -> VaultResult<Vec<VaultDescriptor>> {
    let parsed: RawObsidianRegistry = serde_json::from_str(raw)
        .map_err(|err| VaultError::validation(format!("Failed to parse obsidian.json: {err}")))?;

    let mut entries: Vec<VaultDescriptor> = parsed
        .vaults
        .into_iter()
        .map(|(id, entry)| {
            let name = derive_vault_name(&entry.path);
            VaultDescriptor {
                id,
                name,
                path: entry.path,
                ts: entry.ts,
                open: entry.open,
            }
        })
        .collect();

    entries.sort_by(|a, b| {
        (Reverse(a.open), Reverse(a.ts), &a.path, &a.id).cmp(&(
            Reverse(b.open),
            Reverse(b.ts),
            &b.path,
            &b.id,
        ))
    });

    Ok(entries)
}

/// Discovers Obsidian vaults according to the configured resolution priority:
///
/// 1. Explicit `cli_vaults` (`--vault`) if non-empty.
/// 2. `env_vault` (`OBSIDIAN_VAULT_PATH`) if `Some` and non-empty.
/// 3. `obsidian_json_override` or [`default_obsidian_json_path()`], filtered to existing readable directories.
///    When `all_vaults` is `true`, returns all valid vaults sorted by `(open desc, ts desc, path asc)`.
///    When `all_vaults` is `false`, returns the single active vault (highest `ts` among `open == true`,
///    otherwise highest `ts`, tie-broken deterministically by `path`).
pub fn discover_vaults(
    cli_vaults: &[PathBuf],
    env_vault: Option<&str>,
    all_vaults: bool,
    obsidian_json_override: Option<&Path>,
) -> VaultResult<Vec<VaultDescriptor>> {
    if !cli_vaults.is_empty() {
        let mut vaults = Vec::with_capacity(cli_vaults.len());
        for path in cli_vaults {
            if !is_readable_dir(path) {
                return Err(VaultError::not_found(format!(
                    "Specified vault path does not exist or is not a readable directory: {}",
                    path.display()
                ))
                .with_hint(
                    "Pass a valid vault directory via --vault <path> or OBSIDIAN_VAULT_PATH",
                ));
            }
            vaults.push(VaultDescriptor {
                id: deterministic_vault_id(path),
                name: derive_vault_name(path),
                path: path.clone(),
                ts: 0,
                open: true,
            });
        }
        disambiguate_names(&mut vaults);
        return Ok(vaults);
    }

    if let Some(raw_env) = env_vault.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(raw_env);
        if !is_readable_dir(&path) {
            return Err(VaultError::not_found(format!(
                "OBSIDIAN_VAULT_PATH does not exist or is not a readable directory: {}",
                path.display()
            ))
            .with_hint(
                "Set OBSIDIAN_VAULT_PATH to a valid vault directory or pass --vault <path>",
            ));
        }
        return Ok(vec![VaultDescriptor {
            id: deterministic_vault_id(&path),
            name: derive_vault_name(&path),
            path,
            ts: 0,
            open: true,
        }]);
    }

    let json_path = obsidian_json_override
        .map(PathBuf::from)
        .or_else(default_obsidian_json_path)
        .ok_or_else(|| {
            VaultError::not_found("No Obsidian vault found: could not locate obsidian.json")
                .with_hint("Pass --vault <path> or set OBSIDIAN_VAULT_PATH")
        })?;

    let raw = read_external_file(&json_path).map_err(|_| {
        VaultError::not_found("No Obsidian vault found: obsidian.json could not be read")
            .with_hint("Pass --vault <path> or set OBSIDIAN_VAULT_PATH")
    })?;

    let parsed = parse_obsidian_json(&raw)?;
    let mut valid: Vec<VaultDescriptor> = parsed
        .into_iter()
        .filter(|entry| is_readable_dir(&entry.path))
        .collect();

    if valid.is_empty() {
        return Err(VaultError::not_found(
            "No Obsidian vault found with an existing readable directory",
        )
        .with_hint("Pass --vault <path> or set OBSIDIAN_VAULT_PATH"));
    }

    valid.sort_by(|a, b| {
        (Reverse(a.open), Reverse(a.ts), &a.path, &a.id).cmp(&(
            Reverse(b.open),
            Reverse(b.ts),
            &b.path,
            &b.id,
        ))
    });

    disambiguate_names(&mut valid);

    if all_vaults {
        Ok(valid)
    } else {
        Ok(vec![valid.into_iter().next().expect("non-empty verified")])
    }
}

fn derive_vault_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "vault".to_string())
}

fn deterministic_vault_id(path: &Path) -> String {
    let hash = blake3::hash(path.to_string_lossy().as_bytes());
    hash.to_hex()[..16].to_string()
}

fn disambiguate_names(vaults: &mut [VaultDescriptor]) {
    let mut used: HashSet<String> = HashSet::with_capacity(vaults.len());
    for vault in vaults.iter_mut() {
        let base = vault.name.clone();
        if used.insert(base.clone()) {
            continue;
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if used.insert(candidate.clone()) {
                vault.name = candidate;
                break;
            }
            suffix += 1;
        }
    }
}

const MAX_OBSIDIAN_JSON_BYTES: u64 = 1024 * 1024;

#[allow(clippy::disallowed_methods)]
fn is_readable_dir(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_dir() && std::fs::read_dir(path).is_ok()
}

#[allow(clippy::disallowed_methods)]
fn read_external_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read as _;

    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "obsidian.json must be a regular non-symlink file",
        ));
    }
    if meta.len() > MAX_OBSIDIAN_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "obsidian.json exceeds 1 MiB limit",
        ));
    }

    let file = std::fs::File::open(path)?;
    let fmeta = file.metadata()?;
    if !fmeta.is_file() || fmeta.len() > MAX_OBSIDIAN_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "obsidian.json must be a regular file within 1 MiB limit",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.dev() != fmeta.dev() || meta.ino() != fmeta.ino() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "obsidian.json changed while opening",
            ));
        }
    }

    let mut buf = Vec::with_capacity((fmeta.len() as usize).min(MAX_OBSIDIAN_JSON_BYTES as usize));
    file.take(MAX_OBSIDIAN_JSON_BYTES + 1)
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_OBSIDIAN_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "obsidian.json exceeds 1 MiB limit",
        ));
    }

    String::from_utf8(buf).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use tempfile::TempDir;

    #[test]
    fn parse_obsidian_json_extracts_and_sorts_entries() {
        let raw = r#"{
            "vaults": {
                "1111": { "path": "/tmp/older-open", "ts": 100, "open": true, "extra": 1 },
                "2222": { "path": "/tmp/newer-closed", "ts": 500 },
                "3333": { "path": "/tmp/newest-open", "ts": 300, "open": true }
            },
            "insider": true
        }"#;
        let vaults = parse_obsidian_json(raw).expect("valid json");
        assert_eq!(vaults.len(), 3);
        assert_eq!(vaults[0].id, "3333");
        assert_eq!(vaults[0].name, "newest-open");
        assert!(vaults[0].open);
        assert_eq!(vaults[1].id, "1111");
        assert_eq!(vaults[2].id, "2222");
        assert!(!vaults[2].open);
    }

    #[test]
    fn parse_obsidian_json_rejects_malformed_json() {
        let err = parse_obsidian_json("{not json").expect_err("should fail");
        assert_eq!(err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn default_path_ends_with_obsidian_json() {
        if let Some(p) = default_obsidian_json_path() {
            assert!(p.ends_with("obsidian/obsidian.json"));
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn discover_vaults_cli_priority_and_disambiguation() {
        let dir1 = TempDir::new().unwrap();
        let dir2 = TempDir::new().unwrap();
        let v1 = dir1.path().join("work");
        let v2 = dir2.path().join("work");
        std::fs::create_dir_all(&v1).unwrap();
        std::fs::create_dir_all(&v2).unwrap();

        let vaults = discover_vaults(
            &[v1.clone(), v2.clone()],
            Some("/nonexistent/env"),
            false,
            None,
        )
        .expect("cli vaults should succeed");

        assert_eq!(vaults.len(), 2);
        assert_eq!(vaults[0].name, "work");
        assert_eq!(vaults[1].name, "work-2");
        assert_eq!(vaults[0].id.len(), 16);
        assert_ne!(vaults[0].id, vaults[1].id);
        assert_eq!(vaults[0].id, deterministic_vault_id(&v1));
    }

    #[test]
    fn discover_vaults_env_fallback_when_cli_empty() {
        let dir = TempDir::new().unwrap();
        let path_str = dir.path().to_str().unwrap();
        let vaults = discover_vaults(&[], Some(path_str), false, None).expect("env vault");
        assert_eq!(vaults.len(), 1);
        assert_eq!(vaults[0].path, dir.path());
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn discover_vaults_from_obsidian_json_filters_missing_and_selects_active() {
        let root = TempDir::new().unwrap();
        let open_older = root.path().join("alpha");
        let open_newer = root.path().join("beta");
        let closed_newest = root.path().join("gamma");
        std::fs::create_dir_all(&open_older).unwrap();
        std::fs::create_dir_all(&open_newer).unwrap();
        std::fs::create_dir_all(&closed_newest).unwrap();

        let missing = root.path().join("deleted");
        let json_path = root.path().join("obsidian.json");
        let payload = serde_json::json!({
            "vaults": {
                "a": { "path": open_older, "ts": 100, "open": true },
                "b": { "path": open_newer, "ts": 200, "open": true },
                "c": { "path": closed_newest, "ts": 999, "open": false },
                "d": { "path": missing, "ts": 5000, "open": true }
            }
        });
        std::fs::write(&json_path, payload.to_string()).unwrap();

        let active = discover_vaults(&[], None, false, Some(&json_path)).expect("active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "b");

        let all = discover_vaults(&[], None, true, Some(&json_path)).expect("all");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "b");
        assert_eq!(all[1].id, "a");
        assert_eq!(all[2].id, "c");
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn discover_vaults_falls_back_to_highest_ts_when_none_open() {
        let root = TempDir::new().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let json_path = root.path().join("obsidian.json");
        let payload = serde_json::json!({
            "vaults": {
                "a": { "path": a, "ts": 100, "open": false },
                "b": { "path": b, "ts": 250, "open": false }
            }
        });
        std::fs::write(&json_path, payload.to_string()).unwrap();

        let active = discover_vaults(&[], None, false, Some(&json_path)).expect("active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "b");
    }

    #[test]
    fn discover_vaults_returns_actionable_error_when_none_found() {
        let root = TempDir::new().unwrap();
        let missing_json = root.path().join("missing.json");
        let err = discover_vaults(&[], None, false, Some(&missing_json)).expect_err("should fail");
        assert_eq!(err.code, ErrorCode::NotFound);
        let hint = err.hint.as_deref().unwrap_or("");
        assert!(hint.contains("--vault"));
        assert!(hint.contains("OBSIDIAN_VAULT_PATH"));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn read_external_file_rejects_symlinks_and_oversized_files() {
        let root = TempDir::new().unwrap();
        let target = root.path().join("real.json");
        std::fs::write(&target, "{}").unwrap();

        #[cfg(unix)]
        {
            let link = root.path().join("link.json");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let err = read_external_file(&link).expect_err("symlink should fail");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        }

        let big = root.path().join("big.json");
        let payload = " ".repeat((MAX_OBSIDIAN_JSON_BYTES as usize) + 1);
        std::fs::write(&big, payload).unwrap();
        let err = read_external_file(&big).expect_err("oversized should fail");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }
}
