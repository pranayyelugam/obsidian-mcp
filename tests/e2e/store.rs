use crate::common::{McpStdioClient, TestVault};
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

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_store_canvas_kanban_startup_autosync_and_checkbox_reconcile() {
    let vault = TestVault::new().write_file("Notes/Seed.md", "# Seed\nVault seed.\n");
    let no_model_dir = TempDir::new().expect("temp dir");
    let vault_arg = vault.root_path().to_str().unwrap();
    let model_arg = no_model_dir.path().to_str().unwrap();

    // 1. Seed Space, Project, standalone Inbox task, and blocked project task with --no-projections
    let (inbox_id, active_id, blocked_id) = {
        let mut client = McpStdioClient::spawn(&[
            "--vault",
            vault_arg,
            "--no-cache",
            "--no-projections",
            "--model-dir",
            model_arg,
        ]);
        client.initialize();

        let sp = client.call_tool(
            "manage_workspace",
            json!({ "action": "create_space", "name": "Engineering" }),
        );
        assert_ne!(sp["result"]["isError"].as_bool(), Some(true), "{sp:?}");

        let pr = client.call_tool(
            "manage_workspace",
            json!({
                "action": "create_project",
                "space": "engineering",
                "name": "Boards"
            }),
        );
        assert_ne!(pr["result"]["isError"].as_bool(), Some(true), "{pr:?}");

        let t_inbox = client.call_tool(
            "manage_tasks",
            json!({
                "action": "create_task",
                "title": "Standalone Inbox Item",
                "priority": "medium"
            }),
        );
        let inbox_id = t_inbox["result"]["structuredContent"]["task"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let t_active = client.call_tool(
            "manage_tasks",
            json!({
                "action": "create_task",
                "title": "Active Core Work",
                "space": "engineering",
                "project": "boards",
                "priority": "high"
            }),
        );
        let active_id = t_active["result"]["structuredContent"]["task"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let tr = client.call_tool(
            "manage_tasks",
            json!({ "action": "transition_task", "task_id": active_id, "status": "in_progress" }),
        );
        assert_ne!(tr["result"]["isError"].as_bool(), Some(true), "{tr:?}");

        let t_blocked = client.call_tool(
            "manage_tasks",
            json!({
                "action": "create_task",
                "title": "Blocked Followup",
                "space": "engineering",
                "project": "boards",
                "blocked_by": [active_id]
            }),
        );
        let blocked_id = t_blocked["result"]["structuredContent"]["task"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        assert!(!vault.root_path().join("Spaces/_dashboard.md").exists());
        assert!(!vault.root_path().join("Spaces/_board.canvas").exists());
        (inbox_id, active_id, blocked_id)
    };

    // 2. Reopen WITHOUT --no-projections -> startup auto-sync materializes Markdown projections only
    let mut client =
        McpStdioClient::spawn(&["--vault", vault_arg, "--no-cache", "--model-dir", model_arg]);
    client.initialize();

    let dash_path = vault.root_path().join("Spaces/_dashboard.md");
    let global_canvas_path = vault.root_path().join("Spaces/_board.canvas");
    let proj_md_path = vault
        .root_path()
        .join("Spaces/engineering/boards/_board.md");
    let proj_canvas_path = vault
        .root_path()
        .join("Spaces/engineering/boards/_board.canvas");
    assert!(
        dash_path.is_file(),
        "startup auto-sync missed _dashboard.md"
    );
    assert!(
        !global_canvas_path.exists(),
        "_board.canvas should no longer be generated"
    );
    assert!(proj_md_path.is_file(), "startup auto-sync missed _board.md");
    assert!(
        !proj_canvas_path.exists(),
        "project _board.canvas should no longer be generated"
    );

    // Dashboard shows standalone inbox task and deep links into the native Obsidian plugin
    let dash_md = std::fs::read_to_string(&dash_path).unwrap();
    assert!(dash_md.contains("## Inbox (Unassigned Open Tasks)"));
    assert!(dash_md.contains("Standalone Inbox Item"));
    assert!(dash_md.contains("[Interactive Kanban Board](obsidian://obsidian-mcp?view=board)"));
    assert!(
        dash_md.contains(
            "[Kanban](obsidian://obsidian-mcp?view=board&space=engineering&project=boards)"
        )
    );
    assert!(dash_md.contains(&blocked_id));

    let proj_md = std::fs::read_to_string(&proj_md_path).unwrap();
    assert!(
        proj_md.contains(
            "[Interactive Kanban Board](obsidian://obsidian-mcp?view=board&space=engineering&project=boards)"
        )
    );

    // Generated .md projections do NOT pollute vault overview or search_vault
    let overview = client.call_tool("vault_overview", json!({}));
    assert_eq!(
        overview["result"]["structuredContent"]["stats"]["canvas_count"].as_u64(),
        Some(0)
    );
    assert_eq!(
        overview["result"]["structuredContent"]["stats"]["note_count"].as_u64(),
        Some(1)
    );
    let search_md = client.call_tool(
        "search_vault",
        json!({ "query": "Standalone Inbox Item", "mode": "bm25" }),
    );
    assert!(
        search_md["result"]["structuredContent"]["hits"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Flip checkbox `- [ ]` -> `- [x]` in _dashboard.md -> reconciles task to `done`
    let checked_dash = dash_md.replacen(
        &format!("- [ ] **Active Core Work** (`{active_id}`)"),
        &format!("- [x] **Active Core Work** (`{active_id}`)"),
        1,
    );
    assert_ne!(checked_dash, dash_md);
    std::fs::write(&dash_path, checked_dash).unwrap();

    let got = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": active_id }),
    );
    assert_eq!(
        got["result"]["structuredContent"]["task"]["status"].as_str(),
        Some("done")
    );
    // Open work interval was closed automatically
    let intervals = got["result"]["structuredContent"]["task"]["intervals"]
        .as_array()
        .unwrap();
    assert_eq!(intervals.len(), 1);
    assert!(intervals[0]["ended_at_ms"].is_i64());

    // Board MD reflects the transition immediately
    let proj_md_after = std::fs::read_to_string(&proj_md_path).unwrap();
    assert!(proj_md_after.contains(&format!("- [x] **Active Core Work** (`{active_id}`)")));

    // 4. Flip `- [x]` -> `- [ ]` reopens task to `todo`
    let latest_dash = std::fs::read_to_string(&dash_path).unwrap();
    let unchecked_dash = latest_dash.replacen(
        &format!("- [x] **Active Core Work** (`{active_id}`)"),
        &format!("- [ ] **Active Core Work** (`{active_id}`)"),
        1,
    );
    assert_ne!(unchecked_dash, latest_dash);
    std::fs::write(&dash_path, unchecked_dash).unwrap();

    let got_reopened = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": active_id }),
    );
    assert_eq!(
        got_reopened["result"]["structuredContent"]["task"]["status"].as_str(),
        Some("todo")
    );

    // 5. Stale projection guard: mismatched merkle_root is ignored and rewritten cleanly
    let valid_dash = std::fs::read_to_string(&dash_path).unwrap();
    let mut stale_dash = valid_dash.clone();
    if let Some(start) = stale_dash.find("merkle_root: \"") {
        let rest = &stale_dash[start + "merkle_root: \"".len()..];
        if let Some(end) = rest.find('"') {
            let cur_merkle = rest[..end].to_string();
            stale_dash = stale_dash.replacen(
                &format!("merkle_root: \"{cur_merkle}\""),
                "merkle_root: \"deadbeefstale\"",
                1,
            );
        }
    }
    stale_dash = stale_dash.replacen(
        &format!("- [ ] **Standalone Inbox Item** (`{inbox_id}`)"),
        &format!("- [x] **Standalone Inbox Item** (`{inbox_id}`)"),
        1,
    );
    std::fs::write(&dash_path, stale_dash).unwrap();

    let sync_resp = client.call_tool("manage_workspace", json!({ "action": "sync_projections" }));
    assert_ne!(
        sync_resp["result"]["isError"].as_bool(),
        Some(true),
        "{sync_resp:?}"
    );
    assert_eq!(
        sync_resp["result"]["structuredContent"]["projection_sync"]["reconciled_tasks"].as_u64(),
        Some(0)
    );
    assert!(
        sync_resp["result"]["structuredContent"]["projection_sync"]["files_written"]
            .as_u64()
            .unwrap()
            >= 1
    );

    // Inbox task remains todo despite stale edit
    let inbox_check = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": inbox_id }),
    );
    assert_eq!(
        inbox_check["result"]["structuredContent"]["task"]["status"].as_str(),
        Some("todo")
    );

    // Idempotent second sync writes 0 files and lists 0 files
    let sync_idempotent =
        client.call_tool("manage_workspace", json!({ "action": "sync_projections" }));
    assert_eq!(
        sync_idempotent["result"]["structuredContent"]["projection_sync"]["files_written"].as_u64(),
        Some(0)
    );
    assert!(
        sync_idempotent["result"]["structuredContent"]["projection_sync"]["files"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 5b. Ticking checkbox while MCP server is live -> sync_projections reports exact reconciled & written files
    let live_dash = std::fs::read_to_string(&dash_path).unwrap();
    let live_ticked = live_dash.replacen(
        &format!("- [ ] **Standalone Inbox Item** (`{inbox_id}`)"),
        &format!("- [x] **Standalone Inbox Item** (`{inbox_id}`)"),
        1,
    );
    assert_ne!(live_ticked, live_dash);
    std::fs::write(&dash_path, live_ticked).unwrap();

    let live_sync = client.call_tool("manage_workspace", json!({ "action": "sync_projections" }));
    let live_sync_dto = &live_sync["result"]["structuredContent"]["projection_sync"];
    assert_eq!(live_sync_dto["reconciled_tasks"].as_u64(), Some(1));
    let live_written = live_sync_dto["files_written"].as_u64().unwrap() as usize;
    let live_files = live_sync_dto["files"].as_array().unwrap();
    assert!(live_written >= 1);
    assert_eq!(live_files.len(), live_written);

    // 6. CLI `obsidian-mcp store sync --json` reports exact counts & written-only files
    drop(client);
    let cli_sync = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(cli_sync.status.success(), "{cli_sync:?}");
    let cli_json: serde_json::Value = serde_json::from_slice(&cli_sync.stdout).unwrap();
    assert_eq!(cli_json["reconciled_tasks"].as_u64(), Some(0));
    assert_eq!(cli_json["files_written"].as_u64(), Some(0));
    assert!(cli_json["files"].as_array().unwrap().is_empty());

    // Unticking via disk then running `store sync --json` counts reconciled_tasks == 1 & files.len() == files_written
    let pre_cli_dash = std::fs::read_to_string(&dash_path).unwrap();
    let cli_unticked = pre_cli_dash.replacen(
        &format!("- [x] **Standalone Inbox Item** (`{inbox_id}`)"),
        &format!("- [ ] **Standalone Inbox Item** (`{inbox_id}`)"),
        1,
    );
    assert_ne!(cli_unticked, pre_cli_dash);
    std::fs::write(&dash_path, cli_unticked).unwrap();

    let cli_reconcile = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(cli_reconcile.status.success(), "{cli_reconcile:?}");
    let cli_rec_json: serde_json::Value = serde_json::from_slice(&cli_reconcile.stdout).unwrap();
    assert_eq!(cli_rec_json["reconciled_tasks"].as_u64(), Some(1));
    let rec_written = cli_rec_json["files_written"].as_u64().unwrap() as usize;
    let rec_files = cli_rec_json["files"].as_array().unwrap();
    assert!(rec_written >= 1);
    assert_eq!(rec_files.len(), rec_written);

    // Deleting only Spaces/_dashboard.md -> next `store sync --json` writes only that 1 file,
    // and legacy generated Spaces/_board.canvas is pruned while user canvases stay intact.
    std::fs::remove_file(&dash_path).unwrap();
    std::fs::write(
        &global_canvas_path,
        r#"{"obsidian-mcp-generated":true,"nodes":[],"edges":[]}"#,
    )
    .unwrap();
    let custom_canvas = vault.root_path().join("Spaces/MyCustom.canvas");
    std::fs::write(&custom_canvas, r#"{"nodes":[],"edges":[]}"#).unwrap();

    let cli_partial = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(cli_partial.status.success(), "{cli_partial:?}");
    let partial_json: serde_json::Value = serde_json::from_slice(&cli_partial.stdout).unwrap();
    assert_eq!(partial_json["reconciled_tasks"].as_u64(), Some(0));
    assert_eq!(partial_json["files_written"].as_u64(), Some(1));
    assert_eq!(
        partial_json["files"].as_array().unwrap(),
        &[json!("Spaces/_dashboard.md")]
    );
    assert!(!global_canvas_path.exists());
    assert!(custom_canvas.is_file());
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_cli_spaces_projects_and_project_tasks_workflow() {
    let vault = TestVault::new().write_file("Notes/Init.md", "# Init\n");
    let vault_arg = vault.root_path().to_str().unwrap();

    // Repeated sync on an empty store writes 1 file once, then 0 files on subsequent runs.
    let empty_sync1 = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(empty_sync1.status.success(), "{empty_sync1:?}");
    let es1: serde_json::Value = serde_json::from_slice(&empty_sync1.stdout).unwrap();
    assert_eq!(es1["reconciled_tasks"].as_u64(), Some(0));
    assert_eq!(es1["files_written"].as_u64(), Some(1));
    assert_eq!(
        es1["files"].as_array().unwrap(),
        &[json!("Spaces/_dashboard.md")]
    );

    let empty_sync2 = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(empty_sync2.status.success(), "{empty_sync2:?}");
    let es2: serde_json::Value = serde_json::from_slice(&empty_sync2.stdout).unwrap();
    assert_eq!(es2["reconciled_tasks"].as_u64(), Some(0));
    assert_eq!(es2["files_written"].as_u64(), Some(0));
    assert!(es2["files"].as_array().unwrap().is_empty());

    let sp_create = run_cli(&[
        "spaces", "create", "Learning", "--vault", vault_arg, "--json",
    ]);
    assert!(sp_create.status.success(), "{sp_create:?}");
    let sp_json: serde_json::Value = serde_json::from_slice(&sp_create.stdout).unwrap();
    assert_eq!(sp_json["slug"].as_str(), Some("learning"));

    let sp_list = run_cli(&["spaces", "list", "--vault", vault_arg, "--json"]);
    assert!(sp_list.status.success(), "{sp_list:?}");
    let sp_list_json: serde_json::Value = serde_json::from_slice(&sp_list.stdout).unwrap();
    assert_eq!(sp_list_json.as_array().unwrap().len(), 1);

    let pr_create = run_cli(&[
        "projects", "create", "Airflow", "--space", "Learning", "--vault", vault_arg, "--json",
    ]);
    assert!(pr_create.status.success(), "{pr_create:?}");
    let pr_json: serde_json::Value = serde_json::from_slice(&pr_create.stdout).unwrap();
    assert_eq!(pr_json["slug"].as_str(), Some("airflow"));

    let pr_list = run_cli(&[
        "projects", "list", "--space", "learning", "--vault", vault_arg, "--json",
    ]);
    assert!(pr_list.status.success(), "{pr_list:?}");
    let pr_list_json: serde_json::Value = serde_json::from_slice(&pr_list.stdout).unwrap();
    assert_eq!(pr_list_json.as_array().unwrap().len(), 1);

    let task_create = run_cli(&[
        "tasks",
        "create",
        "Read Airflow DAG docs",
        "--space",
        "Learning",
        "--project",
        "Airflow",
        "--vault",
        vault_arg,
        "--json",
    ]);
    assert!(task_create.status.success(), "{task_create:?}");

    let board_md = vault.root_path().join("Spaces/learning/airflow/_board.md");
    let board_canvas = vault
        .root_path()
        .join("Spaces/learning/airflow/_board.canvas");
    assert!(board_md.is_file());
    assert!(!board_canvas.exists());
    assert!(
        std::fs::read_to_string(board_md)
            .unwrap()
            .contains("Read Airflow DAG docs")
    );
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_nested_projects_boards_reconcile_move_and_validation() {
    let vault = TestVault::new().write_file("Notes/Seed.md", "# Seed\n");
    let no_model_dir = TempDir::new().expect("temp dir");
    let vault_arg = vault.root_path().to_str().unwrap();
    let model_arg = no_model_dir.path().to_str().unwrap();

    // 1. Create Space & Parent via MCP, Child sub-project via CLI `--parent`, and Task in Child.
    let mut client =
        McpStdioClient::spawn(&["--vault", vault_arg, "--no-cache", "--model-dir", model_arg]);
    client.initialize();

    let sp = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_space", "name": "Personal" }),
    );
    assert_ne!(sp["result"]["isError"].as_bool(), Some(true), "{sp:?}");
    let sp2 = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_space", "name": "Work" }),
    );
    assert_ne!(sp2["result"]["isError"].as_bool(), Some(true), "{sp2:?}");

    let p_health = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_project", "space": "personal", "name": "Health" }),
    );
    assert_ne!(
        p_health["result"]["isError"].as_bool(),
        Some(true),
        "{p_health:?}"
    );
    let health_id = p_health["result"]["structuredContent"]["project"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Create child `Mom` via CLI `--space Personal --parent Health`
    let cli_mom = run_cli(&[
        "projects", "create", "Mom", "--space", "Personal", "--parent", "Health", "--vault",
        vault_arg, "--json",
    ]);
    assert!(cli_mom.status.success(), "{cli_mom:?}");
    let mom_json: serde_json::Value = serde_json::from_slice(&cli_mom.stdout).unwrap();
    assert_eq!(
        mom_json["parent_project_id"].as_str(),
        Some(health_id.as_str())
    );
    let mom_id = mom_json["id"].as_str().unwrap().to_string();

    // Sync MCP store view with disk by creating task or querying; restart MCP client cleanly
    // so both CLI and MCP share the updated store before adding the task.
    drop(client);

    let cli_task = run_cli(&[
        "tasks",
        "create",
        "Book annual checkup",
        "--space",
        "Personal",
        "--project",
        "mom",
        "--vault",
        vault_arg,
        "--json",
    ]);
    assert!(cli_task.status.success(), "{cli_task:?}");
    let task_id = serde_json::from_slice::<serde_json::Value>(&cli_task.stdout).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let sync1 = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(sync1.status.success(), "{sync1:?}");

    // 2. Verify nested child board/canvas, parent Sub-projects link + count, and dashboard hierarchy
    let dash_path = vault.root_path().join("Spaces/_dashboard.md");
    let health_md_path = vault.root_path().join("Spaces/personal/health/_board.md");
    let mom_md_path = vault
        .root_path()
        .join("Spaces/personal/health/mom/_board.md");
    let mom_canvas_path = vault
        .root_path()
        .join("Spaces/personal/health/mom/_board.canvas");
    assert!(health_md_path.is_file());
    assert!(mom_md_path.is_file());
    assert!(!mom_canvas_path.exists());

    let dash_text = std::fs::read_to_string(&dash_path).unwrap();
    assert!(dash_text.contains("Health › Mom"));
    assert!(dash_text.contains("Spaces/personal/health/mom/_board.md"));

    let health_md = std::fs::read_to_string(&health_md_path).unwrap();
    assert!(health_md.contains("## Sub-projects"));
    assert!(health_md.contains("| Mom | active | 1 | [[Spaces/personal/health/mom/_board.md]]"));
    assert!(!health_md.contains("Book annual checkup"));

    // 3. Tick checkbox on child nested board -> `store sync` reconciles_tasks == 1 and updates parent count to 0
    let mom_md = std::fs::read_to_string(&mom_md_path).unwrap();
    let ticked_mom_md = mom_md.replacen(
        &format!("- [ ] **Book annual checkup** (`{task_id}`)"),
        &format!("- [x] **Book annual checkup** (`{task_id}`)"),
        1,
    );
    assert_ne!(ticked_mom_md, mom_md);
    std::fs::write(&mom_md_path, ticked_mom_md).unwrap();

    let sync2 = run_cli(&["store", "sync", "--vault", vault_arg, "--json"]);
    assert!(sync2.status.success(), "{sync2:?}");
    let sync2_json: serde_json::Value = serde_json::from_slice(&sync2.stdout).unwrap();
    assert_eq!(sync2_json["reconciled_tasks"].as_u64(), Some(1));
    assert!(sync2_json["files_written"].as_u64().unwrap() >= 2);

    let health_md_after = std::fs::read_to_string(&health_md_path).unwrap();
    assert!(health_md_after.contains("| Mom | active | 0 |"));

    // 4. Open MCP server to check `list_projects(parent)`, `project_brief`, `include_subproject_tasks`,
    //    validation errors, and moving/detaching project preserving user notes.
    let mut client =
        McpStdioClient::spawn(&["--vault", vault_arg, "--no-cache", "--model-dir", model_arg]);
    client.initialize();

    let listed = client.call_tool(
        "workspace_query",
        json!({ "action": "list_projects", "space": "personal", "parent": "health" }),
    );
    let listed_arr = listed["result"]["structuredContent"]["projects"]
        .as_array()
        .unwrap();
    assert_eq!(listed_arr.len(), 1);
    assert_eq!(listed_arr[0]["id"].as_str(), Some(mom_id.as_str()));
    assert_eq!(
        listed_arr[0]["parent_project_id"].as_str(),
        Some(health_id.as_str())
    );

    let brief = client.call_tool(
        "workspace_query",
        json!({ "action": "project_brief", "project": "health" }),
    );
    let sub_projects = brief["result"]["structuredContent"]["brief"]["sub_projects"]
        .as_array()
        .unwrap();
    assert_eq!(sub_projects.len(), 1);
    assert_eq!(sub_projects[0]["slug"].as_str(), Some("mom"));
    assert_eq!(sub_projects[0]["open_tasks_count"].as_u64(), Some(0));

    // Toggle include_subproject_tasks on Health -> child task now appears on parent board
    let agg_update = client.call_tool(
        "manage_workspace",
        json!({
            "action": "update_project",
            "project": "health",
            "include_subproject_tasks": true
        }),
    );
    assert_ne!(agg_update["result"]["isError"].as_bool(), Some(true));
    assert!(
        std::fs::read_to_string(&health_md_path)
            .unwrap()
            .contains(&task_id)
    );
    assert!(
        !vault
            .root_path()
            .join("Spaces/personal/health/_board.canvas")
            .exists()
    );

    // Depth 3 succeeds (`labs` under `mom`), Depth 4 (`deep` under `labs`) fails with VALIDATION_ERROR
    let p_labs = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_project",
            "space": "personal",
            "name": "Labs",
            "parent_project": "mom"
        }),
    );
    assert_ne!(p_labs["result"]["isError"].as_bool(), Some(true));

    let p_deep = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_project",
            "space": "personal",
            "name": "Deep",
            "parent_project": "labs"
        }),
    );
    assert_eq!(p_deep["result"]["isError"].as_bool(), Some(true));
    assert!(
        p_deep["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("VALIDATION_ERROR")
    );

    // Cross-space parent and cycle return VALIDATION_ERROR
    let p_cross = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_project",
            "space": "work",
            "name": "Cross",
            "parent_project": "health"
        }),
    );
    assert_eq!(p_cross["result"]["isError"].as_bool(), Some(true));
    assert!(
        p_cross["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("VALIDATION_ERROR")
    );

    let p_cycle = client.call_tool(
        "manage_workspace",
        json!({
            "action": "update_project",
            "project": "health",
            "parent_project": "labs"
        }),
    );
    assert_eq!(p_cycle["result"]["isError"].as_bool(), Some(true));
    assert!(
        p_cycle["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("VALIDATION_ERROR")
    );

    // Write user note inside old child folder, then detach `mom` (`parent_project: null`)
    let user_note_path = vault
        .root_path()
        .join("Spaces/personal/health/mom/Notes.md");
    std::fs::write(&user_note_path, "# My notes for Mom\nKeep safe.\n").unwrap();

    let detached = client.call_tool(
        "manage_workspace",
        json!({
            "action": "update_project",
            "project": "mom",
            "parent_project": null
        }),
    );
    assert_ne!(
        detached["result"]["isError"].as_bool(),
        Some(true),
        "{detached:?}"
    );
    assert_eq!(
        detached["result"]["structuredContent"]["project"]["parent_project_id"],
        serde_json::Value::Null
    );
    assert_eq!(
        detached["result"]["structuredContent"]["preserved_old_folders"]
            .as_array()
            .unwrap(),
        &[json!("Spaces/personal/health/mom")]
    );
    assert!(
        detached["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("left untouched")
    );

    // New boards exist at detached path (+ child `labs` moved with `mom`!), old generated boards removed, user note preserved!
    assert!(
        vault
            .root_path()
            .join("Spaces/personal/mom/_board.md")
            .is_file()
    );
    assert!(
        vault
            .root_path()
            .join("Spaces/personal/mom/labs/_board.md")
            .is_file()
    );
    assert!(!mom_md_path.exists());
    assert!(!mom_canvas_path.exists());
    assert!(
        !vault
            .root_path()
            .join("Spaces/personal/health/mom/labs")
            .exists()
    );
    assert!(user_note_path.is_file());
}

#[test]
fn e2e_store_phase5_detach_parent_clear_estimate_ts_reject_and_bitemporal_scratchpad() {
    let vault = TestVault::new().create_obsidian_config(None, None);
    let no_model_dir = TempDir::new().expect("temp dir");
    let mut client = McpStdioClient::spawn(&[
        "--vault",
        vault.root_path().to_str().unwrap(),
        "--no-cache",
        "--model-dir",
        no_model_dir.path().to_str().unwrap(),
    ]);
    let init = client.initialize();
    assert!(init.get("result").is_some(), "initialize failed: {init:?}");

    // Setup space + parent project + child project
    let sp = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_space", "name": "Ops" }),
    );
    assert_ne!(sp["result"]["isError"].as_bool(), Some(true));

    let parent = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_project", "space": "ops", "name": "Platform" }),
    );
    assert_ne!(parent["result"]["isError"].as_bool(), Some(true));

    let child = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_project",
            "space": "ops",
            "name": "Observability",
            "parent_project": "platform"
        }),
    );
    assert_ne!(child["result"]["isError"].as_bool(), Some(true));
    assert!(
        child["result"]["structuredContent"]["project"]["parent_project_id"]
            .as_str()
            .is_some()
    );

    // 1. detach_parent: true moves child back to top-level
    let detached = client.call_tool(
        "manage_workspace",
        json!({
            "action": "update_project",
            "space": "ops",
            "project": "observability",
            "detach_parent": true
        }),
    );
    assert_ne!(
        detached["result"]["isError"].as_bool(),
        Some(true),
        "{detached:?}"
    );
    assert!(
        detached["result"]["structuredContent"]["project"]["parent_project_id"].is_null(),
        "expected detached project to have null parent_project_id: {detached:?}"
    );

    // 2. manage_tasks update_task with estimated_mins: null clears estimate
    let created_task = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Measure latency",
            "space": "ops",
            "project": "observability",
            "estimated_mins": 45
        }),
    );
    assert_ne!(created_task["result"]["isError"].as_bool(), Some(true));
    let task_id = created_task["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        created_task["result"]["structuredContent"]["task"]["estimated_mins"].as_u64(),
        Some(45)
    );

    let cleared_task = client.call_tool(
        "manage_tasks",
        json!({
            "action": "update_task",
            "task_id": task_id,
            "estimated_mins": null
        }),
    );
    assert_ne!(
        cleared_task["result"]["isError"].as_bool(),
        Some(true),
        "{cleared_task:?}"
    );
    assert!(
        cleared_task["result"]["structuredContent"]["task"]["estimated_mins"].is_null(),
        "expected cleared estimated_mins: {cleared_task:?}"
    );

    // 3. Reject bare "+30" timestamp (missing unit) with VALIDATION_ERROR
    let bad_ts = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Invalid due",
            "due_at": "+30"
        }),
    );
    assert_eq!(bad_ts["result"]["isError"].as_bool(), Some(true));
    assert!(
        bad_ts["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("VALIDATION_ERROR")
    );

    // 4. Bi-temporal scratchpads (valid_from / valid_until / as_of)
    let pad_past = client.call_tool(
        "manage_workspace",
        json!({
            "action": "append_scratchpad",
            "space": "ops",
            "project": "platform",
            "kind": "decision",
            "title": "Legacy cache layout Q1",
            "body": "Valid during Q1 2026 only.",
            "valid_from": "2026-01-01T00:00:00Z",
            "valid_until": "2026-03-31T23:59:59Z"
        }),
    );
    assert_ne!(
        pad_past["result"]["isError"].as_bool(),
        Some(true),
        "{pad_past:?}"
    );

    let pad_current = client.call_tool(
        "manage_workspace",
        json!({
            "action": "append_scratchpad",
            "space": "ops",
            "project": "platform",
            "kind": "decision",
            "title": "Split cache layout Q2",
            "body": "Valid from Q2 2026 onward.",
            "valid_from": "2026-04-01T00:00:00Z"
        }),
    );
    assert_ne!(
        pad_current["result"]["isError"].as_bool(),
        Some(true),
        "{pad_current:?}"
    );

    let q1_view = client.call_tool(
        "workspace_query",
        json!({
            "action": "list_scratchpads",
            "space": "ops",
            "project": "platform",
            "as_of": "2026-02-15T12:00:00Z"
        }),
    );
    assert_ne!(
        q1_view["result"]["isError"].as_bool(),
        Some(true),
        "{q1_view:?}"
    );
    let q1_pads = q1_view["result"]["structuredContent"]["scratchpads"]
        .as_array()
        .unwrap();
    assert_eq!(q1_pads.len(), 1);
    assert_eq!(q1_pads[0]["title"].as_str(), Some("Legacy cache layout Q1"));

    let q2_view = client.call_tool(
        "workspace_query",
        json!({
            "action": "list_scratchpads",
            "space": "ops",
            "project": "platform",
            "as_of": "2026-05-01T12:00:00Z"
        }),
    );
    assert_ne!(
        q2_view["result"]["isError"].as_bool(),
        Some(true),
        "{q2_view:?}"
    );
    let q2_pads = q2_view["result"]["structuredContent"]["scratchpads"]
        .as_array()
        .unwrap();
    assert_eq!(q2_pads.len(), 1);
    assert_eq!(q2_pads[0]["title"].as_str(), Some("Split cache layout Q2"));

    client.shutdown();
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_inverted_validity_trash_folder_subscribed_note_watch_and_escaped_titles() {
    let vault = TestVault::new()
        .create_obsidian_config(Some(r#"{"trashOption":"local"}"#), None)
        .write_file("_review/A.md", "# Note A\n\nInitial external watch body.\n")
        .write_file("_mcp_test/Note.md", "# Test Note\n\nInside folder.\n");

    let no_model_dir = TempDir::new().expect("temp dir");
    let mut client = McpStdioClient::spawn(&[
        "--vault",
        vault.root_path().to_str().unwrap(),
        "--no-cache",
        "--model-dir",
        no_model_dir.path().to_str().unwrap(),
    ]);
    let init = client.initialize();
    assert!(init.get("result").is_some(), "initialize failed: {init:?}");

    // 1. Inverted validity window rejected cleanly on both append_scratchpad and update_scratchpad
    assert_ne!(
        client.call_tool(
            "manage_workspace",
            json!({ "action": "create_space", "name": "QA" }),
        )["result"]["isError"]
            .as_bool(),
        Some(true)
    );
    assert_ne!(
        client.call_tool(
            "manage_workspace",
            json!({ "action": "create_project", "space": "qa", "name": "Audit" }),
        )["result"]["isError"]
            .as_bool(),
        Some(true)
    );
    let inv_append = client.call_tool(
        "manage_workspace",
        json!({
            "action": "append_scratchpad",
            "space": "qa",
            "project": "audit",
            "kind": "snippet",
            "title": "Inverted window",
            "body": "Invisible entry",
            "valid_from": "2026-06-01T00:00:00Z",
            "valid_until": "2026-01-01T00:00:00Z"
        }),
    );
    assert_eq!(inv_append["result"]["isError"].as_bool(), Some(true));
    assert!(
        inv_append["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("VALIDATION_ERROR")
    );

    let ok_pad = client.call_tool(
        "manage_workspace",
        json!({
            "action": "append_scratchpad",
            "space": "qa",
            "project": "audit",
            "kind": "snippet",
            "title": "Valid window",
            "body": "Visible entry",
            "valid_from": "2026-01-01T00:00:00Z",
            "valid_until": "2026-12-31T23:59:59Z"
        }),
    );
    assert_ne!(ok_pad["result"]["isError"].as_bool(), Some(true));
    let pad_id = ok_pad["result"]["structuredContent"]["scratchpad"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let inv_update = client.call_tool(
        "manage_workspace",
        json!({
            "action": "update_scratchpad",
            "scratchpad_id": pad_id,
            "valid_from": "2026-10-01T00:00:00Z",
            "valid_until": "2026-05-01T00:00:00Z"
        }),
    );
    assert_eq!(inv_update["result"]["isError"].as_bool(), Some(true));
    assert!(
        inv_update["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("VALIDATION_ERROR")
    );

    // 2. Restoring a trashed folder returns VALIDATION_ERROR mentioning directory, not POLICY_DENIED extension error
    assert_ne!(
        client.call_tool("delete_note", json!({ "path": "_mcp_test/Note.md" }))["result"]
            ["isError"]
            .as_bool(),
        Some(true)
    );
    let restore_dir = client.call_tool(
        "manage_trash",
        json!({ "action": "restore", "trash_path": "_mcp_test" }),
    );
    assert_eq!(restore_dir["result"]["isError"].as_bool(), Some(true));
    let restore_msg = restore_dir["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        restore_msg.contains("VALIDATION_ERROR") && restore_msg.contains("directory"),
        "expected VALIDATION_ERROR mentioning directory, got: {restore_msg}"
    );

    // 3. Subscribing to obsidian://note/_review/A.md emits notifications/resources/updated after external disk edit
    let sub = client.request(
        "resources/subscribe",
        json!({ "uri": "obsidian://note/_review/A.md" }),
    );
    assert!(sub.get("result").is_some(), "subscribe failed: {sub:?}");
    let _ = client.take_notifications();

    std::fs::write(
        vault.root_path().join("_review/A.md"),
        "# Note A\n\nEdited externally outside MCP.\n",
    )
    .expect("edit _review/A.md externally");

    let mut note_notif = None;
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(350));
        let _ = client.call_tool("workspace_query", json!({ "action": "store_stats" }));
        let batch = client.take_notifications();
        if let Some(found) = batch.into_iter().find(|n| {
            n["method"].as_str() == Some("notifications/resources/updated")
                && n["params"]["uri"].as_str() == Some("obsidian://note/_review/A.md")
        }) {
            note_notif = Some(found);
            break;
        }
    }
    assert!(
        note_notif.is_some(),
        "expected notifications/resources/updated for externally edited subscribed note"
    );

    // 4. Task titles with inline Markdown and line breaks render escaped and reconcile checkboxes cleanly
    let crafted_task = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Check **bold** text\nand next line",
            "space": "qa",
            "project": "audit"
        }),
    );
    assert_ne!(crafted_task["result"]["isError"].as_bool(), Some(true));
    let crafted_id = crafted_task["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let board_path = vault.root_path().join("Spaces/qa/audit/_board.md");
    let board_md = std::fs::read_to_string(&board_path).expect("read audit board");
    assert!(
        board_md.contains(r"\*\*bold\*\* text and next line"),
        "expected escaped markdown title on board:\n{board_md}"
    );

    let ticked_board = board_md.replacen(
        &format!("- [ ] **Check \\*\\*bold\\*\\* text and next line** (`{crafted_id}`)"),
        &format!("- [x] **Check \\*\\*bold\\*\\* text and next line** (`{crafted_id}`)"),
        1,
    );
    assert_ne!(ticked_board, board_md);
    std::fs::write(&board_path, ticked_board).expect("write ticked board");

    let sync = client.call_tool("manage_workspace", json!({ "action": "sync_projections" }));
    assert_ne!(sync["result"]["isError"].as_bool(), Some(true));
    assert_eq!(
        sync["result"]["structuredContent"]["projection_sync"]["reconciled_tasks"].as_u64(),
        Some(1)
    );

    let after = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": crafted_id }),
    );
    assert_eq!(
        after["result"]["structuredContent"]["task"]["status"].as_str(),
        Some("done")
    );

    client.shutdown();
}
