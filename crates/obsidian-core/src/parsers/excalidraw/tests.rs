    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn lossless_scene_round_trip_preserves_unknown_fields() {
        let json = r##"{
            "type": "excalidraw",
            "version": 2,
            "source": "https://excalidraw.com",
            "customSceneProp": { "nested": 42 },
            "elements": [
                {
                    "id": "rect1",
                    "type": "rectangle",
                    "x": 10,
                    "y": 20,
                    "width": 120,
                    "height": 60,
                    "customData": { "tag": "service" },
                    "seed": 123,
                    "version": 3,
                    "versionNonce": 456,
                    "isDeleted": false
                }
            ],
            "appState": { "gridSize": 20 },
            "files": {}
        }"##;

        let parsed = parse_excalidraw("diagrams/arch.excalidraw", json).unwrap();
        assert!(!parsed.is_markdown_wrapper);
        assert!(!parsed.compressed);
        assert_eq!(
            parsed.scene.extra.get("customSceneProp"),
            Some(&serde_json::json!({ "nested": 42 }))
        );
        assert_eq!(
            parsed.scene.elements[0].extra.get("customData"),
            Some(&serde_json::json!({ "tag": "service" }))
        );

        let reserialized = serde_json::to_string(&parsed.scene).unwrap();
        let reparsed: ExcalidrawScene = serde_json::from_str(&reserialized).unwrap();
        assert_eq!(reparsed, parsed.scene);
    }

    #[test]
    fn parses_compressed_md_with_comments_around_excalidraw_data_and_drawing() {
        let scene_json = serde_json::json!({
            "type": "excalidraw",
            "version": 2,
            "source": "obsidian",
            "elements": [
                {
                    "id": "frm1",
                    "type": "frame",
                    "x": 0.0,
                    "y": 0.0,
                    "width": 500.0,
                    "height": 300.0,
                    "name": "Auth"
                },
                {
                    "id": "gw",
                    "type": "rectangle",
                    "x": 40.0,
                    "y": 60.0,
                    "width": 140.0,
                    "height": 60.0,
                    "frameId": "frm1",
                    "boundElements": [{ "id": "gw_txt", "type": "text" }, { "id": "arr1", "type": "arrow" }]
                },
                {
                    "id": "gw_txt",
                    "type": "text",
                    "x": 60.0,
                    "y": 80.0,
                    "width": 100.0,
                    "height": 20.0,
                    "text": "API Gateway",
                    "containerId": "gw",
                    "frameId": "frm1"
                },
                {
                    "id": "auth",
                    "type": "rectangle",
                    "x": 280.0,
                    "y": 60.0,
                    "width": 160.0,
                    "height": 60.0,
                    "frameId": "frm1",
                    "link": "[[Auth Service Note]]",
                    "boundElements": [{ "id": "arr1", "type": "arrow" }]
                },
                {
                    "id": "auth_unbound_txt",
                    "type": "text",
                    "x": 300.0,
                    "y": 75.0,
                    "width": 120.0,
                    "height": 25.0,
                    "text": "Auth Service",
                    "frameId": "frm1"
                },
                {
                    "id": "arr1",
                    "type": "arrow",
                    "x": 180.0,
                    "y": 90.0,
                    "width": 100.0,
                    "height": 0.0,
                    "points": [[0.0, 0.0], [100.0, 0.0]],
                    "startBinding": { "elementId": "gw", "focus": 0.0, "gap": 1.0 },
                    "endBinding": { "elementId": "auth", "focus": 0.0, "gap": 1.0 },
                    "endArrowhead": "arrow"
                },
                {
                    "id": "arr1_lbl",
                    "type": "text",
                    "x": 215.0,
                    "y": 78.0,
                    "width": 30.0,
                    "height": 20.0,
                    "text": "JWT"
                },
                {
                    "id": "deleted_node",
                    "type": "rectangle",
                    "x": 0.0,
                    "y": 0.0,
                    "width": 100.0,
                    "height": 50.0,
                    "isDeleted": true
                }
            ],
            "appState": {},
            "files": {}
        })
        .to_string();

        let compressed = lz_string::wrap_256(&lz_string::compress_to_base64(&scene_json));
        let md = format!(
            "---\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n---\n\
            ==⚠  Switch to EXCALIDRAW VIEW in the MORE OPTIONS menu of this document. ⚠== You can decompress Drawing data\n\n\
            See [[System Overview]] for context.\n\n\
            %%\n\
            # Excalidraw Data\n\
            ## Text Elements\n\
            API Gateway ^gw_txt\n\n\
            ## Element Links\n\
            auth: [[Auth Service Note]]\n\n\
            ## Embedded Files\n\
            f1: [[diagram.png]]\n\n\
            ## Drawing\n\
            ```compressed-json\n\
            {compressed}\n\
            ```\n\
            %%\n"
        );

        let parsed = parse_excalidraw("arch.excalidraw.md", &md).unwrap();
        assert!(parsed.is_markdown_wrapper);
        assert!(parsed.compressed);
        assert_eq!(parsed.back_of_note, "See [[System Overview]] for context.");
        assert_eq!(
            parsed.embedded_files.get("f1").map(String::as_str),
            Some("[[diagram.png]]")
        );
        assert_eq!(parsed.graph.frames.len(), 1);
        assert_eq!(parsed.graph.frames[0].name, "Auth");
        // deleted_node must be excluded
        assert_eq!(parsed.graph.nodes.len(), 2);

        let gw = parsed.graph.nodes.iter().find(|n| n.id == "gw").unwrap();
        assert_eq!(gw.label, "API Gateway");
        assert!(!gw.label_inferred);

        let auth = parsed.graph.nodes.iter().find(|n| n.id == "auth").unwrap();
        assert_eq!(auth.label, "Auth Service");
        assert!(auth.label_inferred);

        assert_eq!(parsed.graph.edges.len(), 1);
        let edge = &parsed.graph.edges[0];
        assert_eq!(edge.from, "gw");
        assert_eq!(edge.to, "auth");
        assert_eq!(edge.direction, EdgeDirection::Forward);
        assert_eq!(edge.label.as_deref(), Some("JWT"));

        assert!(
            parsed
                .graph
                .vault_links
                .contains(&"System Overview".to_string())
        );
        assert!(
            parsed
                .graph
                .vault_links
                .contains(&"Auth Service Note".to_string())
        );
        assert!(
            parsed
                .graph
                .vault_links
                .contains(&"diagram.png".to_string())
        );

        assert!(parsed.graph.mermaid.contains("flowchart TD"));
        assert!(parsed.graph.mermaid.contains("subgraph"));

        let auth_chunk = parsed
            .graph
            .chunks
            .iter()
            .find(|c| c.title == "Frame: Auth")
            .unwrap();
        assert!(
            auth_chunk
                .text
                .contains("[API Gateway] --(JWT)--> [Auth Service]")
        );
        assert!(
            parsed
                .graph
                .chunks
                .iter()
                .any(|c| c.title == "Back of Note")
        );
    }

    #[test]
    fn spatial_snap_and_arrow_directions() {
        let scene_json = serde_json::json!({
            "type": "excalidraw",
            "version": 2,
            "elements": [
                { "id": "a", "type": "rectangle", "x": 0.0, "y": 0.0, "width": 100.0, "height": 60.0 },
                { "id": "b", "type": "ellipse", "x": 200.0, "y": 0.0, "width": 100.0, "height": 60.0 },
                { "id": "c", "type": "diamond", "x": 400.0, "y": 0.0, "width": 100.0, "height": 60.0 },
                {
                    "id": "e_back",
                    "type": "arrow",
                    "x": 110.0,
                    "y": 30.0,
                    "points": [[0.0, 0.0], [80.0, 0.0]],
                    "startArrowhead": "arrow",
                    "endArrowhead": null
                },
                {
                    "id": "e_bidi",
                    "type": "arrow",
                    "x": 310.0,
                    "y": 30.0,
                    "points": [[0.0, 0.0], [80.0, 0.0]],
                    "startArrowhead": "arrow",
                    "endArrowhead": "triangle"
                }
            ]
        })
        .to_string();

        let parsed = parse_excalidraw("snap.excalidraw", &scene_json).unwrap();
        assert_eq!(parsed.graph.edges.len(), 2);
        let back = parsed
            .graph
            .edges
            .iter()
            .find(|e| e.id == "e_back")
            .unwrap();
        assert_eq!(back.from, "a");
        assert_eq!(back.to, "b");
        assert_eq!(back.direction, EdgeDirection::Backward);
        assert!(back.inferred);

        let bidi = parsed
            .graph
            .edges
            .iter()
            .find(|e| e.id == "e_bidi")
            .unwrap();
        assert_eq!(bidi.from, "b");
        assert_eq!(bidi.to, "c");
        assert_eq!(bidi.direction, EdgeDirection::Bidirectional);
        assert!(bidi.inferred);
    }

    #[test]
    fn create_and_patch_excalidraw_md_round_trip() {
        let frames = vec!["Backend".to_string()];
        let nodes = vec![
            ExcalidrawNodeSpec {
                id: Some("api".to_string()),
                kind: "rectangle".to_string(),
                label: "API".to_string(),
                frame: Some("Backend".to_string()),
                link: Some("[[API Docs]]".to_string()),
                color: Some("#2563eb".to_string()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("db".to_string()),
                kind: "ellipse".to_string(),
                label: "Postgres".to_string(),
                frame: Some("Backend".to_string()),
                ..Default::default()
            },
        ];
        let edges = vec![ExcalidrawEdgeSpec {
            from: "api".to_string(),
            to: "db".to_string(),
            label: Some("SQL".to_string()),
            bidirectional: Some(false),
        }];

        let created = create_excalidraw_md(
            "Architecture",
            &nodes,
            &edges,
            &frames,
            Some("Initial notes"),
            true,
        )
        .unwrap();

        assert!(created.contains("excalidraw-plugin: parsed"));
        assert!(created.contains("tags: [excalidraw]"));
        assert!(created.contains("```compressed-json"));
        assert!(created.contains("## Text Elements"));
        assert!(created.contains("API ^"));
        assert!(created.contains("api: [[API Docs]]"));

        let parsed = parse_excalidraw("arch.excalidraw.md", &created).unwrap();
        assert_eq!(parsed.graph.nodes.len(), 2);
        assert_eq!(parsed.graph.edges.len(), 1);
        assert_eq!(parsed.graph.edges[0].label.as_deref(), Some("SQL"));
        assert_eq!(parsed.back_of_note, "Initial notes");

        // Verify indices are strictly ordered
        let indices: Vec<&str> = parsed
            .scene
            .elements
            .iter()
            .filter_map(|e| e.index.as_deref())
            .collect();
        for w in indices.windows(2) {
            assert!(w[0] < w[1], "indices not sorted: {} >= {}", w[0], w[1]);
        }

        // Now patch: add frame, add node, update label, add edge, delete db
        let ops = vec![
            ExcalidrawPatchOp::AddFrame {
                name: "Cache".to_string(),
            },
            ExcalidrawPatchOp::AddNode(ExcalidrawNodeSpec {
                id: Some("redis".to_string()),
                kind: "rectangle".to_string(),
                label: "Redis".to_string(),
                frame: Some("Cache".to_string()),
                link: Some("[[Redis Guide]]".to_string()),
                ..Default::default()
            }),
            ExcalidrawPatchOp::UpdateLabel {
                target: "api".to_string(),
                new_label: "API Gateway".to_string(),
            },
            ExcalidrawPatchOp::AddEdge(ExcalidrawEdgeSpec {
                from: "api".to_string(),
                to: "redis".to_string(),
                label: Some("cache".to_string()),
                bidirectional: Some(true),
            }),
            ExcalidrawPatchOp::DeleteElement {
                target: "db".to_string(),
            },
        ];

        let patched = patch_excalidraw_md(&created, &ops, Some("Updated notes")).unwrap();
        let reparsed = parse_excalidraw("arch.excalidraw.md", &patched).unwrap();

        assert!(reparsed.compressed);
        assert_eq!(reparsed.back_of_note, "Updated notes");
        assert_eq!(reparsed.graph.frames.len(), 2);
        assert_eq!(reparsed.graph.nodes.len(), 2); // api + redis (db soft-deleted)

        let api_node = reparsed.graph.nodes.iter().find(|n| n.id == "api").unwrap();
        assert_eq!(api_node.label, "API Gateway");
        assert_eq!(reparsed.graph.edges.len(), 1);
        assert_eq!(reparsed.graph.edges[0].from, "api");
        assert_eq!(reparsed.graph.edges[0].to, "redis");
        assert_eq!(
            reparsed.graph.edges[0].direction,
            EdgeDirection::Bidirectional
        );
        assert!(patched.contains("API Gateway ^"));
        assert!(patched.contains("redis: [[Redis Guide]]"));

        // Deleting missing node yields NotFound
        let err = patch_excalidraw_md(
            &patched,
            &[ExcalidrawPatchOp::DeleteElement {
                target: "nonexistent".to_string(),
            }],
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn parses_uncompressed_md_with_comments_only_around_drawing_and_unframed_groups() {
        let md = r##"---
excalidraw-plugin: parsed
tags: [excalidraw]
---
User notes before data.

## Excalidraw Data
## Text Elements
Note A ^txt_standalone

# Drawing
%%
```json
{
  "type": "excalidraw",
  "version": 2,
  "elements": [
    { "id": "n1", "type": "rectangle", "x": 10, "y": 10, "width": 100, "height": 50, "groupIds": ["g1"] },
    { "id": "n2", "type": "rectangle", "x": 200, "y": 10, "width": 100, "height": 50, "groupIds": ["g1"] },
    { "id": "txt_standalone", "type": "text", "x": 500, "y": 500, "width": 80, "height": 20, "text": "Floating note [[TargetNote]]" }
  ]
}
```
%%
"##;
        let parsed = parse_excalidraw("uncomp.excalidraw.md", md).unwrap();
        assert!(!parsed.compressed);
        assert_eq!(parsed.back_of_note, "User notes before data.");
        assert_eq!(parsed.graph.nodes.len(), 2);
        assert_eq!(parsed.graph.standalone_text.len(), 1);
        assert!(parsed.graph.vault_links.contains(&"TargetNote".to_string()));
        assert!(
            parsed
                .graph
                .chunks
                .iter()
                .any(|c| c.title.starts_with("Component:"))
        );
        assert!(parsed.graph.chunks.iter().any(|c| c.title == "Annotations"));

        // Patching uncompressed preserves uncompressed mode and can add label to unlabeled shape
        let patched = patch_excalidraw_md(
            md,
            &[ExcalidrawPatchOp::UpdateLabel {
                target: "n1".to_string(),
                new_label: "Worker".to_string(),
            }],
            None,
        )
        .unwrap();
        assert!(patched.contains("```json"));
        assert!(!patched.contains("```compressed-json"));
        let reparsed = parse_excalidraw("uncomp.excalidraw.md", &patched).unwrap();
        let n1 = reparsed.graph.nodes.iter().find(|n| n.id == "n1").unwrap();
        assert_eq!(n1.label, "Worker");
        assert!(!n1.label_inferred);
    }

    #[test]
    fn patch_target_by_label_handles_bound_shape_without_ambiguity_and_avoids_frame_borders() {
        let created = create_excalidraw_md(
            "Messaging",
            &[
                ExcalidrawNodeSpec {
                    id: None,
                    kind: "rectangle".into(),
                    label: "Broker".into(),
                    frame: Some("Ingress".into()),
                    ..Default::default()
                },
                ExcalidrawNodeSpec {
                    id: None,
                    kind: "rectangle".into(),
                    label: "Worker".into(),
                    frame: Some("Compute".into()),
                    ..Default::default()
                },
            ],
            &[ExcalidrawEdgeSpec {
                from: "Broker".into(),
                to: "Worker".into(),
                label: Some("dispatches jobs".into()),
                bidirectional: Some(false),
            }],
            &["Ingress".into(), "Compute".into()],
            None,
            false,
        )
        .unwrap();

        // Check cross-frame arrow label does not overlap either frame border
        let parsed = parse_excalidraw("msg.excalidraw.md", &created).unwrap();
        let frame_rects: Vec<(f64, f64, f64, f64)> = parsed
            .scene
            .elements
            .iter()
            .filter(|e| e.element_type == "frame")
            .map(|e| (e.x, e.y, e.width, e.height))
            .collect();
        let arrow_txt = parsed
            .scene
            .elements
            .iter()
            .find(|e| e.element_type == "text" && e.text.as_deref() == Some("dispatches jobs"))
            .unwrap();
        assert!(
            !frame_rects.iter().any(|&fr| rect_borders_intersect_box(
                fr,
                arrow_txt.x,
                arrow_txt.y,
                arrow_txt.width,
                arrow_txt.height,
                2.0
            )),
            "arrow label overlapped a frame border"
        );

        // Targeting "Broker" by label for UpdateLabel and DeleteElement must NOT report Ambiguous
        let renamed = patch_excalidraw_md(
            &created,
            &[ExcalidrawPatchOp::UpdateLabel {
                target: "Broker".into(),
                new_label: "Message Broker".into(),
            }],
            None,
        )
        .unwrap();
        let reparsed = parse_excalidraw("msg.excalidraw.md", &renamed).unwrap();
        assert!(
            reparsed
                .graph
                .nodes
                .iter()
                .any(|n| n.label == "Message Broker")
        );

        let deleted = patch_excalidraw_md(
            &renamed,
            &[ExcalidrawPatchOp::DeleteElement {
                target: "Message Broker".into(),
            }],
            None,
        )
        .unwrap();
        let after_del = parse_excalidraw("msg.excalidraw.md", &deleted).unwrap();
        assert_eq!(after_del.graph.nodes.len(), 1);
        assert_eq!(after_del.graph.nodes[0].label, "Worker");

        // Two distinct shapes sharing the same label still return Ambiguous
        let dup = create_excalidraw_md(
            "Dup",
            &[
                ExcalidrawNodeSpec {
                    id: Some("a".into()),
                    kind: "rectangle".into(),
                    label: "Relay".into(),
                    ..Default::default()
                },
                ExcalidrawNodeSpec {
                    id: Some("b".into()),
                    kind: "rectangle".into(),
                    label: "Relay".into(),
                    ..Default::default()
                },
            ],
            &[],
            &[],
            None,
            false,
        )
        .unwrap();
        let err = patch_excalidraw_md(
            &dup,
            &[ExcalidrawPatchOp::UpdateLabel {
                target: "Relay".into(),
                new_label: "Gateway".into(),
            }],
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::AmbiguousTarget);
    }

    #[test]
    fn three_layer_nested_diagram_with_styles_zorder_and_render() {
        // Deliberately list grandchildren before parents to verify Z-order pre-order emission.
        let nodes = vec![
            ExcalidrawNodeSpec {
                id: Some("http".into()),
                kind: "rectangle".into(),
                label: "HTTP/2 DATA".into(),
                inside: Some("tls".into()),
                color: Some("#047857".into()),
                background_color: Some("#d1fae5".into()),
                stroke_style: Some("solid".into()),
                fill_style: Some("solid".into()),
                font_size: Some(15.0),
                opacity: Some(95),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("ack".into()),
                kind: "rectangle".into(),
                label: "HTTP/2 ACK".into(),
                inside: Some("tls".into()),
                right_of: Some("http".into()),
                color: Some("#7c3aed".into()),
                background_color: Some("#ede9fe".into()),
                stroke_style: Some("dotted".into()),
                fill_style: Some("cross-hatch".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("tls".into()),
                kind: "rectangle".into(),
                label: "TLS v1.3".into(),
                inside: Some("eth".into()),
                color: Some("#1d4ed8".into()),
                background_color: Some("#dbeafe".into()),
                stroke_style: Some("dashed".into()),
                fill_style: Some("hachure".into()),
                text_align: Some("left".into()),
                opacity: Some(85),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("eth".into()),
                kind: "rectangle".into(),
                label: "Ethernet / IP / TCP".into(),
                frame: Some("Packet".into()),
                color: Some("#1e293b".into()),
                background_color: Some("#f1f5f9".into()),
                stroke_style: Some("solid".into()),
                fill_style: Some("solid".into()),
                ..Default::default()
            },
        ];

        let md =
            create_excalidraw_md("Packet Encapsulation", &nodes, &[], &[], None, false).unwrap();
        let parsed = parse_excalidraw("packet.excalidraw.md", &md).unwrap();
        assert_eq!(parsed.graph.nodes.len(), 4);
        assert_eq!(parsed.graph.frames.len(), 1);

        let pos_of = |id: &str| {
            parsed
                .scene
                .elements
                .iter()
                .position(|e| e.id == id)
                .unwrap()
        };
        let get_el = |id: &str| parsed.scene.elements.iter().find(|e| e.id == id).unwrap();
        let get_text_for = |id: &str| {
            parsed
                .scene
                .elements
                .iter()
                .find(|e| e.element_type == "text" && e.container_id.as_deref() == Some(id))
                .unwrap()
        };

        // Z-order invariant: frame -> eth -> tls -> http / ack
        let frm_pos = parsed
            .scene
            .elements
            .iter()
            .position(|e| e.element_type == "frame")
            .unwrap();
        assert!(frm_pos < pos_of("eth"));
        assert!(pos_of("eth") < pos_of("tls"));
        assert!(pos_of("tls") < pos_of("http"));
        assert!(pos_of("tls") < pos_of("ack"));

        let eth = get_el("eth");
        let tls = get_el("tls");
        let http = get_el("http");
        let ack = get_el("ack");

        // Verify containment & padding
        assert!(tls.x >= eth.x + 32.0 - 0.1);
        assert!(tls.y >= eth.y + 48.0 - 0.1);
        assert!(eth.x + eth.width >= tls.x + tls.width + 32.0 - 0.1);
        assert!(eth.y + eth.height >= tls.y + tls.height + 28.0 - 0.1);

        assert!(http.x >= tls.x + 32.0 - 0.1);
        assert!(http.y >= tls.y + 48.0 - 0.1);
        assert!(tls.x + tls.width >= ack.x + ack.width + 32.0 - 0.1);
        assert!(tls.y + tls.height >= ack.y + ack.height + 28.0 - 0.1);

        // Sibling right_of spacing = 36.0
        assert!((ack.x - (http.x + http.width + 36.0)).abs() < 1e-6);
        assert!((ack.y - http.y).abs() < 1e-6);

        // Parent labels default to vertical_align = "top" and never collide with child boxes
        let eth_txt = get_text_for("eth");
        let tls_txt = get_text_for("tls");
        let http_txt = get_text_for("http");
        assert_eq!(eth_txt.vertical_align.as_deref(), Some("top"));
        assert_eq!(tls_txt.vertical_align.as_deref(), Some("top"));
        assert_eq!(tls_txt.text_align.as_deref(), Some("left"));
        assert_eq!(http_txt.vertical_align.as_deref(), Some("middle"));
        assert!(eth_txt.y + eth_txt.height < tls.y);
        assert!(tls_txt.y + tls_txt.height < http.y);

        // Styles preserved
        assert_eq!(tls.background_color, "#dbeafe");
        assert_eq!(tls.stroke_style, "dashed");
        assert_eq!(tls.fill_style, "hachure");
        assert_eq!(tls.opacity, 85.0);
        assert_eq!(ack.stroke_style, "dotted");
        assert_eq!(ack.fill_style, "cross-hatch");
        assert_eq!(http_txt.font_size, Some(15.0));

        // Render via visual SVG -> PNG pipeline
        let png =
            crate::parsers::visual::render_excalidraw_scene_to_png(&parsed, None, 1024).unwrap();
        assert_eq!(&png.png_bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn relative_layout_and_validation_errors() {
        let md = create_excalidraw_md(
            "Explicit & Relative",
            &[
                ExcalidrawNodeSpec {
                    id: Some("a".into()),
                    kind: "rectangle".into(),
                    label: "Anchor".into(),
                    x: Some(50.0),
                    y: Some(80.0),
                    width: Some(200.0),
                    height: Some(90.0),
                    ..Default::default()
                },
                ExcalidrawNodeSpec {
                    id: Some("b".into()),
                    kind: "rectangle".into(),
                    label: "Right".into(),
                    right_of: Some("Anchor".into()),
                    ..Default::default()
                },
                ExcalidrawNodeSpec {
                    id: Some("c".into()),
                    kind: "rectangle".into(),
                    label: "Below".into(),
                    below: Some("a".into()),
                    ..Default::default()
                },
            ],
            &[],
            &[],
            None,
            false,
        )
        .unwrap();
        let parsed = parse_excalidraw("rel.excalidraw.md", &md).unwrap();
        let el = |id: &str| parsed.scene.elements.iter().find(|e| e.id == id).unwrap();
        assert_eq!(
            (el("a").x, el("a").y, el("a").width, el("a").height),
            (50.0, 80.0, 200.0, 90.0)
        );
        assert!((el("b").x - (50.0 + 200.0 + 36.0)).abs() < 1e-6);
        assert!((el("b").y - 80.0).abs() < 1e-6);
        assert!((el("c").x - 50.0).abs() < 1e-6);
        assert!((el("c").y - (80.0 + 90.0 + 36.0)).abs() < 1e-6);

        // Validation checks
        let invalid_cases = vec![
            ExcalidrawNodeSpec {
                label: "BadX".into(),
                x: Some(f64::NAN),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadW".into(),
                width: Some(0.0),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadH".into(),
                height: Some(-10.0),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadFont".into(),
                font_size: Some(-1.0),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadOpacity".into(),
                opacity: Some(101),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadStroke".into(),
                stroke_style: Some("wavy".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadFill".into(),
                fill_style: Some("gradient".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadAlign".into(),
                text_align: Some("justify".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "BadVAlign".into(),
                vertical_align: Some("baseline".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                id: Some("self_ref".into()),
                label: "Self".into(),
                inside: Some("self_ref".into()),
                ..Default::default()
            },
            ExcalidrawNodeSpec {
                label: "Missing".into(),
                below: Some("does_not_exist".into()),
                ..Default::default()
            },
        ];
        for bad in invalid_cases {
            let err = create_excalidraw_md("Invalid", &[bad], &[], &[], None, false).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationError);
        }

        // Cycle in `inside`
        let cycle_err = create_excalidraw_md(
            "Cycle",
            &[
                ExcalidrawNodeSpec {
                    id: Some("n1".into()),
                    label: "N1".into(),
                    inside: Some("n2".into()),
                    ..Default::default()
                },
                ExcalidrawNodeSpec {
                    id: Some("n2".into()),
                    label: "N2".into(),
                    inside: Some("n1".into()),
                    ..Default::default()
                },
            ],
            &[],
            &[],
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(cycle_err.code, ErrorCode::ValidationError);
    }

    #[test]
    fn patch_move_resize_update_style_and_nested_add() {
        let base = create_excalidraw_md(
            "Patch Phase 3",
            &[ExcalidrawNodeSpec {
                id: Some("box1".into()),
                kind: "rectangle".into(),
                label: "Service".into(),
                x: Some(100.0),
                y: Some(100.0),
                width: Some(180.0),
                height: Some(80.0),
                ..Default::default()
            }],
            &[],
            &[],
            None,
            false,
        )
        .unwrap();

        let p0 = parse_excalidraw("p.excalidraw.md", &base).unwrap();
        let box_v0 = p0
            .scene
            .elements
            .iter()
            .find(|e| e.id == "box1")
            .unwrap()
            .version;
        let txt_before = p0
            .scene
            .elements
            .iter()
            .find(|e| e.container_id.as_deref() == Some("box1"))
            .unwrap()
            .clone();

        // 1. MoveElement shifts both shape and bound text by (dx, dy)
        let moved = patch_excalidraw_md(
            &base,
            &[ExcalidrawPatchOp::MoveElement {
                target: "Service".into(),
                x: 220.0,
                y: 160.0,
            }],
            None,
        )
        .unwrap();
        let p1 = parse_excalidraw("p.excalidraw.md", &moved).unwrap();
        let box1 = p1.scene.elements.iter().find(|e| e.id == "box1").unwrap();
        let txt1 = p1
            .scene
            .elements
            .iter()
            .find(|e| e.container_id.as_deref() == Some("box1"))
            .unwrap();
        assert_eq!((box1.x, box1.y), (220.0, 160.0));
        assert!((txt1.x - (txt_before.x + 120.0)).abs() < 1e-6);
        assert!((txt1.y - (txt_before.y + 60.0)).abs() < 1e-6);
        assert!(box1.version > box_v0);

        // 2. UpdateStyle + ResizeElement keeping top alignment synchronized
        let styled_resized = patch_excalidraw_md(
            &moved,
            &[
                ExcalidrawPatchOp::UpdateStyle {
                    target: "box1".into(),
                    color: Some("#dc2626".into()),
                    background_color: Some("#fee2e2".into()),
                    stroke_style: Some("dashed".into()),
                    fill_style: Some("hachure".into()),
                    text_align: Some("left".into()),
                    vertical_align: Some("top".into()),
                    font_size: Some(20.0),
                    opacity: Some(80),
                },
                ExcalidrawPatchOp::ResizeElement {
                    target: "box1".into(),
                    width: 360.0,
                    height: 240.0,
                },
            ],
            None,
        )
        .unwrap();
        let p2 = parse_excalidraw("p.excalidraw.md", &styled_resized).unwrap();
        let box2 = p2.scene.elements.iter().find(|e| e.id == "box1").unwrap();
        let txt2 = p2
            .scene
            .elements
            .iter()
            .find(|e| e.container_id.as_deref() == Some("box1"))
            .unwrap();
        assert_eq!((box2.width, box2.height), (360.0, 240.0));
        assert_eq!(box2.stroke_color, "#dc2626");
        assert_eq!(box2.background_color, "#fee2e2");
        assert_eq!(box2.stroke_style, "dashed");
        assert_eq!(box2.fill_style, "hachure");
        assert_eq!(box2.opacity, 80.0);
        assert_eq!(txt2.stroke_color, "#dc2626");
        assert_eq!(txt2.text_align.as_deref(), Some("left"));
        assert_eq!(txt2.vertical_align.as_deref(), Some("top"));
        assert_eq!(txt2.font_size, Some(20.0));
        assert!((txt2.x - (box2.x + 12.0)).abs() < 1e-6);
        assert!((txt2.y - (box2.y + 10.0)).abs() < 1e-6);

        // 3. AddNode inside existing box1 + ResizeElement invalid check
        let nested_patch = patch_excalidraw_md(
            &styled_resized,
            &[ExcalidrawPatchOp::AddNode(ExcalidrawNodeSpec {
                id: Some("worker".into()),
                kind: "rectangle".into(),
                label: "Worker".into(),
                inside: Some("box1".into()),
                ..Default::default()
            })],
            None,
        )
        .unwrap();
        let p3 = parse_excalidraw("p.excalidraw.md", &nested_patch).unwrap();
        let box3 = p3.scene.elements.iter().find(|e| e.id == "box1").unwrap();
        let worker = p3.scene.elements.iter().find(|e| e.id == "worker").unwrap();
        assert!(worker.x >= box3.x + 32.0 - 0.1);
        assert!(worker.y >= box3.y + 48.0 - 0.1);

        let bad_resize = patch_excalidraw_md(
            &nested_patch,
            &[ExcalidrawPatchOp::ResizeElement {
                target: "box1".into(),
                width: 0.0,
                height: 100.0,
            }],
            None,
        )
        .unwrap_err();
        assert_eq!(bad_resize.code, ErrorCode::ValidationError);
    }

    #[test]
    fn parses_bare_json_and_marker_wrapped_excalidraw_md() {
        let bare_json = r##"{
  "type": "excalidraw",
  "version": 2,
  "source": "https://excalidraw.com",
  "elements": [
    {
      "id": "r1",
      "type": "rectangle",
      "x": 50,
      "y": 50,
      "width": 200,
      "height": 80,
      "boundElements": [{"id": "t1", "type": "text"}]
    },
    {
      "id": "t1",
      "type": "text",
      "x": 60,
      "y": 75,
      "width": 180,
      "height": 24,
      "text": "FP8 E4M3",
      "containerId": "r1"
    }
  ],
  "appState": { "viewBackgroundColor": "#ffffff" },
  "files": {}
}"##;
        let parsed_bare = parse_excalidraw("FP8_Formats.excalidraw.md", bare_json).unwrap();
        assert_eq!(parsed_bare.graph.nodes.len(), 1);
        assert_eq!(parsed_bare.graph.nodes[0].label, "FP8 E4M3");

        let marker_wrapped = format!(
            "---\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n---\n==⬇️ EXCALIDRAW DATA ⬇️==\n{bare_json}\n==⬆️ EXCALIDRAW DATA ⬆️==\n"
        );
        let parsed_marker = parse_excalidraw("GRPO.excalidraw.md", &marker_wrapped).unwrap();
        assert!(parsed_marker.frontmatter.is_some());
        assert_eq!(parsed_marker.graph.nodes.len(), 1);
        assert_eq!(parsed_marker.graph.nodes[0].label, "FP8 E4M3");
    }
