use crate::error::{VaultError, VaultResult};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use super::codec::render_excalidraw_md;
use super::graph::{Rect, fractional_index_for, next_id, next_nonce, now_ms};
use super::model::{
    BoundElementRef, ElementBinding, ExcalidrawEdgeSpec, ExcalidrawElement, ExcalidrawNodeSpec,
    ExcalidrawScene, default_bg_color, default_fill_style, default_opacity, default_stroke_color,
    default_stroke_style,
};

pub(super) const NEST_PAD_X: f64 = 32.0;
pub(super) const NEST_PAD_TOP: f64 = 48.0;
pub(super) const NEST_PAD_BOTTOM: f64 = 28.0;
pub(super) const SIBLING_GAP: f64 = 36.0;

pub(super) fn is_cjk_wide(c: char) -> bool {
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

pub(super) fn display_char_units(line: &str) -> f64 {
    line.chars()
        .map(|c| if is_cjk_wide(c) { 1.8 } else { 1.0 })
        .sum()
}

pub(super) fn estimate_node_size_with_font(kind: &str, label: &str, font_size: f64) -> (f64, f64) {
    let fs = if font_size.is_finite() && font_size > 1.0 {
        font_size
    } else {
        18.0
    };
    let scale = (fs / 18.0).clamp(0.6, 2.5);
    let lines: Vec<&str> = label.lines().collect();
    let line_count = lines.len().max(1);
    let max_units = lines
        .iter()
        .map(|l| display_char_units(l))
        .fold(4.0_f64, f64::max);
    let mut w = (max_units * 10.5 * scale + 48.0).clamp(140.0, 520.0);
    let mut h = (line_count as f64 * (fs * 1.45) + 34.0).clamp(64.0, 320.0);
    if kind == "diamond" {
        w = (w * 1.25).max(160.0);
        h = (h * 1.35).max(90.0);
    }
    (w, h)
}

pub(super) fn estimate_text_size(text: &str, font_size: f64) -> (f64, f64) {
    let lines: Vec<&str> = text.lines().collect();
    let line_count = lines.len().max(1);
    let max_units = lines
        .iter()
        .map(|l| display_char_units(l))
        .fold(1.0_f64, f64::max);
    let w = (max_units * font_size * 0.62).max(20.0);
    let h = line_count as f64 * font_size * 1.25;
    (w, h)
}

#[derive(Debug, Clone)]
pub(super) struct ValidatedStyle {
    pub(super) color: Option<String>,
    pub(super) background_color: Option<String>,
    pub(super) stroke_style: Option<String>,
    pub(super) fill_style: Option<String>,
    pub(super) text_align: Option<String>,
    pub(super) vertical_align: Option<String>,
    pub(super) font_size: Option<f64>,
    pub(super) opacity: Option<u8>,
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
pub(super) fn validate_style_fields(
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
        vertical_align: validate_enum_opt(
            vertical_align,
            "vertical_align",
            &["top", "middle", "bottom"],
        )?,
        font_size: validate_finite_opt(font_size, "font_size", true)?,
        opacity,
    })
}

pub(super) fn validate_node_spec(spec: &ExcalidrawNodeSpec) -> VaultResult<ValidatedStyle> {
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

pub(super) fn position_bound_text_in_shape(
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
        Some("bottom") => shape.y + shape.h - pad_y - text_h,
        _ => shape.y + (shape.h - text_h) * 0.5,
    };
    (tx, ty)
}

pub(super) fn touch_element(el: &mut ExcalidrawElement, now: i64) {
    el.version += 1;
    el.version_nonce = next_nonce();
    el.updated = Some(now);
}

pub(super) fn find_bound_text_indices(
    elements: &[ExcalidrawElement],
    target_idx: usize,
) -> Vec<usize> {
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

pub(super) fn calc_parent_top_pad(label: &str, font_size: f64) -> f64 {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        NEST_PAD_TOP
    } else {
        let (_, th) = estimate_text_size(trimmed, font_size);
        NEST_PAD_TOP.max(th + 24.0)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_shape_and_text(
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
            raw_text: Some(trimmed_label.to_string()),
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

pub(super) fn anchor_points_between(
    from: &ExcalidrawElement,
    to: &ExcalidrawElement,
) -> ((f64, f64), (f64, f64)) {
    let fr = Rect::from_element(from);
    let tr = Rect::from_element(to);
    let (fc_x, fc_y) = fr.center();
    let (tc_x, tc_y) = tr.center();

    let dx = tc_x - fc_x;
    let dy = tc_y - fc_y;

    if dy.abs() >= dx.abs() {
        if dy >= 0.0 {
            ((fc_x, fr.y + fr.h + 4.0), (tc_x, tr.y - 4.0))
        } else {
            ((fc_x, fr.y - 4.0), (tc_x, tr.y + tr.h + 4.0))
        }
    } else if dx >= 0.0 {
        ((fr.x + fr.w + 4.0, fc_y), (tr.x - 4.0, tc_y))
    } else {
        ((fr.x - 4.0, fc_y), (tr.x + tr.w + 4.0, tc_y))
    }
}

pub(super) fn rect_borders_intersect_box(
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
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let nx = -dy / len;
    let ny = dx / len;

    for t in [0.5_f64, 0.35, 0.65, 0.25, 0.75] {
        let px = start_pt.0 + dx * t;
        let py = start_pt.1 + dy * t;
        for offset in [0.0_f64, th + 12.0, -(th + 12.0)] {
            let cx = px + nx * offset;
            let cy = py + ny * offset;
            let bx = cx - tw * 0.5;
            let by = cy - th * 0.5;
            if !frame_rects
                .iter()
                .any(|&fr| rect_borders_intersect_box(fr, bx, by, tw, th, 6.0))
            {
                return (cx, cy);
            }
        }
    }

    ((start_pt.0 + end_pt.0) * 0.5, (start_pt.1 + end_pt.1) * 0.5)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_edge_elements(
    from_el: &mut ExcalidrawElement,
    to_el: &mut ExcalidrawElement,
    spec: &ExcalidrawEdgeSpec,
    arrow_index: String,
    label_index: Option<String>,
    now: i64,
    frame_rects: &[(f64, f64, f64, f64)],
    parallel_idx: usize,
) -> (ExcalidrawElement, Option<ExcalidrawElement>) {
    let arrow_id = next_id("arr");
    let is_self_loop = from_el.id == to_el.id;

    let (arrow_x, arrow_y, arrow_w, arrow_h, pts, label_mid) = if is_self_loop {
        let r = Rect::from_element(from_el);
        let sx = r.x + r.w + 4.0;
        let sy = r.y + r.h * 0.28;
        let loop_h = (r.h * 0.44).max(28.0);
        let loop_w = 56.0 + (parallel_idx as f64) * 20.0;
        let rel_pts = vec![
            [0.0, 0.0],
            [loop_w, -16.0],
            [loop_w + 16.0, loop_h * 0.5],
            [loop_w, loop_h + 16.0],
            [0.0, loop_h],
        ];
        (
            sx,
            sy,
            loop_w + 16.0,
            loop_h + 32.0,
            rel_pts,
            (sx + loop_w + 16.0, sy + loop_h * 0.5),
        )
    } else {
        let (start_pt, end_pt) = anchor_points_between(from_el, to_el);
        let dx = end_pt.0 - start_pt.0;
        let dy = end_pt.1 - start_pt.1;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let nx = -dy / len;
        let ny = dx / len;
        let lat_offset = if parallel_idx == 0 {
            0.0
        } else {
            let mag = (parallel_idx.div_ceil(2)) as f64 * 24.0;
            if parallel_idx % 2 == 1 { mag } else { -mag }
        };

        let sx = start_pt.0 + nx * (lat_offset * 0.35);
        let sy = start_pt.1 + ny * (lat_offset * 0.35);
        let ex = end_pt.0 + nx * (lat_offset * 0.35);
        let ey = end_pt.1 + ny * (lat_offset * 0.35);
        let rdx = ex - sx;
        let rdy = ey - sy;
        let pts = if lat_offset.abs() > 1e-6 {
            let mx = rdx * 0.5 + nx * lat_offset;
            let my = rdy * 0.5 + ny * lat_offset;
            vec![[0.0, 0.0], [mx, my], [rdx, rdy]]
        } else {
            vec![[0.0, 0.0], [rdx, rdy]]
        };
        let label_pt = if lat_offset.abs() > 1e-6 {
            (
                sx + rdx * 0.5 + nx * lat_offset,
                sy + rdy * 0.5 + ny * lat_offset,
            )
        } else {
            (sx, sy) // resolved with frame avoidance below
        };
        (sx, sy, rdx.abs(), rdy.abs(), pts, label_pt)
    };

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
            let (mx, my) = if is_self_loop || parallel_idx > 0 {
                label_mid
            } else {
                let end_abs = (
                    arrow_x + pts.last().map_or(0.0, |p| p[0]),
                    arrow_y + pts.last().map_or(0.0, |p| p[1]),
                );
                place_arrow_label_avoiding_frames((arrow_x, arrow_y), end_abs, tw, th, frame_rects)
            };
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
                raw_text: Some(lbl.to_string()),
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
        x: arrow_x,
        y: arrow_y,
        width: arrow_w,
        height: arrow_h,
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
        points: Some(pts),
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
                let (_bx, by) = pos[&ba];
                let (rx, _) = pos[&ra];
                let (_, bh) = node_sizes[ba];
                let (rw, _) = node_sizes[ra];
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
/// bindings, fractional indexing, self/parallel edge routing, and synced Obsidian Markdown sections.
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

    let mut node_styles: Vec<ValidatedStyle> = Vec::with_capacity(nodes.len());
    for spec in nodes {
        node_styles.push(validate_node_spec(spec)?);
    }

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
        let fs = node_styles[i].font_size.unwrap_or(18.0);
        let (est_w, est_h) = estimate_node_size_with_font(&spec.kind, &spec.label, fs);
        node_sizes.push((spec.width.unwrap_or(est_w), spec.height.unwrap_or(est_h)));
        node_ids.push(nid);
    }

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
    let mut pair_counts: HashMap<(usize, usize), usize> = HashMap::new();

    for (e_spec, &(u, v)) in edges.iter().zip(resolved_edges.iter()) {
        let pair_key = if u <= v { (u, v) } else { (v, u) };
        let parallel_idx = *pair_counts.entry(pair_key).or_insert(0);
        *pair_counts.get_mut(&pair_key).unwrap() += 1;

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
                parallel_idx,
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
                    parallel_idx,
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
                    parallel_idx,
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
        &BTreeMap::new(),
        &scene,
        compress,
    )
}
