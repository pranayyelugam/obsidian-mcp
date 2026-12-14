use jiff::Timestamp;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;

use super::model::{
    EdgeDirection, ExcalidrawChunk, ExcalidrawElement, ExcalidrawScene, ExcalidrawSemanticGraph,
    ID_COUNTER, MD_LINK_RE, SemanticEdge, SemanticFrame, SemanticNode, SemanticText, WIKILINK_RE,
};

const BASE62_DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

pub(super) fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn next_u64() -> u64 {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = Timestamp::now().as_nanosecond() as u64;
    let mut z = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub(super) fn next_nonce() -> i64 {
    ((next_u64() & 0x7FFF_FFFF) as i64).max(1)
}

pub(super) fn next_id(prefix: &str) -> String {
    let mut v = next_u64();
    let mut suffix = String::with_capacity(8);
    for _ in 0..8 {
        suffix.push(BASE62_DIGITS[(v % 62) as usize] as char);
        v /= 62;
    }
    if prefix.is_empty() {
        suffix
    } else {
        format!("{prefix}_{suffix}")
    }
}

/// Strictly lexicographically increasing base-62 fractional indices supporting > 62 elements
/// (`a0..az`, `b00..bzz`, `c0000..czzzz`).
pub(super) fn fractional_index_for(seq: usize) -> String {
    if seq < 62 {
        format!("a{}", BASE62_DIGITS[seq] as char)
    } else if seq < 62 + 62 * 62 {
        let rem = seq - 62;
        format!(
            "b{}{}",
            BASE62_DIGITS[rem / 62] as char,
            BASE62_DIGITS[rem % 62] as char
        )
    } else {
        let mut rem = seq - (62 + 62 * 62);
        let d3 = BASE62_DIGITS[rem % 62] as char;
        rem /= 62;
        let d2 = BASE62_DIGITS[rem % 62] as char;
        rem /= 62;
        let d1 = BASE62_DIGITS[rem % 62] as char;
        rem /= 62;
        let d0 = BASE62_DIGITS[rem % 62] as char;
        format!("c{d0}{d1}{d2}{d3}")
    }
}

pub(super) fn next_fractional_index(existing_max: Option<&str>) -> String {
    let Some(max) = existing_max else {
        return "a0".to_string();
    };
    let bytes = max.as_bytes();
    if let Some(&last) = bytes.last()
        && let Some(pos) = BASE62_DIGITS.iter().position(|&b| b == last)
        && pos + 1 < BASE62_DIGITS.len()
    {
        let mut next = max[..max.len() - 1].to_string();
        next.push(BASE62_DIGITS[pos + 1] as char);
        if next.as_str() > max {
            return next;
        }
    }
    format!("{max}1")
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Rect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
}

impl Rect {
    pub(super) fn from_element(el: &ExcalidrawElement) -> Self {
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

    pub(super) fn center(self) -> (f64, f64) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub(super) fn area(self) -> f64 {
        self.w * self.h
    }

    pub(super) fn contains_point(self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub(super) fn dist_to_point(self, px: f64, py: f64) -> f64 {
        let cx = px.clamp(self.x, self.x + self.w);
        let cy = py.clamp(self.y, self.y + self.h);
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    }
}

pub(super) fn dist(ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt()
}

pub(super) fn arrow_endpoints(el: &ExcalidrawElement) -> ((f64, f64), (f64, f64)) {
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

pub(super) fn arrow_midpoint(el: &ExcalidrawElement) -> (f64, f64) {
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

pub(super) fn is_shape_node_type(kind: &str) -> bool {
    matches!(
        kind,
        "rectangle" | "ellipse" | "diamond" | "image" | "embeddable" | "iframe"
    )
}

pub(super) fn extract_link_target(raw_link: &str) -> Option<String> {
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

pub(super) fn collect_links_from_text(
    text: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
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

/// Shared text-to-container assignment result across graph projection, rendering, and patching.
#[derive(Debug, Default)]
pub struct TextAssignments {
    /// Maps active text element ID -> owning container (shape or connector) ID.
    pub text_to_target: HashMap<String, String>,
    /// Explicit labels (`containerId` or `boundElements`) keyed by container ID.
    pub explicit_labels: HashMap<String, Vec<String>>,
    /// Spatially inferred labels keyed by container ID.
    pub inferred_labels: HashMap<String, Vec<String>>,
}

/// Classifies explicit and spatially inferred text bindings for all active elements in a scene.
pub fn classify_text_assignments(scene: &ExcalidrawScene) -> TextAssignments {
    let mut shape_elements: Vec<&ExcalidrawElement> = Vec::new();
    let mut text_elements: Vec<&ExcalidrawElement> = Vec::new();
    let mut connector_elements: Vec<&ExcalidrawElement> = Vec::new();

    for el in &scene.elements {
        if el.is_deleted {
            continue;
        }
        match el.element_type.as_str() {
            "text" => text_elements.push(el),
            "arrow" | "line" => connector_elements.push(el),
            kind if is_shape_node_type(kind) => shape_elements.push(el),
            _ => {}
        }
    }

    let shape_ids: HashSet<&str> = shape_elements.iter().map(|el| el.id.as_str()).collect();
    let text_by_id: HashMap<&str, &ExcalidrawElement> = text_elements
        .iter()
        .map(|&el| (el.id.as_str(), el))
        .collect();
    let connector_ids: HashSet<&str> = connector_elements.iter().map(|el| el.id.as_str()).collect();

    let mut out = TextAssignments::default();

    for &t in &text_elements {
        if let Some(cid) = t.container_id.as_deref()
            && (shape_ids.contains(cid) || connector_ids.contains(cid))
        {
            out.text_to_target.insert(t.id.clone(), cid.to_string());
            if let Some(txt) = t.text.as_deref() {
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    out.explicit_labels
                        .entry(cid.to_string())
                        .or_default()
                        .push(trimmed.to_string());
                }
            }
        }
    }

    for &container in shape_elements.iter().chain(connector_elements.iter()) {
        if let Some(bounds) = &container.bound_elements {
            for b in bounds {
                if b.element_type == "text"
                    && !out.text_to_target.contains_key(&b.id)
                    && let Some(&t) = text_by_id.get(b.id.as_str())
                {
                    out.text_to_target
                        .insert(t.id.clone(), container.id.clone());
                    if let Some(txt) = t.text.as_deref() {
                        let trimmed = txt.trim();
                        if !trimmed.is_empty() {
                            out.explicit_labels
                                .entry(container.id.clone())
                                .or_default()
                                .push(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }

    let arrow_midpoints: Vec<(&ExcalidrawElement, (f64, f64))> = connector_elements
        .iter()
        .map(|&c| (c, arrow_midpoint(c)))
        .collect();

    for &t in &text_elements {
        if out.text_to_target.contains_key(&t.id) {
            continue;
        }
        let raw_txt = t.text.as_deref().unwrap_or("").trim();
        if raw_txt.is_empty() {
            continue;
        }
        let t_rect = Rect::from_element(t);
        let (tcx, tcy) = t_rect.center();

        let mut best_shape: Option<(&str, f64)> = None;
        for &s in &shape_elements {
            if out.explicit_labels.contains_key(&s.id) {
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
            out.text_to_target.insert(t.id.clone(), sid.to_string());
            out.inferred_labels
                .entry(sid.to_string())
                .or_default()
                .push(raw_txt.to_string());
            continue;
        }

        let mut best_arrow: Option<(&str, f64)> = None;
        for &(c, (mx, my)) in &arrow_midpoints {
            if out.explicit_labels.contains_key(&c.id) {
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
            out.text_to_target.insert(t.id.clone(), aid.to_string());
            out.inferred_labels
                .entry(aid.to_string())
                .or_default()
                .push(raw_txt.to_string());
        }
    }

    out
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
    let frame_ids: HashSet<&str> = frame_elements.iter().map(|&el| el.id.as_str()).collect();
    let assignments = classify_text_assignments(scene);

    let mut nodes: Vec<SemanticNode> = Vec::with_capacity(shape_elements.len());
    for &s in &shape_elements {
        let mut label_inferred = false;
        let label = if let Some(parts) = assignments.explicit_labels.get(&s.id) {
            parts.join("\n")
        } else if let Some(parts) = assignments.inferred_labels.get(&s.id) {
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

        let label = assignments
            .explicit_labels
            .get(&c.id)
            .or_else(|| assignments.inferred_labels.get(&c.id))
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

    let mut standalone_text: Vec<SemanticText> = Vec::new();
    for &t in &text_elements {
        if assignments.text_to_target.contains_key(&t.id) {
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
