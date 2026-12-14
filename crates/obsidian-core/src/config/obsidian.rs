//! Obsidian vault configuration (`.obsidian/app.json`, `.obsidian/daily-notes.json`),
//! ignore filter compilation, Moment.js date formatting, and daily note path resolution.

use crate::error::{VaultError, VaultResult};
use jiff::Span;
use jiff::civil::{Date, DateTime};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Deserializer, Serialize};
use unicode_normalization::UnicodeNormalization;

const DEFAULT_DAILY_FORMAT: &str = "YYYY-MM-DD";
const MAX_IGNORE_PATTERNS: usize = 512;
const MAX_IGNORE_PATTERN_BYTES: usize = 512;
const IGNORE_REGEX_SIZE_LIMIT: usize = 256 * 1024;
const IGNORE_REGEX_DFA_SIZE_LIMIT: usize = 256 * 1024;

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const MONTH_SHORT_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

// Indexed by `Weekday::to_sunday_zero_offset()` (0 = Sunday .. 6 = Saturday).
const WEEKDAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const WEEKDAY_SHORT_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const WEEKDAY_MIN_NAMES: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

/// Where Obsidian creates newly created notes by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NewFileLocation {
    #[default]
    Root,
    Current,
    Folder,
}

/// Link style Obsidian generates when inserting internal links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NewLinkFormat {
    #[default]
    Shortest,
    Relative,
    Absolute,
}

/// How Obsidian deletes files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrashOption {
    #[default]
    System,
    Local,
    None,
}

/// Parsed `.obsidian/app.json` settings relevant to MCP operations.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ObsidianAppConfig {
    #[serde(deserialize_with = "null_to_default")]
    pub new_file_location: NewFileLocation,
    #[serde(deserialize_with = "null_to_default")]
    pub new_file_folder_path: String,
    #[serde(deserialize_with = "null_to_default")]
    pub attachment_folder_path: String,
    #[serde(deserialize_with = "null_to_default")]
    pub new_link_format: NewLinkFormat,
    #[serde(deserialize_with = "null_to_default")]
    pub use_markdown_links: bool,
    #[serde(deserialize_with = "null_to_default")]
    pub trash_option: TrashOption,
    #[serde(deserialize_with = "null_to_default")]
    pub user_ignore_filters: Vec<String>,
}

/// Parsed `.obsidian/daily-notes.json` settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DailyNotesConfig {
    #[serde(deserialize_with = "null_to_default")]
    pub folder: String,
    #[serde(deserialize_with = "deserialize_daily_format")]
    pub format: String,
    #[serde(deserialize_with = "null_to_default")]
    pub template: String,
    #[serde(deserialize_with = "null_to_default")]
    pub autorun: bool,
}

impl Default for DailyNotesConfig {
    fn default() -> Self {
        Self {
            folder: String::new(),
            format: DEFAULT_DAILY_FORMAT.to_string(),
            template: String::new(),
            autorun: false,
        }
    }
}

/// Combined Obsidian configuration and compiled ignore patterns for a vault.
#[derive(Debug, Clone, Default)]
pub struct ObsidianConfig {
    pub app: ObsidianAppConfig,
    pub daily_notes: DailyNotesConfig,
    pub compiled_user_ignores: Vec<Regex>,
    pub compiled_mcp_ignores: Vec<Regex>,
}

impl ObsidianConfig {
    /// Parses `.obsidian/app.json` and `.obsidian/daily-notes.json` from optional raw JSON strings
    /// and compiles `userIgnoreFilters` into linear-time Rust [`Regex`] patterns.
    pub fn from_json_strings(
        app_json: Option<&str>,
        daily_json: Option<&str>,
    ) -> VaultResult<Self> {
        let app = match app_json.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => serde_json::from_str::<ObsidianAppConfig>(raw).map_err(|err| {
                VaultError::validation(format!("Invalid .obsidian/app.json: {err}"))
            })?,
            None => ObsidianAppConfig::default(),
        };

        let daily_notes = match daily_json.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => serde_json::from_str::<DailyNotesConfig>(raw).map_err(|err| {
                VaultError::validation(format!("Invalid .obsidian/daily-notes.json: {err}"))
            })?,
            None => DailyNotesConfig::default(),
        };

        let compiled_user_ignores = compile_obsidian_ignore_filters(&app.user_ignore_filters);

        Ok(Self {
            app,
            daily_notes,
            compiled_user_ignores,
            compiled_mcp_ignores: Vec::new(),
        })
    }

    /// Parses `.mcpignore` contents and attaches the compiled patterns to this configuration.
    pub fn with_mcpignore(mut self, raw: &str) -> Self {
        self.compiled_mcp_ignores = parse_mcpignore(raw);
        self
    }

    /// Loads `.obsidian/app.json`, `.obsidian/daily-notes.json`, and optional `.mcpignore`
    /// via a startup-only `VaultJail` handle and applies compiled ignore filters to the jail.
    pub fn load_from_jail(jail: &mut crate::security::VaultJail) -> VaultResult<Self> {
        let app_json = jail.read_obsidian_config_file("app.json")?;
        let daily_json = jail.read_obsidian_config_file("daily-notes.json")?;
        let mut cfg = Self::from_json_strings(app_json.as_deref(), daily_json.as_deref())?;
        if let Some(mcpignore) = jail.read_root_mcpignore()? {
            cfg = cfg.with_mcpignore(&mcpignore);
        }
        jail.set_ignore_filters(
            cfg.compiled_user_ignores.clone(),
            cfg.compiled_mcp_ignores.clone(),
        );
        Ok(cfg)
    }
}

fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::<T>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

fn deserialize_daily_format<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => Ok(DEFAULT_DAILY_FORMAT.to_string()),
    }
}

/// Compiles Obsidian `userIgnoreFilters` entries into linear-time Rust [`Regex`] patterns.
///
/// NFC-normalizes entries, supports JS-style `/pattern/flags` regex literals (stripping outer
/// delimiters and trailing flags), enforces per-pattern byte and total pattern caps, and builds
/// case-insensitive bounded DFAs. Empty, oversized, or invalid entries are skipped with a warning
/// on `stderr` rather than aborting vault initialization.
pub fn compile_obsidian_ignore_filters(filters: &[String]) -> Vec<Regex> {
    let mut compiled = Vec::new();
    for raw in filters {
        if compiled.len() >= MAX_IGNORE_PATTERNS {
            eprintln!(
                "Reached maximum of {MAX_IGNORE_PATTERNS} Obsidian userIgnoreFilters patterns; ignoring remaining entries"
            );
            break;
        }

        let raw_nfc: String = raw.nfc().collect();
        let (pattern, multi_line, dot_matches_new_line) = parse_js_regex_literal(&raw_nfc);

        if pattern.is_empty() {
            continue;
        }
        if pattern.len() > MAX_IGNORE_PATTERN_BYTES {
            eprintln!(
                "Ignoring oversized Obsidian userIgnoreFilters pattern ({} bytes > {MAX_IGNORE_PATTERN_BYTES})",
                pattern.len()
            );
            continue;
        }

        match compile_ignore_regex(pattern, multi_line, dot_matches_new_line) {
            Ok(re) => compiled.push(re),
            Err(err) => {
                eprintln!("Ignoring invalid Obsidian userIgnoreFilters pattern {raw:?}: {err}");
            }
        }
    }
    compiled
}

fn parse_js_regex_literal(raw_nfc: &str) -> (&str, bool, bool) {
    if let Some(rest) = raw_nfc.strip_prefix('/')
        && let Some((body, flags)) = rest.rsplit_once('/')
        && flags
            .bytes()
            .all(|b| matches!(b, b'd' | b'g' | b'i' | b'm' | b's' | b'u' | b'v' | b'y'))
    {
        return (body, flags.contains('m'), flags.contains('s'));
    }
    (raw_nfc, false, false)
}

fn compile_ignore_regex(
    pattern: &str,
    multi_line: bool,
    dot_matches_new_line: bool,
) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .multi_line(multi_line)
        .dot_matches_new_line(dot_matches_new_line)
        .size_limit(IGNORE_REGEX_SIZE_LIMIT)
        .dfa_size_limit(IGNORE_REGEX_DFA_SIZE_LIMIT)
        .build()
}

/// Parses `.mcpignore` rules into compiled [`Regex`] patterns matched against vault-relative
/// forward-slash paths.
///
/// Blank lines and `#` comments are ignored. Simple glob/path patterns such as `dir/`, `*.tmp`,
/// and `foo/bar.md` are NFC-normalized, bounded, and translated into anchored case-insensitive
/// regexes.
pub fn parse_mcpignore(raw: &str) -> Vec<Regex> {
    let mut compiled = Vec::new();
    for line in raw.lines() {
        if compiled.len() >= MAX_IGNORE_PATTERNS {
            eprintln!(
                "Reached maximum of {MAX_IGNORE_PATTERNS} .mcpignore patterns; ignoring remaining entries"
            );
            break;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let trimmed_nfc: String = trimmed.nfc().collect();
        if trimmed_nfc.len() > MAX_IGNORE_PATTERN_BYTES {
            eprintln!(
                "Ignoring oversized .mcpignore pattern ({} bytes > {MAX_IGNORE_PATTERN_BYTES})",
                trimmed_nfc.len()
            );
            continue;
        }

        if let Some(regex_src) = glob_line_to_regex(&trimmed_nfc) {
            match compile_ignore_regex(&regex_src, false, false) {
                Ok(re) => compiled.push(re),
                Err(err) => {
                    eprintln!("Ignoring invalid .mcpignore pattern {trimmed:?}: {err}");
                }
            }
        }
    }
    compiled
}

fn glob_line_to_regex(pattern: &str) -> Option<String> {
    let is_dir = pattern.ends_with('/');
    let mut body = pattern.strip_suffix('/').unwrap_or(pattern);
    let anchored_root = body.starts_with('/');
    body = body.strip_prefix('/').unwrap_or(body);

    if body.is_empty() {
        return None;
    }

    let has_slash = body.contains('/');
    let mut out = String::new();
    if anchored_root || has_slash {
        out.push('^');
    } else {
        out.push_str("(?:^|/)");
    }

    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                if i + 2 < bytes.len() && bytes[i + 2] == b'/' {
                    out.push_str("(?:.*/)?");
                    i += 3;
                } else {
                    out.push_str(".*");
                    i += 2;
                }
            } else {
                out.push_str("[^/]*");
                i += 1;
            }
        } else if bytes[i] == b'?' {
            out.push_str("[^/]");
            i += 1;
        } else {
            let ch = body[i..].chars().next()?;
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            out.push_str(&regex::escape(s));
            i += ch.len_utf8();
        }
    }

    if is_dir {
        out.push_str("(?:/.*|$)");
    } else {
        out.push('$');
    }

    Some(out)
}

/// Formats a [`jiff::civil::DateTime`] using Obsidian/Moment.js format tokens.
///
/// Escaped `[literal]` segments are emitted verbatim before token matching, and tokens are
/// matched longest-first. Supports `YYYY`, `YY`, `GGGG`, `gggg`, `MMMM`, `MMM`, `MM`, `M`,
/// `DDDD`, `DDD`, `DD`, `D`, `Do`, `dddd`, `ddd`, `dd`, `d`, `E`, `Q`, `WW`, `W`, `ww`, `w`,
/// `HH`, `H`, `hh`, `h`, `mm`, `m`, `ss`, `s`, `A`, `a`.
pub fn format_moment_date(format: &str, dt: DateTime) -> String {
    let mut out = String::with_capacity(format.len() + 16);
    let mut rest = format;

    while !rest.is_empty() {
        if let Some(after_open) = rest.strip_prefix('[') {
            if let Some(close_idx) = after_open.find(']') {
                out.push_str(&after_open[..close_idx]);
                rest = &after_open[close_idx + 1..];
                continue;
            }
            out.push('[');
            rest = after_open;
            continue;
        }

        if let Some((token_len, rendered)) = match_longest_moment_token(rest, dt) {
            out.push_str(&rendered);
            rest = &rest[token_len..];
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }

    out
}

fn match_longest_moment_token(s: &str, dt: DateTime) -> Option<(usize, String)> {
    let date = dt.date();
    let iso = date.iso_week_date();
    let sunday_idx = date.weekday().to_sunday_zero_offset() as usize;
    let month_idx = (date.month() - 1) as usize;
    let hour24 = dt.hour();
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };

    // Ordered strictly longest-first so e.g. YYYY precedes YY, DDDD precedes DDD/DD/Do/D.
    let (len, val) = if s.starts_with("YYYY") {
        (4, format_year_4(date.year()))
    } else if s.starts_with("GGGG") {
        (4, format_year_4(iso.year()))
    } else if s.starts_with("gggg") {
        let (locale_year, _) = locale_week_year_and_number(date);
        (4, format_year_4(locale_year))
    } else if s.starts_with("MMMM") {
        (4, MONTH_NAMES[month_idx].to_string())
    } else if s.starts_with("DDDD") {
        (4, format!("{:03}", date.day_of_year()))
    } else if s.starts_with("dddd") {
        (4, WEEKDAY_NAMES[sunday_idx].to_string())
    } else if s.starts_with("MMM") {
        (3, MONTH_SHORT_NAMES[month_idx].to_string())
    } else if s.starts_with("DDD") {
        (3, date.day_of_year().to_string())
    } else if s.starts_with("ddd") {
        (3, WEEKDAY_SHORT_NAMES[sunday_idx].to_string())
    } else if s.starts_with("YY") {
        (2, format!("{:02}", date.year().rem_euclid(100)))
    } else if s.starts_with("MM") {
        (2, format!("{:02}", date.month()))
    } else if s.starts_with("DD") {
        (2, format!("{:02}", date.day()))
    } else if s.starts_with("Do") {
        (2, format_ordinal(date.day()))
    } else if s.starts_with("dd") {
        (2, WEEKDAY_MIN_NAMES[sunday_idx].to_string())
    } else if s.starts_with("WW") {
        (2, format!("{:02}", iso.week()))
    } else if s.starts_with("ww") {
        let (_, week) = locale_week_year_and_number(date);
        (2, format!("{week:02}"))
    } else if s.starts_with("HH") {
        (2, format!("{hour24:02}"))
    } else if s.starts_with("hh") {
        (2, format!("{hour12:02}"))
    } else if s.starts_with("mm") {
        (2, format!("{:02}", dt.minute()))
    } else if s.starts_with("ss") {
        (2, format!("{:02}", dt.second()))
    } else if s.starts_with('M') {
        (1, date.month().to_string())
    } else if s.starts_with('D') {
        (1, date.day().to_string())
    } else if s.starts_with('d') {
        (1, date.weekday().to_sunday_zero_offset().to_string())
    } else if s.starts_with('E') {
        (1, date.weekday().to_monday_one_offset().to_string())
    } else if s.starts_with('Q') {
        (1, (((date.month() - 1) / 3) + 1).to_string())
    } else if s.starts_with('W') {
        (1, iso.week().to_string())
    } else if s.starts_with('w') {
        let (_, week) = locale_week_year_and_number(date);
        (1, week.to_string())
    } else if s.starts_with('H') {
        (1, hour24.to_string())
    } else if s.starts_with('h') {
        (1, hour12.to_string())
    } else if s.starts_with('m') {
        (1, dt.minute().to_string())
    } else if s.starts_with('s') {
        (1, dt.second().to_string())
    } else if s.starts_with('A') {
        (1, if hour24 < 12 { "AM" } else { "PM" }.to_string())
    } else if s.starts_with('a') {
        (1, if hour24 < 12 { "am" } else { "pm" }.to_string())
    } else {
        return None;
    };

    Some((len, val))
}

fn format_year_4(year: i16) -> String {
    if year < 0 {
        format!("-{:04}", year.unsigned_abs())
    } else {
        format!("{year:04}")
    }
}

fn format_ordinal(day: i8) -> String {
    let suffix = match day {
        11..=13 => "th",
        _ => match day % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        },
    };
    format!("{day}{suffix}")
}

/// Computes `(week_year, week_number)` using Moment.js default `en` locale rules
/// (week starts on Sunday, and Week 1 of a year is the week containing Jan 1).
fn locale_week_year_and_number(date: Date) -> (i16, i64) {
    let year = date.year();
    let next_week1_start = locale_week1_start(year + 1);
    if let Some(start) = next_week1_start
        && date >= start
    {
        return (year + 1, 1);
    }

    let this_week1_start = locale_week1_start(year).unwrap_or(date);
    let days = this_week1_start
        .until(date)
        .map(|s| i64::from(s.get_days()))
        .unwrap_or(0);
    (year, days / 7 + 1)
}

fn locale_week1_start(year: i16) -> Option<Date> {
    let jan1 = Date::new(year, 1, 1).ok()?;
    let offset = i64::from(jan1.weekday().to_sunday_zero_offset());
    let span = Span::new().try_days(-offset).ok()?;
    jan1.checked_add(span).ok()
}

/// Resolves a daily note vault-relative `.md` path for a given date specification.
///
/// Supported `date_spec` values:
/// - `None` or `Some("today")` -> `today`
/// - `Some("yesterday")` -> `today.yesterday()`
/// - `Some("tomorrow")` -> `today.tomorrow()`
/// - `Some("+Nd")` / `Some("-Nd")` -> signed day offset via `jiff::Span`
/// - `Some("YYYY-MM-DD")` -> explicit calendar date
pub fn resolve_daily_note_path(
    cfg: &DailyNotesConfig,
    date_spec: Option<&str>,
    today: Date,
) -> VaultResult<String> {
    let target_date = parse_daily_date_spec(date_spec, today)?;
    let fmt = if cfg.format.trim().is_empty() {
        DEFAULT_DAILY_FORMAT
    } else {
        cfg.format.as_str()
    };

    let formatted = format_moment_date(fmt, target_date.at(0, 0, 0, 0));
    let stem = formatted.trim_start_matches('/');
    if stem.is_empty() {
        return Err(VaultError::validation(
            "Daily notes format produced an empty filename",
        ));
    }

    let folder = cfg.folder.trim().trim_matches('/');
    let rel = if folder.is_empty() {
        format!("{stem}.md")
    } else {
        format!("{folder}/{stem}.md")
    };

    Ok(rel)
}

fn parse_daily_date_spec(date_spec: Option<&str>, today: Date) -> VaultResult<Date> {
    let Some(raw) = date_spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(today);
    };

    if raw.eq_ignore_ascii_case("today") {
        return Ok(today);
    }
    if raw.eq_ignore_ascii_case("yesterday") {
        return today
            .yesterday()
            .map_err(|err| VaultError::validation(format!("Date out of range: {err}")));
    }
    if raw.eq_ignore_ascii_case("tomorrow") {
        return today
            .tomorrow()
            .map_err(|err| VaultError::validation(format!("Date out of range: {err}")));
    }

    if (raw.starts_with('+') || raw.starts_with('-'))
        && let Some(num_str) = raw.strip_suffix('d')
    {
        let days: i64 = num_str.parse().map_err(|err| {
            VaultError::validation(format!("Invalid relative day offset {raw:?}: {err}"))
        })?;
        let span = Span::new().try_days(days).map_err(|err| {
            VaultError::validation(format!("Relative day offset {raw:?} out of range: {err}"))
        })?;
        return today.checked_add(span).map_err(|err| {
            VaultError::validation(format!("Relative date {raw:?} out of range: {err}"))
        });
    }

    if raw.len() == 10
        && raw.as_bytes().get(4) == Some(&b'-')
        && raw.as_bytes().get(7) == Some(&b'-')
    {
        return raw.parse::<Date>().map_err(|err| {
            VaultError::validation(format!("Invalid YYYY-MM-DD date {raw:?}: {err}"))
        });
    }

    Err(VaultError::validation(format!(
        "Unsupported daily note date spec {raw:?}; expected today, yesterday, tomorrow, +Nd/-Nd, or YYYY-MM-DD"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_app_and_daily_json_with_defaults_and_nulls() {
        let app_json = r#"{
            "newFileLocation": "folder",
            "newFileFolderPath": "Inbox",
            "attachmentFolderPath": null,
            "newLinkFormat": "relative",
            "useMarkdownLinks": true,
            "trashOption": "local",
            "userIgnoreFilters": ["Archive/", "/^secret\\/.*\\.md$/", "[invalid"]
        }"#;
        let daily_json = r#"{
            "folder": "/Journal/",
            "format": "",
            "template": "Templates/Daily",
            "autorun": true
        }"#;

        let cfg = ObsidianConfig::from_json_strings(Some(app_json), Some(daily_json))
            .expect("valid config");
        assert_eq!(cfg.app.new_file_location, NewFileLocation::Folder);
        assert_eq!(cfg.app.new_file_folder_path, "Inbox");
        assert_eq!(cfg.app.attachment_folder_path, "");
        assert_eq!(cfg.app.new_link_format, NewLinkFormat::Relative);
        assert!(cfg.app.use_markdown_links);
        assert_eq!(cfg.app.trash_option, TrashOption::Local);
        assert_eq!(cfg.compiled_user_ignores.len(), 2);
        assert!(cfg.compiled_user_ignores[0].is_match("Archive/note.md"));
        assert!(cfg.compiled_user_ignores[1].is_match("secret/key.md"));

        assert_eq!(cfg.daily_notes.folder, "/Journal/");
        assert_eq!(cfg.daily_notes.format, "YYYY-MM-DD");
        assert_eq!(cfg.daily_notes.template, "Templates/Daily");
        assert!(cfg.daily_notes.autorun);
    }

    #[test]
    fn from_json_strings_handles_missing_and_invalid_inputs() {
        let cfg = ObsidianConfig::from_json_strings(None, None).expect("defaults");
        assert_eq!(cfg.app, ObsidianAppConfig::default());
        assert_eq!(cfg.daily_notes, DailyNotesConfig::default());

        let err = ObsidianConfig::from_json_strings(Some("{broken"), None).expect_err("bad json");
        assert_eq!(err.code, crate::error::ErrorCode::ValidationError);
    }

    #[test]
    fn parse_mcpignore_handles_globs_comments_and_dirs() {
        let raw = r#"
            # Comment line
            
            dir/
            *.tmp
            foo/bar.md
        "#;
        let patterns = parse_mcpignore(raw);
        assert_eq!(patterns.len(), 3);

        // dir/
        assert!(patterns[0].is_match("dir/note.md"));
        assert!(patterns[0].is_match("sub/dir/note.md"));
        assert!(!patterns[0].is_match("dir2/note.md"));

        // *.tmp
        assert!(patterns[1].is_match("scratch.tmp"));
        assert!(patterns[1].is_match("sub/scratch.tmp"));
        assert!(!patterns[1].is_match("scratch.tmp.bak"));

        // foo/bar.md
        assert!(patterns[2].is_match("foo/bar.md"));
        assert!(!patterns[2].is_match("sub/foo/bar.md"));
        assert!(!patterns[2].is_match("foo/bar.md.bak"));
    }

    #[test]
    fn moment_formatter_handles_literals_and_all_tokens() {
        // 2026-01-01 is Thursday:
        // ISO week: 2026-W01 (GGGG=2026, WW=01, W=1, E=4)
        // Locale week (Sunday start, week 1 contains Jan 1): 2026-w01, d=4
        // Day of year: 001 / 1, Quarter: 1, Do: 1st
        let dt = Date::new(2026, 1, 1).unwrap().at(15, 4, 9, 0);
        assert_eq!(
            format_moment_date("[Year] YYYY-YY MMMM MMM MM M DD D Do", dt),
            "Year 2026-26 January Jan 01 1 01 1 1st"
        );
        assert_eq!(
            format_moment_date("dddd ddd dd d E Q DDDD DDD", dt),
            "Thursday Thu Th 4 4 1 001 1"
        );
        assert_eq!(
            format_moment_date("GGGG-WW-W gggg-ww-w HH:H hh:h mm:m ss:s A a", dt),
            "2026-01-1 2026-01-1 15:15 03:3 04:4 09:9 PM pm"
        );
        assert_eq!(
            format_moment_date("[YYYY] [] [unclosed", dt),
            "YYYY  [unclo9e4"
        );
    }

    #[test]
    fn moment_formatter_ordinals_and_iso_year_boundary() {
        // 2023-01-01 is Sunday: ISO week year is 2022, ISO week 52; locale week year is 2023, week 1.
        let dt = Date::new(2023, 1, 1).unwrap().at(0, 5, 0, 0);
        assert_eq!(
            format_moment_date("GGGG-WW gggg-ww HH hh A a", dt),
            "2022-52 2023-01 00 12 AM am"
        );

        let d11 = Date::new(2026, 3, 11).unwrap().at(0, 0, 0, 0);
        let d12 = Date::new(2026, 3, 12).unwrap().at(0, 0, 0, 0);
        let d13 = Date::new(2026, 3, 13).unwrap().at(0, 0, 0, 0);
        let d22 = Date::new(2026, 3, 22).unwrap().at(0, 0, 0, 0);
        let d23 = Date::new(2026, 3, 23).unwrap().at(0, 0, 0, 0);
        assert_eq!(format_moment_date("Do", d11), "11th");
        assert_eq!(format_moment_date("Do", d12), "12th");
        assert_eq!(format_moment_date("Do", d13), "13th");
        assert_eq!(format_moment_date("Do", d22), "22nd");
        assert_eq!(format_moment_date("Do", d23), "23rd");
    }

    #[test]
    fn resolve_daily_note_path_supports_all_date_specs() {
        let cfg = DailyNotesConfig {
            folder: "/Daily/".to_string(),
            format: "YYYY/MM/YYYY-MM-DD".to_string(),
            template: String::new(),
            autorun: false,
        };
        let today = Date::new(2026, 3, 15).unwrap();

        assert_eq!(
            resolve_daily_note_path(&cfg, None, today).unwrap(),
            "Daily/2026/03/2026-03-15.md"
        );
        assert_eq!(
            resolve_daily_note_path(&cfg, Some("today"), today).unwrap(),
            "Daily/2026/03/2026-03-15.md"
        );
        assert_eq!(
            resolve_daily_note_path(&cfg, Some("yesterday"), today).unwrap(),
            "Daily/2026/03/2026-03-14.md"
        );
        assert_eq!(
            resolve_daily_note_path(&cfg, Some("tomorrow"), today).unwrap(),
            "Daily/2026/03/2026-03-16.md"
        );
        assert_eq!(
            resolve_daily_note_path(&cfg, Some("-7d"), today).unwrap(),
            "Daily/2026/03/2026-03-08.md"
        );
        assert_eq!(
            resolve_daily_note_path(&cfg, Some("+20d"), today).unwrap(),
            "Daily/2026/04/2026-04-04.md"
        );
        assert_eq!(
            resolve_daily_note_path(&cfg, Some("2025-12-31"), today).unwrap(),
            "Daily/2025/12/2025-12-31.md"
        );
        assert!(resolve_daily_note_path(&cfg, Some("next-friday"), today).is_err());
    }

    #[test]
    fn resolve_daily_note_path_defaults_empty_format_and_root_folder() {
        let cfg = DailyNotesConfig {
            folder: String::new(),
            format: String::new(),
            template: String::new(),
            autorun: false,
        };
        let today = Date::new(2026, 3, 15).unwrap();
        assert_eq!(
            resolve_daily_note_path(&cfg, None, today).unwrap(),
            "2026-03-15.md"
        );
    }

    #[test]
    fn compile_obsidian_ignore_filters_normalizes_nfc_parses_flags_and_enforces_caps() {
        let nfd_pattern = "Cafe\u{0301}/".to_string();
        let js_flag_pattern = "/private/i".to_string();
        let oversized = "a".repeat(MAX_IGNORE_PATTERN_BYTES + 1);
        let filters = vec![nfd_pattern, js_flag_pattern, oversized];

        let compiled = compile_obsidian_ignore_filters(&filters);
        assert_eq!(compiled.len(), 2);
        assert!(compiled[0].is_match("Café/note.md"));
        assert!(
            compiled[0].is_match("cafe\u{0301}/note.md") || compiled[0].is_match("CAFÉ/note.md")
        );
        assert_eq!(compiled[1].as_str(), "private");
        assert!(compiled[1].is_match("Private/secret.md"));
        assert!(compiled[1].is_match("PRIVATE/secret.md"));

        let many: Vec<String> = (0..600).map(|i| format!("dir_{i}/")).collect();
        let capped = compile_obsidian_ignore_filters(&many);
        assert_eq!(capped.len(), MAX_IGNORE_PATTERNS);

        let mcp_many: String = (0..600).map(|i| format!("item_{i}/\n")).collect();
        let mcp_capped = parse_mcpignore(&mcp_many);
        assert_eq!(mcp_capped.len(), MAX_IGNORE_PATTERNS);
    }
}
