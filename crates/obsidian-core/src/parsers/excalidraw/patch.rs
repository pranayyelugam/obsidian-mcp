use crate::error::{VaultError, VaultResult};
use std::collections::{HashMap, HashSet};

use super::codec::{parse_excalidraw, serialize_parsed_excalidraw};
use super::graph::{
    Rect, arrow_midpoint, classify_text_assignments, is_shape_node_type, next_fractional_index,
    next_id, next_nonce, now_ms,
};
use super::layout::{
    NEST_PAD_BOTTOM, NEST_PAD_X, SIBLING_GAP, anchor_points_between, calc_parent_top_pad,
    estimate_node_size_with_font, estimate_text_size, find_bound_text_indices, make_edge_elements,
    make_shape_and_text, position_bound_text_in_shape, touch_element, validate_node_spec,
    validate_style_fields,
};
use super::model::{BoundElementRef, ExcalidrawElement, ExcalidrawPatchOp};

fn resolve_node_spec_ref(
    target: &str,
    id_to_idx: &HashMap<String, usize>,
    elements: &[ExcalidrawElement],
    labels: &HashMap<String, String>,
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
        if labels.get(&el.id).is_some_and(|l| l == target_trimmed)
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
    all_labels: &HashMap<String, String>,
    assigned_text_ids: &HashSet<String>,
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
        // Treat a shape/connector and its bound or spatially inferred text element as one target.
        if el.element_type == "text" && assigned_text_ids.contains(&el.id) {
            continue;
        }
        let matched = all_labels.get(&el.id).is_some_and(|l| l == target_trimmed)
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

fn resolve_scene_shape_anchor(
    target: &str,
    field: &str,
    new_node_id: &str,
    id_to_idx: &HashMap<String, usize>,
    elements: &[ExcalidrawElement],
    all_labels: &HashMap<String, String>,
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
        if all_labels.get(&el.id).is_some_and(|l| l == trimmed)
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
        let fr = Rect::from_element(frame_el);
        let mut changed = false;
        if rect.x - pad < fr.x {
            let delta = fr.x - (rect.x - pad);
            frame_el.x -= delta;
            frame_el.width = frame_el.width.abs() + delta;
            changed = true;
        }
        if rect.y - 52.0 < fr.y {
            let delta = fr.y - (rect.y - 52.0);
            frame_el.y -= delta;
            frame_el.height = frame_el.height.abs() + delta;
            changed = true;
        }
        let req_w = (rect.x + rect.w + pad) - frame_el.x;
        let req_h = (rect.y + rect.h + pad) - frame_el.y;
        if req_w > frame_el.width.abs() {
            frame_el.width = req_w;
            changed = true;
        }
        if req_h > frame_el.height.abs() {
            frame_el.height = req_h;
            changed = true;
        }
        if changed {
            touch_element(frame_el, now);
        }
    }
}

/// Recursively expands any enclosing parent shape boxes above `child_idx` and re-aligns their top labels.
fn expand_enclosing_ancestors(
    elements: &mut [ExcalidrawElement],
    child_idx: usize,
    all_labels: &HashMap<String, String>,
    now: i64,
) {
    let mut cur_rect = Rect::from_element(&elements[child_idx]);
    let mut cur_id = elements[child_idx].id.clone();

    for _depth in 0..16 {
        let cur_cx = cur_rect.x + cur_rect.w * 0.5;
        let cur_cy = cur_rect.y + cur_rect.h * 0.5;
        let cur_area = cur_rect.area();

        // Pick smallest strictly larger enclosing shape container
        let parent_opt = elements
            .iter()
            .enumerate()
            .filter(|&(_, e)| {
                !e.is_deleted && e.id != cur_id && is_shape_node_type(&e.element_type) && {
                    let r = Rect::from_element(e);
                    r.area() > cur_area + 1.0 && r.contains_point(cur_cx, cur_cy)
                }
            })
            .min_by(|(_, a), (_, b)| {
                Rect::from_element(a)
                    .area()
                    .total_cmp(&Rect::from_element(b).area())
            })
            .map(|(i, _)| i);

        let Some(p_idx) = parent_opt else {
            break;
        };
        let parent_id = elements[p_idx].id.clone();
        let parent_label = all_labels.get(&parent_id).map(String::as_str).unwrap_or("");
        let parent_fs = find_bound_text_indices(elements, p_idx)
            .first()
            .and_then(|&ti| elements[ti].font_size)
            .unwrap_or(18.0);
        let top_pad = calc_parent_top_pad(parent_label, parent_fs);

        let req_w = (cur_rect.x + cur_rect.w + NEST_PAD_X) - elements[p_idx].x;
        let req_h = (cur_rect.y + cur_rect.h + NEST_PAD_BOTTOM) - elements[p_idx].y;
        let mut changed = false;
        if cur_rect.x - NEST_PAD_X < elements[p_idx].x {
            let delta = elements[p_idx].x - (cur_rect.x - NEST_PAD_X);
            elements[p_idx].x -= delta;
            elements[p_idx].width += delta;
            changed = true;
        }
        if cur_rect.y - top_pad < elements[p_idx].y {
            let delta = elements[p_idx].y - (cur_rect.y - top_pad);
            elements[p_idx].y -= delta;
            elements[p_idx].height += delta;
            changed = true;
        }
        if req_w > elements[p_idx].width {
            elements[p_idx].width = req_w;
            changed = true;
        }
        if req_h > elements[p_idx].height {
            elements[p_idx].height = req_h;
            changed = true;
        }

        if changed {
            touch_element(&mut elements[p_idx], now);
            let new_parent_rect = Rect::from_element(&elements[p_idx]);
            for tidx in find_bound_text_indices(elements, p_idx) {
                let t = &mut elements[tidx];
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
            if let Some(pfid) = elements[p_idx].frame_id.clone() {
                expand_frame_to_enclose(elements, &pfid, new_parent_rect, now);
            }
        }

        cur_rect = Rect::from_element(&elements[p_idx]);
        cur_id = parent_id;
    }
}

/// Re-anchors all active arrows whose `startBinding` or `endBinding` references any ID in `moved_ids`,
/// and recenters bound arrow text labels on the updated midpoints.
fn reanchor_connected_arrows(
    elements: &mut [ExcalidrawElement],
    moved_ids: &HashSet<String>,
    now: i64,
) {
    let by_id: HashMap<String, ExcalidrawElement> = elements
        .iter()
        .filter(|e| !e.is_deleted)
        .map(|e| (e.id.clone(), e.clone()))
        .collect();

    let mut moved_arrows: Vec<usize> = Vec::new();
    for (idx, el) in elements.iter_mut().enumerate() {
        if el.is_deleted || (el.element_type != "arrow" && el.element_type != "line") {
            continue;
        }
        let s_id = el.start_binding.as_ref().map(|b| b.element_id.as_str());
        let e_id = el.end_binding.as_ref().map(|b| b.element_id.as_str());
        let touches_moved = s_id.is_some_and(|id| moved_ids.contains(id))
            || e_id.is_some_and(|id| moved_ids.contains(id));
        if !touches_moved {
            continue;
        }
        let (Some(sid), Some(eid)) = (s_id, e_id) else {
            continue;
        };
        let (Some(from_el), Some(to_el)) = (by_id.get(sid), by_id.get(eid)) else {
            continue;
        };
        if sid == eid {
            continue;
        }
        let (start_pt, end_pt) = anchor_points_between(from_el, to_el);
        let dx = end_pt.0 - start_pt.0;
        let dy = end_pt.1 - start_pt.1;
        el.x = start_pt.0;
        el.y = start_pt.1;
        el.width = dx.abs();
        el.height = dy.abs();
        el.points = Some(vec![[0.0, 0.0], [dx, dy]]);
        touch_element(el, now);
        moved_arrows.push(idx);
    }

    for a_idx in moved_arrows {
        let arrow_clone = elements[a_idx].clone();
        let (mx, my) = arrow_midpoint(&arrow_clone);
        let bound_idxs = find_bound_text_indices(elements, a_idx);
        for tidx in bound_idxs {
            let t = &mut elements[tidx];
            t.x = mx - t.width * 0.5;
            t.y = my - t.height * 0.5;
            touch_element(t, now);
        }
    }
}

/// Patches an existing `.excalidraw.md` or `.excalidraw` document with declarative operations,
/// preserving existing layout, compression mode, frontmatter, element links, and unknown fields.
pub fn patch_excalidraw_md(
    raw: &str,
    ops: &[ExcalidrawPatchOp],
    back_of_note: Option<&str>,
) -> VaultResult<String> {
    let virtual_path = if raw.trim_start().starts_with('{') {
        "patch.excalidraw"
    } else {
        "patch.excalidraw.md"
    };
    let mut parsed = parse_excalidraw(virtual_path, raw)?;
    let now = now_ms();
    if let Some(bon) = back_of_note {
        parsed.back_of_note = bon.to_string();
    }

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
        let mut id_to_idx: HashMap<String, usize> = HashMap::new();
        for (idx, el) in parsed.scene.elements.iter().enumerate() {
            id_to_idx.insert(el.id.clone(), idx);
        }

        let assignments = classify_text_assignments(&parsed.scene);
        let assigned_text_ids: HashSet<String> =
            assignments.text_to_target.keys().cloned().collect();
        let mut all_labels: HashMap<String, String> = HashMap::new();
        for (cid, parts) in &assignments.inferred_labels {
            all_labels.insert(cid.clone(), parts.join("\n"));
        }
        for (cid, parts) in &assignments.explicit_labels {
            all_labels.insert(cid.clone(), parts.join("\n"));
        }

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
                    .map(|e| {
                        let r = Rect::from_element(e);
                        r.x + r.w
                    })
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

                let fs = style.font_size.unwrap_or(18.0);
                let (est_w, est_h) = estimate_node_size_with_font(&spec.kind, &spec.label, fs);
                let w = spec.width.unwrap_or(est_w);
                let h = spec.height.unwrap_or(est_h);

                let inside_idx = match spec.inside.as_deref() {
                    Some(t) => Some(resolve_scene_shape_anchor(
                        t,
                        "inside",
                        &nid,
                        &id_to_idx,
                        &parsed.scene.elements,
                        &all_labels,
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
                        &all_labels,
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
                        &all_labels,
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
                    let parent_label = all_labels.get(&parent.id).map(String::as_str).unwrap_or("");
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
                                && {
                                    let cr = Rect::from_element(e);
                                    let (cx, cy) = cr.center();
                                    parent_rect.contains_point(cx, cy)
                                        && cr.area() < parent_rect.area()
                                }
                        })
                        .map(|(_, e)| {
                            let cr = Rect::from_element(e);
                            cr.y + cr.h
                        })
                        .reduce(f64::max);

                    let default_x = parent_rect.x + NEST_PAD_X;
                    let default_y = match child_bottom {
                        Some(bottom) => bottom + SIBLING_GAP,
                        None => parent_rect.y + top_pad,
                    };
                    let px = if let Some(ra) = right_of_idx {
                        let a = Rect::from_element(&parsed.scene.elements[ra]);
                        a.x + a.w + SIBLING_GAP
                    } else if let Some(ex) = spec.x {
                        ex
                    } else if let Some(ba) = below_idx {
                        Rect::from_element(&parsed.scene.elements[ba]).x
                    } else {
                        default_x
                    };
                    let py = if let Some(ba) = below_idx {
                        let a = Rect::from_element(&parsed.scene.elements[ba]);
                        a.y + a.h + SIBLING_GAP
                    } else if let Some(ey) = spec.y {
                        ey
                    } else if let Some(ra) = right_of_idx {
                        Rect::from_element(&parsed.scene.elements[ra]).y
                    } else {
                        default_y
                    };

                    frame_id = if let Some(fname) = explicit_frame_name {
                        let fidx = resolve_explicit_frame(&parsed.scene.elements, fname)?;
                        Some(parsed.scene.elements[fidx].id.clone())
                    } else {
                        parent.frame_id.clone()
                    };
                    (px, py)
                } else if below_idx.is_some() || right_of_idx.is_some() {
                    let px = if let Some(ra) = right_of_idx {
                        let a = Rect::from_element(&parsed.scene.elements[ra]);
                        a.x + a.w + SIBLING_GAP
                    } else if let Some(ex) = spec.x {
                        ex
                    } else if let Some(ba) = below_idx {
                        Rect::from_element(&parsed.scene.elements[ba]).x
                    } else {
                        100.0
                    };
                    let py = if let Some(ba) = below_idx {
                        let a = Rect::from_element(&parsed.scene.elements[ba]);
                        a.y + a.h + SIBLING_GAP
                    } else if let Some(ey) = spec.y {
                        ey
                    } else if let Some(ra) = right_of_idx {
                        Rect::from_element(&parsed.scene.elements[ra]).y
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
                    let fr = Rect::from_element(&parsed.scene.elements[frame_idx]);
                    let members_bottom = parsed
                        .scene
                        .elements
                        .iter()
                        .filter(|e| !e.is_deleted && e.frame_id.as_deref() == Some(&fid))
                        .map(|e| {
                            let r = Rect::from_element(e);
                            r.y + r.h
                        })
                        .fold(fr.y + 40.0, f64::max);
                    let px = spec.x.unwrap_or(fr.x + 40.0);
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
                        .map(|e| {
                            let r = Rect::from_element(e);
                            r.y + r.h
                        })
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
                    frame_id.clone(),
                    shape_idx,
                    text_idx,
                    now,
                );
                let new_shape_vec_idx = parsed.scene.elements.len();
                parsed.scene.elements.push(shape);
                if let Some(t) = maybe_text {
                    parsed.scene.elements.push(t);
                }
                if inside_idx.is_some() {
                    expand_enclosing_ancestors(
                        &mut parsed.scene.elements,
                        new_shape_vec_idx,
                        &all_labels,
                        now,
                    );
                    if let Some(fid) = frame_id {
                        let child_rect =
                            Rect::from_element(&parsed.scene.elements[new_shape_vec_idx]);
                        expand_frame_to_enclose(&mut parsed.scene.elements, &fid, child_rect, now);
                    }
                }
            }
            ExcalidrawPatchOp::UpdateLabel { target, new_label } => {
                let target_idx = resolve_patch_target(
                    target,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &all_labels,
                    &assigned_text_ids,
                )?;

                let el_type = parsed.scene.elements[target_idx].element_type.clone();
                let el_id = parsed.scene.elements[target_idx].id.clone();

                if el_type == "frame" || el_type == "magicframe" {
                    let f = &mut parsed.scene.elements[target_idx];
                    f.name = Some(new_label.clone());
                    touch_element(f, now);
                } else if el_type == "text" {
                    let container_id = parsed.scene.elements[target_idx]
                        .container_id
                        .clone()
                        .or_else(|| assignments.text_to_target.get(&el_id).cloned());
                    let container_el = container_id
                        .as_deref()
                        .and_then(|cid| id_to_idx.get(cid))
                        .map(|&ci| parsed.scene.elements[ci].clone());

                    let t = &mut parsed.scene.elements[target_idx];
                    t.text = Some(new_label.clone());
                    t.original_text = Some(new_label.clone());
                    t.raw_text = Some(new_label.clone());
                    let (tw, th) = estimate_text_size(new_label, t.font_size.unwrap_or(18.0));
                    t.width = tw;
                    t.height = th;
                    if let Some(parent) = container_el
                        && !parent.is_deleted
                    {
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
                    }
                    touch_element(t, now);
                } else {
                    let explicit_bound =
                        find_bound_text_indices(&parsed.scene.elements, target_idx);
                    let fallback_inferred = parsed.scene.elements.iter().position(|e| {
                        !e.is_deleted
                            && e.element_type == "text"
                            && assignments.text_to_target.get(&e.id).map(String::as_str)
                                == Some(el_id.as_str())
                    });
                    let existing_tidx = explicit_bound.first().copied().or(fallback_inferred);

                    if let Some(tidx) = existing_tidx {
                        let parent = parsed.scene.elements[target_idx].clone();
                        let t = &mut parsed.scene.elements[tidx];
                        let fs = t.font_size.unwrap_or(18.0);
                        let (tw, th) = estimate_text_size(new_label, fs);
                        t.text = Some(new_label.clone());
                        t.original_text = Some(new_label.clone());
                        t.raw_text = Some(new_label.clone());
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
                        let pr = Rect::from_element(p);
                        let pfid = p.frame_id.clone();
                        let pcolor = p.stroke_color.clone();
                        let popacity = p.opacity;
                        let fs = 18.0;
                        let (tw, th) = estimate_text_size(new_label, fs);
                        let (tx, ty) = position_bound_text_in_shape(
                            pr,
                            tw,
                            th,
                            Some("center"),
                            Some("middle"),
                        );
                        parsed.scene.elements.push(ExcalidrawElement {
                            id: tid,
                            element_type: "text".to_string(),
                            x: tx,
                            y: ty,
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
                            raw_text: Some(new_label.clone()),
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
                    &all_labels,
                    &assigned_text_ids,
                )?;
                let target_id = parsed.scene.elements[target_idx].id.clone();
                let target_type = parsed.scene.elements[target_idx].element_type.clone();
                let dx = *x - parsed.scene.elements[target_idx].x;
                let dy = *y - parsed.scene.elements[target_idx].y;

                let mut moved_indices: HashSet<usize> = HashSet::new();
                moved_indices.insert(target_idx);
                for tidx in find_bound_text_indices(&parsed.scene.elements, target_idx) {
                    moved_indices.insert(tidx);
                }
                if target_type == "frame" || target_type == "magicframe" {
                    for (idx, el) in parsed.scene.elements.iter().enumerate() {
                        if !el.is_deleted && el.frame_id.as_deref() == Some(target_id.as_str()) {
                            moved_indices.insert(idx);
                        }
                    }
                    let extra_bound: Vec<usize> = moved_indices
                        .iter()
                        .flat_map(|&mi| find_bound_text_indices(&parsed.scene.elements, mi))
                        .collect();
                    moved_indices.extend(extra_bound);
                }

                let mut moved_ids: HashSet<String> = HashSet::new();
                for &idx in &moved_indices {
                    let el = &mut parsed.scene.elements[idx];
                    el.x += dx;
                    el.y += dy;
                    moved_ids.insert(el.id.clone());
                    touch_element(el, now);
                }

                reanchor_connected_arrows(&mut parsed.scene.elements, &moved_ids, now);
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
                    &all_labels,
                    &assigned_text_ids,
                )?;
                let target_id = parsed.scene.elements[target_idx].id.clone();
                let bound_indices = find_bound_text_indices(&parsed.scene.elements, target_idx);
                let shape_rect = {
                    let el = &mut parsed.scene.elements[target_idx];
                    el.width = *width;
                    el.height = *height;
                    touch_element(el, now);
                    Rect::from_element(el)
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
                let mut resized_ids = HashSet::new();
                resized_ids.insert(target_id);
                reanchor_connected_arrows(&mut parsed.scene.elements, &resized_ids, now);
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
                    &all_labels,
                    &assigned_text_ids,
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
                    &all_labels,
                )?;
                let to_idx = resolve_node_spec_ref(
                    &spec.to,
                    &id_to_idx,
                    &parsed.scene.elements,
                    &all_labels,
                )?;
                let from_id_str = parsed.scene.elements[from_idx].id.as_str();
                let to_id_str = parsed.scene.elements[to_idx].id.as_str();
                let existing_parallel = parsed
                    .scene
                    .elements
                    .iter()
                    .filter(|e| {
                        !e.is_deleted
                            && (e.element_type == "arrow" || e.element_type == "line")
                            && {
                                let s = e.start_binding.as_ref().map(|b| b.element_id.as_str());
                                let d = e.end_binding.as_ref().map(|b| b.element_id.as_str());
                                (s == Some(from_id_str) && d == Some(to_id_str))
                                    || (s == Some(to_id_str) && d == Some(from_id_str))
                            }
                    })
                    .count();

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
                    touch_element(from_el, now);
                    make_edge_elements(
                        from_el,
                        &mut dummy,
                        spec,
                        arrow_idx,
                        lbl_idx,
                        now,
                        &frame_rects,
                        existing_parallel,
                    )
                } else {
                    let (first, second) = if from_idx < to_idx {
                        let (left, right) = parsed.scene.elements.split_at_mut(to_idx);
                        (&mut left[from_idx], &mut right[0])
                    } else {
                        let (left, right) = parsed.scene.elements.split_at_mut(from_idx);
                        (&mut right[0], &mut left[to_idx])
                    };
                    touch_element(first, now);
                    touch_element(second, now);
                    if from_idx < to_idx {
                        make_edge_elements(
                            first,
                            second,
                            spec,
                            arrow_idx,
                            lbl_idx,
                            now,
                            &frame_rects,
                            existing_parallel,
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
                            existing_parallel,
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
                    &all_labels,
                    &assigned_text_ids,
                )?;

                let deleted_id = parsed.scene.elements[target_idx].id.clone();
                let deleted_type = parsed.scene.elements[target_idx].element_type.clone();
                let mut to_delete: HashSet<String> = HashSet::new();
                to_delete.insert(deleted_id.clone());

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
                        touch_element(el, now);
                    } else {
                        let mut changed = false;
                        if (deleted_type == "frame" || deleted_type == "magicframe")
                            && el.frame_id.as_deref() == Some(&deleted_id)
                        {
                            el.frame_id = None;
                            changed = true;
                        }
                        if let Some(bounds) = &mut el.bound_elements {
                            let before = bounds.len();
                            bounds.retain(|b| !to_delete.contains(&b.id));
                            if bounds.len() != before {
                                changed = true;
                            }
                        }
                        if el
                            .start_binding
                            .as_ref()
                            .is_some_and(|b| to_delete.contains(&b.element_id))
                        {
                            el.start_binding = None;
                            changed = true;
                        }
                        if el
                            .end_binding
                            .as_ref()
                            .is_some_and(|b| to_delete.contains(&b.element_id))
                        {
                            el.end_binding = None;
                            changed = true;
                        }
                        if changed {
                            touch_element(el, now);
                        }
                    }
                }

                for id in &to_delete {
                    parsed.element_links.remove(id);
                }
            }
        }
    }

    serialize_parsed_excalidraw(&parsed)
}
