#![forbid(unsafe_code)]

use obsidian_mcp::cli::init::{ALL_HARNESSES, Harness, InitOptions, apply_harness_config_to_path};
use serde_json::Value;
use std::process::Command;
use tempfile::TempDir;

#[allow(clippy::disallowed_methods)]
fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_obsidian-mcp"))
        .args(args)
        .output()
        .expect("spawn obsidian-mcp CLI")
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_cli_init_generates_and_applies_configs_for_all_11_harnesses() {
    let harnesses = [
        ("claude-desktop", "mcpServers"),
        ("claude-code", "mcpServers"),
        ("cursor", "mcpServers"),
        ("windsurf", "mcpServers"),
        ("vscode", "servers"),
        ("antigravity", "mcpServers"),
        ("gemini-cli", "mcpServers"),
        ("zed", "context_servers"),
        ("cline", "mcpServers"),
        ("roo-code", "mcpServers"),
    ];

    for (name, root_key) in harnesses {
        let out = run_cli(&[
            "init",
            name,
            "--vault",
            "/tmp/MyVault",
            "--read-only",
            "--command",
            "/usr/local/bin/obsidian-mcp",
        ]);
        assert!(
            out.status.success(),
            "init {name} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        // Strip optional trailing CLI hint lines starting with "# "
        let json_part: String = stdout
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        let parsed: Value = serde_json::from_str(&json_part)
            .unwrap_or_else(|e| panic!("invalid JSON for {name}: {e}\n{stdout}"));
        let entry = &parsed[root_key]["obsidian"];
        assert!(
            entry.is_object(),
            "missing {root_key}.obsidian for {name}: {parsed}"
        );
        if name == "zed" {
            assert_eq!(
                entry["command"]["path"].as_str(),
                Some("/usr/local/bin/obsidian-mcp")
            );
            assert_eq!(entry["command"]["args"][0].as_str(), Some("--vault"));
        } else {
            assert_eq!(
                entry["command"].as_str(),
                Some("/usr/local/bin/obsidian-mcp")
            );
            assert_eq!(entry["args"][0].as_str(), Some("--vault"));
            assert_eq!(entry["args"][2].as_str(), Some("--read-only"));
        }
        if name == "vscode" {
            assert_eq!(entry["type"].as_str(), Some("stdio"));
        }
    }

    // Codex outputs TOML + CLI hint
    let codex_out = run_cli(&[
        "init",
        "codex",
        "--vault",
        "/tmp/MyVault",
        "--command",
        "/usr/local/bin/obsidian-mcp",
    ]);
    assert!(codex_out.status.success());
    let codex_stdout = String::from_utf8_lossy(&codex_out.stdout);
    assert!(codex_stdout.contains("[mcp_servers.obsidian]"));
    assert!(codex_stdout.contains("command = \"/usr/local/bin/obsidian-mcp\""));
    assert!(codex_stdout.contains("codex mcp add obsidian"));

    // `init all` renders all 11 harnesses
    let all_out = run_cli(&["init", "all", "--command", "obsidian-mcp"]);
    assert!(all_out.status.success());
    let all_stdout = String::from_utf8_lossy(&all_out.stdout);
    for h in ALL_HARNESSES {
        assert!(
            all_stdout.contains(h.as_str()),
            "init all missing harness {}",
            h.as_str()
        );
    }

    // `--apply` with `--config-dir-override` merges safely without clobbering existing keys
    let tmp = TempDir::new().unwrap();
    let existing_cursor = tmp.path().join(".cursor/mcp.json");
    std::fs::create_dir_all(existing_cursor.parent().unwrap()).unwrap();
    std::fs::write(
        &existing_cursor,
        r#"{"mcpServers":{"other":{"command":"echo"}}}"#,
    )
    .unwrap();

    let apply_cursor = run_cli(&[
        "init",
        "cursor",
        "--vault",
        "/tmp/VaultA",
        "--command",
        "obsidian-mcp",
        "--apply",
        "--config-dir-override",
        tmp.path().to_str().unwrap(),
    ]);
    assert!(
        apply_cursor.status.success(),
        "apply cursor failed: {}",
        String::from_utf8_lossy(&apply_cursor.stderr)
    );
    let merged_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&existing_cursor).unwrap()).unwrap();
    assert_eq!(
        merged_json["mcpServers"]["other"]["command"].as_str(),
        Some("echo")
    );
    assert_eq!(
        merged_json["mcpServers"]["obsidian"]["command"].as_str(),
        Some("obsidian-mcp")
    );

    // Direct API test for Codex TOML merge preserving existing TOML sections
    let codex_toml_path = tmp.path().join("codex.toml");
    std::fs::write(
        &codex_toml_path,
        "model = \"gpt-5\"\n[mcp_servers.other]\ncommand = \"x\"\n",
    )
    .unwrap();
    let opts = InitOptions {
        vault: Some("/tmp/VaultA".into()),
        all_vaults: false,
        read_only: false,
        command: "obsidian-mcp".into(),
        project: false,
        apply: true,
        config_dir_override: None,
    };
    apply_harness_config_to_path(&codex_toml_path, Harness::Codex, &opts).unwrap();
    let merged_toml = std::fs::read_to_string(&codex_toml_path).unwrap();
    assert!(merged_toml.contains("model = \"gpt-5\""));
    assert!(merged_toml.contains("[mcp_servers.other]"));
    assert!(merged_toml.contains("[mcp_servers.obsidian]"));
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_cli_model_status_and_packaging_manifests_are_valid() {
    let tmp = TempDir::new().unwrap();
    let out = run_cli(&[
        "model",
        "status",
        "--model-dir",
        tmp.path().to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("minishlab/potion-base-8M"));
    assert!(
        stdout.contains("ready: false")
            || stdout.contains("not installed")
            || stdout.contains("missing")
    );

    let out_32m = run_cli(&[
        "model",
        "status",
        "--model",
        "potion-retrieval-32m",
        "--model-dir",
        tmp.path().to_str().unwrap(),
    ]);
    assert!(out_32m.status.success());
    let stdout_32m = String::from_utf8_lossy(&out_32m.stdout);
    assert!(stdout_32m.contains("minishlab/potion-retrieval-32M"));

    // Validate manifest.json (.mcpb) and server.json (MCP Registry)
    let manifest_raw = std::fs::read_to_string("manifest.json").unwrap();
    let manifest: Value = serde_json::from_str(&manifest_raw).unwrap();
    assert_eq!(manifest["manifest_version"].as_str(), Some("0.3"));
    assert_eq!(manifest["name"].as_str(), Some("obsidian-mcp"));
    assert_eq!(manifest["server"]["type"].as_str(), Some("binary"));
    assert!(manifest["server"]["mcp_config"]["platform_overrides"]["darwin"].is_object());
    assert!(manifest["server"]["mcp_config"]["platform_overrides"]["linux"].is_object());
    assert!(manifest["server"]["mcp_config"]["platform_overrides"]["win32"].is_object());
    assert_eq!(manifest["tools"].as_array().unwrap().len(), 20);

    let server_raw = std::fs::read_to_string("server.json").unwrap();
    let server: Value = serde_json::from_str(&server_raw).unwrap();
    assert!(
        server["$schema"]
            .as_str()
            .unwrap()
            .contains("server.schema.json")
    );
    assert_eq!(server["version"].as_str(), Some("0.2.0"));
    assert!(!server["packages"].as_array().unwrap().is_empty());
}
