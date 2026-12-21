use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{VaultError, VaultResult};
use crate::index::vector::{Embedder, NoopEmbedder, PotionLocalEmbedder};

pub const DEFAULT_MODEL_ID: &str = "minishlab/potion-base-8M";
pub const DEFAULT_MODEL_BASE_URL: &str =
    "https://huggingface.co/minishlab/potion-base-8M/resolve/main";

pub const MAX_CONFIG_JSON_BYTES: usize = 1024 * 1024;
pub const MAX_TOKENIZER_JSON_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MODEL_SAFETENSORS_BYTES: usize = 64 * 1024 * 1024;

const MAX_REDIRECTS: usize = 5;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

const fn model_files_for_preset(preset: ModelPreset) -> [(&'static str, usize); 3] {
    [
        ("config.json", MAX_CONFIG_JSON_BYTES),
        ("tokenizer.json", MAX_TOKENIZER_JSON_BYTES),
        ("model.safetensors", preset.max_safetensors_bytes()),
    ]
}

/// Supported local embedding model presets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum ModelPreset {
    #[default]
    #[value(name = "potion-base-8m")]
    PotionBase8M,
    #[value(name = "potion-retrieval-32m")]
    PotionRetrieval32M,
    #[value(name = "static-retrieval-mrl")]
    StaticRetrievalMrl,
}

impl ModelPreset {
    /// Hugging Face repository identifier for this model preset.
    pub const fn model_id(self) -> &'static str {
        match self {
            Self::PotionBase8M => "minishlab/potion-base-8M",
            Self::PotionRetrieval32M => "minishlab/potion-retrieval-32M",
            Self::StaticRetrievalMrl => "sentence-transformers/static-retrieval-mrl-en-v1",
        }
    }

    /// Cache directory slug for this model preset.
    pub const fn dir_slug(self) -> &'static str {
        match self {
            Self::PotionBase8M => "potion-base-8M",
            Self::PotionRetrieval32M => "potion-retrieval-32M",
            Self::StaticRetrievalMrl => "static-retrieval-mrl",
        }
    }

    /// Base Hugging Face resolve URL for downloading this model preset.
    pub const fn base_url(self) -> &'static str {
        match self {
            Self::PotionBase8M => "https://huggingface.co/minishlab/potion-base-8M/resolve/main",
            Self::PotionRetrieval32M => {
                "https://huggingface.co/minishlab/potion-retrieval-32M/resolve/main"
            }
            Self::StaticRetrievalMrl => {
                "https://huggingface.co/sentence-transformers/static-retrieval-mrl-en-v1/resolve/main"
            }
        }
    }

    /// Maximum allowed byte size for `model.safetensors` for this model preset.
    pub const fn max_safetensors_bytes(self) -> usize {
        match self {
            Self::PotionBase8M => 64 * 1024 * 1024,
            Self::PotionRetrieval32M | Self::StaticRetrievalMrl => 256 * 1024 * 1024,
        }
    }

    /// Known pinned SHA-256 hex digest for official preset artifacts, when verified.
    pub fn pinned_sha256(self, filename: &str) -> Option<&'static str> {
        match (self, filename) {
            (Self::PotionBase8M, "config.json") => {
                Some("2a6ac0e9aaa356a68a5688070db78fc3a464fefe85d2f06a1905ce3718687553")
            }
            (Self::PotionBase8M, "tokenizer.json") => {
                Some("e67e803f624fb4d67dea1c730d06e1067e1b14d830e2c2202569e3ef0f70bb50")
            }
            (Self::PotionBase8M, "model.safetensors") => {
                Some("f65d0f325faadc1e121c319e2faa41170d3fa07d8c89abd48ca5358d9a223de2")
            }
            _ => None,
        }
    }

    /// Remote relative path candidates for a required local model artifact.
    fn remote_candidates(self, local_filename: &'static str) -> &'static [&'static str] {
        match (self, local_filename) {
            (Self::StaticRetrievalMrl, "config.json") => {
                &["config.json", "config_sentence_transformers.json"]
            }
            (Self::StaticRetrievalMrl, "tokenizer.json") => {
                &["tokenizer.json", "0_StaticEmbedding/tokenizer.json"]
            }
            (Self::StaticRetrievalMrl, "model.safetensors") => {
                &["model.safetensors", "0_StaticEmbedding/model.safetensors"]
            }
            (_, "config.json") => &["config.json"],
            (_, "tokenizer.json") => &["tokenizer.json"],
            (_, "model.safetensors") => &["model.safetensors"],
            _ => &[],
        }
    }

    /// Default OS cache directory for this model preset.
    pub fn default_dir(self) -> VaultResult<PathBuf> {
        default_dir_from_cache(dirs::cache_dir(), self)
    }
}

fn default_dir_from_cache(cache_dir: Option<PathBuf>, preset: ModelPreset) -> VaultResult<PathBuf> {
    let base = cache_dir.ok_or_else(|| {
        VaultError::not_found(
            "Could not determine OS cache directory for model storage; pass --model-dir explicitly",
        )
    })?;
    Ok(base
        .join("obsidian-mcp")
        .join("models")
        .join(preset.dir_slug()))
}

/// CLI arguments for `obsidian-mcp model`.
#[derive(Debug, Clone, Args)]
pub struct ModelArgs {
    #[command(subcommand)]
    pub command: ModelCommand,
}

/// Subcommands under `obsidian-mcp model`.
#[derive(Debug, Clone, Subcommand)]
pub enum ModelCommand {
    /// Inspect local model file presence, byte sizes, and loadability.
    Status {
        /// Custom model directory to inspect (defaults to OS cache directory).
        #[arg(long, value_name = "DIR")]
        model_dir: Option<PathBuf>,
        /// Model preset to inspect.
        #[arg(long, value_enum, default_value_t = ModelPreset::PotionBase8M)]
        model: ModelPreset,
    },
    /// Download a local embedding model from Hugging Face into the local cache directory.
    Download {
        /// Custom target directory for downloaded model files (defaults to OS cache directory).
        #[arg(long, value_name = "DIR")]
        model_dir: Option<PathBuf>,
        /// Model preset to download.
        #[arg(long, value_enum, default_value_t = ModelPreset::PotionBase8M)]
        model: ModelPreset,
        /// Replace an existing target directory even if it contains non-model files.
        #[arg(long)]
        force: bool,
        /// Optional expected SHA-256 digest in `FILENAME=HEX` form (repeatable).
        #[arg(long = "expected-sha256", value_name = "FILE=SHA256")]
        expected_sha256: Vec<String>,
    },
}

/// Metadata for a single model artifact file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelFileInfo {
    pub name: String,
    pub present: bool,
    pub size_bytes: u64,
    pub sha256: Option<String>,
}

/// Summary of local model availability and verification status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelStatus {
    pub model_dir: PathBuf,
    pub model_id: String,
    pub ready: bool,
    pub embedder_dim: Option<usize>,
    pub load_error: Option<String>,
    pub files: Vec<ModelFileInfo>,
}

/// Default OS cache directory for `minishlab/potion-base-8M`.
pub fn default_model_dir() -> VaultResult<PathBuf> {
    ModelPreset::PotionBase8M.default_dir()
}

/// Inspect `dir` for required model files (`config.json`, `tokenizer.json`, `model.safetensors`),
/// their byte sizes and SHA-256 digests, and verify whether [`PotionLocalEmbedder::load_from_dir`] succeeds.
pub fn model_status(dir: &Path) -> ModelStatus {
    model_status_for_preset(dir, ModelPreset::PotionBase8M)
}

/// Inspect `dir` for a specific [`ModelPreset`]'s required model files, byte sizes, SHA-256 digests,
/// and verify whether [`PotionLocalEmbedder::load_from_dir`] succeeds.
pub fn model_status_for_preset(dir: &Path, preset: ModelPreset) -> ModelStatus {
    let model_files = model_files_for_preset(preset);
    let model_id = preset.model_id();
    let mut files = Vec::with_capacity(model_files.len());
    let mut all_present = true;

    for &(name, max_bytes) in &model_files {
        let path = dir.join(name);
        match inspect_model_file(&path, max_bytes) {
            Some((size_bytes, sha256)) => files.push(ModelFileInfo {
                name: name.to_string(),
                present: true,
                size_bytes,
                sha256,
            }),
            None => {
                all_present = false;
                files.push(ModelFileInfo {
                    name: name.to_string(),
                    present: false,
                    size_bytes: 0,
                    sha256: None,
                });
            }
        }
    }

    if !all_present {
        let missing: Vec<&str> = files
            .iter()
            .filter(|f| !f.present)
            .map(|f| f.name.as_str())
            .collect();
        return ModelStatus {
            model_dir: dir.to_path_buf(),
            model_id: model_id.to_string(),
            ready: false,
            embedder_dim: None,
            load_error: Some(format!("missing model file(s): {}", missing.join(", "))),
            files,
        };
    }

    match PotionLocalEmbedder::load_from_dir(dir, model_id) {
        Ok(embedder) => ModelStatus {
            model_dir: dir.to_path_buf(),
            model_id: model_id.to_string(),
            ready: true,
            embedder_dim: Some(embedder.dim()),
            load_error: None,
            files,
        },
        Err(err) => ModelStatus {
            model_dir: dir.to_path_buf(),
            model_id: model_id.to_string(),
            ready: false,
            embedder_dim: None,
            load_error: Some(err.to_string()),
            files,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    normalized: String,
    scheme: String,
    host: String,
    authority: String,
}

fn parse_and_validate_url(
    raw_url: &str,
    require_https: bool,
    allow_query: bool,
) -> VaultResult<ParsedUrl> {
    let trimmed = if allow_query {
        raw_url.trim()
    } else {
        raw_url.trim().trim_end_matches('/')
    };
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_ascii_control() || c.is_whitespace())
    {
        return Err(VaultError::validation(format!(
            "Model download URL is empty or contains invalid whitespace/control characters: '{raw_url}'"
        )));
    }
    if !allow_query && (trimmed.contains('?') || trimmed.contains('#')) {
        return Err(VaultError::validation(format!(
            "Model download base URL must not contain query or fragment components: '{raw_url}'"
        )));
    }
    if trimmed.contains('#') {
        return Err(VaultError::validation(format!(
            "Model download URL must not contain fragment components: '{raw_url}'"
        )));
    }

    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(VaultError::validation(format!(
            "Model download URL must include scheme (got '{raw_url}')"
        )));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err(VaultError::validation(format!(
            "Model download URL must use https:// (got '{raw_url}')"
        )));
    }
    if require_https && scheme != "https" {
        return Err(VaultError::validation(format!(
            "Model download URL must remain https:// (got '{raw_url}')"
        )));
    }

    let auth_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let suffix = &rest[auth_end..];

    if authority.is_empty() {
        return Err(VaultError::validation(format!(
            "Model download URL is missing host authority: '{raw_url}'"
        )));
    }
    if authority.contains('@') {
        return Err(VaultError::validation(format!(
            "Model download URL must not contain userinfo (@): '{raw_url}'"
        )));
    }
    if authority.contains('\\') || authority.contains('%') {
        return Err(VaultError::validation(format!(
            "Model download URL authority contains disallowed characters: '{raw_url}'"
        )));
    }

    let host = if authority.starts_with('[') {
        let Some(close_bracket) = authority.find(']') else {
            return Err(VaultError::validation(format!(
                "Model download URL has unclosed IPv6 literal: '{raw_url}'"
            )));
        };
        let ipv6_host = &authority[..=close_bracket];
        let after = &authority[close_bracket + 1..];
        if !after.is_empty() {
            let Some(port_str) = after.strip_prefix(':') else {
                return Err(VaultError::validation(format!(
                    "Model download URL has invalid authority after IPv6 host: '{raw_url}'"
                )));
            };
            validate_port(port_str, raw_url)?;
        }
        ipv6_host
    } else {
        if authority.contains('[') || authority.contains(']') {
            return Err(VaultError::validation(format!(
                "Model download URL has malformed host brackets: '{raw_url}'"
            )));
        }
        if let Some((host_part, port_str)) = authority.split_once(':') {
            validate_port(port_str, raw_url)?;
            host_part
        } else {
            authority
        }
    };

    if host.is_empty() {
        return Err(VaultError::validation(format!(
            "Model download URL has empty host: '{raw_url}'"
        )));
    }

    let host_lower = host.to_ascii_lowercase();
    if scheme == "http" && host_lower != "127.0.0.1" && host_lower != "[::1]" {
        return Err(VaultError::validation(format!(
            "Model download URL must use https:// unless targeting 127.0.0.1 or [::1] (got '{raw_url}')"
        )));
    }

    let normalized = format!("{scheme}://{authority}{suffix}");
    normalized.parse::<ureq::http::Uri>().map_err(|err| {
        VaultError::validation(format!("Invalid model download URL '{raw_url}': {err}"))
    })?;

    Ok(ParsedUrl {
        normalized,
        scheme,
        host: host_lower,
        authority: authority.to_string(),
    })
}

fn validate_port(port_str: &str, raw_url: &str) -> VaultResult<u16> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(VaultError::validation(format!(
            "Model download URL has invalid port '{port_str}' in '{raw_url}'"
        )));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        VaultError::validation(format!(
            "Model download URL port out of range '{port_str}' in '{raw_url}'"
        ))
    })?;
    if port == 0 {
        return Err(VaultError::validation(format!(
            "Model download URL port must be non-zero in '{raw_url}'"
        )));
    }
    Ok(port)
}

/// Validate a model download base URL, requiring HTTPS unless it is an explicit loopback test URL.
fn validate_base_url(base_url: &str) -> VaultResult<(ParsedUrl, bool)> {
    let parsed = parse_and_validate_url(base_url, false, false)?;
    let https_only = parsed.scheme == "https";
    Ok((parsed, https_only))
}

fn is_hf_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("huggingface.co")
        || host.ends_with(".huggingface.co")
        || host.eq_ignore_ascii_case("hf.co")
        || host.ends_with(".hf.co")
}

fn is_allowed_redirect_host(base_host: &str, target_host: &str) -> bool {
    if target_host.eq_ignore_ascii_case(base_host) {
        return true;
    }
    is_hf_host(base_host) && is_hf_host(target_host)
}

fn resolve_and_validate_redirect(
    current: &ParsedUrl,
    location: &str,
    base_host: &str,
    https_only: bool,
) -> VaultResult<ParsedUrl> {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        return Err(VaultError::validation("Redirect Location header is empty"));
    }

    let candidate = if trimmed.starts_with("//") {
        format!("{}:{trimmed}", current.scheme)
    } else if trimmed.starts_with('/') {
        format!("{}://{}{trimmed}", current.scheme, current.authority)
    } else if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        return Err(VaultError::validation(format!(
            "Unsupported relative redirect Location '{trimmed}'"
        )));
    };

    let parsed = parse_and_validate_url(&candidate, https_only, true)?;
    if !is_allowed_redirect_host(base_host, &parsed.host) {
        return Err(VaultError::policy_denied(format!(
            "Refusing redirect from '{}' to disallowed host '{}'",
            base_host, parsed.host
        )));
    }
    Ok(parsed)
}

/// Download `minishlab/potion-base-8M` files into a private staging directory, verify
/// bounded sizes and [`PotionLocalEmbedder::load_from_dir`], and atomically commit to `target_dir`.
pub fn download_potion_base_8m(
    target_dir: &Path,
    base_url_override: Option<&str>,
) -> VaultResult<ModelStatus> {
    download_model_preset(target_dir, ModelPreset::PotionBase8M, base_url_override)
}

/// Download files for the requested [`ModelPreset`] into a private staging directory, verify
/// bounded sizes and [`PotionLocalEmbedder::load_from_dir`], and atomically commit to `target_dir`.
pub fn download_model_preset(
    target_dir: &Path,
    preset: ModelPreset,
    base_url_override: Option<&str>,
) -> VaultResult<ModelStatus> {
    download_model_preset_with_options(
        target_dir,
        preset,
        base_url_override,
        false,
        &BTreeMap::new(),
    )
}

/// Download files for the requested [`ModelPreset`] with explicit overwrite and SHA-256 options.
pub fn download_model_preset_with_options(
    target_dir: &Path,
    preset: ModelPreset,
    base_url_override: Option<&str>,
    force: bool,
    expected_sha256_overrides: &BTreeMap<String, String>,
) -> VaultResult<ModelStatus> {
    let raw_base = base_url_override.unwrap_or_else(|| preset.base_url());
    let (base_parsed, https_only) = validate_base_url(raw_base)?;
    let enforce_pinned_sha256 = base_url_override.is_none();

    validate_target_dir_for_commit(target_dir, force)?;

    let parent = target_dir.parent().ok_or_else(|| {
        VaultError::validation(format!(
            "Target model directory has no parent directory: {}",
            target_dir.display()
        ))
    })?;
    ensure_parent_dirs(parent)?;

    let staging_dir = create_staging_dir(parent, preset.dir_slug())?;
    let result = download_into_staging(
        &staging_dir,
        &base_parsed,
        https_only,
        preset,
        enforce_pinned_sha256,
        expected_sha256_overrides,
    );
    if let Err(err) = result {
        remove_dir_best_effort(&staging_dir);
        return Err(err);
    }

    if let Err(err) = PotionLocalEmbedder::load_from_dir(&staging_dir, preset.model_id()) {
        remove_dir_best_effort(&staging_dir);
        return Err(VaultError::validation(format!(
            "Downloaded model files failed local verification: {err}"
        )));
    }

    commit_staging_dir(&staging_dir, target_dir, preset.dir_slug(), force)?;
    Ok(model_status_for_preset(target_dir, preset))
}

enum FetchOutcome {
    Ok(ureq::http::Response<ureq::Body>),
    NotFound,
}

fn fetch_with_validated_redirects(
    agent: &ureq::Agent,
    initial_url: &ParsedUrl,
    base_host: &str,
    https_only: bool,
) -> VaultResult<FetchOutcome> {
    let mut current = initial_url.clone();
    for _ in 0..=MAX_REDIRECTS {
        let response = agent.get(&current.normalized).call().map_err(|err| {
            VaultError::internal(format!(
                "Failed to download '{}': {err}",
                current.normalized
            ))
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(FetchOutcome::Ok(response));
        }
        if status.as_u16() == 404 {
            return Ok(FetchOutcome::NotFound);
        }
        if status.is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    VaultError::internal(format!(
                        "Redirect status {} from '{}' missing Location header",
                        status.as_u16(),
                        current.normalized
                    ))
                })?;
            current = resolve_and_validate_redirect(&current, location, base_host, https_only)?;
            continue;
        }
        return Err(VaultError::internal(format!(
            "Failed to download '{}': HTTP {}",
            current.normalized,
            status.as_u16()
        )));
    }

    Err(VaultError::internal(format!(
        "Too many redirects while downloading '{}'",
        initial_url.normalized
    )))
}

fn verify_expected_sha256(filename: &str, actual_hex: &str, expected_hex: &str) -> VaultResult<()> {
    if !actual_hex.eq_ignore_ascii_case(expected_hex) {
        return Err(VaultError::validation(format!(
            "SHA-256 mismatch for '{filename}': expected {expected_hex}, got {actual_hex}"
        )));
    }
    Ok(())
}

fn download_into_staging(
    staging_dir: &Path,
    base_parsed: &ParsedUrl,
    https_only: bool,
    preset: ModelPreset,
    enforce_pinned_sha256: bool,
    expected_sha256_overrides: &BTreeMap<String, String>,
) -> VaultResult<()> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .https_only(https_only)
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    for &(filename, max_bytes) in &model_files_for_preset(preset) {
        let candidates = preset.remote_candidates(filename);
        let mut fetched_response = None;
        for &remote_rel in candidates {
            let candidate_url = format!("{}/{remote_rel}", base_parsed.normalized);
            let parsed_url = parse_and_validate_url(&candidate_url, https_only, false)?;
            match fetch_with_validated_redirects(
                &agent,
                &parsed_url,
                &base_parsed.host,
                https_only,
            )? {
                FetchOutcome::Ok(resp) => {
                    fetched_response = Some(resp);
                    break;
                }
                FetchOutcome::NotFound => continue,
            }
        }

        let mut response = fetched_response.ok_or_else(|| {
            VaultError::internal(format!(
                "Failed to download '{filename}' from '{}': HTTP 404 Not Found",
                base_parsed.normalized
            ))
        })?;

        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok());
        check_content_length(content_length, max_bytes, filename)?;

        let bytes = read_bounded_bytes(response.body_mut().as_reader(), max_bytes, filename)?;

        let digest = sha256_hex(&bytes);
        if let Some(expected) = expected_sha256_overrides.get(filename) {
            verify_expected_sha256(filename, &digest, expected)?;
        } else if enforce_pinned_sha256 && let Some(pinned) = preset.pinned_sha256(filename) {
            verify_expected_sha256(filename, &digest, pinned)?;
        }

        let dest = staging_dir.join(filename);
        write_private_file(&dest, &bytes)?;
        println!(
            "Downloaded {filename} ({} bytes, sha256={digest})",
            bytes.len()
        );
    }

    Ok(())
}

fn check_content_length(
    header_val: Option<&str>,
    max_bytes: usize,
    filename: &str,
) -> VaultResult<()> {
    if let Some(raw) = header_val
        && let Ok(declared) = raw.trim().parse::<u64>()
        && declared > max_bytes as u64
    {
        return Err(VaultError::limit_exceeded(format!(
            "Remote file '{filename}' Content-Length ({declared} bytes) exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(())
}

fn read_bounded_bytes<R: Read>(
    reader: R,
    max_bytes: usize,
    filename: &str,
) -> VaultResult<Vec<u8>> {
    let mut bounded = reader.take(max_bytes as u64 + 1);
    let mut bytes = Vec::new();
    bounded.read_to_end(&mut bytes).map_err(|err| {
        VaultError::internal(format!("Failed reading body for '{filename}': {err}"))
    })?;
    if bytes.len() > max_bytes {
        return Err(VaultError::limit_exceeded(format!(
            "Downloaded file '{filename}' exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(bytes)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[allow(clippy::disallowed_methods)]
fn inspect_model_file(path: &Path, max_bytes: usize) -> Option<(u64, Option<String>)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let size = meta.len();
    let sha256 = if size <= max_bytes as u64 {
        let file = std::fs::File::open(path).ok()?;
        let mut bounded = file.take(max_bytes as u64 + 1);
        let mut buf = Vec::with_capacity((size as usize).min(max_bytes));
        bounded.read_to_end(&mut buf).ok()?;
        if buf.len() > max_bytes {
            None
        } else {
            Some(sha256_hex(&buf))
        }
    } else {
        None
    };
    Some((size, sha256))
}

#[allow(clippy::disallowed_methods)]
fn ensure_parent_dirs(parent: &Path) -> VaultResult<()> {
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent).map_err(|e| {
            VaultError::internal(format!(
                "Failed to create model parent directory {}: {e}",
                parent.display()
            ))
        })?;
        // Restrict our own `obsidian-mcp` and `models` directories when present in the path.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(name) = parent.file_name().and_then(|s| s.to_str())
                && (name == "models" || name == "obsidian-mcp")
            {
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
    }
    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn create_staging_dir(parent: &Path, slug: &str) -> VaultResult<PathBuf> {
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = parent.join(format!(".staging-{slug}-{pid}-{seq}"));
        match std::fs::create_dir(&staging) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Err(e) =
                        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))
                    {
                        let _ = std::fs::remove_dir_all(&staging);
                        return Err(VaultError::internal(format!(
                            "Failed to set staging directory permissions: {e}"
                        )));
                    }
                }
                return Ok(staging);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(VaultError::internal(format!(
                    "Failed to create model staging directory {}: {e}",
                    staging.display()
                )));
            }
        }
    }
    Err(VaultError::internal(
        "Exhausted attempts to create model staging directory",
    ))
}

#[allow(clippy::disallowed_methods)]
fn write_private_file(path: &Path, bytes: &[u8]) -> VaultResult<()> {
    use std::io::Write as _;

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(path).map_err(|e| {
        VaultError::internal(format!(
            "Failed to create model file {}: {e}",
            path.display()
        ))
    })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            VaultError::internal(format!(
                "Failed to write model file {}: {e}",
                path.display()
            ))
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| {
                VaultError::internal(format!(
                    "Failed to set permissions on model file {}: {e}",
                    path.display()
                ))
            })?;
    }
    Ok(())
}

fn is_known_model_artifact(name: &std::ffi::OsStr) -> bool {
    let Some(s) = name.to_str() else {
        return false;
    };
    matches!(
        s,
        "config.json"
            | "config_sentence_transformers.json"
            | "tokenizer.json"
            | "tokenizer_config.json"
            | "special_tokens_map.json"
            | "vocab.txt"
            | "modules.json"
            | "model.safetensors"
            | "README.md"
            | ".gitattributes"
    ) || s.starts_with(".obsidian-mcp")
}

#[allow(clippy::disallowed_methods)]
fn validate_target_dir_for_commit(target_dir: &Path, force: bool) -> VaultResult<()> {
    let meta = match std::fs::symlink_metadata(target_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(VaultError::internal(format!(
                "Failed to inspect target model directory {}: {e}",
                target_dir.display()
            )));
        }
    };

    if meta.file_type().is_symlink() {
        return Err(VaultError::policy_denied(format!(
            "Refusing to overwrite symlinked model directory: {}",
            target_dir.display()
        )));
    }
    if !meta.is_dir() {
        return Err(VaultError::validation(format!(
            "Target model path exists and is not a directory: {}",
            target_dir.display()
        )));
    }
    if force {
        return Ok(());
    }

    let entries = std::fs::read_dir(target_dir).map_err(|e| {
        VaultError::internal(format!(
            "Failed to read existing target directory {}: {e}",
            target_dir.display()
        ))
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| {
            VaultError::internal(format!(
                "Failed reading entry in {}: {e}",
                target_dir.display()
            ))
        })?;
        let file_type = entry.file_type().map_err(|e| {
            VaultError::internal(format!(
                "Failed inspecting entry in {}: {e}",
                target_dir.display()
            ))
        })?;
        if file_type.is_symlink()
            || file_type.is_dir()
            || !is_known_model_artifact(&entry.file_name())
        {
            return Err(VaultError::validation(format!(
                "Target directory {} contains non-model files or subdirectories; pass --force to replace",
                target_dir.display()
            )));
        }
    }
    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn commit_staging_dir(
    staging_dir: &Path,
    target_dir: &Path,
    slug: &str,
    force: bool,
) -> VaultResult<()> {
    if let Err(err) = validate_target_dir_for_commit(target_dir, force) {
        remove_dir_best_effort(staging_dir);
        return Err(err);
    }

    let parent = target_dir.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let backup_dir = parent.join(format!(".backup-{slug}-{pid}-{seq}"));

    let had_existing = std::fs::symlink_metadata(target_dir).is_ok();
    if had_existing {
        std::fs::rename(target_dir, &backup_dir).map_err(|e| {
            remove_dir_best_effort(staging_dir);
            VaultError::internal(format!(
                "Failed to move existing model directory aside: {e}"
            ))
        })?;
    }

    if let Err(e) = std::fs::rename(staging_dir, target_dir) {
        if had_existing {
            let _ = std::fs::rename(&backup_dir, target_dir);
        }
        remove_dir_best_effort(staging_dir);
        return Err(VaultError::internal(format!(
            "Failed to promote staged model directory {}: {e}",
            target_dir.display()
        )));
    }

    if had_existing {
        remove_dir_best_effort(&backup_dir);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(target_dir, std::fs::Permissions::from_mode(0o700));
    }

    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn remove_dir_best_effort(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

fn parse_expected_sha256_args(entries: &[String]) -> VaultResult<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let Some((name_raw, hex_raw)) = entry.split_once('=') else {
            return Err(VaultError::validation(format!(
                "Invalid --expected-sha256 '{entry}'; expected FILENAME=HEX"
            )));
        };
        let name = name_raw.trim();
        if !matches!(name, "config.json" | "tokenizer.json" | "model.safetensors") {
            return Err(VaultError::validation(format!(
                "Unsupported filename '{name}' in --expected-sha256"
            )));
        }
        let hex = hex_raw.trim();
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(VaultError::validation(format!(
                "Invalid SHA-256 hex digest for '{name}': expected 64 hex characters"
            )));
        }
        map.insert(name.to_string(), hex.to_ascii_lowercase());
    }
    Ok(map)
}

/// Execute `obsidian-mcp model <status|download>`.
pub fn run_model(args: ModelArgs) -> VaultResult<()> {
    match args.command {
        ModelCommand::Status { model_dir, model } => {
            let dir = match model_dir {
                Some(d) => d,
                None => model.default_dir()?,
            };
            let status = model_status_for_preset(&dir, model);
            println!("Model ID:  {}", status.model_id);
            println!("Model Dir: {}", status.model_dir.display());
            println!("Ready:     {}", status.ready);
            if let Some(dim) = status.embedder_dim {
                println!("Dim:       {dim}");
            }
            if let Some(err) = &status.load_error {
                println!("Status:    {err}");
            }
            for file in &status.files {
                let sha = file.sha256.as_deref().unwrap_or("-");
                println!(
                    "  - {:<18} present={:<5} bytes={:<10} sha256={sha}",
                    file.name, file.present, file.size_bytes
                );
            }
            Ok(())
        }
        ModelCommand::Download {
            model_dir,
            model,
            force,
            expected_sha256,
        } => {
            let dir = match model_dir {
                Some(d) => d,
                None => model.default_dir()?,
            };
            let expected_map = parse_expected_sha256_args(&expected_sha256)?;
            println!("Downloading {} into {}...", model.model_id(), dir.display());
            let status =
                download_model_preset_with_options(&dir, model, None, force, &expected_map)?;
            println!(
                "Model ready: {} (dim={})",
                status.model_dir.display(),
                status.embedder_dim.unwrap_or(0)
            );
            Ok(())
        }
    }
}

/// Resolve the local semantic embedding model from `model_dir_override` or the OS cache directory,
/// falling back to [`NoopEmbedder`] (BM25F + Graph mode) if no valid model is available.
pub fn resolve_local_embedder(model_dir_override: Option<&Path>) -> Arc<dyn Embedder> {
    if let Some(dir) = model_dir_override {
        if dir.is_dir() {
            let model_id = resolve_model_id_for_dir(dir);
            match PotionLocalEmbedder::load_from_dir(dir, &model_id) {
                Ok(embedder) => return Arc::new(embedder),
                Err(err) => {
                    eprintln!(
                        "obsidian-mcp: local embedding model not loaded ({err}); using BM25F + Graph mode"
                    );
                }
            }
        }

        return Arc::new(NoopEmbedder);
    }

    for preset in [
        ModelPreset::PotionRetrieval32M,
        ModelPreset::StaticRetrievalMrl,
        ModelPreset::PotionBase8M,
    ] {
        let Ok(candidate_dir) = preset.default_dir() else {
            continue;
        };
        if candidate_dir.is_dir() {
            match PotionLocalEmbedder::load_from_dir(&candidate_dir, preset.model_id()) {
                Ok(embedder) => return Arc::new(embedder),
                Err(err) => {
                    eprintln!(
                        "obsidian-mcp: local embedding model {} not loaded ({err}); trying fallback",
                        preset.model_id()
                    );
                }
            }
        }
    }

    Arc::new(NoopEmbedder)
}

#[allow(clippy::disallowed_methods)]
fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bounded = file.take(max_bytes as u64 + 1);
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    bounded.read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

#[allow(clippy::disallowed_methods)]
fn file_byte_len(path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    Some(meta.len())
}

fn identify_model_label(
    dir: &Path,
    config_bytes: Option<&[u8]>,
    is_st_layout: bool,
) -> &'static str {
    if let Some(raw) = config_bytes
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw)
    {
        for key in ["model_id", "_name_or_path", "name_or_path"] {
            if let Some(s) = val.get(key).and_then(serde_json::Value::as_str) {
                let lower = s.to_ascii_lowercase();
                if lower.contains("potion-retrieval-32m") {
                    return ModelPreset::PotionRetrieval32M.model_id();
                }
                if lower.contains("static-retrieval-mrl") {
                    return ModelPreset::StaticRetrievalMrl.model_id();
                }
                if lower.contains("potion-base-8m") {
                    return ModelPreset::PotionBase8M.model_id();
                }
            }
        }

        let model_type = val.get("model_type").and_then(serde_json::Value::as_str);
        let hidden_dim = val
            .get("hidden_dim")
            .or_else(|| val.get("apply_pca"))
            .and_then(serde_json::Value::as_u64);
        if hidden_dim == Some(1024) {
            return ModelPreset::StaticRetrievalMrl.model_id();
        }
        if model_type == Some("model2vec") && hidden_dim == Some(512) {
            return ModelPreset::PotionRetrieval32M.model_id();
        }
        if model_type == Some("model2vec") && hidden_dim == Some(256) {
            return ModelPreset::PotionBase8M.model_id();
        }
    }

    if dir.ends_with(ModelPreset::PotionRetrieval32M.dir_slug()) {
        ModelPreset::PotionRetrieval32M.model_id()
    } else if dir.ends_with(ModelPreset::StaticRetrievalMrl.dir_slug())
        || dir.ends_with("static-retrieval-mrl-en-v1")
        || is_st_layout
    {
        ModelPreset::StaticRetrievalMrl.model_id()
    } else if dir.ends_with(ModelPreset::PotionBase8M.dir_slug()) {
        ModelPreset::PotionBase8M.model_id()
    } else {
        "custom-local-model"
    }
}

fn resolve_model_id_for_dir(dir: &Path) -> String {
    let config_path = dir.join("config.json");
    let st_config_path = dir.join("config_sentence_transformers.json");
    let (config_bytes, is_st_layout) =
        match read_bounded_regular_file(&config_path, MAX_CONFIG_JSON_BYTES) {
            Some(bytes) => (Some(bytes), false),
            None => match read_bounded_regular_file(&st_config_path, MAX_CONFIG_JSON_BYTES) {
                Some(bytes) => (Some(bytes), true),
                None => (None, dir.join("0_StaticEmbedding").is_dir()),
            },
        };

    let tokenizer_bytes =
        read_bounded_regular_file(&dir.join("tokenizer.json"), MAX_TOKENIZER_JSON_BYTES).or_else(
            || {
                read_bounded_regular_file(
                    &dir.join("0_StaticEmbedding").join("tokenizer.json"),
                    MAX_TOKENIZER_JSON_BYTES,
                )
            },
        );
    let safetensors_len = file_byte_len(&dir.join("model.safetensors"))
        .or_else(|| file_byte_len(&dir.join("0_StaticEmbedding").join("model.safetensors")));

    let label = identify_model_label(dir, config_bytes.as_deref(), is_st_layout);

    for preset in [
        ModelPreset::PotionBase8M,
        ModelPreset::PotionRetrieval32M,
        ModelPreset::StaticRetrievalMrl,
    ] {
        if preset.default_dir().ok().as_deref() == Some(dir) && label == preset.model_id() {
            return label.to_string();
        }
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"config:");
    if let Some(cfg) = &config_bytes {
        hasher.update(&(cfg.len() as u64).to_le_bytes());
        hasher.update(cfg);
    } else {
        hasher.update(&0_u64.to_le_bytes());
    }
    hasher.update(b"tokenizer:");
    if let Some(tok) = &tokenizer_bytes {
        hasher.update(&(tok.len() as u64).to_le_bytes());
        hasher.update(tok);
    } else {
        hasher.update(&0_u64.to_le_bytes());
    }
    hasher.update(b"safetensors_len:");
    hasher.update(&safetensors_len.unwrap_or(0).to_le_bytes());

    let digest_hex = hasher.finalize().to_hex();
    let fp = &digest_hex.as_str()[..16];
    format!("{label}#{fp}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;

    #[test]
    fn default_model_dir_ends_with_potion_base_8m() {
        let dir = default_model_dir().expect("default cache dir");
        assert!(dir.ends_with(Path::new("obsidian-mcp/models/potion-base-8M")));
    }

    #[test]
    fn default_dir_returns_error_when_cache_dir_unavailable() {
        let err = default_dir_from_cache(None, ModelPreset::PotionBase8M)
            .expect_err("missing cache dir must return error");
        assert_eq!(err.code, crate::error::ErrorCode::NotFound);
    }

    #[test]
    fn model_preset_metadata_and_default_dirs_are_distinct() {
        assert_eq!(
            ModelPreset::PotionBase8M.model_id(),
            "minishlab/potion-base-8M"
        );
        assert_eq!(ModelPreset::PotionBase8M.dir_slug(), "potion-base-8M");
        assert_eq!(
            ModelPreset::PotionBase8M.base_url(),
            "https://huggingface.co/minishlab/potion-base-8M/resolve/main"
        );
        assert_eq!(
            ModelPreset::PotionBase8M.max_safetensors_bytes(),
            64 * 1024 * 1024
        );
        assert!(
            ModelPreset::PotionBase8M
                .default_dir()
                .unwrap()
                .ends_with(Path::new("obsidian-mcp/models/potion-base-8M"))
        );

        assert_eq!(
            ModelPreset::PotionRetrieval32M.model_id(),
            "minishlab/potion-retrieval-32M"
        );
        assert_eq!(
            ModelPreset::PotionRetrieval32M.dir_slug(),
            "potion-retrieval-32M"
        );
        assert_eq!(
            ModelPreset::PotionRetrieval32M.base_url(),
            "https://huggingface.co/minishlab/potion-retrieval-32M/resolve/main"
        );
        assert_eq!(
            ModelPreset::PotionRetrieval32M.max_safetensors_bytes(),
            256 * 1024 * 1024
        );
        assert!(
            ModelPreset::PotionRetrieval32M
                .default_dir()
                .unwrap()
                .ends_with(Path::new("obsidian-mcp/models/potion-retrieval-32M"))
        );

        assert_eq!(
            ModelPreset::StaticRetrievalMrl.model_id(),
            "sentence-transformers/static-retrieval-mrl-en-v1"
        );
        assert_eq!(
            ModelPreset::StaticRetrievalMrl.dir_slug(),
            "static-retrieval-mrl"
        );
        assert_eq!(
            ModelPreset::StaticRetrievalMrl.base_url(),
            "https://huggingface.co/sentence-transformers/static-retrieval-mrl-en-v1/resolve/main"
        );
        assert_eq!(
            ModelPreset::StaticRetrievalMrl.max_safetensors_bytes(),
            256 * 1024 * 1024
        );
        assert!(
            ModelPreset::StaticRetrievalMrl
                .default_dir()
                .unwrap()
                .ends_with(Path::new("obsidian-mcp/models/static-retrieval-mrl"))
        );
    }

    #[test]
    fn model_status_reports_missing_files_on_empty_dir() {
        let dir = TempDir::new().unwrap();
        let status = model_status(dir.path());
        assert_eq!(status.model_id, "minishlab/potion-base-8M");
        assert!(!status.ready);
        assert!(status.embedder_dim.is_none());
        assert!(
            status
                .load_error
                .as_deref()
                .unwrap_or("")
                .contains("missing model file")
        );
        assert_eq!(status.files.len(), 3);
        assert!(status.files.iter().all(|f| !f.present));

        let status_32m = model_status_for_preset(dir.path(), ModelPreset::PotionRetrieval32M);
        assert_eq!(status_32m.model_id, "minishlab/potion-retrieval-32M");
        assert!(!status_32m.ready);
        assert!(status_32m.embedder_dim.is_none());

        let status_mrl = model_status_for_preset(dir.path(), ModelPreset::StaticRetrievalMrl);
        assert_eq!(
            status_mrl.model_id,
            "sentence-transformers/static-retrieval-mrl-en-v1"
        );
        assert!(!status_mrl.ready);
        assert!(status_mrl.embedder_dim.is_none());
    }

    #[test]
    fn rejects_non_https_non_loopback_and_malformed_urls() {
        let dir = TempDir::new().unwrap();
        for bad in [
            "http://example.com/model",
            "file:///tmp/model",
            "http://127.0.0.1.evil.com/model",
            "http://user@127.0.0.1:8080/model",
            "https://user@huggingface.co/model",
            "http://127.0.0.1:99999/model",
            "http://127.0.0.1:0/model",
            "http://localhost:8080/model",
            "http://[::1]:bad/model",
        ] {
            let err = download_potion_base_8m(dir.path(), Some(bad)).unwrap_err_or_panic(bad);
            assert_eq!(err.code, crate::error::ErrorCode::ValidationError);
        }

        assert!(validate_base_url("http://127.0.0.1:8080/model").is_ok());
        assert!(validate_base_url("http://[::1]:8080/model").is_ok());
        assert!(validate_base_url("http://[::1]").is_ok());
        assert!(
            validate_base_url("https://huggingface.co/minishlab/potion-base-8M/resolve/main")
                .is_ok()
        );
    }

    trait ExpectErrHelper<T> {
        fn unwrap_err_or_panic(self, input: &str) -> VaultError;
    }

    impl<T> ExpectErrHelper<T> for VaultResult<T> {
        fn unwrap_err_or_panic(self, input: &str) -> VaultError {
            match self {
                Ok(_) => panic!("expected URL '{input}' to fail validation"),
                Err(e) => e,
            }
        }
    }

    #[test]
    fn validates_redirect_targets_against_allowed_hosts() {
        let hf = parse_and_validate_url(
            "https://huggingface.co/minishlab/potion-base-8M/resolve/main/model.safetensors",
            true,
            false,
        )
        .unwrap();
        assert!(
            resolve_and_validate_redirect(
                &hf,
                "https://cas-bridge.xethub.hf.co/obj?sig=abc",
                &hf.host,
                true
            )
            .is_ok()
        );
        assert!(resolve_and_validate_redirect(&hf, "/api/resolve/x", &hf.host, true).is_ok());
        assert!(
            resolve_and_validate_redirect(&hf, "https://evil.example/payload", &hf.host, true)
                .is_err()
        );
        assert!(
            resolve_and_validate_redirect(&hf, "http://huggingface.co/downgrade", &hf.host, true)
                .is_err()
        );

        let local = parse_and_validate_url("http://127.0.0.1:8080/model.safetensors", false, false)
            .unwrap();
        assert!(
            resolve_and_validate_redirect(
                &local,
                "http://169.254.169.254/latest",
                &local.host,
                false
            )
            .is_err()
        );
        assert!(
            resolve_and_validate_redirect(&local, "http://[::1]:8080/other", &local.host, false)
                .is_err()
        );
        assert!(
            resolve_and_validate_redirect(&local, "http://127.0.0.1:8080/next", &local.host, false)
                .is_ok()
        );
    }

    #[test]
    fn bounded_reader_and_content_length_enforce_max_bytes() {
        let exact = vec![b'x'; 16];
        let read = read_bounded_bytes(Cursor::new(exact.clone()), 16, "config.json")
            .expect("exact limit should pass");
        assert_eq!(read.len(), 16);

        let over = vec![b'x'; 17];
        let err = read_bounded_bytes(Cursor::new(over), 16, "config.json")
            .expect_err("over limit should fail");
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        check_content_length(Some("16"), 16, "config.json").expect("exact content-length");
        let err2 = check_content_length(Some("17"), 16, "config.json")
            .expect_err("oversized content-length");
        assert_eq!(err2.code, crate::error::ErrorCode::LimitExceeded);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn inspect_model_file_bounds_reads_and_rejects_symlinks() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.json");
        std::fs::write(&file, b"{}").unwrap();
        let (size, sha) = inspect_model_file(&file, 16).expect("small file");
        assert_eq!(size, 2);
        assert!(sha.is_some());

        let (big_size, big_sha) = inspect_model_file(&file, 1).expect("oversized file");
        assert_eq!(big_size, 2);
        assert!(big_sha.is_none());

        #[cfg(unix)]
        {
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(inspect_model_file(&link, 16).is_none());
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn commit_staging_refuses_non_model_target_unless_forced() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("user-docs");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("important.md"), b"keep me").unwrap();

        let staging = create_staging_dir(dir.path(), ModelPreset::PotionBase8M.dir_slug()).unwrap();
        write_private_file(&staging.join("config.json"), b"{}").unwrap();

        let err = commit_staging_dir(
            &staging,
            &target,
            ModelPreset::PotionBase8M.dir_slug(),
            false,
        )
        .expect_err("must refuse removing non-model directory without --force");
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);
        assert!(target.join("important.md").is_file());

        // Known model files may be replaced cleanly without --force.
        let model_target = dir.path().join("existing-model");
        std::fs::create_dir(&model_target).unwrap();
        std::fs::write(model_target.join("config.json"), b"old").unwrap();
        let staging2 =
            create_staging_dir(dir.path(), ModelPreset::PotionBase8M.dir_slug()).unwrap();
        write_private_file(&staging2.join("config.json"), b"new").unwrap();
        commit_staging_dir(
            &staging2,
            &model_target,
            ModelPreset::PotionBase8M.dir_slug(),
            false,
        )
        .expect("model-only dir replaces cleanly");
        assert_eq!(
            std::fs::read_to_string(model_target.join("config.json")).unwrap(),
            "new"
        );

        // Non-model directory succeeds when force=true.
        let staging3 =
            create_staging_dir(dir.path(), ModelPreset::PotionBase8M.dir_slug()).unwrap();
        write_private_file(&staging3.join("config.json"), b"forced").unwrap();
        commit_staging_dir(
            &staging3,
            &target,
            ModelPreset::PotionBase8M.dir_slug(),
            true,
        )
        .expect("forced commit succeeds");
        assert_eq!(
            std::fs::read_to_string(target.join("config.json")).unwrap(),
            "forced"
        );
    }

    #[test]
    fn verify_expected_sha256_detects_mismatch_and_match() {
        let expected = "2a6ac0e9aaa356a68a5688070db78fc3a464fefe85d2f06a1905ce3718687553";
        verify_expected_sha256("config.json", expected, expected).unwrap();
        let err = verify_expected_sha256(
            "config.json",
            "0000000000000000000000000000000000000000000000000000000000000000",
            expected,
        )
        .expect_err("mismatch must fail");
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn staging_and_private_file_set_restricted_unix_permissions() {
        let dir = TempDir::new().unwrap();
        let staging = create_staging_dir(dir.path(), ModelPreset::PotionBase8M.dir_slug())
            .expect("create staging");
        let file_path = staging.join("config.json");
        write_private_file(&file_path, b"{}").expect("write private file");
        let target = dir.path().join("potion-base-8M");
        commit_staging_dir(
            &staging,
            &target,
            ModelPreset::PotionBase8M.dir_slug(),
            false,
        )
        .expect("commit staging");

        assert!(target.join("config.json").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(target.join("config.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn resolve_model_id_for_custom_dir_identifies_presets_and_prevents_swap_collisions() {
        let dir = TempDir::new().unwrap();
        let custom = dir.path().join("my-custom-model");
        std::fs::create_dir(&custom).unwrap();
        std::fs::write(
            custom.join("config.json"),
            br#"{"model_type":"model2vec","hidden_dim":256}"#,
        )
        .unwrap();
        std::fs::write(custom.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(custom.join("model.safetensors"), b"weights-v1").unwrap();

        let id1 = resolve_model_id_for_dir(&custom);
        assert!(id1.starts_with("minishlab/potion-base-8M#"));

        // Swapping weights length in the same directory must yield a distinct model_id.
        std::fs::write(
            custom.join("model.safetensors"),
            b"weights-v2-different-len",
        )
        .unwrap();
        let id2 = resolve_model_id_for_dir(&custom);
        assert!(id2.starts_with("minishlab/potion-base-8M#"));
        assert_ne!(id1, id2);

        // Changing config.json to 1024-dim static retrieval identifies StaticRetrievalMrl cleanly.
        std::fs::write(
            custom.join("config.json"),
            br#"{"hidden_dim":1024,"_name_or_path":"sentence-transformers/static-retrieval-mrl-en-v1"}"#,
        )
        .unwrap();
        let id3 = resolve_model_id_for_dir(&custom);
        assert!(id3.starts_with("sentence-transformers/static-retrieval-mrl-en-v1#"));
        assert_ne!(id2, id3);

        // Changing config.json to 512-dim model2vec identifies PotionRetrieval32M cleanly.
        std::fs::write(
            custom.join("config.json"),
            br#"{"model_type":"model2vec","hidden_dim":512}"#,
        )
        .unwrap();
        let id4 = resolve_model_id_for_dir(&custom);
        assert!(id4.starts_with("minishlab/potion-retrieval-32M#"));
        assert_ne!(id3, id4);
    }
}
