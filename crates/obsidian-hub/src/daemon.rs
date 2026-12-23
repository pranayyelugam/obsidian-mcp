use std::fmt::Write as _;
use std::io::ErrorKind;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{Args, Subcommand};
use obsidian_core::error::{VaultError, VaultResult};
use serde::Serialize;

use crate::http::generate_random_hex_token;
use crate::identity::{ServerIdentity, default_identity_key_path};
use crate::tls::{default_tls_dir, generate_mtls_bundle};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// CLI arguments for `obsidian-mcp-hub daemon`.
#[derive(Debug, Clone, Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: DaemonCommand,
}

/// Subcommands under `obsidian-mcp-hub daemon`.
#[derive(Debug, Clone, Subcommand)]
pub enum DaemonCommand {
    /// Generate a 256-bit cryptographically random Bearer auth token for HTTP serving.
    Token {
        /// Output token file path (defaults to `~/.config/obsidian-mcp/http-token`, or `~/.obsidian-mcp-token`).
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Overwrite existing token file instead of refusing.
        #[arg(long)]
        force: bool,
        /// Also print the generated secret token to stdout when writing to `--out`.
        #[arg(long)]
        print: bool,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Generate or inspect the persistent Ed25519 server identity keypair (0600).
    Identity {
        /// Output identity key file path (defaults to `~/.config/obsidian-mcp/identity.ed25519`).
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Overwrite existing identity key file instead of loading existing key.
        #[arg(long)]
        force: bool,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Generate a pure-Rust Ed25519 private CA + TLS 1.3 server/client mTLS certificate bundle.
    TlsInit {
        /// Additional DNS hostnames or IP addresses to include in server cert SANs (repeatable).
        #[arg(long = "host", value_name = "HOST")]
        host: Vec<String>,
        /// Output directory for CA, server, and client PEM files (defaults to `~/.config/obsidian-mcp/tls`).
        #[arg(long, value_name = "DIR")]
        out_dir: Option<PathBuf>,
        /// Client certificate Common Name (CN).
        #[arg(long, default_value = "obsidian-client", value_name = "NAME")]
        client_name: String,
        /// Overwrite existing TLS bundle files instead of refusing.
        #[arg(long)]
        force: bool,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Render or install a macOS LaunchAgent (`com.obsidian-mcp-hub.server.plist`) for 24/7 Mac mini hosting.
    Launchd {
        /// Canonical Obsidian vault path to serve.
        #[arg(long, value_name = "PATH")]
        vault: PathBuf,
        /// Loopback listen address for Tailscale Serve / reverse proxy (default: `127.0.0.1:8787`).
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: SocketAddr,
        /// Auth token file path (defaults to `~/.config/obsidian-mcp/http-token`).
        #[arg(long, value_name = "PATH")]
        token_file: Option<PathBuf>,
        /// Allowed external Host header(s) (repeatable, e.g. `mac-mini.tailnet.ts.net`).
        #[arg(long = "allowed-host", value_name = "HOST")]
        allowed_hosts: Vec<String>,
        /// Server binary path (defaults to current executable).
        #[arg(long, value_name = "PATH")]
        binary: Option<String>,
        /// Optional custom local embedding model directory (`--model-dir`).
        #[arg(long, value_name = "DIR")]
        model_dir: Option<PathBuf>,
        /// Write `com.obsidian-mcp-hub.server.plist` into `~/Library/LaunchAgents/` (or `--output-dir-override`).
        #[arg(long)]
        apply: bool,
        /// Override destination directory for LaunchAgent plist (used for testing).
        #[arg(long, value_name = "DIR", hide = true)]
        output_dir_override: Option<PathBuf>,
    },
    /// Render or install a hardened Linux systemd user unit (`obsidian-mcp-hub.service`) for VPC/server hosting.
    Systemd {
        /// Canonical Obsidian vault path to serve.
        #[arg(long, value_name = "PATH")]
        vault: PathBuf,
        /// Listen address (default: `127.0.0.1:8787`).
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: SocketAddr,
        /// Auth token file path (defaults to `~/.config/obsidian-mcp/http-token`).
        #[arg(long, value_name = "PATH")]
        token_file: Option<PathBuf>,
        /// Allowed external Host header(s) (repeatable, e.g. `vault.tailnet.ts.net`).
        #[arg(long = "allowed-host", value_name = "HOST")]
        allowed_hosts: Vec<String>,
        /// Server binary path (defaults to current executable).
        #[arg(long, value_name = "PATH")]
        binary: Option<String>,
        /// Optional custom local embedding model directory (`--model-dir`).
        #[arg(long, value_name = "DIR")]
        model_dir: Option<PathBuf>,
        /// Write `obsidian-mcp-hub.service` into `~/.config/systemd/user/` (or `--output-dir-override`).
        #[arg(long)]
        apply: bool,
        /// Override destination directory for unit file (used for testing).
        #[arg(long, value_name = "DIR", hide = true)]
        output_dir_override: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct TokenCommandOutput {
    token_file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    permissions: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct IdentityCommandOutput {
    identity_key_file: String,
    server_public_key: String,
    server_key_id: String,
    permissions: &'static str,
}

/// Entrypoint for `obsidian-mcp-hub daemon`.
pub fn run_daemon(args: DaemonArgs) -> VaultResult<()> {
    match args.command {
        DaemonCommand::Token {
            out,
            force,
            print,
            json,
        } => run_token(out, force, print, json),
        DaemonCommand::Identity { out, force, json } => run_identity(out, force, json),
        DaemonCommand::TlsInit {
            host,
            out_dir,
            client_name,
            force,
            json,
        } => run_tls_init(&host, out_dir, &client_name, force, json),
        DaemonCommand::Launchd {
            vault,
            bind,
            token_file,
            allowed_hosts,
            binary,
            model_dir,
            apply,
            output_dir_override,
        } => run_launchd(
            &vault,
            bind,
            token_file.as_deref(),
            &allowed_hosts,
            binary.as_deref(),
            model_dir.as_deref(),
            apply,
            output_dir_override.as_deref(),
        ),
        DaemonCommand::Systemd {
            vault,
            bind,
            token_file,
            allowed_hosts,
            binary,
            model_dir,
            apply,
            output_dir_override,
        } => run_systemd(
            &vault,
            bind,
            token_file.as_deref(),
            &allowed_hosts,
            binary.as_deref(),
            model_dir.as_deref(),
            apply,
            output_dir_override.as_deref(),
        ),
    }
}

/// Default location for the persisted HTTP Bearer token (`~/.config/obsidian-mcp/http-token`).
pub fn default_token_file_path() -> VaultResult<PathBuf> {
    if let Some(cfg) = dirs::config_dir() {
        return Ok(cfg.join("obsidian-mcp").join("http-token"));
    }
    let home = dirs::home_dir().ok_or_else(|| {
        VaultError::not_found("Could not determine home/config directory for default HTTP token")
    })?;
    Ok(home.join(".config").join("obsidian-mcp").join("http-token"))
}

fn resolve_binary_path(explicit: Option<&str>) -> String {
    if let Some(s) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    if let Ok(exe) = std::env::current_exe() {
        return exe.to_string_lossy().into_owned();
    }
    "obsidian-mcp-hub".to_string()
}

fn run_token(out: Option<PathBuf>, force: bool, print: bool, json: bool) -> VaultResult<()> {
    let token_path = match out {
        Some(p) => p,
        None => default_token_file_path()?,
    };

    if !force && check_existing_secret_file(&token_path)? {
        return Err(VaultError::validation(format!(
            "Token file '{}' already exists (pass --force to rotate it)",
            token_path.display()
        )));
    }

    let token = generate_random_hex_token("omcp_")?;
    let payload = format!("{token}\n");
    write_secret_atomic(&token_path, payload.as_bytes(), 0o600)?;

    let should_print_secret = print;
    if json {
        let out_dto = TokenCommandOutput {
            token_file: token_path.display().to_string(),
            token: should_print_secret.then(|| token.clone()),
            permissions: "0600",
        };
        let rendered = serde_json::to_string_pretty(&out_dto)
            .map_err(|e| VaultError::internal(format!("Failed to serialize JSON output: {e}")))?;
        println!("{rendered}");
    } else {
        println!(
            "Generated 256-bit HTTP Bearer token at {} (mode 0600)",
            token_path.display()
        );
        if should_print_secret {
            println!("Token: {token}");
        } else {
            println!(
                "Export for remote clients: export OBSIDIAN_MCP_TOKEN=\"$(cat {})\"",
                shell_quote(&token_path.to_string_lossy())
            );
        }
    }
    Ok(())
}

fn run_identity(out: Option<PathBuf>, force: bool, json: bool) -> VaultResult<()> {
    let key_path = match out {
        Some(p) => p,
        None => default_identity_key_path()?,
    };
    let identity = if force {
        ServerIdentity::generate_to_file(&key_path, true)?
    } else {
        ServerIdentity::load_or_create(&key_path)?
    };

    if json {
        let out_dto = IdentityCommandOutput {
            identity_key_file: key_path.display().to_string(),
            server_public_key: identity.public_key_hex,
            server_key_id: identity.key_id,
            permissions: "0600",
        };
        let rendered = serde_json::to_string_pretty(&out_dto)
            .map_err(|e| VaultError::internal(format!("Failed to serialize JSON output: {e}")))?;
        println!("{rendered}");
    } else {
        println!(
            "Ed25519 server identity key: {} (mode 0600)",
            key_path.display()
        );
        println!("server_key_id: {}", identity.key_id);
        println!("server_public_key: {}", identity.public_key_hex);
    }
    Ok(())
}

fn run_tls_init(
    hosts: &[String],
    out_dir: Option<PathBuf>,
    client_name: &str,
    force: bool,
    json: bool,
) -> VaultResult<()> {
    let resolved_dir = match out_dir {
        Some(d) => d,
        None => default_tls_dir()?,
    };
    let bundle = generate_mtls_bundle(&resolved_dir, hosts, client_name, force)?;
    if json {
        let rendered = serde_json::to_string_pretty(&bundle)
            .map_err(|e| VaultError::internal(format!("Failed to serialize JSON output: {e}")))?;
        println!("{rendered}");
    } else {
        println!(
            "Generated TLS 1.3 mTLS bundle in {}",
            resolved_dir.display()
        );
        println!("  ca_cert:     {}", bundle.ca_cert.display());
        println!("  ca_key:      {} (mode 0600)", bundle.ca_key.display());
        println!("  server_cert: {}", bundle.server_cert.display());
        println!("  server_key:  {} (mode 0600)", bundle.server_key.display());
        println!("  client_cert: {}", bundle.client_cert.display());
        println!("  client_key:  {} (mode 0600)", bundle.client_key.display());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_launchd(
    vault: &Path,
    bind: SocketAddr,
    token_file: Option<&Path>,
    allowed_hosts: &[String],
    binary: Option<&str>,
    model_dir: Option<&Path>,
    apply: bool,
    output_dir_override: Option<&Path>,
) -> VaultResult<()> {
    let bin_path = resolve_binary_path(binary);
    let resolved_token = match token_file {
        Some(p) => p.to_path_buf(),
        None => default_token_file_path()?,
    };
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    let log_dir = home.join("Library").join("Logs");
    let plist = render_launchd_plist(
        &bin_path,
        vault,
        bind,
        &resolved_token,
        allowed_hosts,
        model_dir,
        &log_dir,
    );

    if apply {
        let dest_dir = match output_dir_override {
            Some(d) => d.to_path_buf(),
            None => home.join("Library").join("LaunchAgents"),
        };
        let dest_path = dest_dir.join("com.obsidian-mcp-hub.server.plist");
        write_secret_atomic(&dest_path, plist.as_bytes(), 0o644)?;
        println!("Wrote macOS LaunchAgent plist to {}", dest_path.display());
        println!("Next steps on your Mac mini:");
        println!("  1. Create token (if not created): obsidian-mcp-hub daemon token");
        println!(
            "  2. Load service: launchctl bootstrap gui/$(id -u) {}",
            shell_quote(&dest_path.to_string_lossy())
        );
        println!("  3. Expose over private HTTPS via Tailscale:");
        println!("     tailscale serve --bg http://{bind}");
    } else {
        print!("{plist}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_systemd(
    vault: &Path,
    bind: SocketAddr,
    token_file: Option<&Path>,
    allowed_hosts: &[String],
    binary: Option<&str>,
    model_dir: Option<&Path>,
    apply: bool,
    output_dir_override: Option<&Path>,
) -> VaultResult<()> {
    let bin_path = resolve_binary_path(binary);
    let resolved_token = match token_file {
        Some(p) => p.to_path_buf(),
        None => default_token_file_path()?,
    };
    let unit = render_systemd_unit(
        &bin_path,
        vault,
        bind,
        &resolved_token,
        allowed_hosts,
        model_dir,
    );

    if apply {
        let dest_dir = match output_dir_override {
            Some(d) => d.to_path_buf(),
            None => {
                let home = dirs::home_dir().ok_or_else(|| {
                    VaultError::not_found("Could not determine home directory for systemd unit")
                })?;
                home.join(".config").join("systemd").join("user")
            }
        };
        let dest_path = dest_dir.join("obsidian-mcp-hub.service");
        write_secret_atomic(&dest_path, unit.as_bytes(), 0o644)?;
        println!("Wrote systemd user unit to {}", dest_path.display());
        println!("Next steps:");
        println!("  1. Create token (if not created): obsidian-mcp-hub daemon token");
        println!("  2. Enable & start: systemctl --user enable --now obsidian-mcp-hub.service");
    } else {
        print!("{unit}");
    }
    Ok(())
}

fn build_server_args(
    vault: &Path,
    bind: SocketAddr,
    token_file: &Path,
    allowed_hosts: &[String],
    model_dir: Option<&Path>,
) -> Vec<String> {
    let mut args = vec![
        "serve".to_string(),
        "--vault".to_string(),
        vault.to_string_lossy().into_owned(),
        "--http".to_string(),
        bind.to_string(),
        "--auth-token-file".to_string(),
        token_file.to_string_lossy().into_owned(),
    ];
    if !bind.ip().is_loopback() {
        args.push("--allow-non-loopback".to_string());
    }
    for host in allowed_hosts {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            args.push("--allowed-host".to_string());
            args.push(trimmed.to_string());
        }
    }
    if let Some(dir) = model_dir {
        args.push("--model-dir".to_string());
        args.push(dir.to_string_lossy().into_owned());
    }
    args
}

/// Render a macOS `launchd` XML plist for `obsidian-mcp-hub serve --http ...`.
#[must_use]
pub fn render_launchd_plist(
    binary: &str,
    vault: &Path,
    bind: SocketAddr,
    token_file: &Path,
    allowed_hosts: &[String],
    model_dir: Option<&Path>,
    log_dir: &Path,
) -> String {
    let args = build_server_args(vault, bind, token_file, allowed_hosts, model_dir);
    let mut prog_args = String::new();
    let _ = writeln!(prog_args, "    <string>{}</string>", xml_escape(binary));
    for arg in args {
        let _ = writeln!(prog_args, "    <string>{}</string>", xml_escape(&arg));
    }

    let out_log = log_dir.join("obsidian-mcp-hub.out.log");
    let err_log = log_dir.join("obsidian-mcp-hub.err.log");

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.obsidian-mcp-hub.server</string>
  <key>ProgramArguments</key>
  <array>
{prog_args}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>Umask</key>
  <integer>63</integer>
  <key>ProcessType</key>
  <string>Background</string>
  <key>SoftResourceLimits</key>
  <dict>
    <key>NumberOfFiles</key>
    <integer>4096</integer>
  </dict>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml_escape(&out_log.to_string_lossy()),
        xml_escape(&err_log.to_string_lossy())
    )
}

/// Render a security-hardened Linux `systemd --user` service unit.
#[must_use]
pub fn render_systemd_unit(
    binary: &str,
    vault: &Path,
    bind: SocketAddr,
    token_file: &Path,
    allowed_hosts: &[String],
    model_dir: Option<&Path>,
) -> String {
    let args = build_server_args(vault, bind, token_file, allowed_hosts, model_dir);
    let mut cmd_parts = vec![systemd_quote(binary)];
    for arg in args {
        cmd_parts.push(systemd_quote(&arg));
    }
    let exec_start = cmd_parts.join(" ");
    let vault_rw = systemd_quote(&vault.to_string_lossy());

    format!(
        r#"[Unit]
Description=obsidian-mcp-hub Streamable HTTP MCP Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart={exec_start}
Restart=on-failure
RestartSec=3s
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectControlGroups=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectKernelLogs=true
ProtectClock=true
ProtectHostname=true
ProtectProc=invisible
ProcSubset=pid
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=true
RestrictRealtime=true
RestrictSUIDSGID=true
LockPersonality=true
MemoryDenyWriteExecute=true
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources @mount @reboot @swap @raw-io @module @debug
CapabilityBoundingSet=
AmbientCapabilities=
UMask=0077
LimitNOFILE=4096
TasksMax=128
MemoryMax=1G
ReadWritePaths={vault_rw}

[Install]
WantedBy=default.target
"#
    )
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':'))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn systemd_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':'))
    {
        return s.to_string();
    }
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn check_existing_secret_file(path: &Path) -> VaultResult<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing symlinked secret path: {}",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(VaultError::internal(format!(
            "Failed inspecting {}: {err}",
            path.display()
        ))),
    }
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn read_file_checked(
    path: &Path,
    label: &str,
    max_bytes: u64,
    require_0600: bool,
) -> VaultResult<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).map_err(|err| {
        VaultError::not_found(format!(
            "Failed to inspect {label} '{}': {err}",
            path.display()
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(VaultError::policy_denied(format!(
            "Refusing non-regular or symlinked {label} '{}'",
            path.display()
        )));
    }
    #[cfg(unix)]
    if require_0600 {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if (mode & 0o077) != 0 {
            return Err(VaultError::policy_denied(format!(
                "{label} '{}' has insecure permissions {mode:04o}; expected 0600 or stricter",
                path.display()
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = require_0600;
    if meta.len() > max_bytes {
        return Err(VaultError::limit_exceeded(format!(
            "{label} '{}' exceeds {max_bytes} byte limit",
            path.display()
        )));
    }
    std::fs::read(path).map_err(|err| {
        VaultError::internal(format!(
            "Failed to read {label} '{}': {err}",
            path.display()
        ))
    })
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn write_secret_atomic(target_path: &Path, bytes: &[u8], mode: u32) -> VaultResult<()> {
    let parent = target_path.parent().ok_or_else(|| {
        VaultError::validation(format!(
            "Target path has no parent directory: {}",
            target_path.display()
        ))
    })?;
    if !parent.as_os_str().is_empty() {
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(VaultError::policy_denied(format!(
                "Refusing to write inside symlinked directory: {}",
                parent.display()
            )));
        }
        std::fs::create_dir_all(parent).map_err(|e| {
            VaultError::internal(format!("Failed creating {}: {e}", parent.display()))
        })?;
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(VaultError::policy_denied(format!(
                "Refusing to write inside symlinked directory: {}",
                parent.display()
            )));
        }
    }

    if let Ok(meta) = std::fs::symlink_metadata(target_path)
        && meta.file_type().is_symlink()
    {
        return Err(VaultError::policy_denied(format!(
            "Refusing to overwrite symlinked file: {}",
            target_path.display()
        )));
    }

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
            opts.mode(mode);
        }

        match opts.open(&tmp_path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(VaultError::internal(format!(
                        "Failed writing temporary file {}: {e}",
                        tmp_path.display()
                    )));
                }
                drop(file);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(mode));
                }
                std::fs::rename(&tmp_path, target_path).map_err(|e| {
                    let _ = std::fs::remove_file(&tmp_path);
                    VaultError::internal(format!(
                        "Failed committing file {}: {e}",
                        target_path.display()
                    ))
                })?;
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(VaultError::internal(format!(
                    "Failed creating temporary file in {}: {e}",
                    parent.display()
                )));
            }
        }
    }

    Err(VaultError::internal(
        "Exhausted temporary file attempts writing daemon artifact",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_contains_cis_hardening_directives() {
        let unit = render_systemd_unit(
            "/usr/local/bin/obsidian-mcp-hub",
            Path::new("/var/lib/obsidian/vault"),
            "127.0.0.1:8787".parse().unwrap(),
            Path::new("/etc/obsidian-mcp/http-token"),
            &["vault.tail.ts.net".to_string()],
            None,
        );
        for directive in [
            "NoNewPrivileges=true",
            "PrivateTmp=true",
            "PrivateDevices=true",
            "ProtectSystem=strict",
            "ProtectControlGroups=true",
            "ProtectKernelTunables=true",
            "ProtectKernelModules=true",
            "ProtectKernelLogs=true",
            "ProtectClock=true",
            "ProtectHostname=true",
            "ProtectProc=invisible",
            "ProcSubset=pid",
            "RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX",
            "RestrictNamespaces=true",
            "RestrictRealtime=true",
            "RestrictSUIDSGID=true",
            "LockPersonality=true",
            "MemoryDenyWriteExecute=true",
            "SystemCallArchitectures=native",
            "SystemCallFilter=@system-service",
            "SystemCallFilter=~@privileged @resources @mount @reboot @swap @raw-io @module @debug",
            "CapabilityBoundingSet=",
            "AmbientCapabilities=",
            "UMask=0077",
            "LimitNOFILE=4096",
            "TasksMax=128",
            "MemoryMax=1G",
            "ReadWritePaths=/var/lib/obsidian/vault",
        ] {
            assert!(
                unit.contains(directive),
                "missing systemd hardening directive `{directive}` in:\n{unit}"
            );
        }
    }

    #[test]
    fn launchd_plist_contains_hardened_keys() {
        let plist = render_launchd_plist(
            "/usr/local/bin/obsidian-mcp-hub",
            Path::new("/Users/test/Vault"),
            "127.0.0.1:8787".parse().unwrap(),
            Path::new("/Users/test/.config/obsidian-mcp/http-token"),
            &["mac-mini.tail.ts.net".to_string()],
            None,
            Path::new("/Users/test/Library/Logs"),
        );
        for expected in [
            "<key>Umask</key>",
            "<integer>63</integer>",
            "<key>ProcessType</key>",
            "<string>Background</string>",
            "<key>SoftResourceLimits</key>",
            "<key>NumberOfFiles</key>",
            "<integer>4096</integer>",
        ] {
            assert!(
                plist.contains(expected),
                "missing launchd hardening directive `{expected}` in:\n{plist}"
            );
        }
    }
}
