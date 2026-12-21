#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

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
