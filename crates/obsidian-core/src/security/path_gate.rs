use crate::error::{VaultError, VaultResult};
use regex::Regex;
use std::fmt;
use unicode_normalization::UnicodeNormalization;

/// Maximum allowed length (in bytes and characters) for a validated relative path.
pub const MAX_REL_PATH_LEN: usize = 512;

/// Operation kind for path policy enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathOp {
    ReadText,
    ReadBinary,
    WriteText,
    ListDir,
    Delete,
    MoveSource,
    MoveDest,
}

/// A validated, NFC-normalized relative path inside the vault using `/` separators.
/// Guaranteed to have no traversal, no hidden/dot segments, no symlinks at lexical level,
/// no secret filenames, and no ignored paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRelPath(String);

impl ValidatedRelPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> Vec<&str> {
        self.0.split('/').collect()
    }

    pub fn parent(&self) -> Option<&str> {
        self.0.rsplit_once('/').map(|(parent, _)| parent)
    }

    pub fn file_name(&self) -> &str {
        self.0
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(&self.0)
    }

    pub fn extension(&self) -> Option<&str> {
        self.file_name().rsplit_once('.').map(|(_, ext)| ext)
    }

    /// Returns true if the file ends with `.excalidraw.md` or `.excalidraw` (case-insensitive).
    pub fn is_excalidraw(&self) -> bool {
        let lower = self.0.to_lowercase();
        lower.ends_with(".excalidraw.md") || lower.ends_with(".excalidraw")
    }
}

impl fmt::Display for ValidatedRelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ValidatedRelPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// A validated relative directory path inside the vault (`""` for vault root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedDirPath(String);

impl ValidatedDirPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn segments(&self) -> Vec<&str> {
        if self.0.is_empty() {
            Vec::new()
        } else {
            self.0.split('/').collect()
        }
    }
}

impl fmt::Display for ValidatedDirPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ValidatedDirPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Enforces strict lexical, Unicode, extension, secret-file, and ignore-pattern policies
/// on vault-relative paths before any filesystem access occurs.
#[derive(Debug, Clone, Default)]
pub struct PathGate {
    user_ignore: Vec<Regex>,
    mcpignore: Vec<Regex>,
}

const WRITE_ALLOWED_EXTENSIONS: &[&str] = &[".md", ".canvas", ".base", ".excalidraw"];

const READ_BINARY_ALLOWED_EXTENSIONS: &[&str] = &[
    ".png",
    ".jpg",
    ".jpeg",
    ".webp",
    ".gif",
    ".svg",
    ".pdf",
    ".excalidraw",
    ".canvas",
    ".md",
    ".base",
];

impl PathGate {
    pub fn new(user_ignore: Vec<Regex>, mcpignore: Vec<Regex>) -> Self {
        Self {
            user_ignore,
            mcpignore,
        }
    }

    /// Validates a file path (or directory path when `op == PathOp::ListDir` via `validate_dir`,
    /// though `validate` itself requires a non-empty relative path with at least one segment).
    pub fn validate(&self, raw: &str, op: PathOp) -> VaultResult<ValidatedRelPath> {
        if op == PathOp::ListDir {
            let dir = self.validate_dir(raw)?;
            if dir.is_root() {
                return Err(VaultError::validation(
                    "root path cannot be represented as ValidatedRelPath; use validate_dir",
                ));
            }
            return Ok(ValidatedRelPath(dir.0));
        }

        let (nfc_joined, last_nfc_lower, last_nfkc_lower) = Self::normalize_rel_segments(raw)?;

        if nfc_joined.split('/').any(Self::is_secret_filename)
            || Self::is_secret_filename(&last_nfkc_lower)
        {
            return Err(VaultError::policy_denied(
                "access to secret or credential files is denied",
            ));
        }

        match op {
            PathOp::WriteText | PathOp::MoveDest => {
                if !Self::has_allowed_extension(
                    &last_nfc_lower,
                    &last_nfkc_lower,
                    WRITE_ALLOWED_EXTENSIONS,
                ) {
                    return Err(VaultError::policy_denied(
                        "file extension is not allowed for write or move destination",
                    ));
                }
            }
            PathOp::ReadBinary => {
                if !Self::has_allowed_extension(
                    &last_nfc_lower,
                    &last_nfkc_lower,
                    READ_BINARY_ALLOWED_EXTENSIONS,
                ) {
                    return Err(VaultError::policy_denied(
                        "file extension is not allowed for binary read",
                    ));
                }
            }
            PathOp::ReadText | PathOp::Delete | PathOp::MoveSource | PathOp::ListDir => {}
        }

        if self.is_ignored(&nfc_joined, false) {
            return Err(VaultError::policy_denied(
                "path is excluded by ignore policy",
            ));
        }

        Ok(ValidatedRelPath(nfc_joined))
    }

    /// Validates and NFC-normalizes a relative file path without applying secret-file,
    /// extension-allowlist, or ignore-pattern policies. Returns
    /// `(nfc_joined, last_nfc_lower, last_nfkc_lower)`.
    pub(crate) fn normalize_rel_segments(raw: &str) -> VaultResult<(String, String, String)> {
        if raw.is_empty() {
            return Err(VaultError::validation("path must not be empty"));
        }

        Self::check_raw_lexicals(raw)?;

        if raw.starts_with('/') {
            return Err(VaultError::policy_denied(
                "absolute paths are not permitted inside vault",
            ));
        }
        if raw.ends_with('/') {
            return Err(VaultError::validation(
                "file path must not end with a directory separator",
            ));
        }

        let mut nfc_segments = Vec::new();
        let mut last_nfc_lower = String::new();
        let mut last_nfkc_lower = String::new();

        for seg in raw.split('/') {
            let (nfc, nfc_lower, nfkc_lower) = Self::validate_segment(seg)?;
            nfc_segments.push(nfc);
            last_nfc_lower = nfc_lower;
            last_nfkc_lower = nfkc_lower;
        }

        let nfc_joined = nfc_segments.join("/");
        if nfc_joined.len() > MAX_REL_PATH_LEN || nfc_joined.chars().count() > MAX_REL_PATH_LEN {
            return Err(VaultError::limit_exceeded(format!(
                "normalized path exceeds maximum length of {MAX_REL_PATH_LEN}"
            )));
        }

        Ok((nfc_joined, last_nfc_lower, last_nfkc_lower))
    }

    /// Validates a vault-relative directory path. `""`, `"."`, and `"/"` resolve to root `""`.
    pub fn validate_dir(&self, raw: &str) -> VaultResult<ValidatedDirPath> {
        if raw.is_empty() || raw == "." || raw == "/" {
            return Ok(ValidatedDirPath(String::new()));
        }

        Self::check_raw_lexicals(raw)?;

        if raw.starts_with('/') {
            return Err(VaultError::policy_denied(
                "absolute paths are not permitted inside vault",
            ));
        }

        let trimmed = raw.strip_suffix('/').unwrap_or(raw);
        if trimmed.is_empty() {
            return Err(VaultError::policy_denied("invalid directory path"));
        }

        let mut nfc_segments = Vec::new();
        for seg in trimmed.split('/') {
            let (nfc, _, _) = Self::validate_segment(seg)?;
            if Self::is_secret_filename(&nfc) {
                return Err(VaultError::policy_denied(
                    "access to secret or credential directories is denied",
                ));
            }
            nfc_segments.push(nfc);
        }

        let nfc_joined = nfc_segments.join("/");
        if nfc_joined.len() > MAX_REL_PATH_LEN || nfc_joined.chars().count() > MAX_REL_PATH_LEN {
            return Err(VaultError::limit_exceeded(format!(
                "normalized directory path exceeds maximum length of {MAX_REL_PATH_LEN}"
            )));
        }

        if self.is_ignored(&nfc_joined, true) {
            return Err(VaultError::policy_denied(
                "directory is excluded by ignore policy",
            ));
        }

        Ok(ValidatedDirPath(nfc_joined))
    }

    /// Returns true if the relative path is valid for vault indexing/walking.
    pub fn is_indexed_rel_path(&self, rel: &str) -> bool {
        self.validate(rel, PathOp::ReadBinary).is_ok()
    }

    /// Returns true if a single path segment is hidden, traversal, or otherwise blocked.
    pub fn is_blocked_dir_segment(seg: &str) -> bool {
        if seg.is_empty() || seg == "." || seg == ".." {
            return true;
        }
        if seg.contains('\0')
            || seg.contains('/')
            || seg.contains('\\')
            || seg.chars().any(char::is_control)
        {
            return true;
        }
        let nfc: String = seg.nfc().collect();
        let nfkc: String = seg.nfkc().collect();
        nfc.is_empty()
            || nfkc.is_empty()
            || nfc == "."
            || nfc == ".."
            || nfkc == "."
            || nfkc == ".."
            || nfc.starts_with('.')
            || nfkc.starts_with('.')
            || nfc.ends_with('.')
            || nfc.ends_with(' ')
            || nfkc.ends_with('.')
            || nfkc.ends_with(' ')
            || nfkc.contains('/')
            || nfkc.contains('\\')
            || nfkc.contains('\0')
            || nfkc.chars().any(char::is_control)
    }

    fn check_raw_lexicals(raw: &str) -> VaultResult<()> {
        if raw.len() > MAX_REL_PATH_LEN || raw.chars().count() > MAX_REL_PATH_LEN {
            return Err(VaultError::limit_exceeded(format!(
                "path exceeds maximum length of {MAX_REL_PATH_LEN}"
            )));
        }
        if raw.contains('\0') {
            return Err(VaultError::policy_denied("NUL byte in path is forbidden"));
        }
        if raw.chars().any(char::is_control) {
            return Err(VaultError::policy_denied(
                "control characters in path are forbidden",
            ));
        }
        if raw.contains('\\') {
            return Err(VaultError::policy_denied(
                "backslashes in path are forbidden",
            ));
        }
        if raw.starts_with("//") {
            return Err(VaultError::policy_denied("UNC paths are forbidden"));
        }
        let bytes = raw.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(VaultError::policy_denied(
                "Windows drive prefixes are forbidden",
            ));
        }

        // Reject percent-encoded traversal/separator/NUL attempts without URL-decoding
        // normal sequences like `%20`.
        let lower_raw = raw.to_ascii_lowercase();
        if lower_raw.contains("%2e")
            || lower_raw.contains("%2f")
            || lower_raw.contains("%5c")
            || lower_raw.contains("%00")
        {
            return Err(VaultError::policy_denied(
                "percent-encoded path traversal or separator is forbidden",
            ));
        }

        Ok(())
    }

    fn validate_segment(seg: &str) -> VaultResult<(String, String, String)> {
        if seg.is_empty() {
            return Err(VaultError::validation(
                "path must not contain empty segments",
            ));
        }

        if seg.is_ascii() {
            if seg.bytes().any(|b| b == b'/' || b == b'\\' || b.is_ascii_control()) {
                return Err(VaultError::policy_denied(
                    "Unicode confusable separator or control character detected",
                ));
            }
            if seg == "." || seg == ".." {
                return Err(VaultError::policy_denied(
                    "path traversal segments are forbidden",
                ));
            }
            if seg.starts_with('.') {
                return Err(VaultError::policy_denied(
                    "hidden or dot-prefixed path segments are forbidden",
                ));
            }
            if seg.ends_with('.') || seg.ends_with(' ') {
                return Err(VaultError::policy_denied(
                    "trailing dots or spaces in path segments are forbidden",
                ));
            }
            let lower = seg.to_ascii_lowercase();
            return Ok((seg.to_string(), lower.clone(), lower));
        }

        let nfc: String = seg.nfc().collect();
        let nfkc: String = seg.nfkc().collect();

        if nfc.is_empty() || nfkc.is_empty() {
            return Err(VaultError::policy_denied(
                "path segment normalizes to empty",
            ));
        }

        if nfkc.contains('/')
            || nfkc.contains('\\')
            || nfkc.contains('\0')
            || nfkc.chars().any(char::is_control)
        {
            return Err(VaultError::policy_denied(
                "Unicode confusable separator or control character detected",
            ));
        }

        if nfc == "." || nfc == ".." || nfkc == "." || nfkc == ".." {
            return Err(VaultError::policy_denied(
                "path traversal segments are forbidden",
            ));
        }

        if nfc.starts_with('.') || nfkc.starts_with('.') {
            return Err(VaultError::policy_denied(
                "hidden or dot-prefixed path segments are forbidden",
            ));
        }

        if nfc.ends_with('.') || nfc.ends_with(' ') || nfkc.ends_with('.') || nfkc.ends_with(' ') {
            return Err(VaultError::policy_denied(
                "trailing dots or spaces in path segments are forbidden",
            ));
        }

        let nfc_lower = nfc.to_lowercase();
        let nfkc_lower = nfkc.to_lowercase();
        Ok((nfc, nfc_lower, nfkc_lower))
    }

    pub fn is_secret_filename(name: &str) -> bool {
        if name.is_ascii() {
            let lower = name.to_ascii_lowercase();
            return Self::is_secret_lower(&lower);
        }
        let nfc_lower: String = name.nfc().collect::<String>().to_lowercase();
        let nfkc_lower: String = name.nfkc().collect::<String>().to_lowercase();
        Self::is_secret_lower(&nfc_lower) || Self::is_secret_lower(&nfkc_lower)
    }

    fn is_secret_lower(lower: &str) -> bool {
        lower == ".ssh"
            || lower == ".gnupg"
            || lower == ".aws"
            || lower.ends_with(".pem")
            || lower.ends_with(".key")
            || lower.ends_with(".p12")
            || lower.ends_with(".pfx")
            || lower.ends_with(".kdbx")
            || lower.ends_with(".p8")
            || lower.ends_with(".jks")
            || lower.ends_with(".ovpn")
            || lower.ends_with(".gpg")
            || lower.ends_with(".tfstate")
            || lower.starts_with("id_rsa")
            || lower.starts_with("id_ed25519")
            || lower.starts_with("id_ecdsa")
            || lower.starts_with("id_dsa")
            || lower.contains("credentials")
            || lower.starts_with(".env")
    }

    fn has_allowed_extension(nfc_lower: &str, nfkc_lower: &str, allowed: &[&str]) -> bool {
        allowed
            .iter()
            .any(|ext| nfc_lower.ends_with(ext) && nfkc_lower.ends_with(ext))
    }

    pub fn is_ignored(&self, nfc_path: &str, is_dir: bool) -> bool {
        let dir_slash = if is_dir {
            Some(format!("{nfc_path}/"))
        } else {
            None
        };

        self.user_ignore
            .iter()
            .chain(self.mcpignore.iter())
            .any(|re| {
                re.is_match(nfc_path)
                    || dir_slash
                        .as_deref()
                        .is_some_and(|with_slash| re.is_match(with_slash))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_normal_note_paths() {
        let gate = PathGate::default();
        let p = gate
            .validate("Folder/My Note.md", PathOp::WriteText)
            .unwrap();
        assert_eq!(p.as_str(), "Folder/My Note.md");
        assert_eq!(p.segments(), vec!["Folder", "My Note.md"]);
        assert_eq!(p.parent(), Some("Folder"));
        assert_eq!(p.file_name(), "My Note.md");
        assert_eq!(p.extension(), Some("md"));
        assert!(!p.is_excalidraw());

        let ex = gate
            .validate("Drawings/Arch.excalidraw.md", PathOp::WriteText)
            .unwrap();
        assert!(ex.is_excalidraw());

        let ex2 = gate
            .validate("Drawings/Arch.EXCALIDRAW", PathOp::WriteText)
            .unwrap();
        assert!(ex2.is_excalidraw());
    }

    #[test]
    fn blocks_traversal_and_unicode_confusables() {
        let gate = PathGate::default();
        for bad in [
            "",
            "../secret.md",
            "a/../../b.md",
            "./note.md",
            "a/./b.md",
            "/etc/passwd",
            "//server/share/a.md",
            "C:\\Windows\\a.md",
            "C:note.md",
            "a\\b.md",
            "a\0b.md",
            "a\nb.md",
            "%2e%2e/secret.md",
            "%2E%2E/secret.md",
            "a%2fb.md",
            "\u{FF0E}\u{FF0E}/secret.md",
            "a\u{FF0F}b.md",
            "note.md.",
            "note.md ",
            "folder /note.md",
            "folder./note.md",
        ] {
            assert!(
                gate.validate(bad, PathOp::ReadText).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn blocks_hidden_and_secret_files() {
        let gate = PathGate::default();
        for bad in [
            ".obsidian/app.json",
            ".oBsIdIaN/plugins/x.md",
            ".git/config",
            ".Git/HEAD",
            ".trash/old.md",
            ".env",
            ".env.local",
            ".DS_Store",
            "keys/server.pem",
            "keys/private.KEY",
            "certs/client.p12",
            "certs/client.pfx",
            "vault.kdbx",
            "ssh/id_rsa",
            "ssh/id_rsa.pub",
            "ssh/id_ed25519_work",
            "aws_credentials.json",
            "My Credentials.md",
        ] {
            assert!(
                gate.validate(bad, PathOp::ReadText).is_err(),
                "expected secret/hidden rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn enforces_write_and_binary_extensions() {
        let gate = PathGate::default();
        assert!(gate.validate("script.js", PathOp::WriteText).is_err());
        assert!(gate.validate("script.sh", PathOp::WriteText).is_err());
        assert!(gate.validate("script.py", PathOp::WriteText).is_err());
        assert!(gate.validate("config.json", PathOp::WriteText).is_err());
        assert!(gate.validate("bin.exe", PathOp::MoveDest).is_err());
        assert!(gate.validate("img.png", PathOp::WriteText).is_err());

        assert!(gate.validate("note.md", PathOp::WriteText).is_ok());
        assert!(gate.validate("board.canvas", PathOp::WriteText).is_ok());
        assert!(gate.validate("table.base", PathOp::WriteText).is_ok());
        assert!(gate.validate("diag.excalidraw", PathOp::MoveDest).is_ok());

        assert!(gate.validate("img.PNG", PathOp::ReadBinary).is_ok());
        assert!(gate.validate("doc.pdf", PathOp::ReadBinary).is_ok());
        assert!(gate.validate("bin.exe", PathOp::ReadBinary).is_err());
    }

    #[test]
    fn enforces_ignore_regexes_and_dir_validation() {
        let gate = PathGate::new(
            vec![Regex::new(r"^Private/").unwrap()],
            vec![Regex::new(r"drafts/.*\.md$").unwrap()],
        );
        assert!(gate.validate("Private/diary.md", PathOp::ReadText).is_err());
        assert!(
            gate.validate("notes/drafts/a.md", PathOp::ReadText)
                .is_err()
        );
        assert!(gate.validate("notes/public.md", PathOp::ReadText).is_ok());

        assert_eq!(gate.validate_dir("").unwrap().as_str(), "");
        assert_eq!(gate.validate_dir(".").unwrap().as_str(), "");
        assert_eq!(gate.validate_dir("/").unwrap().as_str(), "");
        assert_eq!(
            gate.validate_dir("Notes/Sub/").unwrap().as_str(),
            "Notes/Sub"
        );
        assert!(gate.validate_dir("Private").is_err());
        assert!(gate.validate_dir(".obsidian").is_err());
    }

    #[test]
    fn preserves_nfc_case_while_blocking_percent_20_is_allowed() {
        let gate = PathGate::default();
        let p = gate
            .validate("Projects/My%20Note.md", PathOp::ReadText)
            .unwrap();
        assert_eq!(p.as_str(), "Projects/My%20Note.md");
    }

    #[test]
    fn blocks_fullwidth_extension_bypasses_and_broadened_secret_patterns() {
        let gate = PathGate::default();
        for bad_write in [
            "evil.\u{FF4D}\u{FF44}",
            "evil\u{FF0E}md",
            "board.\u{FF43}anvas",
        ] {
            assert_eq!(
                gate.validate(bad_write, PathOp::WriteText)
                    .unwrap_err()
                    .code,
                crate::error::ErrorCode::PolicyDenied
            );
            assert_eq!(
                gate.validate(bad_write, PathOp::MoveDest).unwrap_err().code,
                crate::error::ErrorCode::PolicyDenied
            );
        }
        assert_eq!(
            gate.validate("img.\u{FF50}\u{FF4E}\u{FF47}", PathOp::ReadBinary)
                .unwrap_err()
                .code,
            crate::error::ErrorCode::PolicyDenied
        );

        for secret in [
            "ssh/id_ecdsa",
            "ssh/id_dsa_legacy",
            "keys/auth.p8",
            "keys/keystore.jks",
            "vpn/office.ovpn",
            "secrets/key.gpg",
            "infra/terraform.tfstate",
            ".ssh/config",
            ".gnupg/secring.gpg",
            ".aws/config",
            "credentials/note.md",
            "ｃｒｅｄｅｎｔｉａｌｓ/note.md",
            "keys.pem/note.md",
        ] {
            assert_eq!(
                gate.validate(secret, PathOp::ReadText).unwrap_err().code,
                crate::error::ErrorCode::PolicyDenied,
                "expected PolicyDenied for {secret:?}"
            );
        }
        assert_eq!(
            gate.validate_dir("credentials").unwrap_err().code,
            crate::error::ErrorCode::PolicyDenied
        );
    }
}
