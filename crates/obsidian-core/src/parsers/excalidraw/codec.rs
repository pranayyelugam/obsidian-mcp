use crate::error::{VaultError, VaultResult};
use crate::parsers::lz_string;
use std::collections::BTreeMap;

use super::graph::build_semantic_graph;
use super::model::{BANNER_RE, EXCALIDRAW_BANNER, ExcalidrawScene, ParsedExcalidraw};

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

fn is_excalidraw_data_marker(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("==")
        && trimmed.ends_with("==")
        && trimmed.to_ascii_lowercase().contains("excalidraw data")
}

fn extract_excalidraw_md_parts(raw: &str) -> VaultResult<ExtractedMdParts> {
    let normalized = raw.replace("\r\n", "\n");
    let (frontmatter, body) = split_frontmatter(&normalized);

    let lines: Vec<&str> = body.split('\n').collect();
    let mut fence: Option<(char, usize)> = None;
    let mut excalidraw_data_line: Option<usize> = None;
    let mut drawing_line_fallback: Option<usize> = None;
    let mut marker_data_line: Option<usize> = None;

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
        if marker_data_line.is_none() && is_excalidraw_data_marker(line) {
            marker_data_line = Some(idx);
        }
        if let Some((level, title)) = parse_heading_title(line)
            && level <= 2
            && title.eq_ignore_ascii_case("excalidraw data")
        {
            excalidraw_data_line = Some(idx);
            break;
        }
    }

    if excalidraw_data_line.is_none()
        && drawing_line_fallback.is_none()
        && let Some(marker_idx) = marker_data_line
    {
        let mut back_end = marker_idx;
        while back_end > 0 {
            let prev = lines[back_end - 1].trim();
            if prev.is_empty() || prev == "%%" {
                back_end -= 1;
            } else {
                break;
            }
        }
        let back_of_note = strip_excalidraw_banner(&lines[..back_end].join("\n"));

        let mut payload_lines = Vec::new();
        for &line in &lines[marker_idx + 1..] {
            if is_excalidraw_data_marker(line) {
                break;
            }
            payload_lines.push(line);
        }
        let payload = payload_lines.join("\n").trim().to_string();
        if payload.starts_with('{') {
            return Ok(ExtractedMdParts {
                frontmatter,
                back_of_note,
                element_links: BTreeMap::new(),
                embedded_files: BTreeMap::new(),
                compressed: false,
                payload,
            });
        }
    }

    let split_line = excalidraw_data_line
        .or(drawing_line_fallback)
        .ok_or_else(|| {
            VaultError::validation("missing '# Excalidraw Data' or Excalidraw Drawing JSON block")
        })?;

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
        || trimmed.starts_with('{');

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

/// Renders an Obsidian `.excalidraw.md` Markdown wrapper preserving frontmatter, back-of-note content,
/// `## Text Elements`, `## Element Links`, `## Embedded Files`, and `%% ... %%` comments around `# Excalidraw Data`.
pub(super) fn render_excalidraw_md(
    frontmatter: Option<&str>,
    back_of_note: &str,
    embedded_files: &BTreeMap<String, String>,
    existing_element_links: &BTreeMap<String, String>,
    scene: &ExcalidrawScene,
    compress: bool,
) -> VaultResult<String> {
    let mut out = String::new();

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

    out.push_str("\n%%\n# Excalidraw Data\n");

    out.push_str("## Text Elements\n");
    for el in &scene.elements {
        if !el.is_deleted && el.element_type == "text" {
            let txt_opt = el
                .raw_text
                .as_deref()
                .or(el.text.as_deref())
                .or(el.original_text.as_deref());
            if let Some(txt) = txt_opt {
                let cleaned = txt.trim_end_matches(['\r', '\n']);
                if !cleaned.is_empty() {
                    out.push_str(&format!("{cleaned} ^{}\n\n", el.id));
                }
            }
        }
    }

    let mut links = existing_element_links.clone();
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

    if !embedded_files.is_empty() {
        out.push_str("## Embedded Files\n");
        for (fid, target) in embedded_files {
            out.push_str(&format!("{fid}: {target}\n"));
        }
        out.push('\n');
    }

    out.push_str("## Drawing\n");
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

/// Canonical serializer for both `.excalidraw` JSON and `.excalidraw.md` Obsidian Markdown files.
pub fn serialize_parsed_excalidraw(parsed: &ParsedExcalidraw) -> VaultResult<String> {
    if !parsed.is_markdown_wrapper {
        return serde_json::to_string_pretty(&parsed.scene).map_err(|err| {
            VaultError::internal(format!("failed to serialize Excalidraw scene: {err}"))
        });
    }
    render_excalidraw_md(
        parsed.frontmatter.as_deref(),
        &parsed.back_of_note,
        &parsed.embedded_files,
        &parsed.element_links,
        &parsed.scene,
        parsed.compressed,
    )
}
