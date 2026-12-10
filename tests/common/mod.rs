//! Integration test fixture helper for constructing temporary Obsidian vaults.

use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;

/// Temporary Obsidian vault directory with fluent builders for integration tests.
#[derive(Debug)]
pub struct TestVault {
    temp_dir: TempDir,
}

#[allow(dead_code)]
impl TestVault {
    /// Creates an empty temporary vault directory.
    pub fn new() -> Self {
        let temp_dir = TempDir::new().expect("create temporary test vault");
        Self { temp_dir }
    }

    /// Returns the filesystem path to the root of the temporary vault.
    pub fn root_path(&self) -> &Path {
        self.temp_dir.path()
    }

    /// Writes UTF-8 text content to a vault-relative path, creating parent directories.
    pub fn write_file(self, rel: &str, content: &str) -> Self {
        self.put_bytes(rel, content.as_bytes());
        self
    }

    /// Writes raw bytes to a vault-relative path, creating parent directories.
    pub fn write_bytes(self, rel: &str, bytes: &[u8]) -> Self {
        self.put_bytes(rel, bytes);
        self
    }

    /// Creates `.obsidian/` and optionally writes `app.json` and `daily-notes.json`.
    pub fn create_obsidian_config(self, app_json: Option<&str>, daily_json: Option<&str>) -> Self {
        self.put_obsidian_config(app_json, daily_json);
        self
    }

    /// Non-consuming helper to write UTF-8 text content to a vault-relative path.
    pub fn put_file(&self, rel: &str, content: &str) {
        self.put_bytes(rel, content.as_bytes());
    }

    /// Non-consuming helper to write raw bytes to a vault-relative path.
    #[allow(clippy::disallowed_methods)]
    pub fn put_bytes(&self, rel: &str, bytes: &[u8]) {
        let target = self.resolve_rel(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create parent directories in test vault");
        }
        std::fs::write(&target, bytes).expect("write fixture file in test vault");
    }

    /// Non-consuming helper to create `.obsidian/` and optional config files.
    #[allow(clippy::disallowed_methods)]
    pub fn put_obsidian_config(&self, app_json: Option<&str>, daily_json: Option<&str>) {
        let obsidian_dir = self.root_path().join(".obsidian");
        std::fs::create_dir_all(&obsidian_dir).expect("create .obsidian directory");
        if let Some(app) = app_json {
            std::fs::write(obsidian_dir.join("app.json"), app).expect("write .obsidian/app.json");
        }
        if let Some(daily) = daily_json {
            std::fs::write(obsidian_dir.join("daily-notes.json"), daily)
                .expect("write .obsidian/daily-notes.json");
        }
    }

    fn resolve_rel(&self, rel: &str) -> PathBuf {
        let rel_path = Path::new(rel);
        assert!(
            !rel_path.is_absolute(),
            "TestVault relative path must not be absolute: {rel}"
        );
        for component in rel_path.components() {
            assert!(
                !matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                ),
                "TestVault relative path must not escape vault root: {rel}"
            );
        }
        self.root_path().join(rel_path)
    }
}

impl Default for TestVault {
    fn default() -> Self {
        Self::new()
    }
}

/// JSON-RPC stdio test client driving a spawned `obsidian-mcp` subprocess.
///
/// Enforces that every non-empty line emitted on `stdout` is valid JSON-RPC 2.0
/// (catching accidental stray stdout logs) while draining `stderr` in the background.
#[allow(dead_code)]
pub struct McpStdioClient {
    child: Option<std::process::Child>,
    stdin: Option<std::process::ChildStdin>,
    stdout: std::io::BufReader<std::process::ChildStdout>,
    stderr_thread: Option<std::thread::JoinHandle<String>>,
    next_id: i64,
    notifications: Vec<serde_json::Value>,
}

#[allow(dead_code)]
impl McpStdioClient {
    /// Spawns `obsidian-mcp` (`CARGO_BIN_EXE_obsidian-mcp`) with the given CLI arguments.
    pub fn spawn(args: &[&str]) -> Self {
        Self::spawn_with_env(args, &[])
    }

    /// Spawns `obsidian-mcp` (`CARGO_BIN_EXE_obsidian-mcp`) with CLI arguments and environment variables.
    pub fn spawn_with_env(args: &[&str], env: &[(&str, &str)]) -> Self {
        Self::spawn_bin(env!("CARGO_BIN_EXE_obsidian-mcp"), args, env)
    }

    /// Spawns a specific binary path with piped stdin/stdout/stderr for JSON-RPC testing.
    #[allow(clippy::disallowed_methods)]
    pub fn spawn_bin(
        bin_path: impl AsRef<std::ffi::OsStr>,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Self {
        use std::io::Read as _;
        use std::process::{Command, Stdio};

        let mut child = Command::new(bin_path)
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn obsidian-mcp stdio child");

        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = std::io::BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut stderr = child.stderr.take().expect("piped stderr");
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = stderr.read_to_string(&mut buf);
            buf
        });

        Self {
            child: Some(child),
            stdin: Some(stdin),
            stdout,
            stderr_thread: Some(stderr_thread),
            next_id: 1,
            notifications: Vec::new(),
        }
    }

    /// Drains and returns all server-pushed JSON-RPC notifications captured during requests.
    pub fn take_notifications(&mut self) -> Vec<serde_json::Value> {
        std::mem::take(&mut self.notifications)
    }

    /// Reads the next non-empty JSON-RPC 2.0 message (notification or response) from stdout.
    pub fn read_next_message(&mut self) -> serde_json::Value {
        use std::io::BufRead as _;

        loop {
            let mut line = String::new();
            let n = self
                .stdout
                .read_line(&mut line)
                .expect("read line from mcp stdout");
            if n == 0 {
                let stderr = self.drain_stderr_for_diag();
                panic!("MCP server closed stdout unexpectedly; stderr:\n{stderr}");
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: serde_json::Value = serde_json::from_str(trimmed).unwrap_or_else(|err| {
                panic!("stray non-JSON output on MCP stdout ({err}): {trimmed:?}")
            });
            assert_eq!(
                msg.get("jsonrpc").and_then(|v| v.as_str()),
                Some("2.0"),
                "invalid JSON-RPC envelope on MCP stdout: {trimmed}"
            );
            return msg;
        }
    }

    /// Performs the MCP `initialize` request and sends `notifications/initialized`.
    pub fn initialize(&mut self) -> serde_json::Value {
        let resp = self.request(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {
                    "name": "obsidian-mcp-test-client",
                    "version": "0.1.0"
                }
            }),
        );
        if resp.get("result").is_some() {
            self.notify("notifications/initialized", None);
        }
        resp
    }

    /// Sends a JSON-RPC 2.0 notification (without `id`).
    pub fn notify(&mut self, method: &str, params: Option<serde_json::Value>) {
        use std::io::Write as _;

        let mut payload = serde_json::Map::new();
        payload.insert("jsonrpc".to_string(), serde_json::json!("2.0"));
        payload.insert("method".to_string(), serde_json::json!(method));
        if let Some(p) = params
            && !p.is_null()
        {
            payload.insert("params".to_string(), p);
        }

        let line = serde_json::to_string(&serde_json::Value::Object(payload))
            .expect("serialize json-rpc notification");
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").expect("write notification to stdin");
        stdin.flush().expect("flush notification to stdin");
    }

    /// Sends a newline-delimited JSON-RPC 2.0 request and reads stdout until the matching `id`.
    ///
    /// Asserts that every non-empty line on stdout is valid JSON-RPC 2.0 and skips server
    /// notifications until the response matching the request `id` arrives.
    pub fn request(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        use std::io::{BufRead as _, Write as _};

        let id = self.next_id;
        self.next_id += 1;

        let mut payload = serde_json::Map::new();
        payload.insert("jsonrpc".to_string(), serde_json::json!("2.0"));
        payload.insert("id".to_string(), serde_json::json!(id));
        payload.insert("method".to_string(), serde_json::json!(method));
        if !params.is_null() {
            payload.insert("params".to_string(), params);
        }

        let outgoing = serde_json::to_string(&serde_json::Value::Object(payload))
            .expect("serialize json-rpc request");
        {
            let stdin = self.stdin.as_mut().expect("stdin still open");
            writeln!(stdin, "{outgoing}").expect("write request to stdin");
            stdin.flush().expect("flush request to stdin");
        }

        loop {
            let mut line = String::new();
            let n = self
                .stdout
                .read_line(&mut line)
                .expect("read line from mcp stdout");
            if n == 0 {
                let stderr = self.drain_stderr_for_diag();
                panic!(
                    "MCP server closed stdout before responding to '{method}' (id={id}); stderr:\n{stderr}"
                );
            }

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let msg: serde_json::Value = serde_json::from_str(trimmed).unwrap_or_else(|err| {
                panic!("stray non-JSON output on MCP stdout ({err}): {trimmed:?}")
            });
            assert_eq!(
                msg.get("jsonrpc").and_then(|v| v.as_str()),
                Some("2.0"),
                "invalid JSON-RPC envelope on MCP stdout: {trimmed}"
            );

            match msg.get("id") {
                Some(resp_id) if resp_id.as_i64() == Some(id) => return msg,
                Some(resp_id) if resp_id.is_null() && msg.get("error").is_some() => return msg,
                None => {
                    assert!(
                        msg.get("method").and_then(|v| v.as_str()).is_some(),
                        "JSON-RPC message without id must be a notification with method: {trimmed}"
                    );
                    self.notifications.push(msg);
                }
                Some(other_id) => {
                    panic!(
                        "unexpected JSON-RPC response id {other_id} while waiting for id {id}: {trimmed}"
                    );
                }
            }
        }
    }

    /// Calls `tools/list`.
    pub fn list_tools(&mut self) -> serde_json::Value {
        self.request("tools/list", serde_json::Value::Null)
    }

    /// Calls `tools/call`.
    pub fn call_tool(&mut self, name: &str, args: serde_json::Value) -> serde_json::Value {
        self.request(
            "tools/call",
            serde_json::json!({
                "name": name,
                "arguments": args,
            }),
        )
    }

    /// Calls `resources/list`.
    pub fn list_resources(&mut self) -> serde_json::Value {
        self.request("resources/list", serde_json::Value::Null)
    }

    /// Calls `resources/templates/list`.
    pub fn list_resource_templates(&mut self) -> serde_json::Value {
        self.request("resources/templates/list", serde_json::Value::Null)
    }

    /// Calls `resources/read`.
    pub fn read_resource(&mut self, uri: &str) -> serde_json::Value {
        self.request("resources/read", serde_json::json!({ "uri": uri }))
    }

    /// Calls `prompts/list`.
    pub fn list_prompts(&mut self) -> serde_json::Value {
        self.request("prompts/list", serde_json::Value::Null)
    }

    /// Calls `prompts/get`.
    pub fn get_prompt(&mut self, name: &str, args: Option<serde_json::Value>) -> serde_json::Value {
        let params = match args {
            Some(a) if !a.is_null() => serde_json::json!({ "name": name, "arguments": a }),
            _ => serde_json::json!({ "name": name }),
        };
        self.request("prompts/get", params)
    }

    /// Closes stdin to signal EOF and waits for the MCP server process to exit.
    pub fn shutdown(mut self) -> std::process::ExitStatus {
        drop(self.stdin.take());
        let status = self
            .child
            .take()
            .expect("child process present")
            .wait()
            .expect("wait for mcp server exit");
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        status
    }

    fn drain_stderr_for_diag(&mut self) -> String {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
        self.stderr_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for McpStdioClient {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}
