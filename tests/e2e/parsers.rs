use crate::common::TestVault;
use obsidian_mcp::error::ErrorCode;
use obsidian_mcp::parsers::base::{BaseNoteRecord, evaluate_base_view, parse_base};
use obsidian_mcp::parsers::canvas::{
    CanvasNodeType, CanvasOp, apply_canvas_ops, parse_canvas, to_semantic,
};
use obsidian_mcp::parsers::excalidraw::{
    EdgeDirection, ExcalidrawEdgeSpec, ExcalidrawNodeSpec, ExcalidrawPatchOp, create_excalidraw_md,
    parse_excalidraw, patch_excalidraw_md,
};
use obsidian_mcp::parsers::lz_string;
use obsidian_mcp::parsers::markdown::{
    FrontmatterPatch, SectionOp, extract_section_text, mutate_frontmatter, parse_markdown_note,
    patch_markdown_section,
};
use obsidian_mcp::parsers::visual::{
    MAX_VISUAL_LONG_EDGE, rasterize_svg_to_png, read_vault_image_as_png,
    render_excalidraw_scene_to_png, render_excalidraw_with_companions,
};
use obsidian_mcp::security::{PathGate, VaultJail};
use serde_json::{Map, Value, json};

#[test]
fn e2e_markdown_parsing_chunking_mutations_and_yaml_bomb_protection() {
    let md = r##"---
title: System Architecture
tags:
  - "#architecture"
  - Backend/API
aliases:
  - SysArch
related: "[[Design Spec]]"
---
# Overview
Core notes with #inline/tag and #1984 (numeric ignored).
See [[Auth Service#JWT|JWT Docs]] and ![[diagram.excalidraw.md]].
Also [Local Guide](<Guides/Quick Start.md>) and [External](https://example.com#frag).

| Col | Link |
| --- | --- |
| A | [[Table Target\|Alias]] |

```rust
// [[NotALink]] #not-a-tag
let x = 1;
```
<!-- [[HiddenCommentLink]] #hidden-tag -->

## Action Items
- [ ] Harden `VaultJail` ^task1
- [x] Ship Merkle tree
"##;

    let vault = TestVault::new().write_file("Architecture/System.md", md);
    let jail = VaultJail::open(vault.root_path(), PathGate::default(), false, false).unwrap();
    let rd = jail.read_text("Architecture/System.md").unwrap();

    let parsed = parse_markdown_note(&rd.rel_path, &rd.content).unwrap();
    assert_eq!(parsed.title, "System Architecture");
    assert!(parsed.tags.contains(&"architecture".to_string()));
    assert!(parsed.tags.contains(&"backend/api".to_string()));
    assert!(parsed.tags.contains(&"inline/tag".to_string()));
    assert!(
        !parsed
            .tags
            .iter()
            .any(|t| t == "1984" || t == "not-a-tag" || t == "hidden-tag")
    );
    assert_eq!(parsed.aliases, vec!["SysArch"]);
    assert_eq!(parsed.headings.len(), 2);
    assert_eq!(parsed.headings[1].qualified_path, "Overview::Action Items");
    assert_eq!(parsed.blocks.len(), 1);
    assert_eq!(parsed.blocks[0].id, "task1");
    assert_eq!(parsed.tasks.len(), 2);
    assert!(!parsed.tasks[0].completed);
    assert!(parsed.tasks[1].completed);

    let targets: Vec<&str> = parsed.links.iter().map(|l| l.target.as_str()).collect();
    assert!(targets.contains(&"Design Spec"));
    assert!(targets.contains(&"Auth Service"));
    assert!(targets.contains(&"diagram.excalidraw.md"));
    assert!(targets.contains(&"Guides/Quick Start.md"));
    assert!(targets.contains(&"Table Target"));
    assert!(!targets.contains(&"NotALink"));
    assert!(!targets.contains(&"HiddenCommentLink"));
    assert!(!targets.iter().any(|t| t.contains("example.com")));

    // Contextual chunks carry high-signal breadcrumb metadata without boilerplate
    assert!(!parsed.chunks.is_empty());
    assert!(
        parsed.chunks[0]
            .contextual_text
            .contains("System Architecture")
    );
    assert!(!parsed.chunks[0].contextual_text.contains("Note: "));
    assert!(!parsed.chunks[0].contextual_text.contains("Path: "));

    // Section extraction & surgical patching
    let (_, _, sec) =
        extract_section_text(&parsed, &rd.content, "heading", "Overview::Action Items").unwrap();
    assert!(sec.contains("Harden `VaultJail`"));

    let patched = patch_markdown_section(
        &rd.content,
        "heading",
        "Action Items",
        SectionOp::Append,
        "- [ ] Verify E2E parsers",
    )
    .unwrap();
    assert!(patched.contains("Verify E2E parsers"));

    let mut set_map = Map::new();
    set_map.insert("status".into(), Value::String("active".into()));
    let fm_updated = mutate_frontmatter(
        &patched,
        &[
            FrontmatterPatch::Set(set_map),
            FrontmatterPatch::AddTags(vec!["#Verified".into()]),
            FrontmatterPatch::AddAliases(vec!["Architecture Doc".into()]),
        ],
    )
    .unwrap();
    let reparsed = parse_markdown_note("Architecture/System.md", &fm_updated).unwrap();
    assert!(reparsed.tags.contains(&"verified".to_string()));
    assert!(reparsed.aliases.contains(&"Architecture Doc".to_string()));
    assert_eq!(
        reparsed
            .frontmatter
            .as_ref()
            .unwrap()
            .get("status")
            .and_then(|v| v.as_str()),
        Some("active")
    );

    // YAML billion-laughs alias bomb must fail cleanly
    let bomb = "---\na: &a [\"lol\", \"lol\", \"lol\"]\nb: &b [*a, *a, *a]\nc: &c [*b, *b, *b]\n---\n# Boom\n";
    let err = parse_markdown_note("bomb.md", bomb).unwrap_err();
    assert!(matches!(
        err.code,
        ErrorCode::LimitExceeded | ErrorCode::ValidationError
    ));
}

#[test]
fn e2e_excalidraw_semantic_authoring_visual_rendering_and_bomb_guard() {
    // 1. Author a new compressed .excalidraw.md diagram declaratively
    let created = create_excalidraw_md(
        "Auth Flow",
        &[
            ExcalidrawNodeSpec {
                id: Some("gw".into()),
                kind: "rectangle".into(),
                label: "API Gateway".into(),
                frame: Some("Core Auth".into()),
                link: Some("[[Gateway Note]]".into()),
                color: Some("#a5d8ff".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("auth".into()),
                kind: "diamond".into(),
                label: "Auth Service".into(),
                frame: Some("Core Auth".into()),
                link: None,
                color: Some("#ffec99".into()),
                ..Default::default()
            },
        ],
        &[ExcalidrawEdgeSpec {
            from: "gw".into(),
            to: "auth".into(),
            label: Some("JWT".into()),
            bidirectional: Some(false),
        }],
        &["Core Auth".into()],
        Some("## Architecture Notes\nExplains [[Auth Service]] flow."),
        true,
    )
    .unwrap();

    assert!(created.contains("```compressed-json"));
    assert!(created.contains("excalidraw-plugin: parsed"));
    assert!(created.contains("## Text Elements"));

    // 2. Patch the diagram adding a third node + edge outside the frame
    let patched = patch_excalidraw_md(
        &created,
        &[
            ExcalidrawPatchOp::AddNode(ExcalidrawNodeSpec {
                id: Some("db".into()),
                kind: "ellipse".into(),
                label: "Postgres".into(),
                frame: None,
                link: None,
                color: Some("#b2f2bb".into()),
                ..Default::default()
            }),
            ExcalidrawPatchOp::AddEdge(ExcalidrawEdgeSpec {
                from: "auth".into(),
                to: "db".into(),
                label: Some("SQL".into()),
                bidirectional: Some(false),
            }),
        ],
        None,
    )
    .unwrap();

    let vault = TestVault::new()
        .write_file("Diagrams/Auth.excalidraw.md", &patched)
        .write_bytes(
            "Diagrams/sample.svg",
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="2400" height="1200" viewBox="0 0 2400 1200"><rect x="10" y="10" width="500" height="300" fill="#339af0"/></svg>"##,
        );
    let jail = VaultJail::open(vault.root_path(), PathGate::default(), false, false).unwrap();

    let stat = jail.stat("Diagrams/Auth.excalidraw.md", false).unwrap();
    let rd = jail.read_text("Diagrams/Auth.excalidraw.md").unwrap();
    let parsed = parse_excalidraw(&rd.rel_path, &rd.content).unwrap();

    assert!(parsed.compressed);
    assert!(
        parsed
            .back_of_note
            .contains("Explains [[Auth Service]] flow.")
    );
    assert_eq!(parsed.graph.frames.len(), 1);
    assert_eq!(parsed.graph.frames[0].name, "Core Auth");
    assert_eq!(parsed.graph.nodes.len(), 3);
    assert_eq!(parsed.graph.edges.len(), 2);
    assert_eq!(parsed.graph.edges[0].direction, EdgeDirection::Forward);
    assert_eq!(parsed.graph.edges[0].label.as_deref(), Some("JWT"));
    assert!(parsed.graph.vault_links.iter().any(|l| l == "Gateway Note"));
    assert!(parsed.graph.vault_links.iter().any(|l| l == "Auth Service"));
    assert!(parsed.graph.mermaid.contains("flowchart"));
    assert!(!parsed.graph.chunks.is_empty());

    // 3. Tier-3 direct PNG render & frame zoom
    let png_full = render_excalidraw_with_companions(
        &jail,
        "Diagrams/Auth.excalidraw.md",
        stat.mtime_ns,
        &parsed,
        None,
        MAX_VISUAL_LONG_EDGE,
    )
    .unwrap();
    assert_eq!(png_full.source, "excalidraw_scene");
    assert!(png_full.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png_full.width <= MAX_VISUAL_LONG_EDGE && png_full.height <= MAX_VISUAL_LONG_EDGE);

    let png_frame = render_excalidraw_scene_to_png(&parsed, Some("Core Auth"), 800).unwrap();
    assert!(png_frame.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png_frame.width <= 800 && png_frame.height <= 800);

    // 4. Tier-2 companion SVG fallback -> PNG (and read_vault_image_as_png converts SVG to PNG!)
    let svg_rendered =
        read_vault_image_as_png(&jail, "Diagrams/sample.svg", MAX_VISUAL_LONG_EDGE).unwrap();
    assert!(svg_rendered.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(svg_rendered.width, MAX_VISUAL_LONG_EDGE);
    assert_eq!(svg_rendered.height, MAX_VISUAL_LONG_EDGE / 2);

    // Also test rasterize_svg_to_png directly rejects external href without erroring on valid SVG
    let svg_with_ext = br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200"><image href="file:///etc/passwd" width="100" height="100"/></svg>"#;
    let safe_svg = rasterize_svg_to_png(svg_with_ext, 400).unwrap();
    assert!(safe_svg.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // 5. LZ-String decompression bomb guard (repetitive payload > 32 MiB)
    let huge_text = "A".repeat(33 * 1024 * 1024);
    let compressed_bomb = lz_string::compress_to_base64(&huge_text);
    let bomb_err = lz_string::decompress_from_base64(&compressed_bomb).unwrap_err();
    assert_eq!(bomb_err.code, ErrorCode::LimitExceeded);
}

#[test]
fn e2e_canvas_and_bases_parsing_editing_and_querying() {
    let created_canvas = apply_canvas_ops(
        None,
        &[
            CanvasOp::Create,
            CanvasOp::AddNode {
                id: Some("n1".into()),
                kind: CanvasNodeType::File,
                text_or_file_or_url: "Architecture/System.md".into(),
                label: None,
                color: Some("4".into()),
                group: None,
                subpath: None,
                x: None,
                y: None,
                width: None,
                height: None,
            },
            CanvasOp::AddNode {
                id: Some("n2".into()),
                kind: CanvasNodeType::Text,
                text_or_file_or_url: "Cache Layer".into(),
                label: None,
                color: Some("5".into()),
                group: None,
                subpath: None,
                x: None,
                y: None,
                width: None,
                height: None,
            },
            CanvasOp::AddEdge {
                from: "n1".into(),
                to: "n2".into(),
                label: Some("uses".into()),
                from_side: None,
                to_side: None,
            },
        ],
    )
    .unwrap();

    let doc = parse_canvas(&created_canvas).unwrap();
    let sem_compact = to_semantic(&doc, false);
    assert_eq!(sem_compact.nodes.len(), 2);
    assert!(sem_compact.nodes[0].layout.is_none());
    assert_eq!(sem_compact.edges.len(), 1);
    assert_eq!(sem_compact.referenced_files, vec!["Architecture/System.md"]);

    let sem_layout = to_semantic(&doc, true);
    assert!(sem_layout.nodes[0].layout.is_some());

    // Bases (.base) YAML + view query evaluation
    let base_yaml = r#"
filters:
  and:
    - file.hasTag("project")
    - file.inFolder("Work")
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
    let base = parse_base(base_yaml).unwrap();
    let mut fm1 = Map::new();
    fm1.insert("status".into(), json!("active"));
    fm1.insert("priority".into(), json!(2));

    let mut fm2 = Map::new();
    fm2.insert("status".into(), json!("active"));
    fm2.insert("priority".into(), json!(1));

    let mut fm3 = Map::new();
    fm3.insert("status".into(), json!("done"));
    fm3.insert("priority".into(), json!(0));

    let records = vec![
        BaseNoteRecord {
            rel_path: "Work/Beta.md".into(),
            name: "Beta.md".into(),
            basename: "Beta".into(),
            folder: "Work".into(),
            ext: "md".into(),
            size: 100,
            mtime_ns: 10,
            tags: vec!["project".into()],
            links: vec![],
            backlinks: vec![],
            frontmatter: fm1,
        },
        BaseNoteRecord {
            rel_path: "Work/Alpha.md".into(),
            name: "Alpha.md".into(),
            basename: "Alpha".into(),
            folder: "Work".into(),
            ext: "md".into(),
            size: 100,
            mtime_ns: 20,
            tags: vec!["project/sub".into()],
            links: vec![],
            backlinks: vec![],
            frontmatter: fm2,
        },
        BaseNoteRecord {
            rel_path: "Work/Done.md".into(),
            name: "Done.md".into(),
            basename: "Done".into(),
            folder: "Work".into(),
            ext: "md".into(),
            size: 100,
            mtime_ns: 30,
            tags: vec!["project".into()],
            links: vec![],
            backlinks: vec![],
            frontmatter: fm3,
        },
        BaseNoteRecord {
            rel_path: "Personal/Hobby.md".into(),
            name: "Hobby.md".into(),
            basename: "Hobby".into(),
            folder: "Personal".into(),
            ext: "md".into(),
            size: 100,
            mtime_ns: 40,
            tags: vec!["project".into()],
            links: vec![],
            backlinks: vec![],
            frontmatter: Map::new(),
        },
    ];

    let res = evaluate_base_view(&base, Some("Active Projects"), &records, 10, 0).unwrap();
    assert_eq!(res.total_matches, 2);
    assert_eq!(res.rows[0].rel_path, "Work/Alpha.md");
    assert_eq!(res.rows[1].rel_path, "Work/Beta.md");
}

#[test]
fn e2e_excalidraw_nested_layers_styles_and_geometry_patches() {
    let created = create_excalidraw_md(
        "HBONE Encapsulation",
        &[
            ExcalidrawNodeSpec {
                id: Some("l3".into()),
                kind: "rectangle".into(),
                label: "Ethernet / IP / TCP".into(),
                color: Some("#1e293b".into()),
                background_color: Some("#f8fafc".into()),
                stroke_style: Some("solid".into()),
                fill_style: Some("solid".into()),
                vertical_align: Some("top".into()),
                font_size: Some(18.0),
                opacity: Some(100),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("tls".into()),
                kind: "rectangle".into(),
                label: "TLS v1.3 Record Layer".into(),
                inside: Some("l3".into()),
                color: Some("#0284c7".into()),
                background_color: Some("#e0f2fe".into()),
                stroke_style: Some("dashed".into()),
                fill_style: Some("solid".into()),
                vertical_align: Some("top".into()),
                font_size: Some(16.0),
                opacity: Some(95),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("h2_data".into()),
                kind: "rectangle".into(),
                label: "HTTP/2 DATA".into(),
                inside: Some("tls".into()),
                color: Some("#059669".into()),
                background_color: Some("#d1fae5".into()),
                fill_style: Some("hachure".into()),
                text_align: Some("center".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("h2_ack".into()),
                kind: "rectangle".into(),
                label: "HTTP/2 ACK".into(),
                inside: Some("tls".into()),
                right_of: Some("h2_data".into()),
                color: Some("#7c3aed".into()),
                background_color: Some("#ede9fe".into()),
                ..Default::default()
            },
        ],
        &[],
        &[],
        None,
        true,
    )
    .unwrap();

    let patched = patch_excalidraw_md(
        &created,
        &[
            ExcalidrawPatchOp::MoveElement {
                target: "h2_ack".into(),
                x: 420.0,
                y: 190.0,
            },
            ExcalidrawPatchOp::ResizeElement {
                target: "h2_ack".into(),
                width: 220.0,
                height: 90.0,
            },
            ExcalidrawPatchOp::UpdateStyle {
                target: "h2_ack".into(),
                color: Some("#be123c".into()),
                background_color: Some("#ffe4e6".into()),
                stroke_style: Some("dotted".into()),
                fill_style: Some("cross-hatch".into()),
                text_align: Some("left".into()),
                vertical_align: Some("top".into()),
                font_size: Some(15.0),
                opacity: Some(90),
            },
        ],
        None,
    )
    .unwrap();

    let vault = TestVault::new().write_file("Diagrams/HBONE.excalidraw.md", &patched);
    let jail = VaultJail::open(vault.root_path(), PathGate::default(), false, false).unwrap();
    let stat = jail.stat("Diagrams/HBONE.excalidraw.md", false).unwrap();
    let rd = jail.read_text("Diagrams/HBONE.excalidraw.md").unwrap();
    let parsed = parse_excalidraw(&rd.rel_path, &rd.content).unwrap();

    // Z-order check: outer -> middle -> inner
    let shape_ids: Vec<&str> = parsed
        .scene
        .elements
        .iter()
        .filter(|e| e.element_type == "rectangle")
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(shape_ids, vec!["l3", "tls", "h2_data", "h2_ack"]);

    let h2_ack = parsed
        .scene
        .elements
        .iter()
        .find(|e| e.id == "h2_ack")
        .unwrap();
    assert!((h2_ack.x - 420.0).abs() < 0.01);
    assert!((h2_ack.y - 190.0).abs() < 0.01);
    assert!((h2_ack.width - 220.0).abs() < 0.01);
    assert!((h2_ack.height - 90.0).abs() < 0.01);
    assert_eq!(h2_ack.stroke_style, "dotted");
    assert_eq!(h2_ack.fill_style, "cross-hatch");
    assert!((h2_ack.opacity - 90.0).abs() < 0.01);

    let png = render_excalidraw_with_companions(
        &jail,
        "Diagrams/HBONE.excalidraw.md",
        stat.mtime_ns,
        &parsed,
        None,
        1200,
    )
    .unwrap();
    assert!(png.png_bytes.starts_with(&[137, 80, 78, 71]));
}
