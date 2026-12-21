use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::config::discover_vaults;
use crate::error::{VaultError, VaultResult};

const MAX_PLUGIN_ASSET_BYTES: usize = 10 * 1024 * 1024;
const MAX_SMALL_JSON_BYTES: usize = 1024 * 1024;
const PLUGIN_ID: &str = "obsidian-mcp";
const PLUGIN_ASSETS: [&str; 3] = ["manifest.json", "main.js", "styles.css"];

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// CLI arguments for `obsidian-mcp plugin`.
#[derive(Debug, Clone, Args)]
pub struct PluginArgs {
    #[command(subcommand)]
    pub command: PluginCommand,
}

/// Subcommands under `obsidian-mcp plugin`.
#[derive(Debug, Clone, Subcommand)]
pub enum PluginCommand {
    /// Install the native Obsidian Companion Plugin into `<vault>/.obsidian/plugins/obsidian-mcp/`.
    Install {
        /// Target Obsidian vault path (defaults to active vault in obsidian.json).
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        /// Directory containing built plugin assets (`manifest.json`, `main.js`, `styles.css`).
        #[arg(long, value_name = "DIR")]
        plugin_dir: Option<PathBuf>,
        /// Path to `obsidian-mcp` binary written into `data.json` on first install (or with `--force`).
        #[arg(long, value_name = "PATH")]
        binary: Option<String>,
        /// Also add `"obsidian-mcp"` to `<vault>/.obsidian/community-plugins.json`.
        #[arg(long)]
        enable: bool,
        /// Overwrite existing `data.json` settings as well as plugin bundle assets.
        #[arg(long)]
        force: bool,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Inspect installed plugin status inside an Obsidian vault.
    Status {
        /// Target Obsidian vault path (defaults to active vault in obsidian.json).
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
}

/// Summary returned by `obsidian-mcp plugin install --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginInstallOutput {
    pub plugin_id: String,
    pub version: String,
    pub vault_name: String,
    pub vault_path: String,
    pub source_dir: String,
    pub install_dir: String,
    pub files_written: Vec<String>,
    pub data_json_written: bool,
    pub enabled: bool,
}

/// Summary returned by `obsidian-mcp plugin status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginStatusOutput {
    pub plugin_id: String,
    pub vault_name: String,
    pub vault_path: String,
    pub install_dir: String,
    pub installed: bool,
    pub enabled: bool,
    pub version: Option<String>,
    pub missing_files: Vec<String>,
    pub configured_binary_path: Option<String>,
}

/// Format and print [`PluginInstallOutput`] as JSON or human-readable summary.
pub fn print_plugin_install_output(out: &PluginInstallOutput, json: bool) -> VaultResult<()> {
    if json {
        println!("{}", serialize_pretty_json(out)?);
    } else {
        println!(
            "Installed Obsidian plugin '{}' v{} into {}",
            out.plugin_id, out.version, out.install_dir
        );
        println!("  Source: {}", out.source_dir);
        println!("  Files:  {}", out.files_written.join(", "));
        if out.data_json_written {
            println!("  Config: wrote data.json");
        } else {
            println!("  Config: preserved existing data.json (use --force to overwrite)");
        }
        if out.enabled {
            println!("  Status: enabled in .obsidian/community-plugins.json");
        } else {
            println!(
                "  Status: enable 'Obsidian MCP Workspace' in Obsidian Settings -> Community plugins (or pass --enable)"
            );
        }
    }
    Ok(())
}

/// Entrypoint for `obsidian-mcp plugin`.
pub fn run_plugin(args: PluginArgs) -> VaultResult<()> {
    match args.command {
        PluginCommand::Install {
            vault,
            plugin_dir,
            binary,
            enable,
            force,
            json,
        } => {
            let out = install_plugin(
                vault.as_deref(),
                plugin_dir.as_deref(),
                binary.as_deref(),
                None,
                enable,
                force,
            )?;
            print_plugin_install_output(&out, json)
        }
        PluginCommand::Status { vault, json } => {
            let out = plugin_status(vault.as_deref())?;
            if json {
                println!("{}", serialize_pretty_json(&out)?);
            } else {
                println!(
                    "Plugin '{}' in vault '{}' ({})",
                    out.plugin_id, out.vault_name, out.vault_path
                );
                println!("  Install dir: {}", out.install_dir);
                println!("  Installed:   {}", out.installed);
                println!("  Enabled:     {}", out.enabled);
                println!(
                    "  Version:     {}",
                    out.version.as_deref().unwrap_or("<none>")
                );
                if !out.missing_files.is_empty() {
                    println!("  Missing:     {}", out.missing_files.join(", "));
                }
                if let Some(bin) = out.configured_binary_path.as_deref() {
                    println!("  Binary path: {bin}");
                }
            }
            Ok(())
        }
    }
}

fn resolve_target_vault(vault_arg: Option<&Path>) -> VaultResult<(String, PathBuf)> {
    let cli_vaults: Vec<PathBuf> = vault_arg.into_iter().map(Path::to_path_buf).collect();
    let env_vault = std::env::var("OBSIDIAN_VAULT_PATH").ok();
    let descriptors = discover_vaults(&cli_vaults, env_vault.as_deref(), false, None)?;
    let desc = descriptors
        .into_iter()
        .next()
        .ok_or_else(|| VaultError::not_found("No Obsidian vault resolved"))?;
    Ok((desc.name, desc.path))
}

#[allow(clippy::disallowed_methods)]
fn is_valid_plugin_source_dir(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    PLUGIN_ASSETS.iter().all(|name| {
        std::fs::symlink_metadata(dir.join(name))
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
    })
}

fn resolve_plugin_source_dir(override_dir: Option<&Path>) -> VaultResult<PathBuf> {
    if let Some(dir) = override_dir {
        if is_valid_plugin_source_dir(dir) {
            return Ok(dir.to_path_buf());
        }
        return Err(VaultError::not_found(format!(
            "Plugin asset directory '{}' must be a non-symlink directory containing {}",
            dir.display(),
            PLUGIN_ASSETS.join(", ")
        )));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("obsidian-plugin"));
        if let Some(p1) = exe_dir.parent() {
            candidates.push(p1.join("obsidian-plugin"));
            if let Some(p2) = p1.parent() {
                candidates.push(p2.join("obsidian-plugin"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("obsidian-plugin"));
    }

    for cand in candidates {
        if is_valid_plugin_source_dir(&cand) {
            return Ok(cand);
        }
    }

    Err(VaultError::not_found(
        "Could not locate built 'obsidian-plugin' directory (expected manifest.json, main.js, styles.css). Pass --plugin-dir <DIR> or run 'bun run build' inside obsidian-plugin/.",
    ))
}

fn resolve_default_binary_string(binary_override: Option<&str>) -> String {
    if let Some(explicit) = binary_override
        && !explicit.trim().is_empty()
    {
        return explicit.trim().to_string();
    }
    if let Ok(exe) = std::env::current_exe() {
        return exe.to_string_lossy().into_owned();
    }
    "obsidian-mcp".to_string()
}

/// Install plugin assets into `<vault>/.obsidian/plugins/obsidian-mcp/`.
pub fn install_plugin(
    vault_arg: Option<&Path>,
    plugin_dir_override: Option<&Path>,
    binary_override: Option<&str>,
    remote_url_override: Option<&str>,
    enable: bool,
    force: bool,
) -> VaultResult<PluginInstallOutput> {
    let (vault_name, vault_path) = resolve_target_vault(vault_arg)?;
    let source_dir = resolve_plugin_source_dir(plugin_dir_override)?;

    let mut asset_bytes: Vec<(&'static str, Vec<u8>)> = Vec::with_capacity(PLUGIN_ASSETS.len());
    for name in PLUGIN_ASSETS {
        let bytes = read_bounded_regular_file(&source_dir.join(name), MAX_PLUGIN_ASSET_BYTES)?;
        asset_bytes.push((name, bytes));
    }

    let manifest_val: Value = serde_json::from_slice(&asset_bytes[0].1)
        .map_err(|err| VaultError::validation(format!("Invalid plugin manifest.json: {err}")))?;
    let version = manifest_val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.2.0")
        .to_string();

    let obsidian_dir = vault_path.join(".obsidian");
    let plugins_dir = obsidian_dir.join("plugins");
    let install_dir = plugins_dir.join(PLUGIN_ID);

    ensure_non_symlink_dir(&obsidian_dir)?;
    ensure_non_symlink_dir(&plugins_dir)?;
    ensure_non_symlink_dir(&install_dir)?;

    let mut files_written = Vec::with_capacity(PLUGIN_ASSETS.len());
    for (name, bytes) in asset_bytes {
        let dst = install_dir.join(name);
        write_file_atomic(&dst, &bytes)?;
        files_written.push(name.to_string());
    }

    let data_path = install_dir.join("data.json");
    let data_exists = check_non_symlink_file_exists(&data_path)?;
    let data_json_written = if force || !data_exists {
        let trimmed_remote = remote_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        let mode = if trimmed_remote.is_empty() {
            "local"
        } else {
            "remote"
        };
        let mut map = Map::new();
        map.insert(
            "connectionMode".to_string(),
            Value::String(mode.to_string()),
        );
        map.insert(
            "remoteUrl".to_string(),
            Value::String(trimmed_remote.to_string()),
        );
        map.insert("remoteToken".to_string(), Value::String(String::new()));
        map.insert(
            "binaryPath".to_string(),
            Value::String(resolve_default_binary_string(binary_override)),
        );
        map.insert("autoSyncProjections".to_string(), Value::Bool(true));
        map.insert("showReminderToasts".to_string(), Value::Bool(true));
        map.insert("refreshOnExternalChange".to_string(), Value::Bool(true));
        map.insert("modelDir".to_string(), Value::String(String::new()));
        let mut serialized = serialize_pretty_json(&Value::Object(map))?;
        serialized.push('\n');
        write_file_atomic(&data_path, serialized.as_bytes())?;
        true
    } else {
        false
    };

    let community_path = obsidian_dir.join("community-plugins.json");
    let enabled = if enable {
        enable_in_community_plugins(&community_path, PLUGIN_ID)?;
        true
    } else {
        is_enabled_in_community_plugins(&community_path, PLUGIN_ID)?
    };

    Ok(PluginInstallOutput {
        plugin_id: PLUGIN_ID.to_string(),
        version,
        vault_name,
        vault_path: vault_path.display().to_string(),
        source_dir: source_dir.display().to_string(),
        install_dir: install_dir.display().to_string(),
        files_written,
        data_json_written,
        enabled,
    })
}

/// Inspect installed plugin state inside `<vault>/.obsidian/plugins/obsidian-mcp/`.
pub fn plugin_status(vault_arg: Option<&Path>) -> VaultResult<PluginStatusOutput> {
    let (vault_name, vault_path) = resolve_target_vault(vault_arg)?;
    let obsidian_dir = vault_path.join(".obsidian");
    let install_dir = obsidian_dir.join("plugins").join(PLUGIN_ID);

    let mut missing_files = Vec::new();
    for name in PLUGIN_ASSETS {
        if !check_non_symlink_file_exists(&install_dir.join(name)).unwrap_or(false) {
            missing_files.push(name.to_string());
        }
    }

    let installed = missing_files.is_empty();
    let version = if let Ok(bytes) =
        read_bounded_regular_file(&install_dir.join("manifest.json"), MAX_SMALL_JSON_BYTES)
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
    {
        val.get("version")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };

    let configured_binary_path = if let Ok(bytes) =
        read_bounded_regular_file(&install_dir.join("data.json"), MAX_SMALL_JSON_BYTES)
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
    {
        val.get("binaryPath")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };

    let community_path = obsidian_dir.join("community-plugins.json");
    let enabled = is_enabled_in_community_plugins(&community_path, PLUGIN_ID)?;

    Ok(PluginStatusOutput {
        plugin_id: PLUGIN_ID.to_string(),
        vault_name,
        vault_path: vault_path.display().to_string(),
        install_dir: install_dir.display().to_string(),
        installed,
        enabled,
        version,
        missing_files,
        configured_binary_path,
    })
}

fn enable_in_community_plugins(path: &Path, plugin_id: &str) -> VaultResult<()> {
    let mut entries: Vec<String> = match read_optional_utf8_file(path, MAX_SMALL_JSON_BYTES)? {
        Some(raw) if !raw.trim().is_empty() => {
            let val: Value = serde_json::from_str(&raw).map_err(|err| {
                VaultError::validation(format!(
                    "Existing '{}' is not valid JSON: {err}",
                    path.display()
                ))
            })?;
            let arr = val.as_array().ok_or_else(|| {
                VaultError::validation(format!(
                    "Existing '{}' must be a JSON array of plugin IDs",
                    path.display()
                ))
            })?;
            arr.iter()
                .map(|v| {
                    v.as_str().map(str::to_string).ok_or_else(|| {
                        VaultError::validation(format!(
                            "Existing '{}' contains a non-string plugin entry",
                            path.display()
                        ))
                    })
                })
                .collect::<VaultResult<Vec<String>>>()?
        }
        _ => Vec::new(),
    };

    if !entries.iter().any(|id| id == plugin_id) {
        entries.push(plugin_id.to_string());
    }

    let mut out = serialize_pretty_json(&entries)?;
    out.push('\n');
    write_file_atomic(path, out.as_bytes())
}

fn serialize_pretty_json<T: Serialize>(value: &T) -> VaultResult<String> {
    serde_json::to_string_pretty(value)
        .map_err(|err| VaultError::internal(format!("Failed to serialize JSON output: {err}")))
}

fn is_enabled_in_community_plugins(path: &Path, plugin_id: &str) -> VaultResult<bool> {
    let Some(raw) = read_optional_utf8_file(path, MAX_SMALL_JSON_BYTES)? else {
        return Ok(false);
    };
    if raw.trim().is_empty() {
        return Ok(false);
    }
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    Ok(arr.iter().any(|v| v.as_str() == Some(plugin_id)))
}

#[allow(clippy::disallowed_methods)]
fn ensure_non_symlink_dir(dir: &Path) -> VaultResult<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing to traverse symlinked directory: {}",
                    dir.display()
                )));
            }
            if !meta.is_dir() {
                return Err(VaultError::validation(format!(
                    "Expected directory at {}",
                    dir.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            std::fs::create_dir_all(dir).map_err(|e| {
                VaultError::internal(format!("Failed to create directory {}: {e}", dir.display()))
            })?;
            let meta = std::fs::symlink_metadata(dir).map_err(|e| {
                VaultError::internal(format!("Failed to verify directory {}: {e}", dir.display()))
            })?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing symlinked directory: {}",
                    dir.display()
                )));
            }
            Ok(())
        }
        Err(err) => Err(VaultError::internal(format!(
            "Failed to inspect directory {}: {err}",
            dir.display()
        ))),
    }
}

#[allow(clippy::disallowed_methods)]
fn check_non_symlink_file_exists(path: &Path) -> VaultResult<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing symlinked file: {}",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(VaultError::validation(format!(
                    "Expected regular file at {}",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(VaultError::internal(format!(
            "Failed to inspect {}: {err}",
            path.display()
        ))),
    }
}

#[allow(clippy::disallowed_methods)]
fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> VaultResult<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            VaultError::not_found(format!("File not found: {}", path.display()))
        } else {
            VaultError::internal(format!("Failed to inspect {}: {err}", path.display()))
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(VaultError::policy_denied(format!(
            "Refusing to read symlinked file: {}",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(VaultError::validation(format!(
            "Path is not a regular file: {}",
            path.display()
        )));
    }
    if meta.len() > max_bytes as u64 {
        return Err(VaultError::limit_exceeded(format!(
            "File {} exceeds maximum allowed size of {max_bytes} bytes",
            path.display()
        )));
    }

    let file = std::fs::File::open(path)
        .map_err(|err| VaultError::internal(format!("Failed to open {}: {err}", path.display())))?;
    let mut bounded = file.take(max_bytes as u64 + 1);
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    bounded
        .read_to_end(&mut buf)
        .map_err(|err| VaultError::internal(format!("Failed to read {}: {err}", path.display())))?;
    if buf.len() > max_bytes {
        return Err(VaultError::limit_exceeded(format!(
            "File {} exceeds maximum allowed size of {max_bytes} bytes",
            path.display()
        )));
    }
    Ok(buf)
}

#[allow(clippy::disallowed_methods)]
fn read_optional_utf8_file(path: &Path, max_bytes: usize) -> VaultResult<Option<String>> {
    if !check_non_symlink_file_exists(path)? {
        return Ok(None);
    }
    let bytes = read_bounded_regular_file(path, max_bytes)?;
    let content = String::from_utf8(bytes).map_err(|err| {
        VaultError::validation(format!("File {} is not valid UTF-8: {err}", path.display()))
    })?;
    Ok(Some(content))
}

#[allow(clippy::disallowed_methods)]
fn write_file_atomic(target_path: &Path, bytes: &[u8]) -> VaultResult<()> {
    let parent = target_path.parent().ok_or_else(|| {
        VaultError::validation(format!(
            "Target path has no parent directory: {}",
            target_path.display()
        ))
    })?;
    ensure_non_symlink_dir(parent)?;

    let existing_perms = match std::fs::symlink_metadata(target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing to overwrite symlinked file: {}",
                    target_path.display()
                )));
            }
            Some(meta.permissions())
        }
        Err(_) => None,
    };

    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".obsidian-mcp-tmp-{pid}-{seq}");
        let tmp_path = parent.join(tmp_name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o644);
        }

        match opts.open(&tmp_path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(VaultError::internal(format!(
                        "Failed to write temporary file {}: {e}",
                        tmp_path.display()
                    )));
                }
                if let Some(perms) = existing_perms
                    && let Err(e) = file.set_permissions(perms)
                {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(VaultError::internal(format!(
                        "Failed to preserve permissions on {}: {e}",
                        target_path.display()
                    )));
                }
                drop(file);
                std::fs::rename(&tmp_path, target_path).map_err(|e| {
                    let _ = std::fs::remove_file(&tmp_path);
                    VaultError::internal(format!(
                        "Failed to commit file {}: {e}",
                        target_path.display()
                    ))
                })?;
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(VaultError::internal(format!(
                    "Failed to create temporary file in {}: {e}",
                    parent.display()
                )));
            }
        }
    }

    Err(VaultError::internal(
        "Exhausted attempts to create temporary plugin file",
    ))
}
