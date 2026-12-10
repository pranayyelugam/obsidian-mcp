#![forbid(unsafe_code)]

mod common;

use common::{McpStdioClient, TestVault};
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

#[allow(clippy::disallowed_methods)]
fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_obsidian-mcp"))
        .args(args)
        .output()
        .expect("run obsidian-mcp CLI")
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_store_workspace_tasks_projections_and_move_rewrite() {
    let vault = TestVault::new()
        .create_obsidian_config(
            Some(r#"{"newFileLocation":"root","newLinkFormat":"shortest","useMarkdownLinks":false,"trashOption":"local"}"#),
            None,
        )
        .write_file(
            "Notes/Design.md",
            "# Design Doc\n\nArchitecture notes for [[Promoted]].\n",
        )
        .write_file(
            "Notes/Ref.md",
            "# Reference\n\nSee [[Notes/Design.md|Design]].\n",
        );

    let no_model_dir = TempDir::new().expect("temp dir");
    let vault_arg = vault.root_path().to_str().unwrap();
    let model_arg = no_model_dir.path().to_str().unwrap();

    let mut client =
        McpStdioClient::spawn(&["--vault", vault_arg, "--no-cache", "--model-dir", model_arg]);

    let init = client.initialize();
    assert!(init.get("result").is_some(), "initialize failed: {init:?}");
    let caps = &init["result"]["capabilities"];
    assert!(
        caps["logging"].is_object(),
        "logging capability missing: {caps:?}"
    );
    assert_eq!(
        caps["resources"]["subscribe"].as_bool(),
        Some(true),
        "resources.subscribe capability missing: {caps:?}"
    );

    // 1. Space -> Project creation
    let sp_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_space",
            "name": "Engineering",
            "description": "Core engineering work"
        }),
    );
    assert_ne!(
        sp_resp["result"]["isError"].as_bool(),
        Some(true),
        "{sp_resp:?}"
    );
    let space_id = sp_resp["result"]["structuredContent"]["space"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        sp_resp["result"]["structuredContent"]["space"]["slug"].as_str(),
        Some("engineering")
    );
    let hash_after_space = sp_resp["result"]["structuredContent"]["vault_hash"]
        .as_str()
        .unwrap()
        .to_string();

    let proj_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_project",
            "space": space_id,
            "name": "Obsidian MCP",
            "description": "Binary OBSPv1 store",
            "primary_notes": ["Notes/Design.md"],
            "tags": ["rust", "mcp"]
        }),
    );
    assert_ne!(
        proj_resp["result"]["isError"].as_bool(),
        Some(true),
        "{proj_resp:?}"
    );
    let project_id = proj_resp["result"]["structuredContent"]["project"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        proj_resp["result"]["structuredContent"]["project"]["slug"].as_str(),
        Some("obsidian-mcp")
    );

    // Verify .obsp binary store exists and direct read_note is blocked by PathGate
    assert!(vault.root_path().join(".obsidian-mcp/store.obsp").is_file());
    let forbidden_obsp_read =
        client.call_tool("read_note", json!({ "path": ".obsidian-mcp/store.obsp" }));
    assert_eq!(
        forbidden_obsp_read["result"]["isError"].as_bool(),
        Some(true)
    );

    // 2. Append 2 scratchpads, inspect manifest (no body), O(1) read, Bloom search, supersede, pin, promote
    let pad1_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "append_scratchpad",
            "space": "engineering",
            "project": project_id,
            "title": "SIMD Bloom Investigation",
            "kind": "investigation",
            "body": "Cache-line blocked 512-bit trigram Bloom filters prefilter scratchpad manifests before O(1) seek.",
            "tags": ["simd", "bloom"],
            "note_refs": ["Notes/Design.md"],
            "metadata": { "author": "agent-1", "round": "1" },
            "pin": true
        }),
    );
    assert_ne!(
        pad1_resp["result"]["isError"].as_bool(),
        Some(true),
        "{pad1_resp:?}"
    );
    let pad1_id = pad1_resp["result"]["structuredContent"]["scratchpad"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let pad2_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "append_scratchpad",
            "project": "obsidian-mcp",
            "title": "Outdated Token Note",
            "kind": "snippet",
            "body": "Temporary debug notes that should be superseded soon.",
            "tags": ["temp"]
        }),
    );
    assert_ne!(
        pad2_resp["result"]["isError"].as_bool(),
        Some(true),
        "{pad2_resp:?}"
    );
    let pad2_id = pad2_resp["result"]["structuredContent"]["scratchpad"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // List scratchpads returns manifest metadata without full body
    let list_pads = client.call_tool(
        "workspace_query",
        json!({
            "action": "list_scratchpads",
            "project": project_id
        }),
    );
    let pads = list_pads["result"]["structuredContent"]["scratchpads"]
        .as_array()
        .unwrap();
    assert_eq!(pads.len(), 2);
    assert!(pads[0].get("body").is_none(), "manifest should omit body");
    assert!(pads[0]["token_estimate"].as_u64().unwrap() > 0);

    // Search scratchpads (Bloom + lexical, 0 blob reads)
    let search_pads = client.call_tool(
        "workspace_query",
        json!({
            "action": "search_scratchpads",
            "query": "trigram bloom filters",
            "project": "obsidian-mcp"
        }),
    );
    let pad_hits = search_pads["result"]["structuredContent"]["scratchpads"]
        .as_array()
        .unwrap();
    assert_eq!(pad_hits.len(), 1);
    assert_eq!(pad_hits[0]["id"].as_str(), Some(pad1_id.as_str()));

    // O(1) selective read_scratchpad
    let read_pad = client.call_tool(
        "workspace_query",
        json!({
            "action": "read_scratchpad",
            "scratchpad_id": pad1_id
        }),
    );
    assert_ne!(
        read_pad["result"]["isError"].as_bool(),
        Some(true),
        "{read_pad:?}"
    );
    let full_pad = &read_pad["result"]["structuredContent"]["scratchpad"];
    assert!(
        full_pad["body"]
            .as_str()
            .unwrap()
            .contains("512-bit trigram Bloom")
    );
    assert_eq!(full_pad["metadata"]["round"].as_str(), Some("1"));

    // Supersede pad2 -> pad3, pin pad3, promote pad1 -> Notes/Promoted.md
    let supersede_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "supersede_scratchpad",
            "scratchpad_id": pad2_id,
            "title": "Refined Token Spec",
            "body": "Promotable summary on token budget reductions.",
            "kind": "decision"
        }),
    );
    assert_ne!(
        supersede_resp["result"]["isError"].as_bool(),
        Some(true),
        "{supersede_resp:?}"
    );
    let pad3_id = supersede_resp["result"]["structuredContent"]["scratchpad"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let pin_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "pin_scratchpad",
            "scratchpad_id": pad3_id,
            "pin": true
        }),
    );
    assert_eq!(
        pin_resp["result"]["structuredContent"]["scratchpad"]["pin"].as_bool(),
        Some(true)
    );

    let promote_resp = client.call_tool(
        "manage_workspace",
        json!({
            "action": "promote_scratchpad",
            "scratchpad_id": pad1_id,
            "dest_note_path": "Notes/Promoted.md"
        }),
    );
    assert_ne!(
        promote_resp["result"]["isError"].as_bool(),
        Some(true),
        "{promote_resp:?}"
    );
    assert_eq!(
        promote_resp["result"]["structuredContent"]["promoted_note_path"].as_str(),
        Some("Notes/Promoted.md")
    );
    assert!(vault.root_path().join("Notes/Promoted.md").is_file());

    // Compact store reclaims any dead bytes
    let compact_resp = client.call_tool("manage_workspace", json!({ "action": "compact_store" }));
    assert_eq!(
        compact_resp["result"]["structuredContent"]["stats"]["dead_bytes"].as_u64(),
        Some(0)
    );

    // 3. Native tasks + automatic interval tracking + manual time logging
    let task_create = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Implement OBSP compaction",
            "space": "engineering",
            "project": "obsidian-mcp",
            "note_ref": "Notes/Design.md",
            "priority": "urgent",
            "tags": ["storage"]
        }),
    );
    assert_ne!(
        task_create["result"]["isError"].as_bool(),
        Some(true),
        "{task_create:?}"
    );
    let task_id = task_create["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // todo -> in_progress -> blocked -> in_progress -> done
    let t1 = client.call_tool(
        "manage_tasks",
        json!({ "action": "transition_task", "task_id": task_id, "status": "in_progress" }),
    );
    assert_eq!(
        t1["result"]["structuredContent"]["task"]["status"].as_str(),
        Some("in_progress")
    );
    let active_timer = client.call_tool("tasks_and_reminders", json!({ "action": "active_timer" }));
    assert_eq!(
        active_timer["result"]["structuredContent"]["active_task"]["id"].as_str(),
        Some(task_id.as_str())
    );

    std::thread::sleep(Duration::from_millis(30));
    let t2 = client.call_tool(
        "manage_tasks",
        json!({
            "action": "transition_task",
            "task_id": task_id,
            "status": "blocked",
            "transition_note": "Waiting on review"
        }),
    );
    assert_eq!(
        t2["result"]["structuredContent"]["task"]["status"].as_str(),
        Some("blocked")
    );

    let t3 = client.call_tool(
        "manage_tasks",
        json!({ "action": "transition_task", "task_id": task_id, "status": "in_progress" }),
    );
    assert_ne!(t3["result"]["isError"].as_bool(), Some(true));

    let t4 = client.call_tool(
        "manage_tasks",
        json!({ "action": "transition_task", "task_id": task_id, "status": "done" }),
    );
    let done_task = &t4["result"]["structuredContent"]["task"];
    assert_eq!(done_task["status"].as_str(), Some("done"));
    assert_eq!(done_task["intervals"].as_array().unwrap().len(), 2);

    let logged = client.call_tool(
        "manage_tasks",
        json!({ "action": "log_time", "task_id": task_id, "secs": 120 }),
    );
    assert!(
        logged["result"]["structuredContent"]["task"]["active_secs"]
            .as_u64()
            .unwrap()
            >= 120
    );

    // 4. Generated Markdown projections exist on disk & are skipped from search_vault index
    let dash_path = vault.root_path().join("Spaces/_dashboard.md");
    let board_path = vault
        .root_path()
        .join("Spaces/engineering/obsidian-mcp/_board.md");
    assert!(dash_path.is_file(), "Spaces/_dashboard.md missing");
    assert!(board_path.is_file(), "_board.md missing");
    let board_md = std::fs::read_to_string(&board_path).unwrap();
    assert!(board_md.contains("obsidian-mcp-generated: true"));
    assert!(board_md.contains("Implement OBSP compaction"));

    let search_vault_proj = client.call_tool(
        "search_vault",
        json!({ "query": "Implement OBSP compaction", "mode": "bm25" }),
    );
    let proj_hits = search_vault_proj["result"]["structuredContent"]["hits"]
        .as_array()
        .unwrap();
    assert!(
        proj_hits.iter().all(|h| {
            let p = h["rel_path"].as_str().unwrap();
            !p.ends_with("_board.md") && !p.ends_with("_dashboard.md")
        }),
        "generated projections leaked into search index: {proj_hits:?}"
    );

    // 5. Contextual on_note_read reminder triggers on read_note
    let rem_resp = client.call_tool(
        "manage_reminders",
        json!({
            "action": "create_reminder",
            "message": "Check security assumptions in Design doc",
            "trigger_type": "on_note_read",
            "note_path": "Notes/Design.md",
            "space": "engineering",
            "project": "obsidian-mcp"
        }),
    );
    assert_ne!(
        rem_resp["result"]["isError"].as_bool(),
        Some(true),
        "{rem_resp:?}"
    );

    let read_design = client.call_tool(
        "read_note",
        json!({ "path": "Notes/Design.md", "view": "outline" }),
    );
    assert_ne!(
        read_design["result"]["isError"].as_bool(),
        Some(true),
        "{read_design:?}"
    );
    let triggered = read_design["result"]["structuredContent"]["triggered_reminders"]
        .as_array()
        .expect("triggered_reminders array on read_note");
    assert_eq!(triggered.len(), 1);
    assert_eq!(
        triggered[0]["message"].as_str(),
        Some("Check security assumptions in Design doc")
    );

    // 6. move_note rewrites .obsp project primary_notes, scratchpad note_refs, task note_ref, and reminder note_ref
    let mv_resp = client.call_tool(
        "move_note",
        json!({
            "from_path": "Notes/Design.md",
            "to_path": "Archive/DesignV2.md"
        }),
    );
    assert_ne!(
        mv_resp["result"]["isError"].as_bool(),
        Some(true),
        "{mv_resp:?}"
    );
    let hash_final = mv_resp["result"]["structuredContent"]["vault_hash"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(hash_final, hash_after_space);

    let brief_resp = client.call_tool(
        "workspace_query",
        json!({ "action": "project_brief", "project": "obsidian-mcp" }),
    );
    let brief = &brief_resp["result"]["structuredContent"]["brief"];
    assert_eq!(
        brief["project"]["primary_notes"].as_array().unwrap(),
        &[json!("Archive/DesignV2.md")]
    );

    let pad1_after = client.call_tool(
        "workspace_query",
        json!({ "action": "read_scratchpad", "scratchpad_id": pad1_id }),
    );
    assert_eq!(
        pad1_after["result"]["structuredContent"]["scratchpad"]["meta"]["note_refs"]
            .as_array()
            .unwrap(),
        &[json!("Archive/DesignV2.md"), json!("Notes/Promoted.md")]
    );

    let task_after = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": task_id }),
    );
    assert_eq!(
        task_after["result"]["structuredContent"]["task"]["note_ref"].as_str(),
        Some("Archive/DesignV2.md")
    );

    // Daily briefing works cleanly
    let briefing = client.call_tool("tasks_and_reminders", json!({ "action": "daily_briefing" }));
    assert_ne!(briefing["result"]["isError"].as_bool(), Some(true));
}

#[test]
fn e2e_store_realtime_push_reminder_and_resource() {
    let vault = TestVault::new().write_file("Home.md", "# Home\nVault home.\n");
    let no_model_dir = TempDir::new().expect("temp dir");

    let mut client = McpStdioClient::spawn(&[
        "--vault",
        vault.root_path().to_str().unwrap(),
        "--no-cache",
        "--model-dir",
        no_model_dir.path().to_str().unwrap(),
    ]);

    let init = client.initialize();
    assert!(init.get("result").is_some());

    // Subscribe to obsidian://reminders/due
    let sub_resp = client.request(
        "resources/subscribe",
        json!({ "uri": "obsidian://reminders/due" }),
    );
    assert!(
        sub_resp.get("result").is_some(),
        "subscribe failed: {sub_resp:?}"
    );

    // Create a timed reminder firing in ~1s
    let rem = client.call_tool(
        "manage_reminders",
        json!({
            "action": "create_reminder",
            "message": "Ping user in real time",
            "trigger_type": "at",
            "fire_at": "+1s"
        }),
    );
    assert_ne!(rem["result"]["isError"].as_bool(), Some(true), "{rem:?}");
    let rem_id = rem["result"]["structuredContent"]["reminder"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Wait for background notifier to fire and capture both push notifications
    let mut captured = Vec::new();
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(450));
        // Lightweight RPC drains any buffered stdout notifications before the response arrives
        let _ = client.call_tool("workspace_query", json!({ "action": "store_stats" }));
        captured.extend(client.take_notifications());
        let has_log = captured.iter().any(|n| {
            n["method"].as_str() == Some("notifications/message")
                && n["params"]["logger"].as_str() == Some("obsidian-mcp.reminders")
        });
        let has_res = captured.iter().any(|n| {
            n["method"].as_str() == Some("notifications/resources/updated")
                && n["params"]["uri"].as_str() == Some("obsidian://reminders/due")
        });
        if has_log && has_res {
            break;
        }
    }

    let log_notif = captured
        .iter()
        .find(|n| {
            n["method"].as_str() == Some("notifications/message")
                && n["params"]["data"]["id"].as_str() == Some(rem_id.as_str())
        })
        .unwrap_or_else(|| panic!("expected notifications/message for reminder, got {captured:?}"));
    assert_eq!(
        log_notif["params"]["data"]["event"].as_str(),
        Some("reminder_due")
    );
    assert_eq!(
        log_notif["params"]["data"]["message"].as_str(),
        Some("Ping user in real time")
    );

    let res_notif = captured.iter().find(|n| {
        n["method"].as_str() == Some("notifications/resources/updated")
            && n["params"]["uri"].as_str() == Some("obsidian://reminders/due")
    });
    assert!(
        res_notif.is_some(),
        "expected notifications/resources/updated for obsidian://reminders/due, got {captured:?}"
    );

    // Read obsidian://reminders/due resource directly
    let due_res = client.request(
        "resources/read",
        json!({ "uri": "obsidian://reminders/due" }),
    );
    let contents = due_res["result"]["contents"].as_array().unwrap();
    let json_text = contents[0]["text"].as_str().unwrap();
    let parsed_due: serde_json::Value = serde_json::from_str(json_text).unwrap();
    assert!(parsed_due.is_array());
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_store_no_projections_and_cli_merge() {
    let vault_a = TestVault::new().write_file("NoteA.md", "# A\n");
    let vault_b = TestVault::new().write_file("NoteB.md", "# B\n");
    let no_model_dir = TempDir::new().expect("temp dir");

    // 1. Test --no-projections via MCP stdio
    {
        let mut client = McpStdioClient::spawn(&[
            "--vault",
            vault_a.root_path().to_str().unwrap(),
            "--no-cache",
            "--no-projections",
            "--model-dir",
            no_model_dir.path().to_str().unwrap(),
        ]);
        client.initialize();
        let sp = client.call_tool(
            "manage_workspace",
            json!({ "action": "create_space", "name": "Ops" }),
        );
        assert_ne!(sp["result"]["isError"].as_bool(), Some(true));
        let pr = client.call_tool(
            "manage_workspace",
            json!({ "action": "create_project", "space": "ops", "name": "Infra" }),
        );
        assert_ne!(pr["result"]["isError"].as_bool(), Some(true));
        assert!(!Path::new(&vault_a.root_path().join("Spaces/_dashboard.md")).exists());
        assert!(
            vault_a
                .root_path()
                .join(".obsidian-mcp/store.obsp")
                .is_file()
        );
    }

    // 2. CLI workflow on vault_a & vault_b followed by CRDT store merge
    let va = vault_a.root_path().to_str().unwrap();
    let vb = vault_b.root_path().to_str().unwrap();

    let created_a = run_cli(&[
        "tasks",
        "create",
        "Task from Vault A",
        "--vault",
        va,
        "--space",
        "ops",
        "--project",
        "infra",
        "--json",
    ]);
    assert!(created_a.status.success(), "{created_a:?}");
    let task_a_json: serde_json::Value = serde_json::from_slice(&created_a.stdout).unwrap();
    let task_a_id = task_a_json["id"].as_str().unwrap().to_string();

    let start_a = run_cli(&["tasks", "start", &task_a_id, "--vault", va, "--json"]);
    assert!(start_a.status.success(), "{start_a:?}");
    let done_a = run_cli(&["tasks", "done", &task_a_id, "--vault", va, "--json"]);
    assert!(done_a.status.success(), "{done_a:?}");

    let rem_a = run_cli(&[
        "reminders",
        "add",
        "Check Vault A logs",
        "--vault",
        va,
        "--at",
        "2020-01-01T00:00:00Z",
        "--json",
    ]);
    assert!(rem_a.status.success(), "{rem_a:?}");

    let due_a = run_cli(&["reminders", "due", "--vault", va, "--json"]);
    assert!(due_a.status.success(), "{due_a:?}");
    let due_list: Vec<serde_json::Value> = serde_json::from_slice(&due_a.stdout).unwrap();
    assert_eq!(due_list.len(), 1);
    let rem_a_id = due_list[0]["id"].as_str().unwrap().to_string();

    let dismiss_a = run_cli(&["reminders", "dismiss", &rem_a_id, "--vault", va, "--json"]);
    assert!(dismiss_a.status.success(), "{dismiss_a:?}");

    // Create task in Vault B
    let created_b = run_cli(&[
        "tasks",
        "create",
        "Task from Vault B",
        "--vault",
        vb,
        "--json",
    ]);
    assert!(created_b.status.success(), "{created_b:?}");

    // Merge Vault B store into Vault A via CLI
    let vb_obsp = vault_b.root_path().join(".obsidian-mcp/store.obsp");
    let merge_out = run_cli(&[
        "store",
        "merge",
        "--from",
        vb_obsp.to_str().unwrap(),
        "--vault",
        va,
        "--json",
    ]);
    assert!(merge_out.status.success(), "{merge_out:?}");

    let list_a = run_cli(&["tasks", "list", "--vault", va, "--json"]);
    assert!(list_a.status.success(), "{list_a:?}");
    let merged_tasks: Vec<serde_json::Value> = serde_json::from_slice(&list_a.stdout).unwrap();
    let titles: Vec<&str> = merged_tasks
        .iter()
        .map(|t| t["title"].as_str().unwrap())
        .collect();
    assert!(titles.contains(&"Task from Vault A"));
    assert!(titles.contains(&"Task from Vault B"));

    let status_out = run_cli(&["store", "status", "--vault", va, "--json"]);
    assert!(status_out.status.success(), "{status_out:?}");
    let compact_out = run_cli(&["store", "compact", "--vault", va, "--json"]);
    assert!(compact_out.status.success(), "{compact_out:?}");
}
