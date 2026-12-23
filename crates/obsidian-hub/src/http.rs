use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use obsidian_core::error::{VaultError, VaultResult};
use obsidian_mcp::mcp::server::ObsidianServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream,
    WriteHalf,
};
use tokio::net::TcpListener;
use tokio::sync::{RwLock, Semaphore, broadcast, oneshot};
use tokio::task::JoinHandle;

use crate::identity::{NonceReplayGuard, ServerIdentity};
use crate::tls::{TlsServerFiles, build_tls_acceptor};

const MAX_CONCURRENT_CONNECTIONS: usize = 64;
const MAX_SSE_CONNECTIONS: usize = 32;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);
const INIT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const SESSION_IDLE_TTL: Duration = Duration::from_secs(3600);
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADERS_COUNT: usize = 64;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const DUPLEX_BUFFER_BYTES: usize = 256 * 1024;
const NOTIF_CHANNEL_CAPACITY: usize = 128;
const MIN_AUTH_TOKEN_CHARS: usize = 32;
const AUTH_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const AUTH_RATE_LIMIT_MAX_FAILURES: u32 = 10;
const AUTH_RATE_LIMIT_MAX_TRACKED_IPS: usize = 1024;

/// Configuration for the hardened Streamable HTTP MCP 2025-11-25 server.
#[derive(Clone)]
pub struct HttpServerConfig {
    pub bind_addr: SocketAddr,
    pub allow_non_loopback: bool,
    pub auth_token: String,
    pub allowed_hosts: Vec<String>,
    pub allowed_origins: Vec<String>,
    pub watch_interval_ms: u64,
    pub max_sessions: usize,
    pub identity: Option<Arc<ServerIdentity>>,
    pub tls: Option<TlsServerFiles>,
    pub require_client_nonce: bool,
}

impl std::fmt::Debug for HttpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpServerConfig")
            .field("bind_addr", &self.bind_addr)
            .field("allow_non_loopback", &self.allow_non_loopback)
            .field("auth_token", &"[REDACTED]")
            .field("allowed_hosts", &self.allowed_hosts)
            .field("allowed_origins", &self.allowed_origins)
            .field("watch_interval_ms", &self.watch_interval_ms)
            .field("max_sessions", &self.max_sessions)
            .field("identity", &self.identity)
            .field("tls", &self.tls)
            .field("require_client_nonce", &self.require_client_nonce)
            .finish()
    }
}

impl HttpServerConfig {
    /// Validate security invariants before binding any TCP socket.
    pub fn validate(&self) -> VaultResult<()> {
        if !self.bind_addr.ip().is_loopback() && !self.allow_non_loopback {
            return Err(VaultError::policy_denied(format!(
                "Refusing to bind HTTP MCP server to non-loopback address '{}' without --allow-non-loopback (recommended: bind 127.0.0.1 and terminate TLS with Tailscale Serve or Caddy)",
                self.bind_addr
            )));
        }
        if self.auth_token.trim().len() < MIN_AUTH_TOKEN_CHARS {
            return Err(VaultError::validation(format!(
                "HTTP auth token must be at least {MIN_AUTH_TOKEN_CHARS} characters"
            )));
        }
        if self.max_sessions == 0 {
            return Err(VaultError::validation(
                "HTTP max_sessions must be at least 1",
            ));
        }
        Ok(())
    }
}

/// Generate a CSPRNG 256-bit lowercase hex token with `prefix`.
pub fn generate_random_hex_token(prefix: &str) -> VaultResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| {
        VaultError::internal(format!("OS CSPRNG failure generating auth token: {err}"))
    })?;
    let mut out = String::with_capacity(prefix.len() + 64);
    out.push_str(prefix);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

/// Compute raw SHA-256 digest bytes for constant-time token comparison.
#[must_use]
pub fn sha256_bytes(input: &str) -> [u8; 32] {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Constant-time `Authorization: Bearer <token>` verifier using SHA-256 + `subtle::ConstantTimeEq`.
#[must_use]
pub fn verify_bearer_token(auth_header: Option<&str>, expected_sha256: &[u8; 32]) -> bool {
    let Some(raw) = auth_header.map(str::trim) else {
        return false;
    };
    let Some((scheme, token)) = raw.split_once(char::is_whitespace) else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    let token = token.trim();
    if token.is_empty() {
        return false;
    }
    let presented_sha256 = sha256_bytes(token);
    bool::from(presented_sha256.ct_eq(expected_sha256))
}

#[derive(Debug)]
struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

#[derive(Debug)]
enum HttpParseError {
    BadRequest(&'static str),
    PayloadTooLarge(&'static str),
    Timeout(&'static str),
    Eof,
}

pub(crate) fn extract_host_without_port(raw_host: &str) -> Option<String> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    if let Some(after_open) = trimmed.strip_prefix('[') {
        let close = after_open.find(']')?;
        let ipv6 = &after_open[..close];
        let rest = &after_open[close + 1..];
        if !rest.is_empty() {
            let port_str = rest.strip_prefix(':')?;
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        return Some(format!("[{}]", ipv6.to_ascii_lowercase()));
    }

    if trimmed.matches(':').count() == 1
        && let Some((host, port_str)) = trimmed.split_once(':')
    {
        if host.is_empty() || port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return Some(host.to_ascii_lowercase());
    }

    Some(trimmed.to_ascii_lowercase())
}

fn normalize_allowed_host(entry: &str) -> Option<String> {
    let t = entry.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    extract_host_without_port(&t).or(Some(t))
}

fn is_host_allowed(raw_host: Option<&str>, allowed_hosts: &[String]) -> bool {
    let Some(raw) = raw_host else {
        return false;
    };
    let Some(host) = extract_host_without_port(raw) else {
        return false;
    };
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]") {
        return true;
    }
    allowed_hosts
        .iter()
        .filter_map(|h| normalize_allowed_host(h))
        .any(|allowed| {
            allowed == host || allowed.trim_matches(['[', ']']) == host.trim_matches(['[', ']'])
        })
}

fn is_loopback_http_origin(origin_lower: &str) -> bool {
    for prefix in [
        "http://localhost",
        "https://localhost",
        "http://127.0.0.1",
        "https://127.0.0.1",
        "http://[::1]",
        "https://[::1]",
    ] {
        if origin_lower == prefix {
            return true;
        }
        if let Some(rest) = origin_lower.strip_prefix(prefix)
            && let Some(port) = rest.strip_prefix(':')
            && !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

fn is_origin_allowed(origin: &str, allowed_origins: &[String]) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "app://obsidian.md"
        || lower == "capacitor://localhost"
        || is_loopback_http_origin(&lower)
    {
        return true;
    }
    allowed_origins
        .iter()
        .any(|o| o.trim().eq_ignore_ascii_case(trimmed))
}

struct SessionInner {
    writer: Arc<tokio::sync::Mutex<WriteHalf<DuplexStream>>>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<String>>>>,
    notif_tx: broadcast::Sender<String>,
    last_active: Mutex<Instant>,
    server_task: Mutex<Option<JoinHandle<()>>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    reminder_task: Mutex<Option<JoinHandle<()>>>,
    staleness_task: Mutex<Option<JoinHandle<()>>>,
}

impl SessionInner {
    fn touch(&self) {
        if let Ok(mut g) = self.last_active.lock() {
            *g = Instant::now();
        }
    }

    fn is_expired(&self, now: Instant) -> bool {
        self.last_active
            .lock()
            .map(|t| now.duration_since(*t) > SESSION_IDLE_TTL)
            .unwrap_or(false)
    }

    fn abort_background_tasks(&self) {
        for slot in [
            &self.server_task,
            &self.reader_task,
            &self.reminder_task,
            &self.staleness_task,
        ] {
            if let Ok(mut g) = slot.lock()
                && let Some(handle) = g.take()
            {
                handle.abort();
            }
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.clear();
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct AuthFailureWindow {
    failures: u32,
    window_start: Instant,
}

#[derive(Debug, Default)]
struct AuthRateLimiter {
    entries: Mutex<HashMap<IpAddr, AuthFailureWindow>>,
}

impl AuthRateLimiter {
    fn is_blocked_at(&self, ip: IpAddr, now: Instant) -> bool {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(&entry) = guard.get(&ip) else {
            return false;
        };
        if now.duration_since(entry.window_start) >= AUTH_RATE_LIMIT_WINDOW {
            guard.remove(&ip);
            return false;
        }
        entry.failures >= AUTH_RATE_LIMIT_MAX_FAILURES
    }

    fn is_blocked(&self, ip: IpAddr) -> bool {
        self.is_blocked_at(ip, Instant::now())
    }

    fn record_failure_at(&self, ip: IpAddr, now: Instant) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get_mut(&ip) {
            if now.duration_since(entry.window_start) >= AUTH_RATE_LIMIT_WINDOW {
                entry.failures = 1;
                entry.window_start = now;
            } else {
                entry.failures = entry.failures.saturating_add(1);
            }
            return;
        }

        if guard.len() >= AUTH_RATE_LIMIT_MAX_TRACKED_IPS {
            guard.retain(|_, v| now.duration_since(v.window_start) < AUTH_RATE_LIMIT_WINDOW);
            while guard.len() >= AUTH_RATE_LIMIT_MAX_TRACKED_IPS {
                let Some(oldest_ip) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.window_start)
                    .map(|(k, _)| *k)
                else {
                    break;
                };
                guard.remove(&oldest_ip);
            }
        }

        guard.insert(
            ip,
            AuthFailureWindow {
                failures: 1,
                window_start: now,
            },
        );
    }

    fn record_failure(&self, ip: IpAddr) {
        self.record_failure_at(ip, Instant::now());
    }

    fn record_success(&self, ip: IpAddr) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&ip);
    }
}

struct HttpAppState {
    server: ObsidianServer,
    expected_token_sha256: [u8; 32],
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    max_sessions: usize,
    sessions: RwLock<HashMap<String, Arc<SessionInner>>>,
    global_notif_tx: broadcast::Sender<String>,
    auth_limiter: AuthRateLimiter,
    sse_sem: Arc<Semaphore>,
    identity: Arc<ServerIdentity>,
    nonce_guard: NonceReplayGuard,
    require_client_nonce: bool,
    tls_enabled: bool,
    mtls_enabled: bool,
}

/// Start the hardened Streamable HTTP MCP 2025-11-25 server and block until Ctrl-C or `shutdown`.
pub async fn serve_http(
    server: ObsidianServer,
    cfg: HttpServerConfig,
    shutdown: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
) -> VaultResult<()> {
    cfg.validate()?;

    let tls_acceptor = match cfg.tls.as_ref() {
        Some(files) => Some(build_tls_acceptor(files)?),
        None => None,
    };
    let tls_enabled = tls_acceptor.is_some();
    let mtls_enabled = cfg
        .tls
        .as_ref()
        .is_some_and(|files| files.client_ca_path.is_some());
    let identity = match cfg.identity.as_ref() {
        Some(id) => Arc::clone(id),
        None => Arc::new(ServerIdentity::generate_ephemeral()?),
    };

    let listener = TcpListener::bind(cfg.bind_addr).await.map_err(|err| {
        VaultError::internal(format!(
            "Failed to bind HTTP MCP server on {}: {err}",
            cfg.bind_addr
        ))
    })?;
    let local_addr = listener.local_addr().map_err(|err| {
        VaultError::internal(format!("Failed to inspect HTTP local address: {err}"))
    })?;

    let (global_notif_tx, _) = broadcast::channel::<String>(NOTIF_CHANNEL_CAPACITY);
    let state = Arc::new(HttpAppState {
        server: server.clone(),
        expected_token_sha256: sha256_bytes(&cfg.auth_token),
        allowed_hosts: cfg.allowed_hosts.clone(),
        allowed_origins: cfg.allowed_origins.clone(),
        max_sessions: cfg.max_sessions,
        sessions: RwLock::new(HashMap::new()),
        global_notif_tx: global_notif_tx.clone(),
        auth_limiter: AuthRateLimiter::default(),
        sse_sem: Arc::new(Semaphore::new(MAX_SSE_CONNECTIONS)),
        identity: Arc::clone(&identity),
        nonce_guard: NonceReplayGuard::new(),
        require_client_nonce: cfg.require_client_nonce,
        tls_enabled,
        mtls_enabled,
    });

    let watcher_handle = if cfg.watch_interval_ms > 0 {
        Some(spawn_http_vault_watcher(
            server.clone(),
            global_notif_tx,
            Duration::from_millis(cfg.watch_interval_ms.max(250)),
        ))
    } else {
        None
    };

    let scheme = if tls_enabled { "https" } else { "http" };
    let short_key_id = &identity.key_id[..8.min(identity.key_id.len())];
    eprintln!(
        "obsidian-mcp-hub listening on {scheme}://{local_addr}/mcp (vaults={}, watch_ms={}, mtls={mtls_enabled}, identity=key:{short_key_id} pubkey={})",
        server.vault_engines().len(),
        cfg.watch_interval_ms,
        identity.public_key_hex,
    );

    let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    let mut shutdown_fut: Pin<Box<dyn Future<Output = ()> + Send>> = match shutdown {
        Some(f) => f,
        None => Box::pin(async {
            let _ = tokio::signal::ctrl_c().await;
        }),
    };

    loop {
        tokio::select! {
            _ = &mut shutdown_fut => {
                break;
            }
            accept_res = listener.accept() => {
                let Ok((stream, peer_addr)) = accept_res else {
                    continue;
                };
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    if tls_acceptor.is_none() {
                        let mut s = stream;
                        let _ = write_http_response(
                            &mut s,
                            503,
                            "Service Unavailable",
                            &[("Content-Type", "application/json"), ("Connection", "close")],
                            br#"{"error":"Too many concurrent connections"}"#,
                        ).await;
                    }
                    continue;
                };
                let st = Arc::clone(&state);
                let acceptor_opt = tls_acceptor.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Some(acceptor) = acceptor_opt {
                        if let Ok(Ok(tls_stream)) =
                            tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream))
                                .await
                        {
                            handle_connection(tls_stream, peer_addr.ip(), st).await;
                        }
                    } else {
                        handle_connection(stream, peer_addr.ip(), st).await;
                    }
                });
            }
        }
    }

    if let Some(h) = watcher_handle {
        h.abort();
    }
    let drained: Vec<Arc<SessionInner>> = {
        let mut sessions = state.sessions.write().await;
        sessions.drain().map(|(_, s)| s).collect()
    };
    for session in drained {
        session.abort_background_tasks();
    }
    Ok(())
}

fn spawn_http_vault_watcher(
    server: ObsidianServer,
    global_notif_tx: broadcast::Sender<String>,
    interval: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut last_hashes: HashMap<String, String> = HashMap::new();
        for (name, eng) in server.vault_engines() {
            last_hashes.insert(name, eng.vault_hash());
        }

        loop {
            tokio::time::sleep(interval).await;
            let mut changed_any = false;
            for (name, engine) in server.vault_engines() {
                let eng = Arc::clone(&engine);
                let Ok(Ok(refreshed_changed)) =
                    tokio::task::spawn_blocking(move || eng.refresh_if_changed()).await
                else {
                    continue;
                };
                let cur_hash = engine.vault_hash();
                let hash_differs = last_hashes.get(&name) != Some(&cur_hash);
                if refreshed_changed || hash_differs {
                    last_hashes.insert(name, cur_hash);
                    changed_any = true;
                }
            }

            if changed_any {
                for uri in [
                    "ui://obsidian-mcp/dashboard",
                    "ui://obsidian-mcp/board",
                    "ui://obsidian-mcp/graph",
                    "obsidian://stats",
                ] {
                    let msg = json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/resources/updated",
                        "params": { "uri": uri }
                    });
                    if let Ok(line) = serde_json::to_string(&msg) {
                        let _ = global_notif_tx.send(line);
                    }
                }
            }
        }
    })
}

struct ProofContext {
    method: String,
    path: String,
    host: String,
    client_nonce: String,
}

fn current_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn append_proof_headers(
    headers: &mut Vec<(String, String)>,
    identity: &ServerIdentity,
    ctx: &ProofContext,
    body_bytes: Option<&[u8]>,
) {
    let server_ts = current_epoch_secs();
    let proof_sig = identity.sign_response_proof(
        &ctx.method,
        &ctx.path,
        &ctx.host,
        &ctx.client_nonce,
        server_ts,
        body_bytes,
    );
    headers.push((
        "X-Obsidian-Server-Pubkey".to_string(),
        identity.public_key_hex.clone(),
    ));
    headers.push((
        "X-Obsidian-Server-Key-Id".to_string(),
        identity.key_id.clone(),
    ));
    headers.push((
        "X-Obsidian-Server-Timestamp".to_string(),
        server_ts.to_string(),
    ));
    headers.push(("X-Obsidian-Server-Proof".to_string(), proof_sig));
}

fn validate_health_challenge(req: &ParsedHttpRequest) -> Result<String, ()> {
    if let Some(ts_str) = req
        .headers
        .get("x-obsidian-client-timestamp")
        .map(|s| s.trim())
    {
        let ts = ts_str.parse::<i64>().map_err(|_| ())?;
        let skew = current_epoch_secs()
            .checked_sub(ts)
            .and_then(i64::checked_abs);
        if !matches!(skew, Some(d) if d <= NonceReplayGuard::MAX_CLIENT_SKEW_SECS) {
            return Err(());
        }
    }
    match req.headers.get("x-obsidian-client-nonce").map(|s| s.trim()) {
        Some(nonce) => {
            if !NonceReplayGuard::validate_client_nonce(nonce) {
                return Err(());
            }
            Ok(nonce.to_ascii_lowercase())
        }
        None => Ok(String::new()),
    }
}

fn validate_mcp_client_challenge(
    req: &ParsedHttpRequest,
    state: &HttpAppState,
) -> Result<String, ()> {
    let nonce_opt = req.headers.get("x-obsidian-client-nonce").map(|s| s.trim());
    let ts_opt = req
        .headers
        .get("x-obsidian-client-timestamp")
        .map(|s| s.trim());
    match (nonce_opt, ts_opt) {
        (None, None) => {
            if state.require_client_nonce {
                Err(())
            } else {
                Ok(String::new())
            }
        }
        (Some(nonce), Some(ts_str)) => {
            let ts = ts_str.parse::<i64>().map_err(|_| ())?;
            state
                .nonce_guard
                .check_and_record(nonce, ts, current_epoch_secs(), Instant::now())
                .map_err(|_| ())?;
            Ok(nonce.to_ascii_lowercase())
        }
        _ => Err(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_mcp_json_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    mut headers: Vec<(String, String)>,
    body: &[u8],
    state: &HttpAppState,
    validated_origin: Option<&str>,
    proof_ctx: &ProofContext,
) {
    append_cors_headers(&mut headers, validated_origin);
    append_proof_headers(&mut headers, &state.identity, proof_ctx, Some(body));
    let _ = write_http_response_owned(stream, status, reason, &headers, body).await;
}

async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut stream: S,
    peer_ip: IpAddr,
    state: Arc<HttpAppState>,
) {
    handle_connection_inner(&mut stream, peer_ip, state).await;
    let _ = stream.shutdown().await;
}

async fn handle_connection_inner<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: &mut S,
    peer_ip: IpAddr,
    state: Arc<HttpAppState>,
) {
    let req = match read_http_request(&mut stream).await {
        Ok(r) => r,
        Err(HttpParseError::Eof) => return,
        Err(HttpParseError::Timeout(msg)) => {
            let body = serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default();
            let _ = write_http_response(
                &mut stream,
                408,
                "Request Timeout",
                &[
                    ("Content-Type", "application/json"),
                    ("Connection", "close"),
                ],
                &body,
            )
            .await;
            return;
        }
        Err(HttpParseError::PayloadTooLarge(msg)) => {
            let body = serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default();
            let _ = write_http_response(
                &mut stream,
                413,
                "Payload Too Large",
                &[
                    ("Content-Type", "application/json"),
                    ("Connection", "close"),
                ],
                &body,
            )
            .await;
            return;
        }
        Err(HttpParseError::BadRequest(msg)) => {
            let body = serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default();
            let _ = write_http_response(
                &mut stream,
                400,
                "Bad Request",
                &[
                    ("Content-Type", "application/json"),
                    ("Connection", "close"),
                ],
                &body,
            )
            .await;
            return;
        }
    };

    // Host header DNS rebinding guard applies across all routes.
    if !is_host_allowed(
        req.headers.get("host").map(String::as_str),
        &state.allowed_hosts,
    ) {
        let _ = write_http_response(
            &mut stream,
            403,
            "Forbidden",
            &[
                ("Content-Type", "application/json"),
                ("Connection", "close"),
            ],
            br#"{"error":"Forbidden Host header"}"#,
        )
        .await;
        return;
    }

    let normalized_host = req
        .headers
        .get("host")
        .and_then(|h| extract_host_without_port(h))
        .unwrap_or_default();

    // Origin guard when browser/WebView Origin header is present.
    let validated_origin: Option<String> = match req.headers.get("origin") {
        Some(origin) => {
            if !is_origin_allowed(origin, &state.allowed_origins) {
                let _ = write_http_response(
                    &mut stream,
                    403,
                    "Forbidden",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    br#"{"error":"Forbidden Origin header"}"#,
                )
                .await;
                return;
            }
            Some(origin.clone())
        }
        None => None,
    };

    if req.method == "GET" && req.path == "/health" {
        let Ok(client_nonce) = validate_health_challenge(&req) else {
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            append_cors_headers(&mut headers, validated_origin.as_deref());
            let _ = write_http_response_owned(
                &mut stream,
                401,
                "Unauthorized",
                &headers,
                br#"{"error":"Invalid, stale, or replayed client challenge"}"#,
            )
            .await;
            return;
        };
        let body = serde_json::to_vec(&json!({
            "status": "ok",
            "service": "obsidian-mcp",
            "version": env!("CARGO_PKG_VERSION"),
            "server_public_key": state.identity.public_key_hex,
            "server_key_id": state.identity.key_id,
            "tls_enabled": state.tls_enabled,
            "mtls_enabled": state.mtls_enabled,
        }))
        .unwrap_or_else(|_| b"{}".to_vec());
        let proof_ctx = ProofContext {
            method: req.method.clone(),
            path: req.path.clone(),
            host: normalized_host,
            client_nonce,
        };
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            &mut stream,
            200,
            "OK",
            headers,
            &body,
            &state,
            validated_origin.as_deref(),
            &proof_ctx,
        )
        .await;
        return;
    }

    if req.path != "/mcp" {
        let _ = write_http_response(
            &mut stream,
            404,
            "Not Found",
            &[
                ("Content-Type", "application/json"),
                ("Connection", "close"),
            ],
            br#"{"error":"Route not found"}"#,
        )
        .await;
        return;
    }

    if req.method == "OPTIONS" {
        let mut headers = vec![("Connection".to_string(), "close".to_string())];
        append_cors_headers(&mut headers, validated_origin.as_deref());
        let _ = write_http_response_owned(&mut stream, 204, "No Content", &headers, b"").await;
        return;
    }

    if state.auth_limiter.is_blocked(peer_ip) {
        let mut headers = vec![
            ("Retry-After".to_string(), "60".to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        append_cors_headers(&mut headers, validated_origin.as_deref());
        let _ = write_http_response_owned(
            &mut stream,
            429,
            "Too Many Requests",
            &headers,
            br#"{"error":"Too many failed authentication attempts"}"#,
        )
        .await;
        return;
    }

    // Bearer authentication on all /mcp operations (POST, GET, DELETE).
    if !verify_bearer_token(
        req.headers.get("authorization").map(String::as_str),
        &state.expected_token_sha256,
    ) {
        state.auth_limiter.record_failure(peer_ip);
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "WWW-Authenticate".to_string(),
                r#"Bearer realm="obsidian-mcp""#.to_string(),
            ),
            ("Connection".to_string(), "close".to_string()),
        ];
        append_cors_headers(&mut headers, validated_origin.as_deref());
        let _ = write_http_response_owned(
            &mut stream,
            401,
            "Unauthorized",
            &headers,
            br#"{"error":"Invalid or missing Bearer token"}"#,
        )
        .await;
        return;
    }
    state.auth_limiter.record_success(peer_ip);

    let client_nonce = if matches!(req.method.as_str(), "POST" | "GET" | "DELETE") {
        match validate_mcp_client_challenge(&req, &state) {
            Ok(nonce) => nonce,
            Err(()) => {
                let mut headers = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Connection".to_string(), "close".to_string()),
                ];
                append_cors_headers(&mut headers, validated_origin.as_deref());
                let _ = write_http_response_owned(
                    &mut stream,
                    401,
                    "Unauthorized",
                    &headers,
                    br#"{"error":"Invalid, stale, or replayed client challenge"}"#,
                )
                .await;
                return;
            }
        }
    } else {
        String::new()
    };

    let proof_ctx = ProofContext {
        method: req.method.clone(),
        path: req.path.clone(),
        host: normalized_host,
        client_nonce,
    };

    match req.method.as_str() {
        "POST" => {
            handle_mcp_post(
                &mut stream,
                req,
                &state,
                validated_origin.as_deref(),
                &proof_ctx,
            )
            .await
        }
        "GET" => {
            handle_mcp_sse(
                &mut stream,
                req,
                &state,
                validated_origin.as_deref(),
                &proof_ctx,
            )
            .await
        }
        "DELETE" => {
            handle_mcp_delete(
                &mut stream,
                req,
                &state,
                validated_origin.as_deref(),
                &proof_ctx,
            )
            .await
        }
        _ => {
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                (
                    "Allow".to_string(),
                    "GET, POST, DELETE, OPTIONS".to_string(),
                ),
                ("Connection".to_string(), "close".to_string()),
            ];
            append_cors_headers(&mut headers, validated_origin.as_deref());
            let _ = write_http_response_owned(
                &mut stream,
                405,
                "Method Not Allowed",
                &headers,
                br#"{"error":"Method not allowed"}"#,
            )
            .await;
        }
    }
}

async fn handle_mcp_post<S: AsyncWrite + Unpin>(
    stream: &mut S,
    req: ParsedHttpRequest,
    state: &Arc<HttpAppState>,
    validated_origin: Option<&str>,
    proof_ctx: &ProofContext,
) {
    let payload: Value = match serde_json::from_slice::<Value>(&req.body) {
        Ok(v) if v.is_object() => v,
        _ => {
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                400,
                "Bad Request",
                headers,
                br#"{"error":"Request body must be a JSON-RPC 2.0 object"}"#,
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
            return;
        }
    };

    let session_hdr = req
        .headers
        .get("mcp-session-id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let serialized_line = match serde_json::to_string(&payload) {
        Ok(s) => s,
        Err(_) => {
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                400,
                "Bad Request",
                headers,
                br#"{"error":"Failed to serialize JSON-RPC message"}"#,
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
            return;
        }
    };

    if session_hdr.is_none() {
        let method = payload.get("method").and_then(Value::as_str);
        if method != Some("initialize") {
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                400,
                "Bad Request",
                headers,
                br#"{"error":"Missing Mcp-Session-Id for non-initialize request"}"#,
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
            return;
        }

        let Some(id_val) = payload.get("id").filter(|v| !v.is_null()) else {
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                400,
                "Bad Request",
                headers,
                br#"{"error":"initialize request requires a non-null JSON-RPC id"}"#,
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
            return;
        };
        let id_key = canonical_id_key(id_val);

        let session_id = match generate_random_hex_token("") {
            Ok(id) => id,
            Err(_) => {
                let headers = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Connection".to_string(), "close".to_string()),
                ];
                send_mcp_json_response(
                    stream,
                    500,
                    "Internal Server Error",
                    headers,
                    br#"{"error":"Failed to allocate session ID"}"#,
                    state,
                    validated_origin,
                    proof_ctx,
                )
                .await;
                return;
            }
        };

        let session = {
            let mut guard = state.sessions.write().await;
            let now = Instant::now();
            let expired_keys: Vec<String> = guard
                .iter()
                .filter(|(_, s)| s.is_expired(now))
                .map(|(k, _)| k.clone())
                .collect();
            for k in expired_keys {
                if let Some(s) = guard.remove(&k) {
                    s.abort_background_tasks();
                }
            }
            if guard.len() >= state.max_sessions {
                let headers = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Connection".to_string(), "close".to_string()),
                ];
                send_mcp_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    headers,
                    br#"{"error":"Maximum active MCP HTTP sessions reached"}"#,
                    state,
                    validated_origin,
                    proof_ctx,
                )
                .await;
                return;
            }

            let created = match spawn_session(&state.server).await {
                Ok(s) => s,
                Err(err) => {
                    let body =
                        serde_json::to_vec(&json!({ "error": err.message })).unwrap_or_default();
                    let headers = vec![
                        ("Content-Type".to_string(), "application/json".to_string()),
                        ("Connection".to_string(), "close".to_string()),
                    ];
                    send_mcp_json_response(
                        stream,
                        500,
                        "Internal Server Error",
                        headers,
                        &body,
                        state,
                        validated_origin,
                        proof_ctx,
                    )
                    .await;
                    return;
                }
            };
            guard.insert(session_id.clone(), Arc::clone(&created));
            created
        };

        let resp_res =
            send_rpc_request(&session, &id_key, &serialized_line, INIT_RESPONSE_TIMEOUT).await;
        match resp_res {
            Ok(resp_json) => {
                let headers = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Mcp-Session-Id".to_string(), session_id),
                    ("Connection".to_string(), "close".to_string()),
                ];
                send_mcp_json_response(
                    stream,
                    200,
                    "OK",
                    headers,
                    resp_json.as_bytes(),
                    state,
                    validated_origin,
                    proof_ctx,
                )
                .await;
            }
            Err(err_msg) => {
                if let Some(removed) = state.sessions.write().await.remove(&session_id) {
                    removed.abort_background_tasks();
                }
                let body = serde_json::to_vec(&json!({ "error": err_msg })).unwrap_or_default();
                let headers = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Connection".to_string(), "close".to_string()),
                ];
                send_mcp_json_response(
                    stream,
                    500,
                    "Internal Server Error",
                    headers,
                    &body,
                    state,
                    validated_origin,
                    proof_ctx,
                )
                .await;
            }
        }
        return;
    }

    let session_id = session_hdr.unwrap();
    let session = {
        let guard = state.sessions.read().await;
        guard.get(&session_id).cloned()
    };
    let Some(session) = session else {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            stream,
            404,
            "Not Found",
            headers,
            br#"{"error":"Unknown or expired Mcp-Session-Id"}"#,
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
        return;
    };
    session.touch();

    let id_opt = payload.get("id").filter(|v| !v.is_null());
    let Some(id_val) = id_opt else {
        // Notification (no response expected, return 202 Accepted)
        if write_session_line(&session, &serialized_line)
            .await
            .is_err()
        {
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                502,
                "Bad Gateway",
                headers,
                br#"{"error":"MCP session transport closed"}"#,
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
            return;
        }
        let headers = vec![
            ("Mcp-Session-Id".to_string(), session_id),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            stream,
            202,
            "Accepted",
            headers,
            b"",
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
        return;
    };

    let id_key = canonical_id_key(id_val);
    match send_rpc_request(
        &session,
        &id_key,
        &serialized_line,
        REQUEST_RESPONSE_TIMEOUT,
    )
    .await
    {
        Ok(resp_json) => {
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Mcp-Session-Id".to_string(), session_id),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                200,
                "OK",
                headers,
                resp_json.as_bytes(),
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
        }
        Err(err_msg) => {
            let body = serde_json::to_vec(&json!({ "error": err_msg })).unwrap_or_default();
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ];
            send_mcp_json_response(
                stream,
                504,
                "Gateway Timeout",
                headers,
                &body,
                state,
                validated_origin,
                proof_ctx,
            )
            .await;
        }
    }
}

async fn handle_mcp_sse<S: AsyncWrite + Unpin>(
    stream: &mut S,
    req: ParsedHttpRequest,
    state: &Arc<HttpAppState>,
    validated_origin: Option<&str>,
    proof_ctx: &ProofContext,
) {
    let accept = req
        .headers
        .get("accept")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !accept.is_empty() && !accept.contains("text/event-stream") && !accept.contains("*/*") {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            stream,
            406,
            "Not Acceptable",
            headers,
            br#"{"error":"Accept header must allow text/event-stream"}"#,
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
        return;
    }

    let session_id = req
        .headers
        .get("mcp-session-id")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let session = {
        let guard = state.sessions.read().await;
        guard.get(&session_id).cloned()
    };
    let Some(session) = session else {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            stream,
            404,
            "Not Found",
            headers,
            br#"{"error":"Missing or unknown Mcp-Session-Id"}"#,
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
        return;
    };

    let Ok(_sse_permit) = state.sse_sem.clone().try_acquire_owned() else {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            stream,
            503,
            "Service Unavailable",
            headers,
            br#"{"error":"Too many active SSE streams"}"#,
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
        return;
    };

    session.touch();

    let mut headers = vec![
        ("Content-Type".to_string(), "text/event-stream".to_string()),
        ("Cache-Control".to_string(), "no-cache".to_string()),
        ("Connection".to_string(), "keep-alive".to_string()),
        ("X-Accel-Buffering".to_string(), "no".to_string()),
        ("Mcp-Session-Id".to_string(), session_id),
    ];
    append_cors_headers(&mut headers, validated_origin);
    append_proof_headers(&mut headers, &state.identity, proof_ctx, None);

    if write_sse_headers(stream, &headers).await.is_err() {
        return;
    }

    let mut session_rx = session.notif_tx.subscribe();
    let mut global_rx = state.global_notif_tx.subscribe();
    let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let _ = keepalive.tick().await;

    loop {
        tokio::select! {
            msg_res = session_rx.recv() => {
                match msg_res {
                    Ok(line) => {
                        session.touch();
                        if write_sse_event(stream, &line).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            msg_res = global_rx.recv() => {
                match msg_res {
                    Ok(line) => {
                        session.touch();
                        if write_sse_event(stream, &line).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = keepalive.tick() => {
                if stream.write_all(b": keepalive\n\n").await.is_err()
                    || stream.flush().await.is_err()
                {
                    break;
                }
            }
        }
    }
}

async fn handle_mcp_delete<S: AsyncWrite + Unpin>(
    stream: &mut S,
    req: ParsedHttpRequest,
    state: &Arc<HttpAppState>,
    validated_origin: Option<&str>,
    proof_ctx: &ProofContext,
) {
    let session_id = req
        .headers
        .get("mcp-session-id")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let removed = if session_id.is_empty() {
        None
    } else {
        state.sessions.write().await.remove(&session_id)
    };

    if let Some(session) = removed {
        session.abort_background_tasks();
        let headers = vec![("Connection".to_string(), "close".to_string())];
        send_mcp_json_response(
            stream,
            204,
            "No Content",
            headers,
            b"",
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
    } else {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Connection".to_string(), "close".to_string()),
        ];
        send_mcp_json_response(
            stream,
            404,
            "Not Found",
            headers,
            br#"{"error":"Unknown or expired Mcp-Session-Id"}"#,
            state,
            validated_origin,
            proof_ctx,
        )
        .await;
    }
}

async fn spawn_session(server: &ObsidianServer) -> VaultResult<Arc<SessionInner>> {
    let (client_io, server_io) = tokio::io::duplex(DUPLEX_BUFFER_BYTES);
    let (client_read, client_write) = tokio::io::split(client_io);

    let pending: Arc<Mutex<HashMap<String, oneshot::Sender<String>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let (notif_tx, _) = broadcast::channel::<String>(NOTIF_CHANNEL_CAPACITY);

    let reader_pending = Arc::clone(&pending);
    let reader_notif = notif_tx.clone();
    let reader_task = tokio::spawn(async move {
        let mut lines = BufReader::new(client_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(id_val) = val.get("id").filter(|v| !v.is_null()) {
                let key = canonical_id_key(id_val);
                if let Ok(mut guard) = reader_pending.lock()
                    && let Some(tx) = guard.remove(&key)
                {
                    let _ = tx.send(trimmed.to_string());
                }
            } else {
                let _ = reader_notif.send(trimmed.to_string());
            }
        }
    });

    let srv = server.clone();
    let server_task = tokio::spawn(async move {
        srv.run_duplex_session(server_io).await;
    });

    Ok(Arc::new(SessionInner {
        writer: Arc::new(tokio::sync::Mutex::new(client_write)),
        pending,
        notif_tx,
        last_active: Mutex::new(Instant::now()),
        server_task: Mutex::new(Some(server_task)),
        reader_task: Mutex::new(Some(reader_task)),
        reminder_task: Mutex::new(None),
        staleness_task: Mutex::new(None),
    }))
}

async fn write_session_line(session: &SessionInner, line: &str) -> Result<(), String> {
    let mut writer = session.writer.lock().await;
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("Failed writing to MCP session: {e}"))?;
    writer
        .write_all(b"\n")
        .await
        .map_err(|e| format!("Failed writing newline to MCP session: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("Failed flushing MCP session: {e}"))?;
    Ok(())
}

async fn send_rpc_request(
    session: &SessionInner,
    id_key: &str,
    serialized_line: &str,
    timeout: Duration,
) -> Result<String, String> {
    let (tx, rx) = oneshot::channel::<String>();
    {
        let mut pending = session
            .pending
            .lock()
            .map_err(|_| "MCP pending map poisoned".to_string())?;
        if pending.contains_key(id_key) {
            return Err("Duplicate in-flight JSON-RPC id on session".to_string());
        }
        pending.insert(id_key.to_string(), tx);
    }

    if let Err(err) = write_session_line(session, serialized_line).await {
        if let Ok(mut pending) = session.pending.lock() {
            pending.remove(id_key);
        }
        return Err(err);
    }

    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(_)) => Err("MCP session closed before sending response".to_string()),
        Err(_) => {
            if let Ok(mut pending) = session.pending.lock() {
                pending.remove(id_key);
            }
            Err("MCP request timed out".to_string())
        }
    }
}

fn canonical_id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| id.to_string())
}

fn append_cors_headers(headers: &mut Vec<(String, String)>, validated_origin: Option<&str>) {
    if let Some(origin) = validated_origin {
        headers.push((
            "Access-Control-Allow-Origin".to_string(),
            origin.to_string(),
        ));
        headers.push(("Vary".to_string(), "Origin".to_string()));
        headers.push((
            "Access-Control-Allow-Methods".to_string(),
            "GET, POST, DELETE, OPTIONS".to_string(),
        ));
        headers.push((
            "Access-Control-Allow-Headers".to_string(),
            "Authorization, Content-Type, Accept, Mcp-Session-Id, MCP-Protocol-Version, X-Obsidian-Client-Nonce, X-Obsidian-Client-Timestamp".to_string(),
        ));
        headers.push((
            "Access-Control-Expose-Headers".to_string(),
            "Mcp-Session-Id, X-Obsidian-Server-Pubkey, X-Obsidian-Server-Key-Id, X-Obsidian-Server-Timestamp, X-Obsidian-Server-Proof".to_string(),
        ));
    }
}

async fn read_http_request<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<ParsedHttpRequest, HttpParseError> {
    let mut header_buf = Vec::<u8>::with_capacity(1024);
    let mut byte = [0u8; 4096];
    let mut leftover_body = Vec::<u8>::new();

    let header_end_pos = tokio::time::timeout(HEADER_READ_TIMEOUT, async {
        loop {
            if let Some(pos) = find_double_crlf(&header_buf) {
                return Ok(pos);
            }
            if header_buf.len() >= MAX_HEADER_BYTES {
                return Err(HttpParseError::BadRequest(
                    "HTTP headers exceed 16 KiB limit",
                ));
            }
            let n = stream
                .read(&mut byte)
                .await
                .map_err(|_| HttpParseError::BadRequest("Failed reading HTTP request"))?;
            if n == 0 {
                return if header_buf.is_empty() {
                    Err(HttpParseError::Eof)
                } else {
                    Err(HttpParseError::BadRequest("Incomplete HTTP headers"))
                };
            }
            let remaining = MAX_HEADER_BYTES.saturating_sub(header_buf.len());
            if n > remaining
                && find_double_crlf(&[&header_buf, &byte[..remaining]].concat()).is_none()
            {
                return Err(HttpParseError::BadRequest(
                    "HTTP headers exceed 16 KiB limit",
                ));
            }
            header_buf.extend_from_slice(&byte[..n]);
            if let Some(pos) = find_double_crlf(&header_buf) {
                return Ok(pos);
            }
        }
    })
    .await
    .map_err(|_| HttpParseError::Timeout("Timed out reading HTTP headers"))??;

    leftover_body.extend_from_slice(&header_buf[header_end_pos + 4..]);
    header_buf.truncate(header_end_pos);

    let header_text = std::str::from_utf8(&header_buf)
        .map_err(|_| HttpParseError::BadRequest("Non-UTF8 headers"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(HttpParseError::BadRequest("Missing request line"))?;
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP method"))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP request target"))?;
    let version = parts
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP version"))?;
    if parts.next().is_some()
        || (!version.eq_ignore_ascii_case("HTTP/1.1") && !version.eq_ignore_ascii_case("HTTP/1.0"))
    {
        return Err(HttpParseError::BadRequest("Unsupported HTTP request line"));
    }

    let path = target
        .split_once('?')
        .map_or(target, |(p, _)| p)
        .to_string();

    let mut headers = BTreeMap::<String, String>::new();
    let mut header_count = 0usize;
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        header_count += 1;
        if header_count > MAX_HEADERS_COUNT {
            return Err(HttpParseError::BadRequest("Too many HTTP headers"));
        }
        if line.bytes().any(|b| b < 0x20 && b != b'\t') {
            return Err(HttpParseError::BadRequest("Control characters in header"));
        }
        let (name_raw, val_raw) = line
            .split_once(':')
            .ok_or(HttpParseError::BadRequest("Malformed HTTP header"))?;
        let name = name_raw.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err(HttpParseError::BadRequest("Empty HTTP header name"));
        }
        let val = val_raw.trim().to_string();

        if name == "content-length" {
            let parsed = val
                .parse::<usize>()
                .map_err(|_| HttpParseError::BadRequest("Invalid Content-Length"))?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err(HttpParseError::BadRequest(
                    "Conflicting Content-Length headers",
                ));
            }
            content_length = Some(parsed);
        } else if name == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
            is_chunked = true;
        }

        if let Some(existing) = headers.get_mut(&name) {
            existing.push_str(", ");
            existing.push_str(&val);
        } else {
            headers.insert(name, val);
        }
    }

    if is_chunked && content_length.is_some() {
        return Err(HttpParseError::BadRequest(
            "Both Transfer-Encoding and Content-Length specified",
        ));
    }

    let body = if is_chunked {
        tokio::time::timeout(
            BODY_READ_TIMEOUT,
            read_chunked_body(stream, &mut leftover_body),
        )
        .await
        .map_err(|_| HttpParseError::Timeout("Timed out reading chunked HTTP body"))??
    } else if let Some(len) = content_length {
        if len > MAX_BODY_BYTES {
            return Err(HttpParseError::PayloadTooLarge(
                "HTTP body exceeds 8 MiB limit",
            ));
        }
        tokio::time::timeout(
            BODY_READ_TIMEOUT,
            read_exact_body(stream, leftover_body, len),
        )
        .await
        .map_err(|_| HttpParseError::Timeout("Timed out reading HTTP body"))??
    } else {
        Vec::new()
    };

    Ok(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn read_exact_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut body: Vec<u8>,
    len: usize,
) -> Result<Vec<u8>, HttpParseError> {
    if body.len() > len {
        body.truncate(len);
        return Ok(body);
    }
    let existing = body.len();
    body.resize(len, 0);
    if existing < len {
        stream
            .read_exact(&mut body[existing..])
            .await
            .map_err(|_| HttpParseError::BadRequest("Unexpected EOF reading HTTP body"))?;
    }
    Ok(body)
}

async fn read_chunked_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
) -> Result<Vec<u8>, HttpParseError> {
    let mut out = Vec::new();
    let mut chunk_scratch = [0u8; 4096];

    loop {
        // Read until we have the chunk-size CRLF line
        let line_end = loop {
            if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                break pos;
            }
            if buf.len() > 256 {
                return Err(HttpParseError::BadRequest("Oversized chunk header"));
            }
            let n = stream
                .read(&mut chunk_scratch)
                .await
                .map_err(|_| HttpParseError::BadRequest("EOF reading chunk size"))?;
            if n == 0 {
                return Err(HttpParseError::BadRequest("Truncated chunked body"));
            }
            buf.extend_from_slice(&chunk_scratch[..n]);
        };

        let size_line = std::str::from_utf8(&buf[..line_end])
            .map_err(|_| HttpParseError::BadRequest("Non-UTF8 chunk size"))?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| HttpParseError::BadRequest("Invalid hex chunk size"))?;
        buf.drain(..line_end + 2);

        if chunk_len == 0 {
            // Drain terminating CRLF after 0-length chunk
            while buf.len() < 2 {
                let n = stream
                    .read(&mut chunk_scratch)
                    .await
                    .map_err(|_| HttpParseError::BadRequest("Truncated final chunk"))?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk_scratch[..n]);
            }
            break;
        }

        if out.len().saturating_add(chunk_len) > MAX_BODY_BYTES {
            return Err(HttpParseError::PayloadTooLarge(
                "Chunked HTTP body exceeds 8 MiB limit",
            ));
        }

        while buf.len() < chunk_len + 2 {
            let n = stream
                .read(&mut chunk_scratch)
                .await
                .map_err(|_| HttpParseError::BadRequest("EOF inside chunk payload"))?;
            if n == 0 {
                return Err(HttpParseError::BadRequest("Truncated chunk payload"));
            }
            buf.extend_from_slice(&chunk_scratch[..n]);
        }

        out.extend_from_slice(&buf[..chunk_len]);
        if &buf[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err(HttpParseError::BadRequest(
                "Missing CRLF after chunk payload",
            ));
        }
        buf.drain(..chunk_len + 2);
    }

    Ok(out)
}

async fn write_http_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let owned: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    write_http_response_owned(stream, status, reason, &owned, body).await
}

fn merge_security_headers(
    headers: &[(String, String)],
    default_cache_control: &str,
) -> Vec<(String, String)> {
    let mut out = headers.to_vec();
    let required = [
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
        ("Referrer-Policy", "no-referrer"),
        (
            "Content-Security-Policy",
            "default-src 'none'; frame-ancestors 'none'",
        ),
        ("Cache-Control", default_cache_control),
    ];
    for (name, value) in required {
        if !out.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
            out.push((name.to_string(), value.to_string()));
        }
    }
    out
}

async fn write_http_response_owned<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> std::io::Result<()> {
    use std::fmt::Write as _;

    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in merge_security_headers(headers, "no-store") {
        let _ = write!(head, "{k}: {v}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

async fn write_sse_headers<S: AsyncWrite + Unpin>(
    stream: &mut S,
    headers: &[(String, String)],
) -> std::io::Result<()> {
    use std::fmt::Write as _;

    let mut head = String::from("HTTP/1.1 200 OK\r\n");
    for (k, v) in merge_security_headers(headers, "no-cache") {
        let _ = write!(head, "{k}: {v}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await
}

async fn write_sse_event<S: AsyncWrite + Unpin>(
    stream: &mut S,
    json_line: &str,
) -> std::io::Result<()> {
    let payload = format!("event: message\ndata: {json_line}\n\n");
    stream.write_all(payload.as_bytes()).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_blocks_non_loopback_and_short_tokens() {
        let valid = HttpServerConfig {
            bind_addr: "127.0.0.1:8787".parse().unwrap(),
            allow_non_loopback: false,
            auth_token: "a".repeat(32),
            allowed_hosts: vec![],
            allowed_origins: vec![],
            watch_interval_ms: 2000,
            max_sessions: 32,
            identity: None,
            tls: None,
            require_client_nonce: false,
        };
        assert!(valid.validate().is_ok());

        let non_loopback = HttpServerConfig {
            bind_addr: "0.0.0.0:8787".parse().unwrap(),
            ..valid.clone()
        };
        assert!(non_loopback.validate().is_err());

        let non_loopback_explicit = HttpServerConfig {
            allow_non_loopback: true,
            ..non_loopback
        };
        assert!(non_loopback_explicit.validate().is_ok());

        let short_tok = HttpServerConfig {
            auth_token: "too-short".into(),
            ..valid
        };
        assert!(short_tok.validate().is_err());
    }

    #[test]
    fn bearer_verification_is_constant_time_and_strict() {
        let secret = "omcp_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let digest = sha256_bytes(secret);
        assert!(verify_bearer_token(
            Some(&format!("Bearer {secret}")),
            &digest
        ));
        assert!(verify_bearer_token(
            Some(&format!("bearer   {secret}  ")),
            &digest
        ));
        assert!(!verify_bearer_token(None, &digest));
        assert!(!verify_bearer_token(Some("Basic abc"), &digest));
        assert!(!verify_bearer_token(Some("Bearer "), &digest));
        assert!(!verify_bearer_token(
            Some(&format!("Bearer {secret}x")),
            &digest
        ));
    }

    #[test]
    fn host_and_origin_guards_stop_dns_rebinding_and_foreign_sites() {
        let hosts = vec!["mac-mini.tail123.ts.net".to_string()];
        assert!(is_host_allowed(Some("127.0.0.1:8787"), &hosts));
        assert!(is_host_allowed(Some("localhost:3000"), &hosts));
        assert!(is_host_allowed(Some("[::1]:8787"), &hosts));
        assert!(is_host_allowed(Some("mac-mini.tail123.ts.net:443"), &hosts));
        assert!(!is_host_allowed(None, &hosts));
        assert!(!is_host_allowed(Some("evil.example.com:8787"), &hosts));

        let origins = vec!["https://vault.example.ts.net".to_string()];
        assert!(is_origin_allowed("app://obsidian.md", &origins));
        assert!(is_origin_allowed("capacitor://localhost", &origins));
        assert!(is_origin_allowed("http://localhost:5173", &origins));
        assert!(is_origin_allowed("https://vault.example.ts.net", &origins));
        assert!(!is_origin_allowed("https://evil.com", &origins));
    }

    #[test]
    fn generated_tokens_have_256_bit_hex_entropy() {
        let t1 = generate_random_hex_token("omcp_").unwrap();
        let t2 = generate_random_hex_token("omcp_").unwrap();
        assert_ne!(t1, t2);
        assert_eq!(t1.len(), 69);
        assert!(t1.starts_with("omcp_"));
    }

    #[test]
    fn config_debug_redacts_auth_token() {
        let secret = "omcp_super_secret_token_should_never_appear_in_debug_output";
        let cfg = HttpServerConfig {
            bind_addr: "127.0.0.1:8787".parse().unwrap(),
            allow_non_loopback: false,
            auth_token: secret.to_string(),
            allowed_hosts: vec!["mac-mini.tail.ts.net".to_string()],
            allowed_origins: vec![],
            watch_interval_ms: 2000,
            max_sessions: 32,
            identity: None,
            tls: None,
            require_client_nonce: false,
        };
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("[REDACTED]"), "Debug output: {dbg}");
        assert!(!dbg.contains(secret), "Secret leaked into Debug: {dbg}");
    }

    #[test]
    fn security_headers_helper_injects_required_without_duplicates() {
        let caller = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("x-frame-options".to_string(), "SAMEORIGIN".to_string()),
            ("cache-control".to_string(), "no-cache".to_string()),
        ];

        let merged_http = merge_security_headers(&caller, "no-store");
        assert_eq!(
            merged_http
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("x-frame-options"))
                .count(),
            1
        );
        assert_eq!(
            merged_http
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
                .count(),
            1
        );
        assert!(
            merged_http
                .iter()
                .any(|(k, v)| k == "X-Content-Type-Options" && v == "nosniff")
        );
        assert!(
            merged_http
                .iter()
                .any(|(k, v)| k == "Referrer-Policy" && v == "no-referrer")
        );
        assert!(merged_http.iter().any(|(k, v)| {
            k == "Content-Security-Policy" && v == "default-src 'none'; frame-ancestors 'none'"
        }));

        let merged_default = merge_security_headers(&[], "no-store");
        assert!(
            merged_default
                .iter()
                .any(|(k, v)| k == "Cache-Control" && v == "no-store")
        );
        assert!(
            merged_default
                .iter()
                .any(|(k, v)| k == "X-Frame-Options" && v == "DENY")
        );

        let merged_sse = merge_security_headers(&[], "no-cache");
        assert!(
            merged_sse
                .iter()
                .any(|(k, v)| k == "Cache-Control" && v == "no-cache")
        );
    }

    #[test]
    fn auth_rate_limiter_blocks_after_10_failures_resets_and_bounds_map() {
        let limiter = AuthRateLimiter::default();
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let t0 = Instant::now();

        for i in 0..10 {
            assert!(
                !limiter.is_blocked_at(ip, t0),
                "should not be blocked before failure #{i}"
            );
            limiter.record_failure_at(ip, t0);
        }
        assert!(limiter.is_blocked_at(ip, t0));

        // Window expiry unblocks
        assert!(!limiter.is_blocked_at(ip, t0 + AUTH_RATE_LIMIT_WINDOW));

        // Re-block and verify record_success clears it
        for _ in 0..10 {
            limiter.record_failure_at(ip, t0);
        }
        assert!(limiter.is_blocked_at(ip, t0));
        limiter.record_success(ip);
        assert!(!limiter.is_blocked_at(ip, t0));

        // Map stays bounded at <= AUTH_RATE_LIMIT_MAX_TRACKED_IPS
        for idx in 0..1200u32 {
            let addr = IpAddr::from([10, 0, (idx >> 8) as u8, (idx & 0xff) as u8]);
            limiter.record_failure_at(addr, t0 + Duration::from_millis(u64::from(idx)));
        }
        let map_len = limiter.entries.lock().unwrap().len();
        assert!(
            map_len <= AUTH_RATE_LIMIT_MAX_TRACKED_IPS,
            "map size {map_len} exceeded bound"
        );
    }

    #[test]
    fn sse_semaphore_caps_streams_below_connection_limit() {
        const { assert!(MAX_SSE_CONNECTIONS < MAX_CONCURRENT_CONNECTIONS) };
        let sem = Arc::new(Semaphore::new(MAX_SSE_CONNECTIONS));
        let mut permits = Vec::with_capacity(MAX_SSE_CONNECTIONS);
        for _ in 0..MAX_SSE_CONNECTIONS {
            permits.push(sem.clone().try_acquire_owned().expect("permit available"));
        }
        assert!(
            sem.clone().try_acquire_owned().is_err(),
            "expected (MAX_SSE_CONNECTIONS + 1)th permit acquisition to fail"
        );
        drop(permits);
    }
}
