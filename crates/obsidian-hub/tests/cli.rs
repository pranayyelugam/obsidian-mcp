#![forbid(unsafe_code)]

use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

#[allow(clippy::disallowed_methods)]
fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_obsidian-mcp-hub"))
        .args(args)
        .output()
        .expect("spawn obsidian-mcp-hub CLI")
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_cli_daemon_remote_init_and_remote_plugin_install() {
    let tmp = TempDir::new().unwrap();

    // 1. `daemon token` writes 0600 secret token, refuses overwrite without --force, refuses symlink
    let token_path = tmp.path().join("http-token");
    let tok_out = run_cli(&[
        "daemon",
        "token",
        "--out",
        token_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        tok_out.status.success(),
        "daemon token failed: {}",
        String::from_utf8_lossy(&tok_out.stderr)
    );
    let tok_json: Value = serde_json::from_slice(&tok_out.stdout).unwrap();
    assert_eq!(tok_json["permissions"].as_str(), Some("0600"));
    assert!(tok_json.get("token").is_none());
    let token_str = std::fs::read_to_string(&token_path).unwrap();
    assert!(token_str.trim().starts_with("omcp_"));
    assert!(token_str.trim().len() >= 69);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let dup_tok = run_cli(&["daemon", "token", "--out", token_path.to_str().unwrap()]);
    assert!(!dup_tok.status.success());

    // 2. `daemon launchd` and `daemon systemd` render & apply valid service definitions
    let launch_dir = tmp.path().join("LaunchAgents");
    let systemd_dir = tmp.path().join("systemd");
    let vault_dir = tmp.path().join("MyVault");
    std::fs::create_dir_all(vault_dir.join(".obsidian")).unwrap();

    let launchd_out = run_cli(&[
        "daemon",
        "launchd",
        "--vault",
        vault_dir.to_str().unwrap(),
        "--allowed-host",
        "mac-mini.tail.ts.net",
        "--token-file",
        token_path.to_str().unwrap(),
        "--apply",
        "--output-dir-override",
        launch_dir.to_str().unwrap(),
    ]);
    assert!(launchd_out.status.success());
    let plist_body =
        std::fs::read_to_string(launch_dir.join("com.obsidian-mcp-hub.server.plist")).unwrap();
    assert!(plist_body.contains("<string>com.obsidian-mcp-hub.server</string>"));
    assert!(plist_body.contains("<string>mac-mini.tail.ts.net</string>"));
    assert!(plist_body.contains("<string>127.0.0.1:8787</string>"));
    assert!(plist_body.contains("<key>Umask</key>"));
    assert!(plist_body.contains("<integer>63</integer>"));
    assert!(plist_body.contains("<key>ProcessType</key>"));
    assert!(plist_body.contains("<string>Background</string>"));
    assert!(plist_body.contains("<key>SoftResourceLimits</key>"));
    assert!(plist_body.contains("<key>NumberOfFiles</key>"));
    assert!(plist_body.contains("<integer>4096</integer>"));

    let systemd_out = run_cli(&[
        "daemon",
        "systemd",
        "--vault",
        vault_dir.to_str().unwrap(),
        "--token-file",
        token_path.to_str().unwrap(),
        "--apply",
        "--output-dir-override",
        systemd_dir.to_str().unwrap(),
    ]);
    assert!(systemd_out.status.success());
    let unit_body = std::fs::read_to_string(systemd_dir.join("obsidian-mcp-hub.service")).unwrap();
    assert!(unit_body.contains("Description=obsidian-mcp-hub Streamable HTTP MCP Server"));
    assert!(unit_body.contains("ProtectSystem=strict"));
    assert!(unit_body.contains("NoNewPrivileges=true"));
    assert!(unit_body.contains("MemoryDenyWriteExecute=true"));
    assert!(unit_body.contains("CapabilityBoundingSet="));
    assert!(unit_body.contains("UMask=0077"));
    assert!(unit_body.contains("RestrictNamespaces=true"));

    // 3. `init --url` emits remote HTTP configs for JSON + Codex TOML and blocks insecure http://
    let remote_claude = run_cli(&[
        "init",
        "claude-code",
        "--url",
        "https://mac-mini.tail.ts.net/mcp",
    ]);
    assert!(
        remote_claude.status.success(),
        "remote init claude-code failed: {}",
        String::from_utf8_lossy(&remote_claude.stderr)
    );
    let claude_out = String::from_utf8_lossy(&remote_claude.stdout);
    assert!(claude_out.contains("\"type\": \"http\""));
    assert!(claude_out.contains("https://mac-mini.tail.ts.net/mcp"));
    assert!(claude_out.contains("Bearer ${OBSIDIAN_MCP_TOKEN}"));
    assert!(claude_out.contains("claude mcp add --transport http obsidian"));

    let remote_codex = run_cli(&[
        "init",
        "codex",
        "--url",
        "https://mac-mini.tail.ts.net/mcp",
        "--token-env",
        "MY_MCP_TOKEN",
    ]);
    assert!(remote_codex.status.success());
    let codex_out = String::from_utf8_lossy(&remote_codex.stdout);
    assert!(codex_out.contains("url = \"https://mac-mini.tail.ts.net/mcp\""));
    assert!(codex_out.contains("Bearer ${MY_MCP_TOKEN}"));

    let insecure_init = run_cli(&["init", "cursor", "--url", "http://mac-mini.tail.ts.net/mcp"]);
    assert!(!insecure_init.status.success());

    // 4. `plugin install --remote-url` sets connectionMode = remote in data.json
    let plugin_src = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("obsidian-plugin");
    let remote_install = run_cli(&[
        "plugin",
        "install",
        "--vault",
        vault_dir.to_str().unwrap(),
        "--plugin-dir",
        plugin_src.to_str().unwrap(),
        "--remote-url",
        "https://mac-mini.tail.ts.net/mcp",
        "--enable",
        "--json",
    ]);
    assert!(
        remote_install.status.success(),
        "remote plugin install failed: {}",
        String::from_utf8_lossy(&remote_install.stderr)
    );
    let data_json: Value = serde_json::from_str(
        &std::fs::read_to_string(vault_dir.join(".obsidian/plugins/obsidian-mcp/data.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(data_json["connectionMode"].as_str(), Some("remote"));
    assert_eq!(
        data_json["remoteUrl"].as_str(),
        Some("https://mac-mini.tail.ts.net/mcp")
    );

    // 5. `daemon identity` and `daemon tls-init` generate 0600 key material without leaking private keys
    let id_path = tmp.path().join("identity.ed25519");
    let id_out = run_cli(&[
        "daemon",
        "identity",
        "--out",
        id_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        id_out.status.success(),
        "daemon identity failed: {}",
        String::from_utf8_lossy(&id_out.stderr)
    );
    let id_json: Value = serde_json::from_slice(&id_out.stdout).unwrap();
    assert_eq!(id_json["permissions"].as_str(), Some("0600"));
    assert_eq!(id_json["server_public_key"].as_str().unwrap().len(), 64);
    assert_eq!(id_json["server_key_id"].as_str().unwrap().len(), 16);
    assert!(
        !String::from_utf8_lossy(&id_out.stdout).contains("BEGIN PRIVATE KEY"),
        "private key leaked to stdout"
    );

    let tls_dir = tmp.path().join("tls");
    let tls_out = run_cli(&[
        "daemon",
        "tls-init",
        "--host",
        "mac-mini.tail.ts.net",
        "--out-dir",
        tls_dir.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        tls_out.status.success(),
        "daemon tls-init failed: {}",
        String::from_utf8_lossy(&tls_out.stderr)
    );
    let tls_json: Value = serde_json::from_slice(&tls_out.stdout).unwrap();
    assert!(std::path::Path::new(tls_json["server_cert"].as_str().unwrap()).exists());
    assert!(std::path::Path::new(tls_json["client_cert"].as_str().unwrap()).exists());
}
