#![forbid(unsafe_code)]

mod common;

#[path = "e2e/cli.rs"]
mod cli;
#[path = "e2e/engine.rs"]
mod engine;
#[path = "e2e/mcp_read.rs"]
mod mcp_read;
#[path = "e2e/mcp_write.rs"]
mod mcp_write;
#[path = "e2e/parsers.rs"]
mod parsers;
#[path = "e2e/security.rs"]
mod security;
#[path = "e2e/store.rs"]
mod store;

#[test]
fn task_tag_query_and_mutation_e2e() {
    use common::{McpStdioClient, TestVault};
    use serde_json::json;

    let vault = TestVault::new().create_obsidian_config(None, None);
    let vault_str = vault.root_path().to_str().expect("vault path utf8");
    let mut client = McpStdioClient::spawn(&["--vault", vault_str, "--no-cache"]);
    client.initialize();

    // Create two spaces and projects for scoping tests
    let sp1 = client.call_tool("manage_workspace", json!({ "action": "create_space", "name": "Eng" }));
    assert_ne!(sp1["result"]["isError"].as_bool(), Some(true), "{sp1:?}");
    let pr1 = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_project", "space": "eng", "name": "Backend" }),
    );
    assert_ne!(pr1["result"]["isError"].as_bool(), Some(true), "{pr1:?}");

    let sp2 = client.call_tool("manage_workspace", json!({ "action": "create_space", "name": "Ops" }));
    assert_ne!(sp2["result"]["isError"].as_bool(), Some(true), "{sp2:?}");
    let pr2 = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_project", "space": "ops", "name": "Infra" }),
    );
    assert_ne!(pr2["result"]["isError"].as_bool(), Some(true), "{pr2:?}");

    // Create tasks with varied tags and an untagged task
    let t1_resp = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "API Auth",
            "space": "eng",
            "project": "backend",
            "tags": ["#rust", "auth", "RUST"]
        }),
    );
    let t1_id = t1_resp["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        t1_resp["result"]["structuredContent"]["task"]["tags"],
        json!(["rust", "auth"])
    );

    let t2_resp = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Done Rust Task",
            "space": "eng",
            "project": "backend",
            "status": "done",
            "tags": ["rust", "cli"]
        }),
    );
    let t2_id = t2_resp["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let t3_resp = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Untagged Ops Task",
            "space": "ops",
            "project": "infra"
        }),
    );
    let t3_id = t3_resp["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. tasks_and_reminders(action="list_tags")
    let tags_resp = client.call_tool("tasks_and_reminders", json!({ "action": "list_tags" }));
    assert_ne!(tags_resp["result"]["isError"].as_bool(), Some(true), "{tags_resp:?}");
    let sc = &tags_resp["result"]["structuredContent"];
    assert_eq!(sc["untagged_count"].as_u64(), Some(1));
    assert_eq!(
        sc["tags"],
        json!([
            { "tag": "rust", "total_count": 2, "open_count": 1 },
            { "tag": "auth", "total_count": 1, "open_count": 1 },
            { "tag": "cli", "total_count": 1, "open_count": 0 }
        ])
    );

    // 2. tasks_and_reminders(action="list_tasks") with tag_match="all" and untagged=true
    let all_match = client.call_tool(
        "tasks_and_reminders",
        json!({
            "action": "list_tasks",
            "tags": ["#RUST", "auth"],
            "tag_match": "all"
        }),
    );
    assert_ne!(all_match["result"]["isError"].as_bool(), Some(true), "{all_match:?}");
    let matched_tasks = all_match["result"]["structuredContent"]["tasks"]
        .as_array()
        .unwrap();
    assert_eq!(matched_tasks.len(), 1);
    assert_eq!(matched_tasks[0]["id"].as_str(), Some(t1_id.as_str()));

    let untagged_resp = client.call_tool(
        "tasks_and_reminders",
        json!({
            "action": "list_tasks",
            "untagged": true
        }),
    );
    assert_ne!(untagged_resp["result"]["isError"].as_bool(), Some(true), "{untagged_resp:?}");
    let untagged_tasks = untagged_resp["result"]["structuredContent"]["tasks"]
        .as_array()
        .unwrap();
    assert_eq!(untagged_tasks.len(), 1);
    assert_eq!(untagged_tasks[0]["id"].as_str(), Some(t3_id.as_str()));

    let conflict_filter = client.call_tool(
        "tasks_and_reminders",
        json!({
            "action": "list_tasks",
            "tags": ["rust"],
            "untagged": true
        }),
    );
    assert_eq!(conflict_filter["result"]["isError"].as_bool(), Some(true));

    // 3. manage_tasks(action="add_tags") across bulk task_ids and single task_id
    let add_resp = client.call_tool(
        "manage_tasks",
        json!({
            "action": "add_tags",
            "task_ids": [t1_id, t3_id],
            "tags": ["#priority-p0", "Rust"]
        }),
    );
    assert_ne!(add_resp["result"]["isError"].as_bool(), Some(true), "{add_resp:?}");
    assert_eq!(
        add_resp["result"]["structuredContent"]["affected_count"].as_u64(),
        Some(2)
    );
    assert_eq!(
        add_resp["result"]["structuredContent"]["tasks"][1]["tags"],
        json!(["priority-p0", "Rust"])
    );

    // 4. manage_tasks(action="remove_tags") on single task_id
    let rem_resp = client.call_tool(
        "manage_tasks",
        json!({
            "action": "remove_tags",
            "task_id": t3_id,
            "tags": ["PRIORITY-P0"]
        }),
    );
    assert_ne!(rem_resp["result"]["isError"].as_bool(), Some(true), "{rem_resp:?}");
    assert_eq!(
        rem_resp["result"]["structuredContent"]["affected_count"].as_u64(),
        Some(1)
    );
    assert_eq!(
        rem_resp["result"]["structuredContent"]["task"]["tags"],
        json!(["Rust"])
    );

    // 5. manage_tasks(action="update_task") incremental add_tags / remove_tags + conflict check
    let bad_update = client.call_tool(
        "manage_tasks",
        json!({
            "action": "update_task",
            "task_id": t1_id,
            "tags": ["x"],
            "add_tags": ["y"]
        }),
    );
    assert_eq!(bad_update["result"]["isError"].as_bool(), Some(true));

    let inc_update = client.call_tool(
        "manage_tasks",
        json!({
            "action": "update_task",
            "task_id": t1_id,
            "add_tags": ["security"],
            "remove_tags": ["priority-p0"]
        }),
    );
    assert_ne!(inc_update["result"]["isError"].as_bool(), Some(true), "{inc_update:?}");
    assert_eq!(
        inc_update["result"]["structuredContent"]["task"]["tags"],
        json!(["rust", "auth", "security"])
    );

    // 6. manage_tasks(action="rename_tag") scoped to space="eng"
    let rename_resp = client.call_tool(
        "manage_tasks",
        json!({
            "action": "rename_tag",
            "from_tag": "#rust",
            "to_tag": "rust-lang",
            "space": "eng"
        }),
    );
    assert_ne!(rename_resp["result"]["isError"].as_bool(), Some(true), "{rename_resp:?}");
    assert_eq!(
        rename_resp["result"]["structuredContent"]["affected_count"].as_u64(),
        Some(2)
    );

    let t2_after = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": t2_id }),
    );
    assert_eq!(
        t2_after["result"]["structuredContent"]["task"]["tags"],
        json!(["rust-lang", "cli"])
    );

    // t3 in "ops" was unaffected by space="eng" rename
    let t3_after = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": t3_id }),
    );
    assert_eq!(
        t3_after["result"]["structuredContent"]["task"]["tags"],
        json!(["Rust"])
    );

    client.shutdown();
}

#[test]
fn concurrent_two_session_reorg_never_loses_tasks_or_links_e2e() {
    use common::{McpStdioClient, TestVault};
    use serde_json::json;
    use std::sync::{Arc, Barrier};

    let vault = TestVault::new()
        .create_obsidian_config(Some(r#"{"newLinkFormat":"shortest"}"#), None)
        .write_file("Notes/Alpha.md", "# Alpha\nAlpha body.\n")
        .write_file("Notes/Beta.md", "# Beta\nReferences [[Alpha]].\n")
        .write_file("Notes/Gamma.md", "# Gamma\nReferences [[Beta]].\n");

    let vault_str = vault.root_path().to_str().expect("vault path utf8").to_string();
    let barrier = Arc::new(Barrier::new(2));

    let v1 = vault_str.clone();
    let b1 = Arc::clone(&barrier);
    let h1 = std::thread::spawn(move || {
        let mut c1 = McpStdioClient::spawn(&["--vault", &v1, "--no-cache"]);
        c1.initialize();
        b1.wait();

        for i in 0..5 {
            let resp = c1.call_tool(
                "manage_tasks",
                json!({
                    "action": "create_task",
                    "title": format!("C1-Task-{i}"),
                    "note_ref": "Notes/Alpha.md"
                }),
            );
            assert_ne!(resp["result"]["isError"].as_bool(), Some(true), "{resp:?}");
        }

        let mv = c1.call_tool(
            "move_note",
            json!({
                "from_path": "Notes/Alpha.md",
                "to_path": "Archive/Alpha.md"
            }),
        );
        assert_ne!(mv["result"]["isError"].as_bool(), Some(true), "{mv:?}");
        c1.shutdown();
    });

    let v2 = vault_str.clone();
    let b2 = Arc::clone(&barrier);
    let h2 = std::thread::spawn(move || {
        let mut c2 = McpStdioClient::spawn(&["--vault", &v2, "--no-cache"]);
        c2.initialize();
        b2.wait();

        for i in 0..5 {
            let resp = c2.call_tool(
                "manage_tasks",
                json!({
                    "action": "create_task",
                    "title": format!("C2-Task-{i}"),
                    "note_ref": "Notes/Gamma.md"
                }),
            );
            assert_ne!(resp["result"]["isError"].as_bool(), Some(true), "{resp:?}");
        }

        let mv = c2.call_tool(
            "move_note",
            json!({
                "from_path": "Notes/Gamma.md",
                "to_path": "Archive/Gamma.md"
            }),
        );
        assert_ne!(mv["result"]["isError"].as_bool(), Some(true), "{mv:?}");
        c2.shutdown();
    });

    h1.join().unwrap();
    h2.join().unwrap();

    // Fresh third MCP client verifies 100% of tasks and updated note_refs persisted.
    let mut verifier = McpStdioClient::spawn(&["--vault", &vault_str, "--no-cache"]);
    verifier.initialize();
    let list = verifier.call_tool(
        "tasks_and_reminders",
        json!({ "action": "list_tasks", "limit": 50 }),
    );
    assert_ne!(list["result"]["isError"].as_bool(), Some(true), "{list:?}");
    let tasks = list["result"]["structuredContent"]["tasks"]
        .as_array()
        .unwrap();
    assert_eq!(tasks.len(), 10, "expected all 10 tasks retained: {tasks:?}");

    for i in 0..5 {
        assert!(
            tasks.iter().any(|t| {
                t["title"].as_str() == Some(&format!("C1-Task-{i}"))
                    && t["note_ref"].as_str() == Some("Archive/Alpha.md")
            }),
            "missing or un-rewritten C1-Task-{i}: {tasks:?}"
        );
        assert!(
            tasks.iter().any(|t| {
                t["title"].as_str() == Some(&format!("C2-Task-{i}"))
                    && t["note_ref"].as_str() == Some("Archive/Gamma.md")
            }),
            "missing or un-rewritten C2-Task-{i}: {tasks:?}"
        );
    }

    verifier.shutdown();
}
