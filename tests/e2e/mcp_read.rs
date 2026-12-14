use crate::common::{McpStdioClient, TestVault};
use base64::Engine;
use jiff::ZonedDateTime;
use obsidian_mcp::config::obsidian::{DailyNotesConfig, resolve_daily_note_path};
use obsidian_mcp::parsers::canvas::{CanvasNodeType, CanvasOp, apply_canvas_ops};
use obsidian_mcp::parsers::excalidraw::{
    ExcalidrawEdgeSpec, ExcalidrawNodeSpec, create_excalidraw_md,
};
use serde_json::json;

fn build_read_fixture_vault() -> (TestVault, String) {
    let today_daily = resolve_daily_note_path(
        &DailyNotesConfig {
            folder: "Daily".into(),
            format: "YYYY-MM-DD".into(),
            template: String::new(),
            autorun: false,
        },
        None,
        ZonedDateTime::now().date(),
    )
    .unwrap();

    let excalidraw = create_excalidraw_md(
        "Platform Diagram",
        &[
            ExcalidrawNodeSpec {
                id: Some("api".into()),
                kind: "rectangle".into(),
                label: "API Server".into(),
                frame: Some("Backend".into()),
                link: Some("[[Engineering/Core]]".into()),
                color: None,
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("store".into()),
                kind: "ellipse".into(),
                label: "Vector Store".into(),
                frame: Some("Backend".into()),
                link: None,
                color: None,
                ..Default::default()
            },
        ],
        &[ExcalidrawEdgeSpec {
            from: "api".into(),
            to: "store".into(),
            label: Some("queries".into()),
            bidirectional: Some(false),
        }],
        &["Backend".into()],
        Some("Visual overview referencing [[Engineering/Core]]."),
        true,
    )
    .unwrap();

    let canvas = apply_canvas_ops(
        None,
        &[
            CanvasOp::Create,
            CanvasOp::AddNode {
                id: Some("c1".into()),
                kind: CanvasNodeType::File,
                text_or_file_or_url: "Engineering/Core.md".into(),
                label: None,
                color: None,
                group: None,
                subpath: None,
                x: None,
                y: None,
                width: None,
                height: None,
            },
            CanvasOp::AddNode {
                id: Some("c2".into()),
                kind: CanvasNodeType::Text,
                text_or_file_or_url: "Release Checklist".into(),
                label: None,
                color: None,
                group: None,
                subpath: None,
                x: None,
                y: None,
                width: None,
                height: None,
            },
            CanvasOp::AddEdge {
                from: "c1".into(),
                to: "c2".into(),
                label: Some("tracks".into()),
                from_side: None,
                to_side: None,
            },
        ],
    )
    .unwrap();

    let base_yaml = r#"
filters:
  file.hasTag("project")
views:
  - type: table
    name: Active Projects
    filters: 'status == "active"'
    sort:
      - property: note.priority
        direction: ASC
    order:
      - file.name
      - note.status
      - note.priority
"#;

    let vault = TestVault::new()
        .create_obsidian_config(
            Some(r#"{"newFileLocation":"folder","newFileFolderPath":"Inbox","trashOption":"local"}"#),
            Some(r#"{"folder":"Daily","format":"YYYY-MM-DD"}"#),
        )
        .write_file(
            "Engineering/Core.md",
            "---\ntags:\n  - project\n  - core\nstatus: active\npriority: 1\naliases:\n  - CoreSys\n---\n# Core Engine\nHandles [[Engineering/Search|Search Engine]] and embeds ![[Diagrams/arch.svg]].\n\n## Security\nUses VaultJail with O_NOFOLLOW. ^sec-block\n- [ ] Audit endpoints\n",
        )
        .write_file(
            "Engineering/Search.md",
            "---\ntags:\n  - project\nstatus: active\npriority: 2\n---\n# Search Engine\nUses BM25F, Bloom filters, and [[Engineering/Graph]] with UNIQUE_REGEX_MARKER_777.\n",
        )
        .write_file(
            "Engineering/Graph.md",
            "# Graph\nConnects notes and [[KV Cache]].\n",
        )
        .write_file("Concepts/KV_Cache.md", "# KV Cache\nKey-value attention cache.\n")
        .write_file("Misc/Orphan.md", "# Lonely Note\nNo links here.\n")
        .write_file(&today_daily, "# Daily Note\n- [ ] Review PRs\n")
        .write_file("Diagrams/Platform.excalidraw.md", &excalidraw)
        .write_bytes(
            "Diagrams/arch.svg",
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="400"><rect x="20" y="20" width="200" height="100" fill="#228be6"/></svg>"##,
        )
        .write_file("Boards/Sprint.canvas", &canvas)
        .write_file("Views/Projects.base", base_yaml);

    (vault, today_daily)
}

#[test]
fn e2e_mcp_read_only_stdio_server_tools_resources_prompts_and_visuals() {
    let (vault, today_daily) = build_read_fixture_vault();
    let mut png_bytes = Vec::new();
    image::RgbaImage::new(4, 3)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .expect("encode 4x3 fixture png");
    vault.put_bytes("Diagrams/pixel.png", &png_bytes);
    let vault_arg = vault.root_path().to_str().unwrap();
    let no_model_dir = vault.root_path().join("_no_model");
    let no_model_arg = no_model_dir.to_str().unwrap();

    let mut client = McpStdioClient::spawn(&[
        "--vault",
        vault_arg,
        "--read-only",
        "--no-cache",
        "--model-dir",
        no_model_arg,
    ]);

    // 1. Initialize handshake
    let init = client.initialize();
    let init_res = init.get("result").expect("initialize result");
    assert_eq!(
        init_res["serverInfo"]["name"].as_str(),
        Some("obsidian-mcp")
    );
    assert!(init_res["capabilities"]["tools"].is_object());
    assert!(init_res["capabilities"]["resources"].is_object());
    assert!(init_res["capabilities"]["prompts"].is_object());

    // 2. tools/list: exactly 9 read-only tools, all truthfully annotated with outputSchema
    let tools_resp = client.list_tools();
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    let tool_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(tools.len(), 9, "expected 9 read tools, got {tool_names:?}");
    for expected in [
        "vault_overview",
        "read_note",
        "search_vault",
        "query_graph",
        "inspect_visual",
        "read_canvas",
        "query_base",
        "workspace_query",
        "tasks_and_reminders",
    ] {
        assert!(tool_names.contains(&expected), "missing {expected}");
    }
    for t in tools {
        let ann = &t["annotations"];
        assert_eq!(ann["readOnlyHint"].as_bool(), Some(true));
        assert_eq!(ann["destructiveHint"].as_bool(), Some(false));
        assert_eq!(ann["openWorldHint"].as_bool(), Some(false));
        assert!(
            t["outputSchema"].is_object(),
            "missing outputSchema on {}",
            t["name"]
        );
    }
    for (tool_name, expected_uri) in [
        ("vault_overview", "ui://obsidian-mcp/dashboard"),
        ("tasks_and_reminders", "ui://obsidian-mcp/board"),
        ("query_graph", "ui://obsidian-mcp/graph"),
    ] {
        let tool_obj = tools
            .iter()
            .find(|t| t["name"].as_str() == Some(tool_name))
            .unwrap();
        assert_eq!(
            tool_obj["_meta"]["ui"]["resourceUri"].as_str(),
            Some(expected_uri),
            "missing _meta.ui.resourceUri on {tool_name}: {tool_obj}"
        );
        let eps = tool_obj["_meta"]["com.google.antigravity/ui"]["entrypoints"]
            .as_array()
            .expect("missing Antigravity entrypoints");
        assert!(eps.iter().any(|e| e["type"].as_str() == Some("aux_pane")));
        assert!(eps.iter().any(|e| e["type"].as_str() == Some("global")));

        let empty_launch = client.call_tool(tool_name, json!({}));
        assert_ne!(
            empty_launch["result"]["isError"].as_bool(),
            Some(true),
            "empty entrypoint launch failed for {tool_name}: {empty_launch:?}"
        );
    }

    // 3. vault_overview across modes
    for mode in [
        "stats",
        "tree",
        "recent",
        "tags",
        "properties",
        "vaults",
        "changes",
    ] {
        let resp = client.call_tool("vault_overview", json!({ "mode": mode }));
        let res = &resp["result"];
        assert_ne!(
            res["isError"].as_bool(),
            Some(true),
            "mode {mode} errored: {res}"
        );
        assert!(res["structuredContent"].is_object());
    }

    // 4. read_note: outline, frontmatter, section, lines, batch, daily, include_links
    let outline = client.call_tool(
        "read_note",
        json!({ "path": "Engineering/Core.md", "view": "outline", "include_links": true }),
    );
    let outline_sc = &outline["result"]["structuredContent"];
    assert_eq!(
        outline_sc["notes"][0]["title"].as_str(),
        Some("Core Engine")
    );
    let core_hash = outline_sc["notes"][0]["content_hash"]
        .as_str()
        .expect("content_hash")
        .to_string();
    assert_eq!(core_hash.len(), 12);
    assert!(
        outline_sc["notes"][0]["links"]["outlinks"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    );

    let sec = client.call_tool(
        "read_note",
        json!({
            "path": "Engineering/Core.md",
            "view": "section",
            "target_type": "heading",
            "target": "Core Engine::Security"
        }),
    );
    assert!(
        sec["result"]["structuredContent"]["notes"][0]["content"]
            .as_str()
            .unwrap()
            .contains("O_NOFOLLOW")
    );

    let block = client.call_tool(
        "read_note",
        json!({
            "path": "Engineering/Core.md",
            "view": "section",
            "target_type": "block",
            "target": "sec-block"
        }),
    );
    assert!(
        block["result"]["structuredContent"]["notes"][0]["content"]
            .as_str()
            .unwrap()
            .contains("VaultJail")
    );

    let daily = client.call_tool("read_note", json!({ "daily": true, "view": "full" }));
    assert_eq!(
        daily["result"]["structuredContent"]["notes"][0]["rel_path"].as_str(),
        Some(today_daily.as_str())
    );

    let batch = client.call_tool(
        "read_note",
        json!({ "paths": ["Engineering/Core.md", "Engineering/Search.md"], "view": "frontmatter" }),
    );
    assert_eq!(
        batch["result"]["structuredContent"]["notes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 5. search_vault across modes (bm25, hybrid, exact, regex + semantic error when no model)
    let regex_res = client.call_tool(
        "search_vault",
        json!({ "query": "UNIQUE_REGEX_[A-Z]+_777", "mode": "regex" }),
    );
    let regex_sc = &regex_res["result"]["structuredContent"];
    assert_eq!(
        regex_sc["hits"][0]["rel_path"].as_str(),
        Some("Engineering/Search.md")
    );
    assert!(regex_sc["pruned_by_bloom"].as_u64().unwrap() >= 1);

    let hybrid_res = client.call_tool(
        "search_vault",
        json!({ "query": "BM25F Bloom Engine", "mode": "hybrid", "tags": ["project"], "limit": 1 }),
    );
    assert!(!hybrid_res["result"]["isError"].as_bool().unwrap_or(false));
    let hybrid_sc = &hybrid_res["result"]["structuredContent"];
    let first_hit = &hybrid_sc["hits"][0];
    assert!(
        matches!(
            first_hit["confidence"].as_str(),
            Some("high" | "medium" | "low")
        ),
        "missing confidence: {first_hit}"
    );
    assert!(
        first_hit["signals"].is_object(),
        "missing signals: {first_hit}"
    );

    // Verify opaque cursor roundtrip + filter mismatch rejection in search_vault and vault_overview(tree)
    let search_cursor = hybrid_sc["next_cursor"].as_str().unwrap().to_string();
    assert!(
        search_cursor.starts_with("v1."),
        "expected opaque v1 cursor, got {search_cursor}"
    );
    let page2 = client.call_tool(
        "search_vault",
        json!({ "query": "BM25F Bloom Engine", "mode": "hybrid", "tags": ["project"], "limit": 1, "cursor": search_cursor }),
    );
    assert!(!page2["result"]["isError"].as_bool().unwrap_or(false));
    let mismatch = client.call_tool(
        "search_vault",
        json!({ "query": "different query", "mode": "hybrid", "tags": ["project"], "limit": 1, "cursor": search_cursor }),
    );
    assert_eq!(mismatch["result"]["isError"].as_bool(), Some(true));

    let tree_p1 = client.call_tool("vault_overview", json!({ "mode": "tree", "limit": 2 }));
    let tree_cursor = tree_p1["result"]["structuredContent"]["next_cursor"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(tree_cursor.starts_with("v1."));
    let tree_p2 = client.call_tool(
        "vault_overview",
        json!({ "mode": "tree", "limit": 2, "cursor": tree_cursor }),
    );
    assert!(!tree_p2["result"]["isError"].as_bool().unwrap_or(false));
    let tree_bad = client.call_tool(
        "vault_overview",
        json!({ "mode": "tree", "depth": 4, "limit": 2, "cursor": tree_cursor }),
    );
    assert_eq!(tree_bad["result"]["isError"].as_bool(), Some(true));

    let sem_err = client.call_tool(
        "search_vault",
        json!({ "query": "anything", "mode": "semantic" }),
    );
    assert_eq!(sem_err["result"]["isError"].as_bool(), Some(true));

    // 6. query_graph across all 7 queries
    let bl = client.call_tool(
        "query_graph",
        json!({ "query": "backlinks", "path": "Engineering/Core.md" }),
    );
    assert!(
        bl["result"]["structuredContent"]["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["source_path"].as_str() == Some("Diagrams/Platform.excalidraw.md"))
    );

    let sp = client.call_tool(
        "query_graph",
        json!({
            "query": "shortest_path",
            "path": "Diagrams/Platform.excalidraw.md",
            "to": "Engineering/Graph.md"
        }),
    );
    let path_arr = sp["result"]["structuredContent"]["shortest_path"]
        .as_array()
        .unwrap();
    assert_eq!(path_arr.len(), 4);

    for q in ["outlinks", "neighborhood", "orphans", "hubs", "unresolved"] {
        let r = client.call_tool(
            "query_graph",
            json!({ "query": q, "path": "Engineering/Core.md" }),
        );
        assert_ne!(
            r["result"]["isError"].as_bool(),
            Some(true),
            "query {q} failed"
        );
        if q == "unresolved" {
            let unres = r["result"]["structuredContent"]["unresolved"]
                .as_array()
                .unwrap();
            let kv = unres
                .iter()
                .find(|u| u["target"].as_str() == Some("KV Cache"))
                .expect("expected [[KV Cache]] unresolved link");
            let suggestions = kv["suggestions"].as_array().unwrap();
            assert_eq!(
                suggestions[0]["rel_path"].as_str(),
                Some("Concepts/KV_Cache.md")
            );
            assert_eq!(suggestions[0]["reason"].as_str(), Some("normalized_slug"));
        }
    }

    // 7. inspect_visual: semantic Excalidraw, paired PNG + frame zoom, and SVG->PNG
    let ex_sem = client.call_tool(
        "inspect_visual",
        json!({ "path": "Diagrams/Platform.excalidraw.md", "include_image": false }),
    );
    assert_eq!(
        ex_sem["result"]["structuredContent"]["kind"].as_str(),
        Some("excalidraw")
    );
    assert_eq!(ex_sem["result"]["content"].as_array().unwrap().len(), 1);

    let ex_img = client.call_tool(
        "inspect_visual",
        json!({
            "path": "Diagrams/Platform.excalidraw.md",
            "include_image": true,
            "frame": "Backend",
            "max_px": 900
        }),
    );
    let blocks = ex_img["result"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1]["type"].as_str(), Some("image"));
    assert_eq!(blocks[1]["mimeType"].as_str(), Some("image/png"));
    let decoded_png = base64::engine::general_purpose::STANDARD
        .decode(blocks[1]["data"].as_str().unwrap())
        .unwrap();
    assert!(decoded_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let svg_img = client.call_tool("inspect_visual", json!({ "path": "Diagrams/arch.svg" }));
    let svg_blocks = svg_img["result"]["content"].as_array().unwrap();
    assert_eq!(svg_blocks[1]["mimeType"].as_str(), Some("image/png"));
    assert!(
        svg_img["result"]["structuredContent"]["embedded_by"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str() == Some("Engineering/Core.md"))
    );

    // 8. read_canvas & query_base
    let canvas_res = client.call_tool(
        "read_canvas",
        json!({ "path": "Boards/Sprint.canvas", "include_layout": false }),
    );
    assert_eq!(
        canvas_res["result"]["structuredContent"]["nodes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let base_res = client.call_tool(
        "query_base",
        json!({ "path": "Views/Projects.base", "view": "Active Projects" }),
    );
    assert_eq!(
        base_res["result"]["structuredContent"]["total_matches"].as_u64(),
        Some(2)
    );

    // 9. Resources & Prompts
    let res_list = client.list_resources();
    assert!(
        !res_list["result"]["resources"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let tpl_list = client.list_resource_templates();
    assert!(
        !tpl_list["result"]["resourceTemplates"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let stats_res = client.read_resource("obsidian://stats");
    assert!(
        stats_res["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("note_count")
    );
    let note_res = client.read_resource("obsidian://note/Engineering/Core.md");
    assert!(
        note_res["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Core Engine")
    );
    let bad_res = client.read_resource("obsidian://note/..%2F..%2Fetc%2Fpasswd");
    assert!(
        bad_res.get("error").is_some(),
        "expected traversal resource rejection"
    );

    let prompts = client.list_prompts();
    assert_eq!(prompts["result"]["prompts"].as_array().unwrap().len(), 3);
    let p_get = client.get_prompt("vault_workflow", None);
    assert!(!p_get["result"]["messages"].as_array().unwrap().is_empty());

    // 9b. Phase 5 MCP protocol upgrades: completion/complete, ui:// MCP Apps, logging/setLevel, binary blobs
    let res_comp = client.request(
        "completion/complete",
        json!({
            "ref": { "type": "ref/resource", "uri": "obsidian://note/{+path}" },
            "argument": { "name": "path", "value": "Eng" }
        }),
    );
    let res_vals = res_comp["result"]["completion"]["values"]
        .as_array()
        .expect("completion values for resource path");
    assert!(
        res_vals
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.starts_with("Engineering/"))),
        "expected Engineering/* completions, got {res_vals:?}"
    );

    let prompt_comp = client.request(
        "completion/complete",
        json!({
            "ref": { "type": "ref/prompt", "name": "daily_briefing" },
            "argument": { "name": "days", "value": "7" }
        }),
    );
    let prompt_vals = prompt_comp["result"]["completion"]["values"]
        .as_array()
        .expect("completion values for prompt arg");
    assert_eq!(prompt_vals.len(), 1);
    assert_eq!(prompt_vals[0].as_str(), Some("7"));

    for ui_uri in [
        "ui://obsidian-mcp/dashboard",
        "ui://obsidian-mcp/board",
        "ui://obsidian-mcp/graph",
    ] {
        let ui_res_entry = res_list["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["uri"].as_str() == Some(ui_uri))
            .unwrap();
        assert_eq!(
            ui_res_entry["_meta"]["ui"]["prefersBorder"].as_bool(),
            Some(false),
            "missing _meta.ui.prefersBorder=false on {ui_uri}"
        );

        let ui_res = client.read_resource(ui_uri);
        assert!(
            ui_res.get("error").is_none(),
            "failed reading {ui_uri}: {ui_res:?}"
        );
        let item = &ui_res["result"]["contents"][0];
        assert_eq!(item["mimeType"].as_str(), Some("text/html;profile=mcp-app"));
        assert_eq!(item["_meta"]["ui"]["prefersBorder"].as_bool(), Some(false));
        let html = item["text"].as_str().unwrap_or("");
        assert!(
            html.contains("<html")
                || html.contains("<!DOCTYPE html")
                || html.contains("<!doctype html"),
            "expected HTML document from {ui_uri}, got: {html}"
        );
        assert!(
            html.contains("id=\"initial-data\""),
            "expected embedded initial-data JSON in {ui_uri}"
        );
        assert!(
            html.contains("ui/initialize"),
            "expected SEP-1865 ui/initialize bridge in {ui_uri}"
        );
    }

    let set_lvl = client.request("logging/setLevel", json!({ "level": "warning" }));
    assert!(
        set_lvl.get("error").is_none() && set_lvl.get("result").is_some(),
        "logging/setLevel failed: {set_lvl:?}"
    );

    let bin_res = client.read_resource("obsidian://note/Diagrams/pixel.png");
    assert!(
        bin_res.get("error").is_none(),
        "binary resource read failed: {bin_res:?}"
    );
    let bin_item = &bin_res["result"]["contents"][0];
    assert_eq!(bin_item["mimeType"].as_str(), Some("image/png"));
    let bin_decoded = base64::engine::general_purpose::STANDARD
        .decode(bin_item["blob"].as_str().expect("base64 blob field"))
        .expect("valid base64 blob");
    assert!(bin_decoded.starts_with(b"\x89PNG\r\n\x1a\n"));

    // 9c. query_graph opaque cursor pagination & filter mismatch rejection
    let hub_p1 = client.call_tool("query_graph", json!({ "query": "hubs", "limit": 1 }));
    assert_ne!(hub_p1["result"]["isError"].as_bool(), Some(true));
    let hub_cursor = hub_p1["result"]["structuredContent"]["next_cursor"]
        .as_str()
        .expect("hubs next_cursor")
        .to_string();
    assert!(
        hub_cursor.starts_with("v1."),
        "expected v1 cursor, got {hub_cursor}"
    );
    let hub_p2 = client.call_tool(
        "query_graph",
        json!({ "query": "hubs", "limit": 1, "cursor": hub_cursor }),
    );
    assert_ne!(hub_p2["result"]["isError"].as_bool(), Some(true));
    assert!(
        !hub_p2["result"]["structuredContent"]["hubs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let hub_mismatch = client.call_tool(
        "query_graph",
        json!({ "query": "orphans", "limit": 1, "cursor": hub_cursor }),
    );
    assert_eq!(hub_mismatch["result"]["isError"].as_bool(), Some(true));

    // 9d. inspect_visual(include_image=false) on standalone PNG skips pixel decode/PNG block while returning dimensions
    let png_dims = client.call_tool(
        "inspect_visual",
        json!({ "path": "Diagrams/pixel.png", "include_image": false }),
    );
    assert_ne!(png_dims["result"]["isError"].as_bool(), Some(true));
    assert_eq!(png_dims["result"]["content"].as_array().unwrap().len(), 1);
    let png_sc = &png_dims["result"]["structuredContent"];
    assert_eq!(png_sc["image_included"].as_bool(), Some(false));
    assert_eq!(png_sc["image_width"].as_u64(), Some(4));
    assert_eq!(png_sc["image_height"].as_u64(), Some(3));

    // 9e. Verify read operations never lazily materialize .obsidian-mcp/store.obsp
    assert!(
        !vault.root_path().join(".obsidian-mcp/store.obsp").exists(),
        "read-only MCP session must not create .obsidian-mcp/store.obsp"
    );

    // 10. Adversarial read rejections via MCP tool call
    for bad in [".obsidian/app.json", "../secret.md", ".git/config"] {
        let r = client.call_tool("read_note", json!({ "path": bad }));
        assert_eq!(r["result"]["isError"].as_bool(), Some(true));
        let msg = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("POLICY_DENIED"));
        assert!(!msg.contains(vault_arg));
    }

    let exit_status = client.shutdown();
    assert!(exit_status.success() || exit_status.code() == Some(0));
}
