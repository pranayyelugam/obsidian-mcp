#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use obsidian_core::config::discover_vaults;
use obsidian_core::error::{VaultError, VaultResult};
use obsidian_core::index::VaultEngine;
use obsidian_hub::daemon::{DaemonArgs, run_daemon};
use obsidian_hub::http::{HttpServerConfig, generate_random_hex_token, serve_http};
use obsidian_hub::identity::{ServerIdentity, default_identity_key_path};
use obsidian_hub::tls::TlsServerFiles;
use obsidian_mcp::cli::init::{Harness, InitOptions, run_init_with_options};
use obsidian_mcp::cli::model::resolve_local_embedder;
use obsidian_mcp::cli::plugin::{install_plugin, print_plugin_install_output};
use obsidian_mcp::mcp::ObsidianServer;

#[derive(Debug, Parser)]
#[command(
    name = "obsidian-mcp-hub",
    version,
    about = "Remote Streamable HTTP MCP 2025-11-25 hub and daemon manager for obsidian-mcp"
)]
struct Cli {
    #[command(flatten)]
    serve: HubServeArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Args, Clone)]
struct HubServeArgs {
    /// Vault directory path (repeatable for multi-vault). Defaults to active vault in obsidian.json.
    #[arg(long = "vault", value_name = "PATH")]
    vaults: Vec<PathBuf>,

    /// Expose all valid vaults discovered in obsidian.json.
    #[arg(long)]
    all_vaults: bool,

    /// Enforce read-only mode (write tools are omitted from tools/list and rejected).
    #[arg(long)]
    read_only: bool,

    /// Allow permanent file deletion when confirm_path matches path (default: soft-delete to .trash/).
    #[arg(long)]
    allow_permanent_delete: bool,

    /// Disable out-of-vault index caching.
    #[arg(long)]
    no_cache: bool,

    /// Disable automatic Markdown projection writes to Spaces/ when store state changes.
    #[arg(long)]
    no_projections: bool,

    /// Custom directory containing downloaded local model files (model.safetensors, tokenizer.json, config.json).
    #[arg(long, value_name = "DIR")]
    model_dir: Option<PathBuf>,

    /// Listen address for Streamable HTTP MCP 2025-11-25 (default: `127.0.0.1:8787`).
    #[arg(long, default_value = "127.0.0.1:8787", value_name = "ADDR")]
    http: SocketAddr,

    /// Path to 0600 file containing Bearer auth token for `--http` (min 32 chars).
    #[arg(long, value_name = "PATH")]
    auth_token_file: Option<PathBuf>,

    /// Generate a CSPRNG 256-bit Bearer token for `--http` and print it once to stderr.
    #[arg(long)]
    ephemeral_token: bool,

    /// Allow `--http` to bind to a non-loopback address (otherwise refused).
    #[arg(long)]
    allow_non_loopback: bool,

    /// Additional allowed Host header values for `--http` DNS-rebinding protection (repeatable).
    #[arg(long = "allowed-host", value_name = "HOST")]
    allowed_hosts: Vec<String>,

    /// Additional allowed Origin header values for `--http` CORS checks (repeatable).
    #[arg(long = "allowed-origin", value_name = "ORIGIN")]
    allowed_origins: Vec<String>,

    /// Background vault polling interval in ms for `--http` live re-indexing (0 disables).
    #[arg(long, default_value_t = 2000, value_name = "MS")]
    watch_interval_ms: u64,

    /// Maximum concurrent Streamable HTTP sessions.
    #[arg(long, default_value_t = 32, value_name = "N")]
    max_sessions: usize,

    /// Path to 0600 PKCS#8 Ed25519 server identity key (defaults to `~/.config/obsidian-mcp/identity.ed25519`).
    #[arg(long, value_name = "PATH")]
    identity_key_file: Option<PathBuf>,

    /// Require `X-Obsidian-Client-Nonce` + `X-Obsidian-Client-Timestamp` anti-replay headers on `/mcp`.
    #[arg(long)]
    require_client_nonce: bool,

    /// Path to PEM TLS 1.3 server certificate chain (`--tls-key` is also required).
    #[arg(long, value_name = "PATH")]
    tls_cert: Option<PathBuf>,

    /// Path to `0600` PEM TLS 1.3 server private key (`--tls-cert` is also required).
    #[arg(long, value_name = "PATH")]
    tls_key: Option<PathBuf>,

    /// Path to PEM client CA certificate(s) to enforce mTLS (`--tls-cert` and `--tls-key` required).
    #[arg(long, value_name = "PATH")]
    tls_client_ca: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
struct HubInitArgs {
    /// Target MCP client harness (or `all` to generate/apply for every harness).
    #[arg(value_enum)]
    harness: Harness,

    /// Remote Streamable HTTP MCP URL (e.g. `https://mac-mini.tailnet.ts.net/mcp`).
    #[arg(long, value_name = "URL")]
    url: String,

    /// Environment variable name holding the Bearer token.
    #[arg(long, default_value = "OBSIDIAN_MCP_TOKEN", value_name = "VAR")]
    token_env: String,

    /// Allow non-loopback `http://` URLs with `--url` (default requires `https://` or localhost).
    #[arg(long)]
    allow_insecure_http: bool,

    /// Use project-local configuration path where supported by the target harness.
    #[arg(long)]
    project: bool,

    /// Write/merge the configuration into the target harness config file on disk (default is dry-run stdout).
    #[arg(long)]
    apply: bool,

    /// Override base directory for harness config paths (used for isolated testing).
    #[arg(long, value_name = "DIR", hide = true)]
    config_dir_override: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
struct HubPluginArgs {
    #[command(subcommand)]
    command: HubPluginCommand,
}

#[derive(Debug, Clone, Subcommand)]
enum HubPluginCommand {
    /// Install the native Obsidian Companion Plugin pre-configured for a remote hub URL.
    Install {
        /// Target Obsidian vault path (defaults to active vault in obsidian.json).
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        /// Directory containing built plugin assets (`manifest.json`, `main.js`, `styles.css`).
        #[arg(long, value_name = "DIR")]
        plugin_dir: Option<PathBuf>,
        /// Pre-configure Remote HTTP MCP URL in `data.json` (`connectionMode: "remote"`).
        #[arg(long, value_name = "URL")]
        remote_url: String,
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
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the Streamable HTTP MCP hub server.
    Serve(HubServeArgs),
    /// Generate HTTP Bearer tokens and launchd / systemd service definitions.
    Daemon(DaemonArgs),
    /// Generate or apply remote HTTP MCP client configuration for supported harnesses.
    Init(HubInitArgs),
    /// Install the native Obsidian Companion Plugin pre-configured for remote mode.
    Plugin(HubPluginArgs),
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let result: Result<(), Box<dyn std::error::Error>> = match cli.command {
        Some(Command::Serve(serve_args)) => run_serve(serve_args).await,
        None => run_serve(cli.serve).await,
        Some(Command::Daemon(daemon_args)) => run_daemon(daemon_args).map_err(Into::into),
        Some(Command::Init(init_args)) => run_hub_init(init_args).map_err(Into::into),
        Some(Command::Plugin(plugin_args)) => run_hub_plugin(plugin_args).map_err(Into::into),
    };

    if let Err(err) = result {
        eprintln!("obsidian-mcp-hub fatal error: {err}");
        std::process::exit(1);
    }
}

#[allow(clippy::disallowed_methods)]
fn load_http_auth_token(args: &HubServeArgs) -> VaultResult<String> {
    if let Some(path) = args.auth_token_file.as_deref() {
        let meta = std::fs::symlink_metadata(path).map_err(|err| {
            VaultError::not_found(format!(
                "Failed to inspect auth token file '{}': {err}",
                path.display()
            ))
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(VaultError::policy_denied(format!(
                "Refusing non-regular or symlinked auth token file '{}'",
                path.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() & 0o777;
            if (mode & 0o077) != 0 {
                return Err(VaultError::policy_denied(format!(
                    "Auth token file '{}' has insecure permissions {mode:04o}; expected 0600 or stricter",
                    path.display()
                )));
            }
        }
        if meta.len() > 8192 {
            return Err(VaultError::limit_exceeded(format!(
                "Auth token file '{}' exceeds 8 KiB limit",
                path.display()
            )));
        }
        let raw = std::fs::read_to_string(path).map_err(|err| {
            VaultError::internal(format!(
                "Failed to read auth token file '{}': {err}",
                path.display()
            ))
        })?;
        let trimmed = raw.trim().to_string();
        if trimmed.len() < 32 {
            return Err(VaultError::validation(
                "Auth token in --auth-token-file must be at least 32 characters",
            ));
        }
        return Ok(trimmed);
    }

    if let Ok(env_tok) = std::env::var("OBSIDIAN_MCP_TOKEN") {
        let trimmed = env_tok.trim().to_string();
        if trimmed.len() < 32 {
            return Err(VaultError::validation(
                "OBSIDIAN_MCP_TOKEN must be at least 32 characters",
            ));
        }
        return Ok(trimmed);
    }

    if args.ephemeral_token {
        let tok = generate_random_hex_token("omcp_")?;
        eprintln!("obsidian-mcp-hub ephemeral HTTP Bearer token: {tok}");
        return Ok(tok);
    }

    Err(VaultError::validation(
        "HTTP mode requires --auth-token-file <PATH>, OBSIDIAN_MCP_TOKEN env var, or --ephemeral-token",
    ))
}

async fn run_serve(args: HubServeArgs) -> Result<(), Box<dyn std::error::Error>> {
    let tls = match (&args.tls_cert, &args.tls_key, &args.tls_client_ca) {
        (Some(cert_path), Some(key_path), client_ca) => Some(TlsServerFiles {
            cert_path: cert_path.clone(),
            key_path: key_path.clone(),
            client_ca_path: client_ca.clone(),
        }),
        (None, None, None) => None,
        (None, None, Some(_)) => {
            return Err(VaultError::validation(
                "--tls-client-ca requires both --tls-cert and --tls-key",
            )
            .into());
        }
        _ => {
            return Err(VaultError::validation(
                "--tls-cert and --tls-key must be specified together",
            )
            .into());
        }
    };

    let identity_path = match args.identity_key_file.clone() {
        Some(p) => p,
        None => default_identity_key_path()?,
    };
    let identity = Arc::new(ServerIdentity::load_or_create(&identity_path)?);

    let auth_token = load_http_auth_token(&args)?;
    let cfg = HttpServerConfig {
        bind_addr: args.http,
        allow_non_loopback: args.allow_non_loopback,
        auth_token,
        allowed_hosts: args.allowed_hosts.clone(),
        allowed_origins: args.allowed_origins.clone(),
        watch_interval_ms: args.watch_interval_ms,
        max_sessions: args.max_sessions,
        identity: Some(identity),
        tls,
        require_client_nonce: args.require_client_nonce,
    };
    cfg.validate()?;

    let env_vault = std::env::var("OBSIDIAN_VAULT_PATH").ok();
    let descriptors = discover_vaults(&args.vaults, env_vault.as_deref(), args.all_vaults, None)?;

    let embedder = resolve_local_embedder(args.model_dir.as_deref());
    let mut engines = BTreeMap::new();
    let mut default_vault = None;

    for desc in &descriptors {
        let engine = VaultEngine::open_with_options(
            desc,
            args.read_only,
            args.allow_permanent_delete,
            None,
            Arc::clone(&embedder),
            !args.no_cache,
            !args.no_projections,
        )?;
        if default_vault.is_none() {
            default_vault = Some(desc.name.clone());
        }
        engines.insert(desc.name.clone(), Arc::new(engine));
    }

    let default_name = default_vault.ok_or("No Obsidian vault resolved")?;
    let server = ObsidianServer::new(engines, default_name, args.read_only)?;

    serve_http(server, cfg, None).await?;
    Ok(())
}

fn run_hub_init(args: HubInitArgs) -> VaultResult<()> {
    let opts = InitOptions {
        vault: None,
        all_vaults: false,
        read_only: false,
        command: "obsidian-mcp".to_string(),
        project: args.project,
        apply: args.apply,
        url: Some(args.url.trim().to_string()),
        token_env: if args.token_env.trim().is_empty() {
            "OBSIDIAN_MCP_TOKEN".to_string()
        } else {
            args.token_env.trim().to_string()
        },
        allow_insecure_http: args.allow_insecure_http,
        config_dir_override: args.config_dir_override,
    };
    run_init_with_options(args.harness, &opts)
}

fn run_hub_plugin(args: HubPluginArgs) -> VaultResult<()> {
    match args.command {
        HubPluginCommand::Install {
            vault,
            plugin_dir,
            remote_url,
            enable,
            force,
            json,
        } => {
            let trimmed = remote_url.trim();
            if trimmed.is_empty() {
                return Err(VaultError::validation("--remote-url must not be empty"));
            }
            let out = install_plugin(
                vault.as_deref(),
                plugin_dir.as_deref(),
                None,
                Some(trimmed),
                enable,
                force,
            )?;
            print_plugin_install_output(&out, json)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
