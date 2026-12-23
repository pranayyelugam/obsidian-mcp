use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use obsidian_core::error::{VaultError, VaultResult};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};

use crate::daemon::{check_existing_secret_file, read_file_checked, write_secret_atomic};
use crate::http::extract_host_without_port;

const IDENTITY_PEM_LABEL: &str = "PRIVATE KEY";
const MAX_IDENTITY_KEY_FILE_BYTES: u64 = 16 * 1024;
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Persistent or ephemeral Ed25519 server identity used to sign HTTP response proofs.
pub struct ServerIdentity {
    keypair: Ed25519KeyPair,
    pub public_key_bytes: [u8; 32],
    pub public_key_hex: String,
    pub key_id: String,
}

impl std::fmt::Debug for ServerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerIdentity")
            .field("key_id", &self.key_id)
            .field("public_key_hex", &self.public_key_hex)
            .field("keypair", &"[REDACTED]")
            .finish()
    }
}

impl ServerIdentity {
    fn from_pkcs8_bytes(pkcs8_der: &[u8]) -> VaultResult<Self> {
        let keypair = Ed25519KeyPair::from_pkcs8(pkcs8_der)
            .map_err(|_| VaultError::validation("Invalid PKCS#8 Ed25519 identity key"))?;
        let pub_slice = keypair.public_key().as_ref();
        let public_key_bytes: [u8; 32] = pub_slice.try_into().map_err(|_| {
            VaultError::internal("Unexpected Ed25519 public key length (expected 32 bytes)")
        })?;
        let public_key_hex = hex_encode(&public_key_bytes);
        let pub_digest = Sha256::digest(public_key_bytes);
        let key_id = hex_encode(&pub_digest[..8]);
        Ok(Self {
            keypair,
            public_key_bytes,
            public_key_hex,
            key_id,
        })
    }

    /// Generate an in-memory ephemeral Ed25519 identity using the OS CSPRNG.
    pub fn generate_ephemeral() -> VaultResult<Self> {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| {
            VaultError::internal("OS CSPRNG failure generating Ed25519 identity keypair")
        })?;
        Self::from_pkcs8_bytes(pkcs8.as_ref())
    }

    /// Generate a new Ed25519 identity keypair and write it atomically as `0600` PKCS#8 PEM.
    pub fn generate_to_file(path: &Path, force: bool) -> VaultResult<Self> {
        if !force && check_existing_secret_file(path)? {
            return Err(VaultError::validation(format!(
                "Identity key file '{}' already exists (pass --force to rotate it)",
                path.display()
            )));
        }

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| {
            VaultError::internal("OS CSPRNG failure generating Ed25519 identity keypair")
        })?;
        let identity = Self::from_pkcs8_bytes(pkcs8.as_ref())?;
        let pem = encode_pem(IDENTITY_PEM_LABEL, pkcs8.as_ref());
        write_secret_atomic(path, pem.as_bytes(), 0o600)?;
        Ok(identity)
    }

    /// Load an Ed25519 identity keypair from a `0600` non-symlink PKCS#8 PEM file.
    pub fn load_from_file(path: &Path) -> VaultResult<Self> {
        let raw_bytes =
            read_file_checked(path, "identity key file", MAX_IDENTITY_KEY_FILE_BYTES, true)?;
        let pem_str = std::str::from_utf8(&raw_bytes).map_err(|_| {
            VaultError::validation(format!(
                "Identity key file '{}' is not valid UTF-8 PEM",
                path.display()
            ))
        })?;
        let der = decode_pem(pem_str, IDENTITY_PEM_LABEL).map_err(|reason| {
            VaultError::validation(format!(
                "Failed to decode PEM identity key '{}': {reason}",
                path.display()
            ))
        })?;
        Self::from_pkcs8_bytes(&der)
    }

    /// Load an existing Ed25519 identity keypair or generate and persist a new `0600` keypair.
    pub fn load_or_create(path: &Path) -> VaultResult<Self> {
        if check_existing_secret_file(path)? {
            Self::load_from_file(path)
        } else {
            Self::generate_to_file(path, false)
        }
    }

    /// Sign the canonical HTTP response proof and return the 128-char lowercase hex signature.
    #[must_use]
    pub fn sign_response_proof(
        &self,
        method: &str,
        path: &str,
        host: &str,
        client_nonce: &str,
        timestamp_secs: i64,
        body_bytes: Option<&[u8]>,
    ) -> String {
        let msg = build_proof_message(method, path, host, client_nonce, timestamp_secs, body_bytes);
        let sig = self.keypair.sign(&msg);
        hex_encode(sig.as_ref())
    }
}

/// Default location for the persisted Ed25519 server identity keypair.
pub fn default_identity_key_path() -> VaultResult<PathBuf> {
    if let Some(cfg) = dirs::config_dir() {
        return Ok(cfg.join("obsidian-mcp").join("identity.ed25519"));
    }
    let home = dirs::home_dir().ok_or_else(|| {
        VaultError::not_found(
            "Could not determine home/config directory for default server identity key",
        )
    })?;
    Ok(home
        .join(".config")
        .join("obsidian-mcp")
        .join("identity.ed25519"))
}

/// Build the canonical `obsidian-mcp-hub-proof-v1` message signed by the server Ed25519 key.
#[must_use]
pub fn build_proof_message(
    method: &str,
    path: &str,
    host: &str,
    client_nonce: &str,
    timestamp_secs: i64,
    body_bytes: Option<&[u8]>,
) -> Vec<u8> {
    let method_upper = method.trim().to_ascii_uppercase();
    let host_norm =
        extract_host_without_port(host).unwrap_or_else(|| host.trim().to_ascii_lowercase());
    let nonce_norm = client_nonce.trim().to_ascii_lowercase();
    let body_sha256_hex = match body_bytes {
        Some(bytes) => hex_encode(&Sha256::digest(bytes)),
        None => String::new(),
    };
    format!(
        "obsidian-mcp-hub-proof-v1\n{method_upper}\n{path}\n{host_norm}\n{nonce_norm}\n{timestamp_secs}\n{body_sha256_hex}"
    )
    .into_bytes()
}

#[derive(Debug, Default)]
struct NonceGuardState {
    seen: HashMap<String, Instant>,
    order: VecDeque<(String, Instant)>,
}

/// Bounded sliding-window replay guard for client challenge nonces and timestamps.
#[derive(Debug, Default)]
pub struct NonceReplayGuard {
    state: Mutex<NonceGuardState>,
}

impl NonceReplayGuard {
    pub const MAX_CLIENT_SKEW_SECS: i64 = 120;
    pub const MAX_TRACKED_NONCES: usize = 8192;

    /// Construct a new empty replay guard.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate that `raw` is 32–128 ASCII hexadecimal characters.
    #[must_use]
    pub fn validate_client_nonce(raw: &str) -> bool {
        (32..=128).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// Validate client nonce format, timestamp skew (`±120s`), and absence of replay.
    pub fn check_and_record(
        &self,
        nonce: &str,
        timestamp_secs: i64,
        now_epoch_secs: i64,
        now: Instant,
    ) -> Result<(), &'static str> {
        if !Self::validate_client_nonce(nonce) {
            return Err("Invalid client nonce format (expected 32-128 ASCII hex chars)");
        }
        let skew = now_epoch_secs
            .checked_sub(timestamp_secs)
            .and_then(i64::checked_abs);
        if !matches!(skew, Some(d) if d <= Self::MAX_CLIENT_SKEW_SECS) {
            return Err("Client timestamp outside allowed +/-120s skew window");
        }

        let ttl = Duration::from_secs(Self::MAX_CLIENT_SKEW_SECS as u64);
        let key = nonce.to_ascii_lowercase();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        while let Some((_, front_ts)) = guard.order.front() {
            if now.saturating_duration_since(*front_ts) > ttl {
                if let Some((expired_key, expired_ts)) = guard.order.pop_front()
                    && guard.seen.get(&expired_key) == Some(&expired_ts)
                {
                    guard.seen.remove(&expired_key);
                }
            } else {
                break;
            }
        }
        if guard.seen.len() >= Self::MAX_TRACKED_NONCES {
            let state = &mut *guard;
            state
                .seen
                .retain(|_, seen_at| now.saturating_duration_since(*seen_at) <= ttl);
            state.order.retain(|(k, ts)| state.seen.get(k) == Some(ts));
        }

        if guard.seen.contains_key(&key) {
            return Err("Replayed client nonce within replay window");
        }

        while guard.seen.len() >= Self::MAX_TRACKED_NONCES {
            if let Some((oldest_key, oldest_ts)) = guard.order.pop_front() {
                if guard.seen.get(&oldest_key) == Some(&oldest_ts) {
                    guard.seen.remove(&oldest_key);
                }
            } else {
                break;
            }
        }

        guard.seen.insert(key.clone(), now);
        guard.order.push_back((key, now));
        Ok(())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn encode_pem(label: &str, der: &[u8]) -> String {
    let b64 = base64_encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            out.push_str(line);
            out.push('\n');
        }
    }
    let _ = writeln!(out, "-----END {label}-----");
    out
}

fn decode_pem(pem: &str, expected_label: &str) -> Result<Vec<u8>, &'static str> {
    let begin_marker = format!("-----BEGIN {expected_label}-----");
    let end_marker = format!("-----END {expected_label}-----");
    let start_idx = pem
        .find(&begin_marker)
        .ok_or("missing BEGIN PRIVATE KEY header")?
        + begin_marker.len();
    let rest = &pem[start_idx..];
    let end_idx = rest
        .find(&end_marker)
        .ok_or("missing END PRIVATE KEY footer")?;
    base64_decode(&rest[..end_idx])
}

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(
            BASE64_ALPHABET[((triple >> 18) & 0x3f) as usize],
        ));
        out.push(char::from(
            BASE64_ALPHABET[((triple >> 12) & 0x3f) as usize],
        ));
        out.push(if chunk.len() > 1 {
            char::from(BASE64_ALPHABET[((triple >> 6) & 0x3f) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(BASE64_ALPHABET[(triple & 0x3f) as usize])
        } else {
            '='
        });
    }
    out
}

fn base64_decode(input: &str) -> Result<Vec<u8>, &'static str> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return Err("invalid base64 length");
    }

    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    let total_chunks = clean.len() / 4;
    for (idx, chunk) in clean.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx + 1 == total_chunks;
        let pad = match (chunk[2], chunk[3]) {
            (b'=', b'=') => 2,
            (_, b'=') => 1,
            (b'=', _) => return Err("invalid base64 padding"),
            _ => 0,
        };
        if pad > 0 && !is_last {
            return Err("unexpected base64 padding before end");
        }
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        let v2 = if pad >= 2 { 0 } else { b64_val(chunk[2])? };
        let v3 = if pad >= 1 { 0 } else { b64_val(chunk[3])? };

        out.push((v0 << 2) | (v1 >> 4));
        if pad < 2 {
            out.push((v1 << 4) | (v2 >> 2));
        }
        if pad == 0 {
            out.push((v2 << 6) | v3);
        }
    }
    Ok(out)
}

fn b64_val(b: u8) -> Result<u8, &'static str> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err("invalid base64 character"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ED25519, UnparsedPublicKey};
    use tempfile::TempDir;

    fn hex_decode(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                let s = std::str::from_utf8(c).unwrap();
                u8::from_str_radix(s, 16).unwrap()
            })
            .collect()
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn generate_save_load_roundtrip_enforces_0600_and_redacts_debug() {
        let tmp = TempDir::new().unwrap();
        let key_path = tmp.path().join("identity.ed25519");

        let created = ServerIdentity::generate_to_file(&key_path, false).unwrap();
        assert_eq!(created.public_key_hex.len(), 64);
        assert_eq!(created.key_id.len(), 16);

        let dbg = format!("{created:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains(&created.key_id));
        assert!(dbg.contains(&created.public_key_hex));

        // Refuses overwrite without --force
        assert!(ServerIdentity::generate_to_file(&key_path, false).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = ServerIdentity::load_from_file(&key_path).unwrap();
        assert_eq!(loaded.public_key_bytes, created.public_key_bytes);
        assert_eq!(loaded.public_key_hex, created.public_key_hex);
        assert_eq!(loaded.key_id, created.key_id);

        let loaded_or = ServerIdentity::load_or_create(&key_path).unwrap();
        assert_eq!(loaded_or.public_key_hex, created.public_key_hex);

        // Reject insecure permissions on Unix
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(ServerIdentity::load_from_file(&key_path).is_err());
        }
    }

    #[test]
    fn sign_and_verify_proof_message_and_reject_wrong_message() {
        let id = ServerIdentity::generate_ephemeral().unwrap();
        let nonce = "0123456789abcdef0123456789abcdef";
        let ts = 1_760_000_000i64;
        let body = br#"{"jsonrpc":"2.0","id":1,"result":{}}"#;

        let sig_hex = id.sign_response_proof(
            "post",
            "/mcp",
            "Mac-Mini.Tail.TS.Net:443",
            nonce,
            ts,
            Some(body),
        );
        assert_eq!(sig_hex.len(), 128);

        let canonical = build_proof_message(
            "POST",
            "/mcp",
            "mac-mini.tail.ts.net",
            nonce,
            ts,
            Some(body),
        );
        let sig_bytes = hex_decode(&sig_hex);
        let verifier = UnparsedPublicKey::new(&ED25519, id.public_key_bytes);
        verifier
            .verify(&canonical, &sig_bytes)
            .expect("valid Ed25519 signature must verify");

        let tampered = build_proof_message(
            "POST",
            "/mcp",
            "mac-mini.tail.ts.net",
            nonce,
            ts,
            Some(b"tampered"),
        );
        assert!(verifier.verify(&tampered, &sig_bytes).is_err());

        // SSE empty body (`None`) produces empty SHA-256 field
        let sse_msg = String::from_utf8(build_proof_message(
            "GET",
            "/mcp",
            "localhost:8787",
            nonce,
            ts,
            None,
        ))
        .unwrap();
        assert!(sse_msg.ends_with(&format!("\n{ts}\n")));
    }

    #[test]
    fn nonce_guard_validates_format_skew_and_replay_with_eviction() {
        assert!(NonceReplayGuard::validate_client_nonce(&"a".repeat(32)));
        assert!(NonceReplayGuard::validate_client_nonce(&"F".repeat(128)));
        assert!(!NonceReplayGuard::validate_client_nonce(&"a".repeat(31)));
        assert!(!NonceReplayGuard::validate_client_nonce(&"a".repeat(129)));
        assert!(!NonceReplayGuard::validate_client_nonce(
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        ));

        let guard = NonceReplayGuard::new();
        let t0 = Instant::now();
        let epoch = 1_760_000_000i64;
        let nonce_a = "0123456789abcdef0123456789abcdef";
        let nonce_a_upper = "0123456789ABCDEF0123456789ABCDEF";

        // Valid request succeeds
        assert!(guard.check_and_record(nonce_a, epoch, epoch, t0).is_ok());
        // Replay (even with different ASCII case) is rejected within 120s
        assert!(
            guard
                .check_and_record(nonce_a_upper, epoch, epoch, t0 + Duration::from_secs(30))
                .is_err()
        );

        // Skew > 120s rejected
        let nonce_b = "fedcba9876543210fedcba9876543210";
        assert!(
            guard
                .check_and_record(nonce_b, epoch - 121, epoch, t0)
                .is_err()
        );
        assert!(
            guard
                .check_and_record(nonce_b, epoch + 121, epoch, t0)
                .is_err()
        );

        // After 121s elapses, old entry is evicted and nonce_a can be reused with fresh timestamp
        assert!(
            guard
                .check_and_record(
                    nonce_a,
                    epoch + 121,
                    epoch + 121,
                    t0 + Duration::from_secs(121)
                )
                .is_ok()
        );
    }
}
