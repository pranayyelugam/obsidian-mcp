use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::sync::atomic::AtomicU64;

pub const EXCALIDRAW_BANNER: &str = "==⚠  Switch to EXCALIDRAW VIEW in the MORE OPTIONS menu of this document. ⚠== You can decompress Drawing data with the command palette: 'Decompress current Excalidraw file'. For more info check in plugin settings under 'Saving'";

pub(super) static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(super) static WIKILINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[\[([^\[\]\n]+)\]\]").expect("valid wikilink regex"));
pub(super) static MD_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[[^\[\]\n]*\]\(([^()\s\n]+)\)").expect("valid md link regex"));
pub(super) static BANNER_RE: LazyLock<Regex> = LazyLock::new(|| {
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

fn de_null_scene_type<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_else(default_scene_type))
}

fn de_null_scene_version<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u32>::deserialize(deserializer)?.unwrap_or_else(default_scene_version))
}

fn de_null_stroke_color<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_else(default_stroke_color))
}

fn de_null_bg_color<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_else(default_bg_color))
}

fn de_null_fill_style<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_else(default_fill_style))
}

fn de_null_stroke_width<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or_else(default_stroke_width))
}

fn de_null_stroke_style<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_else(default_stroke_style))
}

fn de_null_roughness<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or_else(default_roughness))
}

fn de_null_opacity<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or_else(default_opacity))
}

fn de_null_element_version<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u32>::deserialize(deserializer)?.unwrap_or_else(default_element_version))
}

fn default_scene_type() -> String {
    "excalidraw".to_string()
}

fn default_scene_version() -> u32 {
    2
}

pub(super) fn default_stroke_color() -> String {
    "#1e1e1e".to_string()
}

pub(super) fn default_bg_color() -> String {
    "transparent".to_string()
}

pub(super) fn default_fill_style() -> String {
    "solid".to_string()
}

pub(super) fn default_stroke_width() -> f64 {
    2.0
}

pub(super) fn default_stroke_style() -> String {
    "solid".to_string()
}

pub(super) fn default_roughness() -> f64 {
    1.0
}

pub(super) fn default_opacity() -> f64 {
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
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub focus: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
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
    #[serde(
        rename = "type",
        default = "default_scene_type",
        deserialize_with = "de_null_scene_type"
    )]
    pub scene_type: String,
    #[serde(
        default = "default_scene_version",
        deserialize_with = "de_null_scene_version"
    )]
    pub version: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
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
    #[serde(
        rename = "strokeColor",
        default = "default_stroke_color",
        deserialize_with = "de_null_stroke_color"
    )]
    pub stroke_color: String,
    #[serde(
        rename = "backgroundColor",
        default = "default_bg_color",
        deserialize_with = "de_null_bg_color"
    )]
    pub background_color: String,
    #[serde(
        rename = "fillStyle",
        default = "default_fill_style",
        deserialize_with = "de_null_fill_style"
    )]
    pub fill_style: String,
    #[serde(
        rename = "strokeWidth",
        default = "default_stroke_width",
        deserialize_with = "de_null_stroke_width"
    )]
    pub stroke_width: f64,
    #[serde(
        rename = "strokeStyle",
        default = "default_stroke_style",
        deserialize_with = "de_null_stroke_style"
    )]
    pub stroke_style: String,
    #[serde(default = "default_roughness", deserialize_with = "de_null_roughness")]
    pub roughness: f64,
    #[serde(default = "default_opacity", deserialize_with = "de_null_opacity")]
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
    #[serde(
        default = "default_element_version",
        deserialize_with = "de_null_element_version"
    )]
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
    #[serde(rename = "rawText", default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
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
            raw_text: None,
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

/// Patch operations applicable to an existing `.excalidraw.md` or `.excalidraw` diagram.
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
