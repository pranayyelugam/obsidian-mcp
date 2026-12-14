use crate::error::{VaultError, VaultResult};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_saphyr::{DuplicateKeyPolicy, Error as SaphyrError};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Maximum allowed byte size of YAML frontmatter (excluding `---` delimiters).
pub const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;

/// Maximum nesting depth allowed in YAML frontmatter.
const MAX_FRONTMATTER_DEPTH: usize = 32;

/// Target character budget per chunk before sub-splitting at paragraph boundaries.
const TARGET_CHUNK_CHARS: usize = 1100;

/// Maximum character budget for a chunk before splitting oversized sections.
const MAX_CHUNK_CHARS: usize = 1400;

/// Target character length of trailing prose context carried over between consecutive chunks.
const OVERLAP_CONTEXT_CHARS: usize = 150;

const FORBIDDEN_FRONTMATTER_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];

static INLINE_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        # Match '#' followed by one or more valid Obsidian tag characters:
        # Unicode letters, numbers, '_', '-', '/', pictographic emojis, symbols, ZWJ, VS16
        \#([\p{L}\p{N}_\-\/\p{Extended_Pictographic}\p{So}\u{200D}\u{FE0F}]+)
        ",
    )
    .expect("valid inline tag regex")
});

/// Parsed representation of an Obsidian Markdown note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedNote {
    pub title: String,
    pub frontmatter: Option<serde_json::Map<String, serde_json::Value>>,
    pub raw_frontmatter: Option<String>,
    pub body: String,
    pub body_start_line: usize,
    pub tags: Vec<String>,
    pub frontmatter_tags: Vec<String>,
    pub inline_tags: Vec<String>,
    pub aliases: Vec<String>,
    pub headings: Vec<HeadingInfo>,
    pub blocks: Vec<BlockRefInfo>,
    pub links: Vec<NoteLink>,
    pub tasks: Vec<TaskItem>,
    pub chunks: Vec<NoteChunk>,
}

/// Heading metadata extracted from a Markdown note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadingInfo {
    pub level: u8,
    pub title: String,
    pub qualified_path: String,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(default)]
    pub heading_end_line: usize,
}

/// Obsidian block anchor (`^block-id`) metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRefInfo {
    pub id: String,
    pub line: usize,
    pub text: String,
}

/// Internal wikilink or Markdown link extracted from frontmatter or body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteLink {
    pub target: String,
    pub subpath: Option<String>,
    pub alias: Option<String>,
    pub is_embed: bool,
    pub is_markdown_link: bool,
    pub line: usize,
    pub context: String,
    pub source_field: Option<String>,
}

/// Markdown task list item (`- [ ]`, `- [x]`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskItem {
    pub line: usize,
    pub completed: bool,
    pub text: String,
}

/// Structural chunk of a Markdown note for search and RAG indexing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteChunk {
    pub heading_path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub raw_text: String,
    pub contextual_text: String,
}

/// Mutation operation applied to YAML frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrontmatterPatch {
    Set(serde_json::Map<String, serde_json::Value>),
    Delete(Vec<String>),
    AddTags(Vec<String>),
    RemoveTags(Vec<String>),
    AddAliases(Vec<String>),
    RemoveAliases(Vec<String>),
}

/// Mutation operation applied to a Markdown heading section or block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SectionOp {
    Append,
    Prepend,
    Replace,
}

/// Splits optional YAML frontmatter from the Markdown body.
///
/// Strips an optional leading UTF-8 BOM (`\u{FEFF}`). Opening `---` must appear on line 1
/// (with optional trailing spaces/tabs), and closing `---` must appear on its own line
/// (Obsidian does not treat `...` as a closing frontmatter delimiter).
/// Rejects frontmatter exceeding [`MAX_FRONTMATTER_BYTES`] with `ErrorCode::LimitExceeded`.
pub fn split_frontmatter(raw: &str) -> VaultResult<(Option<&str>, &str, usize)> {
    let s = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let Some(first_nl) = s.find('\n') else {
        return Ok((None, s, 1));
    };

    let first_line = s[..first_nl]
        .strip_suffix('\r')
        .unwrap_or(&s[..first_nl])
        .trim_end_matches([' ', '\t']);

    if first_line != "---" {
        return Ok((None, s, 1));
    }

    let yaml_start = first_nl + 1;
    let mut pos = yaml_start;
    let mut line_num = 2usize;

    while pos <= s.len() {
        let next_nl = s[pos..].find('\n').map(|rel| pos + rel);
        let line_end = next_nl.unwrap_or(s.len());
        let line = s[pos..line_end]
            .strip_suffix('\r')
            .unwrap_or(&s[pos..line_end])
            .trim_end_matches([' ', '\t']);

        if line == "---" {
            let yaml = &s[yaml_start..pos];
            if yaml.len() > MAX_FRONTMATTER_BYTES {
                return Err(VaultError::limit_exceeded(format!(
                    "frontmatter exceeds maximum allowed size of {} bytes",
                    MAX_FRONTMATTER_BYTES
                )));
            }
            let body_start = next_nl.map(|nl| nl + 1).unwrap_or(s.len());
            let body = &s[body_start..];
            return Ok((Some(yaml), body, line_num + 1));
        }

        match next_nl {
            Some(nl) => {
                pos = nl + 1;
                line_num += 1;
            }
            None => break,
        }
    }

    // No closing `---` found; treat `---` on line 1 as horizontal rule in body.
    Ok((None, s, 1))
}

/// Parses a Markdown note into structured frontmatter, headings, blocks, links, tags, tasks, and chunks.
pub fn parse_markdown_note(rel_path: &str, raw: &str) -> VaultResult<ParsedNote> {
    let (raw_fm_opt, body_slice, body_start_line) = split_frontmatter(raw)?;

    let frontmatter = match raw_fm_opt {
        Some(yaml) => Some(parse_frontmatter_yaml(yaml)?),
        None => None,
    };

    let raw_frontmatter = raw_fm_opt.map(|s| s.to_string());
    let body = body_slice.to_string();

    let mut frontmatter_tags = Vec::new();
    let mut seen_fm_tags = HashSet::new();
    let mut aliases = Vec::new();
    let mut seen_aliases = HashSet::new();
    let mut links = Vec::new();

    if let Some(ref fm) = frontmatter {
        extract_frontmatter_tags(fm, &mut frontmatter_tags, &mut seen_fm_tags);
        extract_frontmatter_aliases(fm, &mut aliases, &mut seen_aliases);
        extract_frontmatter_links(fm, raw_fm_opt.unwrap_or(""), &mut links);
    }

    let body_analysis = analyze_body(body_slice, body_start_line);

    let mut seen_inline_tags = HashSet::new();
    let mut inline_tags = Vec::new();
    for t in body_analysis.inline_tags {
        if seen_inline_tags.insert(t.clone()) {
            inline_tags.push(t);
        }
    }

    let mut tags = Vec::new();
    let mut seen_all_tags = HashSet::new();
    for t in frontmatter_tags.iter().chain(inline_tags.iter()) {
        if seen_all_tags.insert(t.clone()) {
            tags.push(t.clone());
        }
    }

    links.extend(body_analysis.links);

    let title = resolve_note_title(frontmatter.as_ref(), &body_analysis.headings, rel_path);

    let chunks = build_chunks(
        &title,
        &tags,
        body_slice,
        body_start_line,
        &body_analysis.headings,
        &body_analysis.fenced_code_ranges,
        &body_analysis.table_ranges,
    );

    Ok(ParsedNote {
        title,
        frontmatter,
        raw_frontmatter,
        body,
        body_start_line,
        tags,
        frontmatter_tags,
        inline_tags,
        aliases,
        headings: body_analysis.headings,
        blocks: body_analysis.blocks,
        links,
        tasks: body_analysis.tasks,
        chunks,
    })
}

/// Mutates YAML frontmatter using the supplied patch operations and emits `---\n<yaml>---\n<body>`.
pub fn mutate_frontmatter(raw: &str, ops: &[FrontmatterPatch]) -> VaultResult<String> {
    let (raw_fm_opt, body, _body_start_line) = split_frontmatter(raw)?;
    let mut map = match raw_fm_opt {
        Some(yaml) => parse_frontmatter_yaml(yaml)?,
        None => serde_json::Map::new(),
    };

    for op in ops {
        match op {
            FrontmatterPatch::Set(kv) => {
                for (k, v) in kv {
                    validate_forbidden_key(k)?;
                    validate_json_keys(v)?;
                    map.insert(k.clone(), v.clone());
                }
            }
            FrontmatterPatch::Delete(keys) => {
                for k in keys {
                    map.remove(k);
                }
            }
            FrontmatterPatch::AddTags(new_tags) => {
                let mut current = collect_tags_from_map(&map);
                let mut seen: HashSet<String> = current.iter().cloned().collect();
                for tag in new_tags {
                    if let Some(norm) = normalize_frontmatter_tag(tag)
                        && seen.insert(norm.clone())
                    {
                        current.push(norm);
                    }
                }
                map.remove("tag");
                map.insert(
                    "tags".to_string(),
                    serde_json::Value::Array(
                        current.into_iter().map(serde_json::Value::String).collect(),
                    ),
                );
            }
            FrontmatterPatch::RemoveTags(rem_tags) => {
                let rem_set: HashSet<String> = rem_tags
                    .iter()
                    .filter_map(|t| normalize_frontmatter_tag(t))
                    .collect();
                let current: Vec<serde_json::Value> = collect_tags_from_map(&map)
                    .into_iter()
                    .filter(|t| !rem_set.contains(t))
                    .map(serde_json::Value::String)
                    .collect();
                map.remove("tag");
                map.insert("tags".to_string(), serde_json::Value::Array(current));
            }
            FrontmatterPatch::AddAliases(new_aliases) => {
                let mut current = collect_aliases_from_map(&map);
                let mut seen: HashSet<String> = current.iter().cloned().collect();
                for alias in new_aliases {
                    let trimmed = alias.trim();
                    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                        current.push(trimmed.to_string());
                    }
                }
                map.remove("alias");
                map.insert(
                    "aliases".to_string(),
                    serde_json::Value::Array(
                        current.into_iter().map(serde_json::Value::String).collect(),
                    ),
                );
            }
            FrontmatterPatch::RemoveAliases(rem_aliases) => {
                let rem_set: HashSet<String> = rem_aliases
                    .iter()
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect();
                let current: Vec<serde_json::Value> = collect_aliases_from_map(&map)
                    .into_iter()
                    .filter(|a| !rem_set.contains(a))
                    .map(serde_json::Value::String)
                    .collect();
                map.remove("alias");
                map.insert("aliases".to_string(), serde_json::Value::Array(current));
            }
        }
    }

    normalize_plural_fields_if_present(&mut map);

    let yaml = if map.is_empty() {
        String::new()
    } else {
        let mut serialized = serde_saphyr::to_string(&map).map_err(|e| {
            VaultError::internal(format!("failed to serialize YAML frontmatter: {e}"))
        })?;
        if !serialized.ends_with('\n') {
            serialized.push('\n');
        }
        serialized
    };

    if yaml.len() > MAX_FRONTMATTER_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "frontmatter exceeds maximum allowed size of {} bytes",
            MAX_FRONTMATTER_BYTES
        )));
    }

    let mut out = String::with_capacity(8 + yaml.len() + body.len());
    out.push_str("---\n");
    out.push_str(&yaml);
    out.push_str("---\n");
    out.push_str(body);
    Ok(out)
}

/// Patches a target heading section or block anchor in a Markdown note.
pub fn patch_markdown_section(
    raw: &str,
    target_type: &str,
    target: &str,
    op: SectionOp,
    content: &str,
) -> VaultResult<String> {
    let parsed = parse_markdown_note("", raw)?;
    let (has_bom, s) = match raw.strip_prefix('\u{FEFF}') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let line_ending = detect_line_ending(s);
    let mut lines = split_lines_preserving_trailing(s);

    match target_type {
        "heading" => {
            let heading = resolve_heading_target(&parsed.headings, target)?.clone();
            let section_end_idx = heading.end_line.min(lines.len()); // exclusive 0-based end index
            let body_start_idx = heading
                .heading_end_line
                .max(heading.start_line)
                .min(section_end_idx); // 0-based index of line after heading

            let new_lines: Vec<String> = split_content_lines(content);

            match op {
                SectionOp::Prepend => {
                    lines.splice(body_start_idx..body_start_idx, new_lines);
                }
                SectionOp::Append => {
                    let mut insert_idx = section_end_idx;
                    while insert_idx > body_start_idx && lines[insert_idx - 1].trim().is_empty() {
                        insert_idx -= 1;
                    }
                    lines.splice(insert_idx..insert_idx, new_lines);
                }
                SectionOp::Replace => {
                    let has_following_heading = section_end_idx < lines.len();
                    let mut replacement = new_lines;
                    if has_following_heading
                        && section_end_idx > body_start_idx
                        && lines[section_end_idx - 1].trim().is_empty()
                        && !replacement.last().is_some_and(|l| l.trim().is_empty())
                    {
                        replacement.push(String::new());
                    }
                    lines.splice(body_start_idx..section_end_idx, replacement);
                }
            }
        }
        "block" => {
            let block = resolve_block_target(&parsed.blocks, target)?.clone();
            let idx = block
                .line
                .checked_sub(1)
                .ok_or_else(|| VaultError::internal("block line number cannot be zero"))?;
            if idx >= lines.len() {
                return Err(VaultError::not_found(format!(
                    "block anchor '^{}' line {} out of range",
                    block.id, block.line
                )));
            }

            let new_lines = split_content_lines(content);
            let anchor_suffix = format!("^{}", block.id);

            match op {
                SectionOp::Prepend => {
                    lines.splice(idx..idx, new_lines);
                }
                SectionOp::Append => {
                    if new_lines.is_empty() {
                        // Nothing to append
                    } else {
                        let base_text = strip_trailing_anchor(&lines[idx], &block.id);
                        let mut combined = Vec::new();
                        if !base_text.is_empty() {
                            combined.push(base_text.to_string());
                        }
                        combined.extend(new_lines);
                        if let Some(last) = combined.last_mut()
                            && !last.trim_end().ends_with(&anchor_suffix)
                        {
                            if last.is_empty() {
                                *last = anchor_suffix;
                            } else {
                                last.push(' ');
                                last.push_str(&anchor_suffix);
                            }
                        }
                        lines.splice(idx..=idx, combined);
                    }
                }
                SectionOp::Replace => {
                    let mut replacement = if new_lines.is_empty() {
                        vec![String::new()]
                    } else {
                        new_lines
                    };
                    if let Some(last) = replacement.last_mut()
                        && !last.trim_end().ends_with(&anchor_suffix)
                    {
                        if last.is_empty() {
                            *last = anchor_suffix;
                        } else {
                            last.push(' ');
                            last.push_str(&anchor_suffix);
                        }
                    }
                    lines.splice(idx..=idx, replacement);
                }
            }
        }
        other => {
            return Err(VaultError::validation(format!(
                "unsupported section target_type '{other}'; expected 'heading' or 'block'"
            )));
        }
    }

    let mut joined = lines.join(line_ending);
    if s.ends_with('\n') && !joined.ends_with('\n') {
        joined.push_str(line_ending);
    }
    if has_bom {
        Ok(format!("\u{FEFF}{joined}"))
    } else {
        Ok(joined)
    }
}

/// Extracts `(start_line, end_line, text)` for a heading section or block anchor.
pub fn extract_section_text(
    parsed: &ParsedNote,
    raw: &str,
    target_type: &str,
    target: &str,
) -> VaultResult<(usize, usize, String)> {
    let s = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let lines = split_lines_preserving_trailing(s);

    match target_type {
        "heading" => {
            let heading = resolve_heading_target(&parsed.headings, target)?;
            let start = heading.start_line.max(1);
            let end = heading.end_line.min(lines.len()).max(start);
            let slice = if start <= lines.len() {
                lines[start - 1..end].join("\n")
            } else {
                String::new()
            };
            Ok((start, end, slice))
        }
        "block" => {
            let block = resolve_block_target(&parsed.blocks, target)?;
            let line_num = block.line.max(1);
            let text = lines
                .get(line_num - 1)
                .cloned()
                .unwrap_or_else(|| block.text.clone());
            Ok((line_num, line_num, text))
        }
        other => Err(VaultError::validation(format!(
            "unsupported section target_type '{other}'; expected 'heading' or 'block'"
        ))),
    }
}

// ---------------------------------------------------------------------------
// YAML frontmatter parsing & validation helpers
// ---------------------------------------------------------------------------

fn parse_frontmatter_yaml(yaml: &str) -> VaultResult<serde_json::Map<String, serde_json::Value>> {
    if yaml.len() > MAX_FRONTMATTER_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "frontmatter exceeds maximum allowed size of {} bytes",
            MAX_FRONTMATTER_BYTES
        )));
    }

    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_documents: 1,
            max_anchors: 0,
            max_aliases: 0,
            max_depth: MAX_FRONTMATTER_DEPTH,
            flow_nesting_limit: MAX_FRONTMATTER_DEPTH,
            max_nodes: 10_000,
            max_events: 25_000,
            max_total_scalar_bytes: MAX_FRONTMATTER_BYTES,
            max_merge_keys: 0,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 0,
            max_replay_stack_depth: 0,
            max_alias_expansions_per_anchor: 0,
        },
        duplicate_keys: DuplicateKeyPolicy::FirstWins,
    };

    let value: serde_json::Value =
        serde_saphyr::from_str_with_options(yaml, options).map_err(map_saphyr_error)?;

    match value {
        serde_json::Value::Null => Ok(serde_json::Map::new()),
        serde_json::Value::Object(map) => {
            for (k, v) in &map {
                validate_forbidden_key(k)?;
                validate_json_keys(v)?;
            }
            Ok(map)
        }
        _ => Err(VaultError::validation(
            "YAML frontmatter must be a mapping at top level",
        )),
    }
}

fn unwrap_saphyr_error(mut err: &SaphyrError) -> &SaphyrError {
    loop {
        match err {
            SaphyrError::WithSnippet { error, .. } | SaphyrError::AliasError { error, .. } => {
                err = error;
            }
            _ => return err,
        }
    }
}

fn map_saphyr_error(err: SaphyrError) -> VaultError {
    match unwrap_saphyr_error(&err) {
        SaphyrError::Budget { .. }
        | SaphyrError::AliasReplayLimitExceeded { .. }
        | SaphyrError::AliasExpansionLimitExceeded { .. }
        | SaphyrError::AliasReplayStackDepthExceeded { .. } => {
            VaultError::limit_exceeded(format!("YAML frontmatter budget exceeded: {err}"))
        }
        _ => VaultError::validation(format!("invalid YAML frontmatter: {err}")),
    }
}

fn validate_forbidden_key(key: &str) -> VaultResult<()> {
    if FORBIDDEN_FRONTMATTER_KEYS.contains(&key) {
        return Err(VaultError::validation(format!(
            "forbidden frontmatter key '{key}'"
        )));
    }
    Ok(())
}

fn validate_json_keys(value: &serde_json::Value) -> VaultResult<()> {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                validate_forbidden_key(k)?;
                validate_json_keys(v)?;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                validate_json_keys(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn normalize_frontmatter_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#');
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains("//")
    {
        return None;
    }
    let normalized: String = trimmed.nfc().collect::<String>().to_lowercase();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn collect_tags_from_value(
    val: &serde_json::Value,
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    match val {
        serde_json::Value::Array(items) => {
            for item in items {
                if let serde_json::Value::String(s) = item {
                    for part in s.split(|c: char| c == ',' || c.is_whitespace()) {
                        if let Some(norm) = normalize_frontmatter_tag(part)
                            && seen.insert(norm.clone())
                        {
                            out.push(norm);
                        }
                    }
                }
            }
        }
        serde_json::Value::String(s) => {
            for part in s.split(|c: char| c == ',' || c.is_whitespace()) {
                if let Some(norm) = normalize_frontmatter_tag(part)
                    && seen.insert(norm.clone())
                {
                    out.push(norm);
                }
            }
        }
        _ => {}
    }
}

fn extract_frontmatter_tags(
    map: &serde_json::Map<String, serde_json::Value>,
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    if let Some(v) = map.get("tags") {
        collect_tags_from_value(v, out, seen);
    }
    if let Some(v) = map.get("tag") {
        collect_tags_from_value(v, out, seen);
    }
}

fn collect_tags_from_map(map: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    extract_frontmatter_tags(map, &mut out, &mut seen);
    out
}

fn collect_aliases_from_value(
    val: &serde_json::Value,
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    match val {
        serde_json::Value::Array(items) => {
            for item in items {
                if let serde_json::Value::String(s) = item {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                        out.push(trimmed.to_string());
                    }
                }
            }
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
        _ => {}
    }
}

fn extract_frontmatter_aliases(
    map: &serde_json::Map<String, serde_json::Value>,
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    if let Some(v) = map.get("aliases") {
        collect_aliases_from_value(v, out, seen);
    }
    if let Some(v) = map.get("alias") {
        collect_aliases_from_value(v, out, seen);
    }
}

fn collect_aliases_from_map(map: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    extract_frontmatter_aliases(map, &mut out, &mut seen);
    out
}

fn normalize_plural_fields_if_present(map: &mut serde_json::Map<String, serde_json::Value>) {
    if map.contains_key("tags") || map.contains_key("tag") {
        let tags: Vec<serde_json::Value> = collect_tags_from_map(map)
            .into_iter()
            .map(serde_json::Value::String)
            .collect();
        map.remove("tag");
        map.insert("tags".to_string(), serde_json::Value::Array(tags));
    }
    if map.contains_key("aliases") || map.contains_key("alias") {
        let aliases: Vec<serde_json::Value> = collect_aliases_from_map(map)
            .into_iter()
            .map(serde_json::Value::String)
            .collect();
        map.remove("alias");
        map.insert("aliases".to_string(), serde_json::Value::Array(aliases));
    }
}

fn extract_frontmatter_links(
    map: &serde_json::Map<String, serde_json::Value>,
    raw_yaml: &str,
    out: &mut Vec<NoteLink>,
) {
    for (key, val) in map {
        extract_links_from_yaml_value(key, val, raw_yaml, out);
    }
}

fn extract_links_from_yaml_value(
    top_key: &str,
    val: &serde_json::Value,
    raw_yaml: &str,
    out: &mut Vec<NoteLink>,
) {
    match val {
        serde_json::Value::String(s) => {
            let line = find_yaml_value_line(raw_yaml, s, top_key);
            let context = format!("{top_key}: {s}");
            scan_wikilinks_in_slice(s, 0, line, &context, Some(top_key), out, &mut Vec::new());
        }
        serde_json::Value::Array(items) => {
            for item in items {
                extract_links_from_yaml_value(top_key, item, raw_yaml, out);
            }
        }
        serde_json::Value::Object(obj) => {
            for v in obj.values() {
                extract_links_from_yaml_value(top_key, v, raw_yaml, out);
            }
        }
        _ => {}
    }
}

fn find_yaml_value_line(raw_yaml: &str, needle: &str, key: &str) -> usize {
    for (idx, line) in raw_yaml.lines().enumerate() {
        if !needle.is_empty() && line.contains(needle) {
            return idx + 2; // +1 for 1-based, +1 for opening `---` line
        }
    }
    for (idx, line) in raw_yaml.lines().enumerate() {
        if line.trim_start().starts_with(key) {
            return idx + 2;
        }
    }
    2
}

// ---------------------------------------------------------------------------
// Body analysis: pulldown-cmark + line-accurate scanning
// ---------------------------------------------------------------------------

struct BodyAnalysis {
    headings: Vec<HeadingInfo>,
    blocks: Vec<BlockRefInfo>,
    links: Vec<NoteLink>,
    inline_tags: Vec<String>,
    tasks: Vec<TaskItem>,
    fenced_code_ranges: Vec<Range<usize>>,
    table_ranges: Vec<Range<usize>>,
}

fn analyze_body(body: &str, body_start_line: usize) -> BodyAnalysis {
    let line_starts = compute_line_starts(body);
    let total_body_lines = count_body_lines(body);
    let last_doc_line = if total_body_lines == 0 {
        body_start_line.saturating_sub(1).max(1)
    } else {
        body_start_line + total_body_lines - 1
    };

    let options = Options::ENABLE_WIKILINKS
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH;

    let mut fenced_code_ranges: Vec<Range<usize>> = Vec::new();
    let mut inline_code_ranges: Vec<Range<usize>> = Vec::new();
    let mut table_ranges: Vec<Range<usize>> = Vec::new();
    let mut raw_headings: Vec<(u8, String, usize, usize)> = Vec::new();
    let mut raw_tasks: Vec<(usize, bool, usize, usize)> = Vec::new(); // (line, completed, marker_end, line_end)

    let mut in_fenced_code = false;
    let mut in_heading: Option<(u8, usize, String)> = None;

    for (event, range) in Parser::new_ext(body, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                in_fenced_code = true;
                fenced_code_ranges.push(range);
            }
            Event::End(TagEnd::CodeBlock) => {
                in_fenced_code = false;
            }
            Event::Code(_) => {
                if !in_fenced_code {
                    inline_code_ranges.push(range.clone());
                }
                if let Some((_, _, ref mut text)) = in_heading
                    && let Event::Code(code) = event
                {
                    text.push_str(&code);
                }
            }
            Event::Start(Tag::Table(_)) => {
                table_ranges.push(range);
            }
            Event::Start(Tag::Heading { level, .. }) => {
                in_heading = Some((heading_level_to_u8(level), range.start, String::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, start_byte, text)) = in_heading.take() {
                    let end_byte = if range.end > range.start {
                        range.end - 1
                    } else {
                        range.start
                    };
                    raw_headings.push((level, text, start_byte, end_byte));
                }
            }
            Event::Text(t) => {
                if let Some((_, _, ref mut text)) = in_heading {
                    text.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, _, ref mut text)) = in_heading {
                    text.push(' ');
                }
            }
            Event::TaskListMarker(completed) => {
                let doc_line = byte_to_doc_line(&line_starts, body_start_line, range.start);
                let line_end = body[range.end..]
                    .find('\n')
                    .map(|rel| range.end + rel)
                    .unwrap_or(body.len());
                raw_tasks.push((doc_line, completed, range.end, line_end));
            }
            _ => {}
        }
    }

    // Build sorted non-overlapping excluded ranges: fenced code blocks + inline code + HTML comments.
    let mut excluded_ranges = fenced_code_ranges.clone();
    excluded_ranges.extend(inline_code_ranges.iter().cloned());
    let mut excluded = merge_ranges(excluded_ranges);

    let comment_ranges = find_html_comment_ranges(body, &excluded);
    excluded.extend(comment_ranges);
    let excluded = merge_ranges(excluded);

    // Filter out any heading or task that sits inside an HTML comment.
    let mut headings = Vec::new();
    let mut stack: Vec<(u8, String)> = Vec::new();
    for (level, raw_title, start_byte, end_byte) in raw_headings {
        if is_byte_excluded(&excluded, start_byte) {
            continue;
        }
        let cleaned_title = strip_heading_trailing_anchor(raw_title.trim()).to_string();
        while stack.last().is_some_and(|(lvl, _)| *lvl >= level) {
            stack.pop();
        }
        stack.push((level, cleaned_title.clone()));
        let qualified_path = stack
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("::");
        let start_line = byte_to_doc_line(&line_starts, body_start_line, start_byte);
        let heading_end_line =
            byte_to_doc_line(&line_starts, body_start_line, end_byte).max(start_line);
        headings.push(HeadingInfo {
            level,
            title: cleaned_title,
            qualified_path,
            start_line,
            end_line: last_doc_line.max(heading_end_line),
            heading_end_line,
        });
    }

    for i in 0..headings.len() {
        let cur_level = headings[i].level;
        let mut end_line = last_doc_line.max(headings[i].heading_end_line);
        for next in &headings[i + 1..] {
            if next.level <= cur_level {
                end_line = next
                    .start_line
                    .saturating_sub(1)
                    .max(headings[i].heading_end_line);
                break;
            }
        }
        headings[i].end_line = end_line;
    }

    let mut tasks = Vec::new();
    for (doc_line, completed, marker_end, line_end) in raw_tasks {
        if is_byte_excluded(&excluded, marker_end.saturating_sub(1)) {
            continue;
        }
        let raw_text = body[marker_end..line_end]
            .strip_suffix('\r')
            .unwrap_or(&body[marker_end..line_end])
            .trim()
            .to_string();
        tasks.push(TaskItem {
            line: doc_line,
            completed,
            text: raw_text,
        });
    }

    // Line-by-line scan for block anchors, wikilinks, internal markdown links, and inline #tags.
    let mut blocks = Vec::new();
    let mut links = Vec::new();
    let mut inline_tags = Vec::new();

    for (line_idx, &line_start) in line_starts.iter().enumerate() {
        let line_end_with_cr = if line_idx + 1 < line_starts.len() {
            line_starts[line_idx + 1] - 1
        } else {
            body.len()
        };
        if line_start == body.len() && line_idx > 0 {
            break;
        }
        let line_end = body[line_start..line_end_with_cr]
            .strip_suffix('\r')
            .map(|stripped| line_start + stripped.len())
            .unwrap_or(line_end_with_cr);
        let line_str = &body[line_start..line_end];
        let doc_line = body_start_line + line_idx;

        // 1. Block anchor at end of line: ` ^([a-zA-Z0-9-]+)` (or standalone `^id`)
        if let Some((anchor_id, anchor_byte_in_line, prefix_text)) =
            extract_line_block_anchor(line_str)
            && !is_byte_excluded(&excluded, line_start + anchor_byte_in_line)
        {
            blocks.push(BlockRefInfo {
                id: anchor_id,
                line: doc_line,
                text: prefix_text,
            });
        }

        // 2. Wikilinks and internal Markdown links on this line.
        let mut line_link_spans: Vec<(usize, NoteLink, Range<usize>)> = Vec::new();
        let mut wikilink_ranges_abs: Vec<Range<usize>> = Vec::new();
        let mut wiki_links_tmp = Vec::new();
        scan_wikilinks_in_slice(
            line_str,
            line_start,
            doc_line,
            line_str.trim(),
            None,
            &mut wiki_links_tmp,
            &mut wikilink_ranges_abs,
        );
        for (link, abs_range) in wiki_links_tmp.into_iter().zip(wikilink_ranges_abs.iter()) {
            if !is_range_excluded(&excluded, abs_range.start, abs_range.end) {
                line_link_spans.push((abs_range.start, link, abs_range.clone()));
            }
        }

        let mut md_links_tmp = Vec::new();
        let mut md_ranges_abs = Vec::new();
        scan_markdown_links_in_line(
            line_str,
            line_start,
            doc_line,
            &excluded,
            &wikilink_ranges_abs,
            &mut md_links_tmp,
            &mut md_ranges_abs,
        );
        for (link, abs_range) in md_links_tmp.into_iter().zip(md_ranges_abs.iter()) {
            line_link_spans.push((abs_range.start, link, abs_range.clone()));
        }

        line_link_spans.sort_by_key(|(start, _, _)| *start);
        let mut link_exclusion = Vec::with_capacity(line_link_spans.len());
        for (_, link, abs_range) in line_link_spans {
            links.push(link);
            link_exclusion.push(abs_range);
        }

        // 3. Inline #tags on this line (skipping code/comments and link spans).
        scan_inline_tags_in_line(
            line_str,
            line_start,
            &excluded,
            &link_exclusion,
            &mut inline_tags,
        );
    }

    BodyAnalysis {
        headings,
        blocks,
        links,
        inline_tags,
        tasks,
        fenced_code_ranges,
        table_ranges,
    }
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn compute_line_starts(s: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, b) in s.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn count_body_lines(body: &str) -> usize {
    if body.is_empty() {
        return 0;
    }
    let mut count = body.bytes().filter(|&b| b == b'\n').count();
    if !body.ends_with('\n') {
        count += 1;
    }
    count
}

fn byte_to_doc_line(line_starts: &[usize], body_start_line: usize, offset: usize) -> usize {
    let line_idx = match line_starts.binary_search(&offset) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    body_start_line + line_idx
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
            continue;
        }
        merged.push(r);
    }
    merged
}

fn is_byte_excluded(excluded: &[Range<usize>], pos: usize) -> bool {
    let idx = excluded.partition_point(|r| r.start <= pos);
    idx > 0 && pos < excluded[idx - 1].end
}

fn is_range_excluded(excluded: &[Range<usize>], start: usize, end: usize) -> bool {
    let idx = excluded.partition_point(|r| r.end <= start);
    if let Some(r) = excluded.get(idx) {
        r.start < end && r.end > start
    } else {
        false
    }
}

fn find_html_comment_ranges(body: &str, code_excluded: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < body.len() {
        let Some(rel) = body[pos..].find("<!--") else {
            break;
        };
        let start = pos + rel;
        if is_byte_excluded(code_excluded, start) {
            pos = start + 4;
            continue;
        }
        if let Some(end_rel) = body[start + 4..].find("-->") {
            let end = start + 4 + end_rel + 3;
            out.push(start..end);
            pos = end;
        } else {
            out.push(start..body.len());
            break;
        }
    }
    out
}

fn strip_heading_trailing_anchor(title: &str) -> &str {
    let trimmed = title.trim_end_matches([' ', '\t']);
    if let Some(caret_idx) = trimmed.rfind('^') {
        let id = &trimmed[caret_idx + 1..];
        if !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && caret_idx > 0
            && matches!(trimmed.as_bytes()[caret_idx - 1], b' ' | b'\t')
        {
            return trimmed[..caret_idx].trim_end_matches([' ', '\t']);
        }
    }
    title
}

fn extract_line_block_anchor(line: &str) -> Option<(String, usize, String)> {
    let trimmed = line.trim_end_matches([' ', '\t']);
    let caret_idx = trimmed.rfind('^')?;
    let id = &trimmed[caret_idx + 1..];
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    if caret_idx == 0 {
        return Some((id.to_string(), caret_idx, String::new()));
    }
    let prev = trimmed.as_bytes()[caret_idx - 1];
    if prev == b' ' || prev == b'\t' {
        let text = trimmed[..caret_idx]
            .trim_end_matches([' ', '\t'])
            .to_string();
        Some((id.to_string(), caret_idx, text))
    } else {
        None
    }
}

fn is_escaped_at(s: &str, idx: usize) -> bool {
    let bytes = s.as_bytes();
    let mut backslashes = 0usize;
    let mut cur = idx;
    while cur > 0 {
        cur -= 1;
        if bytes[cur] == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    backslashes % 2 == 1
}

fn scan_wikilinks_in_slice(
    line_str: &str,
    base_offset: usize,
    doc_line: usize,
    context: &str,
    source_field: Option<&str>,
    out_links: &mut Vec<NoteLink>,
    out_abs_ranges: &mut Vec<Range<usize>>,
) {
    let bytes = line_str.as_bytes();
    let mut i = 0usize;

    while i + 3 < bytes.len() {
        let is_embed = bytes[i] == b'!'
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'['
            && bytes[i + 2] == b'['
            && !is_escaped_at(line_str, i);
        let open_bracket_idx = if is_embed { i + 1 } else { i };

        if bytes.get(open_bracket_idx) == Some(&b'[')
            && bytes.get(open_bracket_idx + 1) == Some(&b'[')
            && (is_embed || !is_escaped_at(line_str, open_bracket_idx))
        {
            let content_start = open_bracket_idx + 2;
            let Some(close_rel) = line_str[content_start..].find("]]") else {
                // No closing `]]` remains anywhere in the slice.
                break;
            };
            let match_end = content_start + close_rel + 2;
            let inner = &line_str[content_start..content_start + close_rel];

            if let Some(last_open_rel) = inner.rfind('[') {
                let min_next = inner
                    .rfind('\n')
                    .map(|nl| content_start + nl + 1)
                    .unwrap_or(i + 1);
                i = (content_start + last_open_rel)
                    .saturating_sub(2)
                    .max(min_next);
                continue;
            }
            if inner.contains('\n') {
                i = match_end;
                continue;
            }
            if let Some(link) =
                parse_wikilink_inner(inner, is_embed, doc_line, context, source_field)
            {
                let match_start = if is_embed { i } else { open_bracket_idx };
                out_links.push(link);
                out_abs_ranges.push((base_offset + match_start)..(base_offset + match_end));
            }
            i = match_end;
            continue;
        }
        i += 1;
    }
}

fn parse_wikilink_inner(
    inner: &str,
    is_embed: bool,
    doc_line: usize,
    context: &str,
    source_field: Option<&str>,
) -> Option<NoteLink> {
    if inner.trim().is_empty() {
        return None;
    }

    let (raw_dest, raw_alias) = match inner.find('|') {
        Some(pipe_idx) => {
            let dest_end = if pipe_idx > 0 && inner.as_bytes()[pipe_idx - 1] == b'\\' {
                pipe_idx - 1
            } else {
                pipe_idx
            };
            (&inner[..dest_end], Some(&inner[pipe_idx + 1..]))
        }
        None => (inner, None),
    };

    let raw_dest = raw_dest.trim();
    let (target, subpath) = match raw_dest.split_once('#') {
        Some((t, sub)) => {
            let t_trimmed = t.trim();
            let sub_trimmed = sub.trim();
            let sub_opt = if sub_trimmed.is_empty() {
                None
            } else {
                Some(sub_trimmed.to_string())
            };
            (t_trimmed.to_string(), sub_opt)
        }
        None => (raw_dest.to_string(), None),
    };

    if target.is_empty() && subpath.is_none() {
        return None;
    }

    let alias = raw_alias
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string);

    Some(NoteLink {
        target,
        subpath,
        alias,
        is_embed,
        is_markdown_link: false,
        line: doc_line,
        context: context.to_string(),
        source_field: source_field.map(str::to_string),
    })
}

fn excluded_range_end(excluded: &[Range<usize>], pos: usize) -> Option<usize> {
    let idx = excluded.partition_point(|r| r.start <= pos);
    if idx > 0 && pos < excluded[idx - 1].end {
        Some(excluded[idx - 1].end)
    } else {
        None
    }
}

fn build_paren_match_table(s: &str, start: usize) -> Vec<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len().saturating_sub(start);
    let mut table = vec![usize::MAX; len];
    let mut stack: Vec<usize> = Vec::new();
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'\n' {
            break;
        }
        if bytes[j] == b'(' {
            stack.push(j);
        } else if bytes[j] == b')'
            && let Some(open_idx) = stack.pop()
        {
            table[open_idx - start] = j;
        }
        j += 1;
    }
    table
}

fn scan_markdown_links_in_line(
    line_str: &str,
    base_offset: usize,
    doc_line: usize,
    excluded: &[Range<usize>],
    wikilink_ranges_abs: &[Range<usize>],
    out_links: &mut Vec<NoteLink>,
    out_abs_ranges: &mut Vec<Range<usize>>,
) {
    let bytes = line_str.as_bytes();
    let context = line_str.trim();
    let mut i = 0usize;
    let mut paren_table: Option<(usize, Vec<usize>)> = None;

    while i < bytes.len() {
        let is_embed = bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && !is_escaped_at(line_str, i);
        let open_bracket = if is_embed { i + 1 } else { i };

        if bytes[open_bracket] != b'[' || (!is_embed && is_escaped_at(line_str, open_bracket)) {
            i += 1;
            continue;
        }

        // Do not start inside a `[[...]]` wikilink.
        if bytes.get(open_bracket + 1) == Some(&b'[')
            || (open_bracket > 0 && bytes[open_bracket - 1] == b'[')
        {
            i += 1;
            continue;
        }

        let match_start = if is_embed { i } else { open_bracket };
        let abs_start = base_offset + match_start;
        if let Some(end_abs) = excluded_range_end(excluded, abs_start)
            .or_else(|| excluded_range_end(wikilink_ranges_abs, abs_start))
        {
            i = end_abs.saturating_sub(base_offset).max(i + 1);
            continue;
        }

        // Find matching `]` on this line (not escaped). If none exists, no link can close later on this line.
        let Some(close_bracket) = find_unescaped_char(line_str, open_bracket + 1, b']') else {
            break;
        };

        if bytes.get(close_bracket + 1) != Some(&b'(') {
            // `close_bracket` is the first unescaped `]` after `open_bracket`, so no earlier `[`
            // before `close_bracket` can pair with a `]` followed by `(`.
            i = close_bracket + 1;
            continue;
        }

        let dest_open = close_bracket + 1;
        let dest_close = if let Some((table_start, ref table)) = paren_table
            && dest_open >= table_start
        {
            table
                .get(dest_open - table_start)
                .copied()
                .filter(|&v| v != usize::MAX)
        } else if let Some(found) = find_matching_paren(line_str, dest_open) {
            Some(found)
        } else {
            paren_table = Some((dest_open, build_paren_match_table(line_str, dest_open)));
            None
        };

        let Some(dest_close) = dest_close else {
            i = close_bracket + 1;
            continue;
        };

        let abs_end = base_offset + dest_close + 1;
        if is_range_excluded(excluded, abs_start, abs_end)
            || is_range_excluded(wikilink_ranges_abs, abs_start, abs_end)
        {
            i = dest_close + 1;
            continue;
        }

        let raw_label = &line_str[open_bracket + 1..close_bracket];
        let raw_dest = &line_str[dest_open + 1..dest_close];

        if let Some(link) =
            parse_markdown_link_parts(raw_label, raw_dest, is_embed, doc_line, context)
        {
            out_links.push(link);
            out_abs_ranges.push(abs_start..abs_end);
        }

        i = dest_close + 1;
    }
}

fn find_unescaped_char(s: &str, start: usize, target: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_matching_paren(s: &str, open_paren_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_paren_idx;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_markdown_link_parts(
    raw_label: &str,
    raw_dest: &str,
    is_embed: bool,
    doc_line: usize,
    context: &str,
) -> Option<NoteLink> {
    let trimmed = raw_dest.trim();
    if trimmed.is_empty() {
        return None;
    }

    let cleaned_dest = if let Some(after_open) = trimmed.strip_prefix('<') {
        let end_angle = after_open.find('>')?;
        after_open[..end_angle].trim()
    } else {
        strip_markdown_link_title(trimmed)
    };

    if cleaned_dest.is_empty() || is_external_uri(cleaned_dest) {
        return None;
    }

    let (raw_path, raw_subpath) = match cleaned_dest.split_once('#') {
        Some((p, frag)) => (
            p.trim(),
            if frag.trim().is_empty() {
                None
            } else {
                Some(frag.trim())
            },
        ),
        None => (cleaned_dest, None),
    };

    let target = percent_decode(raw_path);
    let subpath = raw_subpath.map(percent_decode).filter(|s| !s.is_empty());

    if target.is_empty() && subpath.is_none() {
        return None;
    }

    let alias = {
        let label = raw_label.trim();
        if label.is_empty() {
            None
        } else {
            Some(label.to_string())
        }
    };

    Some(NoteLink {
        target,
        subpath,
        alias,
        is_embed,
        is_markdown_link: true,
        line: doc_line,
        context: context.to_string(),
        source_field: None,
    })
}

fn strip_markdown_link_title(dest: &str) -> &str {
    let bytes = dest.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b.is_ascii_whitespace() {
            let rest = dest[idx..].trim_start();
            if rest.starts_with('"') || rest.starts_with('\'') {
                return dest[..idx].trim_end();
            }
        }
    }
    dest.trim()
}

fn is_external_uri(dest: &str) -> bool {
    let lower = dest.to_ascii_lowercase();
    lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("mailto:")
        || lower.starts_with("obsidian:")
        || lower.starts_with("file:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("ftp:")
        || lower.starts_with("tel:")
        || lower.starts_with("//")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn scan_inline_tags_in_line(
    line_str: &str,
    base_offset: usize,
    excluded: &[Range<usize>],
    link_exclusion: &[Range<usize>],
    out: &mut Vec<String>,
) {
    for caps in INLINE_TAG_RE.captures_iter(line_str) {
        let Some(full_match) = caps.get(0) else {
            continue;
        };
        let Some(tag_match) = caps.get(1) else {
            continue;
        };

        let hash_pos = full_match.start();
        if hash_pos > 0 {
            let Some(prev_char) = line_str[..hash_pos].chars().next_back() else {
                continue;
            };
            if !prev_char.is_whitespace() {
                continue;
            }
        }

        let abs_start = base_offset + full_match.start();
        let abs_end = base_offset + full_match.end();
        if is_range_excluded(excluded, abs_start, abs_end)
            || is_range_excluded(link_exclusion, abs_start, abs_end)
        {
            continue;
        }

        let tag_body = tag_match.as_str();
        if !is_valid_inline_tag_body(tag_body) {
            continue;
        }

        let normalized: String = tag_body.nfc().collect::<String>().to_lowercase();
        out.push(normalized);
    }
}

fn is_valid_inline_tag_body(tag: &str) -> bool {
    if tag.is_empty() || tag.starts_with('/') || tag.ends_with('/') || tag.contains("//") {
        return false;
    }
    // Reject purely numeric tags like `#1984`.
    tag.chars().any(|c| !c.is_numeric())
}

// ---------------------------------------------------------------------------
// Title & chunking
// ---------------------------------------------------------------------------

fn resolve_note_title(
    frontmatter: Option<&serde_json::Map<String, serde_json::Value>>,
    headings: &[HeadingInfo],
    rel_path: &str,
) -> String {
    if let Some(fm) = frontmatter
        && let Some(serde_json::Value::String(t)) = fm.get("title")
    {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Some(h1) = headings
        .iter()
        .find(|h| h.level == 1 && !h.title.is_empty())
    {
        return h1.title.clone();
    }

    file_stem_from_rel_path(rel_path).to_string()
}

fn file_stem_from_rel_path(rel_path: &str) -> &str {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file_name,
    }
}

struct AtomicUnit {
    start_line: usize,
    end_line: usize,
    text: String,
    is_indivisible: bool,
}

struct ProseTail {
    text: String,
    start_line: usize,
    end_line: usize,
}

struct SectionSpec {
    heading_path: String,
    heading_level: Option<u8>,
    heading_end_line: usize,
    start_line: usize,
    end_line: usize,
}

fn build_chunks(
    title: &str,
    tags: &[String],
    body: &str,
    body_start_line: usize,
    headings: &[HeadingInfo],
    fenced_code_ranges: &[Range<usize>],
    table_ranges: &[Range<usize>],
) -> Vec<NoteChunk> {
    let line_starts = compute_line_starts(body);
    let body_lines = split_lines_no_trailing_empty(body);
    let mut chunks = Vec::new();

    if !body_lines.is_empty() {
        let mut sorted_headings: Vec<&HeadingInfo> = headings.iter().collect();
        sorted_headings.sort_by_key(|h| h.start_line);

        let last_body_doc_line = body_start_line + body_lines.len() - 1;
        let mut sections: Vec<SectionSpec> = Vec::new();

        let first_split_line = sorted_headings
            .first()
            .map(|h| h.start_line)
            .unwrap_or(last_body_doc_line + 1);
        if first_split_line > body_start_line {
            sections.push(SectionSpec {
                heading_path: "(root)".to_string(),
                heading_level: None,
                heading_end_line: 0,
                start_line: body_start_line,
                end_line: (first_split_line - 1).min(last_body_doc_line),
            });
        }

        for i in 0..sorted_headings.len() {
            let h = sorted_headings[i];
            let sec_start = h.start_line;
            let sec_end = sorted_headings
                .get(i + 1)
                .map(|next_h| next_h.start_line.saturating_sub(1))
                .unwrap_or(last_body_doc_line)
                .min(last_body_doc_line);
            if sec_start >= body_start_line && sec_start <= sec_end {
                sections.push(SectionSpec {
                    heading_path: h.qualified_path.clone(),
                    heading_level: Some(h.level),
                    heading_end_line: h.heading_end_line,
                    start_line: sec_start,
                    end_line: sec_end,
                });
            }
        }

        let mut pending_heading_start: Option<usize> = None;

        for idx in 0..sections.len() {
            let sec = &sections[idx];
            let mut trimmed_start = sec.start_line;
            let mut trimmed_end = sec.end_line;
            while trimmed_start <= trimmed_end
                && body_lines[trimmed_start - body_start_line]
                    .trim()
                    .is_empty()
            {
                trimmed_start += 1;
            }
            while trimmed_end >= trimmed_start
                && body_lines[trimmed_end - body_start_line].trim().is_empty()
            {
                trimmed_end -= 1;
            }
            if trimmed_start > trimmed_end {
                pending_heading_start = None;
                continue;
            }

            if let Some(cur_level) = sec.heading_level {
                let has_body = trimmed_end > sec.heading_end_line;
                if !has_body
                    && let Some(next_level) =
                        sections.get(idx + 1).and_then(|next| next.heading_level)
                {
                    if next_level > cur_level {
                        if pending_heading_start.is_none() {
                            pending_heading_start = Some(trimmed_start);
                        }
                    } else {
                        pending_heading_start = None;
                    }
                    continue;
                }
            }

            let effective_start = pending_heading_start.take().unwrap_or(trimmed_start);
            let section_text = body_lines
                [effective_start - body_start_line..=trimmed_end - body_start_line]
                .join("\n");

            if section_text.chars().count() <= MAX_CHUNK_CHARS {
                chunks.push(make_chunk(
                    title,
                    tags,
                    &sec.heading_path,
                    effective_start,
                    trimmed_end,
                    section_text,
                ));
                continue;
            }

            let units = split_section_into_units(
                &body_lines,
                body_start_line,
                &line_starts,
                effective_start,
                trimmed_end,
                fenced_code_ranges,
                table_ranges,
            );

            pack_units_into_chunks(title, tags, &sec.heading_path, &units, &mut chunks);
        }
    }

    if chunks.is_empty() && (!body.is_empty() || !title.is_empty() || !tags.is_empty()) {
        let start_line = if body_lines.is_empty() {
            1
        } else {
            body_start_line
        };
        let end_line = if body_lines.is_empty() {
            body_start_line.saturating_sub(1).max(1)
        } else {
            body_start_line + body_lines.len() - 1
        };
        chunks.push(make_chunk(
            title,
            tags,
            "(root)",
            start_line,
            end_line,
            body.trim().to_string(),
        ));
    }

    chunks
}

fn split_section_into_units(
    body_lines: &[&str],
    body_start_line: usize,
    line_starts: &[usize],
    sec_start: usize,
    sec_end: usize,
    fenced_code_ranges: &[Range<usize>],
    table_ranges: &[Range<usize>],
) -> Vec<AtomicUnit> {
    let mut units = Vec::new();
    let mut cur_start: Option<usize> = None;
    let mut cur_lines: Vec<&str> = Vec::new();
    let mut cur_indivisible = false;

    for doc_line in sec_start..=sec_end {
        let rel_idx = doc_line - body_start_line;
        let line = body_lines[rel_idx];
        let line_byte = line_starts.get(rel_idx).copied().unwrap_or(0);
        let in_fenced = is_byte_excluded(fenced_code_ranges, line_byte);
        let in_table = is_byte_excluded(table_ranges, line_byte);

        if line.trim().is_empty() && !in_fenced && !in_table {
            if let Some(start) = cur_start.take() {
                units.push(AtomicUnit {
                    start_line: start,
                    end_line: doc_line - 1,
                    text: cur_lines.join("\n"),
                    is_indivisible: cur_indivisible,
                });
                cur_lines.clear();
                cur_indivisible = false;
            }
            continue;
        }

        if cur_start.is_none() {
            cur_start = Some(doc_line);
        }
        if in_fenced || in_table {
            cur_indivisible = true;
        }
        cur_lines.push(line);
    }

    if let Some(start) = cur_start {
        units.push(AtomicUnit {
            start_line: start,
            end_line: sec_end,
            text: cur_lines.join("\n"),
            is_indivisible: cur_indivisible,
        });
    }

    units
}

fn pack_units_into_chunks(
    title: &str,
    tags: &[String],
    heading_path: &str,
    units: &[AtomicUnit],
    out: &mut Vec<NoteChunk>,
) {
    let mut i = 0usize;
    let mut prev_prose_tail: Option<ProseTail> = None;

    while i < units.len() {
        if units[i].text.chars().count() > MAX_CHUNK_CHARS {
            let initial_overlap = if units[i].is_indivisible {
                None
            } else {
                prev_prose_tail.take()
            };
            prev_prose_tail =
                split_oversized_unit(title, tags, heading_path, &units[i], initial_overlap, out);
            i += 1;
            continue;
        }

        let mut parts: Vec<&str> = Vec::new();
        let mut current_chars = 0usize;
        let mut chunk_start_line: Option<usize> = None;
        let mut chunk_end_line = units[i].start_line;
        let mut used_overlap = false;

        // Carry ~150-char trailing prose context from the previous prose chunk in this section.
        if !units[i].is_indivisible
            && let Some(ref ov) = prev_prose_tail
        {
            let ov_chars = ov.text.chars().count();
            let next_chars = units[i].text.chars().count();
            if ov_chars > 0 && ov_chars + 2 + next_chars <= MAX_CHUNK_CHARS {
                parts.push(ov.text.as_str());
                current_chars = ov_chars;
                chunk_start_line = Some(ov.start_line);
                chunk_end_line = ov.end_line;
                used_overlap = true;
            }
        }

        let first_new_idx = i;
        while i < units.len() {
            let unit = &units[i];
            let unit_chars = unit.text.chars().count();
            let sep = if parts.is_empty() { 0 } else { 2 };
            let candidate_chars = current_chars + sep + unit_chars;

            if i > first_new_idx
                && (candidate_chars > MAX_CHUNK_CHARS
                    || (current_chars >= 900 && candidate_chars > TARGET_CHUNK_CHARS + 150))
            {
                break;
            }
            if i == first_new_idx && used_overlap && candidate_chars > MAX_CHUNK_CHARS {
                break;
            }

            if chunk_start_line.is_none() {
                chunk_start_line = Some(unit.start_line);
            }
            chunk_end_line = unit.end_line;
            parts.push(unit.text.as_str());
            current_chars = candidate_chars;
            i += 1;

            if current_chars >= TARGET_CHUNK_CHARS {
                break;
            }
        }

        if !parts.is_empty() {
            let raw_text = parts.join("\n\n");
            let start_line = chunk_start_line.unwrap_or(1);
            out.push(make_chunk(
                title,
                tags,
                heading_path,
                start_line,
                chunk_end_line,
                raw_text,
            ));

            prev_prose_tail = compute_prose_tail(&units[first_new_idx..i]);
        }
    }
}

fn compute_prose_tail(new_units: &[AtomicUnit]) -> Option<ProseTail> {
    if new_units.last().is_none_or(|u| u.is_indivisible) {
        return None;
    }

    // Collect trailing contiguous prose units so code/table units never leak into overlap.
    let mut prose_start = new_units.len();
    while prose_start > 0 && !new_units[prose_start - 1].is_indivisible {
        prose_start -= 1;
    }
    let prose_slice = &new_units[prose_start..];
    let combined = prose_slice
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    let (tail_offset, tail_str) = trailing_overlap_slice(&combined, OVERLAP_CONTEXT_CHARS);
    if tail_str.trim().is_empty() {
        return None;
    }

    let base_start_line = prose_slice[0].start_line;
    let end_line = prose_slice
        .last()
        .map(|u| u.end_line)
        .unwrap_or(base_start_line);

    // Map byte offset inside `combined` accurately across `\n\n` unit gaps to doc line.
    let mut remaining = tail_offset;
    let mut tail_start_line = base_start_line;
    for (idx, u) in prose_slice.iter().enumerate() {
        let u_len = u.text.len();
        if remaining <= u_len {
            let nl_before = u.text[..remaining].bytes().filter(|&b| b == b'\n').count();
            tail_start_line = u.start_line + nl_before;
            break;
        }
        remaining -= u_len;
        if idx + 1 < prose_slice.len() {
            if remaining <= 2 {
                tail_start_line = prose_slice[idx + 1].start_line;
                break;
            }
            remaining -= 2;
        }
    }

    Some(ProseTail {
        text: tail_str.to_string(),
        start_line: tail_start_line.min(end_line),
        end_line,
    })
}

fn split_oversized_unit(
    title: &str,
    tags: &[String],
    heading_path: &str,
    unit: &AtomicUnit,
    initial_overlap: Option<ProseTail>,
    out: &mut Vec<NoteChunk>,
) -> Option<ProseTail> {
    let lines: Vec<&str> = unit.text.split('\n').collect();
    let mut overlap = if unit.is_indivisible {
        None
    } else {
        initial_overlap
    };
    let mut line_idx = 0usize;

    while line_idx < lines.len() {
        let first_line_chars = lines[line_idx].chars().count();
        if first_line_chars > MAX_CHUNK_CHARS {
            let doc_line = unit.start_line + line_idx;
            let mut rest = lines[line_idx];
            while !rest.is_empty() {
                let ov_opt = overlap.take().filter(|ov| {
                    let ov_chars = ov.text.chars().count();
                    ov_chars > 0 && ov_chars + 1 + 100 <= MAX_CHUNK_CHARS
                });
                let budget = match ov_opt {
                    Some(ref ov) => MAX_CHUNK_CHARS - ov.text.chars().count() - 1,
                    None => MAX_CHUNK_CHARS,
                };
                let (piece, next_rest) = next_bounded_piece(rest, budget);
                let (start_line, raw_text) = match ov_opt {
                    Some(ov) => {
                        let sep = if ov.end_line < doc_line { "\n" } else { " " };
                        (ov.start_line, format!("{}{sep}{piece}", ov.text))
                    }
                    None => (doc_line, piece.to_string()),
                };

                out.push(make_chunk(
                    title,
                    tags,
                    heading_path,
                    start_line,
                    doc_line,
                    raw_text,
                ));

                if !unit.is_indivisible {
                    let (_, tail_str) = trailing_overlap_slice(piece, OVERLAP_CONTEXT_CHARS);
                    overlap = if tail_str.trim().is_empty() {
                        None
                    } else {
                        Some(ProseTail {
                            text: tail_str.to_string(),
                            start_line: doc_line,
                            end_line: doc_line,
                        })
                    };
                }
                rest = next_rest;
            }
            line_idx += 1;
            continue;
        }

        let ov_chars = overlap
            .as_ref()
            .map(|o| o.text.chars().count())
            .unwrap_or(0);
        let use_overlap =
            overlap.is_some() && ov_chars > 0 && ov_chars + 1 + first_line_chars <= MAX_CHUNK_CHARS;
        let mut acc_chars = if use_overlap { ov_chars } else { 0 };
        let mut sub_end = line_idx;

        while sub_end < lines.len() {
            let line_chars = lines[sub_end].chars().count();
            if line_chars > MAX_CHUNK_CHARS {
                break;
            }
            let sep = usize::from(sub_end > line_idx || use_overlap);
            if sub_end > line_idx && acc_chars + sep + line_chars > MAX_CHUNK_CHARS {
                break;
            }
            acc_chars += sep + line_chars;
            sub_end += 1;
        }

        let body_slice = lines[line_idx..sub_end].join("\n");
        let body_start_doc_line = unit.start_line + line_idx;
        let end_doc_line = unit.start_line + sub_end - 1;
        let (start_line, raw_text) = if use_overlap && let Some(ov) = overlap.take() {
            (ov.start_line, format!("{}\n{}", ov.text, body_slice))
        } else {
            overlap = None;
            (body_start_doc_line, body_slice.clone())
        };

        // If we stopped early on a short prefix (e.g. a heading line) solely because the next line
        // is oversized, carry the short prefix directly into that oversized line instead of emitting a stub.
        if !unit.is_indivisible
            && sub_end < lines.len()
            && lines[sub_end].chars().count() > MAX_CHUNK_CHARS
            && raw_text.chars().count() <= 300
        {
            overlap = Some(ProseTail {
                text: raw_text,
                start_line,
                end_line: end_doc_line,
            });
            line_idx = sub_end;
            continue;
        }

        out.push(make_chunk(
            title,
            tags,
            heading_path,
            start_line,
            end_doc_line,
            raw_text,
        ));

        if !unit.is_indivisible {
            let (tail_offset, tail_str) =
                trailing_overlap_slice(&body_slice, OVERLAP_CONTEXT_CHARS);
            overlap = if tail_str.trim().is_empty() {
                None
            } else {
                let nl_before = body_slice[..tail_offset]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                Some(ProseTail {
                    text: tail_str.to_string(),
                    start_line: (body_start_doc_line + nl_before).min(end_doc_line),
                    end_line: end_doc_line,
                })
            };
        }

        line_idx = sub_end;
    }

    overlap
}

fn next_bounded_piece(rest: &str, max_chars: usize) -> (&str, &str) {
    if max_chars == 0 {
        return (rest, "");
    }
    let Some((hard_end, _)) = rest.char_indices().nth(max_chars) else {
        return (rest, "");
    };
    let window = &rest[..hard_end];
    let min_split = hard_end / 2;

    let sentence_split = [". ", "! ", "? "]
        .iter()
        .filter_map(|pat| window.rfind(pat).map(|pos| pos + 1))
        .filter(|&pos| pos >= min_split)
        .max();

    let split_at = if let Some(pos) = sentence_split {
        pos
    } else if let Some(ws_pos) = window.rfind(char::is_whitespace)
        && ws_pos >= min_split
    {
        ws_pos
    } else {
        hard_end
    };

    let split_at = split_at.max(
        rest.char_indices()
            .nth(1)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len()),
    );
    let chunk = rest[..split_at].trim_end();
    let next = rest[split_at..].trim_start();
    if chunk.is_empty() {
        (&rest[..hard_end], &rest[hard_end..])
    } else {
        (chunk, next)
    }
}

fn trailing_overlap_slice(text: &str, target_chars: usize) -> (usize, &str) {
    let total_chars = text.chars().count();
    if total_chars <= target_chars {
        return (0, text);
    }
    let skip_chars = total_chars - target_chars;
    let raw_start = text
        .char_indices()
        .nth(skip_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(0);

    let tail = &text[raw_start..];
    let clean_start = if raw_start > 0
        && !text[..raw_start]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        if let Some(ws_pos) = tail.find(char::is_whitespace) {
            let after_ws = &tail[ws_pos..];
            let trimmed_offset = after_ws.len() - after_ws.trim_start().len();
            let candidate = raw_start + ws_pos + trimmed_offset;
            if candidate < text.len() {
                candidate
            } else {
                raw_start
            }
        } else {
            raw_start
        }
    } else {
        raw_start + (tail.len() - tail.trim_start().len())
    };

    let clean_start = clean_start.min(text.len());
    (clean_start, &text[clean_start..])
}

pub fn build_contextual_text(
    title: &str,
    tags: &[String],
    heading_path: &str,
    raw_text: &str,
) -> String {
    let mut header_parts: Vec<String> = Vec::new();

    let title_trimmed = title.trim();
    if !title_trimmed.is_empty() {
        header_parts.push(title_trimmed.to_string());
    }

    let hp_trimmed = heading_path.trim();
    if !hp_trimmed.is_empty() && hp_trimmed != "(root)" && hp_trimmed != title_trimmed {
        let relative_hp = if !title_trimmed.is_empty()
            && let Some(rest) = hp_trimmed.strip_prefix(title_trimmed)
            && let Some(sub) = rest.strip_prefix("::")
        {
            sub
        } else {
            hp_trimmed
        };
        if !relative_hp.is_empty() {
            header_parts.push(relative_hp.replace("::", " > "));
        }
    }

    let clean_tags: Vec<&str> = tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty() && *t != "none")
        .collect();
    if !clean_tags.is_empty() {
        header_parts.push(clean_tags.join(", "));
    }

    let header = header_parts.join(" | ");
    if header.is_empty() {
        raw_text.to_string()
    } else if raw_text.is_empty() {
        header
    } else {
        format!("{header}\n{raw_text}")
    }
}

fn make_chunk(
    title: &str,
    tags: &[String],
    heading_path: &str,
    start_line: usize,
    end_line: usize,
    raw_text: String,
) -> NoteChunk {
    let contextual_text = build_contextual_text(title, tags, heading_path, &raw_text);
    NoteChunk {
        heading_path: heading_path.to_string(),
        start_line,
        end_line,
        raw_text,
        contextual_text,
    }
}

fn split_lines_no_trailing_empty(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let trimmed = s.strip_suffix('\n').unwrap_or(s);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    if s == "\n" || s == "\r\n" {
        return vec![""];
    }
    trimmed
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

// ---------------------------------------------------------------------------
// Section & block resolution and line helpers
// ---------------------------------------------------------------------------

fn resolve_heading_target<'a>(
    headings: &'a [HeadingInfo],
    target: &str,
) -> VaultResult<&'a HeadingInfo> {
    let target_trimmed = target.trim();
    if target_trimmed.is_empty() {
        return Err(VaultError::validation("heading target must not be empty"));
    }
    let target_lower = target_trimmed.to_lowercase();

    let qp_matches: Vec<&HeadingInfo> = headings
        .iter()
        .filter(|h| h.qualified_path.to_lowercase() == target_lower)
        .collect();

    if qp_matches.len() == 1 {
        return Ok(qp_matches[0]);
    }
    if qp_matches.len() > 1 {
        let paths: Vec<&str> = qp_matches
            .iter()
            .map(|h| h.qualified_path.as_str())
            .collect();
        return Err(VaultError::ambiguous(format!(
            "ambiguous heading '{target_trimmed}'; matching qualified paths: {}",
            paths.join(", ")
        )));
    }

    let title_matches: Vec<&HeadingInfo> = headings
        .iter()
        .filter(|h| h.title.to_lowercase() == target_lower)
        .collect();

    match title_matches.len() {
        0 => Err(VaultError::not_found(format!(
            "heading '{target_trimmed}' not found"
        ))),
        1 => Ok(title_matches[0]),
        _ => {
            let paths: Vec<&str> = title_matches
                .iter()
                .map(|h| h.qualified_path.as_str())
                .collect();
            Err(VaultError::ambiguous(format!(
                "ambiguous heading '{target_trimmed}'; matching qualified paths: {}",
                paths.join(", ")
            )))
        }
    }
}

fn resolve_block_target<'a>(
    blocks: &'a [BlockRefInfo],
    target: &str,
) -> VaultResult<&'a BlockRefInfo> {
    let clean = target.trim().strip_prefix('^').unwrap_or(target.trim());
    if clean.is_empty() {
        return Err(VaultError::validation("block target must not be empty"));
    }

    let matches: Vec<&BlockRefInfo> = blocks.iter().filter(|b| b.id == clean).collect();
    match matches.len() {
        0 => Err(VaultError::not_found(format!(
            "block anchor '^{clean}' not found"
        ))),
        1 => Ok(matches[0]),
        _ => Err(VaultError::ambiguous(format!(
            "ambiguous block anchor '^{clean}' appears {} times",
            matches.len()
        ))),
    }
}

fn detect_line_ending(s: &str) -> &'static str {
    if s.contains("\r\n") { "\r\n" } else { "\n" }
}

fn split_lines_preserving_trailing(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let body = s.strip_suffix('\n').unwrap_or(s);
    let body = body.strip_suffix('\r').unwrap_or(body);
    if s == "\n" || s == "\r\n" {
        return vec![String::new()];
    }
    body.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

fn split_content_lines(content: &str) -> Vec<String> {
    if content.is_empty() {
        return Vec::new();
    }
    let trimmed = content.strip_suffix('\n').unwrap_or(content);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    trimmed
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

fn strip_trailing_anchor<'a>(line: &'a str, id: &str) -> &'a str {
    let trimmed = line.trim_end_matches([' ', '\t']);
    let suffix = format!("^{id}");
    trimmed
        .strip_suffix(&suffix)
        .map(|s| s.trim_end_matches([' ', '\t']))
        .unwrap_or(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn split_frontmatter_handles_bom_and_delimiters() {
        let raw = "\u{FEFF}---\ntitle: Hello\ntags: [rust]\n---\n# Heading\nBody\n";
        let (fm, body, body_line) = split_frontmatter(raw).unwrap();
        assert_eq!(fm, Some("title: Hello\ntags: [rust]\n"));
        assert_eq!(body, "# Heading\nBody\n");
        assert_eq!(body_line, 5);
    }

    #[test]
    fn split_frontmatter_rejects_dots_delimiter_and_non_line1() {
        let dots = "---\ntitle: A\n...\nBody";
        let (fm, body, line) = split_frontmatter(dots).unwrap();
        assert!(fm.is_none());
        assert_eq!(body, dots);
        assert_eq!(line, 1);

        let not_line1 = "\n---\ntitle: A\n---\nBody";
        let (fm2, _, line2) = split_frontmatter(not_line1).unwrap();
        assert!(fm2.is_none());
        assert_eq!(line2, 1);
    }

    #[test]
    fn split_frontmatter_rejects_oversized_block() {
        let big_val = "a".repeat(MAX_FRONTMATTER_BYTES + 10);
        let raw = format!("---\nkey: {big_val}\n---\nBody");
        let err = split_frontmatter(&raw).unwrap_err();
        assert_eq!(err.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn parse_frontmatter_rejects_yaml_anchors_and_deep_nesting_and_proto() {
        let anchor_bomb = "---\na: &x [1, 2]\nb: *x\n---\nBody";
        let err = parse_markdown_note("a.md", anchor_bomb).unwrap_err();
        assert_eq!(err.code, ErrorCode::LimitExceeded);

        let deep = format!("---\na: {}\n---\n", "[".repeat(40) + &"]".repeat(40));
        let err_deep = parse_markdown_note("a.md", &deep).unwrap_err();
        assert!(matches!(
            err_deep.code,
            ErrorCode::LimitExceeded | ErrorCode::ValidationError
        ));

        let proto = "---\n__proto__: bad\n---\nBody";
        let err_proto = parse_markdown_note("a.md", proto).unwrap_err();
        assert_eq!(err_proto.code, ErrorCode::ValidationError);
    }

    #[test]
    fn parse_frontmatter_first_wins_and_legacy_tags_aliases_and_links() {
        let raw = r##"---
title: Frontmatter Title
title: Duplicate Title
tag: "#Alpha, Beta/Sub"
aliases: "Legacy Alias"
related:
  - "[[Project Plan#Goals|Plan]]"
---
# Body Heading
"##;
        let note = parse_markdown_note("notes/test.md", raw).unwrap();
        assert_eq!(note.title, "Frontmatter Title");
        assert_eq!(note.frontmatter_tags, vec!["alpha", "beta/sub"]);
        assert_eq!(note.aliases, vec!["Legacy Alias"]);
        assert_eq!(note.links.len(), 1);
        assert_eq!(note.links[0].target, "Project Plan");
        assert_eq!(note.links[0].subpath.as_deref(), Some("Goals"));
        assert_eq!(note.links[0].alias.as_deref(), Some("Plan"));
        assert_eq!(note.links[0].source_field.as_deref(), Some("related"));
    }

    #[test]
    fn parse_body_skips_code_and_comments_and_extracts_all_elements() {
        let raw = r#"---
tags: [Rust]
---
# Main Title
Intro #Work #1984 #🚀/launch #bad/ #bad//sub

```rust
// #fake-tag [[FakeLink]] ^fake-block
// - [ ] fake task
```

Inline `#not-a-tag` and `[[not-a-link]]` and <!-- #comment-tag [[CommentLink]] --> #after-comment

## Details
| Link | Note |
| --- | --- |
| [[Table Note\|Shown]] | ![[img.png]] |

See [Local](docs/my%20note.md#sec-1 "Title") and [Ext](https://example.com#x) and [Angled](<spaced file.md>) ^blk-1

- [ ] First task
  - [x] Nested done
1. [ ] Ordered task

### Sub
Text under sub.
# Next Top
More text.
"#;

        let note = parse_markdown_note("folder/demo.md", raw).unwrap();
        assert_eq!(note.title, "Main Title");
        assert_eq!(note.frontmatter_tags, vec!["rust"]);
        assert_eq!(note.inline_tags, vec!["work", "🚀/launch", "after-comment"]);
        assert_eq!(
            note.tags,
            vec!["rust", "work", "🚀/launch", "after-comment"]
        );

        assert_eq!(note.headings.len(), 4);
        assert_eq!(note.headings[0].qualified_path, "Main Title");
        assert_eq!(note.headings[0].end_line, 26);
        assert_eq!(note.headings[1].qualified_path, "Main Title::Details");
        assert_eq!(note.headings[2].qualified_path, "Main Title::Details::Sub");
        assert_eq!(note.headings[2].end_line, 26);
        assert_eq!(note.headings[3].qualified_path, "Next Top");

        assert_eq!(note.blocks.len(), 1);
        assert_eq!(note.blocks[0].id, "blk-1");

        assert_eq!(note.tasks.len(), 3);
        assert!(!note.tasks[0].completed);
        assert_eq!(note.tasks[0].text, "First task");
        assert!(note.tasks[1].completed);
        assert_eq!(note.tasks[1].text, "Nested done");
        assert!(!note.tasks[2].completed);
        assert_eq!(note.tasks[2].text, "Ordered task");

        // Links: Table Note, img.png, docs/my note.md, spaced file.md (Ext skipped)
        assert_eq!(note.links.len(), 4);
        assert_eq!(note.links[0].target, "Table Note");
        assert_eq!(note.links[0].alias.as_deref(), Some("Shown"));
        assert!(!note.links[0].is_embed);
        assert_eq!(note.links[1].target, "img.png");
        assert!(note.links[1].is_embed);
        assert_eq!(note.links[2].target, "docs/my note.md");
        assert_eq!(note.links[2].subpath.as_deref(), Some("sec-1"));
        assert!(note.links[2].is_markdown_link);
        assert_eq!(note.links[3].target, "spaced file.md");
        assert!(note.links[3].is_markdown_link);

        assert!(!note.chunks.is_empty());
        assert!(
            note.chunks[0]
                .contextual_text
                .starts_with("Main Title | rust, work, 🚀/launch, after-comment\n")
        );
        assert!(!note.chunks[0].contextual_text.contains("Note: "));
        assert!(!note.chunks[0].contextual_text.contains("Path: "));
    }

    #[test]
    fn empty_note_still_produces_chunk() {
        let note = parse_markdown_note("empty_note.md", "").unwrap();
        assert_eq!(note.title, "empty_note");
        assert_eq!(note.chunks.len(), 1);
        assert_eq!(note.chunks[0].contextual_text, "empty_note");
    }

    #[test]
    fn oversized_section_chunks_keep_normal_code_blocks_and_split_oversized_blocks() {
        let para = "word ".repeat(150); // 750 chars
        let normal_code = format!("```rust\n{}\n```", "let x = 1;\n".repeat(80));
        let raw = format!("# Big\n{para}\n\n{para}\n\n{normal_code}\n\n{para}\n");
        let note = parse_markdown_note("big.md", &raw).unwrap();
        assert!(note.chunks.len() >= 3);
        let code_chunk = note
            .chunks
            .iter()
            .find(|c| c.raw_text.contains("```rust"))
            .expect("code chunk exists");
        assert!(code_chunk.raw_text.contains("```rust\n"));
        assert!(code_chunk.raw_text.ends_with("```"));
        for chunk in &note.chunks {
            assert!(
                chunk.raw_text.chars().count() <= MAX_CHUNK_CHARS,
                "chunk exceeded MAX_CHUNK_CHARS: {}",
                chunk.raw_text.chars().count()
            );
        }

        // Truly oversized code block (> MAX_CHUNK_CHARS) splits cleanly along line boundaries.
        let huge_code = format!("```rust\n{}\n```", "let x = 1;\n".repeat(250));
        let raw_huge = format!("# Huge\n{huge_code}\n");
        let huge_note = parse_markdown_note("huge.md", &raw_huge).unwrap();
        assert!(huge_note.chunks.len() >= 2);
        for chunk in &huge_note.chunks {
            assert!(chunk.raw_text.chars().count() <= MAX_CHUNK_CHARS);
            assert!(chunk.start_line <= chunk.end_line);
        }
    }

    #[test]
    fn mutate_frontmatter_normalizes_and_roundtrips() {
        let raw = "---\ntag: \"#Old, Keep\"\nalias: First\n---\nBody text\n";
        let mut set_map = serde_json::Map::new();
        set_map.insert("status".to_string(), serde_json::json!("active"));
        let updated = mutate_frontmatter(
            raw,
            &[
                FrontmatterPatch::Set(set_map),
                FrontmatterPatch::AddTags(vec!["#New".to_string(), "keep".to_string()]),
                FrontmatterPatch::RemoveTags(vec!["old".to_string()]),
                FrontmatterPatch::AddAliases(vec!["Second".to_string(), "First".to_string()]),
            ],
        )
        .unwrap();

        let parsed = parse_markdown_note("test.md", &updated).unwrap();
        assert_eq!(parsed.frontmatter_tags, vec!["keep", "new"]);
        assert_eq!(parsed.aliases, vec!["First", "Second"]);
        assert_eq!(
            parsed
                .frontmatter
                .as_ref()
                .and_then(|m| m.get("status"))
                .and_then(|v| v.as_str()),
            Some("active")
        );
        assert!(parsed.frontmatter.as_ref().unwrap().get("tag").is_none());
        assert!(parsed.frontmatter.as_ref().unwrap().get("alias").is_none());
        assert_eq!(parsed.body, "Body text\n");
    }

    #[test]
    fn patch_and_extract_section_heading_and_block() {
        let raw = "# A\n## Shared\nold a\n\n# B\n## Shared\nold b ^b-ref\n";
        let parsed = parse_markdown_note("p.md", raw).unwrap();

        let err = extract_section_text(&parsed, raw, "heading", "Shared").unwrap_err();
        assert_eq!(err.code, ErrorCode::AmbiguousTarget);

        let (s, e, text) = extract_section_text(&parsed, raw, "heading", "A::Shared").unwrap();
        assert_eq!((s, e), (2, 4));
        assert_eq!(text, "## Shared\nold a\n");

        let (bs, be, btext) = extract_section_text(&parsed, raw, "block", "^b-ref").unwrap();
        assert_eq!((bs, be), (7, 7));
        assert_eq!(btext, "old b ^b-ref");

        let err_nf = extract_section_text(&parsed, raw, "heading", "Missing").unwrap_err();
        assert_eq!(err_nf.code, ErrorCode::NotFound);

        let patched =
            patch_markdown_section(raw, "heading", "A::Shared", SectionOp::Append, "new a")
                .unwrap();
        assert!(patched.contains("## Shared\nold a\nnew a\n\n# B"));

        let prepended =
            patch_markdown_section(raw, "heading", "A::Shared", SectionOp::Prepend, "first a")
                .unwrap();
        assert!(prepended.contains("## Shared\nfirst a\nold a"));

        let replaced = patch_markdown_section(
            raw,
            "heading",
            "A::Shared",
            SectionOp::Replace,
            "replaced a",
        )
        .unwrap();
        assert!(replaced.contains("## Shared\nreplaced a\n\n# B"));

        let patched_block =
            patch_markdown_section(raw, "block", "b-ref", SectionOp::Replace, "replaced b")
                .unwrap();
        assert!(patched_block.contains("replaced b ^b-ref"));
    }

    #[test]
    fn fence_matching_and_crlf_and_percent_utf8_and_title_fallback() {
        let crlf = "---\r\n\r\n---\r\n## Sub First\r\n# Real Title\r\n";
        let (fm, body, body_line) = split_frontmatter(crlf).unwrap();
        assert_eq!(fm, Some("\r\n"));
        assert_eq!(body_line, 4);
        assert!(body.starts_with("## Sub First"));

        let note = parse_markdown_note("dir/fallback.md", crlf).unwrap();
        assert_eq!(note.title, "Real Title");
        assert!(note.frontmatter.is_some());

        let nested_fence = "~~~~md\n```rust\n#not-a-tag\n```\n[[NotALink]]\n~~~~\n\nSee [Café](Caf%C3%A9.md#menu) and #real-tag\n";
        let note2 = parse_markdown_note("dir/café.md", nested_fence).unwrap();
        assert_eq!(note2.title, "café");
        assert_eq!(note2.inline_tags, vec!["real-tag"]);
        assert_eq!(note2.links.len(), 1);
        assert_eq!(note2.links[0].target, "Café.md");
        assert_eq!(note2.links[0].subpath.as_deref(), Some("menu"));
    }

    #[test]
    fn mutate_frontmatter_creates_when_missing_and_deletes() {
        let raw = "# Note\nContent\n";
        let mut set_map = serde_json::Map::new();
        set_map.insert("title".to_string(), serde_json::json!("Created"));
        let created = mutate_frontmatter(raw, &[FrontmatterPatch::Set(set_map)]).unwrap();
        assert!(created.starts_with("---\ntitle: Created\n---\n# Note\nContent\n"));

        let deleted = mutate_frontmatter(
            &created,
            &[FrontmatterPatch::Delete(vec!["title".to_string()])],
        )
        .unwrap();
        assert_eq!(deleted, "---\n---\n# Note\nContent\n");
    }

    #[test]
    fn linear_time_adversarial_link_scanners() {
        use std::time::Instant;

        let inputs = [
            "[".repeat(1_000_000),
            "[[".repeat(500_000),
            format!("{}[[Target]]", "[[".repeat(500_000)),
            format!("{}]", "[ ".repeat(500_000)),
            "[a](".repeat(250_000),
            format!("{}[Valid](note.md)", "[a]([b](".repeat(125_000)),
        ];

        for (idx, line) in inputs.iter().enumerate() {
            let start = Instant::now();
            let mut wiki_links = Vec::new();
            let mut wiki_ranges = Vec::new();
            scan_wikilinks_in_slice(line, 0, 1, "", None, &mut wiki_links, &mut wiki_ranges);

            let mut md_links = Vec::new();
            let mut md_ranges = Vec::new();
            scan_markdown_links_in_line(
                line,
                0,
                1,
                &[],
                &wiki_ranges,
                &mut md_links,
                &mut md_ranges,
            );
            let elapsed = start.elapsed();
            assert!(
                elapsed.as_millis() < 50,
                "adversarial case {idx} took {:?} (>= 50ms)",
                elapsed
            );

            if idx == 2 {
                assert_eq!(wiki_links.len(), 1);
                assert_eq!(wiki_links[0].target, "Target");
            }
            if idx == 5 {
                assert_eq!(md_links.len(), 1);
                assert_eq!(md_links[0].target, "note.md");
            }
        }

        // Also check edge cases like `[[[bar]]` and `[[x![[bar]]` and `[a](([b](ok.md)`.
        let mut links = Vec::new();
        let mut ranges = Vec::new();
        scan_wikilinks_in_slice(
            "[[[bar]] and [[x![[baz]]",
            0,
            1,
            "",
            None,
            &mut links,
            &mut ranges,
        );
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].target, "bar");
        assert!(!links[0].is_embed);
        assert_eq!(links[1].target, "baz");
        assert!(links[1].is_embed);

        let mut md_links = Vec::new();
        let mut md_ranges = Vec::new();
        scan_markdown_links_in_line(
            "[a](([b](ok.md) and [outer [inner] [real](two.md)",
            0,
            1,
            &[],
            &[],
            &mut md_links,
            &mut md_ranges,
        );
        assert_eq!(md_links.len(), 2);
        assert_eq!(md_links[0].target, "ok.md");
        assert_eq!(md_links[1].target, "two.md");
    }

    #[test]
    fn patch_markdown_section_handles_atx_with_rules_and_setext_headings() {
        // `# H1\n===\n===` parses `# H1` (line 1) followed by Setext heading `===\n===` (lines 2..=3).
        // Previously `is_setext_underline` misclassified line 2 `===` as `# H1`'s underline and panicked in `Vec::splice`.
        let atx_eq = "# H1\n===\n===";
        let parsed_eq = parse_markdown_note("eq.md", atx_eq).unwrap();
        assert_eq!(parsed_eq.headings[0].start_line, 1);
        assert_eq!(parsed_eq.headings[0].heading_end_line, 1);
        assert_eq!(parsed_eq.headings[0].end_line, 1);
        let replaced_eq =
            patch_markdown_section(atx_eq, "heading", "H1", SectionOp::Replace, "Clean").unwrap();
        assert_eq!(replaced_eq, "# H1\nClean\n===\n===");

        // `# H1\n---\nBody` has a thematic break `---` in the body, not a setext underline.
        let atx_hr = "# H1\n---\nBody\n";
        let parsed_hr = parse_markdown_note("hr.md", atx_hr).unwrap();
        assert_eq!(parsed_hr.headings[0].heading_end_line, 1);
        let replaced_hr =
            patch_markdown_section(atx_hr, "heading", "H1", SectionOp::Replace, "Replaced\n")
                .unwrap();
        assert_eq!(replaced_hr, "# H1\nReplaced\n");

        // Actual Setext heading (including multi-line Setext) tracks exact closing line.
        let setext = "Title\nLine Two\n===\nOld body\n";
        let parsed_setext = parse_markdown_note("setext.md", setext).unwrap();
        assert_eq!(parsed_setext.headings[0].start_line, 1);
        assert_eq!(parsed_setext.headings[0].heading_end_line, 3);
        let prepended = patch_markdown_section(
            setext,
            "heading",
            "Title Line Two",
            SectionOp::Prepend,
            "First",
        )
        .unwrap();
        assert_eq!(prepended, "Title\nLine Two\n===\nFirst\nOld body\n");
    }

    #[test]
    fn chunking_splits_all_heading_levels_avoids_stubs_overlaps_prose_and_bounds_long_lines() {
        // 1. Levels 1..=6 split chunks and empty parent headings carry forward without 1-line stubs.
        let nested =
            "# H1\n## H2\nBody under H2.\n\n#### H4\nDeep content.\n\n###### H6\nLeaf content.\n";
        let note = parse_markdown_note("nested.md", nested).unwrap();
        assert_eq!(note.chunks.len(), 3);
        assert_eq!(note.chunks[0].heading_path, "H1::H2");
        assert!(
            note.chunks[0]
                .raw_text
                .contains("# H1\n## H2\nBody under H2.")
        );
        assert_eq!(note.chunks[1].heading_path, "H1::H2::H4");
        assert_eq!(note.chunks[2].heading_path, "H1::H2::H4::H6");

        // 2. Consecutive prose chunks within a section receive ~150-char trailing overlap regardless of paragraph length.
        let p1 = format!("{} alpha-end-marker.", "Sentence one words. ".repeat(35)); // ~720 chars (> 250)
        let p2 = format!("{} beta-end-marker.", "Sentence two words. ".repeat(35));
        let p3 = format!("{} gamma-end-marker.", "Sentence three words. ".repeat(35));
        let prose_doc = format!("# Section\n{p1}\n\n{p2}\n\n{p3}\n");
        let prose_note = parse_markdown_note("prose.md", &prose_doc).unwrap();
        assert!(prose_note.chunks.len() >= 3);
        assert!(
            prose_note.chunks[1].raw_text.contains("alpha-end-marker."),
            "chunk 1 should carry trailing overlap from chunk 0: {}",
            prose_note.chunks[1].raw_text
        );
        assert!(
            prose_note.chunks[2].raw_text.contains("beta-end-marker."),
            "chunk 2 should carry trailing overlap from chunk 1"
        );

        // 3. Single unwrapped long paragraph with multi-byte UTF-8 splits cleanly at <= MAX_CHUNK_CHARS.
        let long_unwrapped = format!("{} ", "Café résumé naïve words here.".repeat(120));
        let long_doc = format!("# Unwrapped\n{long_unwrapped}\n");
        let long_note = parse_markdown_note("long.md", &long_doc).unwrap();
        assert!(long_note.chunks.len() >= 3);
        assert_eq!(long_note.chunks[0].start_line, 1);
        assert_eq!(long_note.chunks[0].end_line, 2);
        assert!(long_note.chunks[0].raw_text.starts_with("# Unwrapped\n"));
        for (idx, c) in long_note.chunks.iter().enumerate() {
            assert!(c.raw_text.chars().count() <= MAX_CHUNK_CHARS);
            assert_eq!(c.heading_path, "Unwrapped");
            if idx > 0 {
                assert_eq!(c.start_line, 2);
            }
            assert_eq!(c.end_line, 2);
        }

        // 4. Oversized markdown table splits cleanly at <= MAX_CHUNK_CHARS.
        let mut table = String::from("# Table\n| Col A | Col B |\n| --- | --- |\n");
        for idx in 0..80 {
            table.push_str(&format!(
                "| row_{idx}_aaaaaaaaaa | val_{idx}_bbbbbbbbbb |\n"
            ));
        }
        let table_note = parse_markdown_note("table.md", &table).unwrap();
        assert!(table_note.chunks.len() >= 2);
        for c in &table_note.chunks {
            assert!(c.raw_text.chars().count() <= MAX_CHUNK_CHARS);
            assert!(c.start_line <= c.end_line);
        }
    }

    #[test]
    fn contextual_text_omits_sentinels_and_boilerplate() {
        let raw = "---\ntitle: Auth Guide\ntags: [security, jwt]\n---\nIntro text.\n\n## Token Flow\nDetails here.\n";
        let note = parse_markdown_note("auth/guide.md", raw).unwrap();
        assert_eq!(note.chunks.len(), 2);
        assert_eq!(
            note.chunks[0].contextual_text,
            "Auth Guide | security, jwt\nIntro text."
        );
        assert_eq!(
            note.chunks[1].contextual_text,
            "Auth Guide | Token Flow | security, jwt\n## Token Flow\nDetails here."
        );
    }
}
