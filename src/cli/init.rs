use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{Args, ValueEnum};
use serde_json::{Map, Value};

use crate::error::{VaultError, VaultResult};

const MAX_CONFIG_FILE_BYTES: usize = 1024 * 1024;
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
    pub url: Option<String>,
    pub token_env: String,
    pub allow_insecure_http: bool,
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
            url: None,
            token_env: "OBSIDIAN_MCP_TOKEN".to_string(),
            allow_insecure_http: false,
            config_dir_override: args.config_dir_override.clone(),
        }
    }

    /// Validate remote URL transport safety when `--url` is configured.
    pub fn validate(&self) -> VaultResult<()> {
        let Some(url) = self.url.as_deref() else {
            return Ok(());
        };
        if url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
            return Err(VaultError::validation(
                "Remote MCP URL must not contain whitespace or control characters",
            ));
        }
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("https://") {
            return Ok(());
        }
        if let Some(after_http) = lower.strip_prefix("http://") {
            let is_loopback = after_http.starts_with("localhost")
                && after_http["localhost".len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| c == ':' || c == '/')
                || after_http.starts_with("127.0.0.1")
                    && after_http["127.0.0.1".len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| c == ':' || c == '/')
                || after_http.starts_with("[::1]")
                    && after_http["[::1]".len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| c == ':' || c == '/');
            if is_loopback || self.allow_insecure_http {
                return Ok(());
            }
            return Err(VaultError::policy_denied(
                "Refusing insecure non-loopback http:// URL (use https:// via Tailscale Serve / Caddy, or pass --allow-insecure-http)",
            ));
        }
        Err(VaultError::validation(
            "Remote MCP URL must use https:// (or http://localhost for loopback testing)",
        ))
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
    if let Some(url) = opts.url.as_deref() {
        return match harness {
            Harness::ClaudeCode => Some(format!(
                "claude mcp add --transport http obsidian {} --header {}",
                shell_quote(url),
                shell_quote(&format!("Authorization: Bearer ${}", opts.token_env))
            )),
            Harness::Codex => Some(format!(
                "codex mcp add obsidian --url {} --bearer-token-env-var {}",
                shell_quote(url),
                shell_quote(&opts.token_env)
            )),
            _ => None,
        };
    }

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
    if let Some(url) = opts.url.as_deref() {
        let auth_val = format!("Bearer ${{{}}}", opts.token_env);
        return match harness {
            Harness::ClaudeCode => (
                "mcpServers",
                serde_json::json!({
                    "type": "http",
                    "url": url,
                    "headers": {
                        "Authorization": auth_val
                    }
                }),
            ),
            Harness::Vscode => (
                "servers",
                serde_json::json!({
                    "type": "http",
                    "url": url,
                    "headers": {
                        "Authorization": auth_val
                    }
                }),
            ),
            Harness::Zed => (
                "context_servers",
                serde_json::json!({
                    "url": url,
                    "headers": {
                        "Authorization": auth_val
                    }
                }),
            ),
            _ => (
                "mcpServers",
                serde_json::json!({
                    "url": url,
                    "headers": {
                        "Authorization": auth_val
                    }
                }),
            ),
        };
    }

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
            if let Some(url) = opts.url.as_deref() {
                merge_toml_codex_remote_config(None, "obsidian", url, &opts.token_env)
            } else {
                let args = opts.server_args();
                merge_toml_codex_config(None, "obsidian", &opts.command, &args)
            }
        }
        _ => {
            let (root_key, entry_val) = json_spec_for_harness(harness, opts);
            merge_json_server_config(None, root_key, "obsidian", entry_val)
                .expect("fresh JSON merge cannot fail")
        }
    }
}

/// Strip JSONC (`//`, `/* */` comments outside strings) and trailing commas before `}` or `]`.
fn strip_jsonc(raw: &str) -> VaultResult<String> {
    let mut no_comments = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if in_string {
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        if ch == '"' {
            in_string = true;
            no_comments.push(ch);
            continue;
        }

        if ch == '/' {
            match chars.peek().copied() {
                Some('/') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '\n' {
                            no_comments.push('\n');
                            break;
                        }
                        if c == '\r' {
                            no_comments.push('\r');
                            if chars.peek() == Some(&'\n') {
                                no_comments.push(chars.next().unwrap());
                            }
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    let mut closed = false;
                    while let Some(c) = chars.next() {
                        if c == '*' && chars.peek() == Some(&'/') {
                            chars.next();
                            no_comments.push(' ');
                            closed = true;
                            break;
                        }
                        if c == '\n' {
                            no_comments.push('\n');
                        }
                    }
                    if !closed {
                        return Err(VaultError::validation(
                            "Existing JSON configuration has an unterminated block comment",
                        ));
                    }
                    continue;
                }
                _ => {}
            }
        }

        no_comments.push(ch);
    }

    // Second pass: strip trailing commas before `}` or `]` outside strings.
    let mut out = String::with_capacity(no_comments.len());
    let bytes = no_comments.as_bytes();
    let mut i = 0;
    in_string = false;
    escaped = false;

    while i < bytes.len() {
        let ch = no_comments[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch_len;
            continue;
        }

        if ch == '"' {
            in_string = true;
            out.push(ch);
            i += ch_len;
            continue;
        }

        if ch == ',' {
            let mut j = i + ch_len;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'}' || bytes[j] == b']') {
                i += ch_len;
                continue;
            }
        }

        out.push(ch);
        i += ch_len;
    }

    Ok(out)
}

/// Merge a single MCP server entry into an existing (or empty) JSON configuration file,
/// preserving all unrelated top-level keys and existing server entries.
pub fn merge_json_server_config(
    existing: Option<&str>,
    root_key: &str,
    entry_key: &str,
    entry_val: Value,
) -> VaultResult<String> {
    let stripped = match existing {
        Some(raw) => Some(strip_jsonc(raw)?),
        None => None,
    };

    let mut root_map = match stripped.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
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

#[derive(Debug, Default, Clone, Copy)]
struct TomlScanState {
    in_ml_basic: bool,
    in_ml_literal: bool,
    array_depth: usize,
    brace_depth: usize,
}

impl TomlScanState {
    const fn is_top_level(self) -> bool {
        !self.in_ml_basic && !self.in_ml_literal && self.array_depth == 0 && self.brace_depth == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TomlTableHeader {
    is_array_of_tables: bool,
    keys: Vec<String>,
}

fn trim_toml_line_end(line: &str) -> &str {
    line.strip_suffix('\n')
        .unwrap_or(line)
        .strip_suffix('\r')
        .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line))
}

fn skip_toml_ws(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

fn parse_toml_basic_key(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, &rest[idx + 1..])),
            '\\' => {
                let (_, esc) = chars.next()?;
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\x08'),
                    'f' => out.push('\x0C'),
                    'u' => {
                        let mut hex = String::with_capacity(4);
                        for _ in 0..4 {
                            hex.push(chars.next()?.1);
                        }
                        let code = u32::from_str_radix(&hex, 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    'U' => {
                        let mut hex = String::with_capacity(8);
                        for _ in 0..8 {
                            hex.push(chars.next()?.1);
                        }
                        let code = u32::from_str_radix(&hex, 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                }
            }
            c if (c as u32) < 0x20 || c == '\x7f' => return None,
            c => out.push(c),
        }
    }
    None
}

fn parse_toml_literal_key(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('\'')?;
    let end = rest.find('\'')?;
    let key = &rest[..end];
    if key.chars().any(|c| (c as u32) < 0x20 || c == '\x7f') {
        return None;
    }
    Some((key.to_string(), &rest[end + 1..]))
}

fn parse_toml_bare_key(s: &str) -> Option<(String, &str)> {
    let end = s
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    Some((s[..end].to_string(), &s[end..]))
}

fn parse_toml_dotted_keys(mut s: &str) -> Option<(Vec<String>, &str)> {
    let mut keys = Vec::new();
    loop {
        s = skip_toml_ws(s);
        let (key, after) = if s.starts_with('"') {
            parse_toml_basic_key(s)?
        } else if s.starts_with('\'') {
            parse_toml_literal_key(s)?
        } else {
            parse_toml_bare_key(s)?
        };
        keys.push(key);
        s = skip_toml_ws(after);
        if let Some(rest) = s.strip_prefix('.') {
            s = rest;
        } else {
            return Some((keys, s));
        }
    }
}

fn parse_toml_table_header(line_no_eol: &str) -> Option<TomlTableHeader> {
    let s = skip_toml_ws(line_no_eol);
    let (is_array_of_tables, inner) = if let Some(rest) = s.strip_prefix("[[") {
        (true, rest)
    } else {
        let rest = s.strip_prefix('[')?;
        (false, rest)
    };

    let (keys, after_keys) = parse_toml_dotted_keys(inner)?;
    let after_close = if is_array_of_tables {
        after_keys.strip_prefix("]]")?
    } else {
        after_keys.strip_prefix(']')?
    };
    let trailing = skip_toml_ws(after_close);
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return None;
    }

    Some(TomlTableHeader {
        is_array_of_tables,
        keys,
    })
}

fn parse_toml_assignment_key(line_no_eol: &str) -> Option<Vec<String>> {
    let s = skip_toml_ws(line_no_eol);
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    let (keys, after_keys) = parse_toml_dotted_keys(s)?;
    if skip_toml_ws(after_keys).starts_with('=') {
        Some(keys)
    } else {
        None
    }
}

fn scan_toml_line(line_no_eol: &str, state: &mut TomlScanState) {
    let bytes = line_no_eol.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if state.in_ml_basic {
            if bytes[i] == b'\\' {
                if i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            } else if bytes[i..].starts_with(b"\"\"\"") {
                i += 3;
                let mut extra = 0;
                while extra < 2 && i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                    extra += 1;
                }
                state.in_ml_basic = false;
            } else {
                i += 1;
            }
            continue;
        }

        if state.in_ml_literal {
            if bytes[i..].starts_with(b"'''") {
                i += 3;
                let mut extra = 0;
                while extra < 2 && i < bytes.len() && bytes[i] == b'\'' {
                    i += 1;
                    extra += 1;
                }
                state.in_ml_literal = false;
            } else {
                i += 1;
            }
            continue;
        }

        match bytes[i] {
            b'#' => break,
            b'"' => {
                if bytes[i..].starts_with(b"\"\"\"") {
                    state.in_ml_basic = true;
                    i += 3;
                } else {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == b'\\' {
                            i = (i + 2).min(bytes.len());
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                }
            }
            b'\'' => {
                if bytes[i..].starts_with(b"'''") {
                    state.in_ml_literal = true;
                    i += 3;
                } else {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == b'\'' {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                }
            }
            b'[' => {
                state.array_depth += 1;
                i += 1;
            }
            b']' => {
                state.array_depth = state.array_depth.saturating_sub(1);
                i += 1;
            }
            b'{' => {
                state.brace_depth += 1;
                i += 1;
            }
            b'}' => {
                state.brace_depth = state.brace_depth.saturating_sub(1);
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
}

/// Merge a `[mcp_servers.<server_name>]` stdio entry into Codex `config.toml`.
pub fn merge_toml_codex_config(
    existing: Option<&str>,
    server_name: &str,
    command: &str,
    args: &[String],
) -> String {
    let rendered_args = args
        .iter()
        .map(|arg| toml_escape_string(arg))
        .collect::<Vec<_>>()
        .join(", ");
    let statements = vec![
        format!("command = {}\n", toml_escape_string(command)),
        format!("args = [{rendered_args}]\n"),
    ];
    merge_toml_codex_section(existing, server_name, &statements)
}

/// Merge a `[mcp_servers.<server_name>]` remote HTTP entry into Codex `config.toml`.
pub fn merge_toml_codex_remote_config(
    existing: Option<&str>,
    server_name: &str,
    url: &str,
    token_env: &str,
) -> String {
    let auth_val = format!("Bearer ${{{token_env}}}");
    let statements = vec![
        format!("url = {}\n", toml_escape_string(url)),
        format!(
            "http_headers = {{ \"Authorization\" = {} }}\n",
            toml_escape_string(&auth_val)
        ),
    ];
    merge_toml_codex_section(existing, server_name, &statements)
}

fn merge_toml_codex_section(
    existing: Option<&str>,
    server_name: &str,
    replacement_lines: &[String],
) -> String {
    let header_key = toml_key(server_name);
    let target_header = format!("[mcp_servers.{header_key}]");
    let mut section_block = format!("{target_header}\n");
    for line in replacement_lines {
        section_block.push_str(line);
    }

    let Some(raw) = existing else {
        return section_block;
    };
    if raw.trim().is_empty() {
        return section_block;
    }

    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let mut headers: Vec<(usize, TomlTableHeader)> = Vec::new();
    let mut state = TomlScanState::default();

    for (idx, line) in lines.iter().enumerate() {
        let line_no_eol = trim_toml_line_end(line);
        if state.is_top_level()
            && let Some(hdr) = parse_toml_table_header(line_no_eol)
        {
            headers.push((idx, hdr));
            continue;
        }
        scan_toml_line(line_no_eol, &mut state);
    }

    let target_keys = ["mcp_servers", server_name];
    if let Some(hdr_pos) = headers.iter().position(|(_, h)| {
        !h.is_array_of_tables && h.keys.iter().map(String::as_str).eq(target_keys)
    }) {
        let start_idx = headers[hdr_pos].0;
        let end_idx = headers
            .get(hdr_pos + 1)
            .map_or(lines.len(), |(idx, _)| *idx);

        // Scan section body to drop existing transport keys while preserving sibling keys & comments.
        let mut preserved_body: Vec<String> = Vec::new();
        let mut insert_pos: Option<usize> = None;
        let mut sec_state = TomlScanState::default();
        let mut idx = start_idx + 1;

        while idx < end_idx {
            let line = lines[idx];
            let line_no_eol = trim_toml_line_end(line);
            let is_replaced_key = if sec_state.is_top_level()
                && let Some(keys) = parse_toml_assignment_key(line_no_eol)
            {
                keys.len() == 1
                    && matches!(
                        keys[0].as_str(),
                        "command" | "args" | "url" | "http_headers" | "bearer_token_env_var"
                    )
            } else {
                false
            };

            scan_toml_line(line_no_eol, &mut sec_state);
            if is_replaced_key {
                if insert_pos.is_none() {
                    insert_pos = Some(preserved_body.len());
                }
                idx += 1;
                while idx < end_idx && !sec_state.is_top_level() {
                    let cont_no_eol = trim_toml_line_end(lines[idx]);
                    scan_toml_line(cont_no_eol, &mut sec_state);
                    idx += 1;
                }
            } else {
                let mut owned = line.to_string();
                if !owned.ends_with('\n') {
                    owned.push('\n');
                }
                preserved_body.push(owned);
                idx += 1;
                while idx < end_idx && !sec_state.is_top_level() {
                    let cont = lines[idx];
                    let cont_no_eol = trim_toml_line_end(cont);
                    scan_toml_line(cont_no_eol, &mut sec_state);
                    let mut cont_owned = cont.to_string();
                    if !cont_owned.ends_with('\n') {
                        cont_owned.push('\n');
                    }
                    preserved_body.push(cont_owned);
                    idx += 1;
                }
            }
        }

        let insert_at = insert_pos.unwrap_or(0);
        let mut out = String::with_capacity(raw.len() + section_block.len());
        for line in &lines[..=start_idx] {
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push('\n');
            }
        }
        for line in &preserved_body[..insert_at] {
            out.push_str(line);
        }
        for line in replacement_lines {
            out.push_str(line);
        }
        for line in &preserved_body[insert_at..] {
            out.push_str(line);
        }
        for line in &lines[end_idx..] {
            out.push_str(line);
            if !line.ends_with('\n') {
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

#[allow(clippy::disallowed_methods)]
fn validate_target_config_path(target_path: &Path, project_root: Option<&Path>) -> VaultResult<()> {
    if let Some(root) = project_root
        && let Ok(rel) = target_path.strip_prefix(root)
    {
        let mut cur = root.to_path_buf();
        for comp in rel.components() {
            if let Component::Normal(part) = comp {
                cur.push(part);
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(VaultError::policy_denied(format!(
                                "Refusing to follow symlinked project path component: {}",
                                cur.display()
                            )));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => break,
                    Err(e) => {
                        return Err(VaultError::internal(format!(
                            "Failed to inspect project path {}: {e}",
                            cur.display()
                        )));
                    }
                }
            }
        }
    }

    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        match std::fs::symlink_metadata(parent) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(VaultError::policy_denied(format!(
                        "Refusing to follow symlinked config directory: {}",
                        parent.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(VaultError::validation(format!(
                        "Target config parent is not a directory: {}",
                        parent.display()
                    )));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                return Err(VaultError::internal(format!(
                    "Failed to inspect config directory {}: {e}",
                    parent.display()
                )));
            }
        }
    }

    match std::fs::symlink_metadata(target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing to read or overwrite symlinked config file: {}",
                    target_path.display()
                )));
            }
            if !meta.is_file() {
                return Err(VaultError::validation(format!(
                    "Target config path is not a regular file: {}",
                    target_path.display()
                )));
            }
            if meta.len() > MAX_CONFIG_FILE_BYTES as u64 {
                return Err(VaultError::limit_exceeded(format!(
                    "Existing config at {} exceeds maximum allowed size of {} bytes",
                    target_path.display(),
                    MAX_CONFIG_FILE_BYTES
                )));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(VaultError::internal(format!(
                "Failed to inspect existing config at {}: {e}",
                target_path.display()
            )));
        }
    }

    Ok(())
}

fn prepare_harness_config_for_path(
    target_path: &Path,
    harness: Harness,
    opts: &InitOptions,
    project_root: Option<&Path>,
) -> VaultResult<String> {
    if harness == Harness::All {
        return Err(VaultError::validation(
            "Cannot apply Harness::All to a single target file path",
        ));
    }

    validate_target_config_path(target_path, project_root)?;
    let existing = read_optional_config_file(target_path)?;
    match harness {
        Harness::Codex => {
            if let Some(url) = opts.url.as_deref() {
                Ok(merge_toml_codex_remote_config(
                    existing.as_deref(),
                    "obsidian",
                    url,
                    &opts.token_env,
                ))
            } else {
                let args = opts.server_args();
                Ok(merge_toml_codex_config(
                    existing.as_deref(),
                    "obsidian",
                    &opts.command,
                    &args,
                ))
            }
        }
        _ => {
            let (root_key, entry_val) = json_spec_for_harness(harness, opts);
            merge_json_server_config(existing.as_deref(), root_key, "obsidian", entry_val)
        }
    }
}

/// Merge and atomically write the configuration for `harness` to `target_path`.
pub fn apply_harness_config_to_path(
    target_path: &Path,
    harness: Harness,
    opts: &InitOptions,
) -> VaultResult<()> {
    let project_root = if opts.project {
        opts.config_dir_override
            .clone()
            .or_else(|| std::env::current_dir().ok())
    } else {
        None
    };
    let merged =
        prepare_harness_config_for_path(target_path, harness, opts, project_root.as_deref())?;
    write_config_atomic(target_path, merged.as_bytes())
}

#[allow(clippy::disallowed_methods)]
fn read_optional_config_file(path: &Path) -> VaultResult<Option<String>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(VaultError::internal(format!(
                "Failed to inspect existing config at {}: {err}",
                path.display()
            )));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(VaultError::policy_denied(format!(
            "Refusing to read symlinked config file: {}",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(VaultError::validation(format!(
            "Target config path is not a regular file: {}",
            path.display()
        )));
    }
    if meta.len() > MAX_CONFIG_FILE_BYTES as u64 {
        return Err(VaultError::limit_exceeded(format!(
            "Existing config at {} exceeds maximum allowed size of {} bytes",
            path.display(),
            MAX_CONFIG_FILE_BYTES
        )));
    }

    let file = std::fs::File::open(path).map_err(|err| {
        VaultError::internal(format!(
            "Failed to open existing config at {}: {err}",
            path.display()
        ))
    })?;
    let mut bounded = file.take(MAX_CONFIG_FILE_BYTES as u64 + 1);
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_CONFIG_FILE_BYTES));
    bounded.read_to_end(&mut bytes).map_err(|err| {
        VaultError::internal(format!(
            "Failed to read existing config at {}: {err}",
            path.display()
        ))
    })?;
    if bytes.len() > MAX_CONFIG_FILE_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "Existing config at {} exceeds maximum allowed size of {} bytes",
            path.display(),
            MAX_CONFIG_FILE_BYTES
        )));
    }
    let content = String::from_utf8(bytes).map_err(|err| {
        VaultError::validation(format!(
            "Existing config at {} is not valid UTF-8: {err}",
            path.display()
        ))
    })?;
    Ok(Some(content))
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
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(VaultError::policy_denied(format!(
                "Refusing to write inside symlinked config directory: {}",
                parent.display()
            )));
        }
        std::fs::create_dir_all(parent).map_err(|e| {
            VaultError::internal(format!(
                "Failed to create config directory {}: {e}",
                parent.display()
            ))
        })?;
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(VaultError::policy_denied(format!(
                "Refusing to write inside symlinked config directory: {}",
                parent.display()
            )));
        }
    }

    let existing_perms = match std::fs::symlink_metadata(target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(VaultError::policy_denied(format!(
                    "Refusing to overwrite symlinked config file: {}",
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

#[allow(clippy::disallowed_methods)]
fn resolve_project_root_for_opts(opts: &InitOptions) -> VaultResult<Option<PathBuf>> {
    if !opts.project {
        return Ok(None);
    }
    if let Some(base) = opts.config_dir_override.as_deref() {
        return Ok(Some(base.to_path_buf()));
    }
    std::env::current_dir().map(Some).map_err(|e| {
        VaultError::internal(format!(
            "Failed to determine current working directory: {e}"
        ))
    })
}

/// Execute `obsidian-mcp init` with explicit [`InitOptions`].
pub fn run_init_with_options(harness: Harness, opts: &InitOptions) -> VaultResult<()> {
    opts.validate()?;
    let harnesses: &[Harness] = if harness == Harness::All {
        &ALL_HARNESSES
    } else {
        std::slice::from_ref(&harness)
    };

    if opts.apply {
        let project_root = resolve_project_root_for_opts(opts)?;
        // Phase 1: Validate and prepare all target configs in memory before writing any file.
        let mut prepared = Vec::with_capacity(harnesses.len());
        for &item in harnesses {
            let target_path =
                resolve_harness_path(item, opts.project, opts.config_dir_override.as_deref())?;
            let merged =
                prepare_harness_config_for_path(&target_path, item, opts, project_root.as_deref())?;
            prepared.push((item, target_path, merged));
        }

        // Phase 2: Atomically write all validated configs to disk.
        for (item, target_path, merged) in prepared {
            write_config_atomic(&target_path, merged.as_bytes())?;
            println!(
                "Applied {} config to {}",
                item.as_str(),
                target_path.display()
            );
            if let Some(hint) = harness_cli_hint(item, opts) {
                println!("  CLI alternative: {hint}");
            }
        }
        return Ok(());
    }

    if harness == Harness::All {
        print!("{}", render_harness_config(Harness::All, opts));
    } else {
        let target_path =
            resolve_harness_path(harness, opts.project, opts.config_dir_override.as_deref())?;
        println!("# Target path: {}", target_path.display());
        println!("# Run with --apply to write/merge this configuration safely.");
        print!("{}", render_harness_config(harness, opts));
        if let Some(hint) = harness_cli_hint(harness, opts) {
            println!("# CLI alternative: {hint}");
        }
    }

    Ok(())
}

/// Execute `obsidian-mcp init`.
pub fn run_init(args: InitArgs) -> VaultResult<()> {
    let opts = InitOptions::from_args(&args);
    run_init_with_options(args.harness, &opts)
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
            url: None,
            token_env: "OBSIDIAN_MCP_TOKEN".to_string(),
            allow_insecure_http: false,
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

    #[test]
    fn merge_json_handles_jsonc_comments_and_trailing_commas() {
        let jsonc = r#"{
            // Line comment with "quotes"
            "editor.fontSize": 14,
            "note": "https://example.com/a/*not-a-comment*/",
            /* Multi-line
               block comment */
            "servers": {
                "other": {
                    "command": "node",
                    "args": ["server.js",],
                },
            },
        }"#;

        let merged = merge_json_server_config(
            Some(jsonc),
            "servers",
            "obsidian",
            serde_json::json!({"type": "stdio", "command": "obsidian-mcp", "args": []}),
        )
        .expect("JSONC merge must succeed");

        let parsed: Value = serde_json::from_str(&merged).expect("valid JSON output");
        assert_eq!(parsed["editor.fontSize"], 14);
        assert_eq!(parsed["note"], "https://example.com/a/*not-a-comment*/");
        assert_eq!(parsed["servers"]["other"]["command"], "node");
        assert_eq!(parsed["servers"]["obsidian"]["command"], "obsidian-mcp");

        let unterminated = merge_json_server_config(
            Some("{ /* unterminated "),
            "servers",
            "obsidian",
            serde_json::json!({}),
        )
        .expect_err("unterminated block comment must fail");
        assert_eq!(unterminated.code, crate::error::ErrorCode::ValidationError);
    }

    #[test]
    fn merge_toml_codex_handles_multiline_strings_arrays_quotes_and_preserves_siblings() {
        let initial = concat!(
            "prompt = \"\"\"\n",
            "[mcp_servers.obsidian]\n",
            "command = \"decoy-in-multiline-basic\"\n",
            "\"\"\"\n",
            "literal = '''\n",
            "[mcp_servers.obsidian]\n",
            "command = \"decoy-in-multiline-literal\"\n",
            "'''\n",
            "decoy_array = [\n",
            "  \"[mcp_servers.obsidian]\",\n",
            "]\n\n",
            "[ mcp_servers . \"obsidian\" ] # user comment\n",
            "env = { OBSIDIAN_TOKEN = \"secret\" }\n",
            "command = \"old-bin\"\n",
            "args = [\n",
            "  \"--vault\",\n",
            "  \"[not_a_section]\",\n",
            "]\n",
            "startup_timeout_sec = 45\n\n",
            "[mcp_servers.obsidian.env]\n",
            "EXTRA = \"1\"\n\n",
            "[mcp_servers.'other']\n",
            "command = \"other-bin\"\n",
        );

        let args = vec!["--all-vaults".to_string(), "--read-only".to_string()];
        let merged = merge_toml_codex_config(Some(initial), "obsidian", "/opt/obsidian-mcp", &args);

        assert!(merged.contains("decoy-in-multiline-basic"));
        assert!(merged.contains("decoy-in-multiline-literal"));
        assert!(merged.contains("\"[mcp_servers.obsidian]\""));
        assert!(merged.contains("env = { OBSIDIAN_TOKEN = \"secret\" }"));
        assert!(merged.contains("startup_timeout_sec = 45"));
        assert!(merged.contains("[mcp_servers.obsidian.env]\nEXTRA = \"1\""));
        assert!(merged.contains("[mcp_servers.'other']\ncommand = \"other-bin\""));
        assert!(!merged.contains("old-bin"));
        assert!(!merged.contains("[not_a_section]"));
        assert!(merged.contains("command = \"/opt/obsidian-mcp\""));
        assert!(merged.contains("args = [\"--all-vaults\", \"--read-only\"]"));
        assert_eq!(merged.matches("startup_timeout_sec = 45").count(), 1);
    }

    #[test]
    fn merge_toml_codex_matches_single_quoted_section_name() {
        let initial = "[mcp_servers.'obsidian']\ntool_timeout_sec = 60\ncommand = \"old\"\n";
        let args = vec!["--read-only".to_string()];
        let merged = merge_toml_codex_config(Some(initial), "obsidian", "obsidian-mcp", &args);
        assert!(merged.contains("tool_timeout_sec = 60"));
        assert!(merged.contains("command = \"obsidian-mcp\""));
        assert!(merged.contains("args = [\"--read-only\"]"));
        assert!(!merged.contains("command = \"old\""));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn read_optional_config_rejects_oversized_and_symlinked_paths() {
        let dir = TempDir::new().unwrap();
        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b' '; MAX_CONFIG_FILE_BYTES + 1]).unwrap();
        let err = read_optional_config_file(&big).expect_err("oversized config must fail");
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        #[cfg(unix)]
        {
            let real = dir.path().join("real.json");
            std::fs::write(&real, b"{}").unwrap();
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let err_link = apply_harness_config_to_path(&link, Harness::Cursor, &sample_opts())
                .expect_err("symlinked target file must fail");
            assert_eq!(err_link.code, crate::error::ErrorCode::PolicyDenied);

            // Symlinked project subdirectory (e.g., .cursor -> outside) must be refused.
            let proj = TempDir::new().unwrap();
            let outside = TempDir::new().unwrap();
            std::os::unix::fs::symlink(outside.path(), proj.path().join(".cursor")).unwrap();
            let mut opts = sample_opts();
            opts.project = true;
            opts.apply = true;
            opts.config_dir_override = Some(proj.path().to_path_buf());
            let err_dir = run_init(InitArgs {
                harness: Harness::Cursor,
                vault: opts.vault,
                all_vaults: opts.all_vaults,
                read_only: opts.read_only,
                command: Some(opts.command),
                project: true,
                apply: true,
                config_dir_override: opts.config_dir_override,
            })
            .expect_err("symlinked project subdirectory must fail");
            assert_eq!(err_dir.code, crate::error::ErrorCode::PolicyDenied);
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn init_all_apply_validates_all_before_writing_any_file() {
        let dir = TempDir::new().unwrap();
        // Put a valid config in ClaudeCode and an invalid JSON config in Zed.
        let claude_path =
            resolve_harness_path(Harness::ClaudeCode, false, Some(dir.path())).unwrap();
        let original_claude = r#"{"mcpServers":{"keep":{"command":"keep-bin"}}}"#;
        std::fs::write(&claude_path, original_claude).unwrap();

        let zed_path = resolve_harness_path(Harness::Zed, false, Some(dir.path())).unwrap();
        std::fs::create_dir_all(zed_path.parent().unwrap()).unwrap();
        std::fs::write(&zed_path, "{broken json").unwrap();

        let err = run_init(InitArgs {
            harness: Harness::All,
            vault: None,
            all_vaults: false,
            read_only: true,
            command: Some("obsidian-mcp".to_string()),
            project: false,
            apply: true,
            config_dir_override: Some(dir.path().to_path_buf()),
        })
        .expect_err("Harness::All --apply must fail on broken Zed config");
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);

        // ClaudeCode must remain completely untouched, and Cursor must not have been created.
        assert_eq!(
            std::fs::read_to_string(&claude_path).unwrap(),
            original_claude
        );
        let cursor_path = resolve_harness_path(Harness::Cursor, false, Some(dir.path())).unwrap();
        assert!(!cursor_path.exists());
    }

    #[test]
    fn renders_claude_code_remote_http_with_type_http() {
        let mut opts = sample_opts();
        opts.url = Some("https://mac-mini.tail.ts.net/mcp".to_string());

        let rendered = render_harness_config(Harness::ClaudeCode, &opts);
        let parsed: Value = serde_json::from_str(&rendered).expect("valid JSON");
        let entry = &parsed["mcpServers"]["obsidian"];
        assert_eq!(entry["type"], "http");
        assert_eq!(entry["url"], "https://mac-mini.tail.ts.net/mcp");
        assert_eq!(
            entry["headers"]["Authorization"],
            "Bearer ${OBSIDIAN_MCP_TOKEN}"
        );
    }
}
