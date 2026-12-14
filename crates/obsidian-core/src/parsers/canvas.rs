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

/// Edge attachment side in JSON Canvas 1.0, preserving unknown sides losslessly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasSide {
    Top,
    Right,
    Bottom,
    Left,
    Unknown(String),
}

impl CanvasSide {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Top => "top",
            Self::Right => "right",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

impl Serialize for CanvasSide {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CanvasSide {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(match s.as_str() {
            "top" => Self::Top,
            "right" => Self::Right,
            "bottom" => Self::Bottom,
            "left" => Self::Left,
            _ => Self::Unknown(s),
        })
    }
}

fn serialize_canvas_coord<S: serde::Serializer>(val: &f64, s: S) -> Result<S::Ok, S::Error> {
    if val.is_finite() {
        let rounded = val.round();
        if (*val - rounded).abs() < 1e-9
            && rounded >= (i64::MIN as f64)
            && rounded <= (i64::MAX as f64)
        {
            return s.serialize_i64(rounded as i64);
        }
    }
    s.serialize_f64(*val)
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
    #[serde(serialize_with = "serialize_canvas_coord")]
    pub x: f64,
    #[serde(serialize_with = "serialize_canvas_coord")]
    pub y: f64,
    #[serde(serialize_with = "serialize_canvas_coord")]
    pub width: f64,
    #[serde(serialize_with = "serialize_canvas_coord")]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
        #[serde(default)]
        subpath: Option<String>,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        width: Option<f64>,
        #[serde(default)]
        height: Option<f64>,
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
    MoveNode {
        id: String,
        x: f64,
        y: f64,
    },
    ResizeNode {
        id: String,
        width: f64,
        height: f64,
    },
    UpdateEdge {
        id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        from_side: Option<CanvasSide>,
        #[serde(default)]
        to_side: Option<CanvasSide>,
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

    let mut seen_nodes = HashSet::with_capacity(doc.nodes.len());
    for node in &doc.nodes {
        if node.id.trim().is_empty() {
            return Err(VaultError::validation("Canvas node has an empty id"));
        }
        if !seen_nodes.insert(node.id.as_str()) {
            return Err(VaultError::validation(format!(
                "Duplicate canvas node id '{}'",
                node.id
            )));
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

    let mut seen_edges = HashSet::with_capacity(doc.edges.len());
    for edge in &doc.edges {
        if edge.id.trim().is_empty() {
            return Err(VaultError::validation("Canvas edge has an empty id"));
        }
        if !seen_edges.insert(edge.id.as_str()) {
            return Err(VaultError::validation(format!(
                "Duplicate canvas edge id '{}'",
                edge.id
            )));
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
            from_side: edge.from_side.clone(),
            to_side: edge.to_side.clone(),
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
                subpath,
                x: explicit_x,
                y: explicit_y,
                width: explicit_w,
                height: explicit_h,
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

                let (default_w, default_h) = match kind {
                    CanvasNodeType::Group => (
                        DEFAULT_NODE_WIDTH + GROUP_PADDING * 2.0,
                        DEFAULT_NODE_HEIGHT + GROUP_PADDING * 2.0,
                    ),
                    _ => (DEFAULT_NODE_WIDTH, DEFAULT_NODE_HEIGHT),
                };
                let box_w = match explicit_w {
                    Some(w) if w.is_finite() && *w > 0.0 => w.round(),
                    Some(_) => {
                        return Err(VaultError::validation("Node width must be finite and > 0"));
                    }
                    None => default_w,
                };
                let box_h = match explicit_h {
                    Some(h) if h.is_finite() && *h > 0.0 => h.round(),
                    Some(_) => {
                        return Err(VaultError::validation("Node height must be finite and > 0"));
                    }
                    None => default_h,
                };

                let (x, y) = match (explicit_x, explicit_y, group) {
                    (Some(ex), Some(ey), Some(group_id)) => {
                        if !ex.is_finite() || !ey.is_finite() {
                            return Err(VaultError::validation("Node coordinates must be finite"));
                        }
                        expand_group_and_ancestors(
                            &mut doc.nodes,
                            group_id,
                            ex.round(),
                            ey.round(),
                            box_w,
                            box_h,
                        )?;
                        (ex.round(), ey.round())
                    }
                    (Some(ex), Some(ey), None) => {
                        if !ex.is_finite() || !ey.is_finite() {
                            return Err(VaultError::validation("Node coordinates must be finite"));
                        }
                        (ex.round(), ey.round())
                    }
                    (Some(_), None, _) | (None, Some(_), _) => {
                        return Err(VaultError::validation(
                            "Explicit node placement requires both x and y",
                        ));
                    }
                    (None, None, Some(group_id)) => {
                        place_inside_group(&mut doc.nodes, group_id, box_w, box_h)?
                    }
                    (None, None, None) => find_non_overlapping_slot(&doc.nodes, box_w, box_h),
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
                let resolved_subpath = if *kind == CanvasNodeType::File {
                    subpath.clone().filter(|s| !s.trim().is_empty())
                } else {
                    None
                };

                doc.nodes.push(CanvasNode {
                    id: node_id,
                    node_type: kind.clone(),
                    x: x.round(),
                    y: y.round(),
                    width: box_w,
                    height: box_h,
                    color: color.clone(),
                    text,
                    file,
                    subpath: resolved_subpath,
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
                    from_side: from_side.clone(),
                    from_end: None,
                    to_node: to.clone(),
                    to_side: to_side.clone(),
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
            CanvasOp::MoveNode { id, x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return Err(VaultError::validation(
                        "MoveNode coordinates must be finite",
                    ));
                }
                let node = doc.nodes.iter_mut().find(|n| n.id == *id).ok_or_else(|| {
                    VaultError::not_found(format!("Canvas node '{id}' not found"))
                })?;
                node.x = x.round();
                node.y = y.round();
            }
            CanvasOp::ResizeNode { id, width, height } => {
                if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                    return Err(VaultError::validation(
                        "ResizeNode dimensions must be finite and > 0",
                    ));
                }
                let node = doc.nodes.iter_mut().find(|n| n.id == *id).ok_or_else(|| {
                    VaultError::not_found(format!("Canvas node '{id}' not found"))
                })?;
                node.width = width.round();
                node.height = height.round();
            }
            CanvasOp::UpdateEdge {
                id,
                label,
                color,
                from_side,
                to_side,
            } => {
                let edge = doc.edges.iter_mut().find(|e| e.id == *id).ok_or_else(|| {
                    VaultError::not_found(format!("Canvas edge '{id}' not found"))
                })?;
                if let Some(lbl) = label {
                    edge.label = if lbl.is_empty() {
                        None
                    } else {
                        Some(lbl.clone())
                    };
                }
                if let Some(c) = color {
                    edge.color = if c.is_empty() { None } else { Some(c.clone()) };
                }
                if from_side.is_some() {
                    edge.from_side = from_side.clone();
                }
                if to_side.is_some() {
                    edge.to_side = to_side.clone();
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

fn is_child_inside_group(node: &CanvasNode, group: &CanvasNode) -> bool {
    if node.id == group.id {
        return false;
    }
    let cx = node.x + node.width * 0.5;
    let cy = node.y + node.height * 0.5;
    let inside = cx >= group.x
        && cx <= group.x + group.width
        && cy >= group.y
        && cy <= group.y + group.height;
    if !inside {
        return false;
    }
    if node.node_type == CanvasNodeType::Group {
        // Strictly smaller nested sub-group inside parent group, never an enclosing ancestor group.
        (node.width * node.height) < (group.width * group.height)
    } else {
        true
    }
}

fn expand_group_and_ancestors(
    nodes: &mut [CanvasNode],
    target_group_id: &str,
    child_x: f64,
    child_y: f64,
    child_w: f64,
    child_h: f64,
) -> VaultResult<()> {
    let mut cur_id = target_group_id.to_string();
    let mut req_left = child_x - GROUP_PADDING;
    let mut req_top = child_y - (GROUP_PADDING + GROUP_HEADER_CLEARANCE);
    let mut req_right = child_x + child_w + GROUP_PADDING;
    let mut req_bottom = child_y + child_h + GROUP_PADDING;

    for _depth in 0..16 {
        let Some(idx) = nodes.iter().position(|n| n.id == cur_id) else {
            if _depth == 0 {
                return Err(VaultError::not_found(format!(
                    "Group node '{cur_id}' not found"
                )));
            }
            break;
        };
        if _depth == 0 && nodes[idx].node_type != CanvasNodeType::Group {
            return Err(VaultError::validation(format!(
                "Target node '{cur_id}' is not a group"
            )));
        }

        // Find immediate enclosing ancestor BEFORE resizing `idx`.
        let parent_id = {
            let group_refs: Vec<&CanvasNode> = nodes
                .iter()
                .filter(|n| n.node_type == CanvasNodeType::Group && n.id != cur_id)
                .collect();
            find_enclosing_group(&nodes[idx], &group_refs)
        };

        let g = &mut nodes[idx];
        let cur_right = g.x + g.width;
        let cur_bottom = g.y + g.height;
        if req_left < g.x {
            g.width += g.x - req_left;
            g.x = req_left;
        }
        if req_top < g.y {
            g.height += g.y - req_top;
            g.y = req_top;
        }
        if req_right > cur_right {
            g.width = (req_right - g.x).round();
        }
        if req_bottom > cur_bottom {
            g.height = (req_bottom - g.y).round();
        }
        g.x = g.x.round();
        g.y = g.y.round();
        g.width = g.width.round();
        g.height = g.height.round();

        let next_left = g.x - GROUP_PADDING;
        let next_top = g.y - (GROUP_PADDING + GROUP_HEADER_CLEARANCE);
        let next_right = g.x + g.width + GROUP_PADDING;
        let next_bottom = g.y + g.height + GROUP_PADDING;

        let Some(pid) = parent_id else {
            break;
        };
        cur_id = pid;
        req_left = next_left;
        req_top = next_top;
        req_right = next_right;
        req_bottom = next_bottom;
    }

    Ok(())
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

    let group_snapshot = nodes[group_idx].clone();
    // Only collide against existing children strictly enclosed by this group (never outside siblings
    // or enclosing ancestor groups).
    let sibling_children: Vec<(f64, f64, f64, f64)> = nodes
        .iter()
        .enumerate()
        .filter(|&(idx, n)| idx != group_idx && is_child_inside_group(n, &group_snapshot))
        .map(|(_, n)| (n.x, n.y, n.width, n.height))
        .collect();

    let start_x = group_snapshot.x + GROUP_PADDING;
    let mut row_y = group_snapshot.y + GROUP_PADDING + GROUP_HEADER_CLEARANCE;

    let mut placed: Option<(f64, f64)> = None;
    let max_rows = sibling_children.len() + 32;
    'outer: for _row in 0..=max_rows {
        let mut cx = start_x;
        for _col in 0..2 {
            let mut max_colliding_right: Option<f64> = None;
            for &(sx, sy, sw, sh) in &sibling_children {
                if boxes_overlap_with_gap(
                    (cx, row_y, child_w, child_h),
                    (sx, sy, sw, sh),
                    LAYOUT_GAP - 0.5,
                ) {
                    let right = sx + sw;
                    max_colliding_right = Some(max_colliding_right.map_or(right, |r| r.max(right)));
                }
            }
            match max_colliding_right {
                None => {
                    placed = Some((cx, row_y));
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
        let max_bottom = sibling_children
            .iter()
            .filter(|&&(_, sy, _, sh)| sy < band_bottom && sy + sh > band_top)
            .map(|&(_, sy, _, sh)| sy + sh)
            .fold(row_y + child_h, f64::max);
        row_y = max_bottom + LAYOUT_GAP;
    }

    let chosen = placed.unwrap_or_else(|| {
        let bottom_most = sibling_children
            .iter()
            .map(|&(_, sy, _, sh)| sy + sh + LAYOUT_GAP)
            .fold(row_y, f64::max);
        (start_x, bottom_most)
    });

    expand_group_and_ancestors(nodes, group_id, chosen.0, chosen.1, child_w, child_h)?;
    Ok((chosen.0.round(), chosen.1.round()))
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

    fn simple_add_node(
        id: Option<&str>,
        kind: CanvasNodeType,
        val: &str,
        color: Option<&str>,
        group: Option<&str>,
    ) -> CanvasOp {
        CanvasOp::AddNode {
            id: id.map(str::to_string),
            kind,
            text_or_file_or_url: val.to_string(),
            label: None,
            color: color.map(str::to_string),
            group: group.map(str::to_string),
            subpath: None,
            x: None,
            y: None,
            width: None,
            height: None,
        }
    }

    #[test]
    fn apply_canvas_ops_auto_layout_non_overlapping_and_deterministic() {
        let ops = vec![
            CanvasOp::Create,
            simple_add_node(None, CanvasNodeType::Text, "First", Some("1"), None),
            simple_add_node(
                Some("node-b"),
                CanvasNodeType::File,
                "Projects/Spec.md",
                None,
                None,
            ),
            simple_add_node(
                None,
                CanvasNodeType::Link,
                "https://obsidian.md",
                None,
                None,
            ),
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
        // Integer JSON Canvas coordinates check (no `.0` floats)
        assert!(out1.contains("\"width\": 280"));
        assert!(!out1.contains("\"width\": 280.0"));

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
                simple_add_node(Some("a"), CanvasNodeType::Text, "Alpha", None, None),
                simple_add_node(Some("b"), CanvasNodeType::Text, "Beta", None, None),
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

        let doc_init = parse_canvas(&initial).unwrap();
        let edge_id = doc_init.edges[0].id.clone();

        let edge_updated = apply_canvas_ops(
            Some(&initial),
            &[
                CanvasOp::UpdateEdge {
                    id: edge_id,
                    label: Some("depends".into()),
                    color: Some("2".into()),
                    from_side: Some(CanvasSide::Bottom),
                    to_side: None,
                },
                CanvasOp::MoveNode {
                    id: "b".into(),
                    x: 500.0,
                    y: 220.0,
                },
                CanvasOp::ResizeNode {
                    id: "a".into(),
                    width: 360.0,
                    height: 180.0,
                },
            ],
        )
        .unwrap();
        let doc_mid = parse_canvas(&edge_updated).unwrap();
        assert_eq!(doc_mid.edges[0].label.as_deref(), Some("depends"));
        assert_eq!(doc_mid.edges[0].color.as_deref(), Some("2"));
        assert_eq!(doc_mid.edges[0].from_side, Some(CanvasSide::Bottom));
        assert_eq!(doc_mid.nodes[0].width, 360.0);
        assert_eq!(doc_mid.nodes[1].x, 500.0);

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
                simple_add_node(Some("grp"), CanvasNodeType::Group, "Sprint", None, None),
                simple_add_node(
                    Some("c1"),
                    CanvasNodeType::Text,
                    "Task 1",
                    None,
                    Some("grp"),
                ),
                simple_add_node(
                    Some("c2"),
                    CanvasNodeType::Text,
                    "Task 2",
                    None,
                    Some("grp"),
                ),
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
                simple_add_node(Some("grp"), CanvasNodeType::Group, "Cluster", None, None),
                simple_add_node(Some("c1"), CanvasNodeType::Text, "Card 1", None, None),
                simple_add_node(Some("c2"), CanvasNodeType::Text, "Card 2", None, None),
                simple_add_node(Some("c3"), CanvasNodeType::Text, "Card 3", None, None),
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

    #[test]
    fn parse_canvas_rejects_duplicate_ids_and_preserves_unknown_side() {
        let dup_node = r#"{"nodes":[{"id":"n1","type":"text","x":0,"y":0,"width":10,"height":10},{"id":"n1","type":"text","x":20,"y":0,"width":10,"height":10}]}"#;
        assert!(parse_canvas(dup_node).is_err());
        let dup_edge = r#"{"nodes":[{"id":"a","type":"text","x":0,"y":0,"width":10,"height":10},{"id":"b","type":"text","x":20,"y":0,"width":10,"height":10}],"edges":[{"id":"e1","fromNode":"a","toNode":"b"},{"id":"e1","fromNode":"b","toNode":"a"}]}"#;
        assert!(parse_canvas(dup_edge).is_err());

        let unknown_side = r#"{"nodes":[],"edges":[{"id":"e1","fromNode":"a","toNode":"b","fromSide":"diagonal"}]}"#;
        let doc = parse_canvas(unknown_side).unwrap();
        assert_eq!(
            doc.edges[0].from_side,
            Some(CanvasSide::Unknown("diagonal".to_string()))
        );
    }
}
