use std::fmt::Write as _;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{Args, ValueEnum};
use serde_json::{Map, Value};

use crate::error::{VaultError, VaultResult};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Supported MCP client harnesses for `obsidian-mcp init`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Harness {
    ClaudeDesktop,
    ClaudeCode,
    Cursor,
    Windsurf,
    Vscode,
    Antigravity,
    GeminiCli,
    Zed,
    Cline,
    RooCode,
    Codex,
    All,
}

/// Ordered list of all concrete harnesses expanded when `Harness::All` is selected.
pub const ALL_HARNESSES: [Harness; 11] = [
    Harness::ClaudeDesktop,
    Harness::ClaudeCode,
    Harness::Cursor,
    Harness::Windsurf,
    Harness::Vscode,
    Harness::Antigravity,
    Harness::GeminiCli,
    Harness::Zed,
    Harness::Cline,
    Harness::RooCode,
    Harness::Codex,
];

impl Harness {
    /// Returns the canonical CLI slug for this harness.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeDesktop => "claude-desktop",
            Self::ClaudeCode => "claude-code",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::Vscode => "vscode",
            Self::Antigravity => "antigravity",
            Self::GeminiCli => "gemini-cli",
            Self::Zed => "zed",
            Self::Cline => "cline",
            Self::RooCode => "roo-code",
            Self::Codex => "codex",
            Self::All => "all",
        }
    }
}

/// CLI arguments for `obsidian-mcp init`.
#[derive(Debug, Clone, Args)]
pub struct InitArgs {
    /// Target MCP client harness (or `all` to generate/apply for every harness).
    #[arg(value_enum)]
    pub harness: Harness,

    /// Explicit vault directory path to embed in generated arguments (optional; omitted if relying on obsidian.json auto-discovery).
    #[arg(long = "vault", value_name = "PATH")]
    pub vault: Option<PathBuf>,

    /// Include `--all-vaults` in the generated server arguments.
    #[arg(long)]
    pub all_vaults: bool,

    /// Include `--read-only` in the generated server arguments.
    #[arg(long)]
    pub read_only: bool,

    /// Server executable path/command to embed in generated config (defaults to current executable or `obsidian-mcp`).
    #[arg(long, value_name = "BIN")]
    pub command: Option<String>,

    /// Use project-local configuration path where supported by the target harness.
    #[arg(long)]
    pub project: bool,

    /// Write/merge the configuration into the target harness config file on disk (default is dry-run stdout).
    #[arg(long)]
    pub apply: bool,

    /// Override base directory for harness config paths (used for isolated testing).
    #[arg(long, value_name = "DIR", hide = true)]
    pub config_dir_override: Option<PathBuf>,
}

/// Resolved options controlling config rendering and application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitOptions {
    pub vault: Option<PathBuf>,
    pub all_vaults: bool,
    pub read_only: bool,
    pub command: String,
    pub project: bool,
    pub apply: bool,
    pub config_dir_override: Option<PathBuf>,
}

impl InitOptions {
    /// Construct [`InitOptions`] from parsed [`InitArgs`], resolving the default command binary.
    pub fn from_args(args: &InitArgs) -> Self {
        Self {
            vault: args.vault.clone(),
            all_vaults: args.all_vaults,
            read_only: args.read_only,
            command: resolve_default_command(args.command.as_deref()),
            project: args.project,
            apply: args.apply,
            config_dir_override: args.config_dir_override.clone(),
        }
    }

    /// Build the CLI argument list passed to `obsidian-mcp` by the harness.
    pub fn server_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(vault) = &self.vault {
            args.push("--vault".to_string());
            args.push(vault.to_string_lossy().into_owned());
        }
        if self.all_vaults {
            args.push("--all-vaults".to_string());
        }
        if self.read_only {
            args.push("--read-only".to_string());
        }
        args
    }
}

/// Resolve the server command path/name, preferring an explicit override, then `current_exe()`,
/// and finally `"obsidian-mcp"`.
pub fn resolve_default_command(override_cmd: Option<&str>) -> String {
    if let Some(cmd) = override_cmd.map(str::trim).filter(|s| !s.is_empty()) {
        return cmd.to_string();
    }
    if let Ok(exe) = std::env::current_exe() {
        return exe.to_string_lossy().into_owned();
    }
    "obsidian-mcp".to_string()
}

/// Resolve the target config file path for a single harness.
pub fn resolve_harness_path(
    harness: Harness,
    project: bool,
    config_dir_override: Option<&Path>,
) -> VaultResult<PathBuf> {
    if harness == Harness::All {
        return Err(VaultError::validation(
            "Harness::All does not map to a single config path",
        ));
    }

    if let Some(base) = config_dir_override {
        return Ok(resolve_harness_path_with_roots(
            harness, project, base, base, base,
        ));
    }

    let home = dirs::home_dir().ok_or_else(|| {
        VaultError::not_found("Could not determine user home directory for harness config path")
    })?;
    let config_dir = dirs::config_dir().unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            home.join("Library").join("Application Support")
        } else {
            home.join(".config")
        }
    });
    let project_root = std::env::current_dir().map_err(|e| {
        VaultError::internal(format!(
            "Failed to determine current working directory: {e}"
        ))
    })?;

    Ok(resolve_harness_path_with_roots(
        harness,
        project,
        &home,
        &config_dir,
        &project_root,
    ))
}

fn resolve_harness_path_with_roots(
    harness: Harness,
    project: bool,
    home: &Path,
    config_dir: &Path,
    project_root: &Path,
) -> PathBuf {
    match harness {
        Harness::ClaudeDesktop => config_dir.join("Claude").join("claude_desktop_config.json"),
        Harness::ClaudeCode => {
            if project {
                project_root.join(".mcp.json")
            } else {
                home.join(".claude.json")
            }
        }
        Harness::Cursor => {
            if project {
                project_root.join(".cursor").join("mcp.json")
            } else {
                home.join(".cursor").join("mcp.json")
            }
        }
        Harness::Windsurf => home
            .join(".codeium")
            .join("windsurf")
            .join("mcp_config.json"),
        Harness::Vscode => {
            if project {
                project_root.join(".vscode").join("mcp.json")
            } else {
                config_dir.join("Code").join("User").join("mcp.json")
            }
        }
        Harness::Antigravity => {
            if project {
                project_root.join(".agents").join("mcp_config.json")
            } else {
                home.join(".gemini").join("config").join("mcp_config.json")
            }
        }
        Harness::GeminiCli => {
            if project {
                project_root.join(".gemini").join("settings.json")
            } else {
                home.join(".gemini").join("settings.json")
            }
        }
        Harness::Zed => home.join(".config").join("zed").join("settings.json"),
        Harness::Cline => home
            .join(".cline")
            .join("data")
            .join("settings")
            .join("cline_mcp_settings.json"),
        Harness::RooCode => {
            if project {
                project_root.join(".roo").join("mcp.json")
            } else {
                config_dir
                    .join("Code")
                    .join("User")
                    .join("globalStorage")
                    .join("rooveterinaryinc.roo-cline")
                    .join("settings")
                    .join("mcp_settings.json")
            }
        }
        Harness::Codex => {
            if project {
                project_root.join(".codex").join("config.toml")
            } else {
                home.join(".codex").join("config.toml")
            }
        }
        Harness::All => home.to_path_buf(),
    }
}

/// Optional CLI quick-add hint for harnesses that provide a native `mcp add` command.
pub fn harness_cli_hint(harness: Harness, opts: &InitOptions) -> Option<String> {
    let prefix = match harness {
        Harness::ClaudeCode => "claude mcp add obsidian --",
        Harness::Codex => "codex mcp add obsidian --",
        _ => return None,
    };

    let mut parts = Vec::new();
    parts.push(shell_quote(&opts.command));
    for arg in opts.server_args() {
        parts.push(shell_quote(&arg));
    }
    Some(format!("{prefix} {}", parts.join(" ")))
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '='))
    {
        return s.to_string();
    }
    let escaped = s.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

fn json_spec_for_harness(harness: Harness, opts: &InitOptions) -> (&'static str, Value) {
    let args = opts.server_args();
    match harness {
        Harness::Vscode => (
            "servers",
            serde_json::json!({
                "type": "stdio",
                "command": opts.command,
                "args": args,
            }),
        ),
        Harness::Zed => (
            "context_servers",
            serde_json::json!({
                "command": {
                    "path": opts.command,
                    "args": args,
                    "env": {},
                },
            }),
        ),
        _ => (
            "mcpServers",
            serde_json::json!({
                "command": opts.command,
                "args": args,
            }),
        ),
    }
}

/// Render a standalone configuration snippet for `harness` (or all harnesses when `Harness::All`).
pub fn render_harness_config(harness: Harness, opts: &InitOptions) -> String {
    match harness {
        Harness::All => {
            let mut out = String::new();
            for (idx, item) in ALL_HARNESSES.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                let path_display =
                    resolve_harness_path(*item, opts.project, opts.config_dir_override.as_deref())
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|_| "<unresolved>".to_string());
                let _ = writeln!(out, "# === {} ({}) ===", item.as_str(), path_display);
                out.push_str(&render_harness_config(*item, opts));
                if let Some(hint) = harness_cli_hint(*item, opts) {
                    let _ = writeln!(out, "# CLI hint: {hint}");
                }
            }
            out
        }
        Harness::Codex => {
            let args = opts.server_args();
            merge_toml_codex_config(None, "obsidian", &opts.command, &args)
        }
        _ => {
            let (root_key, entry_val) = json_spec_for_harness(harness, opts);
            merge_json_server_config(None, root_key, "obsidian", entry_val)
                .expect("fresh JSON merge cannot fail")
        }
    }
}

/// Merge a single MCP server entry into an existing (or empty) JSON configuration file,
/// preserving all unrelated top-level keys and existing server entries.
pub fn merge_json_server_config(
    existing: Option<&str>,
    root_key: &str,
    entry_key: &str,
    entry_val: Value,
) -> VaultResult<String> {
    let mut root_map = match existing.map(str::trim).filter(|s| !s.is_empty()) {
        None => Map::new(),
        Some(raw) => {
            let parsed: Value = serde_json::from_str(raw).map_err(|err| {
                VaultError::validation(format!("Existing JSON configuration is invalid: {err}"))
            })?;
            match parsed {
                Value::Object(map) => map,
                _ => {
                    return Err(VaultError::validation(
                        "Existing JSON configuration root must be a JSON object",
                    ));
                }
            }
        }
    };

    let servers_val = root_map
        .entry(root_key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if servers_val.is_null() {
        *servers_val = Value::Object(Map::new());
    }
    let servers_map = servers_val.as_object_mut().ok_or_else(|| {
        VaultError::validation(format!("Existing '{root_key}' key must be a JSON object"))
    })?;

    servers_map.insert(entry_key.to_string(), entry_val);

    let mut rendered = serde_json::to_string_pretty(&Value::Object(root_map))
        .map_err(|e| VaultError::internal(format!("Failed to serialize JSON config: {e}")))?;
    rendered.push('\n');
    Ok(rendered)
}

/// Merge a `[mcp_servers.<server_name>]` table into an existing (or empty) Codex `config.toml`,
/// replacing an existing matching section in-place or appending cleanly while preserving all
/// other keys, tables, and comments.
pub fn merge_toml_codex_config(
    existing: Option<&str>,
    server_name: &str,
    command: &str,
    args: &[String],
) -> String {
    let header_key = toml_key(server_name);
    let target_header = format!("[mcp_servers.{header_key}]");
    let rendered_args = args
        .iter()
        .map(|arg| toml_escape_string(arg))
        .collect::<Vec<_>>()
        .join(", ");

    let section_block = format!(
        "{target_header}\ncommand = {}\nargs = [{rendered_args}]\n",
        toml_escape_string(command)
    );

    let Some(raw) = existing else {
        return section_block;
    };
    if raw.trim().is_empty() {
        return section_block;
    }

    let lines: Vec<&str> = raw.lines().collect();
    if let Some(start_idx) = lines
        .iter()
        .position(|line| is_toml_section_header(line, &target_header))
    {
        let mut end_idx = lines.len();
        for (idx, line) in lines.iter().enumerate().skip(start_idx + 1) {
            if is_any_toml_table_header(line) {
                end_idx = idx;
                break;
            }
        }

        let mut out = String::new();
        for line in &lines[..start_idx] {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&section_block);
        if end_idx < lines.len() {
            out.push('\n');
            for line in &lines[end_idx..] {
                out.push_str(line);
                out.push('\n');
            }
        }
        return out;
    }

    let mut out = raw.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&section_block);
    out
}

fn toml_key(name: &str) -> String {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        name.to_string()
    } else {
        toml_escape_string(name)
    }
}

fn toml_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn strip_toml_comment_outside_quotes(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn is_any_toml_table_header(line: &str) -> bool {
    let trimmed = strip_toml_comment_outside_quotes(line).trim();
    trimmed.starts_with('[') && trimmed.ends_with(']')
}

fn is_toml_section_header(line: &str, target_header: &str) -> bool {
    let trimmed = strip_toml_comment_outside_quotes(line).trim();
    trimmed == target_header
}

/// Merge and atomically write the configuration for `harness` to `target_path`.
pub fn apply_harness_config_to_path(
    target_path: &Path,
    harness: Harness,
    opts: &InitOptions,
) -> VaultResult<()> {
    if harness == Harness::All {
        return Err(VaultError::validation(
            "Cannot apply Harness::All to a single target file path",
        ));
    }

    let existing = read_optional_config_file(target_path)?;
    let merged = match harness {
        Harness::Codex => {
            let args = opts.server_args();
            merge_toml_codex_config(existing.as_deref(), "obsidian", &opts.command, &args)
        }
        _ => {
            let (root_key, entry_val) = json_spec_for_harness(harness, opts);
            merge_json_server_config(existing.as_deref(), root_key, "obsidian", entry_val)?
        }
    };

    write_config_atomic(target_path, merged.as_bytes())
}

#[allow(clippy::disallowed_methods)]
fn read_optional_config_file(path: &Path) -> VaultResult<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(VaultError::internal(format!(
            "Failed to read existing config at {}: {err}",
            path.display()
        ))),
    }
}

#[allow(clippy::disallowed_methods)]
fn write_config_atomic(target_path: &Path, bytes: &[u8]) -> VaultResult<()> {
    let parent = target_path.parent().ok_or_else(|| {
        VaultError::validation(format!(
            "Target config path has no parent directory: {}",
            target_path.display()
        ))
    })?;
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent).map_err(|e| {
            VaultError::internal(format!(
                "Failed to create config directory {}: {e}",
                parent.display()
            ))
        })?;
    }

    let existing_perms = std::fs::metadata(target_path)
        .ok()
        .map(|meta| meta.permissions());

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
            opts.mode(0o600);
        }

        match opts.open(&tmp_path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(VaultError::internal(format!(
                        "Failed to write temporary config {}: {e}",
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
                        "Failed to atomically commit config {}: {e}",
                        target_path.display()
                    ))
                })?;
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(VaultError::internal(format!(
                    "Failed to create temporary config in {}: {e}",
                    parent.display()
                )));
            }
        }
    }

    Err(VaultError::internal(
        "Exhausted attempts to create temporary config file",
    ))
}

/// Execute `obsidian-mcp init`.
pub fn run_init(args: InitArgs) -> VaultResult<()> {
    let opts = InitOptions::from_args(&args);
    let harnesses: &[Harness] = if args.harness == Harness::All {
        &ALL_HARNESSES
    } else {
        std::slice::from_ref(&args.harness)
    };

    if opts.apply {
        for &harness in harnesses {
            let target_path =
                resolve_harness_path(harness, opts.project, opts.config_dir_override.as_deref())?;
            apply_harness_config_to_path(&target_path, harness, &opts)?;
            println!(
                "Applied {} config to {}",
                harness.as_str(),
                target_path.display()
            );
            if let Some(hint) = harness_cli_hint(harness, &opts) {
                println!("  CLI alternative: {hint}");
            }
        }
        return Ok(());
    }

    if args.harness == Harness::All {
        print!("{}", render_harness_config(Harness::All, &opts));
    } else {
        let target_path = resolve_harness_path(
            args.harness,
            opts.project,
            opts.config_dir_override.as_deref(),
        )?;
        println!("# Target path: {}", target_path.display());
        println!("# Run with --apply to write/merge this configuration safely.");
        print!("{}", render_harness_config(args.harness, &opts));
        if let Some(hint) = harness_cli_hint(args.harness, &opts) {
            println!("# CLI alternative: {hint}");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_opts() -> InitOptions {
        InitOptions {
            vault: Some(PathBuf::from("/Users/alice/Notes")),
            all_vaults: false,
            read_only: true,
            command: "/usr/local/bin/obsidian-mcp".to_string(),
            project: false,
            apply: false,
            config_dir_override: None,
        }
    }

    #[test]
    fn renders_all_json_harnesses_with_expected_root_keys_and_shapes() {
        let opts = sample_opts();

        for harness in ALL_HARNESSES {
            if harness == Harness::Codex {
                continue;
            }
            let rendered = render_harness_config(harness, &opts);
            let parsed: Value = serde_json::from_str(&rendered)
                .unwrap_or_else(|e| panic!("invalid JSON for {}: {e}", harness.as_str()));
            let obj = parsed.as_object().expect("root object");

            match harness {
                Harness::Vscode => {
                    let servers = obj
                        .get("servers")
                        .and_then(Value::as_object)
                        .expect("servers");
                    let entry = servers
                        .get("obsidian")
                        .and_then(Value::as_object)
                        .expect("obsidian");
                    assert_eq!(entry.get("type").and_then(Value::as_str), Some("stdio"));
                    assert_eq!(
                        entry.get("command").and_then(Value::as_str),
                        Some("/usr/local/bin/obsidian-mcp")
                    );
                    assert_eq!(
                        entry.get("args"),
                        Some(&serde_json::json!([
                            "--vault",
                            "/Users/alice/Notes",
                            "--read-only"
                        ]))
                    );
                }
                Harness::Zed => {
                    let servers = obj
                        .get("context_servers")
                        .and_then(Value::as_object)
                        .expect("context_servers");
                    let entry = servers
                        .get("obsidian")
                        .and_then(Value::as_object)
                        .expect("obsidian");
                    let cmd = entry
                        .get("command")
                        .and_then(Value::as_object)
                        .expect("command");
                    assert_eq!(
                        cmd.get("path").and_then(Value::as_str),
                        Some("/usr/local/bin/obsidian-mcp")
                    );
                    assert_eq!(
                        cmd.get("args"),
                        Some(&serde_json::json!([
                            "--vault",
                            "/Users/alice/Notes",
                            "--read-only"
                        ]))
                    );
                    assert_eq!(cmd.get("env"), Some(&serde_json::json!({})));
                }
                _ => {
                    let servers = obj
                        .get("mcpServers")
                        .and_then(Value::as_object)
                        .expect("mcpServers");
                    let entry = servers
                        .get("obsidian")
                        .and_then(Value::as_object)
                        .expect("obsidian");
                    assert_eq!(
                        entry.get("command").and_then(Value::as_str),
                        Some("/usr/local/bin/obsidian-mcp")
                    );
                    assert_eq!(
                        entry.get("args"),
                        Some(&serde_json::json!([
                            "--vault",
                            "/Users/alice/Notes",
                            "--read-only"
                        ]))
                    );
                }
            }
        }
    }

    #[test]
    fn merge_json_preserves_existing_keys_and_other_servers() {
        let existing = r#"{
            "theme": "dark",
            "mcpServers": {
                "filesystem": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem"]
                }
            }
        }"#;
        let merged = merge_json_server_config(
            Some(existing),
            "mcpServers",
            "obsidian",
            serde_json::json!({ "command": "obsidian-mcp", "args": [] }),
        )
        .expect("merge succeeds");

        let parsed: Value = serde_json::from_str(&merged).expect("valid JSON");
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["filesystem"]["command"], "npx");
        assert_eq!(parsed["mcpServers"]["obsidian"]["command"], "obsidian-mcp");
        assert_eq!(
            parsed["mcpServers"]["obsidian"]["args"],
            serde_json::json!([])
        );
    }

    #[test]
    fn merge_json_rejects_malformed_or_non_object_config() {
        let err = merge_json_server_config(
            Some("{bad json"),
            "mcpServers",
            "obsidian",
            serde_json::json!({}),
        )
        .expect_err("malformed json must fail");
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);

        let err2 = merge_json_server_config(
            Some(r#"{"mcpServers": ["not-an-object"]}"#),
            "mcpServers",
            "obsidian",
            serde_json::json!({}),
        )
        .expect_err("non-object servers map must fail");
        assert_eq!(err2.code, crate::error::ErrorCode::ValidationError);
    }

    #[test]
    fn merge_toml_codex_appends_and_updates_idempotently() {
        let initial =
            "model = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other-bin\"\nargs = [\"--flag\"]\n";
        let args1 = vec!["--vault".to_string(), "/tmp/v1".to_string()];
        let once = merge_toml_codex_config(Some(initial), "obsidian", "obsidian-mcp", &args1);
        assert!(once.contains("model = \"o3\""));
        assert!(once.contains("[mcp_servers.other]"));
        assert!(once.contains("[mcp_servers.obsidian]"));
        assert!(once.contains("args = [\"--vault\", \"/tmp/v1\"]"));

        let args2 = vec!["--all-vaults".to_string(), "--read-only".to_string()];
        let twice = merge_toml_codex_config(Some(&once), "obsidian", "/opt/obsidian-mcp", &args2);
        assert_eq!(twice.matches("[mcp_servers.obsidian]").count(), 1);
        assert!(twice.contains("[mcp_servers.other]"));
        assert!(twice.contains("command = \"/opt/obsidian-mcp\""));
        assert!(twice.contains("args = [\"--all-vaults\", \"--read-only\"]"));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn apply_harness_config_to_path_creates_parents_and_merges_atomically() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("nested").join("cursor").join("mcp.json");
        let opts = sample_opts();

        apply_harness_config_to_path(&target, Harness::Cursor, &opts).expect("first apply");
        let raw1 = std::fs::read_to_string(&target).unwrap();
        let v1: Value = serde_json::from_str(&raw1).unwrap();
        assert_eq!(
            v1["mcpServers"]["obsidian"]["command"],
            "/usr/local/bin/obsidian-mcp"
        );

        // Add an unrelated key and re-apply; unrelated key must remain intact.
        let mut updated_obj = v1.as_object().unwrap().clone();
        updated_obj.insert("customSetting".to_string(), serde_json::json!(42));
        std::fs::write(&target, serde_json::to_string_pretty(&updated_obj).unwrap()).unwrap();

        let mut opts2 = opts;
        opts2.vault = None;
        opts2.all_vaults = true;
        apply_harness_config_to_path(&target, Harness::Cursor, &opts2).expect("second apply");
        let raw2 = std::fs::read_to_string(&target).unwrap();
        let v2: Value = serde_json::from_str(&raw2).unwrap();
        assert_eq!(v2["customSetting"], 42);
        assert_eq!(
            v2["mcpServers"]["obsidian"]["args"],
            serde_json::json!(["--all-vaults", "--read-only"])
        );
    }

    #[test]
    fn resolve_harness_paths_with_roots_covers_all_11_global_and_project() {
        let home = Path::new("/home/alice");
        let cfg = Path::new("/home/alice/.config");
        let proj = Path::new("/work/repo");

        assert_eq!(
            resolve_harness_path_with_roots(Harness::ClaudeDesktop, false, home, cfg, proj),
            PathBuf::from("/home/alice/.config/Claude/claude_desktop_config.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::ClaudeCode, false, home, cfg, proj),
            PathBuf::from("/home/alice/.claude.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::ClaudeCode, true, home, cfg, proj),
            PathBuf::from("/work/repo/.mcp.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::Vscode, true, home, cfg, proj),
            PathBuf::from("/work/repo/.vscode/mcp.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::Antigravity, true, home, cfg, proj),
            PathBuf::from("/work/repo/.agents/mcp_config.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::Zed, false, home, cfg, proj),
            PathBuf::from("/home/alice/.config/zed/settings.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::RooCode, true, home, cfg, proj),
            PathBuf::from("/work/repo/.roo/mcp.json")
        );
        assert_eq!(
            resolve_harness_path_with_roots(Harness::Codex, true, home, cfg, proj),
            PathBuf::from("/work/repo/.codex/config.toml")
        );
    }
}
