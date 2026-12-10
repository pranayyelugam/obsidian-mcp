//! JSON Canvas 1.0 parser, semantic extractor, and auto-layout mutator.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};

pub const DEFAULT_NODE_WIDTH: f64 = 280.0;
pub const DEFAULT_NODE_HEIGHT: f64 = 140.0;
pub const LAYOUT_GAP: f64 = 60.0;
const GRID_COLUMNS: usize = 4;
const GROUP_PADDING: f64 = 40.0;
const GROUP_HEADER_CLEARANCE: f64 = 32.0;

/// Supported JSON Canvas 1.0 node types, preserving unknown types losslessly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasNodeType {
    Text,
    File,
    Link,
    Group,
    Unknown(String),
}

impl CanvasNodeType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Text => "text",
            Self::File => "file",
            Self::Link => "link",
            Self::Group => "group",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

impl Serialize for CanvasNodeType {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CanvasNodeType {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(match s.as_str() {
            "text" => Self::Text,
            "file" => Self::File,
            "link" => Self::Link,
            "group" => Self::Group,
            _ => Self::Unknown(s),
        })
    }
}

/// Edge attachment side in JSON Canvas 1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasSide {
    Top,
    Right,
    Bottom,
    Left,
}

/// Full JSON Canvas 1.0 document with lossless extra field preservation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasDocument {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<CanvasNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<CanvasEdge>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// JSON Canvas 1.0 node representation supporting text, file, link, and group nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: CanvasNodeType,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "backgroundStyle"
    )]
    pub background_style: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// JSON Canvas 1.0 edge representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasEdge {
    pub id: String,
    #[serde(rename = "fromNode")]
    pub from_node: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fromSide")]
    pub from_side: Option<CanvasSide>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fromEnd")]
    pub from_end: Option<String>,
    #[serde(rename = "toNode")]
    pub to_node: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "toSide")]
    pub to_side: Option<CanvasSide>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "toEnd")]
    pub to_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Optional bounding-box layout information for semantic nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasLayout {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Compact semantic node representation suitable for LLM context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticCanvasNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: CanvasNodeType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<CanvasLayout>,
}

/// Compact semantic edge representation suitable for LLM context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticCanvasEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_side: Option<CanvasSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_side: Option<CanvasSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Semantic summary of a JSON Canvas document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticCanvas {
    pub nodes: Vec<SemanticCanvasNode>,
    pub edges: Vec<SemanticCanvasEdge>,
    pub referenced_files: Vec<String>,
}

/// Declarative mutation operations for JSON Canvas documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CanvasOp {
    Create,
    AddNode {
        #[serde(default)]
        id: Option<String>,
        kind: CanvasNodeType,
        text_or_file_or_url: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        group: Option<String>,
    },
    AddEdge {
        from: String,
        to: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        from_side: Option<CanvasSide>,
        #[serde(default)]
        to_side: Option<CanvasSide>,
    },
    UpdateNode {
        id: String,
        #[serde(default)]
        text_or_label: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    RemoveNode {
        id: String,
    },
    RemoveEdge {
        id: String,
    },
}

/// Parse and validate a JSON Canvas 1.0 document.
pub fn parse_canvas(raw: &str) -> VaultResult<CanvasDocument> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VaultError::validation("Canvas JSON is empty"));
    }

    let doc: CanvasDocument = serde_json::from_str(trimmed)
        .map_err(|e| VaultError::validation(format!("Invalid JSON Canvas document: {e}")))?;

    for node in &doc.nodes {
        if node.id.trim().is_empty() {
            return Err(VaultError::validation("Canvas node has an empty id"));
        }
        if !node.x.is_finite()
            || !node.y.is_finite()
            || !node.width.is_finite()
            || !node.height.is_finite()
            || node.width < 0.0
            || node.height < 0.0
        {
            return Err(VaultError::validation(format!(
                "Canvas node '{}' has invalid geometry",
                node.id
            )));
        }
    }

    for edge in &doc.edges {
        if edge.id.trim().is_empty() {
            return Err(VaultError::validation("Canvas edge has an empty id"));
        }
    }

    Ok(doc)
}

/// Convert a full `CanvasDocument` into a compact `SemanticCanvas`.
///
/// When `include_layout` is `false`, raw `x`/`y`/`width`/`height` coordinates are stripped.
pub fn to_semantic(doc: &CanvasDocument, include_layout: bool) -> SemanticCanvas {
    let groups: Vec<&CanvasNode> = doc
        .nodes
        .iter()
        .filter(|n| n.node_type == CanvasNodeType::Group)
        .collect();

    let mut seen_files = HashSet::new();
    let mut referenced_files = Vec::new();

    let nodes = doc
        .nodes
        .iter()
        .map(|node| {
            if let Some(file) = &node.file
                && !file.is_empty()
                && seen_files.insert(file.clone())
            {
                referenced_files.push(file.clone());
            }
            if let Some(bg) = &node.background
                && !bg.is_empty()
                && seen_files.insert(bg.clone())
            {
                referenced_files.push(bg.clone());
            }

            let group_id = find_enclosing_group(node, &groups);
            let layout = if include_layout {
                Some(CanvasLayout {
                    x: node.x,
                    y: node.y,
                    width: node.width,
                    height: node.height,
                })
            } else {
                None
            };

            SemanticCanvasNode {
                id: node.id.clone(),
                node_type: node.node_type.clone(),
                text: node.text.clone(),
                file: node.file.clone(),
                subpath: node.subpath.clone(),
                url: node.url.clone(),
                label: node.label.clone(),
                color: node.color.clone(),
                group_id,
                layout,
            }
        })
        .collect();

    let edges = doc
        .edges
        .iter()
        .map(|edge| SemanticCanvasEdge {
            id: edge.id.clone(),
            from: edge.from_node.clone(),
            to: edge.to_node.clone(),
            from_side: edge.from_side,
            to_side: edge.to_side,
            label: edge.label.clone(),
            color: edge.color.clone(),
        })
        .collect();

    SemanticCanvas {
        nodes,
        edges,
        referenced_files,
    }
}

/// Apply declarative `CanvasOp` mutations to an existing or new JSON Canvas document.
///
/// Newly added nodes receive deterministic IDs (when omitted) and non-overlapping
/// auto-layout coordinates (`280x140` default boxes with `60px` gaps).
pub fn apply_canvas_ops(existing: Option<&str>, ops: &[CanvasOp]) -> VaultResult<String> {
    let mut doc = match existing {
        Some(raw) if !raw.trim().is_empty() => parse_canvas(raw)?,
        _ => CanvasDocument::default(),
    };

    let has_existing = existing.is_some_and(|raw| !raw.trim().is_empty());

    for (op_idx, op) in ops.iter().enumerate() {
        match op {
            CanvasOp::Create => {
                if op_idx == 0 && has_existing {
                    return Err(VaultError::conflict(
                        "Cannot apply Create to an existing non-empty canvas",
                    ));
                }
                if op_idx > 0 {
                    return Err(VaultError::validation(
                        "CanvasOp::Create must be the first operation",
                    ));
                }
                doc = CanvasDocument::default();
            }
            CanvasOp::AddNode {
                id,
                kind,
                text_or_file_or_url,
                label,
                color,
                group,
            } => {
                let node_id = match id {
                    Some(explicit) => {
                        let trimmed = explicit.trim();
                        if trimmed.is_empty() {
                            return Err(VaultError::validation("Node id cannot be empty"));
                        }
                        if doc.nodes.iter().any(|n| n.id == trimmed) {
                            return Err(VaultError::conflict(format!(
                                "Canvas node '{trimmed}' already exists"
                            )));
                        }
                        trimmed.to_string()
                    }
                    None => deterministic_node_id(&doc.nodes, op_idx, kind, text_or_file_or_url),
                };

                let (box_w, box_h) = match kind {
                    CanvasNodeType::Group => (
                        DEFAULT_NODE_WIDTH + GROUP_PADDING * 2.0,
                        DEFAULT_NODE_HEIGHT + GROUP_PADDING * 2.0,
                    ),
                    _ => (DEFAULT_NODE_WIDTH, DEFAULT_NODE_HEIGHT),
                };

                let (x, y) = if let Some(group_id) = group {
                    place_inside_group(&mut doc.nodes, group_id, box_w, box_h)?
                } else {
                    find_non_overlapping_slot(&doc.nodes, box_w, box_h)
                };

                let (text, file, url, node_label) = match kind {
                    CanvasNodeType::Text => {
                        (Some(text_or_file_or_url.clone()), None, None, label.clone())
                    }
                    CanvasNodeType::File => {
                        (None, Some(text_or_file_or_url.clone()), None, label.clone())
                    }
                    CanvasNodeType::Link => {
                        (None, None, Some(text_or_file_or_url.clone()), label.clone())
                    }
                    CanvasNodeType::Group => {
                        let resolved_label = label.clone().or_else(|| {
                            if text_or_file_or_url.is_empty() {
                                None
                            } else {
                                Some(text_or_file_or_url.clone())
                            }
                        });
                        (None, None, None, resolved_label)
                    }
                    CanvasNodeType::Unknown(_) => {
                        (Some(text_or_file_or_url.clone()), None, None, label.clone())
                    }
                };

                doc.nodes.push(CanvasNode {
                    id: node_id,
                    node_type: kind.clone(),
                    x,
                    y,
                    width: box_w,
                    height: box_h,
                    color: color.clone(),
                    text,
                    file,
                    subpath: None,
                    url,
                    label: node_label,
                    background: None,
                    background_style: None,
                    extra: BTreeMap::new(),
                });
            }
            CanvasOp::AddEdge {
                from,
                to,
                label,
                from_side,
                to_side,
            } => {
                if !doc.nodes.iter().any(|n| n.id == *from) {
                    return Err(VaultError::not_found(format!(
                        "Edge source node '{from}' not found"
                    )));
                }
                if !doc.nodes.iter().any(|n| n.id == *to) {
                    return Err(VaultError::not_found(format!(
                        "Edge target node '{to}' not found"
                    )));
                }

                let edge_id = deterministic_edge_id(&doc.edges, op_idx, from, to, label.as_deref());
                doc.edges.push(CanvasEdge {
                    id: edge_id,
                    from_node: from.clone(),
                    from_side: *from_side,
                    from_end: None,
                    to_node: to.clone(),
                    to_side: *to_side,
                    to_end: None,
                    color: None,
                    label: label.clone(),
                    extra: BTreeMap::new(),
                });
            }
            CanvasOp::UpdateNode {
                id,
                text_or_label,
                color,
            } => {
                let node = doc.nodes.iter_mut().find(|n| n.id == *id).ok_or_else(|| {
                    VaultError::not_found(format!("Canvas node '{id}' not found"))
                })?;

                if let Some(new_color) = color {
                    node.color = if new_color.is_empty() {
                        None
                    } else {
                        Some(new_color.clone())
                    };
                }
                if let Some(val) = text_or_label {
                    match node.node_type {
                        CanvasNodeType::Text => node.text = Some(val.clone()),
                        CanvasNodeType::Group => node.label = Some(val.clone()),
                        CanvasNodeType::File => node.file = Some(val.clone()),
                        CanvasNodeType::Link => node.url = Some(val.clone()),
                        CanvasNodeType::Unknown(_) => node.text = Some(val.clone()),
                    }
                }
            }
            CanvasOp::RemoveNode { id } => {
                let before = doc.nodes.len();
                doc.nodes.retain(|n| n.id != *id);
                if doc.nodes.len() == before {
                    return Err(VaultError::not_found(format!(
                        "Canvas node '{id}' not found"
                    )));
                }
                doc.edges.retain(|e| e.from_node != *id && e.to_node != *id);
            }
            CanvasOp::RemoveEdge { id } => {
                let before = doc.edges.len();
                doc.edges.retain(|e| e.id != *id);
                if doc.edges.len() == before {
                    return Err(VaultError::not_found(format!(
                        "Canvas edge '{id}' not found"
                    )));
                }
            }
        }
    }

    serde_json::to_string_pretty(&doc)
        .map_err(|e| VaultError::internal(format!("Failed to serialize canvas: {e}")))
}

fn find_enclosing_group(node: &CanvasNode, groups: &[&CanvasNode]) -> Option<String> {
    let cx = node.x + node.width * 0.5;
    let cy = node.y + node.height * 0.5;

    groups
        .iter()
        .filter(|g| g.id != node.id)
        .filter(|g| {
            cx >= g.x
                && cx <= g.x + g.width
                && cy >= g.y
                && cy <= g.y + g.height
                && (node.node_type != CanvasNodeType::Group
                    || (g.width * g.height > node.width * node.height))
        })
        .min_by(|a, b| {
            let area_a = a.width * a.height;
            let area_b = b.width * b.height;
            area_a.total_cmp(&area_b)
        })
        .map(|g| g.id.clone())
}

fn boxes_overlap_with_gap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64), gap: f64) -> bool {
    let (ax, ay, aw, ah) = a;
    let (bx, by, bw, bh) = b;
    let a_left = ax - gap;
    let a_right = ax + aw + gap;
    let a_top = ay - gap;
    let a_bottom = ay + ah + gap;

    let b_left = bx;
    let b_right = bx + bw;
    let b_top = by;
    let b_bottom = by + bh;

    a_left < b_right && a_right > b_left && a_top < b_bottom && a_bottom > b_top
}

fn find_non_overlapping_slot(nodes: &[CanvasNode], width: f64, height: f64) -> (f64, f64) {
    // Pack row-by-row with uniform LAYOUT_GAP horizontal and vertical clearance,
    // advancing past colliding custom-sized nodes/groups instead of fixed column strides.
    let mut row_y = 0.0_f64;
    let max_rows = nodes.len() + 64;
    for _row in 0..=max_rows {
        let mut cx = 0.0_f64;
        let mut placed_in_row = 0usize;
        while placed_in_row < GRID_COLUMNS {
            let mut max_colliding_right: Option<f64> = None;
            for n in nodes {
                if boxes_overlap_with_gap(
                    (cx, row_y, width, height),
                    (n.x, n.y, n.width, n.height),
                    LAYOUT_GAP - 0.5,
                ) {
                    let right = n.x + n.width;
                    max_colliding_right = Some(max_colliding_right.map_or(right, |r| r.max(right)));
                }
            }
            match max_colliding_right {
                None => return (cx, row_y),
                Some(right) => {
                    let next_x = right + LAYOUT_GAP;
                    if next_x <= cx + 0.5 {
                        break;
                    }
                    cx = next_x;
                    placed_in_row += 1;
                }
            }
        }

        let band_top = row_y - LAYOUT_GAP + 0.5;
        let band_bottom = row_y + height + LAYOUT_GAP - 0.5;
        let max_bottom = nodes
            .iter()
            .filter(|n| n.y < band_bottom && n.y + n.height > band_top)
            .map(|n| n.y + n.height)
            .fold(row_y + height, f64::max);
        row_y = max_bottom + LAYOUT_GAP;
    }

    let max_bottom = nodes.iter().map(|n| n.y + n.height).fold(0.0_f64, f64::max);
    (0.0, max_bottom + LAYOUT_GAP)
}

fn place_inside_group(
    nodes: &mut [CanvasNode],
    group_id: &str,
    child_w: f64,
    child_h: f64,
) -> VaultResult<(f64, f64)> {
    let group_idx = nodes
        .iter()
        .position(|n| n.id == group_id)
        .ok_or_else(|| VaultError::not_found(format!("Group node '{group_id}' not found")))?;

    if nodes[group_idx].node_type != CanvasNodeType::Group {
        return Err(VaultError::validation(format!(
            "Target node '{group_id}' is not a group"
        )));
    }

    let gx = nodes[group_idx].x;
    let gy = nodes[group_idx].y;
    let start_x = gx + GROUP_PADDING;
    let mut row_y = gy + GROUP_PADDING + GROUP_HEADER_CLEARANCE;

    let mut chosen = (start_x, row_y);
    let max_rows = nodes.len() + 32;
    'outer: for _row in 0..=max_rows {
        let mut cx = start_x;
        for _col in 0..2 {
            let mut max_colliding_right: Option<f64> = None;
            for (idx, n) in nodes.iter().enumerate() {
                if idx != group_idx
                    && boxes_overlap_with_gap(
                        (cx, row_y, child_w, child_h),
                        (n.x, n.y, n.width, n.height),
                        LAYOUT_GAP - 0.5,
                    )
                {
                    let right = n.x + n.width;
                    max_colliding_right = Some(max_colliding_right.map_or(right, |r| r.max(right)));
                }
            }
            match max_colliding_right {
                None => {
                    chosen = (cx, row_y);
                    break 'outer;
                }
                Some(right) => {
                    let next_x = right + LAYOUT_GAP;
                    if next_x <= cx + 0.5 {
                        break;
                    }
                    cx = next_x;
                }
            }
        }
        let band_top = row_y - LAYOUT_GAP + 0.5;
        let band_bottom = row_y + child_h + LAYOUT_GAP - 0.5;
        let max_bottom = nodes
            .iter()
            .enumerate()
            .filter(|&(idx, _)| idx != group_idx)
            .map(|(_, n)| n)
            .filter(|n| n.y < band_bottom && n.y + n.height > band_top)
            .map(|n| n.y + n.height)
            .fold(row_y + child_h, f64::max);
        row_y = max_bottom + LAYOUT_GAP;
    }

    let req_right = chosen.0 + child_w + GROUP_PADDING;
    let req_bottom = chosen.1 + child_h + GROUP_PADDING;
    if req_right > nodes[group_idx].x + nodes[group_idx].width {
        nodes[group_idx].width = req_right - nodes[group_idx].x;
    }
    if req_bottom > nodes[group_idx].y + nodes[group_idx].height {
        nodes[group_idx].height = req_bottom - nodes[group_idx].y;
    }

    Ok(chosen)
}

fn deterministic_node_id(
    existing: &[CanvasNode],
    op_idx: usize,
    kind: &CanvasNodeType,
    payload: &str,
) -> String {
    let mut salt: u64 = 0;
    loop {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"obsidian-mcp:canvas-node:v1:");
        hasher.update(&(existing.len() as u64).to_le_bytes());
        hasher.update(&(op_idx as u64).to_le_bytes());
        hasher.update(&salt.to_le_bytes());
        hasher.update(kind.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(payload.as_bytes());
        let hex = hasher.finalize().to_hex();
        let candidate = hex.as_str()[..16].to_string();
        if !existing.iter().any(|n| n.id == candidate) {
            return candidate;
        }
        salt += 1;
    }
}

fn deterministic_edge_id(
    existing: &[CanvasEdge],
    op_idx: usize,
    from: &str,
    to: &str,
    label: Option<&str>,
) -> String {
    let mut salt: u64 = 0;
    loop {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"obsidian-mcp:canvas-edge:v1:");
        hasher.update(&(existing.len() as u64).to_le_bytes());
        hasher.update(&(op_idx as u64).to_le_bytes());
        hasher.update(&salt.to_le_bytes());
        hasher.update(from.as_bytes());
        hasher.update(b"->");
        hasher.update(to.as_bytes());
        if let Some(lbl) = label {
            hasher.update(b":");
            hasher.update(lbl.as_bytes());
        }
        let hex = hasher.finalize().to_hex();
        let candidate = hex.as_str()[..16].to_string();
        if !existing.iter().any(|e| e.id == candidate) {
            return candidate;
        }
        salt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_preserves_unknown_fields() {
        let raw = r#"{
            "nodes": [
                {
                    "id": "n1",
                    "type": "text",
                    "x": 10,
                    "y": 20,
                    "width": 280,
                    "height": 140,
                    "text": "Hello",
                    "customNodeProp": { "nested": 42 }
                },
                {
                    "id": "g1",
                    "type": "group",
                    "x": 0,
                    "y": 0,
                    "width": 400,
                    "height": 300,
                    "label": "Cluster"
                }
            ],
            "edges": [
                {
                    "id": "e1",
                    "fromNode": "n1",
                    "toNode": "g1",
                    "fromSide": "right",
                    "toSide": "left",
                    "customEdgeFlag": true
                }
            ],
            "viewport": { "zoom": 1.25 }
        }"#;

        let doc = parse_canvas(raw).expect("parse valid canvas");
        assert_eq!(doc.nodes.len(), 2);
        assert_eq!(doc.edges.len(), 1);
        assert_eq!(
            doc.extra.get("viewport"),
            Some(&serde_json::json!({ "zoom": 1.25 }))
        );
        assert_eq!(
            doc.nodes[0].extra.get("customNodeProp"),
            Some(&serde_json::json!({ "nested": 42 }))
        );
        assert_eq!(
            doc.edges[0].extra.get("customEdgeFlag"),
            Some(&serde_json::json!(true))
        );

        let reserialized = serde_json::to_string(&doc).unwrap();
        let reparsed = parse_canvas(&reserialized).unwrap();
        assert_eq!(doc, reparsed);
    }

    #[test]
    fn to_semantic_strips_layout_when_false_and_collects_files() {
        let raw = r#"{
            "nodes": [
                { "id": "g1", "type": "group", "x": 0, "y": 0, "width": 500, "height": 400, "label": "Area" },
                { "id": "f1", "type": "file", "x": 50, "y": 60, "width": 280, "height": 140, "file": "Notes/Alpha.md" },
                { "id": "f2", "type": "file", "x": 600, "y": 60, "width": 280, "height": 140, "file": "Notes/Alpha.md" },
                { "id": "u1", "type": "link", "x": 600, "y": 260, "width": 280, "height": 140, "url": "https://example.com" }
            ],
            "edges": [
                { "id": "e1", "fromNode": "f1", "toNode": "u1", "label": "ref" }
            ]
        }"#;
        let doc = parse_canvas(raw).unwrap();

        let no_layout = to_semantic(&doc, false);
        assert!(no_layout.nodes.iter().all(|n| n.layout.is_none()));
        assert_eq!(no_layout.nodes[1].group_id.as_deref(), Some("g1"));
        assert_eq!(no_layout.nodes[2].group_id, None);
        assert_eq!(no_layout.referenced_files, vec!["Notes/Alpha.md"]);

        let json_str = serde_json::to_string(&no_layout).unwrap();
        assert!(!json_str.contains("\"x\""));
        assert!(!json_str.contains("\"width\""));

        let with_layout = to_semantic(&doc, true);
        assert!(with_layout.nodes.iter().all(|n| n.layout.is_some()));
        assert_eq!(with_layout.nodes[1].layout.as_ref().unwrap().x, 50.0);
    }

    #[test]
    fn apply_canvas_ops_auto_layout_non_overlapping_and_deterministic() {
        let ops = vec![
            CanvasOp::Create,
            CanvasOp::AddNode {
                id: None,
                kind: CanvasNodeType::Text,
                text_or_file_or_url: "First".into(),
                label: None,
                color: Some("1".into()),
                group: None,
            },
            CanvasOp::AddNode {
                id: Some("node-b".into()),
                kind: CanvasNodeType::File,
                text_or_file_or_url: "Projects/Spec.md".into(),
                label: None,
                color: None,
                group: None,
            },
            CanvasOp::AddNode {
                id: None,
                kind: CanvasNodeType::Link,
                text_or_file_or_url: "https://obsidian.md".into(),
                label: None,
                color: None,
                group: None,
            },
        ];

        let out1 = apply_canvas_ops(None, &ops).unwrap();
        let out2 = apply_canvas_ops(None, &ops).unwrap();
        assert_eq!(out1, out2);

        let doc = parse_canvas(&out1).unwrap();
        assert_eq!(doc.nodes.len(), 3);
        for node in &doc.nodes {
            assert_eq!(node.width, 280.0);
            assert_eq!(node.height, 140.0);
        }
        // Check 60px gap on first row
        assert_eq!(doc.nodes[0].x, 0.0);
        assert_eq!(doc.nodes[1].x, 340.0);
        assert_eq!(doc.nodes[2].x, 680.0);

        // Ensure no pair overlaps even with a 59px margin
        for i in 0..doc.nodes.len() {
            for j in (i + 1)..doc.nodes.len() {
                let a = &doc.nodes[i];
                let b = &doc.nodes[j];
                assert!(!boxes_overlap_with_gap(
                    (a.x, a.y, a.width, a.height),
                    (b.x, b.y, b.width, b.height),
                    59.0
                ));
            }
        }
    }

    #[test]
    fn apply_canvas_ops_update_edge_and_remove_cascades() {
        let initial = apply_canvas_ops(
            None,
            &[
                CanvasOp::AddNode {
                    id: Some("a".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Alpha".into(),
                    label: None,
                    color: None,
                    group: None,
                },
                CanvasOp::AddNode {
                    id: Some("b".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Beta".into(),
                    label: None,
                    color: None,
                    group: None,
                },
                CanvasOp::AddEdge {
                    from: "a".into(),
                    to: "b".into(),
                    label: Some("links".into()),
                    from_side: Some(CanvasSide::Right),
                    to_side: Some(CanvasSide::Left),
                },
            ],
        )
        .unwrap();

        let updated = apply_canvas_ops(
            Some(&initial),
            &[
                CanvasOp::UpdateNode {
                    id: "a".into(),
                    text_or_label: Some("Alpha v2".into()),
                    color: Some("4".into()),
                },
                CanvasOp::RemoveNode { id: "b".into() },
            ],
        )
        .unwrap();

        let doc = parse_canvas(&updated).unwrap();
        assert_eq!(doc.nodes.len(), 1);
        assert_eq!(doc.nodes[0].text.as_deref(), Some("Alpha v2"));
        assert_eq!(doc.nodes[0].color.as_deref(), Some("4"));
        assert!(doc.edges.is_empty(), "dangling edge should be removed");
    }

    #[test]
    fn apply_canvas_ops_group_containment_and_expansion() {
        let out = apply_canvas_ops(
            None,
            &[
                CanvasOp::AddNode {
                    id: Some("grp".into()),
                    kind: CanvasNodeType::Group,
                    text_or_file_or_url: "Sprint".into(),
                    label: None,
                    color: None,
                    group: None,
                },
                CanvasOp::AddNode {
                    id: Some("c1".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Task 1".into(),
                    label: None,
                    color: None,
                    group: Some("grp".into()),
                },
                CanvasOp::AddNode {
                    id: Some("c2".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Task 2".into(),
                    label: None,
                    color: None,
                    group: Some("grp".into()),
                },
            ],
        )
        .unwrap();

        let doc = parse_canvas(&out).unwrap();
        let sem = to_semantic(&doc, true);
        assert_eq!(sem.nodes[1].group_id.as_deref(), Some("grp"));
        assert_eq!(sem.nodes[2].group_id.as_deref(), Some("grp"));
    }

    #[test]
    fn apply_canvas_ops_uniform_gap_with_wider_group_and_cards() {
        let out = apply_canvas_ops(
            None,
            &[
                CanvasOp::Create,
                CanvasOp::AddNode {
                    id: Some("grp".into()),
                    kind: CanvasNodeType::Group,
                    text_or_file_or_url: "Cluster".into(),
                    label: None,
                    color: None,
                    group: None,
                },
                CanvasOp::AddNode {
                    id: Some("c1".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Card 1".into(),
                    label: None,
                    color: None,
                    group: None,
                },
                CanvasOp::AddNode {
                    id: Some("c2".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Card 2".into(),
                    label: None,
                    color: None,
                    group: None,
                },
                CanvasOp::AddNode {
                    id: Some("c3".into()),
                    kind: CanvasNodeType::Text,
                    text_or_file_or_url: "Card 3".into(),
                    label: None,
                    color: None,
                    group: None,
                },
            ],
        )
        .unwrap();

        let doc = parse_canvas(&out).unwrap();
        let grp = &doc.nodes[0];
        let c1 = &doc.nodes[1];
        let c2 = &doc.nodes[2];
        let c3 = &doc.nodes[3];
        assert!((c1.x - (grp.x + grp.width) - LAYOUT_GAP).abs() < 1e-6);
        assert!((c2.x - (c1.x + c1.width) - LAYOUT_GAP).abs() < 1e-6);
        assert!((c3.x - (c2.x + c2.width) - LAYOUT_GAP).abs() < 1e-6);
    }
}
