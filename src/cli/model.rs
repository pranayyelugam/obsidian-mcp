use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{VaultError, VaultResult};
use crate::index::vector::{Embedder, PotionLocalEmbedder};

pub const DEFAULT_MODEL_ID: &str = "minishlab/potion-base-8M";
pub const DEFAULT_MODEL_BASE_URL: &str =
    "https://huggingface.co/minishlab/potion-base-8M/resolve/main";

pub const MAX_CONFIG_JSON_BYTES: usize = 1024 * 1024;
pub const MAX_TOKENIZER_JSON_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MODEL_SAFETENSORS_BYTES: usize = 64 * 1024 * 1024;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

const fn model_files_for_preset(preset: ModelPreset) -> [(&'static str, usize); 3] {
    [
        ("config.json", MAX_CONFIG_JSON_BYTES),
        ("tokenizer.json", MAX_TOKENIZER_JSON_BYTES),
        ("model.safetensors", preset.max_safetensors_bytes()),
    ]
}

/// Supported local embedding model presets from `minishlab`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum ModelPreset {
    #[default]
    #[value(name = "potion-base-8m")]
    PotionBase8M,
    #[value(name = "potion-retrieval-32m")]
    PotionRetrieval32M,
}

impl ModelPreset {
    /// Hugging Face repository identifier for this model preset.
    pub const fn model_id(self) -> &'static str {
        match self {
            Self::PotionBase8M => "minishlab/potion-base-8M",
            Self::PotionRetrieval32M => "minishlab/potion-retrieval-32M",
        }
    }

    /// Cache directory slug for this model preset.
    pub const fn dir_slug(self) -> &'static str {
        match self {
            Self::PotionBase8M => "potion-base-8M",
            Self::PotionRetrieval32M => "potion-retrieval-32M",
        }
    }

    /// Base Hugging Face resolve URL for downloading this model preset.
    pub const fn base_url(self) -> &'static str {
        match self {
            Self::PotionBase8M => "https://huggingface.co/minishlab/potion-base-8M/resolve/main",
            Self::PotionRetrieval32M => {
                "https://huggingface.co/minishlab/potion-retrieval-32M/resolve/main"
            }
        }
    }

    /// Maximum allowed byte size for `model.safetensors` for this model preset.
    pub const fn max_safetensors_bytes(self) -> usize {
        match self {
            Self::PotionBase8M => 64 * 1024 * 1024,
            Self::PotionRetrieval32M => 256 * 1024 * 1024,
        }
    }

    /// Default OS cache directory for this model preset.
    pub fn default_dir(self) -> PathBuf {
        dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("obsidian-mcp")
            .join("models")
            .join(self.dir_slug())
    }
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
pub fn default_model_dir() -> PathBuf {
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

/// Validate a model download base URL, requiring HTTPS unless it is an explicit loopback test URL.
fn validate_base_url(base_url: &str) -> VaultResult<(String, bool)> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.starts_with("https://") {
        return Ok((trimmed.to_string(), true));
    }
    if trimmed.starts_with("http://127.0.0.1:")
        || trimmed == "http://127.0.0.1"
        || trimmed.starts_with("http://127.0.0.1/")
    {
        return Ok((trimmed.to_string(), false));
    }
    Err(VaultError::validation(format!(
        "Model download URL must use https:// (got '{base_url}')"
    )))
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
    let raw_base = base_url_override.unwrap_or_else(|| preset.base_url());
    let (base_url, https_only) = validate_base_url(raw_base)?;

    let parent = target_dir.parent().ok_or_else(|| {
        VaultError::validation(format!(
            "Target model directory has no parent directory: {}",
            target_dir.display()
        ))
    })?;
    ensure_parent_dirs(parent)?;

    let staging_dir = create_staging_dir(parent, preset.dir_slug())?;
    let result = download_into_staging(&staging_dir, &base_url, https_only, preset);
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

    commit_staging_dir(&staging_dir, target_dir, preset.dir_slug())?;
    Ok(model_status_for_preset(target_dir, preset))
}

fn download_into_staging(
    staging_dir: &Path,
    base_url: &str,
    https_only: bool,
    preset: ModelPreset,
) -> VaultResult<()> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .https_only(https_only)
        .build();
    let agent: ureq::Agent = config.into();

    for &(filename, max_bytes) in &model_files_for_preset(preset) {
        let url = format!("{base_url}/{filename}");
        let mut response = agent
            .get(&url)
            .call()
            .map_err(|err| VaultError::internal(format!("Failed to download '{url}': {err}")))?;

        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok());
        check_content_length(content_length, max_bytes, filename)?;

        let bytes = read_bounded_bytes(response.body_mut().as_reader(), max_bytes, filename)?;

        let digest = sha256_hex(&bytes);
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
        let mut file = std::fs::File::open(path).ok()?;
        let mut buf = Vec::with_capacity(size as usize);
        file.read_to_end(&mut buf).ok()?;
        Some(sha256_hex(&buf))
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

#[allow(clippy::disallowed_methods)]
fn commit_staging_dir(staging_dir: &Path, target_dir: &Path, slug: &str) -> VaultResult<()> {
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

/// Execute `obsidian-mcp model <status|download>`.
pub fn run_model(args: ModelArgs) -> VaultResult<()> {
    match args.command {
        ModelCommand::Status { model_dir, model } => {
            let dir = model_dir.unwrap_or_else(|| model.default_dir());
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
        ModelCommand::Download { model_dir, model } => {
            let dir = model_dir.unwrap_or_else(|| model.default_dir());
            println!("Downloading {} into {}...", model.model_id(), dir.display());
            let status = download_model_preset(&dir, model, None)?;
            println!(
                "Model ready: {} (dim={})",
                status.model_dir.display(),
                status.embedder_dim.unwrap_or(0)
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;

    #[test]
    fn default_model_dir_ends_with_potion_base_8m() {
        let dir = default_model_dir();
        assert!(dir.ends_with(Path::new("obsidian-mcp/models/potion-base-8M")));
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
                .ends_with(Path::new("obsidian-mcp/models/potion-retrieval-32M"))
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
    }

    #[test]
    fn rejects_non_https_non_loopback_urls() {
        let dir = TempDir::new().unwrap();
        let err = download_potion_base_8m(dir.path(), Some("http://example.com/model"))
            .expect_err("plain http to non-loopback must fail");
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);

        let err2 = download_potion_base_8m(dir.path(), Some("file:///tmp/model"))
            .expect_err("file:// scheme must fail");
        assert_eq!(err2.code, crate::error::ErrorCode::ValidationError);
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
    fn staging_and_private_file_set_restricted_unix_permissions() {
        let dir = TempDir::new().unwrap();
        let staging = create_staging_dir(dir.path(), ModelPreset::PotionBase8M.dir_slug())
            .expect("create staging");
        let file_path = staging.join("config.json");
        write_private_file(&file_path, b"{}").expect("write private file");
        let target = dir.path().join("potion-base-8M");
        commit_staging_dir(&staging, &target, ModelPreset::PotionBase8M.dir_slug())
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
}
