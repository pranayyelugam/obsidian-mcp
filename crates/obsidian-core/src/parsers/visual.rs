//! Pure-Rust image resizing, SVG rasterization, and diagram primitive rendering.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Cursor;
use std::sync::{Arc, LazyLock};

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use resvg::tiny_skia;
use resvg::usvg;

use crate::error::{VaultError, VaultResult};
use crate::parsers::excalidraw::{EdgeDirection, ParsedExcalidraw};
use crate::security::VaultJail;

pub const MAX_VISUAL_LONG_EDGE: u32 = 1568;
const MAX_RASTER_INPUT_DIM: u32 = 8000;
const MAX_SVG_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SVG_TARGET_EDGE: u32 = 4096;
const MAX_SVG_USE_EXPANSIONS: usize = 10_000;
const MAX_RASTER_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
const DIAGRAM_PADDING: f64 = 32.0;

/// Rasterized PNG image output ready for MCP image content encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedImage {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub source: &'static str,
}

/// Simple geometric shape primitive for SVG/PNG diagram rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgRenderShape {
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub angle: f64,
    pub stroke: String,
    pub fill: String,
    pub label: Option<String>,
    pub frame_name: Option<String>,
    pub text_align: String,
    pub vertical_align: String,
    pub font_size: f64,
    pub text_color: Option<String>,
    pub stroke_style: String,
    pub opacity: f64,
    pub stroke_width: f64,
    pub fill_style: String,
    pub roundness: bool,
    pub font_family: u32,
}

/// Polyline arrow primitive for SVG/PNG diagram rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgRenderArrow {
    pub points: Vec<(f64, f64)>,
    pub stroke: String,
    pub label: Option<String>,
    pub start_arrow: bool,
    pub end_arrow: bool,
    pub stroke_width: f64,
    pub stroke_style: String,
    pub angle: f64,
}

struct FontState {
    resolver: usvg::FontdbResolver,
    has_fonts: bool,
}

static SYSTEM_FONTS: LazyLock<FontState> = LazyLock::new(|| {
    let mut db = usvg::fontdb::Database::new();
    db.load_system_fonts();
    let has_fonts = db.faces().next().is_some();
    let shared = Arc::new(db);
    let resolver = usvg::FontdbResolver::new(move || Arc::clone(&shared));
    FontState {
        resolver,
        has_fonts,
    }
});

fn open_validated_raster_decoder(
    bytes: &[u8],
    max_long_edge: u32,
) -> VaultResult<(u32, u32, u32, impl image::ImageDecoder)> {
    if bytes.is_empty() {
        return Err(VaultError::validation("Raster image input is empty"));
    }

    let cap = if max_long_edge == 0 {
        MAX_VISUAL_LONG_EDGE
    } else {
        max_long_edge
    };

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_RASTER_INPUT_DIM);
    limits.max_image_height = Some(MAX_RASTER_INPUT_DIM);
    limits.max_alloc = Some(MAX_RASTER_ALLOC_BYTES);

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| VaultError::validation(format!("Failed to inspect raster image: {e}")))?;
    reader.limits(limits);

    let decoder = reader.into_decoder().map_err(|e| match &e {
        image::ImageError::Limits(_) => VaultError::limit_exceeded(format!(
            "Raster image exceeds {MAX_RASTER_INPUT_DIM}x{MAX_RASTER_INPUT_DIM} limit: {e}"
        )),
        _ => VaultError::validation(format!("Unsupported or invalid raster image: {e}")),
    })?;

    let (orig_w, orig_h) = decoder.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return Err(VaultError::validation(
            "Raster image has zero width or height",
        ));
    }
    if orig_w > MAX_RASTER_INPUT_DIM || orig_h > MAX_RASTER_INPUT_DIM {
        return Err(VaultError::limit_exceeded(format!(
            "Raster image dimensions {orig_w}x{orig_h} exceed {MAX_RASTER_INPUT_DIM}x{MAX_RASTER_INPUT_DIM} limit"
        )));
    }

    Ok((cap, orig_w, orig_h, decoder))
}

fn scale_dimensions_to_cap(w: u32, h: u32, cap: u32) -> (u32, u32) {
    if w <= cap && h <= cap {
        return (w, h);
    }
    let long = w.max(h) as f64;
    let scale = (cap as f64) / long;
    let tw = ((w as f64 * scale).round() as u32).clamp(1, cap);
    let th = ((h as f64 * scale).round() as u32).clamp(1, cap);
    (tw, th)
}

/// Decode a PNG, JPEG, WebP, or GIF image, resize proportionally so its longest edge
/// does not exceed `max_long_edge` (defaulting to `MAX_VISUAL_LONG_EDGE` when `0`),
/// and re-encode as PNG.
///
/// Images exceeding `8000x8000` pixels are rejected before full pixel decoding.
pub fn resize_raster_to_png(bytes: &[u8], max_long_edge: u32) -> VaultResult<RenderedImage> {
    let (cap, orig_w, orig_h, decoder) = open_validated_raster_decoder(bytes, max_long_edge)?;

    let img = DynamicImage::from_decoder(decoder).map_err(|e| match &e {
        image::ImageError::Limits(_) => VaultError::limit_exceeded(format!(
            "Raster image exceeds memory or dimension limits: {e}"
        )),
        _ => VaultError::validation(format!("Failed to decode raster image: {e}")),
    })?;

    let resized = if orig_w > cap || orig_h > cap {
        img.resize(cap, cap, FilterType::Lanczos3)
    } else {
        img
    };

    let width = resized.width();
    let height = resized.height();
    let mut png_bytes = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| VaultError::internal(format!("Failed to encode PNG: {e}")))?;

    Ok(RenderedImage {
        png_bytes,
        width,
        height,
        source: "raster",
    })
}

fn prepare_validated_svg_tree(
    svg_bytes: &[u8],
    max_long_edge: u32,
) -> VaultResult<(usvg::Tree, u32, u32, f32, f32)> {
    if svg_bytes.is_empty() {
        return Err(VaultError::validation("SVG input is empty"));
    }
    if svg_bytes.len() > MAX_SVG_INPUT_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "SVG input ({} bytes) exceeds maximum {} byte limit",
            svg_bytes.len(),
            MAX_SVG_INPUT_BYTES
        )));
    }
    if svg_bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(VaultError::validation(
            "Compressed SVGZ input is not allowed",
        ));
    }

    let max_edge = if max_long_edge == 0 {
        MAX_VISUAL_LONG_EDGE
    } else {
        max_long_edge
    };
    if max_edge > MAX_SVG_TARGET_EDGE {
        return Err(VaultError::limit_exceeded(format!(
            "SVG target edge {max_edge} exceeds maximum {MAX_SVG_TARGET_EDGE}px"
        )));
    }

    let svg_str = std::str::from_utf8(svg_bytes)
        .map_err(|e| VaultError::validation(format!("SVG input is not valid UTF-8: {e}")))?;

    let doc = roxmltree::Document::parse_with_options(
        svg_str,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 50_000,
            ..Default::default()
        },
    )
    .map_err(map_roxmltree_error)?;

    validate_svg_use_graph(&doc)?;

    let opt = usvg::Options {
        resources_dir: None,
        ..usvg::Options::default()
    };

    // Disable all external and embedded data:image/* resolution for sandbox and bomb safety.
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
        font: &SYSTEM_FONTS.resolver,
    };

    let tree = usvg::Tree::from_xmltree(&doc, &opt, &resolvers)
        .map_err(|e| VaultError::validation(format!("Invalid SVG document: {e}")))?;

    let svg_size = tree.size();
    let src_w = svg_size.width();
    let src_h = svg_size.height();
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
        return Err(VaultError::validation("SVG has invalid or zero dimensions"));
    }

    let long_edge = src_w.max(src_h);
    let scale = if long_edge > max_edge as f32 {
        (max_edge as f32) / long_edge
    } else {
        1.0
    };

    let target_w = ((src_w * scale).round() as u32).clamp(1, max_edge);
    let target_h = ((src_h * scale).round() as u32).clamp(1, max_edge);
    Ok((tree, target_w, target_h, src_w, src_h))
}

/// Rasterize SVG bytes into a white-background PNG capped at `max_long_edge`
/// (defaulting to `MAX_VISUAL_LONG_EDGE` when `0`).
///
/// Rejects empty inputs, inputs exceeding 4 MiB, compressed SVGZ (`[0x1f, 0x8b]`),
/// DTDs/entity expansions, cyclic or exponential `<use>` chains, zero/invalid dimensions,
/// and target scales above `4096px`.
pub fn rasterize_svg_to_png(svg_bytes: &[u8], max_long_edge: u32) -> VaultResult<RenderedImage> {
    let (tree, target_w, target_h, src_w, src_h) =
        prepare_validated_svg_tree(svg_bytes, max_long_edge)?;

    let mut pixmap = tiny_skia::Pixmap::new(target_w, target_h)
        .ok_or_else(|| VaultError::internal("Failed to allocate pixmap for SVG rasterization"))?;
    pixmap.fill(tiny_skia::Color::WHITE);

    let transform =
        tiny_skia::Transform::from_scale((target_w as f32) / src_w, (target_h as f32) / src_h);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let png_bytes = pixmap
        .encode_png()
        .map_err(|e| VaultError::internal(format!("Failed to encode rasterized PNG: {e}")))?;

    Ok(RenderedImage {
        png_bytes,
        width: target_w,
        height: target_h,
        source: "svg",
    })
}

fn map_roxmltree_error(err: roxmltree::Error) -> VaultError {
    match err {
        roxmltree::Error::NodesLimitReached => {
            VaultError::limit_exceeded(format!("SVG XML node limit exceeded: {err}"))
        }
        other => VaultError::validation(format!("Invalid SVG XML: {other}")),
    }
}

#[derive(Clone, Copy)]
enum UseVisitState {
    Visiting,
    Done(usize),
}

fn use_target_id<'a>(node: roxmltree::Node<'a, 'a>) -> Option<&'a str> {
    let raw = node
        .attribute("href")
        .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))?;
    let id = raw.trim().strip_prefix('#')?;
    if id.is_empty() { None } else { Some(id) }
}

fn validate_svg_use_graph(doc: &roxmltree::Document<'_>) -> VaultResult<()> {
    let mut by_id: HashMap<&str, roxmltree::NodeId> = HashMap::new();
    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        if let Some(id) = node.attribute("id")
            && !id.is_empty()
        {
            by_id.entry(id).or_insert(node.id());
        }
    }

    let mut state: HashMap<roxmltree::NodeId, UseVisitState> = HashMap::new();
    let mut stack: Vec<(roxmltree::NodeId, bool)> = vec![(doc.root_element().id(), false)];

    while let Some((node_id, entered)) = stack.pop() {
        let Some(node) = doc.get_node(node_id) else {
            return Err(VaultError::validation("Invalid SVG node reference"));
        };

        if entered {
            let mut total: usize = 0;
            if node.is_element() && node.tag_name().name() == "use" {
                total = total.saturating_add(1);
                if let Some(target_id) = use_target_id(node)
                    && let Some(&target_node_id) = by_id.get(target_id)
                    && let Some(UseVisitState::Done(sub)) = state.get(&target_node_id)
                {
                    total = total.saturating_add(*sub);
                }
            }
            for child in node.children() {
                if child.is_element()
                    && let Some(UseVisitState::Done(sub)) = state.get(&child.id())
                {
                    total = total.saturating_add(*sub);
                }
            }
            if total > MAX_SVG_USE_EXPANSIONS {
                return Err(VaultError::limit_exceeded(format!(
                    "SVG <use> expansion count exceeds {MAX_SVG_USE_EXPANSIONS} limit"
                )));
            }
            state.insert(node_id, UseVisitState::Done(total));
            continue;
        }

        match state.get(&node_id) {
            Some(UseVisitState::Done(_)) => continue,
            Some(UseVisitState::Visiting) => {
                return Err(VaultError::validation(
                    "SVG contains cyclic <use> reference",
                ));
            }
            None => {}
        }

        state.insert(node_id, UseVisitState::Visiting);
        stack.push((node_id, true));

        for child in node.children() {
            if child.is_element() {
                match state.get(&child.id()) {
                    Some(UseVisitState::Visiting) => {
                        return Err(VaultError::validation(
                            "SVG contains cyclic <use> reference",
                        ));
                    }
                    Some(UseVisitState::Done(_)) => {}
                    None => stack.push((child.id(), false)),
                }
            }
        }
        if node.is_element()
            && node.tag_name().name() == "use"
            && let Some(target_id) = use_target_id(node)
            && let Some(&target_node_id) = by_id.get(target_id)
        {
            match state.get(&target_node_id) {
                Some(UseVisitState::Visiting) => {
                    return Err(VaultError::validation(
                        "SVG contains cyclic <use> reference",
                    ));
                }
                Some(UseVisitState::Done(_)) => {}
                None => stack.push((target_node_id, false)),
            }
        }
    }

    Ok(())
}

/// Build a sanitized SVG from diagram primitives and rasterize it to PNG.
///
/// Uses system fonts via `fontdb` when available and falls back to built-in
/// vector-stroke glyphs if no system fonts are installed.
pub fn render_diagram_primitives_to_png(
    shapes: &[SvgRenderShape],
    arrows: &[SvgRenderArrow],
    bg_color: &str,
    max_long_edge: u32,
) -> VaultResult<RenderedImage> {
    let svg = build_diagram_svg(shapes, arrows, bg_color, SYSTEM_FONTS.has_fonts);
    let mut rendered = rasterize_svg_to_png(svg.as_bytes(), max_long_edge)?;
    rendered.source = "diagram";
    Ok(rendered)
}

/// Reads an arbitrary vault image (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, or `.svg`)
/// through `VaultJail` and returns a PNG capped at `max_long_edge` (never returns raw SVG).
pub fn read_vault_image_as_png(
    jail: &VaultJail,
    rel_path: &str,
    max_long_edge: u32,
) -> VaultResult<RenderedImage> {
    let bin = jail.read_binary(rel_path)?;
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".svg") {
        rasterize_svg_to_png(&bin.bytes, max_long_edge)
    } else {
        resize_raster_to_png(&bin.bytes, max_long_edge)
    }
}

/// Validates a vault image and returns `(scaled_width, scaled_height, source)` without decoding pixels or encoding PNG.
pub fn inspect_vault_image_dimensions(
    jail: &VaultJail,
    rel_path: &str,
    max_long_edge: u32,
) -> VaultResult<(u32, u32, &'static str)> {
    let bin = jail.read_binary(rel_path)?;
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".svg") {
        let (_, w, h, _, _) = prepare_validated_svg_tree(&bin.bytes, max_long_edge)?;
        Ok((w, h, "svg"))
    } else {
        let (cap, orig_w, orig_h, _decoder) =
            open_validated_raster_decoder(&bin.bytes, max_long_edge)?;
        let (w, h) = scale_dimensions_to_cap(orig_w, orig_h, cap);
        Ok((w, h, "raster"))
    }
}

/// 3-tier Excalidraw visual preview pipeline:
/// 1. Fresh companion `.excalidraw.png` / `.png` (`mtime >= source_mtime_ns`) when no frame zoom is requested
/// 2. Fresh companion `.excalidraw.svg` / `.svg` rasterized to PNG when no frame zoom is requested
/// 3. Direct pure-Rust Excalidraw scene -> crisp SVG -> `resvg` PNG rendering (also used for frame zoom)
pub fn render_excalidraw_with_companions(
    jail: &VaultJail,
    rel_path: &str,
    source_mtime_ns: i128,
    parsed: &ParsedExcalidraw,
    frame_filter: Option<&str>,
    max_long_edge: u32,
) -> VaultResult<RenderedImage> {
    if frame_filter.is_none() {
        let (png_companion, svg_companion) = excalidraw_companion_paths(rel_path);
        if let Some(png_path) = png_companion
            && let Ok(stat) = jail.stat(&png_path, false)
            && stat.mtime_ns >= source_mtime_ns
            && let Ok(bin) = jail.read_binary(&png_path)
            && let Ok(mut img) = resize_raster_to_png(&bin.bytes, max_long_edge)
        {
            img.source = "companion_png";
            return Ok(img);
        }
        if let Some(svg_path) = svg_companion
            && let Ok(stat) = jail.stat(&svg_path, false)
            && stat.mtime_ns >= source_mtime_ns
            && let Ok(bin) = jail.read_binary(&svg_path)
            && let Ok(mut img) = rasterize_svg_to_png(&bin.bytes, max_long_edge)
        {
            img.source = "companion_svg";
            return Ok(img);
        }
    }

    render_excalidraw_scene_to_png(parsed, frame_filter, max_long_edge)
}

/// Renders an already-parsed Excalidraw scene (or a single frame if `frame_filter` is provided)
/// directly to PNG via pure-Rust SVG generation and `resvg`.
pub fn render_excalidraw_scene_to_png(
    parsed: &ParsedExcalidraw,
    frame_filter: Option<&str>,
    max_long_edge: u32,
) -> VaultResult<RenderedImage> {
    let allowed_ids: Option<HashSet<String>> = if let Some(fq) = frame_filter {
        let frame = parsed
            .graph
            .frames
            .iter()
            .find(|f| f.id == fq || f.name.eq_ignore_ascii_case(fq))
            .ok_or_else(|| VaultError::not_found(format!("Excalidraw frame '{fq}' not found")))?;
        let mut set: HashSet<String> = frame.member_ids.iter().cloned().collect();
        set.insert(frame.id.clone());
        for el in &parsed.scene.elements {
            if !el.is_deleted && el.frame_id.as_deref() == Some(frame.id.as_str()) {
                set.insert(el.id.clone());
            }
        }
        Some(set)
    } else {
        None
    };

    let node_labels: HashMap<&str, &str> = parsed
        .graph
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.label.as_str()))
        .collect();
    let edge_by_id: HashMap<&str, (Option<&str>, EdgeDirection)> = parsed
        .graph
        .edges
        .iter()
        .map(|e| (e.id.as_str(), (e.label.as_deref(), e.direction)))
        .collect();

    let assignments = crate::parsers::excalidraw::classify_text_assignments(&parsed.scene);
    let mut text_by_id = HashMap::new();
    let mut active_shape_or_arrow_ids = HashSet::new();
    let mut active_arrow_ids = HashSet::new();
    for el in &parsed.scene.elements {
        if el.is_deleted {
            continue;
        }
        if el.element_type == "text" {
            text_by_id.insert(el.id.as_str(), el);
        } else if el.element_type != "frame" && el.element_type != "magicframe" {
            active_shape_or_arrow_ids.insert(el.id.as_str());
            if el.element_type == "arrow"
                || el.element_type == "line"
                || el.element_type == "freedraw"
            {
                active_arrow_ids.insert(el.id.as_str());
            }
        }
    }

    let mut bound_text_by_container = HashMap::new();
    let mut bound_text_ids = HashSet::new();
    for el in &parsed.scene.elements {
        if el.is_deleted || el.element_type != "text" {
            continue;
        }
        if let Some(cid) = el.container_id.as_deref()
            && active_shape_or_arrow_ids.contains(cid)
        {
            bound_text_ids.insert(el.id.as_str());
            bound_text_by_container.entry(cid).or_insert(el);
        }
    }
    for el in &parsed.scene.elements {
        if el.is_deleted {
            continue;
        }
        if let Some(bounds) = &el.bound_elements {
            for b in bounds {
                if b.element_type == "text"
                    && let Some(&text_el) = text_by_id.get(b.id.as_str())
                {
                    bound_text_ids.insert(text_el.id.as_str());
                    bound_text_by_container
                        .entry(el.id.as_str())
                        .or_insert(text_el);
                }
            }
        }
    }

    // Text elements spatially inferred onto an arrow are rendered as edge label pills; skip them
    // from standalone text rendering so inferred arrow labels are never drawn twice.
    let inferred_arrow_text_ids: HashSet<&str> = assignments
        .text_to_target
        .iter()
        .filter_map(|(tid, cid)| {
            active_arrow_ids
                .contains(cid.as_str())
                .then_some(tid.as_str())
        })
        .collect();

    let mut ordered_elements: Vec<(usize, &crate::parsers::excalidraw::ExcalidrawElement)> = parsed
        .scene
        .elements
        .iter()
        .enumerate()
        .filter(|(_, el)| {
            !el.is_deleted
                && allowed_ids
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(&el.id))
        })
        .collect();
    ordered_elements.sort_by(|(ia, a), (ib, b)| {
        let rank_of = |t: &str| match t {
            "frame" | "magicframe" => 0u8,
            "arrow" | "line" | "freedraw" => 2u8,
            _ => 1u8,
        };
        rank_of(&a.element_type)
            .cmp(&rank_of(&b.element_type))
            .then_with(|| {
                a.index
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.index.as_deref().unwrap_or(""))
            })
            .then_with(|| ia.cmp(ib))
    });

    let mut shapes = Vec::new();
    let mut arrows = Vec::new();

    for (_, el) in ordered_elements {
        let etype = el.element_type.as_str();
        let opacity = (el.opacity / 100.0).clamp(0.05, 1.0);
        let stroke_style = if el.stroke_style.trim().is_empty() {
            "solid".to_string()
        } else {
            el.stroke_style.trim().to_ascii_lowercase()
        };
        let fill_style = if el.fill_style.trim().is_empty() {
            "solid".to_string()
        } else {
            el.fill_style.trim().to_ascii_lowercase()
        };
        let stroke_width = if el.stroke_width.is_finite() && el.stroke_width > 0.0 {
            el.stroke_width.clamp(0.5, 12.0)
        } else {
            2.0
        };

        match etype {
            "frame" | "magicframe" => {
                shapes.push(SvgRenderShape {
                    kind: "frame".to_string(),
                    x: el.x,
                    y: el.y,
                    w: el.width,
                    h: el.height,
                    angle: el.angle,
                    stroke: "#868e96".to_string(),
                    fill: "transparent".to_string(),
                    label: None,
                    frame_name: el.name.clone().or_else(|| Some(el.id.clone())),
                    text_align: "left".to_string(),
                    vertical_align: "top".to_string(),
                    font_size: 13.0,
                    text_color: None,
                    stroke_style: "dashed".to_string(),
                    opacity,
                    stroke_width: 2.0,
                    fill_style: "solid".to_string(),
                    roundness: true,
                    font_family: 2,
                });
            }
            "rectangle" | "ellipse" | "diamond" | "image" | "embeddable" | "iframe" => {
                let (label, text_align, vertical_align, font_size, text_color, font_family) =
                    if let Some(&t_el) = bound_text_by_container.get(el.id.as_str()) {
                        let txt = t_el
                            .text
                            .as_deref()
                            .or(t_el.original_text.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let ta = t_el
                            .text_align
                            .as_deref()
                            .unwrap_or("center")
                            .to_ascii_lowercase();
                        let va = t_el
                            .vertical_align
                            .as_deref()
                            .unwrap_or("middle")
                            .to_ascii_lowercase();
                        let fs = t_el.font_size.unwrap_or(14.0).clamp(9.0, 48.0);
                        let ff = t_el.font_family.unwrap_or(2);
                        (txt, ta, va, fs, Some(t_el.stroke_color.clone()), ff)
                    } else {
                        let fallback_label = if matches!(etype, "image" | "embeddable" | "iframe") {
                            node_labels
                                .get(el.id.as_str())
                                .copied()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        } else {
                            el.name
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        };
                        (
                            fallback_label,
                            "center".to_string(),
                            "middle".to_string(),
                            14.0,
                            None,
                            2,
                        )
                    };
                let kind = if etype == "ellipse" || etype == "diamond" {
                    etype.to_string()
                } else {
                    "rectangle".to_string()
                };
                shapes.push(SvgRenderShape {
                    kind,
                    x: el.x,
                    y: el.y,
                    w: el.width,
                    h: el.height,
                    angle: el.angle,
                    stroke: el.stroke_color.clone(),
                    fill: el.background_color.clone(),
                    label,
                    frame_name: None,
                    text_align,
                    vertical_align,
                    font_size,
                    text_color,
                    stroke_style,
                    opacity,
                    stroke_width,
                    fill_style,
                    roundness: el.roundness.is_some(),
                    font_family,
                });
            }
            "text" => {
                if !bound_text_ids.contains(el.id.as_str())
                    && !inferred_arrow_text_ids.contains(el.id.as_str())
                {
                    let text = el
                        .text
                        .as_deref()
                        .or(el.original_text.as_deref())
                        .unwrap_or("")
                        .trim();
                    if !text.is_empty() {
                        shapes.push(SvgRenderShape {
                            kind: "text".to_string(),
                            x: el.x,
                            y: el.y,
                            w: el.width.max(20.0),
                            h: el.height.max(16.0),
                            angle: el.angle,
                            stroke: el.stroke_color.clone(),
                            fill: "transparent".to_string(),
                            label: Some(text.to_string()),
                            frame_name: None,
                            text_align: el
                                .text_align
                                .as_deref()
                                .unwrap_or("left")
                                .to_ascii_lowercase(),
                            vertical_align: el
                                .vertical_align
                                .as_deref()
                                .unwrap_or("top")
                                .to_ascii_lowercase(),
                            font_size: el.font_size.unwrap_or(14.0).clamp(9.0, 48.0),
                            text_color: Some(el.stroke_color.clone()),
                            stroke_style: "solid".to_string(),
                            opacity,
                            stroke_width: 1.5,
                            fill_style: "solid".to_string(),
                            roundness: false,
                            font_family: el.font_family.unwrap_or(2),
                        });
                    }
                }
            }
            "arrow" | "line" | "freedraw" => {
                let pts = el.points.as_deref().unwrap_or(&[]);
                if pts.len() >= 2 {
                    let abs_pts: Vec<(f64, f64)> =
                        pts.iter().map(|p| (el.x + p[0], el.y + p[1])).collect();
                    let (label, start_arrow, end_arrow) =
                        if let Some((lbl, dir)) = edge_by_id.get(el.id.as_str()) {
                            let (sa, ea) = match dir {
                                EdgeDirection::Forward => (false, true),
                                EdgeDirection::Backward => (true, false),
                                EdgeDirection::Bidirectional => (true, true),
                                EdgeDirection::Undirected => (false, false),
                            };
                            (lbl.map(str::to_string), sa, ea)
                        } else {
                            (
                                None,
                                el.start_arrowhead.is_some(),
                                el.end_arrowhead.is_some()
                                    || (etype == "arrow" && el.start_arrowhead.is_none()),
                            )
                        };
                    arrows.push(SvgRenderArrow {
                        points: abs_pts,
                        stroke: el.stroke_color.clone(),
                        label,
                        start_arrow,
                        end_arrow,
                        stroke_width,
                        stroke_style,
                        angle: el.angle,
                    });
                }
            }
            _ => {}
        }
    }

    if shapes.is_empty() && arrows.is_empty() {
        shapes.push(SvgRenderShape {
            kind: "text".to_string(),
            x: 0.0,
            y: 0.0,
            w: 240.0,
            h: 60.0,
            angle: 0.0,
            stroke: "#495057".to_string(),
            fill: "transparent".to_string(),
            label: Some("(empty diagram)".to_string()),
            frame_name: None,
            text_align: "center".to_string(),
            vertical_align: "middle".to_string(),
            font_size: 14.0,
            text_color: Some("#495057".to_string()),
            stroke_style: "solid".to_string(),
            opacity: 1.0,
            stroke_width: 1.5,
            fill_style: "solid".to_string(),
            roundness: false,
            font_family: 2,
        });
    }

    let bg = parsed
        .scene
        .app_state
        .get("viewBackgroundColor")
        .and_then(|v| v.as_str())
        .unwrap_or("#ffffff");

    let mut rendered = render_diagram_primitives_to_png(&shapes, &arrows, bg, max_long_edge)?;
    rendered.source = "excalidraw_scene";
    Ok(rendered)
}

fn excalidraw_companion_paths(rel_path: &str) -> (Option<String>, Option<String>) {
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".excalidraw.md") {
        let stem = &rel_path[..rel_path.len() - 3]; // keep `.excalidraw`
        (Some(format!("{stem}.png")), Some(format!("{stem}.svg")))
    } else if lower.ends_with(".excalidraw") {
        let stem = &rel_path[..rel_path.len() - ".excalidraw".len()];
        (Some(format!("{stem}.png")), Some(format!("{stem}.svg")))
    } else {
        (None, None)
    }
}

fn is_cjk_wide(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}

fn display_char_units(line: &str) -> f64 {
    line.chars()
        .map(|c| if is_cjk_wide(c) { 1.8 } else { 1.0 })
        .sum()
}

fn wrap_label_lines(text: &str, max_width_px: f64, font_size: f64) -> Vec<String> {
    let char_px = (font_size * 0.60).max(5.0);
    let max_units = (max_width_px / char_px).max(4.0);
    let mut wrapped = Vec::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim_end();
        if display_char_units(trimmed) <= max_units {
            wrapped.push(trimmed.to_string());
            continue;
        }
        let mut current = String::new();
        let mut current_units = 0.0_f64;
        for word in trimmed.split_whitespace() {
            let word_units = display_char_units(word);
            let space_units = if current.is_empty() { 0.0 } else { 1.0 };
            if !current.is_empty() && current_units + space_units + word_units > max_units {
                wrapped.push(std::mem::take(&mut current));
                current_units = 0.0;
            }
            if !current.is_empty() {
                current.push(' ');
                current_units += 1.0;
            }
            current.push_str(word);
            current_units += word_units;
        }
        if !current.is_empty() {
            wrapped.push(current);
        }
    }
    if wrapped.is_empty() {
        wrapped.push(String::new());
    }
    wrapped
}

fn font_family_css(font_family: u32) -> &'static str {
    match font_family {
        1 => "Comic Sans MS, Chalkboard SE, cursive, sans-serif",
        3 => "ui-monospace, SFMono-Regular, Menlo, monospace",
        _ => "sans-serif",
    }
}

fn rotate_points(pts: &[(f64, f64)], angle: f64) -> Vec<(f64, f64)> {
    if !angle.is_finite() || angle.abs() <= 1e-6 || pts.is_empty() {
        return pts.to_vec();
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(x, y) in pts {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let (sin_a, cos_a) = angle.sin_cos();
    pts.iter()
        .map(|&(px, py)| {
            let dx = px - cx;
            let dy = py - cy;
            (cx + dx * cos_a - dy * sin_a, cy + dx * sin_a + dy * cos_a)
        })
        .collect()
}

fn build_diagram_svg(
    shapes: &[SvgRenderShape],
    arrows: &[SvgRenderArrow],
    bg_color: &str,
    use_system_fonts: bool,
) -> String {
    let (vb_x, vb_y, vb_w, vb_h) = compute_diagram_viewbox(shapes, arrows);
    let bg = sanitize_color(bg_color, "#ffffff");

    let mut svg = String::with_capacity(2048);
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vb_x:.2} {vb_y:.2} {vb_w:.2} {vb_h:.2}\" width=\"{vb_w:.0}\" height=\"{vb_h:.0}\">"
    );

    let mut pattern_ids: HashMap<(String, String), String> = HashMap::new();
    let mut has_defs = false;
    let mut defs_buf = String::new();
    for (idx, s) in shapes.iter().enumerate() {
        let style = s.fill_style.trim().to_ascii_lowercase();
        if style == "hachure" || style == "cross-hatch" {
            let fill = sanitize_fill(&s.fill);
            if fill != "none" && !pattern_ids.contains_key(&(style.clone(), fill.clone())) {
                let pat_id = format!("pat_{}", pattern_ids.len());
                pattern_ids.insert((style.clone(), fill.clone()), pat_id.clone());
                let esc = escape_xml(&fill);
                if style == "hachure" {
                    let _ = writeln!(
                        defs_buf,
                        "    <pattern id=\"{pat_id}\" width=\"8\" height=\"8\" patternUnits=\"userSpaceOnUse\" patternTransform=\"rotate(45)\"><line x1=\"0\" y1=\"0\" x2=\"0\" y2=\"8\" stroke=\"{esc}\" stroke-width=\"1.6\"/></pattern>"
                    );
                } else {
                    let _ = writeln!(
                        defs_buf,
                        "    <pattern id=\"{pat_id}\" width=\"8\" height=\"8\" patternUnits=\"userSpaceOnUse\" patternTransform=\"rotate(45)\"><line x1=\"0\" y1=\"0\" x2=\"0\" y2=\"8\" stroke=\"{esc}\" stroke-width=\"1.4\"/><line x1=\"0\" y1=\"0\" x2=\"8\" y2=\"0\" stroke=\"{esc}\" stroke-width=\"1.4\"/></pattern>"
                    );
                }
                has_defs = true;
            }
        }
        if s.label.is_some()
            && !s.kind.eq_ignore_ascii_case("text")
            && !s.kind.eq_ignore_ascii_case("frame")
            && s.x.is_finite()
            && s.y.is_finite()
            && s.w.is_finite()
            && s.h.is_finite()
        {
            let x = s.x.min(s.x + s.w);
            let y = s.y.min(s.y + s.h);
            let w = s.w.abs().max(1.0);
            let h = s.h.abs().max(1.0);
            let _ = writeln!(
                defs_buf,
                "    <clipPath id=\"clip_{idx}\"><rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\"/></clipPath>"
            );
            has_defs = true;
        }
    }
    if has_defs {
        svg.push_str("  <defs>\n");
        svg.push_str(&defs_buf);
        svg.push_str("  </defs>\n");
    }

    let _ = writeln!(
        svg,
        "  <rect x=\"{vb_x:.2}\" y=\"{vb_y:.2}\" width=\"{vb_w:.2}\" height=\"{vb_h:.2}\" fill=\"{}\"/>",
        escape_xml(&bg)
    );

    let frame_rects: Vec<(f64, f64, f64, f64)> = shapes
        .iter()
        .filter(|s| {
            s.kind.eq_ignore_ascii_case("frame")
                && s.x.is_finite()
                && s.y.is_finite()
                && s.w.is_finite()
                && s.h.is_finite()
        })
        .map(|s| (s.x, s.y, s.w, s.h))
        .collect();

    for (idx, shape) in shapes.iter().enumerate() {
        append_shape_svg(&mut svg, idx, shape, &pattern_ids, use_system_fonts);
    }
    for arrow in arrows {
        append_arrow_svg(&mut svg, arrow, &frame_rects, &bg, use_system_fonts);
    }

    svg.push_str("</svg>");
    svg
}

fn compute_diagram_viewbox(
    shapes: &[SvgRenderShape],
    arrows: &[SvgRenderArrow],
) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for s in shapes {
        if !(s.x.is_finite() && s.y.is_finite() && s.w.is_finite() && s.h.is_finite()) {
            continue;
        }
        let x0 = s.x.min(s.x + s.w);
        let x1 = s.x.max(s.x + s.w);
        let y0 = s.y.min(s.y + s.h);
        let y1 = s.y.max(s.y + s.h);
        // Add small margin for rotated bounding boxes.
        let extra = if s.angle.abs() > 1e-6 {
            (s.w.abs().max(s.h.abs())) * 0.25
        } else {
            0.0
        };
        min_x = min_x.min(x0 - extra);
        min_y = min_y.min(y0 - extra);
        max_x = max_x.max(x1 + extra);
        max_y = max_y.max(y1 + extra);
    }

    for a in arrows {
        let rotated_pts = rotate_points(&a.points, a.angle);
        for &(px, py) in &rotated_pts {
            if px.is_finite() && py.is_finite() {
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
            }
        }
    }

    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return (0.0, 0.0, 200.0, 120.0);
    }

    let vx = min_x - DIAGRAM_PADDING;
    let vy = min_y - DIAGRAM_PADDING;
    let vw = (max_x - min_x + DIAGRAM_PADDING * 2.0).max(64.0);
    let vh = (max_y - min_y + DIAGRAM_PADDING * 2.0).max(64.0);
    (vx, vy, vw, vh)
}

fn append_shape_svg(
    svg: &mut String,
    shape_idx: usize,
    shape: &SvgRenderShape,
    pattern_ids: &HashMap<(String, String), String>,
    use_system_fonts: bool,
) {
    if !(shape.x.is_finite() && shape.y.is_finite() && shape.w.is_finite() && shape.h.is_finite()) {
        return;
    }

    let x = shape.x.min(shape.x + shape.w);
    let y = shape.y.min(shape.y + shape.h);
    let w = shape.w.abs().max(1.0);
    let h = shape.h.abs().max(1.0);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;

    let stroke = sanitize_color(&shape.stroke, "#1e1e1e");
    let raw_fill = sanitize_fill(&shape.fill);
    let fstyle = shape.fill_style.trim().to_ascii_lowercase();
    let fill = if raw_fill != "none"
        && let Some(pat_id) = pattern_ids.get(&(fstyle, raw_fill.clone()))
    {
        format!("url(#{pat_id})")
    } else {
        raw_fill
    };
    let kind = shape.kind.trim().to_ascii_lowercase();
    let stroke_w = if shape.stroke_width.is_finite() && shape.stroke_width > 0.0 {
        shape.stroke_width.clamp(0.5, 12.0)
    } else {
        2.0
    };
    let rx_val = if shape.roundness { "6" } else { "0" };
    let dash_attr = match shape.stroke_style.trim().to_ascii_lowercase().as_str() {
        "dashed" => " stroke-dasharray=\"8 6\"",
        "dotted" => " stroke-dasharray=\"2 5\"",
        _ => "",
    };
    let opacity_attr = if shape.opacity.is_finite() && shape.opacity < 0.999 {
        format!(" opacity=\"{:.2}\"", shape.opacity.clamp(0.05, 1.0))
    } else {
        String::new()
    };

    let rotated = shape.angle.is_finite() && shape.angle.abs() > 1e-6;
    if rotated {
        let deg = shape.angle.to_degrees();
        let _ = writeln!(svg, "  <g transform=\"rotate({deg:.2} {cx:.2} {cy:.2})\">");
    }

    match kind.as_str() {
        "ellipse" | "circle" => {
            let rx = w * 0.5;
            let ry = h * 0.5;
            let _ = writeln!(
                svg,
                "  <ellipse cx=\"{cx:.2}\" cy=\"{cy:.2}\" rx=\"{rx:.2}\" ry=\"{ry:.2}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"{stroke_w:.2}\"{dash_attr}{opacity_attr}/>",
                escape_xml(&fill),
                escape_xml(&stroke),
            );
        }
        "diamond" => {
            let pts = format!(
                "{cx:.2},{y:.2} {:.2},{cy:.2} {cx:.2},{:.2} {x:.2},{cy:.2}",
                x + w,
                y + h
            );
            let _ = writeln!(
                svg,
                "  <polygon points=\"{pts}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"{stroke_w:.2}\"{dash_attr}{opacity_attr}/>",
                escape_xml(&fill),
                escape_xml(&stroke),
            );
        }
        "frame" => {
            let _ = writeln!(
                svg,
                "  <rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" rx=\"6\" fill=\"none\" stroke=\"{}\" stroke-width=\"{stroke_w:.2}\" stroke-dasharray=\"6 4\"{opacity_attr}/>",
                escape_xml(&stroke),
            );
            if let Some(fname) = &shape.frame_name {
                append_label_aligned(
                    svg,
                    fname,
                    x + 12.0,
                    y - 10.0,
                    &stroke,
                    13.0,
                    "left",
                    "middle",
                    shape.font_family,
                    use_system_fonts,
                );
            }
        }
        "text" => {
            // Standalone text element: no box border.
        }
        _ => {
            let _ = writeln!(
                svg,
                "  <rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" rx=\"{rx_val}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"{stroke_w:.2}\"{dash_attr}{opacity_attr}/>",
                escape_xml(&fill),
                escape_xml(&stroke),
            );
        }
    }

    if let Some(label) = &shape.label {
        let raw_text_color = shape.text_color.as_deref().unwrap_or(&stroke);
        let text_color = sanitize_color(raw_text_color, "#1e1e1e");
        let text_color = if text_color == "none" || text_color.eq_ignore_ascii_case("transparent") {
            "#1e1e1e".to_string()
        } else {
            text_color
        };

        let pad: f64 = if kind == "text" { 0.0 } else { 10.0 };
        let ix = x + pad.min(w * 0.25);
        let iy = y + pad.min(h * 0.25);
        let iw = (w - 2.0 * pad.min(w * 0.25)).max(1.0);
        let ih = (h - 2.0 * pad.min(h * 0.25)).max(1.0);

        let h_align = shape.text_align.trim().to_ascii_lowercase();
        let v_align = shape.vertical_align.trim().to_ascii_lowercase();
        let font_size = if shape.font_size.is_finite() && shape.font_size > 1.0 {
            shape.font_size
        } else {
            14.0
        };

        let wrapped_text = if kind == "text" {
            label.clone()
        } else {
            wrap_label_lines(label, iw, font_size).join("\n")
        };

        let lx = match h_align.as_str() {
            "left" | "start" => ix,
            "right" | "end" => ix + iw,
            _ => ix + iw * 0.5,
        };
        let ly = match v_align.as_str() {
            "top" => iy,
            "bottom" => iy + ih,
            _ => iy + ih * 0.5,
        };

        let use_clip = kind != "text" && kind != "frame";
        if use_clip {
            let _ = writeln!(svg, "  <g clip-path=\"url(#clip_{shape_idx})\">");
        }
        append_label_aligned(
            svg,
            &wrapped_text,
            lx,
            ly,
            &text_color,
            font_size,
            &h_align,
            &v_align,
            shape.font_family,
            use_system_fonts,
        );
        if use_clip {
            svg.push_str("  </g>\n");
        }
    }

    if rotated {
        svg.push_str("  </g>\n");
    }
}

fn rect_borders_intersect_box_svg(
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

fn interpolate_polyline(pts: &[(f64, f64)], t: f64) -> ((f64, f64), (f64, f64)) {
    let n = pts.len();
    let total_len: f64 = pts
        .windows(2)
        .map(|w| {
            let dx = w[1].0 - w[0].0;
            let dy = w[1].1 - w[0].1;
            (dx * dx + dy * dy).sqrt()
        })
        .sum();
    if total_len < 1e-6 {
        let p = pts[n / 2];
        return (p, (1.0, 0.0));
    }
    let target_dist = (t.clamp(0.0, 1.0)) * total_len;
    let mut accum = 0.0;
    for w in pts.windows(2) {
        let dx = w[1].0 - w[0].0;
        let dy = w[1].1 - w[0].1;
        let seg_len = (dx * dx + dy * dy).sqrt();
        if accum + seg_len >= target_dist && seg_len > 1e-6 {
            let local_t = (target_dist - accum) / seg_len;
            return (
                (w[0].0 + dx * local_t, w[0].1 + dy * local_t),
                (dx / seg_len, dy / seg_len),
            );
        }
        accum += seg_len;
    }
    let last = pts[n - 1];
    let prev = pts[n - 2];
    let dx = last.0 - prev.0;
    let dy = last.1 - prev.1;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    (last, (dx / len, dy / len))
}

fn choose_arrow_label_center(
    pts: &[(f64, f64)],
    pill_w: f64,
    pill_h: f64,
    frame_rects: &[(f64, f64, f64, f64)],
) -> (f64, f64) {
    let (default_pt, _) = interpolate_polyline(pts, 0.5);
    if frame_rects.is_empty() {
        return default_pt;
    }
    for t in [0.5_f64, 0.35, 0.65, 0.25, 0.75] {
        let (pt, dir) = interpolate_polyline(pts, t);
        let nx = -dir.1;
        let ny = dir.0;
        for offset in [0.0_f64, pill_h + 4.0, -(pill_h + 4.0)] {
            let cx = pt.0 + nx * offset;
            let cy = pt.1 + ny * offset;
            let bx = cx - pill_w * 0.5;
            let by = cy - pill_h * 0.5;
            if !frame_rects
                .iter()
                .any(|&fr| rect_borders_intersect_box_svg(fr, bx, by, pill_w, pill_h, 4.0))
            {
                return (cx, cy);
            }
        }
    }
    default_pt
}

fn append_arrow_svg(
    svg: &mut String,
    arrow: &SvgRenderArrow,
    frame_rects: &[(f64, f64, f64, f64)],
    bg_color: &str,
    use_system_fonts: bool,
) {
    if arrow.points.len() < 2 {
        return;
    }

    let raw_pts: Vec<(f64, f64)> = arrow
        .points
        .iter()
        .copied()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .collect();
    if raw_pts.len() < 2 {
        return;
    }
    let valid_pts = rotate_points(&raw_pts, arrow.angle);

    let stroke = sanitize_color(&arrow.stroke, "#1e1e1e");
    let stroke_w = if arrow.stroke_width.is_finite() && arrow.stroke_width > 0.0 {
        arrow.stroke_width.clamp(0.5, 12.0)
    } else {
        2.0
    };
    let dash_attr = match arrow.stroke_style.trim().to_ascii_lowercase().as_str() {
        "dashed" => " stroke-dasharray=\"8 6\"",
        "dotted" => " stroke-dasharray=\"2 5\"",
        _ => "",
    };
    let pts_attr: String = valid_pts
        .iter()
        .map(|(x, y)| format!("{x:.2},{y:.2}"))
        .collect::<Vec<_>>()
        .join(" ");

    let _ = writeln!(
        svg,
        "  <polyline points=\"{pts_attr}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{stroke_w:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"{dash_attr}/>",
        escape_xml(&stroke),
    );

    if arrow.end_arrow {
        let n = valid_pts.len();
        append_arrowhead(svg, valid_pts[n - 2], valid_pts[n - 1], &stroke);
    }
    if arrow.start_arrow {
        append_arrowhead(svg, valid_pts[1], valid_pts[0], &stroke);
    }

    if let Some(label) = &arrow.label
        && !label.trim().is_empty()
    {
        let lines: Vec<&str> = label.lines().collect();
        let max_units = lines
            .iter()
            .map(|l| display_char_units(l))
            .fold(1.0_f64, f64::max);
        let pill_w = (max_units * 7.8 + 14.0).max(28.0);
        let pill_h = (lines.len().max(1) as f64 * 15.5 + 6.0).max(20.0);
        let (lx, ly) = choose_arrow_label_center(&valid_pts, pill_w, pill_h, frame_rects);
        let pill_bg = sanitize_color(bg_color, "#ffffff");
        let _ = writeln!(
            svg,
            "  <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{pill_w:.2}\" height=\"{pill_h:.2}\" rx=\"4\" fill=\"{}\" fill-opacity=\"0.96\"/>",
            lx - pill_w * 0.5,
            ly - pill_h * 0.5,
            escape_xml(&pill_bg),
        );
        append_label_aligned(
            svg,
            label,
            lx,
            ly,
            &stroke,
            12.0,
            "center",
            "middle",
            2,
            use_system_fonts,
        );
    }
}

fn append_arrowhead(svg: &mut String, from: (f64, f64), tip: (f64, f64), color: &str) {
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = 11.0;
    let head_half_w = 5.0;
    let base_x = tip.0 - ux * head_len;
    let base_y = tip.1 - uy * head_len;
    let p1x = base_x - uy * head_half_w;
    let p1y = base_y + ux * head_half_w;
    let p2x = base_x + uy * head_half_w;
    let p2y = base_y - ux * head_half_w;

    let _ = writeln!(
        svg,
        "  <polygon points=\"{:.2},{:.2} {p1x:.2},{p1y:.2} {p2x:.2},{p2y:.2}\" fill=\"{}\"/>",
        tip.0,
        tip.1,
        escape_xml(color),
    );
}

#[allow(clippy::too_many_arguments)]
fn append_label_aligned(
    svg: &mut String,
    text: &str,
    x: f64,
    y: f64,
    color: &str,
    font_size: f64,
    h_align: &str,
    v_align: &str,
    font_family: u32,
    use_system_fonts: bool,
) {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return;
    }

    if use_system_fonts {
        let anchor = match h_align {
            "left" | "start" => "start",
            "right" | "end" => "end",
            _ => "middle",
        };
        let line_h = font_size * 1.25;
        let total_h = (lines.len() as f64) * line_h;
        let start_y = match v_align {
            "top" => y + line_h * 0.5,
            "bottom" => y - total_h + line_h * 0.5,
            _ => y - ((lines.len() as f64 - 1.0) * line_h * 0.5),
        };
        let escaped_color = escape_xml(color);
        let family_css = font_family_css(font_family);
        for (idx, line) in lines.iter().enumerate() {
            let ly = start_y + (idx as f64) * line_h;
            let _ = writeln!(
                svg,
                "  <text x=\"{x:.2}\" y=\"{ly:.2}\" fill=\"{escaped_color}\" font-family=\"{family_css}\" font-size=\"{font_size:.1}\" text-anchor=\"{anchor}\" dominant-baseline=\"central\">{}</text>",
                escape_xml(line),
            );
        }
    } else {
        append_vector_fallback_label(svg, &lines, x, y, color, font_size, h_align, v_align);
    }
}

/// Vector-stroke ASCII glyph fallback so labels remain readable even when no system fonts exist.
#[allow(clippy::too_many_arguments)]
fn append_vector_fallback_label(
    svg: &mut String,
    lines: &[&str],
    x: f64,
    y: f64,
    color: &str,
    font_size: f64,
    h_align: &str,
    v_align: &str,
) {
    let char_w = font_size * 0.58;
    let char_h = font_size * 0.85;
    let advance = font_size * 0.72;
    let line_h = font_size * 1.25;
    let total_h = (lines.len() as f64) * line_h;
    let start_y = match v_align {
        "top" => y + (line_h - char_h) * 0.5,
        "bottom" => y - total_h + (line_h - char_h) * 0.5,
        _ => {
            if lines.len() > 1 {
                y - (total_h * 0.5) + (line_h - char_h) * 0.5
            } else {
                y - char_h * 0.5
            }
        }
    };

    let mut path_data = String::new();
    for (row_idx, line) in lines.iter().enumerate() {
        let count = line.chars().count();
        let line_w = if count == 0 {
            0.0
        } else {
            (count - 1) as f64 * advance + char_w
        };
        let mut cursor_x = match h_align {
            "left" | "start" => x,
            "right" | "end" => x - line_w,
            _ => x - line_w * 0.5,
        };
        let cursor_y = start_y + (row_idx as f64) * line_h;

        for ch in line.chars() {
            append_glyph_strokes(&mut path_data, ch, cursor_x, cursor_y, char_w, char_h);
            cursor_x += advance;
        }
    }

    if !path_data.is_empty() {
        let _ = writeln!(
            svg,
            "  <path d=\"{path_data}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
            escape_xml(color),
            (font_size * 0.11).max(1.2),
        );
    }
}

/// Normalized 4x6 grid stroke segments `(x0, y0, x1, y1)` in `0..=2` x `0..=4` coordinates.
fn append_glyph_strokes(out: &mut String, ch: char, ox: f64, oy: f64, w: f64, h: f64) {
    let segs: &[(u8, u8, u8, u8)] = match ch.to_ascii_uppercase() {
        'A' => &[(0, 4, 1, 0), (1, 0, 2, 4), (0, 2, 2, 2)],
        'B' => &[
            (0, 0, 0, 4),
            (0, 0, 2, 1),
            (2, 1, 0, 2),
            (0, 2, 2, 3),
            (2, 3, 0, 4),
        ],
        'C' => &[(2, 0, 0, 0), (0, 0, 0, 4), (0, 4, 2, 4)],
        'D' => &[(0, 0, 0, 4), (0, 0, 2, 1), (2, 1, 2, 3), (2, 3, 0, 4)],
        'E' => &[(2, 0, 0, 0), (0, 0, 0, 4), (0, 2, 1, 2), (0, 4, 2, 4)],
        'F' => &[(2, 0, 0, 0), (0, 0, 0, 4), (0, 2, 1, 2)],
        'G' => &[
            (2, 0, 0, 0),
            (0, 0, 0, 4),
            (0, 4, 2, 4),
            (2, 4, 2, 2),
            (2, 2, 1, 2),
        ],
        'H' => &[(0, 0, 0, 4), (2, 0, 2, 4), (0, 2, 2, 2)],
        'I' => &[(0, 0, 2, 0), (1, 0, 1, 4), (0, 4, 2, 4)],
        'J' => &[(2, 0, 2, 4), (2, 4, 0, 4), (0, 4, 0, 3)],
        'K' => &[(0, 0, 0, 4), (2, 0, 0, 2), (0, 2, 2, 4)],
        'L' => &[(0, 0, 0, 4), (0, 4, 2, 4)],
        'M' => &[(0, 4, 0, 0), (0, 0, 1, 2), (1, 2, 2, 0), (2, 0, 2, 4)],
        'N' => &[(0, 4, 0, 0), (0, 0, 2, 4), (2, 4, 2, 0)],
        'O' | '0' => &[(0, 0, 2, 0), (2, 0, 2, 4), (2, 4, 0, 4), (0, 4, 0, 0)],
        'P' => &[(0, 4, 0, 0), (0, 0, 2, 0), (2, 0, 2, 2), (2, 2, 0, 2)],
        'Q' => &[
            (0, 0, 2, 0),
            (2, 0, 2, 4),
            (2, 4, 0, 4),
            (0, 4, 0, 0),
            (1, 3, 2, 4),
        ],
        'R' => &[
            (0, 4, 0, 0),
            (0, 0, 2, 0),
            (2, 0, 2, 2),
            (2, 2, 0, 2),
            (1, 2, 2, 4),
        ],
        'S' | '5' => &[
            (2, 0, 0, 0),
            (0, 0, 0, 2),
            (0, 2, 2, 2),
            (2, 2, 2, 4),
            (2, 4, 0, 4),
        ],
        'T' => &[(0, 0, 2, 0), (1, 0, 1, 4)],
        'U' => &[(0, 0, 0, 4), (0, 4, 2, 4), (2, 4, 2, 0)],
        'V' => &[(0, 0, 1, 4), (1, 4, 2, 0)],
        'W' => &[(0, 0, 0, 4), (0, 4, 1, 2), (1, 2, 2, 4), (2, 4, 2, 0)],
        'X' => &[(0, 0, 2, 4), (2, 0, 0, 4)],
        'Y' => &[(0, 0, 1, 2), (2, 0, 1, 2), (1, 2, 1, 4)],
        'Z' | '2' => &[(0, 0, 2, 0), (2, 0, 0, 4), (0, 4, 2, 4)],
        '1' => &[(1, 0, 1, 4)],
        '3' => &[(0, 0, 2, 0), (2, 0, 2, 4), (0, 2, 2, 2), (0, 4, 2, 4)],
        '4' => &[(0, 0, 0, 2), (0, 2, 2, 2), (2, 0, 2, 4)],
        '6' => &[
            (2, 0, 0, 0),
            (0, 0, 0, 4),
            (0, 4, 2, 4),
            (2, 4, 2, 2),
            (2, 2, 0, 2),
        ],
        '7' => &[(0, 0, 2, 0), (2, 0, 1, 4)],
        '8' => &[
            (0, 0, 2, 0),
            (2, 0, 2, 4),
            (2, 4, 0, 4),
            (0, 4, 0, 0),
            (0, 2, 2, 2),
        ],
        '9' => &[(2, 4, 2, 0), (2, 0, 0, 0), (0, 0, 0, 2), (0, 2, 2, 2)],
        '-' => &[(0, 2, 2, 2)],
        '+' => &[(0, 2, 2, 2), (1, 1, 1, 3)],
        '/' => &[(0, 4, 2, 0)],
        ':' => &[(1, 1, 1, 1), (1, 3, 1, 3)],
        '.' => &[(1, 4, 1, 4)],
        '_' => &[(0, 4, 2, 4)],
        ' ' => &[],
        _ => &[(0, 1, 2, 1), (2, 1, 2, 3), (2, 3, 0, 3), (0, 3, 0, 1)],
    };

    for &(x0, y0, x1, y1) in segs {
        let sx = ox + (x0 as f64) * 0.5 * w;
        let sy = oy + (y0 as f64) * 0.25 * h;
        let ex = ox + (x1 as f64) * 0.5 * w;
        let ey = oy + (y1 as f64) * 0.25 * h;
        let _ = write!(out, "M{sx:.1},{sy:.1}L{ex:.1},{ey:.1}");
    }
}

fn sanitize_color(raw: &str, default: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default.to_string();
    }
    if is_safe_css_color(trimmed) {
        trimmed.to_string()
    } else {
        default.to_string()
    }
}

fn sanitize_fill(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("transparent") {
        return "none".to_string();
    }
    sanitize_color(trimmed, "none")
}

fn is_safe_css_color(s: &str) -> bool {
    if s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("transparent") {
        return true;
    }
    if let Some(hex) = s.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([20, 120, 220, 255]));
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn resize_raster_caps_long_edge_and_preserves_aspect() {
        let png = make_png(2000, 1000);
        let out = resize_raster_to_png(&png, 1000).unwrap();
        assert_eq!(out.width, 1000);
        assert_eq!(out.height, 500);
        assert_eq!(out.source, "raster");
        assert!(out.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Default cap when 0 is passed
        let out_default = resize_raster_to_png(&png, 0).unwrap();
        assert_eq!(out_default.width, MAX_VISUAL_LONG_EDGE);
    }

    #[test]
    fn resize_raster_rejects_oversized_dimensions_before_decoding() {
        // Minimal valid PNG header claiming 9001x9001 dimensions (IHDR CRC valid? Better craft via image or raw PNG chunk)
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut chunk = Vec::new();
        chunk.extend_from_slice(b"IHDR");
        chunk.extend_from_slice(&9001u32.to_be_bytes());
        chunk.extend_from_slice(&9001u32.to_be_bytes());
        chunk.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        let crc = crc32_simple(&chunk);
        ihdr.extend_from_slice(&13u32.to_be_bytes());
        ihdr.extend_from_slice(&chunk);
        ihdr.extend_from_slice(&crc.to_be_bytes());

        let err = resize_raster_to_png(&ihdr, 1568).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);
    }

    fn crc32_simple(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    #[test]
    fn rasterize_svg_produces_valid_png_with_white_bg_and_limits() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="3200" height="1600" viewBox="0 0 3200 1600">
            <rect x="100" y="100" width="800" height="400" fill="#ff0000"/>
        </svg>"##;

        let out = rasterize_svg_to_png(svg, 1568).unwrap();
        assert_eq!(out.width, 1568);
        assert_eq!(out.height, 784);
        assert_eq!(out.source, "svg");
        assert!(out.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Verify white background at corner (0,0)
        let decoded = image::load_from_memory(&out.png_bytes).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 255, 255, 255]);

        // Reject target > 4096
        let too_big = rasterize_svg_to_png(svg, 5000).unwrap_err();
        assert_eq!(too_big.code, crate::error::ErrorCode::LimitExceeded);

        // Reject 0-dim SVG
        let zero_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="100"></svg>"#;
        assert!(rasterize_svg_to_png(zero_svg, 1568).is_err());
    }

    #[test]
    fn render_diagram_primitives_escapes_xml_and_renders_fallback_glyphs() {
        let shapes = vec![
            SvgRenderShape {
                kind: "rectangle".into(),
                x: 0.0,
                y: 0.0,
                w: 180.0,
                h: 80.0,
                angle: 0.0,
                stroke: "#1e1e1e".into(),
                fill: "#a5d8ff".into(),
                label: Some("API & <Core>".into()),
                frame_name: None,
                text_align: "center".into(),
                vertical_align: "middle".into(),
                font_size: 14.0,
                text_color: None,
                stroke_style: "solid".into(),
                opacity: 1.0,
                stroke_width: 2.0,
                fill_style: "solid".into(),
                roundness: true,
                font_family: 2,
            },
            SvgRenderShape {
                kind: "diamond".into(),
                x: 260.0,
                y: 0.0,
                w: 140.0,
                h: 80.0,
                angle: 0.0,
                stroke: "#1e1e1e".into(),
                fill: "#ffec99".into(),
                label: Some("OK?".into()),
                frame_name: None,
                text_align: "center".into(),
                vertical_align: "middle".into(),
                font_size: 14.0,
                text_color: None,
                stroke_style: "solid".into(),
                opacity: 1.0,
                stroke_width: 2.0,
                fill_style: "solid".into(),
                roundness: true,
                font_family: 2,
            },
        ];
        let arrows = vec![SvgRenderArrow {
            points: vec![(180.0, 40.0), (260.0, 40.0)],
            stroke: "#1e1e1e".into(),
            label: Some("calls".into()),
            start_arrow: false,
            end_arrow: true,
            stroke_width: 2.0,
            stroke_style: "solid".into(),
            angle: 0.0,
        }];

        let fallback_svg = build_diagram_svg(&shapes, &arrows, "#ffffff", false);
        assert!(fallback_svg.contains("<path d=\"M"));
        assert!(!fallback_svg.contains("<Core>"));

        let out_fallback = rasterize_svg_to_png(fallback_svg.as_bytes(), 800).unwrap();
        assert!(out_fallback.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let out_full = render_diagram_primitives_to_png(&shapes, &arrows, "#ffffff", 800).unwrap();
        assert_eq!(out_full.source, "diagram");
        assert!(out_full.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(out_full.width <= 800 && out_full.height <= 800);
    }

    #[test]
    fn nested_boxes_honor_top_alignment_and_frame_avoiding_arrow_pills() {
        let scene_json = serde_json::json!({
            "type": "excalidraw",
            "version": 2,
            "elements": [
                {
                    "id": "outer1",
                    "type": "rectangle",
                    "x": 50.0,
                    "y": 50.0,
                    "width": 900.0,
                    "height": 600.0,
                    "strokeColor": "#455a64",
                    "backgroundColor": "transparent",
                    "boundElements": [{ "id": "txt1", "type": "text" }]
                },
                {
                    "id": "txt1",
                    "type": "text",
                    "x": 60.0,
                    "y": 60.0,
                    "width": 880.0,
                    "height": 580.0,
                    "strokeColor": "#455a64",
                    "text": "Outer Frame Top Label",
                    "fontSize": 20.0,
                    "textAlign": "left",
                    "verticalAlign": "top",
                    "containerId": "outer1"
                },
                {
                    "id": "outer2",
                    "type": "rectangle",
                    "x": 100.0,
                    "y": 120.0,
                    "width": 800.0,
                    "height": 500.0,
                    "strokeColor": "#c2185b",
                    "backgroundColor": "transparent",
                    "strokeStyle": "dashed",
                    "boundElements": [{ "id": "txt2", "type": "text" }]
                },
                {
                    "id": "txt2",
                    "type": "text",
                    "x": 110.0,
                    "y": 130.0,
                    "width": 780.0,
                    "height": 480.0,
                    "strokeColor": "#c2185b",
                    "text": "Middle Layer Right Label",
                    "fontSize": 18.0,
                    "textAlign": "right",
                    "verticalAlign": "top",
                    "containerId": "outer2"
                },
                {
                    "id": "inner",
                    "type": "rectangle",
                    "x": 150.0,
                    "y": 200.0,
                    "width": 700.0,
                    "height": 400.0,
                    "strokeColor": "#01579b",
                    "backgroundColor": "#e1f5fe",
                    "boundElements": [{ "id": "txt3", "type": "text" }]
                },
                {
                    "id": "txt3",
                    "type": "text",
                    "x": 160.0,
                    "y": 210.0,
                    "width": 680.0,
                    "height": 380.0,
                    "strokeColor": "#01579b",
                    "text": "Inner Box Header",
                    "fontSize": 16.0,
                    "textAlign": "center",
                    "verticalAlign": "top",
                    "containerId": "inner"
                }
            ]
        })
        .to_string();

        let parsed =
            crate::parsers::excalidraw::parse_excalidraw("nested.excalidraw", &scene_json).unwrap();
        let png = render_excalidraw_scene_to_png(&parsed, None, 1024).unwrap();
        assert!(png.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Inspect generated SVG shape positions for top header bands
        let shapes = vec![
            SvgRenderShape {
                kind: "rectangle".into(),
                x: 50.0,
                y: 50.0,
                w: 900.0,
                h: 600.0,
                angle: 0.0,
                stroke: "#455a64".into(),
                fill: "transparent".into(),
                label: Some("Outer Frame Top Label".into()),
                frame_name: None,
                text_align: "left".into(),
                vertical_align: "top".into(),
                font_size: 20.0,
                text_color: None,
                stroke_style: "solid".into(),
                opacity: 1.0,
                stroke_width: 2.0,
                fill_style: "solid".into(),
                roundness: true,
                font_family: 2,
            },
            SvgRenderShape {
                kind: "rectangle".into(),
                x: 100.0,
                y: 120.0,
                w: 800.0,
                h: 500.0,
                angle: 0.0,
                stroke: "#c2185b".into(),
                fill: "transparent".into(),
                label: Some("Middle Layer Right Label".into()),
                frame_name: None,
                text_align: "right".into(),
                vertical_align: "top".into(),
                font_size: 18.0,
                text_color: None,
                stroke_style: "dashed".into(),
                opacity: 1.0,
                stroke_width: 2.0,
                fill_style: "solid".into(),
                roundness: true,
                font_family: 2,
            },
            SvgRenderShape {
                kind: "frame".into(),
                x: 40.0,
                y: 40.0,
                w: 300.0,
                h: 300.0,
                angle: 0.0,
                stroke: "#868e96".into(),
                fill: "transparent".into(),
                label: None,
                frame_name: Some("FrameA".into()),
                text_align: "left".into(),
                vertical_align: "top".into(),
                font_size: 13.0,
                text_color: None,
                stroke_style: "dashed".into(),
                opacity: 1.0,
                stroke_width: 2.0,
                fill_style: "solid".into(),
                roundness: true,
                font_family: 2,
            },
        ];
        let arrows = vec![SvgRenderArrow {
            points: vec![(200.0, 180.0), (480.0, 180.0)],
            stroke: "#1e1e1e".into(),
            label: Some("crosses".into()),
            start_arrow: false,
            end_arrow: true,
            stroke_width: 2.0,
            stroke_style: "solid".into(),
            angle: 0.0,
        }];
        let svg = build_diagram_svg(&shapes, &arrows, "#ffffff", true);
        assert!(svg.contains("text-anchor=\"start\""));
        assert!(svg.contains("text-anchor=\"end\""));
        assert!(svg.contains("stroke-dasharray=\"8 6\""));
        // Verify Outer Frame Top Label y is well above inner box y=200 (near y ~ 72)
        let outer_line = svg
            .lines()
            .find(|l| l.contains("Outer Frame Top Label"))
            .unwrap();
        let y_attr = outer_line
            .split("y=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert!(y_attr < 110.0, "expected top-aligned y < 110, got {y_attr}");
    }

    #[test]
    fn rasterize_svg_rejects_oversized_svgz_dtd_cycles_and_use_bombs() {
        // 1. Oversized (> 4 MiB)
        let oversized = vec![b' '; MAX_SVG_INPUT_BYTES + 1];
        let err = rasterize_svg_to_png(&oversized, 1568).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        // 2. Gzip / SVGZ magic bytes [0x1f, 0x8b]
        let svgz = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
        let err = rasterize_svg_to_png(svgz, 1568).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);

        // 3. DTD / entity expansion rejected
        let dtd_svg = br#"<!DOCTYPE svg [<!ENTITY x "boom">]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><text>&x;</text></svg>"#;
        let err = rasterize_svg_to_png(dtd_svg, 1568).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);

        // 4. Cyclic <use> reference rejected
        let cyclic_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <defs>
                <g id="a"><use href="#b"/></g>
                <g id="b"><use href="#a"/></g>
            </defs>
            <use href="#a"/>
        </svg>"##;
        let err = rasterize_svg_to_png(cyclic_svg, 1568).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);

        // 5. Exponential <use> DAG bomb (> 10_000 expansions) rejected
        let mut bomb = String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\"><defs><g id=\"g0\"><rect width=\"1\" height=\"1\"/></g>",
        );
        for level in 1..=16 {
            let prev = level - 1;
            bomb.push_str(&format!(
                "<g id=\"g{level}\"><use href=\"#g{prev}\"/><use href=\"#g{prev}\"/></g>"
            ));
        }
        bomb.push_str("</defs><use href=\"#g16\"/></svg>");
        let err = rasterize_svg_to_png(bomb.as_bytes(), 1568).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        // 6. Diamond <use> DAG within budget succeeds
        let diamond_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <defs>
                <rect id="r0" width="10" height="10" fill="#000"/>
                <g id="g1"><use href="#r0"/><use href="#r0" x="20"/></g>
            </defs>
            <use href="#g1"/>
            <use href="#g1" y="20"/>
        </svg>"##;
        let ok = rasterize_svg_to_png(diamond_svg, 1568).unwrap();
        assert!(ok.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // 7. Embedded data:image/* is ignored/blocked (does not crash or decode embedded SVG/raster bomb)
        let data_href_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
            <image width="40" height="40" href="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciPjwvc3ZnPg=="/>
        </svg>"#;
        let res = rasterize_svg_to_png(data_href_svg, 1568).unwrap();
        assert!(res.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
