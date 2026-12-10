use crate::error::{VaultError, VaultResult};
use crate::parsers::lz_string;
use jiff::Timestamp;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

const EXCALIDRAW_BANNER: &str = "==⚠  Switch to EXCALIDRAW VIEW in the MORE OPTIONS menu of this document. ⚠== You can decompress Drawing data with the command palette: 'Decompress current Excalidraw file'. For more info check in plugin settings under 'Saving'";

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

static WIKILINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[\[([^\[\]\n]+)\]\]").expect("valid wikilink regex"));
static MD_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[[^\[\]\n]*\]\(([^()\s\n]+)\)").expect("valid md link regex"));
static BANNER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^==⚠\s*Switch to EXCALIDRAW VIEW[^\n]*==[^\n]*\n?")
        .expect("valid banner regex")
});

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

fn default_scene_type() -> String {
    "excalidraw".to_string()
}

fn default_scene_version() -> u32 {
    2
}

fn default_stroke_color() -> String {
    "#1e1e1e".to_string()
}

fn default_bg_color() -> String {
    "transparent".to_string()
}

fn default_fill_style() -> String {
    "solid".to_string()
}

fn default_stroke_width() -> f64 {
    2.0
}

fn default_stroke_style() -> String {
    "solid".to_string()
}

fn default_roughness() -> f64 {
    1.0
}

fn default_opacity() -> f64 {
    100.0
}

fn default_element_version() -> u32 {
    1
}

/// Reference to a bound element stored in `ExcalidrawElement::bound_elements`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundElementRef {
    pub id: String,
    #[serde(rename = "type")]
    pub element_type: String,
}

/// Binding descriptor for arrow/line start and end anchors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementBinding {
    #[serde(rename = "elementId")]
    pub element_id: String,
    #[serde(default)]
    pub focus: f64,
    #[serde(default)]
    pub gap: f64,
    #[serde(
        rename = "fixedPoint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub fixed_point: Option<[f64; 2]>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Lossless Excalidraw scene representation preserving unknown fields in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExcalidrawScene {
    #[serde(rename = "type", default = "default_scene_type")]
    pub scene_type: String,
    #[serde(default = "default_scene_version")]
    pub version: u32,
    #[serde(default)]
    pub source: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub elements: Vec<ExcalidrawElement>,
    #[serde(
        rename = "appState",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub app_state: BTreeMap<String, serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub files: BTreeMap<String, serde_json::Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for ExcalidrawScene {
    fn default() -> Self {
        let mut app_state = BTreeMap::new();
        app_state.insert(
            "viewBackgroundColor".to_string(),
            serde_json::Value::String("#ffffff".to_string()),
        );
        Self {
            scene_type: default_scene_type(),
            version: default_scene_version(),
            source: "https://excalidraw.com".to_string(),
            elements: Vec::new(),
            app_state,
            files: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Lossless Excalidraw element preserving all standard fields and unknown properties in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExcalidrawElement {
    pub id: String,
    #[serde(rename = "type")]
    pub element_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub x: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub y: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub width: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub height: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub angle: f64,
    #[serde(rename = "strokeColor", default = "default_stroke_color")]
    pub stroke_color: String,
    #[serde(rename = "backgroundColor", default = "default_bg_color")]
    pub background_color: String,
    #[serde(rename = "fillStyle", default = "default_fill_style")]
    pub fill_style: String,
    #[serde(rename = "strokeWidth", default = "default_stroke_width")]
    pub stroke_width: f64,
    #[serde(rename = "strokeStyle", default = "default_stroke_style")]
    pub stroke_style: String,
    #[serde(default = "default_roughness")]
    pub roughness: f64,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(
        rename = "groupIds",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub group_ids: Vec<String>,
    #[serde(rename = "frameId", default)]
    pub frame_id: Option<String>,
    #[serde(default)]
    pub index: Option<String>,
    #[serde(default)]
    pub roundness: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub seed: i64,
    #[serde(default = "default_element_version")]
    pub version: u32,
    #[serde(
        rename = "versionNonce",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub version_nonce: i64,
    #[serde(
        rename = "isDeleted",
        default,
        deserialize_with = "deserialize_null_default"
    )]
    pub is_deleted: bool,
    #[serde(rename = "boundElements", default)]
    pub bound_elements: Option<Vec<BoundElementRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<i64>,
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(
        rename = "originalText",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub original_text: Option<String>,
    #[serde(rename = "fontSize", default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(
        rename = "fontFamily",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub font_family: Option<u32>,
    #[serde(rename = "textAlign", default, skip_serializing_if = "Option::is_none")]
    pub text_align: Option<String>,
    #[serde(
        rename = "verticalAlign",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub vertical_align: Option<String>,
    #[serde(
        rename = "containerId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub container_id: Option<String>,
    #[serde(
        rename = "lineHeight",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub line_height: Option<f64>,
    #[serde(
        rename = "autoResize",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_resize: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    #[serde(
        rename = "startBinding",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub start_binding: Option<ElementBinding>,
    #[serde(
        rename = "endBinding",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub end_binding: Option<ElementBinding>,
    #[serde(
        rename = "startArrowhead",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub start_arrowhead: Option<String>,
    #[serde(
        rename = "endArrowhead",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub end_arrowhead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elbowed: Option<bool>,
    #[serde(rename = "fileId", default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for ExcalidrawElement {
    fn default() -> Self {
        Self {
            id: String::new(),
            element_type: "rectangle".to_string(),
            x: 0.0,
            y: 0.0,
            width: 160.0,
            height: 80.0,
            angle: 0.0,
            stroke_color: default_stroke_color(),
            background_color: default_bg_color(),
            fill_style: default_fill_style(),
            stroke_width: default_stroke_width(),
            stroke_style: default_stroke_style(),
            roughness: default_roughness(),
            opacity: default_opacity(),
            group_ids: Vec::new(),
            frame_id: None,
            index: None,
            roundness: None,
            seed: 1,
            version: 1,
            version_nonce: 1,
            is_deleted: false,
            bound_elements: None,
            updated: None,
            link: None,
            locked: false,
            text: None,
            original_text: None,
            font_size: None,
            font_family: None,
            text_align: None,
            vertical_align: None,
            container_id: None,
            line_height: None,
            auto_resize: None,
            points: None,
            start_binding: None,
            end_binding: None,
            start_arrowhead: None,
            end_arrowhead: None,
            elbowed: None,
            file_id: None,
            name: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Parsed representation of an `.excalidraw` or `.excalidraw.md` file.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedExcalidraw {
    pub rel_path: String,
    pub is_markdown_wrapper: bool,
    pub compressed: bool,
    pub back_of_note: String,
    pub frontmatter: Option<String>,
    pub embedded_files: BTreeMap<String, String>,
    pub element_links: BTreeMap<String, String>,
    pub scene: ExcalidrawScene,
    pub graph: ExcalidrawSemanticGraph,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticFrame {
    pub id: String,
    pub name: String,
    pub member_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticNode {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub frame_id: Option<String>,
    pub group_ids: Vec<String>,
    pub link: Option<String>,
    pub embedded_file: Option<String>,
    pub label_inferred: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeDirection {
    Forward,
    Backward,
    Bidirectional,
    Undirected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub direction: EdgeDirection,
    pub label: Option<String>,
    pub inferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticText {
    pub id: String,
    pub text: String,
    pub frame_id: Option<String>,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcalidrawChunk {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcalidrawSemanticGraph {
    pub frames: Vec<SemanticFrame>,
    pub nodes: Vec<SemanticNode>,
    pub edges: Vec<SemanticEdge>,
    pub standalone_text: Vec<SemanticText>,
    pub vault_links: Vec<String>,
    pub mermaid: String,
    pub chunks: Vec<ExcalidrawChunk>,
}

/// Declarative node specification for creating or patching Excalidraw diagrams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcalidrawNodeSpec {
    pub id: Option<String>,
    pub kind: String,
    pub label: String,
    pub frame: Option<String>,
    pub link: Option<String>,
    pub color: Option<String>,
}

/// Declarative edge specification for creating or patching Excalidraw diagrams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcalidrawEdgeSpec {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub bidirectional: Option<bool>,
}

/// Patch operations applicable to an existing `.excalidraw.md` diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExcalidrawPatchOp {
    AddFrame { name: String },
    AddNode(ExcalidrawNodeSpec),
    UpdateLabel { target: String, new_label: String },
    AddEdge(ExcalidrawEdgeSpec),
    DeleteElement { target: String },
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn next_u64() -> u64 {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = Timestamp::now().as_nanosecond() as u64;
    // SplitMix64 avalanche
    let mut z = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn next_nonce() -> i64 {
    ((next_u64() & 0x7FFF_FFFF) as i64).max(1)
}

fn next_id(prefix: &str) -> String {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut v = next_u64();
    let mut suffix = String::with_capacity(8);
    for _ in 0..8 {
        suffix.push(ALPHABET[(v % 62) as usize] as char);
        v /= 62;
    }
    if prefix.is_empty() {
        suffix
    } else {
        format!("{prefix}_{suffix}")
    }
}

fn fractional_index_for(seq: usize) -> String {
    if seq < 10 {
        format!("a{seq}")
    } else if seq < 36 {
        let ch = (b'A' + (seq - 10) as u8) as char;
        format!("a{ch}")
    } else if seq < 62 {
        let ch = (b'a' + (seq - 36) as u8) as char;
        format!("a{ch}")
    } else {
        let rem = seq - 62;
        format!("b{rem:04}")
    }
}

fn next_fractional_index(existing_max: Option<&str>) -> String {
    let Some(max) = existing_max else {
        return "a0".to_string();
    };
    const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    // Increment the last character in base62 if below 'z', otherwise append '0' (Wait: appending '0' is > max!)
    // Actually in ASCII: max + "0" is always strictly greater than max!
    // Even cleaner: if max is short (e.g. "a3"), bump the last digit if < 'z'; else append "1".
    let bytes = max.as_bytes();
    if let Some(&last) = bytes.last()
        && let Some(pos) = DIGITS.iter().position(|&b| b == last)
        && pos + 1 < DIGITS.len()
    {
        let mut next = max[..max.len() - 1].to_string();
        next.push(DIGITS[pos + 1] as char);
        if next.as_str() > max {
            return next;
        }
    }
    format!("{max}1")
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn from_element(el: &ExcalidrawElement) -> Self {
        let x = if el.width >= 0.0 {
            el.x
        } else {
            el.x + el.width
        };
        let y = if el.height >= 0.0 {
            el.y
        } else {
            el.y + el.height
        };
        Self {
            x,
            y,
            w: el.width.abs(),
            h: el.height.abs(),
        }
    }

    fn center(self) -> (f64, f64) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    fn area(self) -> f64 {
        self.w * self.h
    }

    fn contains_point(self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn dist_to_point(self, px: f64, py: f64) -> f64 {
        let cx = px.clamp(self.x, self.x + self.w);
        let cy = py.clamp(self.y, self.y + self.h);
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    }
}

fn dist(ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt()
}

fn arrow_endpoints(el: &ExcalidrawElement) -> ((f64, f64), (f64, f64)) {
    if let Some(pts) = &el.points
        && let (Some(first), Some(last)) = (pts.first(), pts.last())
    {
        return (
            (el.x + first[0], el.y + first[1]),
            (el.x + last[0], el.y + last[1]),
        );
    }
    ((el.x, el.y), (el.x + el.width, el.y + el.height))
}

fn arrow_midpoint(el: &ExcalidrawElement) -> (f64, f64) {
    if let Some(pts) = &el.points {
        if pts.len() >= 2 {
            let mut total_len = 0.0;
            for pair in pts.windows(2) {
                total_len += dist(pair[0][0], pair[0][1], pair[1][0], pair[1][1]);
            }
            if total_len > 0.0 {
                let half = total_len * 0.5;
                let mut acc = 0.0;
                for pair in pts.windows(2) {
                    let seg = dist(pair[0][0], pair[0][1], pair[1][0], pair[1][1]);
                    if acc + seg >= half && seg > 0.0 {
                        let t = (half - acc) / seg;
                        let mx = pair[0][0] + (pair[1][0] - pair[0][0]) * t;
                        let my = pair[0][1] + (pair[1][1] - pair[0][1]) * t;
                        return (el.x + mx, el.y + my);
                    }
                    acc += seg;
                }
            }
            let first = pts[0];
            let last = pts[pts.len() - 1];
            return (
                el.x + (first[0] + last[0]) * 0.5,
                el.y + (first[1] + last[1]) * 0.5,
            );
        } else if pts.len() == 1 {
            return (el.x + pts[0][0], el.y + pts[0][1]);
        }
    }
    (el.x + el.width * 0.5, el.y + el.height * 0.5)
}

fn is_shape_node_type(kind: &str) -> bool {
    matches!(
        kind,
        "rectangle" | "ellipse" | "diamond" | "image" | "embeddable" | "iframe"
    )
}

fn extract_link_target(raw_link: &str) -> Option<String> {
    let trimmed = raw_link.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("data:")
    {
        return None;
    }
    let inner = trimmed
        .strip_prefix("![[")
        .or_else(|| trimmed.strip_prefix("[["))
        .and_then(|s| s.strip_suffix("]]"))
        .unwrap_or(trimmed);
    let no_alias = inner.split('|').next().unwrap_or(inner).trim();
    let no_heading = no_alias.split('#').next().unwrap_or(no_alias).trim();
    if no_heading.is_empty() {
        None
    } else {
        Some(no_heading.to_string())
    }
}

fn collect_links_from_text(text: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    let mut push_target = |candidate: &str| {
        if let Some(target) = extract_link_target(candidate)
            && seen.insert(target.clone())
        {
            out.push(target);
        }
    };

    for cap in WIKILINK_RE.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            push_target(m.as_str());
        }
    }
    for cap in MD_LINK_RE.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            push_target(m.as_str());
        }
    }
}

fn sanitize_mermaid_id(raw: &str, idx: usize) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('n');
    out.push('_');
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.len() <= 2 {
        format!("n_{idx}")
    } else {
        out
    }
}

fn escape_mermaid_label(label: &str) -> String {
    let collapsed = label.replace("\r\n", " ").replace('\n', " ");
    let trimmed = collapsed.trim();
    let escaped = trimmed.replace('"', "'").replace('|', "/");
    if escaped.is_empty() {
        "node".to_string()
    } else {
        escaped
    }
}

fn format_edge_text(
    from_label: &str,
    to_label: &str,
    direction: EdgeDirection,
    edge_label: Option<&str>,
) -> String {
    let lbl = edge_label.map(str::trim).filter(|s| !s.is_empty());
    match (direction, lbl) {
        (EdgeDirection::Forward, Some(l)) => format!("[{from_label}] --({l})--> [{to_label}]"),
        (EdgeDirection::Forward, None) => format!("[{from_label}] --> [{to_label}]"),
        (EdgeDirection::Backward, Some(l)) => format!("[{from_label}] <--({l})-- [{to_label}]"),
        (EdgeDirection::Backward, None) => format!("[{from_label}] <-- [{to_label}]"),
        (EdgeDirection::Bidirectional, Some(l)) => {
            format!("[{from_label}] <--({l})--> [{to_label}]")
        }
        (EdgeDirection::Bidirectional, None) => format!("[{from_label}] <--> [{to_label}]"),
        (EdgeDirection::Undirected, Some(l)) => format!("[{from_label}] --({l})-- [{to_label}]"),
        (EdgeDirection::Undirected, None) => format!("[{from_label}] --- [{to_label}]"),
    }
}

/// Builds the semantic graph projection from an `ExcalidrawScene` and extracted metadata.
pub fn build_semantic_graph(
    scene: &ExcalidrawScene,
    embedded_files: &BTreeMap<String, String>,
    element_links: &BTreeMap<String, String>,
    back_of_note: &str,
) -> ExcalidrawSemanticGraph {
    let active: Vec<&ExcalidrawElement> =
        scene.elements.iter().filter(|el| !el.is_deleted).collect();

    let mut frame_elements: Vec<&ExcalidrawElement> = Vec::new();
    let mut shape_elements: Vec<&ExcalidrawElement> = Vec::new();
    let mut text_elements: Vec<&ExcalidrawElement> = Vec::new();
    let mut connector_elements: Vec<&ExcalidrawElement> = Vec::new();

    for &el in &active {
        match el.element_type.as_str() {
            "frame" | "magicframe" => frame_elements.push(el),
            "text" => text_elements.push(el),
            "arrow" | "line" => connector_elements.push(el),
            kind if is_shape_node_type(kind) => shape_elements.push(el),
            _ => {}
        }
    }

    let shape_by_id: HashMap<&str, &ExcalidrawElement> = shape_elements
        .iter()
        .map(|&el| (el.id.as_str(), el))
        .collect();
    let text_by_id: HashMap<&str, &ExcalidrawElement> = text_elements
        .iter()
        .map(|&el| (el.id.as_str(), el))
        .collect();
    let connector_ids: HashSet<&str> = connector_elements
        .iter()
        .map(|&el| el.id.as_str())
        .collect();
    let frame_ids: HashSet<&str> = frame_elements.iter().map(|&el| el.id.as_str()).collect();

    // Step 1: Explicit text bindings via containerId or boundElements
    let mut text_bound_to: HashMap<&str, &str> = HashMap::new(); // text_id -> container_id
    let mut explicit_labels: HashMap<&str, Vec<String>> = HashMap::new(); // container_id -> texts
    let mut inferred_labels: HashMap<&str, Vec<String>> = HashMap::new();

    for &t in &text_elements {
        if let Some(cid) = t.container_id.as_deref()
            && (shape_by_id.contains_key(cid) || connector_ids.contains(cid))
        {
            text_bound_to.insert(t.id.as_str(), cid);
            if let Some(txt) = t.text.as_deref() {
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    explicit_labels
                        .entry(cid)
                        .or_default()
                        .push(trimmed.to_string());
                }
            }
        }
    }

    // Reverse check boundElements on shapes and connectors
    for &container in shape_elements.iter().chain(connector_elements.iter()) {
        if let Some(bounds) = &container.bound_elements {
            for b in bounds {
                if b.element_type == "text"
                    && !text_bound_to.contains_key(b.id.as_str())
                    && let Some(&t) = text_by_id.get(b.id.as_str())
                {
                    text_bound_to.insert(t.id.as_str(), container.id.as_str());
                    if let Some(txt) = t.text.as_deref() {
                        let trimmed = txt.trim();
                        if !trimmed.is_empty() {
                            explicit_labels
                                .entry(container.id.as_str())
                                .or_default()
                                .push(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }

    // Step 2: Spatial containment fallback for unbound text (smallest enclosing shape),
    // then ~28px arrow midpoint fallback.
    let arrow_midpoints: Vec<(&ExcalidrawElement, (f64, f64))> = connector_elements
        .iter()
        .map(|&c| (c, arrow_midpoint(c)))
        .collect();

    for &t in &text_elements {
        if text_bound_to.contains_key(t.id.as_str()) {
            continue;
        }
        let raw_txt = t.text.as_deref().unwrap_or("").trim();
        if raw_txt.is_empty() {
            continue;
        }
        let t_rect = Rect::from_element(t);
        let (tcx, tcy) = t_rect.center();

        // Smallest enclosing unlabeled shape
        let mut best_shape: Option<(&str, f64)> = None;
        for &s in &shape_elements {
            if explicit_labels.contains_key(s.id.as_str()) {
                continue;
            }
            let s_rect = Rect::from_element(s);
            if s_rect.contains_point(tcx, tcy) {
                let area = s_rect.area();
                if best_shape.is_none_or(|(_, best_area)| area < best_area) {
                    best_shape = Some((s.id.as_str(), area));
                }
            }
        }
        if let Some((sid, _)) = best_shape {
            text_bound_to.insert(t.id.as_str(), sid);
            inferred_labels
                .entry(sid)
                .or_default()
                .push(raw_txt.to_string());
            continue;
        }

        // ~28px arrow midpoint fallback
        let mut best_arrow: Option<(&str, f64)> = None;
        for &(c, (mx, my)) in &arrow_midpoints {
            if explicit_labels.contains_key(c.id.as_str()) {
                continue;
            }
            let center_d = dist(tcx, tcy, mx, my);
            let box_d = t_rect.dist_to_point(mx, my);
            let d = if center_d <= 28.0 {
                center_d
            } else if t_rect.h <= 60.0 && box_d <= 28.0 {
                box_d
            } else {
                continue;
            };
            if best_arrow.is_none_or(|(_, best_d)| d < best_d) {
                best_arrow = Some((c.id.as_str(), d));
            }
        }
        if let Some((aid, _)) = best_arrow {
            text_bound_to.insert(t.id.as_str(), aid);
            inferred_labels
                .entry(aid)
                .or_default()
                .push(raw_txt.to_string());
        }
    }

    // Step 3: Build SemanticNodes
    let mut nodes: Vec<SemanticNode> = Vec::with_capacity(shape_elements.len());
    for &s in &shape_elements {
        let mut label_inferred = false;
        let label = if let Some(parts) = explicit_labels.get(s.id.as_str()) {
            parts.join("\n")
        } else if let Some(parts) = inferred_labels.get(s.id.as_str()) {
            label_inferred = true;
            parts.join("\n")
        } else if let Some(name) = s.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            name.to_string()
        } else if let Some(fid) = &s.file_id {
            if let Some(target) = embedded_files.get(fid) {
                label_inferred = true;
                extract_link_target(target).unwrap_or_else(|| target.clone())
            } else {
                label_inferred = true;
                s.id.clone()
            }
        } else {
            label_inferred = true;
            s.id.clone()
        };

        let link = s
            .link
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .or_else(|| element_links.get(&s.id).cloned());

        let embedded_file = s
            .file_id
            .as_ref()
            .and_then(|fid| embedded_files.get(fid).cloned());

        let frame_id = s
            .frame_id
            .as_ref()
            .filter(|fid| frame_ids.contains(fid.as_str()))
            .cloned();

        nodes.push(SemanticNode {
            id: s.id.clone(),
            kind: s.element_type.clone(),
            label,
            frame_id,
            group_ids: s.group_ids.clone(),
            link,
            embedded_file,
            label_inferred,
        });
    }

    let node_label_by_id: HashMap<&str, &str> = nodes
        .iter()
        .map(|n| (n.id.as_str(), n.label.as_str()))
        .collect();

    // Step 4: Resolve edges (startBinding/endBinding + 24px endpoint spatial snap fallback)
    let snap_endpoint = |px: f64, py: f64| -> Option<String> {
        let mut best: Option<(&str, f64, f64)> = None;
        for &s in &shape_elements {
            let rect = Rect::from_element(s);
            let d = rect.dist_to_point(px, py);
            if d <= 24.0 {
                let area = rect.area();
                if best.is_none_or(|(_, bd, ba)| d < bd || ((d - bd).abs() < 1e-6 && area < ba)) {
                    best = Some((s.id.as_str(), d, area));
                }
            }
        }
        best.map(|(id, _, _)| id.to_string())
    };

    let mut edges: Vec<SemanticEdge> = Vec::new();
    for &c in &connector_elements {
        let is_line = c.element_type == "line";
        let (start_pt, end_pt) = arrow_endpoints(c);

        let from_res: Option<(String, bool)> = c
            .start_binding
            .as_ref()
            .filter(|b| shape_by_id.contains_key(b.element_id.as_str()))
            .map(|b| (b.element_id.clone(), false))
            .or_else(|| snap_endpoint(start_pt.0, start_pt.1).map(|id| (id, true)));

        let to_res: Option<(String, bool)> = c
            .end_binding
            .as_ref()
            .filter(|b| shape_by_id.contains_key(b.element_id.as_str()))
            .map(|b| (b.element_id.clone(), false))
            .or_else(|| snap_endpoint(end_pt.0, end_pt.1).map(|id| (id, true)));

        let (Some((from_id, from_inferred)), Some((to_id, to_inferred))) = (from_res, to_res)
        else {
            continue;
        };

        // Decorative lines without bindings and with identical endpoint snap are skipped
        if is_line && c.start_binding.is_none() && c.end_binding.is_none() && from_id == to_id {
            continue;
        }

        let has_start_head = c
            .start_arrowhead
            .as_deref()
            .is_some_and(|a| !a.is_empty() && a != "none");
        let has_end_head = c
            .end_arrowhead
            .as_deref()
            .is_some_and(|a| !a.is_empty() && a != "none");

        let direction = match (has_start_head, has_end_head) {
            (false, true) => EdgeDirection::Forward,
            (true, false) => EdgeDirection::Backward,
            (true, true) => EdgeDirection::Bidirectional,
            (false, false) => EdgeDirection::Undirected,
        };

        let label = explicit_labels
            .get(c.id.as_str())
            .or_else(|| inferred_labels.get(c.id.as_str()))
            .map(|parts| parts.join(" "))
            .filter(|s| !s.trim().is_empty());

        edges.push(SemanticEdge {
            id: c.id.clone(),
            from: from_id,
            to: to_id,
            direction,
            label,
            inferred: from_inferred || to_inferred,
        });
    }

    // Step 5: Standalone text
    let mut standalone_text: Vec<SemanticText> = Vec::new();
    for &t in &text_elements {
        if text_bound_to.contains_key(t.id.as_str()) {
            continue;
        }
        let txt = t.text.as_deref().unwrap_or("").trim();
        if txt.is_empty() {
            continue;
        }
        let link = t
            .link
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .or_else(|| element_links.get(&t.id).cloned());
        let frame_id = t
            .frame_id
            .as_ref()
            .filter(|fid| frame_ids.contains(fid.as_str()))
            .cloned();
        standalone_text.push(SemanticText {
            id: t.id.clone(),
            text: txt.to_string(),
            frame_id,
            link,
        });
    }

    // Step 6: Build SemanticFrames
    let mut frames: Vec<SemanticFrame> = Vec::with_capacity(frame_elements.len());
    for &f in &frame_elements {
        let mut member_ids: Vec<String> = Vec::new();
        for n in &nodes {
            if n.frame_id.as_deref() == Some(f.id.as_str()) {
                member_ids.push(n.id.clone());
            }
        }
        for st in &standalone_text {
            if st.frame_id.as_deref() == Some(f.id.as_str()) {
                member_ids.push(st.id.clone());
            }
        }
        let name = f
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&f.id)
            .to_string();
        frames.push(SemanticFrame {
            id: f.id.clone(),
            name,
            member_ids,
        });
    }

    // Step 7: Collect all vault_links
    let mut link_seen: HashSet<String> = HashSet::new();
    let mut vault_links: Vec<String> = Vec::new();
    for &el in &active {
        if let Some(txt) = &el.text {
            collect_links_from_text(txt, &mut link_seen, &mut vault_links);
        }
        if let Some(link) = &el.link {
            collect_links_from_text(link, &mut link_seen, &mut vault_links);
            if let Some(target) = extract_link_target(link)
                && link_seen.insert(target.clone())
            {
                vault_links.push(target);
            }
        }
    }
    for link in element_links.values() {
        collect_links_from_text(link, &mut link_seen, &mut vault_links);
        if let Some(target) = extract_link_target(link)
            && link_seen.insert(target.clone())
        {
            vault_links.push(target);
        }
    }
    for target_raw in embedded_files.values() {
        collect_links_from_text(target_raw, &mut link_seen, &mut vault_links);
        if let Some(target) = extract_link_target(target_raw)
            && link_seen.insert(target.clone())
        {
            vault_links.push(target);
        }
    }
    collect_links_from_text(back_of_note, &mut link_seen, &mut vault_links);

    // Step 8: Generate compact Mermaid flowchart TD projection
    let mut mermaid_ids: HashMap<&str, String> = HashMap::new();
    let mut used_mids: HashSet<String> = HashSet::new();
    for (idx, n) in nodes.iter().enumerate() {
        let mut mid = sanitize_mermaid_id(&n.id, idx);
        while !used_mids.insert(mid.clone()) {
            mid = format!("{mid}_{idx}");
        }
        mermaid_ids.insert(n.id.as_str(), mid);
    }

    let mut mermaid = String::from("flowchart TD\n");
    let mut emitted_in_frame: HashSet<&str> = HashSet::new();
    for (fidx, frame) in frames.iter().enumerate() {
        let frame_nodes: Vec<&SemanticNode> = nodes
            .iter()
            .filter(|n| n.frame_id.as_deref() == Some(frame.id.as_str()))
            .collect();
        if frame_nodes.is_empty() {
            continue;
        }
        let sub_id = sanitize_mermaid_id(&frame.id, fidx);
        let sub_label = escape_mermaid_label(&frame.name);
        mermaid.push_str(&format!("  subgraph {sub_id}[\"{sub_label}\"]\n"));
        for n in frame_nodes {
            emitted_in_frame.insert(n.id.as_str());
            let mid = &mermaid_ids[n.id.as_str()];
            let lbl = escape_mermaid_label(&n.label);
            mermaid.push_str(&format!("    {mid}[\"{lbl}\"]\n"));
        }
        mermaid.push_str("  end\n");
    }
    for n in &nodes {
        if emitted_in_frame.contains(n.id.as_str()) {
            continue;
        }
        let mid = &mermaid_ids[n.id.as_str()];
        let lbl = escape_mermaid_label(&n.label);
        mermaid.push_str(&format!("  {mid}[\"{lbl}\"]\n"));
    }
    for e in &edges {
        let Some(from_mid) = mermaid_ids.get(e.from.as_str()) else {
            continue;
        };
        let Some(to_mid) = mermaid_ids.get(e.to.as_str()) else {
            continue;
        };
        let lbl_part = e
            .label
            .as_deref()
            .map(escape_mermaid_label)
            .filter(|s| !s.is_empty());
        let line = match (e.direction, lbl_part) {
            (EdgeDirection::Forward, Some(l)) => format!("  {from_mid} -->|{l}| {to_mid}\n"),
            (EdgeDirection::Forward, None) => format!("  {from_mid} --> {to_mid}\n"),
            (EdgeDirection::Backward, Some(l)) => format!("  {to_mid} -->|{l}| {from_mid}\n"),
            (EdgeDirection::Backward, None) => format!("  {to_mid} --> {from_mid}\n"),
            (EdgeDirection::Bidirectional, Some(l)) => {
                format!("  {from_mid} <-->|{l}| {to_mid}\n")
            }
            (EdgeDirection::Bidirectional, None) => format!("  {from_mid} <--> {to_mid}\n"),
            (EdgeDirection::Undirected, Some(l)) => format!("  {from_mid} ---|{l}| {to_mid}\n"),
            (EdgeDirection::Undirected, None) => format!("  {from_mid} --- {to_mid}\n"),
        };
        mermaid.push_str(&line);
    }

    // Step 9: Semantic chunks (frame, unframed groups/components, standalone text, back-of-note)
    let mut chunks: Vec<ExcalidrawChunk> = Vec::new();
    let mut covered_edges: HashSet<usize> = HashSet::new();

    for frame in &frames {
        let frame_node_ids: HashSet<&str> = nodes
            .iter()
            .filter(|n| n.frame_id.as_deref() == Some(frame.id.as_str()))
            .map(|n| n.id.as_str())
            .collect();
        let frame_texts: Vec<&SemanticText> = standalone_text
            .iter()
            .filter(|t| t.frame_id.as_deref() == Some(frame.id.as_str()))
            .collect();

        if frame_node_ids.is_empty() && frame_texts.is_empty() {
            continue;
        }

        let mut parts: Vec<String> = Vec::new();
        let mut nodes_in_edges: HashSet<&str> = HashSet::new();
        for (eidx, e) in edges.iter().enumerate() {
            if frame_node_ids.contains(e.from.as_str()) || frame_node_ids.contains(e.to.as_str()) {
                let from_lbl = node_label_by_id
                    .get(e.from.as_str())
                    .copied()
                    .unwrap_or(&e.from);
                let to_lbl = node_label_by_id
                    .get(e.to.as_str())
                    .copied()
                    .unwrap_or(&e.to);
                parts.push(format_edge_text(
                    from_lbl,
                    to_lbl,
                    e.direction,
                    e.label.as_deref(),
                ));
                nodes_in_edges.insert(e.from.as_str());
                nodes_in_edges.insert(e.to.as_str());
                covered_edges.insert(eidx);
            }
        }
        for n in &nodes {
            if n.frame_id.as_deref() == Some(frame.id.as_str())
                && !nodes_in_edges.contains(n.id.as_str())
            {
                parts.push(format!("[{}]", n.label));
            }
        }
        for st in frame_texts {
            parts.push(st.text.clone());
        }

        let title = format!("Frame: {}", frame.name);
        let text = format!("{title} | {}", parts.join("; "));
        chunks.push(ExcalidrawChunk { title, text });
    }

    // Unframed nodes: partition into connected components via edges + shared group_ids
    let unframed_nodes: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.frame_id.is_none())
        .map(|(i, _)| i)
        .collect();

    if !unframed_nodes.is_empty() {
        let mut node_idx_by_id: HashMap<&str, usize> = HashMap::new();
        for &ni in &unframed_nodes {
            node_idx_by_id.insert(nodes[ni].id.as_str(), ni);
        }

        let mut adj: HashMap<usize, Vec<usize>> = HashMap::new();
        for &ni in &unframed_nodes {
            adj.entry(ni).or_default();
        }
        for e in &edges {
            if let (Some(&u), Some(&v)) = (
                node_idx_by_id.get(e.from.as_str()),
                node_idx_by_id.get(e.to.as_str()),
            ) {
                adj.entry(u).or_default().push(v);
                adj.entry(v).or_default().push(u);
            }
        }
        let mut by_group: HashMap<&str, Vec<usize>> = HashMap::new();
        for &ni in &unframed_nodes {
            for gid in &nodes[ni].group_ids {
                by_group.entry(gid.as_str()).or_default().push(ni);
            }
        }
        for members in by_group.values() {
            for pair in members.windows(2) {
                adj.entry(pair[0]).or_default().push(pair[1]);
                adj.entry(pair[1]).or_default().push(pair[0]);
            }
        }

        let mut visited: HashSet<usize> = HashSet::new();
        for &start in &unframed_nodes {
            if !visited.insert(start) {
                continue;
            }
            let mut comp: Vec<usize> = Vec::new();
            let mut q: VecDeque<usize> = VecDeque::new();
            q.push_back(start);
            while let Some(cur) = q.pop_front() {
                comp.push(cur);
                if let Some(neighbors) = adj.get(&cur) {
                    for &nxt in neighbors {
                        if visited.insert(nxt) {
                            q.push_back(nxt);
                        }
                    }
                }
            }
            comp.sort_unstable();
            let comp_ids: HashSet<&str> = comp.iter().map(|&i| nodes[i].id.as_str()).collect();
            let mut parts: Vec<String> = Vec::new();
            let mut nodes_in_edges: HashSet<&str> = HashSet::new();

            for (eidx, e) in edges.iter().enumerate() {
                if !covered_edges.contains(&eidx)
                    && (comp_ids.contains(e.from.as_str()) || comp_ids.contains(e.to.as_str()))
                {
                    let from_lbl = node_label_by_id
                        .get(e.from.as_str())
                        .copied()
                        .unwrap_or(&e.from);
                    let to_lbl = node_label_by_id
                        .get(e.to.as_str())
                        .copied()
                        .unwrap_or(&e.to);
                    parts.push(format_edge_text(
                        from_lbl,
                        to_lbl,
                        e.direction,
                        e.label.as_deref(),
                    ));
                    nodes_in_edges.insert(e.from.as_str());
                    nodes_in_edges.insert(e.to.as_str());
                    covered_edges.insert(eidx);
                }
            }
            for &ni in &comp {
                let n = &nodes[ni];
                if !nodes_in_edges.contains(n.id.as_str()) {
                    parts.push(format!("[{}]", n.label));
                }
            }

            let first_label = &nodes[comp[0]].label;
            let title = if comp.len() == 1 && nodes[comp[0]].group_ids.is_empty() {
                format!("Node: {first_label}")
            } else {
                format!("Component: {first_label}")
            };
            let text = format!("{title} | {}", parts.join("; "));
            chunks.push(ExcalidrawChunk { title, text });
        }
    }

    let unframed_texts: Vec<&str> = standalone_text
        .iter()
        .filter(|t| t.frame_id.is_none())
        .map(|t| t.text.as_str())
        .collect();
    if !unframed_texts.is_empty() {
        chunks.push(ExcalidrawChunk {
            title: "Annotations".to_string(),
            text: unframed_texts.join("\n"),
        });
    }

    if !back_of_note.trim().is_empty() {
        chunks.push(ExcalidrawChunk {
            title: "Back of Note".to_string(),
            text: back_of_note.trim().to_string(),
        });
    }

    ExcalidrawSemanticGraph {
        frames,
        nodes,
        edges,
        standalone_text,
        vault_links,
        mermaid,
        chunks,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdSubsection {
    None,
    TextElements,
    ElementLinks,
    EmbeddedFiles,
    Drawing,
}

fn split_frontmatter(normalized: &str) -> (Option<String>, &str) {
    let Some(after_open) = normalized
        .strip_prefix("---\n")
        .or_else(|| normalized.strip_prefix("---\r\n"))
    else {
        return (None, normalized);
    };

    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed == "---" || trimmed == "..." {
            let fm = after_open[..offset].trim_end_matches(['\r', '\n']);
            let rest = &after_open[offset + line.len()..];
            return (Some(fm.to_string()), rest);
        }
        offset += line.len();
    }
    (None, normalized)
}

fn strip_excalidraw_banner(raw: &str) -> String {
    let without_banner = BANNER_RE.replace_all(raw, "");
    without_banner.trim().to_string()
}

fn parse_fence_open(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start();
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    Some((ch, count, info))
}

fn is_fence_close(line: &str, ch: char, min_len: usize) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn parse_heading_title(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim();
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some((hashes as u8, rest.trim()))
}

struct ExtractedMdParts {
    frontmatter: Option<String>,
    back_of_note: String,
    element_links: BTreeMap<String, String>,
    embedded_files: BTreeMap<String, String>,
    compressed: bool,
    payload: String,
}

fn extract_excalidraw_md_parts(raw: &str) -> VaultResult<ExtractedMdParts> {
    let normalized = raw.replace("\r\n", "\n");
    let (frontmatter, body) = split_frontmatter(&normalized);

    let lines: Vec<&str> = body.split('\n').collect();
    let mut fence: Option<(char, usize)> = None;
    let mut excalidraw_data_line: Option<usize> = None;
    let mut drawing_line_fallback: Option<usize> = None;

    for (idx, &line) in lines.iter().enumerate() {
        if let Some((fch, flen)) = fence {
            if is_fence_close(line, fch, flen) {
                fence = None;
            }
            continue;
        }
        if let Some((fch, flen, info)) = parse_fence_open(line) {
            let info_lower = info.to_ascii_lowercase();
            if drawing_line_fallback.is_none()
                && (info_lower == "compressed-json" || info_lower == "json")
            {
                // Walk backwards slightly for a Drawing heading or %%
                let mut start = idx;
                for back in (0..idx).rev() {
                    let t = lines[back].trim();
                    if t.is_empty() || t == "%%" {
                        start = back;
                        continue;
                    }
                    if let Some((_, title)) = parse_heading_title(t)
                        && title.eq_ignore_ascii_case("drawing")
                    {
                        start = back;
                    }
                    break;
                }
                drawing_line_fallback = Some(start);
            }
            fence = Some((fch, flen));
            continue;
        }
        if let Some((level, title)) = parse_heading_title(line)
            && level <= 2
            && title.eq_ignore_ascii_case("excalidraw data")
        {
            excalidraw_data_line = Some(idx);
            break;
        }
    }

    let split_line = excalidraw_data_line
        .or(drawing_line_fallback)
        .ok_or_else(|| {
            VaultError::validation("missing '# Excalidraw Data' or Excalidraw Drawing JSON block")
        })?;

    // Exclude an immediately preceding `%%` opener from back_of_note
    let mut back_end = split_line;
    while back_end > 0 {
        let prev = lines[back_end - 1].trim();
        if prev.is_empty() || prev == "%%" {
            back_end -= 1;
        } else {
            break;
        }
    }
    let back_of_note = strip_excalidraw_banner(&lines[..back_end].join("\n"));

    // Parse Excalidraw Data section
    let mut subsection = MdSubsection::None;
    let mut element_links: BTreeMap<String, String> = BTreeMap::new();
    let mut embedded_files: BTreeMap<String, String> = BTreeMap::new();
    let mut drawing_block: Option<(bool, String)> = None;
    let mut fallback_block: Option<(bool, String)> = None;

    let mut i = split_line;
    while i < lines.len() {
        let line = lines[i];
        if let Some((fch, flen, info)) = parse_fence_open(line) {
            let info_lower = info.to_ascii_lowercase();
            let mut block_lines: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() && !is_fence_close(lines[i], fch, flen) {
                block_lines.push(lines[i]);
                i += 1;
            }
            if info_lower == "compressed-json" || info_lower == "json" {
                let is_compressed = info_lower == "compressed-json";
                let body_str = block_lines.join("\n");
                if subsection == MdSubsection::Drawing {
                    drawing_block = Some((is_compressed, body_str));
                } else {
                    fallback_block = Some((is_compressed, body_str));
                }
            }
            i += 1;
            continue;
        }

        let trimmed = line.trim();
        if trimmed == "%%" || trimmed.is_empty() {
            i += 1;
            continue;
        }

        if let Some((level, title)) = parse_heading_title(trimmed)
            && level <= 3
        {
            let lower = title.to_ascii_lowercase();
            subsection = match lower.as_str() {
                "text elements" => MdSubsection::TextElements,
                "element links" => MdSubsection::ElementLinks,
                "embedded files" => MdSubsection::EmbeddedFiles,
                "drawing" => MdSubsection::Drawing,
                "excalidraw data" => MdSubsection::None,
                _ => MdSubsection::None,
            };
            i += 1;
            continue;
        }

        match subsection {
            MdSubsection::ElementLinks => {
                if let Some((id, target)) = trimmed.split_once(':') {
                    let id = id.trim();
                    let target = target.trim();
                    if !id.is_empty() && !target.is_empty() {
                        element_links.insert(id.to_string(), target.to_string());
                    }
                }
            }
            MdSubsection::EmbeddedFiles => {
                if let Some((id, target)) = trimmed.split_once(':') {
                    let id = id.trim();
                    let target = target.trim();
                    if !id.is_empty() && !target.is_empty() {
                        embedded_files.insert(id.to_string(), target.to_string());
                    }
                }
            }
            MdSubsection::TextElements | MdSubsection::Drawing | MdSubsection::None => {}
        }

        i += 1;
    }

    let (compressed, payload) = drawing_block
        .or(fallback_block)
        .ok_or_else(|| VaultError::validation("missing Excalidraw Drawing JSON block"))?;

    Ok(ExtractedMdParts {
        frontmatter,
        back_of_note,
        element_links,
        embedded_files,
        compressed,
        payload,
    })
}

/// Parses an `.excalidraw` JSON file or `.excalidraw.md` Obsidian wrapper into a lossless
/// `ExcalidrawScene` and its extracted `ExcalidrawSemanticGraph`.
pub fn parse_excalidraw(rel_path: &str, raw: &str) -> VaultResult<ParsedExcalidraw> {
    let lower_path = rel_path.to_ascii_lowercase();
    let trimmed = raw.trim_start();
    let is_raw_json = (lower_path.ends_with(".excalidraw")
        && !lower_path.ends_with(".excalidraw.md"))
        || (!lower_path.ends_with(".excalidraw.md") && trimmed.starts_with('{'));

    if is_raw_json {
        let scene: ExcalidrawScene = serde_json::from_str(trimmed).map_err(|e| {
            VaultError::validation(format!("invalid Excalidraw JSON in {rel_path}: {e}"))
        })?;
        let mut element_links = BTreeMap::new();
        for el in &scene.elements {
            if !el.is_deleted
                && let Some(link) = el.link.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                element_links.insert(el.id.clone(), link.to_string());
            }
        }
        let embedded_files = BTreeMap::new();
        let graph = build_semantic_graph(&scene, &embedded_files, &element_links, "");
        return Ok(ParsedExcalidraw {
            rel_path: rel_path.to_string(),
            is_markdown_wrapper: false,
            compressed: false,
            back_of_note: String::new(),
            frontmatter: None,
            embedded_files,
            element_links,
            scene,
            graph,
        });
    }

    let mut parts = extract_excalidraw_md_parts(raw)?;
    let json_text = if parts.compressed {
        lz_string::decompress_from_base64(&parts.payload)?
    } else {
        parts.payload.clone()
    };

    let scene: ExcalidrawScene = serde_json::from_str(&json_text).map_err(|e| {
        VaultError::validation(format!("invalid Excalidraw scene JSON in {rel_path}: {e}"))
    })?;

    // Merge element.link from active elements if not already present in ## Element Links
    for el in &scene.elements {
        if !el.is_deleted
            && let Some(link) = el.link.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            parts
                .element_links
                .entry(el.id.clone())
                .or_insert_with(|| link.to_string());
        }
    }

    let graph = build_semantic_graph(
        &scene,
        &parts.embedded_files,
        &parts.element_links,
        &parts.back_of_note,
    );

    Ok(ParsedExcalidraw {
        rel_path: rel_path.to_string(),
        is_markdown_wrapper: true,
        compressed: parts.compressed,
        back_of_note: parts.back_of_note,
        frontmatter: parts.frontmatter,
        embedded_files: parts.embedded_files,
        element_links: parts.element_links,
        scene,
        graph,
    })
}

fn estimate_node_size(kind: &str, label: &str) -> (f64, f64) {
    let lines: Vec<&str> = label.lines().collect();
    let line_count = lines.len().max(1);
    let max_chars = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    let mut w = (max_chars as f64 * 10.5 + 48.0).clamp(140.0, 420.0);
    let mut h = (line_count as f64 * 26.0 + 34.0).clamp(64.0, 260.0);
    if kind == "diamond" {
        w = (w * 1.25).max(160.0);
        h = (h * 1.35).max(90.0);
    }
    (w, h)
}

fn estimate_text_size(text: &str, font_size: f64) -> (f64, f64) {
    let lines: Vec<&str> = text.lines().collect();
    let line_count = lines.len().max(1);
    let max_chars = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let w = (max_chars as f64 * font_size * 0.62).max(20.0);
    let h = line_count as f64 * font_size * 1.25;
    (w, h)
}

fn make_shape_and_text(
    spec: &ExcalidrawNodeSpec,
    id: String,
    bounds: Rect,
    frame_id: Option<String>,
    shape_index: String,
    text_index: Option<String>,
    now: i64,
) -> (ExcalidrawElement, Option<ExcalidrawElement>) {
    let Rect { x, y, w, h } = bounds;
    let kind = if spec.kind.trim().is_empty() {
        "rectangle".to_string()
    } else {
        spec.kind.trim().to_string()
    };
    let stroke_color = spec
        .color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("#1e1e1e")
        .to_string();

    let roundness = match kind.as_str() {
        "rectangle" => Some(serde_json::json!({ "type": 3 })),
        "diamond" | "ellipse" => Some(serde_json::json!({ "type": 2 })),
        _ => None,
    };

    let mut bound_elements: Vec<BoundElementRef> = Vec::new();
    let trimmed_label = spec.label.trim();
    let text_el = if !trimmed_label.is_empty() {
        let tid = next_id("txt");
        bound_elements.push(BoundElementRef {
            id: tid.clone(),
            element_type: "text".to_string(),
        });
        let font_size = 18.0;
        let (tw, th) = estimate_text_size(trimmed_label, font_size);
        Some(ExcalidrawElement {
            id: tid,
            element_type: "text".to_string(),
            x: x + (w - tw) * 0.5,
            y: y + (h - th) * 0.5,
            width: tw,
            height: th,
            stroke_color: stroke_color.clone(),
            frame_id: frame_id.clone(),
            index: text_index,
            seed: next_nonce(),
            version: 1,
            version_nonce: next_nonce(),
            updated: Some(now),
            text: Some(trimmed_label.to_string()),
            original_text: Some(trimmed_label.to_string()),
            font_size: Some(font_size),
            font_family: Some(1),
            text_align: Some("center".to_string()),
            vertical_align: Some("middle".to_string()),
            container_id: Some(id.clone()),
            line_height: Some(1.25),
            auto_resize: Some(true),
            ..Default::default()
        })
    } else {
        None
    };

    let shape = ExcalidrawElement {
        id,
        element_type: kind,
        x,
        y,
        width: w,
        height: h,
        stroke_color,
        frame_id,
        index: Some(shape_index),
        roundness,
        seed: next_nonce(),
        version: 1,
        version_nonce: next_nonce(),
        bound_elements: if bound_elements.is_empty() {
            None
        } else {
            Some(bound_elements)
        },
        updated: Some(now),
        link: spec
            .link
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        ..Default::default()
    };

    (shape, text_el)
}

fn anchor_points_between(
    from: &ExcalidrawElement,
    to: &ExcalidrawElement,
) -> ((f64, f64), (f64, f64)) {
    let fc_x = from.x + from.width * 0.5;
    let fc_y = from.y + from.height * 0.5;
    let tc_x = to.x + to.width * 0.5;
    let tc_y = to.y + to.height * 0.5;

    let dx = tc_x - fc_x;
    let dy = tc_y - fc_y;

    if dy.abs() >= dx.abs() {
        if dy >= 0.0 {
            ((fc_x, from.y + from.height + 4.0), (tc_x, to.y - 4.0))
        } else {
            ((fc_x, from.y - 4.0), (tc_x, to.y + to.height + 4.0))
        }
    } else if dx >= 0.0 {
        ((from.x + from.width + 4.0, fc_y), (to.x - 4.0, tc_y))
    } else {
        ((from.x - 4.0, fc_y), (to.x + to.width + 4.0, tc_y))
    }
}

fn rect_borders_intersect_box(
    rect: (f64, f64, f64, f64),
    bx: f64,
    by: f64,
    bw: f64,
    bh: f64,
    margin: f64,
) -> bool {
    let (rx, ry, rw, rh) = rect;
    let x0 = bx - margin;
    let y0 = by - margin;
    let x1 = bx + bw + margin;
    let y1 = by + bh + margin;

    let rx0 = rx.min(rx + rw);
    let rx1 = rx.max(rx + rw);
    let ry0 = ry.min(ry + rh);
    let ry1 = ry.max(ry + rh);

    let hits_left = rx0 >= x0 && rx0 <= x1 && y1 >= ry0 && y0 <= ry1;
    let hits_right = rx1 >= x0 && rx1 <= x1 && y1 >= ry0 && y0 <= ry1;
    let hits_top = ry0 >= y0 && ry0 <= y1 && x1 >= rx0 && x0 <= rx1;
    let hits_bottom = ry1 >= y0 && ry1 <= y1 && x1 >= rx0 && x0 <= rx1;
    hits_left || hits_right || hits_top || hits_bottom
}

fn place_arrow_label_avoiding_frames(
    start_pt: (f64, f64),
    end_pt: (f64, f64),
    tw: f64,
    th: f64,
    frame_rects: &[(f64, f64, f64, f64)],
) -> (f64, f64) {
    let dx = end_pt.0 - start_pt.0;
    let dy = end_pt.1 - start_pt.1;
    let default_center = (start_pt.0 + dx * 0.5, start_pt.1 + dy * 0.5);
    if frame_rects.is_empty() {
        return default_center;
    }

    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let nx = -dy / len;
    let ny = dx / len;
    let perp = th * 0.75 + 6.0;

    for t in [0.5_f64, 0.35, 0.65, 0.28, 0.72] {
        for offset in [0.0_f64, perp, -perp] {
            let cx = start_pt.0 + dx * t + nx * offset;
            let cy = start_pt.1 + dy * t + ny * offset;
            let bx = cx - tw * 0.5;
            let by = cy - th * 0.5;
            if !frame_rects
                .iter()
                .any(|&fr| rect_borders_intersect_box(fr, bx, by, tw, th, 4.0))
            {
                return (cx, cy);
            }
        }
    }

    default_center
}

fn make_edge_elements(
    from_el: &mut ExcalidrawElement,
    to_el: &mut ExcalidrawElement,
    spec: &ExcalidrawEdgeSpec,
    arrow_index: String,
    label_index: Option<String>,
    now: i64,
    frame_rects: &[(f64, f64, f64, f64)],
) -> (ExcalidrawElement, Option<ExcalidrawElement>) {
    let arrow_id = next_id("arr");
    let (start_pt, end_pt) = anchor_points_between(from_el, to_el);
    let dx = end_pt.0 - start_pt.0;
    let dy = end_pt.1 - start_pt.1;

    let mut arrow_bounds: Vec<BoundElementRef> = Vec::new();
    let label_el = spec
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|lbl| {
            let tid = next_id("txt");
            arrow_bounds.push(BoundElementRef {
                id: tid.clone(),
                element_type: "text".to_string(),
            });
            let font_size = 16.0;
            let (tw, th) = estimate_text_size(lbl, font_size);
            let (mx, my) = place_arrow_label_avoiding_frames(start_pt, end_pt, tw, th, frame_rects);
            ExcalidrawElement {
                id: tid,
                element_type: "text".to_string(),
                x: mx - tw * 0.5,
                y: my - th * 0.5,
                width: tw,
                height: th,
                frame_id: from_el
                    .frame_id
                    .clone()
                    .filter(|f| to_el.frame_id.as_ref() == Some(f)),
                index: label_index,
                seed: next_nonce(),
                version: 1,
                version_nonce: next_nonce(),
                updated: Some(now),
                text: Some(lbl.to_string()),
                original_text: Some(lbl.to_string()),
                font_size: Some(font_size),
                font_family: Some(1),
                text_align: Some("center".to_string()),
                vertical_align: Some("middle".to_string()),
                container_id: Some(arrow_id.clone()),
                line_height: Some(1.25),
                auto_resize: Some(true),
                ..Default::default()
            }
        });

    let arrow = ExcalidrawElement {
        id: arrow_id.clone(),
        element_type: "arrow".to_string(),
        x: start_pt.0,
        y: start_pt.1,
        width: dx.abs(),
        height: dy.abs(),
        frame_id: from_el
            .frame_id
            .clone()
            .filter(|f| to_el.frame_id.as_ref() == Some(f)),
        index: Some(arrow_index),
        roundness: Some(serde_json::json!({ "type": 2 })),
        seed: next_nonce(),
        version: 1,
        version_nonce: next_nonce(),
        bound_elements: if arrow_bounds.is_empty() {
            None
        } else {
            Some(arrow_bounds)
        },
        updated: Some(now),
        points: Some(vec![[0.0, 0.0], [dx, dy]]),
        start_binding: Some(ElementBinding {
            element_id: from_el.id.clone(),
            focus: 0.0,
            gap: 4.0,
            fixed_point: None,
            extra: BTreeMap::new(),
        }),
        end_binding: Some(ElementBinding {
            element_id: to_el.id.clone(),
            focus: 0.0,
            gap: 4.0,
            fixed_point: None,
            extra: BTreeMap::new(),
        }),
        start_arrowhead: if spec.bidirectional == Some(true) {
            Some("arrow".to_string())
        } else {
            None
        },
        end_arrowhead: Some("arrow".to_string()),
        ..Default::default()
    };

    let bound_ref = BoundElementRef {
        id: arrow_id,
        element_type: "arrow".to_string(),
    };
    from_el
        .bound_elements
        .get_or_insert_with(Vec::new)
        .push(bound_ref.clone());
    if from_el.id != to_el.id {
        to_el
            .bound_elements
            .get_or_insert_with(Vec::new)
            .push(bound_ref);
    }

    (arrow, label_el)
}

fn render_excalidraw_md(
    frontmatter: Option<&str>,
    back_of_note: &str,
    embedded_files: &BTreeMap<String, String>,
    scene: &ExcalidrawScene,
    compress: bool,
) -> VaultResult<String> {
    let mut out = String::new();

    // Frontmatter
    if let Some(fm) = frontmatter {
        out.push_str("---\n");
        out.push_str(fm.trim_matches('\n'));
        out.push_str("\n---\n");
    } else {
        out.push_str("---\n\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n\n---\n");
    }

    out.push_str(EXCALIDRAW_BANNER);
    out.push('\n');

    let trimmed_bon = back_of_note.trim();
    if !trimmed_bon.is_empty() {
        out.push('\n');
        out.push_str(trimmed_bon);
        out.push('\n');
    }

    out.push_str("\n# Excalidraw Data\n");

    // ## Text Elements
    out.push_str("## Text Elements\n");
    for el in &scene.elements {
        if !el.is_deleted
            && el.element_type == "text"
            && let Some(txt) = el.text.as_deref()
        {
            let cleaned = txt.trim_end_matches(['\r', '\n']);
            if !cleaned.is_empty() {
                out.push_str(&format!("{cleaned} ^{}\n\n", el.id));
            }
        }
    }

    // ## Element Links
    let mut links: BTreeMap<String, String> = BTreeMap::new();
    for el in &scene.elements {
        if !el.is_deleted
            && let Some(link) = el.link.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            links.insert(el.id.clone(), link.to_string());
        }
    }
    if !links.is_empty() {
        out.push_str("## Element Links\n");
        for (id, target) in &links {
            out.push_str(&format!("{id}: {target}\n"));
        }
        out.push('\n');
    }

    // ## Embedded Files
    if !embedded_files.is_empty() {
        out.push_str("## Embedded Files\n");
        for (fid, target) in embedded_files {
            out.push_str(&format!("{fid}: {target}\n"));
        }
        out.push('\n');
    }

    // ## Drawing inside %% ... %%
    out.push_str("%%\n## Drawing\n");
    if compress {
        let json_str = serde_json::to_string(scene).map_err(|e| {
            VaultError::internal(format!("failed to serialize Excalidraw scene: {e}"))
        })?;
        let compressed = lz_string::compress_to_base64(&json_str);
        let wrapped = lz_string::wrap_256(&compressed);
        out.push_str("```compressed-json\n");
        out.push_str(&wrapped);
        out.push_str("\n```\n%%\n");
    } else {
        let json_pretty = serde_json::to_string_pretty(scene).map_err(|e| {
            VaultError::internal(format!("failed to serialize Excalidraw scene: {e}"))
        })?;
        out.push_str("```json\n");
        out.push_str(&json_pretty);
        out.push_str("\n```\n%%\n");
    }

    Ok(out)
}

fn resolve_node_spec_ref(
    target: &str,
    id_to_idx: &HashMap<String, usize>,
    elements: &[ExcalidrawElement],
    explicit_labels: &HashMap<String, String>,
) -> VaultResult<usize> {
    if let Some(&idx) = id_to_idx.get(target)
        && !elements[idx].is_deleted
    {
        return Ok(idx);
    }
    let target_trimmed = target.trim();
    let mut matches: Vec<usize> = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        if el.is_deleted || !is_shape_node_type(&el.element_type) {
            continue;
        }
        if explicit_labels
            .get(&el.id)
            .is_some_and(|l| l == target_trimmed)
            || el.name.as_deref().map(str::trim) == Some(target_trimmed)
        {
            matches.push(idx);
        }
    }
    match matches.len() {
        0 => Err(VaultError::not_found(format!(
            "target node '{target}' not found in Excalidraw scene"
        ))),
        1 => Ok(matches[0]),
        _ => Err(VaultError::ambiguous(format!(
            "target label '{target}' matches multiple Excalidraw nodes"
        ))),
    }
}

fn resolve_patch_target(
    target: &str,
    id_to_idx: &HashMap<String, usize>,
    elements: &[ExcalidrawElement],
    bound_labels: &HashMap<String, String>,
    active_bound_text_ids: &HashSet<String>,
) -> VaultResult<usize> {
    if let Some(&idx) = id_to_idx.get(target) {
        if elements[idx].is_deleted {
            return Err(VaultError::not_found(format!(
                "target element '{target}' is deleted"
            )));
        }
        return Ok(idx);
    }

    let target_trimmed = target.trim();
    let mut matches: Vec<usize> = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        if el.is_deleted {
            continue;
        }
        // Treat a shape/connector and its bound text element as one logical element.
        if el.element_type == "text" && active_bound_text_ids.contains(&el.id) {
            continue;
        }
        let matched = bound_labels
            .get(&el.id)
            .is_some_and(|l| l == target_trimmed)
            || el.name.as_deref().map(str::trim) == Some(target_trimmed)
            || (el.element_type == "text"
                && el.text.as_deref().map(str::trim) == Some(target_trimmed));
        if matched {
            matches.push(idx);
        }
    }

    match matches.len() {
        0 => Err(VaultError::not_found(format!(
            "target element '{target}' not found"
        ))),
        1 => Ok(matches[0]),
        _ => Err(VaultError::ambiguous(format!(
            "target label '{target}' matches multiple elements"
        ))),
    }
}

/// Creates a complete `.excalidraw.md` document from declarative frames, nodes, and edges
/// with automatic layered/grid layout, bidirectional bindings, fractional indexing, and
/// synced Obsidian Markdown sections.
pub fn create_excalidraw_md(
    title: &str,
    nodes: &[ExcalidrawNodeSpec],
    edges: &[ExcalidrawEdgeSpec],
    frames: &[String],
    back_of_note: Option<&str>,
    compress: bool,
) -> VaultResult<String> {
    let now = now_ms();
    let mut scene = ExcalidrawScene::default();
    if !title.trim().is_empty() {
        scene.app_state.insert(
            "name".to_string(),
            serde_json::Value::String(title.trim().to_string()),
        );
    }

    // Collect frame names (including any frame referenced on nodes that wasn't listed explicitly)
    let mut frame_names: Vec<String> = Vec::new();
    let mut frame_id_by_name: HashMap<String, String> = HashMap::new();
    for fname in frames {
        let trimmed = fname.trim();
        if !trimmed.is_empty() && !frame_id_by_name.contains_key(trimmed) {
            let fid = next_id("frm");
            frame_id_by_name.insert(trimmed.to_string(), fid);
            frame_names.push(trimmed.to_string());
        }
    }
    for n in nodes {
        if let Some(fname) = n.frame.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && !frame_id_by_name.contains_key(fname)
        {
            let fid = next_id("frm");
            frame_id_by_name.insert(fname.to_string(), fid);
            frame_names.push(fname.to_string());
        }
    }

    // Assign IDs and sizes for nodes
    let mut node_ids: Vec<String> = Vec::with_capacity(nodes.len());
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut node_sizes: Vec<(f64, f64)> = Vec::with_capacity(nodes.len());
    let mut id_to_pos: HashMap<String, usize> = HashMap::new();
    let mut label_to_positions: HashMap<String, Vec<usize>> = HashMap::new();

    for (i, spec) in nodes.iter().enumerate() {
        let nid = if let Some(custom) = &spec.id {
            let trimmed = custom.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
                return Err(VaultError::validation(format!(
                    "invalid Excalidraw node id: '{custom}'"
                )));
            }
            trimmed.to_string()
        } else {
            next_id("node")
        };
        if !seen_ids.insert(nid.clone()) {
            return Err(VaultError::conflict(format!(
                "duplicate Excalidraw node id '{nid}'"
            )));
        }
        id_to_pos.insert(nid.clone(), i);
        if !spec.label.trim().is_empty() {
            label_to_positions
                .entry(spec.label.trim().to_string())
                .or_default()
                .push(i);
        }
        node_sizes.push(estimate_node_size(&spec.kind, &spec.label));
        node_ids.push(nid);
    }

    // Resolve edges to node indices so we can compute layered layout
    let resolve_ref = |target: &str| -> VaultResult<usize> {
        if let Some(&idx) = id_to_pos.get(target) {
            return Ok(idx);
        }
        if let Some(list) = label_to_positions.get(target) {
            return match list.len() {
                1 => Ok(list[0]),
                _ => Err(VaultError::ambiguous(format!(
                    "edge endpoint '{target}' matches multiple nodes"
                ))),
            };
        }
        Err(VaultError::not_found(format!(
            "edge endpoint '{target}' not found"
        )))
    };

    let mut resolved_edges: Vec<(usize, usize)> = Vec::with_capacity(edges.len());
    let mut out_adj: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut in_deg: Vec<usize> = vec![0; nodes.len()];
    for e in edges {
        let u = resolve_ref(&e.from)?;
        let v = resolve_ref(&e.to)?;
        resolved_edges.push((u, v));
        if u != v {
            out_adj[u].push(v);
            in_deg[v] += 1;
        }
    }

    // Compute topological layer per node (Kahn's algorithm with cycle fallback)
    let mut layer: Vec<usize> = vec![0; nodes.len()];
    let mut q: VecDeque<usize> = VecDeque::new();
    let mut rem_in = in_deg.clone();
    for (i, &deg) in rem_in.iter().enumerate() {
        if deg == 0 {
            q.push_back(i);
        }
    }
    let mut visited_count = 0usize;
    while let Some(u) = q.pop_front() {
        visited_count += 1;
        for &v in &out_adj[u] {
            layer[v] = layer[v].max(layer[u] + 1);
            rem_in[v] -= 1;
            if rem_in[v] == 0 {
                q.push_back(v);
            }
        }
    }
    if visited_count < nodes.len() {
        // Cycle fallback: place remaining nodes incrementally
        for i in 0..nodes.len() {
            if rem_in[i] > 0 {
                for &v in &out_adj[i] {
                    if rem_in[v] > 0 {
                        layer[v] = layer[v].max(layer[i] + 1);
                    }
                }
            }
        }
    }

    // Position nodes grouped by frame (or unframed block)
    let mut coords: Vec<(f64, f64)> = vec![(0.0, 0.0); nodes.len()];
    let mut buckets: Vec<(Option<String>, Vec<usize>)> = Vec::new();
    for fname in &frame_names {
        let members: Vec<usize> = (0..nodes.len())
            .filter(|&i| nodes[i].frame.as_deref().map(str::trim) == Some(fname.as_str()))
            .collect();
        buckets.push((Some(fname.clone()), members));
    }
    let unframed: Vec<usize> = (0..nodes.len())
        .filter(|&i| {
            nodes[i]
                .frame
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        })
        .collect();
    if !unframed.is_empty() {
        buckets.push((None, unframed));
    }

    let mut frame_boxes: BTreeMap<String, (f64, f64, f64, f64)> = BTreeMap::new();
    let mut cursor_x = 100.0;
    let base_y = 100.0;
    let h_gap = 100.0;
    let v_gap = 100.0;

    for (bucket_frame, members) in buckets {
        if members.is_empty() {
            if let Some(fname) = bucket_frame {
                let pad = 40.0;
                frame_boxes.insert(fname, (cursor_x - pad, base_y, 280.0, 200.0));
                cursor_x += 280.0 + 180.0;
            }
            continue;
        }

        // Group bucket members by layer (if edges exist) or clean grid
        let has_internal_layers = members.iter().any(|&i| layer[i] > 0) && !edges.is_empty();
        let mut rows: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        if has_internal_layers {
            for &m in &members {
                rows.entry(layer[m]).or_default().push(m);
            }
        } else {
            let cols = (members.len() as f64).sqrt().ceil().max(1.0) as usize;
            for (pos, &m) in members.iter().enumerate() {
                rows.entry(pos / cols).or_default().push(m);
            }
        }

        let mut max_row_width = 0.0_f64;
        for row_members in rows.values() {
            let row_w: f64 = row_members.iter().map(|&m| node_sizes[m].0).sum::<f64>()
                + (row_members.len().saturating_sub(1) as f64) * h_gap;
            max_row_width = max_row_width.max(row_w);
        }

        let mut y = base_y + if bucket_frame.is_some() { 50.0 } else { 0.0 };
        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;

        for row_members in rows.values() {
            let row_w: f64 = row_members.iter().map(|&m| node_sizes[m].0).sum::<f64>()
                + (row_members.len().saturating_sub(1) as f64) * h_gap;
            let mut x = cursor_x + (max_row_width - row_w) * 0.5;
            let mut row_h = 0.0_f64;
            for &m in row_members {
                let (w, h) = node_sizes[m];
                coords[m] = (x, y);
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w);
                max_y = max_y.max(y + h);
                x += w + h_gap;
                row_h = row_h.max(h);
            }
            y += row_h + v_gap;
        }

        if let Some(fname) = bucket_frame {
            let pad = 40.0;
            let fx = min_x - pad;
            let fy = min_y - 52.0;
            let fw = (max_x - min_x) + pad * 2.0;
            let fh = (max_y - min_y) + 52.0 + pad;
            frame_boxes.insert(fname, (fx, fy, fw, fh));
            // Reserve 180px open corridor between adjacent frame borders (next frame shifts left by `pad`).
            cursor_x = fx + fw + 180.0 + pad;
        } else {
            cursor_x += max_row_width + 180.0;
        }
    }

    // Create frame elements first
    let mut seq = 0usize;
    let mut next_seq_idx = || {
        let s = fractional_index_for(seq);
        seq += 1;
        s
    };

    for fname in &frame_names {
        let fid = frame_id_by_name[fname].clone();
        let (fx, fy, fw, fh) = frame_boxes
            .get(fname)
            .copied()
            .unwrap_or((60.0, 60.0, 320.0, 220.0));
        scene.elements.push(ExcalidrawElement {
            id: fid,
            element_type: "frame".to_string(),
            x: fx,
            y: fy,
            width: fw,
            height: fh,
            index: Some(next_seq_idx()),
            seed: next_nonce(),
            version: 1,
            version_nonce: next_nonce(),
            updated: Some(now),
            name: Some(fname.clone()),
            ..Default::default()
        });
    }

    // Create shape + bound text elements
    let mut shape_element_indices: Vec<usize> = Vec::with_capacity(nodes.len());
    for (i, spec) in nodes.iter().enumerate() {
        let (x, y) = coords[i];
        let (w, h) = node_sizes[i];
        let fid = spec
            .frame
            .as_deref()
            .map(str::trim)
            .and_then(|f| frame_id_by_name.get(f))
            .cloned();
        let shape_idx = next_seq_idx();
        let text_idx = if spec.label.trim().is_empty() {
            None
        } else {
            Some(next_seq_idx())
        };
        let (shape, maybe_text) = make_shape_and_text(
            spec,
            node_ids[i].clone(),
            Rect { x, y, w, h },
            fid,
            shape_idx,
            text_idx,
            now,
        );
        let vec_idx = scene.elements.len();
        scene.elements.push(shape);
        shape_element_indices.push(vec_idx);
        if let Some(t) = maybe_text {
            scene.elements.push(t);
        }
    }

    let all_frame_rects: Vec<(f64, f64, f64, f64)> = frame_boxes.values().copied().collect();

    // Create edge elements and link boundElements bidirectionally
    for (e_spec, &(u, v)) in edges.iter().zip(resolved_edges.iter()) {
        let from_vec_idx = shape_element_indices[u];
        let to_vec_idx = shape_element_indices[v];
        let arrow_idx = next_seq_idx();
        let lbl_idx = e_spec
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|_| next_seq_idx());

        let (arrow, maybe_lbl) = if from_vec_idx == to_vec_idx {
            let mut dummy = scene.elements[from_vec_idx].clone();
            let mut from_el = scene.elements[from_vec_idx].clone();
            let res = make_edge_elements(
                &mut from_el,
                &mut dummy,
                e_spec,
                arrow_idx,
                lbl_idx,
                now,
                &all_frame_rects,
            );
            scene.elements[from_vec_idx] = from_el;
            res
        } else {
            let (first, second) = if from_vec_idx < to_vec_idx {
                let (left, right) = scene.elements.split_at_mut(to_vec_idx);
                (&mut left[from_vec_idx], &mut right[0])
            } else {
                let (left, right) = scene.elements.split_at_mut(from_vec_idx);
                (&mut right[0], &mut left[to_vec_idx])
            };
            if from_vec_idx < to_vec_idx {
                make_edge_elements(
                    first,
                    second,
                    e_spec,
                    arrow_idx,
                    lbl_idx,
                    now,
                    &all_frame_rects,
                )
            } else {
                make_edge_elements(
                    second,
                    first,
                    e_spec,
                    arrow_idx,
                    lbl_idx,
                    now,
                    &all_frame_rects,
                )
            }
        };

        scene.elements.push(arrow);
        if let Some(lbl) = maybe_lbl {
            scene.elements.push(lbl);
        }
    }

    render_excalidraw_md(
        None,
        back_of_note.unwrap_or(""),
        &BTreeMap::new(),
        &scene,
        compress,
    )
}

/// Patches an existing `.excalidraw.md` document with declarative operations,
/// preserving existing layout, compression mode, frontmatter, and unknown fields.
pub fn patch_excalidraw_md(
    raw: &str,
    ops: &[ExcalidrawPatchOp],
    back_of_note: Option<&str>,
) -> VaultResult<String> {
    let mut parsed = parse_excalidraw("patch.excalidraw.md", raw)?;
    if !parsed.is_markdown_wrapper {
        return Err(VaultError::validation(
            "patch_excalidraw_md requires an .excalidraw.md document",
        ));
    }
    let now = now_ms();
    let new_back = back_of_note
        .map(|s| s.to_string())
        .unwrap_or(parsed.back_of_note);

    let mut max_index = parsed
        .scene
        .elements
        .iter()
        .filter_map(|e| e.index.as_deref())
        .max()
        .map(str::to_string);

    let mut alloc_index = || {
        let next = next_fractional_index(max_index.as_deref());
        max_index = Some(next.clone());
        next
    };

    for op in ops {
        // Rebuild quick lookup maps before each op
        let mut id_to_idx: HashMap<String, usize> = HashMap::new();
        let mut active_ids: HashSet<String> = HashSet::new();
        let mut text_by_id: HashMap<String, &str> = HashMap::new();
        for (idx, el) in parsed.scene.elements.iter().enumerate() {
            id_to_idx.insert(el.id.clone(), idx);
            if !el.is_deleted {
                active_ids.insert(el.id.clone());
                if el.element_type == "text"
                    && let Some(txt) = el.text.as_deref()
                {
                    text_by_id.insert(el.id.clone(), txt);
                }
            }
        }

        let mut active_bound_text_ids: HashSet<String> = HashSet::new();
        let mut label_parts: HashMap<String, Vec<String>> = HashMap::new();
        for el in &parsed.scene.elements {
            if el.is_deleted {
                continue;
            }
            if el.element_type == "text"
                && let Some(cid) = el.container_id.as_deref()
                && active_ids.contains(cid)
            {
                active_bound_text_ids.insert(el.id.clone());
                if let Some(txt) = el.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    label_parts
                        .entry(cid.to_string())
                        .or_default()
                        .push(txt.to_string());
                }
            }
        }
        for el in &parsed.scene.elements {
            if el.is_deleted {
                continue;
            }
            if let Some(bounds) = &el.bound_elements {
                for b in bounds {
                    if b.element_type == "text"
                        && active_bound_text_ids.insert(b.id.clone())
                        && let Some(txt) = text_by_id
                            .get(&b.id)
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                    {
                        label_parts
                            .entry(el.id.clone())
                            .or_default()
                            .push(txt.to_string());
                    }
                }
            }
        }
        let bound_labels: HashMap<String, String> = label_parts
            .into_iter()
            .map(|(cid, parts)| (cid, parts.join("\n")))
            .collect();

        match op {
            ExcalidrawPatchOp::AddFrame { name } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(VaultError::validation("frame name cannot be empty"));
                }
                let max_right = parsed
                    .scene
                    .elements
                    .iter()
                    .filter(|e| !e.is_deleted)
                    .map(|e| e.x + e.width.abs())
                    .fold(100.0_f64, f64::max);
                let fid = next_id("frm");
                parsed.scene.elements.push(ExcalidrawElement {
                    id: fid,
                    element_type: "frame".to_string(),
                    x: max_right + 80.0,
                    y: 100.0,
                    width: 340.0,
                    height: 260.0,
                    index: Some(alloc_index()),
                    seed: next_nonce(),
                    version: 1,
                    version_nonce: next_nonce(),
                    updated: Some(now),
                    name: Some(trimmed.to_string()),
                    ..Default::default()
                });
            }
            ExcalidrawPatchOp::AddNode(spec) => {
                let nid = if let Some(custom) = &spec.id {
                    let trimmed = custom.trim();
                    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
                        return Err(VaultError::validation(format!(
                            "invalid Excalidraw node id: '{custom}'"
                        )));
                    }
                    if id_to_idx
                        .get(trimmed)
                        .is_some_and(|&i| !parsed.scene.elements[i].is_deleted)
                    {
                        return Err(VaultError::conflict(format!(
                            "Excalidraw element id '{trimmed}' already exists"
                        )));
                    }
                    trimmed.to_string()
                } else {
                    next_id("node")
                };

                let (w, h) = estimate_node_size(&spec.kind, &spec.label);
                let mut frame_id: Option<String> = None;
                let (pos_x, pos_y) = if let Some(fname) = spec
                    .frame
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(frame_idx) = parsed.scene.elements.iter().position(|e| {
                        !e.is_deleted
                            && (e.element_type == "frame" || e.element_type == "magicframe")
                            && (e.name.as_deref() == Some(fname) || e.id == fname)
                    }) {
                        let fid = parsed.scene.elements[frame_idx].id.clone();
                        let members_bottom = parsed
                            .scene
                            .elements
                            .iter()
                            .filter(|e| !e.is_deleted && e.frame_id.as_deref() == Some(&fid))
                            .map(|e| e.y + e.height.abs())
                            .fold(parsed.scene.elements[frame_idx].y + 40.0, f64::max);
                        let px = parsed.scene.elements[frame_idx].x + 40.0;
                        let py = members_bottom + 40.0;
                        // Expand frame if needed to enclose new node
                        let req_w = (px + w + 40.0) - parsed.scene.elements[frame_idx].x;
                        let req_h = (py + h + 40.0) - parsed.scene.elements[frame_idx].y;
                        let frame_el = &mut parsed.scene.elements[frame_idx];
                        if req_w > frame_el.width {
                            frame_el.width = req_w;
                        }
                        if req_h > frame_el.height {
                            frame_el.height = req_h;
                        }
                        frame_el.version += 1;
                        frame_el.version_nonce = next_nonce();
                        frame_el.updated = Some(now);
                        frame_id = Some(fid);
                        (px, py)
                    } else {
                        return Err(VaultError::not_found(format!("frame '{fname}' not found")));
                    }
                } else {
                    let max_bottom = parsed
                        .scene
                        .elements
                        .iter()
                        .filter(|e| !e.is_deleted)
                        .map(|e| e.y + e.height.abs())
                        .fold(40.0_f64, f64::max);
                    (100.0, max_bottom + 60.0)
                };

                let shape_idx = alloc_index();
                let text_idx = if spec.label.trim().is_empty() {
                    None
                } else {
                    Some(alloc_index())
                };
                let (shape, maybe_text) = make_shape_and_text(
                    spec,
                    nid,
                    Rect {
                        x: pos_x,
                        y: pos_y,
                        w,
                        h,
                    },
                    frame_id,
                    shape_idx,
                    text_idx,
                    now,
                );
                parsed.scene.elements.push(shape);
                if let Some(t) = maybe_text {
                    parsed.scene.elements.push(t);
                }
            }
            ExcalidrawPatchOp::UpdateLabel { target, new_label } => {
                // Match by id first, or unique label/frame name (treating shape + bound text as one element)
                let target_idx = resolve_patch_target(
                    target,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                    &active_bound_text_ids,
                )?;

                let el_type = parsed.scene.elements[target_idx].element_type.clone();
                let el_id = parsed.scene.elements[target_idx].id.clone();

                if el_type == "frame" || el_type == "magicframe" {
                    let f = &mut parsed.scene.elements[target_idx];
                    f.name = Some(new_label.clone());
                    f.version += 1;
                    f.version_nonce = next_nonce();
                    f.updated = Some(now);
                } else if el_type == "text" {
                    let t = &mut parsed.scene.elements[target_idx];
                    t.text = Some(new_label.clone());
                    t.original_text = Some(new_label.clone());
                    let (tw, th) = estimate_text_size(new_label, t.font_size.unwrap_or(18.0));
                    t.width = tw;
                    t.height = th;
                    t.version += 1;
                    t.version_nonce = next_nonce();
                    t.updated = Some(now);
                } else {
                    // Shape or arrow: find existing bound text element (via containerId or boundElements) or create one
                    let bound_text_ids: Vec<String> = parsed.scene.elements[target_idx]
                        .bound_elements
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .filter(|b| b.element_type == "text")
                        .map(|b| b.id.clone())
                        .collect();
                    let existing_text_idx = parsed.scene.elements.iter().position(|e| {
                        !e.is_deleted
                            && e.element_type == "text"
                            && (e.container_id.as_deref() == Some(el_id.as_str())
                                || bound_text_ids.iter().any(|bid| bid == &e.id))
                    });
                    if let Some(tidx) = existing_text_idx {
                        let parent = parsed.scene.elements[target_idx].clone();
                        let (anchor_cx, anchor_cy) =
                            if parent.element_type == "arrow" || parent.element_type == "line" {
                                arrow_midpoint(&parent)
                            } else {
                                (
                                    parent.x + parent.width * 0.5,
                                    parent.y + parent.height * 0.5,
                                )
                            };
                        let t = &mut parsed.scene.elements[tidx];
                        let fs = t.font_size.unwrap_or(18.0);
                        let (tw, th) = estimate_text_size(new_label, fs);
                        t.text = Some(new_label.clone());
                        t.original_text = Some(new_label.clone());
                        t.width = tw;
                        t.height = th;
                        t.x = anchor_cx - tw * 0.5;
                        t.y = anchor_cy - th * 0.5;
                        t.version += 1;
                        t.version_nonce = next_nonce();
                        t.updated = Some(now);

                        let p = &mut parsed.scene.elements[target_idx];
                        p.version += 1;
                        p.version_nonce = next_nonce();
                        p.updated = Some(now);
                    } else {
                        let tid = next_id("txt");
                        let text_idx = alloc_index();
                        let p = &mut parsed.scene.elements[target_idx];
                        p.bound_elements
                            .get_or_insert_with(Vec::new)
                            .push(BoundElementRef {
                                id: tid.clone(),
                                element_type: "text".to_string(),
                            });
                        p.version += 1;
                        p.version_nonce = next_nonce();
                        p.updated = Some(now);
                        let (px, py, pw, ph) = (p.x, p.y, p.width, p.height);
                        let pfid = p.frame_id.clone();
                        let pcolor = p.stroke_color.clone();
                        let fs = 18.0;
                        let (tw, th) = estimate_text_size(new_label, fs);
                        parsed.scene.elements.push(ExcalidrawElement {
                            id: tid,
                            element_type: "text".to_string(),
                            x: px + (pw - tw) * 0.5,
                            y: py + (ph - th) * 0.5,
                            width: tw,
                            height: th,
                            stroke_color: pcolor,
                            frame_id: pfid,
                            index: Some(text_idx),
                            seed: next_nonce(),
                            version: 1,
                            version_nonce: next_nonce(),
                            updated: Some(now),
                            text: Some(new_label.clone()),
                            original_text: Some(new_label.clone()),
                            font_size: Some(fs),
                            font_family: Some(1),
                            text_align: Some("center".to_string()),
                            vertical_align: Some("middle".to_string()),
                            container_id: Some(el_id),
                            line_height: Some(1.25),
                            auto_resize: Some(true),
                            ..Default::default()
                        });
                    }
                }
            }
            ExcalidrawPatchOp::AddEdge(spec) => {
                let from_idx = resolve_node_spec_ref(
                    &spec.from,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                )?;
                let to_idx = resolve_node_spec_ref(
                    &spec.to,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                )?;
                let arrow_idx = alloc_index();
                let lbl_idx = spec
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|_| alloc_index());
                let frame_rects: Vec<(f64, f64, f64, f64)> = parsed
                    .scene
                    .elements
                    .iter()
                    .filter(|e| {
                        !e.is_deleted
                            && (e.element_type == "frame" || e.element_type == "magicframe")
                    })
                    .map(|e| (e.x, e.y, e.width, e.height))
                    .collect();

                let (arrow, maybe_lbl) = if from_idx == to_idx {
                    let mut dummy = parsed.scene.elements[from_idx].clone();
                    let from_el = &mut parsed.scene.elements[from_idx];
                    from_el.version += 1;
                    from_el.version_nonce = next_nonce();
                    from_el.updated = Some(now);
                    make_edge_elements(
                        from_el,
                        &mut dummy,
                        spec,
                        arrow_idx,
                        lbl_idx,
                        now,
                        &frame_rects,
                    )
                } else {
                    let (first, second) = if from_idx < to_idx {
                        let (left, right) = parsed.scene.elements.split_at_mut(to_idx);
                        (&mut left[from_idx], &mut right[0])
                    } else {
                        let (left, right) = parsed.scene.elements.split_at_mut(from_idx);
                        (&mut right[0], &mut left[to_idx])
                    };
                    first.version += 1;
                    first.version_nonce = next_nonce();
                    first.updated = Some(now);
                    second.version += 1;
                    second.version_nonce = next_nonce();
                    second.updated = Some(now);
                    if from_idx < to_idx {
                        make_edge_elements(
                            first,
                            second,
                            spec,
                            arrow_idx,
                            lbl_idx,
                            now,
                            &frame_rects,
                        )
                    } else {
                        make_edge_elements(
                            second,
                            first,
                            spec,
                            arrow_idx,
                            lbl_idx,
                            now,
                            &frame_rects,
                        )
                    }
                };
                parsed.scene.elements.push(arrow);
                if let Some(lbl) = maybe_lbl {
                    parsed.scene.elements.push(lbl);
                }
            }
            ExcalidrawPatchOp::DeleteElement { target } => {
                let target_idx = resolve_patch_target(
                    target,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                    &active_bound_text_ids,
                )?;

                let deleted_id = parsed.scene.elements[target_idx].id.clone();
                let deleted_type = parsed.scene.elements[target_idx].element_type.clone();
                let mut to_delete: HashSet<String> = HashSet::new();
                to_delete.insert(deleted_id.clone());

                // Cascade soft-delete to bound text and connected arrows
                for el in &parsed.scene.elements {
                    if el.is_deleted {
                        continue;
                    }
                    if el.container_id.as_deref() == Some(&deleted_id) {
                        to_delete.insert(el.id.clone());
                    }
                    if el
                        .start_binding
                        .as_ref()
                        .is_some_and(|b| b.element_id == deleted_id)
                        || el
                            .end_binding
                            .as_ref()
                            .is_some_and(|b| b.element_id == deleted_id)
                    {
                        to_delete.insert(el.id.clone());
                    }
                }
                // Cascade one more level for bound text on deleted arrows
                let arrow_ids: Vec<String> = to_delete.iter().cloned().collect();
                for el in &parsed.scene.elements {
                    if let Some(cid) = &el.container_id
                        && arrow_ids.contains(cid)
                    {
                        to_delete.insert(el.id.clone());
                    }
                }

                for el in &mut parsed.scene.elements {
                    if to_delete.contains(&el.id) {
                        el.is_deleted = true;
                        el.version += 1;
                        el.version_nonce = next_nonce();
                        el.updated = Some(now);
                    } else {
                        if (deleted_type == "frame" || deleted_type == "magicframe")
                            && el.frame_id.as_deref() == Some(&deleted_id)
                        {
                            el.frame_id = None;
                            el.version += 1;
                            el.version_nonce = next_nonce();
                            el.updated = Some(now);
                        }
                        if let Some(bounds) = &mut el.bound_elements {
                            let before = bounds.len();
                            bounds.retain(|b| !to_delete.contains(&b.id));
                            if bounds.len() != before {
                                el.version += 1;
                                el.version_nonce = next_nonce();
                                el.updated = Some(now);
                            }
                        }
                    }
                }
            }
        }
    }

    render_excalidraw_md(
        parsed.frontmatter.as_deref(),
        &new_back,
        &parsed.embedded_files,
        &parsed.scene,
        parsed.compressed,
    )
}

#[cfg(test)]
mod tests {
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
            },
            ExcalidrawNodeSpec {
                id: Some("db".to_string()),
                kind: "ellipse".to_string(),
                label: "Postgres".to_string(),
                frame: Some("Backend".to_string()),
                link: None,
                color: None,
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
                color: None,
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
                    link: None,
                    color: None,
                },
                ExcalidrawNodeSpec {
                    id: None,
                    kind: "rectangle".into(),
                    label: "Worker".into(),
                    frame: Some("Compute".into()),
                    link: None,
                    color: None,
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
                    frame: None,
                    link: None,
                    color: None,
                },
                ExcalidrawNodeSpec {
                    id: Some("b".into()),
                    kind: "rectangle".into(),
                    label: "Relay".into(),
                    frame: None,
                    link: None,
                    color: None,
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
}
