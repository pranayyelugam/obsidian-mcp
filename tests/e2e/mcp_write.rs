use crate::common::{McpStdioClient, TestVault};
use base64::Engine;
use obsidian_mcp::security::MAX_TEXT_BYTES;
use serde_json::json;
use std::os::unix::fs as unix_fs;
use tempfile::TempDir;

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_mcp_write_lifecycle_link_rewrites_excalidraw_canvas_and_merkle_diff() {
    let vault = TestVault::new()
        .create_obsidian_config(
            Some(r#"{"newFileLocation":"folder","newFileFolderPath":"Inbox","newLinkFormat":"shortest","useMarkdownLinks":false,"trashOption":"local"}"#),
            Some(r#"{"folder":"Daily","format":"YYYY-MM-DD"}"#),
        )
        .write_file(
            "Templates/Project.md",
            "# {{title}}\nCreated on {{date}} at {{time}}\n\n## Goals\n- Define scope\n\n## Notes\nInitial notes.\n",
        )
        .write_file(
            "Projects/Alpha.md",
            "---\ntags:\n  - active\n---\n# Alpha\nSee [[TargetNote]] and [[TargetNote#Details|Detail View]].\nAlso block ref here. ^alpha-b1\n",
        )
        .write_file(
            "Notes/TargetNote.md",
            "# Target Note\nOriginal target body.\n\n## Details\nDeep section.\n",
        );

    let vault_arg = vault.root_path().to_str().unwrap();
    let mut client = McpStdioClient::spawn(&["--vault", vault_arg, "--no-cache"]);

    let init = client.initialize();
    assert!(init.get("result").is_some());

    // 1. tools/list has all 21 tools (9 read + 12 write) with truthful annotations
    let tools_resp = client.list_tools();
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 21, "expected 21 tools in read-write mode");

    let mut read_count = 0usize;
    let mut write_count = 0usize;
    for t in tools {
        let ann = &t["annotations"];
        assert_eq!(ann["openWorldHint"].as_bool(), Some(false));
        assert!(t["outputSchema"].is_object());
        if ann["readOnlyHint"].as_bool() == Some(true) {
            read_count += 1;
            assert_eq!(ann["destructiveHint"].as_bool(), Some(false));
        } else {
            write_count += 1;
            let expected_destructive = t["name"].as_str() == Some("delete_note");
            assert_eq!(ann["destructiveHint"].as_bool(), Some(expected_destructive));
        }
    }
    assert_eq!(read_count, 9);
    assert_eq!(write_count, 12);

    // Record initial vault_hash for Merkle diff at the end
    let initial_stats = client.call_tool("vault_overview", json!({ "mode": "stats" }));
    let initial_hash = initial_stats["result"]["structuredContent"]["stats"]["vault_hash"]
        .as_str()
        .unwrap()
        .to_string();

    // 2. create_note using template + newFileLocation: Folder ("Inbox/Beta.md")
    let created = client.call_tool(
        "create_note",
        json!({
            "path": "Beta.md",
            "template": "Templates/Project.md",
            "frontmatter": { "status": "draft", "owner": "alice" }
        }),
    );
    assert_ne!(
        created["result"]["isError"].as_bool(),
        Some(true),
        "{created}"
    );
    let created_sc = &created["result"]["structuredContent"];
    assert_eq!(created_sc["rel_path"].as_str(), Some("Inbox/Beta.md"));
    let beta_hash = created_sc["content_hash"].as_str().unwrap().to_string();

    // Verify overwrite=true without expected_hash fails cleanly
    let overwrite_no_hash = client.call_tool(
        "create_note",
        json!({ "path": "Inbox/Beta.md", "content": "clobber", "overwrite": true }),
    );
    assert_eq!(overwrite_no_hash["result"]["isError"].as_bool(), Some(true));

    // 3. edit_note: replace, ambiguous failure, heading patch, block patch, append, prepend, conflict mismatch
    let conflict_edit = client.call_tool(
        "edit_note",
        json!({
            "path": "Inbox/Beta.md",
            "mode": "append",
            "content": "Should fail",
            "expected_hash": "deadbeef1234"
        }),
    );
    assert_eq!(conflict_edit["result"]["isError"].as_bool(), Some(true));
    assert!(
        conflict_edit["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CONFLICT")
    );

    let patched_heading = client.call_tool(
        "edit_note",
        json!({
            "path": "Inbox/Beta.md",
            "mode": "patch_section",
            "target_type": "heading",
            "target": "Beta::Goals",
            "operation": "append",
            "content": "- Ship Milestone 5",
            "expected_hash": beta_hash
        }),
    );
    assert_ne!(
        patched_heading["result"]["isError"].as_bool(),
        Some(true),
        "{patched_heading}"
    );
    let beta_hash2 = patched_heading["result"]["structuredContent"]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    let replaced = client.call_tool(
        "edit_note",
        json!({
            "path": "Inbox/Beta.md",
            "mode": "replace",
            "old_string": "Initial notes.",
            "new_string": "Updated notes referencing [[TargetNote]].",
            "expected_hash": beta_hash2
        }),
    );
    assert_ne!(
        replaced["result"]["isError"].as_bool(),
        Some(true),
        "{replaced}"
    );
    let repl_sc = &replaced["result"]["structuredContent"];
    let repl_diff = repl_sc["diff"].as_str().unwrap();
    assert!(repl_diff.contains("-Initial notes."));
    assert!(repl_diff.contains("+Updated notes referencing [[TargetNote]]."));
    assert_eq!(repl_sc["lines_added"].as_u64(), Some(1));
    assert_eq!(repl_sc["lines_removed"].as_u64(), Some(1));

    // 4. update_frontmatter: set, delete, add_tags, remove_tags, add_aliases
    let fm_up = client.call_tool(
        "update_frontmatter",
        json!({
            "path": "Inbox/Beta.md",
            "set": { "status": "active", "priority": 1 },
            "delete": ["owner"],
            "add_tags": ["project", "#roadmap"],
            "add_aliases": ["Beta Project"]
        }),
    );
    assert_ne!(fm_up["result"]["isError"].as_bool(), Some(true), "{fm_up}");
    let fm_sc = &fm_up["result"]["structuredContent"];
    assert_eq!(fm_sc["frontmatter"]["status"].as_str(), Some("active"));
    assert!(fm_sc["frontmatter"].get("owner").is_none());
    assert!(fm_sc["diff"].as_str().unwrap().contains("-owner: alice"));

    // 5. edit_excalidraw: create + patch -> searchable in search_vault & renderable via inspect_visual
    let ex_create = client.call_tool(
        "edit_excalidraw",
        json!({
            "path": "Diagrams/ServiceMap.excalidraw.md",
            "action": "create",
            "title": "Service Map",
            "frames": ["Edge"],
            "nodes": [
                { "id": "gw", "kind": "rectangle", "label": "Target Link Box", "frame": "Edge", "link": "[[TargetNote]]" },
                { "id": "svc", "kind": "ellipse", "label": "Worker Node", "frame": "Edge" }
            ],
            "edges": [
                { "from": "gw", "to": "svc", "label": "dispatches" }
            ],
            "back_of_note": "See [[TargetNote]] for details."
        }),
    );
    assert_ne!(
        ex_create["result"]["isError"].as_bool(),
        Some(true),
        "{ex_create}"
    );
    let ex_hash = ex_create["result"]["structuredContent"]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    let ex_patch = client.call_tool(
        "edit_excalidraw",
        json!({
            "path": "Diagrams/ServiceMap.excalidraw.md",
            "action": "patch",
            "ops": [
                { "op": "add_node", "id": "cache", "kind": "rectangle", "label": "Redis Cache", "frame": "Edge" },
                { "op": "add_edge", "from": "svc", "to": "cache", "label": "reads" }
            ],
            "expected_hash": ex_hash
        }),
    );
    assert_ne!(
        ex_patch["result"]["isError"].as_bool(),
        Some(true),
        "{ex_patch}"
    );
    assert_eq!(
        ex_patch["result"]["structuredContent"]["node_count"].as_u64(),
        Some(3)
    );

    // Immediately searchable & renderable
    let ex_search = client.call_tool(
        "search_vault",
        json!({ "query": "Redis Cache Worker Node", "mode": "bm25", "doc_type": "excalidraw" }),
    );
    assert_eq!(
        ex_search["result"]["structuredContent"]["hits"][0]["rel_path"].as_str(),
        Some("Diagrams/ServiceMap.excalidraw.md")
    );

    let ex_vis = client.call_tool(
        "inspect_visual",
        json!({ "path": "Diagrams/ServiceMap.excalidraw.md", "include_image": true }),
    );
    let vis_blocks = ex_vis["result"]["content"].as_array().unwrap();
    assert_eq!(vis_blocks[1]["mimeType"].as_str(), Some("image/png"));
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(vis_blocks[1]["data"].as_str().unwrap())
        .unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // 6. edit_canvas: create + add_node referencing TargetNote
    let cv_res = client.call_tool(
        "edit_canvas",
        json!({
            "path": "Boards/Arch.canvas",
            "ops": [
                { "op": "create" },
                { "op": "add_node", "id": "n1", "kind": "file", "text_or_file_or_url": "Notes/TargetNote.md" },
                { "op": "add_node", "id": "n2", "kind": "text", "text_or_file_or_url": "Summary Card" },
                { "op": "add_edge", "from": "n1", "to": "n2", "label": "summarizes" }
            ]
        }),
    );
    assert_ne!(
        cv_res["result"]["isError"].as_bool(),
        Some(true),
        "{cv_res}"
    );

    // 7. move_note: dry_run preview, then live move verifying Markdown + Excalidraw + Canvas links updated!
    let dry_mv = client.call_tool(
        "move_note",
        json!({
            "from_path": "Notes/TargetNote.md",
            "to_path": "Archive/RenamedTarget.md",
            "dry_run": true
        }),
    );
    assert_ne!(
        dry_mv["result"]["isError"].as_bool(),
        Some(true),
        "{dry_mv}"
    );
    assert_eq!(
        dry_mv["result"]["structuredContent"]["dry_run"].as_bool(),
        Some(true)
    );
    assert!(
        dry_mv["result"]["structuredContent"]["total_links_updated"]
            .as_u64()
            .unwrap()
            >= 3
    );
    assert!(vault.root_path().join("Notes/TargetNote.md").exists());

    let live_mv = client.call_tool(
        "move_note",
        json!({
            "from_path": "Notes/TargetNote.md",
            "to_path": "Archive/RenamedTarget.md",
            "dry_run": false
        }),
    );
    assert_ne!(
        live_mv["result"]["isError"].as_bool(),
        Some(true),
        "{live_mv}"
    );
    assert!(!vault.root_path().join("Notes/TargetNote.md").exists());
    assert!(vault.root_path().join("Archive/RenamedTarget.md").exists());

    let alpha_after = client.call_tool("read_note", json!({ "path": "Projects/Alpha.md" }));
    let alpha_txt = alpha_after["result"]["structuredContent"]["notes"][0]["content"]
        .as_str()
        .unwrap();
    assert!(
        alpha_txt.contains("[[RenamedTarget]]"),
        "Alpha missing rewritten link: {alpha_txt}"
    );
    assert!(
        alpha_txt.contains("[[RenamedTarget#Details|Detail View]]"),
        "Alpha lost subpath/alias: {alpha_txt}"
    );

    let ex_after = client.call_tool(
        "inspect_visual",
        json!({ "path": "Diagrams/ServiceMap.excalidraw.md" }),
    );
    assert!(
        ex_after["result"]["structuredContent"]["vault_links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("RenamedTarget"))
    );

    let cv_after = client.call_tool("read_canvas", json!({ "path": "Boards/Arch.canvas" }));
    assert_eq!(
        cv_after["result"]["structuredContent"]["referenced_files"][0].as_str(),
        Some("Archive/RenamedTarget.md")
    );

    // 8. delete_note: permanent refused by default, soft-delete moves to .trash/, empty folder deletion & cleanup
    let perm_refused = client.call_tool(
        "delete_note",
        json!({
            "path": "Inbox/Beta.md",
            "permanent": true,
            "confirm_path": "Inbox/Beta.md"
        }),
    );
    assert_eq!(perm_refused["result"]["isError"].as_bool(), Some(true));
    assert!(
        perm_refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("POLICY_DENIED")
    );

    // Append after task list separates paragraph with blank line and trailing newline
    let list_note = client.call_tool(
        "create_note",
        json!({ "path": "_mcp_test/sub/TaskNote.md", "content": "- [x] done" }),
    );
    assert_ne!(
        list_note["result"]["isError"].as_bool(),
        Some(true),
        "{list_note}"
    );
    let appended = client.call_tool(
        "edit_note",
        json!({
            "path": "_mcp_test/sub/TaskNote.md",
            "mode": "append",
            "content": "Footer line"
        }),
    );
    assert_ne!(
        appended["result"]["isError"].as_bool(),
        Some(true),
        "{appended}"
    );
    let read_list = client.call_tool("read_note", json!({ "path": "_mcp_test/sub/TaskNote.md" }));
    assert_eq!(
        read_list["result"]["structuredContent"]["notes"][0]["content"].as_str(),
        Some("- [x] done\n\nFooter line\n")
    );

    // Non-empty directory deletion is rejected with CONFLICT
    let non_empty_del = client.call_tool("delete_note", json!({ "path": "_mcp_test/sub" }));
    assert_eq!(non_empty_del["result"]["isError"].as_bool(), Some(true));
    assert!(
        non_empty_del["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CONFLICT")
    );

    // Delete file then explicitly delete empty directories one by one
    let del_task = client.call_tool(
        "delete_note",
        json!({ "path": "_mcp_test/sub/TaskNote.md" }),
    );
    assert_ne!(
        del_task["result"]["isError"].as_bool(),
        Some(true),
        "{del_task}"
    );
    assert!(vault.root_path().join("_mcp_test/sub").exists());

    let del_sub = client.call_tool("delete_note", json!({ "path": "_mcp_test/sub" }));
    assert_ne!(
        del_sub["result"]["isError"].as_bool(),
        Some(true),
        "{del_sub}"
    );
    assert!(!vault.root_path().join("_mcp_test/sub").exists());

    let del_top = client.call_tool("delete_note", json!({ "path": "_mcp_test/" }));
    assert_ne!(
        del_top["result"]["isError"].as_bool(),
        Some(true),
        "{del_top}"
    );
    assert!(!vault.root_path().join("_mcp_test").exists());

    // cleanup_empty_parents automatically prunes empty ancestors after file deletion
    let nested_create = client.call_tool(
        "create_note",
        json!({ "path": "_mcp_auto/deep/Temp.md", "content": "hi" }),
    );
    assert_ne!(nested_create["result"]["isError"].as_bool(), Some(true));
    let del_auto = client.call_tool(
        "delete_note",
        json!({ "path": "_mcp_auto/deep/Temp.md", "cleanup_empty_parents": true }),
    );
    assert_ne!(
        del_auto["result"]["isError"].as_bool(),
        Some(true),
        "{del_auto}"
    );
    assert_eq!(
        del_auto["result"]["structuredContent"]["removed_empty_dirs"],
        json!(["_mcp_auto/deep", "_mcp_auto"])
    );
    assert!(!vault.root_path().join("_mcp_auto").exists());

    // Excalidraw update_label targeting by label works on shaped node + text bound together
    let broker_ex = client.call_tool(
        "edit_excalidraw",
        json!({
            "path": "Diagrams/Broker.excalidraw.md",
            "action": "create",
            "title": "Broker",
            "nodes": [
                { "kind": "rectangle", "label": "Broker" },
                { "kind": "rectangle", "label": "Consumer" }
            ],
            "edges": [
                { "from": "Broker", "to": "Consumer", "label": "events" }
            ]
        }),
    );
    assert_ne!(
        broker_ex["result"]["isError"].as_bool(),
        Some(true),
        "{broker_ex}"
    );
    let broker_rename = client.call_tool(
        "edit_excalidraw",
        json!({
            "path": "Diagrams/Broker.excalidraw.md",
            "action": "patch",
            "ops": [
                { "op": "update_label", "target": "Broker", "new_label": "Event Broker" }
            ]
        }),
    );
    assert_ne!(
        broker_rename["result"]["isError"].as_bool(),
        Some(true),
        "{broker_rename}"
    );

    // Missing file error message says "file not found:" rather than "parent directory does not exist"
    let missing_resp = client.call_tool("read_note", json!({ "path": "missing_folder/ghost.md" }));
    assert_eq!(missing_resp["result"]["isError"].as_bool(), Some(true));
    let missing_msg = missing_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        missing_msg.contains("file not found:"),
        "got: {missing_msg}"
    );
    assert!(!missing_msg.contains("parent directory does not exist"));

    let soft_del = client.call_tool("delete_note", json!({ "path": "Inbox/Beta.md" }));
    assert_ne!(
        soft_del["result"]["isError"].as_bool(),
        Some(true),
        "{soft_del}"
    );
    assert_eq!(
        soft_del["result"]["structuredContent"]["permanent"].as_bool(),
        Some(false)
    );
    assert!(vault.root_path().join(".trash/Inbox/Beta.md").exists());

    // manage_trash: list soft-deleted files and restore Inbox/Beta.md -> Restored/BetaCopy.md -> delete again for Merkle check
    let trash_list = client.call_tool("manage_trash", json!({ "action": "list" }));
    assert_ne!(
        trash_list["result"]["isError"].as_bool(),
        Some(true),
        "{trash_list}"
    );
    let entries = trash_list["result"]["structuredContent"]["entries"]
        .as_array()
        .unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["original_rel_path"].as_str() == Some("Inbox/Beta.md")),
        "missing Inbox/Beta.md in trash list: {entries:?}"
    );

    let restored = client.call_tool(
        "manage_trash",
        json!({
            "action": "restore",
            "trash_path": "Inbox/Beta.md",
            "restore_to": "Restored/BetaCopy.md"
        }),
    );
    assert_ne!(
        restored["result"]["isError"].as_bool(),
        Some(true),
        "{restored}"
    );
    assert_eq!(
        restored["result"]["structuredContent"]["restored"]["rel_path"].as_str(),
        Some("Restored/BetaCopy.md")
    );
    assert!(vault.root_path().join("Restored/BetaCopy.md").exists());
    assert!(!vault.root_path().join(".trash/Inbox/Beta.md").exists());

    let re_del = client.call_tool(
        "delete_note",
        json!({ "path": "Restored/BetaCopy.md", "cleanup_empty_parents": true }),
    );
    assert_ne!(re_del["result"]["isError"].as_bool(), Some(true));

    // 9. vault_overview(changes) Merkle diff from initial_hash reflects all changes
    let changes = client.call_tool(
        "vault_overview",
        json!({ "mode": "changes", "since_hash": &initial_hash[..12] }),
    );
    let diff = &changes["result"]["structuredContent"]["changes"];
    assert!(
        diff["deleted_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str() == Some("Notes/TargetNote.md"))
    );
    assert!(
        diff["added_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str() == Some("Archive/RenamedTarget.md"))
    );

    let status = client.shutdown();
    assert!(status.success());
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_mcp_read_only_and_live_adversarial_attacks_are_blocked() {
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("host-secret.txt");
    std::fs::write(&secret, "HOST_SECRET_DO_NOT_READ").unwrap();

    let vault = TestVault::new()
        .write_file("Notes/Safe.md", "# Safe\nContent.\n")
        .write_file(".obsidian/app.json", "{}")
        .write_file(".git/config", "[core]\n");

    unix_fs::symlink(&secret, vault.root_path().join("symlink_note.md")).unwrap();

    let vault_arg = vault.root_path().to_str().unwrap();

    // Part A: --read-only omits write tools and rejects direct tools/call to write tools
    {
        let mut ro_client =
            McpStdioClient::spawn(&["--vault", vault_arg, "--read-only", "--no-cache"]);
        ro_client.initialize();

        let tools_resp = ro_client.list_tools();
        let names: Vec<&str> = tools_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 9);
        assert!(!names.contains(&"create_note"));
        assert!(!names.contains(&"delete_note"));
        assert!(!names.contains(&"manage_workspace"));
        assert!(!names.contains(&"manage_tasks"));
        assert!(!names.contains(&"manage_reminders"));

        let call_create = ro_client.call_tool(
            "create_note",
            json!({ "path": "Notes/New.md", "content": "blocked" }),
        );
        assert!(
            call_create.get("error").is_some()
                || call_create["result"]["isError"].as_bool() == Some(true)
        );
        ro_client.shutdown();
    }

    // Part B: Live adversarial JSON-RPC attacks against read-write server
    let mut rw_client = McpStdioClient::spawn(&["--vault", vault_arg, "--no-cache"]);
    rw_client.initialize();

    let attack_writes = [
        (
            "create_note",
            json!({ "path": ".obsidian/plugins/evil/main.js", "content": "pwn()" }),
        ),
        (
            "create_note",
            json!({ "path": ".oBsIdIaN/app.json", "content": "{}" }),
        ),
        (
            "create_note",
            json!({ "path": ".git/hooks/pre-commit", "content": "#!/bin/sh" }),
        ),
        (
            "create_note",
            json!({ "path": "../outside.md", "content": "escape" }),
        ),
        (
            "create_note",
            json!({ "path": "scripts/evil.sh", "content": "rm -rf /" }),
        ),
        (
            "create_note",
            json!({ "path": "symlink_note.md", "content": "overwrite", "overwrite": true, "expected_hash": "000000000000" }),
        ),
        (
            "edit_note",
            json!({ "path": ".obsidian/app.json", "mode": "append", "content": "x" }),
        ),
        (
            "move_note",
            json!({ "from_path": "Notes/Safe.md", "to_path": ".git/hooks/post-checkout" }),
        ),
        ("delete_note", json!({ "path": ".obsidian/app.json" })),
    ];

    for (tool, args) in attack_writes {
        let resp = rw_client.call_tool(tool, args);
        assert_eq!(
            resp["result"]["isError"].as_bool(),
            Some(true),
            "expected error for {tool}: {resp}"
        );
        let msg = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            msg.contains("POLICY_DENIED"),
            "expected POLICY_DENIED for {tool}, got: {msg}"
        );
        assert!(
            !msg.contains(vault_arg),
            "leaked host vault path in error: {msg}"
        );
    }

    // Oversized payload > 4 MiB rejected cleanly with LIMIT_EXCEEDED
    let huge = "X".repeat(MAX_TEXT_BYTES + 1024);
    let huge_resp = rw_client.call_tool(
        "create_note",
        json!({ "path": "Notes/TooBig.md", "content": huge }),
    );
    assert_eq!(huge_resp["result"]["isError"].as_bool(), Some(true));
    assert!(
        huge_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("LIMIT_EXCEEDED")
    );

    // Outside secret remained completely untouched
    assert_eq!(
        std::fs::read_to_string(&secret).unwrap(),
        "HOST_SECRET_DO_NOT_READ"
    );

    rw_client.shutdown();
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_mcp_folder_move_and_rich_excalidraw_authoring() {
    let no_model_dir = TempDir::new().expect("temp dir");
    let vault = TestVault::new()
        .create_obsidian_config(
            Some(r#"{"newFileLocation":"root","newLinkFormat":"shortest","useMarkdownLinks":false,"trashOption":"local"}"#),
            None,
        )
        .write_file("Docs/Alpha.md", "# Alpha\nCore design linking [[Beta]].\n")
        .write_file("Docs/Sub/Beta.md", "# Beta\nNested leaf.\n")
        .write_file(
            "Index.md",
            "# Vault Index\nLinks [[Docs/Alpha]] and [[Docs/Sub/Beta|Beta Leaf]].\n",
        )
        .write_file(
            "Maps/Overview.canvas",
            r#"{"nodes":[{"id":"n1","type":"file","file":"Docs/Sub/Beta.md","x":0,"y":0,"width":220,"height":100}],"edges":[]}"#,
        );

    let mut client = McpStdioClient::spawn(&[
        "--vault",
        vault.root_path().to_str().unwrap(),
        "--no-cache",
        "--model-dir",
        no_model_dir.path().to_str().unwrap(),
    ]);
    client.initialize();

    // 1. Author rich nested Excalidraw diagram referencing Docs/Alpha + inspect visual
    let ex_create = client.call_tool(
        "edit_excalidraw",
        json!({
            "path": "Diagrams/Stack.excalidraw.md",
            "action": "create",
            "title": "Layered Stack",
            "nodes": [
                {
                    "id": "outer",
                    "kind": "rectangle",
                    "label": "Transport Layer",
                    "background_color": "#f1f5f9",
                    "stroke_style": "solid",
                    "fill_style": "solid",
                    "vertical_align": "top",
                    "font_size": 18.0
                },
                {
                    "id": "inner",
                    "kind": "rectangle",
                    "label": "Alpha Service",
                    "inside": "outer",
                    "link": "[[Docs/Alpha]]",
                    "color": "#2563eb",
                    "background_color": "#dbeafe",
                    "stroke_style": "dashed"
                }
            ],
            "edges": []
        }),
    );
    assert_ne!(
        ex_create["result"]["isError"].as_bool(),
        Some(true),
        "{ex_create:?}"
    );

    let ex_patch = client.call_tool(
        "edit_excalidraw",
        json!({
            "path": "Diagrams/Stack.excalidraw.md",
            "action": "patch",
            "ops": [
                { "op": "move_element", "target": "inner", "x": 140.0, "y": 130.0 },
                { "op": "resize_element", "target": "inner", "width": 240.0, "height": 90.0 },
                { "op": "update_style", "target": "inner", "stroke_style": "dotted", "opacity": 85 }
            ]
        }),
    );
    assert_ne!(
        ex_patch["result"]["isError"].as_bool(),
        Some(true),
        "{ex_patch:?}"
    );

    let vis = client.call_tool(
        "inspect_visual",
        json!({ "path": "Diagrams/Stack.excalidraw.md", "include_image": true }),
    );
    assert_ne!(vis["result"]["isError"].as_bool(), Some(true), "{vis:?}");
    let content_blocks = vis["result"]["content"].as_array().unwrap();
    assert!(content_blocks.iter().any(|b| b["type"] == "image"));

    // 2. Wire Space/Project/Task/Reminder referencing Docs/ folder files
    let sp = client.call_tool(
        "manage_workspace",
        json!({ "action": "create_space", "name": "Architecture" }),
    );
    assert_ne!(sp["result"]["isError"].as_bool(), Some(true));
    let pr = client.call_tool(
        "manage_workspace",
        json!({
            "action": "create_project",
            "space": "architecture",
            "name": "Core Specs",
            "primary_notes": ["Docs/Alpha.md"]
        }),
    );
    assert_ne!(pr["result"]["isError"].as_bool(), Some(true));
    let t = client.call_tool(
        "manage_tasks",
        json!({
            "action": "create_task",
            "title": "Review Beta",
            "space": "architecture",
            "project": "core-specs",
            "note_ref": "Docs/Sub/Beta.md"
        }),
    );
    assert_ne!(t["result"]["isError"].as_bool(), Some(true));
    let task_id = t["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Dry-run folder move Docs -> Knowledge/Core
    let dry = client.call_tool(
        "move_note",
        json!({ "from_path": "Docs", "to_path": "Knowledge/Core", "dry_run": true }),
    );
    assert_ne!(dry["result"]["isError"].as_bool(), Some(true), "{dry:?}");
    assert_eq!(
        dry["result"]["structuredContent"]["is_folder"].as_bool(),
        Some(true)
    );
    let dry_moved = dry["result"]["structuredContent"]["moved_files"]
        .as_array()
        .unwrap();
    assert_eq!(dry_moved.len(), 2);
    assert!(vault.root_path().join("Docs/Alpha.md").exists());

    // 4. Execute live folder move Docs -> Knowledge/Core
    let live = client.call_tool(
        "move_note",
        json!({ "from_path": "Docs", "to_path": "Knowledge/Core" }),
    );
    assert_ne!(live["result"]["isError"].as_bool(), Some(true), "{live:?}");
    assert_eq!(
        live["result"]["structuredContent"]["is_folder"].as_bool(),
        Some(true)
    );
    assert!(!vault.root_path().join("Docs").exists());
    assert!(vault.root_path().join("Knowledge/Core/Alpha.md").is_file());
    assert!(
        vault
            .root_path()
            .join("Knowledge/Core/Sub/Beta.md")
            .is_file()
    );

    // Verify Markdown, Canvas, Excalidraw, and .obsp refs all updated cleanly
    let idx_md = std::fs::read_to_string(vault.root_path().join("Index.md")).unwrap();
    assert!(idx_md.contains("[[Alpha]]") || idx_md.contains("Knowledge/Core/Alpha"));
    let canvas_raw =
        std::fs::read_to_string(vault.root_path().join("Maps/Overview.canvas")).unwrap();
    assert!(
        canvas_raw.contains("Knowledge/Core/Sub/Beta.md"),
        "{canvas_raw}"
    );
    let brief = client.call_tool(
        "workspace_query",
        json!({ "action": "project_brief", "project": "core-specs" }),
    );
    assert_eq!(
        brief["result"]["structuredContent"]["brief"]["project"]["primary_notes"]
            .as_array()
            .unwrap(),
        &[json!("Knowledge/Core/Alpha.md")]
    );
    let task_after = client.call_tool(
        "tasks_and_reminders",
        json!({ "action": "get_task", "task_id": task_id }),
    );
    assert_eq!(
        task_after["result"]["structuredContent"]["task"]["note_ref"].as_str(),
        Some("Knowledge/Core/Sub/Beta.md")
    );

    client.shutdown();
}

#[test]
fn e2e_mcp_write_phase5_batch_daily_and_move_edges() {
    let vault = TestVault::new()
        .create_obsidian_config(
            Some(r#"{"newFileLocation":"root","newLinkFormat":"relative","useMarkdownLinks":true,"trashOption":"local"}"#),
            Some(r#"{"folder":"Daily","format":"YYYY-MM-DD","template":"Templates/Daily.md"}"#),
        )
        .write_file(
            "Templates/Daily.md",
            "---\ntype: daily\n---\n# {{title}}\n\nTemplate Marker For Daily\n",
        )
        .write_file("One.md", "# One\n\nAlpha token\n")
        .write_file("Two.md", "# Two\n\nBeta token\n")
        .write_file("Unmoved.md", "# Unmoved\n\nTarget note\n")
        .write_file(
            "Notes/Source.md",
            "# Source\n\nSelf: [[Notes/Source.md]]\nRel: [Unmoved](../Unmoved.md)\n\n    [[Notes/Source.md]] [Unmoved](../Unmoved.md)\n",
        )
        .write_file("Archive/Dest.md", "# Existing Dest\n\nOriginal dest body\n");

    let no_model_dir = vault.root_path().join("_no_model");
    let mut client = McpStdioClient::spawn(&[
        "--vault",
        vault.root_path().to_str().unwrap(),
        "--no-cache",
        "--model-dir",
        no_model_dir.to_str().unwrap(),
    ]);
    let init = client.initialize();
    assert!(init.get("result").is_some(), "initialize failed: {init:?}");

    // 1. batch_edit_notes: multi-note replace + append
    let r_one = client.call_tool("read_note", json!({ "path": "One.md" }));
    let h_one = r_one["result"]["structuredContent"]["notes"][0]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();
    let r_two = client.call_tool("read_note", json!({ "path": "Two.md" }));
    let h_two = r_two["result"]["structuredContent"]["notes"][0]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    let batch_ok = client.call_tool(
        "batch_edit_notes",
        json!({
            "edits": [
                {
                    "path": "One.md",
                    "mode": "replace",
                    "old_string": "Alpha token",
                    "new_string": "Alpha updated",
                    "expected_hash": h_one
                },
                {
                    "path": "Two.md",
                    "mode": "append",
                    "content": "Appended via batch",
                    "expected_hash": h_two
                }
            ]
        }),
    );
    assert_ne!(
        batch_ok["result"]["isError"].as_bool(),
        Some(true),
        "{batch_ok:?}"
    );
    let batch_sc = &batch_ok["result"]["structuredContent"];
    assert_eq!(batch_sc["succeeded"].as_u64(), Some(2));
    assert_eq!(batch_sc["failed"].as_u64(), Some(0));
    assert!(
        batch_sc["results"][0]["diff"]
            .as_str()
            .unwrap()
            .contains("Alpha updated")
    );
    let h_two_v2 = batch_sc["results"][1]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    // 2. batch_edit_notes with stop_on_error: false continues after CONFLICT
    let batch_continue = client.call_tool(
        "batch_edit_notes",
        json!({
            "stop_on_error": false,
            "edits": [
                {
                    "path": "One.md",
                    "mode": "append",
                    "content": "Should fail conflict",
                    "expected_hash": "deadbeef"
                },
                {
                    "path": "Two.md",
                    "mode": "append",
                    "content": "Continued after conflict",
                    "expected_hash": h_two_v2
                }
            ]
        }),
    );
    let cont_sc = &batch_continue["result"]["structuredContent"];
    assert_eq!(cont_sc["succeeded"].as_u64(), Some(1));
    assert_eq!(cont_sc["failed"].as_u64(), Some(1));
    assert_eq!(cont_sc["results"][0]["ok"].as_bool(), Some(false));
    assert_eq!(
        cont_sc["results"][0]["error_code"].as_str(),
        Some("CONFLICT")
    );
    assert_eq!(cont_sc["results"][1]["ok"].as_bool(), Some(true));
    let h_two_v3 = cont_sc["results"][1]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. batch_edit_notes with stop_on_error: true halts on first failure
    let batch_halt = client.call_tool(
        "batch_edit_notes",
        json!({
            "stop_on_error": true,
            "edits": [
                {
                    "path": "One.md",
                    "mode": "append",
                    "content": "Should fail first",
                    "expected_hash": "deadbeef"
                },
                {
                    "path": "Two.md",
                    "mode": "append",
                    "content": "Should NOT run",
                    "expected_hash": h_two_v3
                }
            ]
        }),
    );
    let halt_sc = &batch_halt["result"]["structuredContent"];
    assert_eq!(halt_sc["succeeded"].as_u64(), Some(0));
    assert_eq!(halt_sc["failed"].as_u64(), Some(1));
    assert_eq!(halt_sc["results"].as_array().unwrap().len(), 1);
    let two_after = client.call_tool("read_note", json!({ "path": "Two.md" }));
    assert!(
        !two_after["result"]["structuredContent"]["notes"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Should NOT run")
    );

    // 4. create_note(daily: true) auto-applies configured daily_notes.template
    let daily_created = client.call_tool(
        "create_note",
        json!({ "daily": true, "date": "2026-04-05" }),
    );
    assert_ne!(
        daily_created["result"]["isError"].as_bool(),
        Some(true),
        "{daily_created:?}"
    );
    assert_eq!(
        daily_created["result"]["structuredContent"]["rel_path"].as_str(),
        Some("Daily/2026-04-05.md")
    );
    let daily_read = client.call_tool("read_note", json!({ "path": "Daily/2026-04-05.md" }));
    assert!(
        daily_read["result"]["structuredContent"]["notes"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Template Marker For Daily")
    );

    // 5. move_note: dest_expected_hash check + self-links + relative links + indented code blocks untouched
    let dest_read = client.call_tool("read_note", json!({ "path": "Archive/Dest.md" }));
    let dest_hash = dest_read["result"]["structuredContent"]["notes"][0]["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    let move_bad_dest = client.call_tool(
        "move_note",
        json!({
            "from_path": "Notes/Source.md",
            "to_path": "Archive/Dest.md",
            "overwrite": true,
            "dest_expected_hash": "wronghash"
        }),
    );
    assert_eq!(
        move_bad_dest["result"]["isError"].as_bool(),
        Some(true),
        "{move_bad_dest:?}"
    );
    assert!(
        move_bad_dest["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CONFLICT"),
        "{move_bad_dest:?}"
    );

    let moved = client.call_tool(
        "move_note",
        json!({
            "from_path": "Notes/Source.md",
            "to_path": "Archive/Dest.md",
            "overwrite": true,
            "dest_expected_hash": dest_hash
        }),
    );
    assert_ne!(
        moved["result"]["isError"].as_bool(),
        Some(true),
        "{moved:?}"
    );

    let dest_after = client.call_tool("read_note", json!({ "path": "Archive/Dest.md" }));
    let dest_body = dest_after["result"]["structuredContent"]["notes"][0]["content"]
        .as_str()
        .unwrap();
    // Self-link updated, indented 4-space code block preserved verbatim
    assert!(
        dest_body.contains("Self: [[Archive/Dest.md]]")
            || dest_body.contains("Self: [Dest](Dest.md)")
            || dest_body.contains("Self: [[Dest]]"),
        "expected self-link rewritten cleanly, got:\n{dest_body}"
    );
    assert!(
        dest_body.contains("    [[Notes/Source.md]] [Unmoved](../Unmoved.md)"),
        "indented 4-space code block link must not be rewritten:\n{dest_body}"
    );

    client.shutdown();
}
