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
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ExcalidrawNodeSpec {
    pub id: Option<String>,
    pub kind: String,
    pub label: String,
    pub frame: Option<String>,
    pub link: Option<String>,
    pub color: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub inside: Option<String>,
    #[serde(default)]
    pub below: Option<String>,
    #[serde(default)]
    pub right_of: Option<String>,
    #[serde(default)]
    pub background_color: Option<String>,
    #[serde(default)]
    pub stroke_style: Option<String>,
    #[serde(default)]
    pub fill_style: Option<String>,
    #[serde(default)]
    pub text_align: Option<String>,
    #[serde(default)]
    pub vertical_align: Option<String>,
    #[serde(default)]
    pub font_size: Option<f64>,
    #[serde(default)]
    pub opacity: Option<u8>,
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
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ExcalidrawPatchOp {
    AddFrame {
        name: String,
    },
    AddNode(ExcalidrawNodeSpec),
    UpdateLabel {
        target: String,
        new_label: String,
    },
    AddEdge(ExcalidrawEdgeSpec),
    DeleteElement {
        target: String,
    },
    MoveElement {
        target: String,
        x: f64,
        y: f64,
    },
    ResizeElement {
        target: String,
        width: f64,
        height: f64,
    },
    UpdateStyle {
        target: String,
        color: Option<String>,
        background_color: Option<String>,
        stroke_style: Option<String>,
        fill_style: Option<String>,
        text_align: Option<String>,
        vertical_align: Option<String>,
        font_size: Option<f64>,
        opacity: Option<u8>,
    },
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

const NEST_PAD_X: f64 = 32.0;
const NEST_PAD_TOP: f64 = 48.0;
const NEST_PAD_BOTTOM: f64 = 28.0;
const SIBLING_GAP: f64 = 36.0;

#[derive(Debug, Clone)]
struct ValidatedStyle {
    color: Option<String>,
    background_color: Option<String>,
    stroke_style: Option<String>,
    fill_style: Option<String>,
    text_align: Option<String>,
    vertical_align: Option<String>,
    font_size: Option<f64>,
    opacity: Option<u8>,
}

fn validate_finite_opt(val: Option<f64>, name: &str, positive: bool) -> VaultResult<Option<f64>> {
    let Some(v) = val else {
        return Ok(None);
    };
    if !v.is_finite() || (positive && v <= 0.0) {
        let msg = if positive {
            format!("{name} must be finite and > 0")
        } else {
            format!("{name} must be finite")
        };
        return Err(VaultError::validation(msg));
    }
    Ok(Some(v))
}

fn validate_enum_opt(
    val: Option<&str>,
    name: &str,
    allowed: &[&str],
) -> VaultResult<Option<String>> {
    let Some(raw) = val else {
        return Ok(None);
    };
    let norm = raw.trim().to_ascii_lowercase();
    if allowed.contains(&norm.as_str()) {
        Ok(Some(norm))
    } else {
        Err(VaultError::validation(format!(
            "invalid {name} '{raw}'; expected one of: {}",
            allowed.join(", ")
        )))
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_style_fields(
    color: Option<&str>,
    background_color: Option<&str>,
    stroke_style: Option<&str>,
    fill_style: Option<&str>,
    text_align: Option<&str>,
    vertical_align: Option<&str>,
    font_size: Option<f64>,
    opacity: Option<u8>,
    reject_empty_colors: bool,
) -> VaultResult<ValidatedStyle> {
    let normalize_color = |raw: Option<&str>, field: &str| -> VaultResult<Option<String>> {
        let Some(s) = raw else {
            return Ok(None);
        };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            if reject_empty_colors {
                return Err(VaultError::validation(format!("{field} cannot be empty")));
            }
            return Ok(None);
        }
        Ok(Some(trimmed.to_string()))
    };

    if let Some(op) = opacity
        && op > 100
    {
        return Err(VaultError::validation("opacity must be between 0 and 100"));
    }

    Ok(ValidatedStyle {
        color: normalize_color(color, "color")?,
        background_color: normalize_color(background_color, "background_color")?,
        stroke_style: validate_enum_opt(
            stroke_style,
            "stroke_style",
            &["solid", "dashed", "dotted"],
        )?,
        fill_style: validate_enum_opt(
            fill_style,
            "fill_style",
            &["hachure", "cross-hatch", "solid"],
        )?,
        text_align: validate_enum_opt(text_align, "text_align", &["left", "center", "right"])?,
        vertical_align: validate_enum_opt(vertical_align, "vertical_align", &["top", "middle"])?,
        font_size: validate_finite_opt(font_size, "font_size", true)?,
        opacity,
    })
}

fn validate_node_spec(spec: &ExcalidrawNodeSpec) -> VaultResult<ValidatedStyle> {
    validate_finite_opt(spec.x, "x", false)?;
    validate_finite_opt(spec.y, "y", false)?;
    validate_finite_opt(spec.width, "width", true)?;
    validate_finite_opt(spec.height, "height", true)?;
    for (field, val) in [
        ("inside", spec.inside.as_deref()),
        ("below", spec.below.as_deref()),
        ("right_of", spec.right_of.as_deref()),
    ] {
        if let Some(s) = val
            && s.trim().is_empty()
        {
            return Err(VaultError::validation(format!(
                "{field} target cannot be empty"
            )));
        }
    }
    validate_style_fields(
        spec.color.as_deref(),
        spec.background_color.as_deref(),
        spec.stroke_style.as_deref(),
        spec.fill_style.as_deref(),
        spec.text_align.as_deref(),
        spec.vertical_align.as_deref(),
        spec.font_size,
        spec.opacity,
        false,
    )
}

fn position_bound_text_in_shape(
    shape: Rect,
    text_w: f64,
    text_h: f64,
    text_align: Option<&str>,
    vertical_align: Option<&str>,
) -> (f64, f64) {
    let pad_x = 12.0_f64.min(shape.w * 0.25);
    let pad_y = 10.0_f64.min(shape.h * 0.25);
    let tx = match text_align
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("left") => shape.x + pad_x,
        Some("right") => shape.x + shape.w - pad_x - text_w,
        _ => shape.x + (shape.w - text_w) * 0.5,
    };
    let ty = match vertical_align
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("top") => shape.y + pad_y,
        _ => shape.y + (shape.h - text_h) * 0.5,
    };
    (tx, ty)
}

fn touch_element(el: &mut ExcalidrawElement, now: i64) {
    el.version += 1;
    el.version_nonce = next_nonce();
    el.updated = Some(now);
}

fn find_bound_text_indices(elements: &[ExcalidrawElement], target_idx: usize) -> Vec<usize> {
    let target = &elements[target_idx];
    let target_id = target.id.as_str();
    let bound_text_ids: Vec<&str> = target
        .bound_elements
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|b| b.element_type == "text")
        .map(|b| b.id.as_str())
        .collect();
    elements
        .iter()
        .enumerate()
        .filter_map(|(idx, el)| {
            if !el.is_deleted
                && el.element_type == "text"
                && (el.container_id.as_deref() == Some(target_id)
                    || bound_text_ids.contains(&el.id.as_str()))
            {
                Some(idx)
            } else {
                None
            }
        })
        .collect()
}

fn calc_parent_top_pad(label: &str, font_size: f64) -> f64 {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        NEST_PAD_TOP
    } else {
        let (_, th) = estimate_text_size(trimmed, font_size);
        NEST_PAD_TOP.max(th + 24.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn make_shape_and_text(
    spec: &ExcalidrawNodeSpec,
    style: &ValidatedStyle,
    default_vertical_align: &str,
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
    let stroke_color = style.color.clone().unwrap_or_else(default_stroke_color);
    let background_color = style
        .background_color
        .clone()
        .unwrap_or_else(default_bg_color);
    let stroke_style = style
        .stroke_style
        .clone()
        .unwrap_or_else(default_stroke_style);
    let fill_style = style.fill_style.clone().unwrap_or_else(default_fill_style);
    let opacity = style.opacity.map(f64::from).unwrap_or_else(default_opacity);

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
        let font_size = style.font_size.unwrap_or(18.0);
        let text_align = style
            .text_align
            .clone()
            .unwrap_or_else(|| "center".to_string());
        let vertical_align = style
            .vertical_align
            .clone()
            .unwrap_or_else(|| default_vertical_align.to_string());
        let (tw, th) = estimate_text_size(trimmed_label, font_size);
        let (tx, ty) =
            position_bound_text_in_shape(bounds, tw, th, Some(&text_align), Some(&vertical_align));
        Some(ExcalidrawElement {
            id: tid,
            element_type: "text".to_string(),
            x: tx,
            y: ty,
            width: tw,
            height: th,
            stroke_color: stroke_color.clone(),
            opacity,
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
            text_align: Some(text_align),
            vertical_align: Some(vertical_align),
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
        background_color,
        fill_style,
        stroke_style,
        opacity,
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

fn resolve_layout_anchor(
    target: &str,
    field: &str,
    self_idx: usize,
    id_to_pos: &HashMap<String, usize>,
    label_to_positions: &HashMap<String, Vec<usize>>,
) -> VaultResult<usize> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(VaultError::validation(format!(
            "{field} anchor cannot be empty"
        )));
    }
    let resolved = if let Some(&idx) = id_to_pos.get(trimmed) {
        idx
    } else if let Some(list) = label_to_positions.get(trimmed) {
        match list.len() {
            1 => list[0],
            _ => {
                return Err(VaultError::validation(format!(
                    "{field} anchor '{target}' matches multiple nodes"
                )));
            }
        }
    } else {
        return Err(VaultError::validation(format!(
            "{field} anchor '{target}' not found"
        )));
    };
    if resolved == self_idx {
        return Err(VaultError::validation(format!(
            "node cannot reference itself in {field}"
        )));
    }
    Ok(resolved)
}

fn compute_kahn_layers(n: usize, out_adj: &[Vec<usize>], in_deg: &[usize]) -> Vec<usize> {
    let mut layer = vec![0usize; n];
    let mut q: VecDeque<usize> = VecDeque::new();
    let mut rem_in = in_deg.to_vec();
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
    if visited_count < n {
        for i in 0..n {
            if rem_in[i] > 0 {
                for &v in &out_adj[i] {
                    if rem_in[v] > 0 {
                        layer[v] = layer[v].max(layer[i] + 1);
                    }
                }
            }
        }
    }
    layer
}

fn check_dag_acyclic(n: usize, edges: &[(usize, usize)], err_msg: &str) -> VaultResult<()> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_deg = vec![0usize; n];
    for &(u, v) in edges {
        if u == v {
            return Err(VaultError::validation(err_msg));
        }
        adj[u].push(v);
        in_deg[v] += 1;
    }
    let mut q: VecDeque<usize> = in_deg
        .iter()
        .enumerate()
        .filter_map(|(i, &d)| (d == 0).then_some(i))
        .collect();
    let mut seen = 0usize;
    while let Some(u) = q.pop_front() {
        seen += 1;
        for &v in &adj[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                q.push_back(v);
            }
        }
    }
    if seen < n {
        return Err(VaultError::validation(err_msg));
    }
    Ok(())
}

fn is_ancestor(parent_of: &[Option<usize>], ancestor: usize, mut node: usize) -> bool {
    while let Some(p) = parent_of[node] {
        if p == ancestor {
            return true;
        }
        node = p;
    }
    false
}

fn collect_tree_orders(
    children_of: &[Vec<usize>],
    parent_of: &[Option<usize>],
) -> (Vec<usize>, Vec<usize>) {
    fn visit(u: usize, children_of: &[Vec<usize>], pre: &mut Vec<usize>, post: &mut Vec<usize>) {
        pre.push(u);
        for &c in &children_of[u] {
            visit(c, children_of, pre, post);
        }
        post.push(u);
    }
    let mut pre = Vec::with_capacity(parent_of.len());
    let mut post = Vec::with_capacity(parent_of.len());
    for (i, p) in parent_of.iter().enumerate() {
        if p.is_none() {
            visit(i, children_of, &mut pre, &mut post);
        }
    }
    (pre, post)
}

fn propagate_subtree_coords(
    root: usize,
    children_of: &[Vec<usize>],
    local_offsets: &[Option<(f64, f64)>],
    explicit_abs_xy: &[Option<(f64, f64)>],
    coords: &mut [(f64, f64)],
    placed: &mut [bool],
) {
    for &c in &children_of[root] {
        if let Some((cx, cy)) = explicit_abs_xy[c] {
            coords[c] = (cx, cy);
            placed[c] = true;
        } else if let Some((dx, dy)) = local_offsets[c] {
            coords[c] = (coords[root].0 + dx, coords[root].1 + dy);
            placed[c] = true;
        }
        if placed[c] {
            propagate_subtree_coords(
                c,
                children_of,
                local_offsets,
                explicit_abs_xy,
                coords,
                placed,
            );
        }
    }
}

fn layout_sibling_group(
    local_kids: &[usize],
    node_sizes: &[(f64, f64)],
    below_of: &[Option<usize>],
    right_of: &[Option<usize>],
    resolved_edges: &[(usize, usize)],
) -> HashMap<usize, (f64, f64)> {
    let kid_set: HashSet<usize> = local_kids.iter().copied().collect();
    let has_rel = local_kids.iter().any(|&k| {
        below_of[k].is_some_and(|a| kid_set.contains(&a))
            || right_of[k].is_some_and(|a| kid_set.contains(&a))
    });

    let mut pos: HashMap<usize, (f64, f64)> = HashMap::new();
    if !has_rel {
        // Check for internal edges among siblings
        let mut kid_pos_map: HashMap<usize, usize> = HashMap::new();
        for (idx, &k) in local_kids.iter().enumerate() {
            kid_pos_map.insert(k, idx);
        }
        let mut out_adj = vec![Vec::new(); local_kids.len()];
        let mut in_deg = vec![0usize; local_kids.len()];
        let mut has_internal_edges = false;
        for &(u, v) in resolved_edges {
            if let (Some(&ui), Some(&vi)) = (kid_pos_map.get(&u), kid_pos_map.get(&v))
                && ui != vi
            {
                out_adj[ui].push(vi);
                in_deg[vi] += 1;
                has_internal_edges = true;
            }
        }
        let mut rows: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        if has_internal_edges {
            let layers = compute_kahn_layers(local_kids.len(), &out_adj, &in_deg);
            for (idx, &k) in local_kids.iter().enumerate() {
                rows.entry(layers[idx]).or_default().push(k);
            }
        } else {
            let cols = (local_kids.len() as f64).sqrt().ceil().max(1.0) as usize;
            for (idx, &k) in local_kids.iter().enumerate() {
                rows.entry(idx / cols).or_default().push(k);
            }
        }
        let max_row_w = rows
            .values()
            .map(|r| {
                r.iter().map(|&k| node_sizes[k].0).sum::<f64>()
                    + (r.len().saturating_sub(1) as f64) * SIBLING_GAP
            })
            .fold(0.0_f64, f64::max);
        let mut y = 0.0;
        for r in rows.values() {
            let row_w = r.iter().map(|&k| node_sizes[k].0).sum::<f64>()
                + (r.len().saturating_sub(1) as f64) * SIBLING_GAP;
            let mut x = (max_row_w - row_w) * 0.5;
            let mut row_h = 0.0_f64;
            for &k in r {
                pos.insert(k, (x, y));
                x += node_sizes[k].0 + SIBLING_GAP;
                row_h = row_h.max(node_sizes[k].1);
            }
            y += row_h + SIBLING_GAP;
        }
        return pos;
    }

    // Topological order preserving input order on ties
    let mut kid_to_local: HashMap<usize, usize> = HashMap::new();
    for (idx, &k) in local_kids.iter().enumerate() {
        kid_to_local.insert(k, idx);
    }
    let mut adj = vec![Vec::new(); local_kids.len()];
    let mut in_deg = vec![0usize; local_kids.len()];
    for (idx, &k) in local_kids.iter().enumerate() {
        for anchor in [below_of[k], right_of[k]].into_iter().flatten() {
            if let Some(&a_idx) = kid_to_local.get(&anchor) {
                adj[a_idx].push(idx);
                in_deg[idx] += 1;
            }
        }
    }
    let mut ready: BTreeMap<usize, ()> = BTreeMap::new();
    for (idx, &deg) in in_deg.iter().enumerate() {
        if deg == 0 {
            ready.insert(idx, ());
        }
    }
    let mut placed_bottom = 0.0_f64;
    let mut any_placed = false;
    while let Some((&idx, _)) = ready.iter().next() {
        ready.remove(&idx);
        let k = local_kids[idx];
        let b_anchor = below_of[k].filter(|a| kid_set.contains(a));
        let r_anchor = right_of[k].filter(|a| kid_set.contains(a));
        let (lx, ly) = match (b_anchor, r_anchor) {
            (Some(ba), Some(ra)) => {
                let (bx, by) = pos[&ba];
                let (rx, _) = pos[&ra];
                let (_, bh) = node_sizes[ba];
                let (rw, _) = node_sizes[ra];
                let _ = bx;
                (rx + rw + SIBLING_GAP, by + bh + SIBLING_GAP)
            }
            (Some(ba), None) => {
                let (bx, by) = pos[&ba];
                let (_, bh) = node_sizes[ba];
                (bx, by + bh + SIBLING_GAP)
            }
            (None, Some(ra)) => {
                let (rx, ry) = pos[&ra];
                let (rw, _) = node_sizes[ra];
                (rx + rw + SIBLING_GAP, ry)
            }
            (None, None) => {
                let y = if any_placed {
                    placed_bottom + SIBLING_GAP
                } else {
                    0.0
                };
                (0.0, y)
            }
        };
        pos.insert(k, (lx, ly));
        placed_bottom = placed_bottom.max(ly + node_sizes[k].1);
        any_placed = true;

        for &next in &adj[idx] {
            in_deg[next] -= 1;
            if in_deg[next] == 0 {
                ready.insert(next, ());
            }
        }
    }
    pos
}

/// Creates a complete `.excalidraw.md` document from declarative frames, nodes, and edges
/// with automatic layered/grid layout, nested containers, relative anchors, bidirectional
/// bindings, fractional indexing, and synced Obsidian Markdown sections.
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

    // Validate all node specs upfront and collect styles
    let mut node_styles: Vec<ValidatedStyle> = Vec::with_capacity(nodes.len());
    for spec in nodes {
        node_styles.push(validate_node_spec(spec)?);
    }

    // Assign IDs and base sizes for nodes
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
        let (est_w, est_h) = estimate_node_size(&spec.kind, &spec.label);
        node_sizes.push((spec.width.unwrap_or(est_w), spec.height.unwrap_or(est_h)));
        node_ids.push(nid);
    }

    // Resolve inside / below / right_of anchors
    let mut parent_of: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut below_of: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut right_of: Vec<Option<usize>> = vec![None; nodes.len()];
    for (i, spec) in nodes.iter().enumerate() {
        if let Some(target) = spec.inside.as_deref() {
            parent_of[i] = Some(resolve_layout_anchor(
                target,
                "inside",
                i,
                &id_to_pos,
                &label_to_positions,
            )?);
        }
        if let Some(target) = spec.below.as_deref() {
            below_of[i] = Some(resolve_layout_anchor(
                target,
                "below",
                i,
                &id_to_pos,
                &label_to_positions,
            )?);
        }
        if let Some(target) = spec.right_of.as_deref() {
            right_of[i] = Some(resolve_layout_anchor(
                target,
                "right_of",
                i,
                &id_to_pos,
                &label_to_positions,
            )?);
        }
    }

    // Detect cycles in `inside`
    let inside_edges: Vec<(usize, usize)> = parent_of
        .iter()
        .enumerate()
        .filter_map(|(c, p)| p.map(|parent| (parent, c)))
        .collect();
    check_dag_acyclic(
        nodes.len(),
        &inside_edges,
        "cycle detected in 'inside' nesting hierarchy",
    )?;

    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (c, p_opt) in parent_of.iter().enumerate() {
        if let Some(p) = *p_opt {
            children_of[p].push(c);
        }
    }

    let mut root_of: Vec<usize> = (0..nodes.len()).collect();
    for (i, r) in root_of.iter_mut().enumerate() {
        let mut cur = i;
        while let Some(p) = parent_of[cur] {
            cur = p;
        }
        *r = cur;
    }

    // Reject ancestor/descendant relative anchors and cycles in relative layout
    let mut direct_rel_edges: Vec<(usize, usize)> = Vec::new();
    let mut lifted_root_edges: Vec<(usize, usize)> = Vec::new();
    for i in 0..nodes.len() {
        for anchor in [below_of[i], right_of[i]].into_iter().flatten() {
            if is_ancestor(&parent_of, anchor, i) || is_ancestor(&parent_of, i, anchor) {
                return Err(VaultError::validation(
                    "relative layout anchor cannot reference an ancestor or descendant",
                ));
            }
            direct_rel_edges.push((anchor, i));
            if root_of[anchor] != root_of[i] {
                lifted_root_edges.push((root_of[anchor], root_of[i]));
            }
        }
    }
    check_dag_acyclic(
        nodes.len(),
        &direct_rel_edges,
        "cycle detected in 'below'/'right_of' layout anchors",
    )?;
    check_dag_acyclic(
        nodes.len(),
        &lifted_root_edges,
        "cycle detected across nested/relative layout anchors",
    )?;

    let (pre_order, post_order) = collect_tree_orders(&children_of, &parent_of);

    // Collect frame names (inheriting parent frame when child omits frame)
    let mut effective_frame: Vec<Option<String>> = vec![None; nodes.len()];
    for &i in &pre_order {
        let explicit_f = nodes[i]
            .frame
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        effective_frame[i] =
            explicit_f.or_else(|| parent_of[i].and_then(|p| effective_frame[p].clone()));
    }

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
    for fname in effective_frame.iter().flatten() {
        if !frame_id_by_name.contains_key(fname) {
            let fid = next_id("frm");
            frame_id_by_name.insert(fname.clone(), fid);
            frame_names.push(fname.clone());
        }
    }

    // Resolve edges to node indices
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
        let ru = root_of[u];
        let rv = root_of[v];
        if ru != rv {
            out_adj[ru].push(rv);
            in_deg[rv] += 1;
        }
    }
    let layer = compute_kahn_layers(nodes.len(), &out_adj, &in_deg);

    // Bottom-up pass: compute nested container sizes & local child offsets
    let mut local_offsets: Vec<Option<(f64, f64)>> = vec![None; nodes.len()];
    let mut explicit_abs_xy: Vec<Option<(f64, f64)>> = nodes
        .iter()
        .map(|s| match (s.x, s.y) {
            (Some(x), Some(y)) if s.below.is_none() && s.right_of.is_none() => Some((x, y)),
            _ => None,
        })
        .collect();

    for &u in &post_order {
        if children_of[u].is_empty() {
            continue;
        }
        let kids = &children_of[u];
        let kid_set: HashSet<usize> = kids.iter().copied().collect();
        let top_pad =
            calc_parent_top_pad(&nodes[u].label, node_styles[u].font_size.unwrap_or(18.0));

        let mut local_kids: Vec<usize> = Vec::new();
        let mut explicit_kids: Vec<usize> = Vec::new();
        for &c in kids {
            if explicit_abs_xy[c].is_some() {
                explicit_kids.push(c);
            } else if below_of[c].is_some_and(|a| !kid_set.contains(&a))
                || right_of[c].is_some_and(|a| !kid_set.contains(&a))
            {
                // Cross-container anchored child will be placed after external anchor
            } else {
                local_kids.push(c);
            }
        }

        if !local_kids.is_empty() {
            let local_pos = layout_sibling_group(
                &local_kids,
                &node_sizes,
                &below_of,
                &right_of,
                &resolved_edges,
            );
            let mut min_lx = f64::MAX;
            let mut min_ly = f64::MAX;
            let mut max_lx = f64::MIN;
            let mut max_ly = f64::MIN;
            for &k in &local_kids {
                let (lx, ly) = local_pos[&k];
                let (kw, kh) = node_sizes[k];
                min_lx = min_lx.min(lx);
                min_ly = min_ly.min(ly);
                max_lx = max_lx.max(lx + kw);
                max_ly = max_ly.max(ly + kh);
            }
            let shift_x = if min_lx < 0.0 { -min_lx } else { 0.0 };
            let shift_y = if min_ly < 0.0 { -min_ly } else { 0.0 };
            for &k in &local_kids {
                let (lx, ly) = local_pos[&k];
                local_offsets[k] = Some((NEST_PAD_X + lx + shift_x, top_pad + ly + shift_y));
            }
            let content_w = (max_lx + shift_x).max(0.0);
            let content_h = (max_ly + shift_y).max(0.0);
            node_sizes[u].0 = node_sizes[u].0.max(content_w + NEST_PAD_X * 2.0);
            node_sizes[u].1 = node_sizes[u].1.max(content_h + top_pad + NEST_PAD_BOTTOM);
        }

        if !explicit_kids.is_empty() {
            let mut min_cx = f64::MAX;
            let mut min_cy = f64::MAX;
            let mut max_cx = f64::MIN;
            let mut max_cy = f64::MIN;
            for &c in &explicit_kids {
                let (cx, cy) = explicit_abs_xy[c].unwrap();
                let (cw, ch) = node_sizes[c];
                min_cx = min_cx.min(cx);
                min_cy = min_cy.min(cy);
                max_cx = max_cx.max(cx + cw);
                max_cy = max_cy.max(cy + ch);
            }
            if explicit_abs_xy[u].is_none()
                && nodes[u].below.is_none()
                && nodes[u].right_of.is_none()
            {
                let ux = nodes[u].x.unwrap_or(min_cx - NEST_PAD_X);
                let uy = nodes[u].y.unwrap_or(min_cy - top_pad);
                explicit_abs_xy[u] = Some((ux, uy));
            }
            if let Some((ux, uy)) = explicit_abs_xy[u] {
                node_sizes[u].0 = node_sizes[u].0.max((max_cx + NEST_PAD_X) - ux);
                node_sizes[u].1 = node_sizes[u].1.max((max_cy + NEST_PAD_BOTTOM) - uy);
            }
        }
    }

    // Position root nodes grouped by frame (or unframed block)
    let mut coords: Vec<(f64, f64)> = vec![(0.0, 0.0); nodes.len()];
    let mut placed: Vec<bool> = vec![false; nodes.len()];
    let mut buckets: Vec<(Option<String>, Vec<usize>)> = Vec::new();
    for fname in &frame_names {
        let members: Vec<usize> = (0..nodes.len())
            .filter(|&i| {
                parent_of[i].is_none() && effective_frame[i].as_deref() == Some(fname.as_str())
            })
            .collect();
        buckets.push((Some(fname.clone()), members));
    }
    let unframed: Vec<usize> = (0..nodes.len())
        .filter(|&i| parent_of[i].is_none() && effective_frame[i].is_none())
        .collect();
    if !unframed.is_empty() {
        buckets.push((None, unframed));
    }

    let mut frame_boxes: BTreeMap<String, (f64, f64, f64, f64)> = BTreeMap::new();
    let mut cursor_x = 100.0;
    let base_y = 100.0;
    let h_gap = 100.0;
    let v_gap = 100.0;

    let place_rel_node = |idx: usize,
                          coords: &[(f64, f64)],
                          node_sizes: &[(f64, f64)],
                          fallback_x: f64|
     -> (f64, f64) {
        let b_a = below_of[idx];
        let r_a = right_of[idx];
        let x = if let Some(ra) = r_a {
            coords[ra].0 + node_sizes[ra].0 + SIBLING_GAP
        } else if let Some(ex) = nodes[idx].x {
            ex
        } else if let Some(ba) = b_a {
            coords[ba].0
        } else {
            fallback_x
        };
        let y = if let Some(ba) = b_a {
            coords[ba].1 + node_sizes[ba].1 + SIBLING_GAP
        } else if let Some(ey) = nodes[idx].y {
            ey
        } else if let Some(ra) = r_a {
            coords[ra].1
        } else {
            base_y
        };
        (x, y)
    };

    for (bucket_frame, members) in buckets {
        if members.is_empty() {
            if let Some(fname) = bucket_frame {
                let pad = 40.0;
                frame_boxes.insert(fname, (cursor_x - pad, base_y, 280.0, 200.0));
                cursor_x += 280.0 + 180.0;
            }
            continue;
        }

        let auto_members: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&i| {
                explicit_abs_xy[i].is_none() && below_of[i].is_none() && right_of[i].is_none()
            })
            .collect();
        let explicit_members: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&i| explicit_abs_xy[i].is_some())
            .collect();
        let mut rel_members: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&i| below_of[i].is_some() || right_of[i].is_some())
            .collect();

        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;

        if !auto_members.is_empty() {
            let has_internal_layers =
                auto_members.iter().any(|&i| layer[i] > 0) && !edges.is_empty();
            let mut rows: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            if has_internal_layers {
                for &m in &auto_members {
                    rows.entry(layer[m]).or_default().push(m);
                }
            } else {
                let cols = (auto_members.len() as f64).sqrt().ceil().max(1.0) as usize;
                for (pos, &m) in auto_members.iter().enumerate() {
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
            for row_members in rows.values() {
                let row_w: f64 = row_members.iter().map(|&m| node_sizes[m].0).sum::<f64>()
                    + (row_members.len().saturating_sub(1) as f64) * h_gap;
                let mut x = cursor_x + (max_row_width - row_w) * 0.5;
                let mut row_h = 0.0_f64;
                for &m in row_members {
                    let (w, h) = node_sizes[m];
                    let fx = nodes[m].x.unwrap_or(x);
                    let fy = nodes[m].y.unwrap_or(y);
                    coords[m] = (fx, fy);
                    placed[m] = true;
                    propagate_subtree_coords(
                        m,
                        &children_of,
                        &local_offsets,
                        &explicit_abs_xy,
                        &mut coords,
                        &mut placed,
                    );
                    min_x = min_x.min(fx);
                    min_y = min_y.min(fy);
                    max_x = max_x.max(fx + w);
                    max_y = max_y.max(fy + h);
                    x += w + h_gap;
                    row_h = row_h.max(h);
                }
                y += row_h + v_gap;
            }
        }

        for &m in &explicit_members {
            let (fx, fy) = explicit_abs_xy[m].unwrap();
            let (w, h) = node_sizes[m];
            coords[m] = (fx, fy);
            placed[m] = true;
            propagate_subtree_coords(
                m,
                &children_of,
                &local_offsets,
                &explicit_abs_xy,
                &mut coords,
                &mut placed,
            );
            min_x = min_x.min(fx);
            min_y = min_y.min(fy);
            max_x = max_x.max(fx + w);
            max_y = max_y.max(fy + h);
        }

        // Place relative root members in this bucket whose anchors are already placed
        loop {
            let mut progressed = false;
            let mut remaining = Vec::new();
            for &m in &rel_members {
                let ready =
                    below_of[m].is_none_or(|a| placed[a]) && right_of[m].is_none_or(|a| placed[a]);
                if ready {
                    let (fx, fy) = place_rel_node(m, &coords, &node_sizes, cursor_x);
                    let (w, h) = node_sizes[m];
                    coords[m] = (fx, fy);
                    placed[m] = true;
                    propagate_subtree_coords(
                        m,
                        &children_of,
                        &local_offsets,
                        &explicit_abs_xy,
                        &mut coords,
                        &mut placed,
                    );
                    min_x = min_x.min(fx);
                    min_y = min_y.min(fy);
                    max_x = max_x.max(fx + w);
                    max_y = max_y.max(fy + h);
                    progressed = true;
                } else {
                    remaining.push(m);
                }
            }
            rel_members = remaining;
            if !progressed {
                break;
            }
        }

        if min_x < f64::MAX {
            if let Some(fname) = bucket_frame {
                let pad = 40.0;
                let fx = min_x - pad;
                let fy = min_y - 52.0;
                let fw = (max_x - min_x) + pad * 2.0;
                let fh = (max_y - min_y) + 52.0 + pad;
                frame_boxes.insert(fname, (fx, fy, fw, fh));
                // Reserve 180px open corridor between adjacent frame borders (next frame shifts left by `pad`).
                cursor_x = cursor_x.max(fx + fw + 180.0 + pad);
            } else {
                cursor_x = cursor_x.max(max_x + 180.0);
            }
        } else if let Some(fname) = bucket_frame {
            let pad = 40.0;
            frame_boxes.insert(fname, (cursor_x - pad, base_y, 280.0, 200.0));
            cursor_x += 280.0 + 180.0;
        }
    }

    // Resolve any remaining cross-bucket relative roots or cross-container anchored children
    loop {
        let mut progressed = false;
        for i in 0..nodes.len() {
            if placed[i] {
                continue;
            }
            let anchor_ready =
                below_of[i].is_none_or(|a| placed[a]) && right_of[i].is_none_or(|a| placed[a]);
            let parent_ready = parent_of[i].is_none_or(|p| placed[p]);
            if anchor_ready && parent_ready {
                let (fx, fy) = if below_of[i].is_some() || right_of[i].is_some() {
                    place_rel_node(i, &coords, &node_sizes, cursor_x)
                } else if let Some((cx, cy)) = explicit_abs_xy[i] {
                    (cx, cy)
                } else if let Some(p) = parent_of[i]
                    && let Some((dx, dy)) = local_offsets[i]
                {
                    (coords[p].0 + dx, coords[p].1 + dy)
                } else {
                    (cursor_x, base_y)
                };
                coords[i] = (fx, fy);
                placed[i] = true;
                propagate_subtree_coords(
                    i,
                    &children_of,
                    &local_offsets,
                    &explicit_abs_xy,
                    &mut coords,
                    &mut placed,
                );
                // Expand ancestors if a cross-container relative child sits outside them
                let (w, h) = node_sizes[i];
                let mut cur = parent_of[i];
                while let Some(p) = cur {
                    let top_pad = calc_parent_top_pad(
                        &nodes[p].label,
                        node_styles[p].font_size.unwrap_or(18.0),
                    );
                    if fx < coords[p].0 + NEST_PAD_X {
                        let shift = (coords[p].0 + NEST_PAD_X) - fx;
                        coords[p].0 -= shift;
                        node_sizes[p].0 += shift;
                    }
                    if fy < coords[p].1 + top_pad {
                        let shift = (coords[p].1 + top_pad) - fy;
                        coords[p].1 -= shift;
                        node_sizes[p].1 += shift;
                    }
                    node_sizes[p].0 = node_sizes[p].0.max((fx + w + NEST_PAD_X) - coords[p].0);
                    node_sizes[p].1 = node_sizes[p]
                        .1
                        .max((fy + h + NEST_PAD_BOTTOM) - coords[p].1);
                    cur = parent_of[p];
                }
                if let Some(fname) = effective_frame[i].as_deref()
                    && let Some(fb) = frame_boxes.get_mut(fname)
                {
                    let pad = 40.0;
                    let r_x = coords[root_of[i]].0;
                    let r_y = coords[root_of[i]].1;
                    let (rw, rh) = node_sizes[root_of[i]];
                    let min_x = fb.0.min(r_x - pad);
                    let min_y = fb.1.min(r_y - 52.0);
                    let max_x = (fb.0 + fb.2).max(r_x + rw + pad);
                    let max_y = (fb.1 + fb.3).max(r_y + rh + pad);
                    *fb = (min_x, min_y, max_x - min_x, max_y - min_y);
                }
                progressed = true;
            }
        }
        if !progressed {
            break;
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

    // Create shape + bound text elements in top-down pre-order (parents BEFORE children for Z-order)
    let mut shape_element_indices: Vec<usize> = vec![0; nodes.len()];
    for &i in &pre_order {
        let spec = &nodes[i];
        let (x, y) = coords[i];
        let (w, h) = node_sizes[i];
        let fid = effective_frame[i]
            .as_deref()
            .and_then(|f| frame_id_by_name.get(f))
            .cloned();
        let shape_idx = next_seq_idx();
        let text_idx = if spec.label.trim().is_empty() {
            None
        } else {
            Some(next_seq_idx())
        };
        let default_va = if children_of[i].is_empty() {
            "middle"
        } else {
            "top"
        };
        let (shape, maybe_text) = make_shape_and_text(
            spec,
            &node_styles[i],
            default_va,
            node_ids[i].clone(),
            Rect { x, y, w, h },
            fid,
            shape_idx,
            text_idx,
            now,
        );
        let vec_idx = scene.elements.len();
        scene.elements.push(shape);
        shape_element_indices[i] = vec_idx;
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

fn resolve_scene_shape_anchor(
    target: &str,
    field: &str,
    new_node_id: &str,
    id_to_idx: &HashMap<String, usize>,
    elements: &[ExcalidrawElement],
    bound_labels: &HashMap<String, String>,
) -> VaultResult<usize> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(VaultError::validation(format!(
            "{field} anchor cannot be empty"
        )));
    }
    if trimmed == new_node_id {
        return Err(VaultError::validation(format!(
            "node cannot reference itself in {field}"
        )));
    }
    if let Some(&idx) = id_to_idx.get(trimmed) {
        if !elements[idx].is_deleted && is_shape_node_type(&elements[idx].element_type) {
            return Ok(idx);
        }
        return Err(VaultError::validation(format!(
            "{field} anchor '{target}' is deleted or not a shape"
        )));
    }
    let mut matches: Vec<usize> = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        if el.is_deleted || !is_shape_node_type(&el.element_type) {
            continue;
        }
        if bound_labels.get(&el.id).is_some_and(|l| l == trimmed)
            || el.name.as_deref().map(str::trim) == Some(trimmed)
        {
            matches.push(idx);
        }
    }
    match matches.len() {
        0 => Err(VaultError::validation(format!(
            "{field} anchor '{target}' not found in Excalidraw scene"
        ))),
        1 => Ok(matches[0]),
        _ => Err(VaultError::validation(format!(
            "{field} anchor '{target}' matches multiple Excalidraw shapes"
        ))),
    }
}

fn expand_frame_to_enclose(
    elements: &mut [ExcalidrawElement],
    frame_id: &str,
    rect: Rect,
    now: i64,
) {
    if let Some(frame_el) = elements.iter_mut().find(|e| {
        !e.is_deleted
            && e.id == frame_id
            && (e.element_type == "frame" || e.element_type == "magicframe")
    }) {
        let pad = 40.0;
        let req_w = (rect.x + rect.w + pad) - frame_el.x;
        let req_h = (rect.y + rect.h + pad) - frame_el.y;
        let mut changed = false;
        if req_w > frame_el.width {
            frame_el.width = req_w;
            changed = true;
        }
        if req_h > frame_el.height {
            frame_el.height = req_h;
            changed = true;
        }
        if changed {
            touch_element(frame_el, now);
        }
    }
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
                let style = validate_node_spec(spec)?;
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

                let (est_w, est_h) = estimate_node_size(&spec.kind, &spec.label);
                let w = spec.width.unwrap_or(est_w);
                let h = spec.height.unwrap_or(est_h);

                let inside_idx = match spec.inside.as_deref() {
                    Some(t) => Some(resolve_scene_shape_anchor(
                        t,
                        "inside",
                        &nid,
                        &id_to_idx,
                        &parsed.scene.elements,
                        &bound_labels,
                    )?),
                    None => None,
                };
                let below_idx = match spec.below.as_deref() {
                    Some(t) => Some(resolve_scene_shape_anchor(
                        t,
                        "below",
                        &nid,
                        &id_to_idx,
                        &parsed.scene.elements,
                        &bound_labels,
                    )?),
                    None => None,
                };
                let right_of_idx = match spec.right_of.as_deref() {
                    Some(t) => Some(resolve_scene_shape_anchor(
                        t,
                        "right_of",
                        &nid,
                        &id_to_idx,
                        &parsed.scene.elements,
                        &bound_labels,
                    )?),
                    None => None,
                };

                if let Some(p_idx) = inside_idx
                    && (below_idx == Some(p_idx) || right_of_idx == Some(p_idx))
                {
                    return Err(VaultError::validation(
                        "relative layout anchor cannot reference the node's 'inside' parent",
                    ));
                }

                let resolve_explicit_frame = |elements: &[ExcalidrawElement],
                                              fname: &str|
                 -> VaultResult<usize> {
                    elements
                        .iter()
                        .position(|e| {
                            !e.is_deleted
                                && (e.element_type == "frame" || e.element_type == "magicframe")
                                && (e.name.as_deref() == Some(fname) || e.id == fname)
                        })
                        .ok_or_else(|| VaultError::not_found(format!("frame '{fname}' not found")))
                };

                let explicit_frame_name = spec
                    .frame
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let mut frame_id: Option<String> = None;
                let (pos_x, pos_y) = if let Some(p_idx) = inside_idx {
                    let parent = parsed.scene.elements[p_idx].clone();
                    let parent_rect = Rect::from_element(&parent);
                    let parent_fs = find_bound_text_indices(&parsed.scene.elements, p_idx)
                        .first()
                        .and_then(|&ti| parsed.scene.elements[ti].font_size)
                        .unwrap_or(18.0);
                    let parent_label = bound_labels
                        .get(&parent.id)
                        .map(String::as_str)
                        .unwrap_or("");
                    let top_pad = calc_parent_top_pad(parent_label, parent_fs);

                    let child_bottom = parsed
                        .scene
                        .elements
                        .iter()
                        .enumerate()
                        .filter(|&(idx, e)| {
                            idx != p_idx
                                && !e.is_deleted
                                && is_shape_node_type(&e.element_type)
                                && parent_rect
                                    .contains_point(e.x + e.width * 0.5, e.y + e.height * 0.5)
                        })
                        .map(|(_, e)| e.y + e.height.abs())
                        .reduce(f64::max);

                    let default_x = parent.x + NEST_PAD_X;
                    let default_y = match child_bottom {
                        Some(bottom) => bottom + SIBLING_GAP,
                        None => parent.y + top_pad,
                    };
                    let px = if let Some(ra) = right_of_idx {
                        let a = &parsed.scene.elements[ra];
                        a.x + a.width + SIBLING_GAP
                    } else if let Some(ex) = spec.x {
                        ex
                    } else if let Some(ba) = below_idx {
                        parsed.scene.elements[ba].x
                    } else {
                        default_x
                    };
                    let py = if let Some(ba) = below_idx {
                        let a = &parsed.scene.elements[ba];
                        a.y + a.height + SIBLING_GAP
                    } else if let Some(ey) = spec.y {
                        ey
                    } else if let Some(ra) = right_of_idx {
                        parsed.scene.elements[ra].y
                    } else {
                        default_y
                    };

                    // Expand parent to enclose new child + padding, and keep parent label top-aligned
                    let req_w = (px + w + NEST_PAD_X) - parent.x;
                    let req_h = (py + h + NEST_PAD_BOTTOM) - parent.y;
                    {
                        let p_mut = &mut parsed.scene.elements[p_idx];
                        p_mut.width = p_mut.width.max(req_w);
                        p_mut.height = p_mut.height.max(req_h);
                        touch_element(p_mut, now);
                    }
                    let new_parent_rect = Rect::from_element(&parsed.scene.elements[p_idx]);
                    for tidx in find_bound_text_indices(&parsed.scene.elements, p_idx) {
                        let t = &mut parsed.scene.elements[tidx];
                        if t.vertical_align.as_deref() != Some("top") {
                            t.vertical_align = Some("top".to_string());
                        }
                        let (tx, ty) = position_bound_text_in_shape(
                            new_parent_rect,
                            t.width,
                            t.height,
                            t.text_align.as_deref(),
                            t.vertical_align.as_deref(),
                        );
                        t.x = tx;
                        t.y = ty;
                        touch_element(t, now);
                    }

                    frame_id = if let Some(fname) = explicit_frame_name {
                        let fidx = resolve_explicit_frame(&parsed.scene.elements, fname)?;
                        let fid = parsed.scene.elements[fidx].id.clone();
                        expand_frame_to_enclose(
                            &mut parsed.scene.elements,
                            &fid,
                            new_parent_rect,
                            now,
                        );
                        Some(fid)
                    } else {
                        if let Some(pfid) = parent.frame_id.as_deref() {
                            expand_frame_to_enclose(
                                &mut parsed.scene.elements,
                                pfid,
                                new_parent_rect,
                                now,
                            );
                        }
                        parent.frame_id.clone()
                    };
                    (px, py)
                } else if below_idx.is_some() || right_of_idx.is_some() {
                    let px = if let Some(ra) = right_of_idx {
                        let a = &parsed.scene.elements[ra];
                        a.x + a.width + SIBLING_GAP
                    } else if let Some(ex) = spec.x {
                        ex
                    } else if let Some(ba) = below_idx {
                        parsed.scene.elements[ba].x
                    } else {
                        100.0
                    };
                    let py = if let Some(ba) = below_idx {
                        let a = &parsed.scene.elements[ba];
                        a.y + a.height + SIBLING_GAP
                    } else if let Some(ey) = spec.y {
                        ey
                    } else if let Some(ra) = right_of_idx {
                        parsed.scene.elements[ra].y
                    } else {
                        100.0
                    };
                    if let Some(fname) = explicit_frame_name {
                        let fidx = resolve_explicit_frame(&parsed.scene.elements, fname)?;
                        let fid = parsed.scene.elements[fidx].id.clone();
                        expand_frame_to_enclose(
                            &mut parsed.scene.elements,
                            &fid,
                            Rect { x: px, y: py, w, h },
                            now,
                        );
                        frame_id = Some(fid);
                    }
                    (px, py)
                } else if let Some(fname) = explicit_frame_name {
                    let frame_idx = resolve_explicit_frame(&parsed.scene.elements, fname)?;
                    let fid = parsed.scene.elements[frame_idx].id.clone();
                    let members_bottom = parsed
                        .scene
                        .elements
                        .iter()
                        .filter(|e| !e.is_deleted && e.frame_id.as_deref() == Some(&fid))
                        .map(|e| e.y + e.height.abs())
                        .fold(parsed.scene.elements[frame_idx].y + 40.0, f64::max);
                    let px = spec.x.unwrap_or(parsed.scene.elements[frame_idx].x + 40.0);
                    let py = spec.y.unwrap_or(members_bottom + 40.0);
                    expand_frame_to_enclose(
                        &mut parsed.scene.elements,
                        &fid,
                        Rect { x: px, y: py, w, h },
                        now,
                    );
                    frame_id = Some(fid);
                    (px, py)
                } else {
                    let max_bottom = parsed
                        .scene
                        .elements
                        .iter()
                        .filter(|e| !e.is_deleted)
                        .map(|e| e.y + e.height.abs())
                        .fold(40.0_f64, f64::max);
                    (spec.x.unwrap_or(100.0), spec.y.unwrap_or(max_bottom + 60.0))
                };

                let shape_idx = alloc_index();
                let text_idx = if spec.label.trim().is_empty() {
                    None
                } else {
                    Some(alloc_index())
                };
                let (shape, maybe_text) = make_shape_and_text(
                    spec,
                    &style,
                    "middle",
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
                    touch_element(f, now);
                } else if el_type == "text" {
                    let t = &mut parsed.scene.elements[target_idx];
                    t.text = Some(new_label.clone());
                    t.original_text = Some(new_label.clone());
                    let (tw, th) = estimate_text_size(new_label, t.font_size.unwrap_or(18.0));
                    t.width = tw;
                    t.height = th;
                    touch_element(t, now);
                } else {
                    let bound_indices = find_bound_text_indices(&parsed.scene.elements, target_idx);
                    if let Some(&tidx) = bound_indices.first() {
                        let parent = parsed.scene.elements[target_idx].clone();
                        let t = &mut parsed.scene.elements[tidx];
                        let fs = t.font_size.unwrap_or(18.0);
                        let (tw, th) = estimate_text_size(new_label, fs);
                        t.text = Some(new_label.clone());
                        t.original_text = Some(new_label.clone());
                        t.width = tw;
                        t.height = th;
                        let (tx, ty) =
                            if parent.element_type == "arrow" || parent.element_type == "line" {
                                let (mx, my) = arrow_midpoint(&parent);
                                (mx - tw * 0.5, my - th * 0.5)
                            } else {
                                position_bound_text_in_shape(
                                    Rect::from_element(&parent),
                                    tw,
                                    th,
                                    t.text_align.as_deref(),
                                    t.vertical_align.as_deref(),
                                )
                            };
                        t.x = tx;
                        t.y = ty;
                        touch_element(t, now);

                        touch_element(&mut parsed.scene.elements[target_idx], now);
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
                        touch_element(p, now);
                        let (px, py, pw, ph) = (p.x, p.y, p.width, p.height);
                        let pfid = p.frame_id.clone();
                        let pcolor = p.stroke_color.clone();
                        let popacity = p.opacity;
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
                            opacity: popacity,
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
            ExcalidrawPatchOp::MoveElement { target, x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return Err(VaultError::validation(
                        "MoveElement coordinates x and y must be finite",
                    ));
                }
                let target_idx = resolve_patch_target(
                    target,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                    &active_bound_text_ids,
                )?;
                let bound_indices = find_bound_text_indices(&parsed.scene.elements, target_idx);
                let el = &mut parsed.scene.elements[target_idx];
                let dx = *x - el.x;
                let dy = *y - el.y;
                el.x = *x;
                el.y = *y;
                touch_element(el, now);

                for tidx in bound_indices {
                    let t = &mut parsed.scene.elements[tidx];
                    t.x += dx;
                    t.y += dy;
                    touch_element(t, now);
                }
            }
            ExcalidrawPatchOp::ResizeElement {
                target,
                width,
                height,
            } => {
                if !width.is_finite() || *width <= 0.0 || !height.is_finite() || *height <= 0.0 {
                    return Err(VaultError::validation(
                        "ResizeElement width and height must be finite and > 0",
                    ));
                }
                let target_idx = resolve_patch_target(
                    target,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                    &active_bound_text_ids,
                )?;
                let bound_indices = find_bound_text_indices(&parsed.scene.elements, target_idx);
                let shape_rect = {
                    let el = &mut parsed.scene.elements[target_idx];
                    el.width = *width;
                    el.height = *height;
                    touch_element(el, now);
                    Rect {
                        x: el.x,
                        y: el.y,
                        w: *width,
                        h: *height,
                    }
                };
                for tidx in bound_indices {
                    let t = &mut parsed.scene.elements[tidx];
                    let (tx, ty) = position_bound_text_in_shape(
                        shape_rect,
                        t.width,
                        t.height,
                        t.text_align.as_deref(),
                        t.vertical_align.as_deref(),
                    );
                    t.x = tx;
                    t.y = ty;
                    touch_element(t, now);
                }
            }
            ExcalidrawPatchOp::UpdateStyle {
                target,
                color,
                background_color,
                stroke_style,
                fill_style,
                text_align,
                vertical_align,
                font_size,
                opacity,
            } => {
                let style = validate_style_fields(
                    color.as_deref(),
                    background_color.as_deref(),
                    stroke_style.as_deref(),
                    fill_style.as_deref(),
                    text_align.as_deref(),
                    vertical_align.as_deref(),
                    *font_size,
                    *opacity,
                    true,
                )?;
                let target_idx = resolve_patch_target(
                    target,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &bound_labels,
                    &active_bound_text_ids,
                )?;
                let bound_indices = find_bound_text_indices(&parsed.scene.elements, target_idx);
                let is_text = parsed.scene.elements[target_idx].element_type == "text";
                {
                    let el = &mut parsed.scene.elements[target_idx];
                    if let Some(c) = &style.color {
                        el.stroke_color = c.clone();
                    }
                    if let Some(bg) = &style.background_color {
                        el.background_color = bg.clone();
                    }
                    if let Some(ss) = &style.stroke_style {
                        el.stroke_style = ss.clone();
                    }
                    if let Some(fs) = &style.fill_style {
                        el.fill_style = fs.clone();
                    }
                    if let Some(op) = style.opacity {
                        el.opacity = f64::from(op);
                    }
                    if is_text {
                        if let Some(ta) = &style.text_align {
                            el.text_align = Some(ta.clone());
                        }
                        if let Some(va) = &style.vertical_align {
                            el.vertical_align = Some(va.clone());
                        }
                        if let Some(sz) = style.font_size {
                            el.font_size = Some(sz);
                            let (tw, th) = estimate_text_size(el.text.as_deref().unwrap_or(""), sz);
                            el.width = tw;
                            el.height = th;
                        }
                    }
                    touch_element(el, now);
                }

                if !is_text && !bound_indices.is_empty() {
                    let parent = parsed.scene.elements[target_idx].clone();
                    let parent_rect = Rect::from_element(&parent);
                    let needs_reposition = style.text_align.is_some()
                        || style.vertical_align.is_some()
                        || style.font_size.is_some();
                    for tidx in bound_indices {
                        let t = &mut parsed.scene.elements[tidx];
                        if let Some(c) = &style.color {
                            t.stroke_color = c.clone();
                        }
                        if let Some(op) = style.opacity {
                            t.opacity = f64::from(op);
                        }
                        if let Some(ta) = &style.text_align {
                            t.text_align = Some(ta.clone());
                        }
                        if let Some(va) = &style.vertical_align {
                            t.vertical_align = Some(va.clone());
                        }
                        if let Some(sz) = style.font_size {
                            t.font_size = Some(sz);
                            let (tw, th) = estimate_text_size(t.text.as_deref().unwrap_or(""), sz);
                            t.width = tw;
                            t.height = th;
                        }
                        if needs_reposition {
                            let (tx, ty) = if parent.element_type == "arrow"
                                || parent.element_type == "line"
                            {
                                let (mx, my) = arrow_midpoint(&parent);
                                (mx - t.width * 0.5, my - t.height * 0.5)
                            } else {
                                position_bound_text_in_shape(
                                    parent_rect,
                                    t.width,
                                    t.height,
                                    t.text_align.as_deref(),
                                    t.vertical_align.as_deref(),
                                )
                            };
                            t.x = tx;
                            t.y = ty;
                        }
                        touch_element(t, now);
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
                vertical_align: Some("bottom".into()),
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
}
