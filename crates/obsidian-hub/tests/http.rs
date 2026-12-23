#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use obsidian_hub::identity::ServerIdentity;
use obsidian_hub::tls::generate_mtls_bundle;
use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
use ring::signature::{ED25519, UnparsedPublicKey};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;

struct TestVault {
    temp_dir: TempDir,
}

impl TestVault {
    fn new() -> Self {
        Self {
            temp_dir: TempDir::new().expect("create temporary test vault"),
        }
    }

    fn root_path(&self) -> &Path {
        self.temp_dir.path()
    }

    #[allow(clippy::disallowed_methods)]
    fn write_file(self, rel: &str, content: &str) -> Self {
        let target = self.root_path().join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create parent directories in test vault");
        }
        std::fs::write(&target, content.as_bytes()).expect("write fixture file in test vault");
        self
    }
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    #[allow(clippy::disallowed_methods)]
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[derive(Debug)]
struct HttpResp {
    status: u16,
    headers: std::collections::BTreeMap<String, String>,
    body: String,
}

#[allow(clippy::disallowed_methods)]
fn send_http(
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).expect("connect test HTTP server");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();

    let payload = body.unwrap_or("");
    let mut raw = format!("{method} {path} HTTP/1.1\r\n");
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    if !has_host {
        raw.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_some() {
        raw.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    raw.push_str("Connection: close\r\n\r\n");
    raw.push_str(payload);

    stream.write_all(raw.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut resp_bytes = Vec::new();
    stream.read_to_end(&mut resp_bytes).unwrap();
    let resp_text = String::from_utf8_lossy(&resp_bytes);
    let (head, body_part) = resp_text
        .split_once("\r\n\r\n")
        .expect("HTTP response header terminator");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();

    let mut hdrs = std::collections::BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    HttpResp {
        status,
        headers: hdrs,
        body: body_part.to_string(),
    }
}

fn assert_security_headers(resp: &HttpResp, expected_cache_control: &str) {
    assert_eq!(
        resp.headers
            .get("x-content-type-options")
            .map(String::as_str),
        Some("nosniff")
    );
    assert!(
        resp.headers
            .get("x-frame-options")
            .is_some_and(|v| v.eq_ignore_ascii_case("DENY")),
        "missing or unexpected X-Frame-Options: {:?}",
        resp.headers.get("x-frame-options")
    );
    assert_eq!(
        resp.headers.get("referrer-policy").map(String::as_str),
        Some("no-referrer")
    );
    assert!(
        resp.headers
            .get("content-security-policy")
            .is_some_and(
                |v| v.contains("default-src 'none'") && v.contains("frame-ancestors 'none'")
            ),
        "missing or unexpected Content-Security-Policy: {:?}",
        resp.headers.get("content-security-policy")
    );
    assert!(
        resp.headers
            .get("cache-control")
            .is_some_and(|v| v.eq_ignore_ascii_case(expected_cache_control)),
        "missing or unexpected Cache-Control: {:?}",
        resp.headers.get("cache-control")
    );
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_http_cli_enforces_loopback_token_and_permissions() {
    let vault = TestVault::new().write_file("Notes/Init.md", "# Init\n");
    let tmp = TempDir::new().unwrap();
    let vault_arg = vault.root_path().to_str().unwrap();

    // 1. Refuse non-loopback bind without --allow-non-loopback
    let non_loopback = Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
        .args([
            "serve",
            "--vault",
            vault_arg,
            "--http",
            "0.0.0.0:0",
            "--ephemeral-token",
        ])
        .output()
        .unwrap();
    assert!(!non_loopback.status.success());
    let err = String::from_utf8_lossy(&non_loopback.stderr);
    assert!(
        err.contains("POLICY_DENIED") || err.contains("non-loopback"),
        "unexpected error: {err}"
    );

    // 2. Refuse missing token source
    let no_token = Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
        .env_remove("OBSIDIAN_MCP_TOKEN")
        .args(["serve", "--vault", vault_arg, "--http", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert!(!no_token.status.success());

    // 3. Refuse group/world-readable token file on Unix
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let insecure_file = tmp.path().join("bad-token");
        std::fs::write(&insecure_file, format!("{}\n", "x".repeat(40))).unwrap();
        std::fs::set_permissions(&insecure_file, std::fs::Permissions::from_mode(0o644)).unwrap();

        let bad_perms = Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
            .args([
                "serve",
                "--vault",
                vault_arg,
                "--http",
                "127.0.0.1:0",
                "--auth-token-file",
                insecure_file.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(!bad_perms.status.success());
        let perms_err = String::from_utf8_lossy(&bad_perms.stderr);
        assert!(
            perms_err.contains("0644") || perms_err.contains("0600"),
            "unexpected permission error: {perms_err}"
        );
    }
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_http_security_guards_mcp_sessions_watch_and_sse() {
    let vault = TestVault::new().write_file("Notes/Seed.md", "# Seed\n\nAlpha hub note.\n");
    let tmp = TempDir::new().unwrap();
    let token_path = tmp.path().join("http-token");
    let secret = "omcp_99887766554433221100ffeeddccbbaa99887766554433221100ffeeddccbbaa";
    std::fs::write(&token_path, format!("{secret}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
        .args([
            "serve",
            "--vault",
            vault.root_path().to_str().unwrap(),
            "--no-cache",
            "--no-projections",
            "--model-dir",
            tmp.path().to_str().unwrap(),
            "--http",
            "127.0.0.1:0",
            "--auth-token-file",
            token_path.to_str().unwrap(),
            "--allowed-host",
            "mac-mini.tail.ts.net",
            "--watch-interval-ms",
            "250",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn http obsidian-mcp-hub");

    let stderr = child.stderr.take().unwrap();
    let _guard = ChildGuard(Some(child));

    let mut reader = BufReader::new(stderr);
    let mut addr = String::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if let Some(idx) = line.find("listening on http://") {
            let rest = &line[idx + "listening on http://".len()..];
            if let Some((host_port, _)) = rest.split_once("/mcp") {
                addr = host_port.to_string();
                break;
            }
        }
    }
    assert!(!addr.is_empty(), "did not observe HTTP listening banner");

    // 1. /health succeeds unauthenticated without leaking vault contents
    let health = send_http(&addr, "GET", "/health", &[], None);
    assert_eq!(health.status, 200);
    assert_security_headers(&health, "no-store");
    let health_json: Value = serde_json::from_str(&health.body).unwrap();
    assert_eq!(health_json["status"].as_str(), Some("ok"));
    assert_eq!(health_json["service"].as_str(), Some("obsidian-mcp"));
    assert!(health_json.get("vaults").is_none());

    // 2. Missing / wrong Bearer token -> 401
    let no_auth = send_http(
        &addr,
        "POST",
        "/mcp",
        &[("Content-Type", "application/json")],
        Some(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
    );
    assert_eq!(no_auth.status, 401);
    assert_security_headers(&no_auth, "no-store");

    let auth_header = format!("Bearer {secret}");

    // 3. DNS rebinding protection: evil Host -> 403, allowed Tailscale Host succeeds
    let evil_host = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Host", "evil.example.com:8787"),
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
    );
    assert_eq!(evil_host.status, 403);

    // 4. Origin CORS checks: evil origin rejected, Obsidian desktop/mobile origins allowed
    let evil_origin = send_http(
        &addr,
        "OPTIONS",
        "/mcp",
        &[("Origin", "https://evil.com")],
        None,
    );
    assert_eq!(evil_origin.status, 403);

    for obs_origin in ["app://obsidian.md", "capacitor://localhost"] {
        let preflight = send_http(&addr, "OPTIONS", "/mcp", &[("Origin", obs_origin)], None);
        assert_eq!(preflight.status, 204);
        assert_eq!(
            preflight
                .headers
                .get("access-control-allow-origin")
                .map(String::as_str),
            Some(obs_origin)
        );
    }

    // 5. Full Streamable HTTP MCP 2025-11-25 initialize -> notifications/initialized -> tools/call
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "http-e2e-test", "version": "0.1.0" }
        }
    })
    .to_string();

    let init_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Host", "mac-mini.tail.ts.net:443"),
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&init_body),
    );
    assert_eq!(init_resp.status, 200, "init failed: {}", init_resp.body);
    assert_security_headers(&init_resp, "no-store");
    let sid = init_resp
        .headers
        .get("mcp-session-id")
        .expect("missing Mcp-Session-Id header")
        .clone();

    let init_notif = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}"#),
    );
    assert_eq!(init_notif.status, 202);

    // Attach SSE GET /mcp stream
    let mut sse_stream = TcpStream::connect(&addr).unwrap();
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let sse_req = format!(
        "GET /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {auth_header}\r\nMcp-Session-Id: {sid}\r\nAccept: text/event-stream\r\n\r\n"
    );
    sse_stream.write_all(sse_req.as_bytes()).unwrap();
    sse_stream.flush().unwrap();

    let mut sse_reader = BufReader::new(sse_stream);
    let mut sse_head = String::new();
    loop {
        let mut l = String::new();
        sse_reader.read_line(&mut l).unwrap();
        if l == "\r\n" || l.is_empty() {
            break;
        }
        sse_head.push_str(&l);
    }
    assert!(sse_head.contains("200 OK"), "SSE failed: {sse_head}");
    let sse_head_lower = sse_head.to_ascii_lowercase();
    assert!(sse_head_lower.contains("x-content-type-options: nosniff"));
    assert!(sse_head_lower.contains("x-frame-options: deny"));
    assert!(sse_head_lower.contains("referrer-policy: no-referrer"));
    assert!(
        sse_head_lower
            .contains("content-security-policy: default-src 'none'; frame-ancestors 'none'")
    );
    assert!(sse_head_lower.contains("cache-control: no-cache"));

    // Schedule a reminder firing in +1s and write a synced note externally
    let rem_body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "manage_reminders",
            "arguments": {
                "action": "create_reminder",
                "message": "http_sse_push_ping",
                "trigger_type": "at",
                "fire_at": "+1s"
            }
        }
    })
    .to_string();
    let rem_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
        ],
        Some(&rem_body),
    );
    assert_eq!(rem_resp.status, 200);

    std::fs::write(
        vault.root_path().join("Notes/SyncedFromMobile.md"),
        "# Mobile Synced\n\nContains http_e2e_live_watch_token.\n",
    )
    .unwrap();

    let mut saw_resource_updated = false;
    let mut saw_reminder_msg = false;
    let sse_wait = Instant::now();
    while sse_wait.elapsed() < Duration::from_secs(5) && !(saw_resource_updated && saw_reminder_msg)
    {
        let mut line = String::new();
        if sse_reader.read_line(&mut line).is_err() {
            break;
        }
        if line.contains("notifications/resources/updated") {
            saw_resource_updated = true;
        }
        if line.contains("http_sse_push_ping") {
            saw_reminder_msg = true;
        }
    }
    assert!(
        saw_resource_updated,
        "expected SSE resource update on vault file edit"
    );
    assert!(saw_reminder_msg, "expected SSE reminder push notification");

    // Verify search_vault finds the externally synced file via incremental live watcher
    let search_body = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "search_vault",
            "arguments": {
                "query": "http_e2e_live_watch_token",
                "mode": "bm25"
            }
        }
    })
    .to_string();
    let search_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
        ],
        Some(&search_body),
    );
    assert_eq!(search_resp.status, 200);
    let search_json: Value = serde_json::from_str(&search_resp.body).unwrap();
    let hits = search_json["result"]["structuredContent"]["hits"]
        .as_array()
        .unwrap();
    assert!(
        hits.iter()
            .any(|h| h["rel_path"].as_str() == Some("Notes/SyncedFromMobile.md")),
        "search_vault missed live-watched file: {search_json}"
    );

    // 6. DELETE /mcp terminates session -> follow-up POST returns 404
    drop(sse_reader);
    let del_resp = send_http(
        &addr,
        "DELETE",
        "/mcp",
        &[("Authorization", &auth_header), ("Mcp-Session-Id", &sid)],
        None,
    );
    assert_eq!(del_resp.status, 204);

    let after_del = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{}}"#),
    );
    assert_eq!(after_del.status, 404);
    assert_security_headers(&after_del, "no-store");

    // 7. Per-IP failed-authentication rate limiting: 10 invalid Bearer requests -> 401, 11th -> 429
    for attempt in 1..=10 {
        let bad = send_http(
            &addr,
            "POST",
            "/mcp",
            &[
                ("Authorization", "Bearer omcp_invalid_token_attempt"),
                ("Content-Type", "application/json"),
            ],
            Some(r#"{"jsonrpc":"2.0","id":5,"method":"initialize","params":{}}"#),
        );
        assert_eq!(
            bad.status, 401,
            "expected 401 on invalid auth attempt #{attempt}, got {}",
            bad.status
        );
    }

    let rate_limited = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"jsonrpc":"2.0","id":6,"method":"initialize","params":{}}"#),
    );
    assert_eq!(rate_limited.status, 429);
    assert_eq!(
        rate_limited.headers.get("retry-after").map(String::as_str),
        Some("60")
    );
    assert_security_headers(&rate_limited, "no-store");
}

fn hex_decode(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2), "odd hex length: {hex}");
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let s = std::str::from_utf8(pair).unwrap();
            u8::from_str_radix(s, 16).unwrap()
        })
        .collect()
}

fn hex_encode_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn current_unix_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

fn verify_ed25519_response_proof(
    resp: &HttpResp,
    method: &str,
    path: &str,
    host_no_port: &str,
    client_nonce: &str,
    expected_pubkey_hex: &str,
    expected_key_id: &str,
) {
    let pubkey_hex = resp
        .headers
        .get("x-obsidian-server-pubkey")
        .expect("missing X-Obsidian-Server-Pubkey header");
    assert_eq!(pubkey_hex, expected_pubkey_hex);

    let key_id = resp
        .headers
        .get("x-obsidian-server-key-id")
        .expect("missing X-Obsidian-Server-Key-Id header");
    assert_eq!(key_id, expected_key_id);

    let server_ts: i64 = resp
        .headers
        .get("x-obsidian-server-timestamp")
        .expect("missing X-Obsidian-Server-Timestamp header")
        .parse()
        .expect("valid integer timestamp");

    let proof_hex = resp
        .headers
        .get("x-obsidian-server-proof")
        .expect("missing X-Obsidian-Server-Proof header");
    assert_eq!(proof_hex.len(), 128);

    let body_sha256_hex = hex_encode_lower(&Sha256::digest(resp.body.as_bytes()));
    let canonical = format!(
        "obsidian-mcp-hub-proof-v1\n{}\n{path}\n{}\n{}\n{server_ts}\n{body_sha256_hex}",
        method.to_ascii_uppercase(),
        host_no_port.to_ascii_lowercase(),
        client_nonce.to_ascii_lowercase(),
    );
    let pub_bytes = hex_decode(pubkey_hex);
    let sig_bytes = hex_decode(proof_hex);
    UnparsedPublicKey::new(&ED25519, &pub_bytes)
        .verify(canonical.as_bytes(), &sig_bytes)
        .expect("Ed25519 response proof verification failed");
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_ed25519_challenge_response_and_anti_replay() {
    let vault = TestVault::new().write_file("Notes/Alpha.md", "# Alpha\n\nZero-trust proof.\n");
    let tmp = TempDir::new().unwrap();
    let token_path = tmp.path().join("http-token");
    let secret = "omcp_11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff";
    std::fs::write(&token_path, format!("{secret}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let identity_path = tmp.path().join("identity.ed25519");
    let identity = ServerIdentity::generate_to_file(&identity_path, false).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
        .args([
            "serve",
            "--vault",
            vault.root_path().to_str().unwrap(),
            "--no-cache",
            "--no-projections",
            "--model-dir",
            tmp.path().to_str().unwrap(),
            "--http",
            "127.0.0.1:0",
            "--auth-token-file",
            token_path.to_str().unwrap(),
            "--identity-key-file",
            identity_path.to_str().unwrap(),
            "--require-client-nonce",
            "--watch-interval-ms",
            "0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn obsidian-mcp-hub with identity");

    let stderr = child.stderr.take().unwrap();
    let _guard = ChildGuard(Some(child));

    let mut reader = BufReader::new(stderr);
    let mut addr = String::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if let Some(idx) = line.find("listening on http://") {
            let rest = &line[idx + "listening on http://".len()..];
            if let Some((host_port, _)) = rest.split_once("/mcp") {
                addr = host_port.to_string();
                break;
            }
        }
    }
    assert!(!addr.is_empty(), "did not observe HTTP listening banner");

    let now_ts = current_unix_secs().to_string();
    let health_nonce = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let health = send_http(
        &addr,
        "GET",
        "/health",
        &[
            ("X-Obsidian-Client-Nonce", health_nonce),
            ("X-Obsidian-Client-Timestamp", &now_ts),
        ],
        None,
    );
    assert_eq!(health.status, 200);
    let health_json: Value = serde_json::from_str(&health.body).unwrap();
    assert_eq!(
        health_json["server_public_key"].as_str(),
        Some(identity.public_key_hex.as_str())
    );
    assert_eq!(
        health_json["server_key_id"].as_str(),
        Some(identity.key_id.as_str())
    );
    assert_eq!(health_json["tls_enabled"].as_bool(), Some(false));
    assert_eq!(health_json["mtls_enabled"].as_bool(), Some(false));
    verify_ed25519_response_proof(
        &health,
        "GET",
        "/health",
        "127.0.0.1",
        health_nonce,
        &identity.public_key_hex,
        &identity.key_id,
    );

    let auth_header = format!("Bearer {secret}");
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "proof-e2e", "version": "0.1.0" }
        }
    })
    .to_string();

    // Missing nonce when --require-client-nonce is enabled -> 401
    let missing_nonce = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&init_body),
    );
    assert_eq!(missing_nonce.status, 401);

    // Valid initialize with client challenge -> 200 + verified Ed25519 proof
    let init_nonce = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let init_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
            ("X-Obsidian-Client-Nonce", init_nonce),
            ("X-Obsidian-Client-Timestamp", &now_ts),
        ],
        Some(&init_body),
    );
    assert_eq!(init_resp.status, 200, "init failed: {}", init_resp.body);
    verify_ed25519_response_proof(
        &init_resp,
        "POST",
        "/mcp",
        "127.0.0.1",
        init_nonce,
        &identity.public_key_hex,
        &identity.key_id,
    );
    let sid = init_resp.headers.get("mcp-session-id").unwrap().clone();

    // Replay exact same (nonce, timestamp) -> 401
    let replay_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
            ("X-Obsidian-Client-Nonce", init_nonce),
            ("X-Obsidian-Client-Timestamp", &now_ts),
        ],
        Some(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#),
    );
    assert_eq!(replay_resp.status, 401);

    // Stale timestamp (skewed by 300s) -> 401
    let stale_ts = (current_unix_secs() - 300).to_string();
    let stale_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
            (
                "X-Obsidian-Client-Nonce",
                "cccccccccccccccccccccccccccccccc",
            ),
            ("X-Obsidian-Client-Timestamp", &stale_ts),
        ],
        Some(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}"#),
    );
    assert_eq!(stale_resp.status, 401);

    // tools/call with fresh nonce succeeds and carries valid proof
    let call_nonce = "dddddddddddddddddddddddddddddddd";
    let call_ts = current_unix_secs().to_string();
    let call_body = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "search_vault",
            "arguments": { "query": "Zero-trust", "mode": "bm25" }
        }
    })
    .to_string();
    let call_resp = send_http(
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Mcp-Session-Id", &sid),
            ("Content-Type", "application/json"),
            ("X-Obsidian-Client-Nonce", call_nonce),
            ("X-Obsidian-Client-Timestamp", &call_ts),
        ],
        Some(&call_body),
    );
    assert_eq!(call_resp.status, 200);
    verify_ed25519_response_proof(
        &call_resp,
        "POST",
        "/mcp",
        "127.0.0.1",
        call_nonce,
        &identity.public_key_hex,
        &identity.key_id,
    );
}

#[allow(clippy::disallowed_methods)]
async fn send_tls_http(
    connector: &TlsConnector,
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<(HttpResp, Option<rustls::ProtocolVersion>), String> {
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| format!("tcp connect: {e}"))?;
    let server_name = ServerName::try_from("localhost").unwrap();
    let mut tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| format!("tls connect: {e}"))?;
    let proto = tls.get_ref().1.protocol_version();

    let payload = body.unwrap_or("");
    let mut raw = format!("{method} {path} HTTP/1.1\r\n");
    raw.push_str("Host: localhost\r\n");
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_some() {
        raw.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    raw.push_str("Connection: close\r\n\r\n");
    raw.push_str(payload);

    tls.write_all(raw.as_bytes())
        .await
        .map_err(|e| format!("tls write: {e}"))?;
    tls.flush().await.map_err(|e| format!("tls flush: {e}"))?;

    let mut resp_bytes = Vec::new();
    tls.read_to_end(&mut resp_bytes)
        .await
        .map_err(|e| format!("tls read: {e}"))?;
    if resp_bytes.is_empty() {
        return Err("empty TLS response (peer closed / alert)".to_string());
    }
    let resp_text = String::from_utf8_lossy(&resp_bytes);
    let (head, body_part) = resp_text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "missing HTTP response header terminator".to_string())?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();

    let mut hdrs = std::collections::BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok((
        HttpResp {
            status,
            headers: hdrs,
            body: body_part.to_string(),
        },
        proto,
    ))
}

#[tokio::test]
#[allow(clippy::disallowed_methods, deprecated)]
async fn e2e_native_tls13_and_mtls_enforcement() {
    let vault = TestVault::new().write_file("Notes/Mtls.md", "# mTLS\n\nTLS 1.3 verified.\n");
    let tmp = TempDir::new().unwrap();
    let token_path = tmp.path().join("http-token");
    let secret = "omcp_aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
    std::fs::write(&token_path, format!("{secret}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let identity_path = tmp.path().join("identity.ed25519");
    let identity = ServerIdentity::generate_to_file(&identity_path, false).unwrap();

    let tls_dir = tmp.path().join("tls");
    let bundle = generate_mtls_bundle(&tls_dir, &[], "test-client", false).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
        .args([
            "serve",
            "--vault",
            vault.root_path().to_str().unwrap(),
            "--no-cache",
            "--no-projections",
            "--model-dir",
            tmp.path().to_str().unwrap(),
            "--http",
            "127.0.0.1:0",
            "--auth-token-file",
            token_path.to_str().unwrap(),
            "--identity-key-file",
            identity_path.to_str().unwrap(),
            "--tls-cert",
            bundle.server_cert.to_str().unwrap(),
            "--tls-key",
            bundle.server_key.to_str().unwrap(),
            "--tls-client-ca",
            bundle.ca_cert.to_str().unwrap(),
            "--watch-interval-ms",
            "0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mTLS obsidian-mcp-hub");

    let stderr = child.stderr.take().unwrap();
    let _guard = ChildGuard(Some(child));

    let addr = tokio::task::spawn_blocking(move || {
        let mut reader = BufReader::new(stderr);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if let Some(idx) = line.find("listening on https://") {
                let rest = &line[idx + "listening on https://".len()..];
                if let Some((host_port, _)) = rest.split_once("/mcp") {
                    return host_port.to_string();
                }
            }
        }
        String::new()
    })
    .await
    .unwrap();
    assert!(!addr.is_empty(), "did not observe HTTPS listening banner");

    let ca_bytes = std::fs::read(&bundle.ca_cert).unwrap();
    let ca_certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&ca_bytes)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    for c in ca_certs {
        roots.add(c).unwrap();
    }
    let roots = Arc::new(roots);
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    // 1. Valid CA-signed client cert -> TLS 1.3 handshake + 200 OK on /health & /mcp
    let client_cert_bytes = std::fs::read(&bundle.client_cert).unwrap();
    let client_key_bytes = std::fs::read(&bundle.client_key).unwrap();
    let client_certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(&client_cert_bytes)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
    let client_key = PrivateKeyDer::from_pem_slice(&client_key_bytes).unwrap();

    let valid_client_cfg = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(Arc::clone(&roots))
        .with_client_auth_cert(client_certs, client_key)
        .unwrap();
    let valid_connector = TlsConnector::from(Arc::new(valid_client_cfg));

    let health_nonce = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let now_ts = current_unix_secs().to_string();
    let (health_resp, proto) = send_tls_http(
        &valid_connector,
        &addr,
        "GET",
        "/health",
        &[
            ("X-Obsidian-Client-Nonce", health_nonce),
            ("X-Obsidian-Client-Timestamp", &now_ts),
        ],
        None,
    )
    .await
    .expect("valid mTLS /health must succeed");
    assert_eq!(proto, Some(rustls::ProtocolVersion::TLSv1_3));
    assert_eq!(health_resp.status, 200);
    let health_json: Value = serde_json::from_str(&health_resp.body).unwrap();
    assert_eq!(health_json["tls_enabled"].as_bool(), Some(true));
    assert_eq!(health_json["mtls_enabled"].as_bool(), Some(true));
    verify_ed25519_response_proof(
        &health_resp,
        "GET",
        "/health",
        "localhost",
        health_nonce,
        &identity.public_key_hex,
        &identity.key_id,
    );

    let auth_header = format!("Bearer {secret}");
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "mtls-e2e", "version": "0.1.0" }
        }
    })
    .to_string();
    let mcp_nonce = "ffffffffffffffffffffffffffffffff";
    let (mcp_resp, _) = send_tls_http(
        &valid_connector,
        &addr,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
            ("X-Obsidian-Client-Nonce", mcp_nonce),
            ("X-Obsidian-Client-Timestamp", &now_ts),
        ],
        Some(&init_body),
    )
    .await
    .expect("valid mTLS /mcp initialize must succeed");
    assert_eq!(mcp_resp.status, 200);
    verify_ed25519_response_proof(
        &mcp_resp,
        "POST",
        "/mcp",
        "localhost",
        mcp_nonce,
        &identity.public_key_hex,
        &identity.key_id,
    );

    // 2. No client cert -> TLS handshake error
    let no_cert_cfg = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(Arc::clone(&roots))
        .with_no_client_auth();
    let no_cert_connector = TlsConnector::from(Arc::new(no_cert_cfg));
    let no_cert_res = send_tls_http(&no_cert_connector, &addr, "GET", "/health", &[], None).await;
    assert!(
        no_cert_res.is_err(),
        "expected TLS failure without client cert, got {no_cert_res:?}"
    );

    // 3. Untrusted self-signed client cert -> TLS handshake error
    let rogue_key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
    let rogue_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    let rogue_cert = rogue_params.self_signed(&rogue_key).unwrap();
    let rogue_cert_der = CertificateDer::from(rogue_cert.der().to_vec());
    let rogue_key_der =
        PrivateKeyDer::from_pem_slice(rogue_key.serialize_pem().as_bytes()).unwrap();

    let untrusted_cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_client_auth_cert(vec![rogue_cert_der], rogue_key_der)
        .unwrap();
    let untrusted_connector = TlsConnector::from(Arc::new(untrusted_cfg));
    let untrusted_res =
        send_tls_http(&untrusted_connector, &addr, "GET", "/health", &[], None).await;
    assert!(
        untrusted_res.is_err(),
        "expected TLS failure with untrusted client cert, got {untrusted_res:?}"
    );
}
