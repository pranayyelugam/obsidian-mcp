//! Obsidian Bases (`.base`) YAML parser and local view query evaluator.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};

const BASE_MAX_INPUT_BYTES: usize = 512 * 1024;

/// Top-level Obsidian `.base` YAML document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObsidianBase {
    #[serde(default)]
    pub filters: Option<BaseFilter>,
    #[serde(default)]
    pub formulas: BTreeMap<String, String>,
    #[serde(default)]
    pub properties: BTreeMap<String, BasePropertyMeta>,
    #[serde(default)]
    pub views: Vec<BaseView>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Property display metadata inside a `.base` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasePropertyMeta {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// A single view definition inside a `.base` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BaseView {
    #[serde(default, rename = "type")]
    pub view_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub filters: Option<BaseFilter>,
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub sort: Vec<BaseSortSpec>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Sort direction for a `.base` view sort rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BaseSortDirection {
    #[serde(alias = "asc", alias = "Asc")]
    #[default]
    ASC,
    #[serde(alias = "desc", alias = "Desc")]
    DESC,
}

/// A sort specification on a property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseSortSpec {
    pub property: String,
    #[serde(default)]
    pub direction: BaseSortDirection,
}

/// Target of a `not:` filter node (either a single filter or a list of filters).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BaseNotTarget {
    Single(Box<BaseFilter>),
    List(Vec<BaseFilter>),
}

/// Recursive boolean filter tree in Obsidian `.base` files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BaseFilter {
    Expr(String),
    And { and: Vec<BaseFilter> },
    Or { or: Vec<BaseFilter> },
    Not { not: BaseNotTarget },
}

/// Lightweight note record evaluated by `evaluate_base_view`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseNoteRecord {
    pub rel_path: String,
    pub name: String,
    pub basename: String,
    pub folder: String,
    pub ext: String,
    pub size: u64,
    pub mtime_ns: i128,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub backlinks: Vec<String>,
    pub frontmatter: serde_json::Map<String, serde_json::Value>,
}

/// Projected row returned by `evaluate_base_view`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseQueryRow {
    pub rel_path: String,
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Paginated query result for an evaluated `.base` view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseQueryResult {
    pub view_name: Option<String>,
    pub total_matches: usize,
    pub columns: Vec<String>,
    pub rows: Vec<BaseQueryRow>,
}

/// Parse an Obsidian `.base` YAML document using bounded `serde-saphyr` limits.
pub fn parse_base(raw: &str) -> VaultResult<ObsidianBase> {
    if raw.len() > BASE_MAX_INPUT_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "Base YAML exceeds maximum size of {BASE_MAX_INPUT_BYTES} bytes"
        )));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VaultError::validation("Base YAML is empty"));
    }

    let mut budget = serde_saphyr::Budget::default();
    budget.max_documents = 1;
    budget.max_anchors = 0;
    budget.max_aliases = 0;
    budget.max_depth = 32;
    budget.max_nodes = 20_000;

    let mut opts = serde_saphyr::Options::default();
    opts.budget = Some(budget);

    serde_saphyr::from_str_with_options(trimmed, opts)
        .map_err(|e| VaultError::validation(format!("Invalid .base YAML: {e}")))
}

/// Evaluate global and view-level filters, sorting, column projection, and pagination
/// for an `ObsidianBase` over a slice of `BaseNoteRecord`s.
pub fn evaluate_base_view(
    base: &ObsidianBase,
    view_name: Option<&str>,
    records: &[BaseNoteRecord],
    limit: usize,
    offset: usize,
) -> VaultResult<BaseQueryResult> {
    let view: Option<&BaseView> = match view_name {
        Some(target) => {
            let found = base
                .views
                .iter()
                .find(|v| v.name.as_deref() == Some(target))
                .ok_or_else(|| VaultError::not_found(format!("Base view '{target}' not found")))?;
            Some(found)
        }
        None => base.views.first(),
    };

    let mut matched: Vec<&BaseNoteRecord> = Vec::new();
    for rec in records {
        let global_ok = match &base.filters {
            Some(filter) => eval_filter(filter, rec)?,
            None => true,
        };
        if !global_ok {
            continue;
        }
        let view_ok = match view.and_then(|v| v.filters.as_ref()) {
            Some(filter) => eval_filter(filter, rec)?,
            None => true,
        };
        if view_ok {
            matched.push(rec);
        }
    }

    if let Some(v) = view
        && !v.sort.is_empty()
    {
        matched.sort_by(|a, b| compare_records(a, b, &v.sort));
    }

    let total_matches = matched.len();

    let columns = resolve_columns(base, view);

    let effective_limit = match view.and_then(|v| v.limit) {
        Some(view_limit) => limit.min(view_limit),
        None => limit,
    };

    let rows = matched
        .into_iter()
        .skip(offset)
        .take(effective_limit)
        .map(|rec| {
            let mut values = BTreeMap::new();
            for col in &columns {
                values.insert(col.clone(), resolve_property(rec, col));
            }
            BaseQueryRow {
                rel_path: rec.rel_path.clone(),
                values,
            }
        })
        .collect();

    Ok(BaseQueryResult {
        view_name: view.and_then(|v| v.name.clone()),
        total_matches,
        columns,
        rows,
    })
}

fn resolve_columns(base: &ObsidianBase, view: Option<&BaseView>) -> Vec<String> {
    if let Some(v) = view
        && !v.order.is_empty()
    {
        return v.order.clone();
    }

    let mut cols = vec!["file.name".to_string(), "file.folder".to_string()];
    let mut seen: BTreeSet<String> = cols.iter().cloned().collect();
    for prop in base.properties.keys() {
        if seen.insert(prop.clone()) {
            cols.push(prop.clone());
        }
    }
    cols
}

fn eval_filter(filter: &BaseFilter, rec: &BaseNoteRecord) -> VaultResult<bool> {
    match filter {
        BaseFilter::Expr(expr) => eval_expr_str(expr, rec),
        BaseFilter::And { and } => {
            for sub in and {
                if !eval_filter(sub, rec)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        BaseFilter::Or { or } => {
            for sub in or {
                if eval_filter(sub, rec)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        BaseFilter::Not { not } => match not {
            BaseNotTarget::Single(sub) => Ok(!eval_filter(sub, rec)?),
            BaseNotTarget::List(list) => {
                for sub in list {
                    if eval_filter(sub, rec)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        },
    }
}

fn eval_expr_str(expr: &str, rec: &BaseNoteRecord) -> VaultResult<bool> {
    let tokens = tokenize(expr)?;
    if tokens.is_empty() {
        return Err(VaultError::validation("Empty base filter expression"));
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        rec,
    };
    let val = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(VaultError::validation(format!(
            "Unexpected trailing token in base filter expression: '{expr}'"
        )));
    }
    Ok(is_truthy(&val))
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Number(f64),
    Bool(bool),
    Null,
    Dot,
    Comma,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Bang,
    AndAnd,
    OrOr,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
}

fn tokenize(input: &str) -> VaultResult<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }

        match ch {
            '.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '[' => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            ']' => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            '&' if i + 1 < chars.len() && chars[i + 1] == '&' => {
                tokens.push(Token::AndAnd);
                i += 2;
            }
            '|' if i + 1 < chars.len() && chars[i + 1] == '|' => {
                tokens.push(Token::OrOr);
                i += 2;
            }
            '=' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::EqEq);
                i += 2;
            }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::NotEq);
                i += 2;
            }
            '!' => {
                tokens.push(Token::Bang);
                i += 1;
            }
            '<' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Le);
                i += 2;
            }
            '<' => {
                tokens.push(Token::Lt);
                i += 1;
            }
            '>' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Ge);
                i += 2;
            }
            '>' => {
                tokens.push(Token::Gt);
                i += 1;
            }
            '"' | '\'' => {
                let quote = ch;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let c = chars[i];
                    if c == '\\' && i + 1 < chars.len() {
                        let next = chars[i + 1];
                        match next {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            other => s.push(other),
                        }
                        i += 2;
                    } else if c == quote {
                        closed = true;
                        i += 1;
                        break;
                    } else {
                        s.push(c);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(VaultError::validation(
                        "Unterminated string literal in base filter expression",
                    ));
                }
                tokens.push(Token::Str(s));
            }
            c if c.is_ascii_digit()
                || (c == '-' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()) =>
            {
                let start = i;
                if c == '-' {
                    i += 1;
                }
                let mut seen_dot = false;
                while i < chars.len() {
                    let nc = chars[i];
                    if nc.is_ascii_digit() {
                        i += 1;
                    } else if nc == '.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let raw_num: String = chars[start..i].iter().collect();
                let num: f64 = raw_num.parse().map_err(|_| {
                    VaultError::validation(format!("Invalid number literal: {raw_num}"))
                })?;
                tokens.push(Token::Number(num));
            }
            c if is_ident_start(c) => {
                let start = i;
                i += 1;
                while i < chars.len() && is_ident_continue(chars[i]) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                match word.as_str() {
                    "true" => tokens.push(Token::Bool(true)),
                    "false" => tokens.push(Token::Bool(false)),
                    "null" | "nil" => tokens.push(Token::Null),
                    _ => tokens.push(Token::Ident(word)),
                }
            }
            other => {
                return Err(VaultError::validation(format!(
                    "Unexpected character '{other}' in base filter expression"
                )));
            }
        }
    }

    Ok(tokens)
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '$'
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    rec: &'a BaseNoteRecord,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_or(&mut self) -> VaultResult<serde_json::Value> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.next();
            let right = self.parse_and()?;
            left = serde_json::Value::Bool(is_truthy(&left) || is_truthy(&right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> VaultResult<serde_json::Value> {
        let mut left = self.parse_unary()?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.next();
            let right = self.parse_unary()?;
            left = serde_json::Value::Bool(is_truthy(&left) && is_truthy(&right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> VaultResult<serde_json::Value> {
        if matches!(self.peek(), Some(Token::Bang)) {
            self.next();
            let inner = self.parse_unary()?;
            return Ok(serde_json::Value::Bool(!is_truthy(&inner)));
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> VaultResult<serde_json::Value> {
        let left = self.parse_postfix()?;
        let op = match self.peek() {
            Some(
                op @ (Token::EqEq | Token::NotEq | Token::Lt | Token::Le | Token::Gt | Token::Ge),
            ) => op.clone(),
            _ => return Ok(left),
        };
        self.next();
        let right = self.parse_postfix()?;
        let result = eval_cmp_op(&op, &left, &right);
        Ok(serde_json::Value::Bool(result))
    }

    fn parse_postfix(&mut self) -> VaultResult<serde_json::Value> {
        // Handle parenthesized expressions, literals, or dotted identifier chains + method calls.
        let mut current = match self.peek() {
            Some(Token::LParen) => {
                self.next();
                let inner = self.parse_or()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::validation(
                        "Missing closing ')' in base filter expression",
                    ));
                }
                ExprVal::Value(inner)
            }
            Some(Token::Str(s)) => {
                let val = serde_json::Value::String(s.clone());
                self.next();
                ExprVal::Value(val)
            }
            Some(Token::Number(n)) => {
                let val = number_to_json(*n);
                self.next();
                ExprVal::Value(val)
            }
            Some(Token::Bool(b)) => {
                let val = serde_json::Value::Bool(*b);
                self.next();
                ExprVal::Value(val)
            }
            Some(Token::Null) => {
                self.next();
                ExprVal::Value(serde_json::Value::Null)
            }
            Some(Token::LBracket) => {
                self.next();
                let mut items = Vec::new();
                if !matches!(self.peek(), Some(Token::RBracket)) {
                    loop {
                        items.push(self.parse_or()?);
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                        } else {
                            break;
                        }
                    }
                }
                if !matches!(self.next(), Some(Token::RBracket)) {
                    return Err(VaultError::validation(
                        "Missing closing ']' in array literal",
                    ));
                }
                ExprVal::Value(serde_json::Value::Array(items))
            }
            Some(Token::Ident(name)) => {
                let path = vec![name.clone()];
                self.next();
                ExprVal::Path(path)
            }
            _ => {
                return Err(VaultError::validation(
                    "Unexpected token in base filter expression",
                ));
            }
        };

        while matches!(self.peek(), Some(Token::Dot)) {
            self.next();
            let member = match self.next() {
                Some(Token::Ident(ident)) => ident.clone(),
                _ => {
                    return Err(VaultError::validation(
                        "Expected property or method name after '.'",
                    ));
                }
            };

            if matches!(self.peek(), Some(Token::LParen)) {
                self.next();
                let mut args = Vec::new();
                if !matches!(self.peek(), Some(Token::RParen)) {
                    loop {
                        args.push(self.parse_or()?);
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                        } else {
                            break;
                        }
                    }
                }
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::validation(format!(
                        "Missing closing ')' for method '{member}'"
                    )));
                }
                let result = self.eval_method(&current, &member, &args)?;
                current = ExprVal::Value(result);
            } else {
                current = match current {
                    ExprVal::Path(mut segments) => {
                        segments.push(member);
                        ExprVal::Path(segments)
                    }
                    ExprVal::Value(val) => {
                        let next_val = match val {
                            serde_json::Value::Object(map) => {
                                map.get(&member).cloned().unwrap_or(serde_json::Value::Null)
                            }
                            _ => serde_json::Value::Null,
                        };
                        ExprVal::Value(next_val)
                    }
                };
            }
        }

        Ok(match current {
            ExprVal::Value(v) => v,
            ExprVal::Path(segments) => resolve_property(self.rec, &segments.join(".")),
        })
    }

    fn eval_method(
        &self,
        receiver: &ExprVal,
        method: &str,
        args: &[serde_json::Value],
    ) -> VaultResult<serde_json::Value> {
        if let ExprVal::Path(segments) = receiver
            && segments.len() == 1
            && segments[0] == "file"
        {
            match method {
                "hasTag" => {
                    if args.is_empty() {
                        return Err(VaultError::validation(
                            "file.hasTag requires at least 1 argument",
                        ));
                    }
                    let matched = args.iter().any(|arg| {
                        arg.as_str()
                            .is_some_and(|tag| record_has_tag(self.rec, tag))
                    });
                    return Ok(serde_json::Value::Bool(matched));
                }
                "inFolder" => {
                    let folder = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                        VaultError::validation("file.inFolder requires a string argument")
                    })?;
                    return Ok(serde_json::Value::Bool(record_in_folder(self.rec, folder)));
                }
                "hasLink" => {
                    let target = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                        VaultError::validation("file.hasLink requires a string argument")
                    })?;
                    return Ok(serde_json::Value::Bool(record_has_link(self.rec, target)));
                }
                "hasProperty" => {
                    let prop = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                        VaultError::validation("file.hasProperty requires a string argument")
                    })?;
                    let key = prop.strip_prefix("note.").unwrap_or(prop);
                    return Ok(serde_json::Value::Bool(
                        self.rec.frontmatter.contains_key(key),
                    ));
                }
                _ => {}
            }
        }

        let recv_val = match receiver {
            ExprVal::Value(v) => v.clone(),
            ExprVal::Path(segments) => resolve_property(self.rec, &segments.join(".")),
        };

        match method {
            "isEmpty" => {
                let empty = match &recv_val {
                    serde_json::Value::Null => true,
                    serde_json::Value::String(s) => s.is_empty(),
                    serde_json::Value::Array(a) => a.is_empty(),
                    serde_json::Value::Object(m) => m.is_empty(),
                    _ => false,
                };
                Ok(serde_json::Value::Bool(empty))
            }
            "contains" => {
                let needle = args
                    .first()
                    .ok_or_else(|| VaultError::validation("contains() requires an argument"))?;
                Ok(serde_json::Value::Bool(value_contains(&recv_val, needle)))
            }
            "containsAny" => {
                let matched = args.iter().any(|needle| value_contains(&recv_val, needle));
                Ok(serde_json::Value::Bool(matched))
            }
            "containsAll" => {
                let matched =
                    !args.is_empty() && args.iter().all(|needle| value_contains(&recv_val, needle));
                Ok(serde_json::Value::Bool(matched))
            }
            "startsWith" => {
                let prefix = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                    VaultError::validation("startsWith() requires a string argument")
                })?;
                let matched = recv_val.as_str().is_some_and(|s| s.starts_with(prefix));
                Ok(serde_json::Value::Bool(matched))
            }
            "endsWith" => {
                let suffix = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                    VaultError::validation("endsWith() requires a string argument")
                })?;
                let matched = recv_val.as_str().is_some_and(|s| s.ends_with(suffix));
                Ok(serde_json::Value::Bool(matched))
            }
            other => Err(VaultError::validation(format!(
                "Unsupported method '{other}' in base filter expression"
            ))),
        }
    }
}

enum ExprVal {
    Path(Vec<String>),
    Value(serde_json::Value),
}

fn value_contains(haystack: &serde_json::Value, needle: &serde_json::Value) -> bool {
    match haystack {
        serde_json::Value::String(s) => needle.as_str().is_some_and(|sub| s.contains(sub)),
        serde_json::Value::Array(items) => items.iter().any(|item| values_equal(item, needle)),
        _ => false,
    }
}

fn record_has_tag(rec: &BaseNoteRecord, query: &str) -> bool {
    let needle = query.trim().trim_start_matches('#').to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    rec.tags.iter().any(|t| {
        let normalized = t.trim().trim_start_matches('#').to_ascii_lowercase();
        normalized == needle || normalized.starts_with(&format!("{needle}/"))
    })
}

fn record_in_folder(rec: &BaseNoteRecord, folder: &str) -> bool {
    let target = folder.trim().trim_matches('/');
    let rec_folder = rec.folder.trim().trim_matches('/');
    if target.is_empty() {
        return true;
    }
    rec_folder == target || rec_folder.starts_with(&format!("{target}/"))
}

fn record_has_link(rec: &BaseNoteRecord, target: &str) -> bool {
    let needle = target
        .trim()
        .trim_start_matches("[[")
        .trim_end_matches("]]")
        .split('|')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(".md")
        .to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    rec.links.iter().any(|link| {
        let norm = link.trim().trim_end_matches(".md").to_ascii_lowercase();
        norm == needle || norm.ends_with(&format!("/{needle}"))
    })
}

fn resolve_property(rec: &BaseNoteRecord, key: &str) -> serde_json::Value {
    match key {
        "file.name" => serde_json::Value::String(rec.name.clone()),
        "file.basename" => serde_json::Value::String(rec.basename.clone()),
        "file.path" | "file.rel_path" => serde_json::Value::String(rec.rel_path.clone()),
        "file.folder" => serde_json::Value::String(rec.folder.clone()),
        "file.ext" => serde_json::Value::String(rec.ext.clone()),
        "file.size" => serde_json::Value::Number(serde_json::Number::from(rec.size)),
        "file.mtime" => {
            if let Ok(v) = i64::try_from(rec.mtime_ns) {
                serde_json::Value::Number(serde_json::Number::from(v))
            } else {
                number_to_json(rec.mtime_ns as f64)
            }
        }
        "file.tags" => serde_json::Value::Array(
            rec.tags
                .iter()
                .map(|t| serde_json::Value::String(t.clone()))
                .collect(),
        ),
        "file.links" => serde_json::Value::Array(
            rec.links
                .iter()
                .map(|l| serde_json::Value::String(l.clone()))
                .collect(),
        ),
        "file.backlinks" => serde_json::Value::Array(
            rec.backlinks
                .iter()
                .map(|b| serde_json::Value::String(b.clone()))
                .collect(),
        ),
        _ => {
            let prop_key = key.strip_prefix("note.").unwrap_or(key);
            if let Some(direct) = rec.frontmatter.get(prop_key) {
                return direct.clone();
            }
            let mut parts = prop_key.split('.');
            let Some(first) = parts.next() else {
                return serde_json::Value::Null;
            };
            let mut cur = match rec.frontmatter.get(first) {
                Some(v) => v,
                None => return serde_json::Value::Null,
            };
            for part in parts {
                match cur {
                    serde_json::Value::Object(map) => match map.get(part) {
                        Some(next) => cur = next,
                        None => return serde_json::Value::Null,
                    },
                    _ => return serde_json::Value::Null,
                }
            }
            cur.clone()
        }
    }
}

fn number_to_json(n: f64) -> serde_json::Value {
    if n.fract() == 0.0 && n >= (i64::MIN as f64) && n <= (i64::MAX as f64) {
        serde_json::Value::Number(serde_json::Number::from(n as i64))
    } else {
        serde_json::Number::from_f64(n)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)
    }
}

fn is_truthy(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(m) => !m.is_empty(),
    }
}

fn values_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a, b) {
        (serde_json::Value::Null, serde_json::Value::Null) => true,
        (serde_json::Value::Bool(x), serde_json::Value::Bool(y)) => x == y,
        (serde_json::Value::Number(x), serde_json::Value::Number(y)) => {
            if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                xi == yi
            } else if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                xu == yu
            } else {
                x.as_f64() == y.as_f64()
            }
        }
        (serde_json::Value::String(x), serde_json::Value::String(y)) => x == y,
        (serde_json::Value::Array(x), serde_json::Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| values_equal(l, r))
        }
        _ => a == b,
    }
}

fn eval_cmp_op(op: &Token, left: &serde_json::Value, right: &serde_json::Value) -> bool {
    match op {
        Token::EqEq => values_equal(left, right),
        Token::NotEq => !values_equal(left, right),
        Token::Lt | Token::Le | Token::Gt | Token::Ge => {
            let Some(ord) = partial_cmp_values(left, right) else {
                return false;
            };
            match op {
                Token::Lt => ord == Ordering::Less,
                Token::Le => ord != Ordering::Greater,
                Token::Gt => ord == Ordering::Greater,
                Token::Ge => ord != Ordering::Less,
                _ => false,
            }
        }
        _ => false,
    }
}

fn partial_cmp_values(a: &serde_json::Value, b: &serde_json::Value) -> Option<Ordering> {
    match (a, b) {
        (serde_json::Value::Number(x), serde_json::Value::Number(y)) => {
            if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                Some(xi.cmp(&yi))
            } else if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                Some(xu.cmp(&yu))
            } else {
                x.as_f64()?.partial_cmp(&y.as_f64()?)
            }
        }
        (serde_json::Value::String(x), serde_json::Value::String(y)) => Some(x.cmp(y)),
        (serde_json::Value::Bool(x), serde_json::Value::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

fn compare_records(a: &BaseNoteRecord, b: &BaseNoteRecord, specs: &[BaseSortSpec]) -> Ordering {
    for spec in specs {
        let va = resolve_property(a, &spec.property);
        let vb = resolve_property(b, &spec.property);

        // Keep nulls last regardless of ASC/DESC for predictable table presentation.
        let ord = match (&va, &vb) {
            (serde_json::Value::Null, serde_json::Value::Null) => Ordering::Equal,
            (serde_json::Value::Null, _) => Ordering::Greater,
            (_, serde_json::Value::Null) => Ordering::Less,
            _ => {
                let base_ord = total_cmp_non_null(&va, &vb);
                match spec.direction {
                    BaseSortDirection::ASC => base_ord,
                    BaseSortDirection::DESC => base_ord.reverse(),
                }
            }
        };

        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

fn total_cmp_non_null(a: &serde_json::Value, b: &serde_json::Value) -> Ordering {
    if let Some(ord) = partial_cmp_values(a, b) {
        return ord;
    }
    let rank = |v: &serde_json::Value| -> u8 {
        match v {
            serde_json::Value::Bool(_) => 1,
            serde_json::Value::Number(_) => 2,
            serde_json::Value::String(_) => 3,
            serde_json::Value::Array(_) => 4,
            serde_json::Value::Object(_) => 5,
            serde_json::Value::Null => 6,
        }
    };
    let ra = rank(a);
    let rb = rank(b);
    ra.cmp(&rb).then_with(|| a.to_string().cmp(&b.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(
        rel_path: &str,
        folder: &str,
        tags: &[&str],
        links: &[&str],
        fm: serde_json::Value,
    ) -> BaseNoteRecord {
        let name = rel_path.rsplit('/').next().unwrap_or(rel_path).to_string();
        let (basename, ext) = match name.rsplit_once('.') {
            Some((b, e)) => (b.to_string(), e.to_string()),
            None => (name.clone(), String::new()),
        };
        let frontmatter = fm.as_object().cloned().unwrap_or_default();
        BaseNoteRecord {
            rel_path: rel_path.to_string(),
            name,
            basename,
            folder: folder.to_string(),
            ext,
            size: 1024,
            mtime_ns: 1_700_000_000_000_000_000,
            tags: tags.iter().map(|s| (*s).to_string()).collect(),
            links: links.iter().map(|s| (*s).to_string()).collect(),
            backlinks: vec![],
            frontmatter,
        }
    }

    #[test]
    fn parse_base_handles_nested_filters_and_extra() {
        let yaml = r#"
filters:
  and:
    - 'file.hasTag("project")'
    - or:
        - 'status == "active"'
        - 'priority >= 2'
    - not: 'file.inFolder("Archive")'
formulas:
  score: 'priority * 10'
properties:
  status:
    displayName: Status
views:
  - type: table
    name: Active Projects
    filters:
      not:
        - 'draft == true'
        - 'file.ext != "md"'
    order:
      - file.name
      - status
      - note.priority
    sort:
      - property: priority
        direction: DESC
      - property: file.name
        direction: ASC
    limit: 10
customField: keep-me
"#;

        let base = parse_base(yaml).unwrap();
        assert_eq!(base.views.len(), 1);
        assert_eq!(base.views[0].name.as_deref(), Some("Active Projects"));
        assert_eq!(
            base.properties
                .get("status")
                .and_then(|m| m.display_name.as_deref()),
            Some("Status")
        );
        assert_eq!(
            base.extra.get("customField"),
            Some(&serde_json::json!("keep-me"))
        );
    }

    #[test]
    fn parse_base_rejects_anchors_and_multi_document() {
        let with_anchor = r#"
defaults: &defs
  name: A
views:
  - *defs
"#;
        assert!(parse_base(with_anchor).is_err());

        let multi_doc = "views: []\n---\nviews: []\n";
        assert!(parse_base(multi_doc).is_err());
    }

    #[test]
    fn evaluate_base_view_filters_sorts_projects_and_paginates() {
        let yaml = r#"
filters:
  and:
    - 'file.hasTag("project")'
    - not: 'file.inFolder("Archive")'
views:
  - type: table
    name: Active
    filters:
      or:
        - 'status == "active"'
        - 'note.priority >= 3'
    order:
      - file.name
      - status
      - priority
    sort:
      - property: priority
        direction: DESC
      - property: file.name
        direction: ASC
"#;
        let base = parse_base(yaml).unwrap();
        let records = vec![
            sample_record(
                "Projects/Beta.md",
                "Projects",
                &["#project/q1"],
                &["Roadmap"],
                serde_json::json!({ "status": "active", "priority": 2 }),
            ),
            sample_record(
                "Projects/Alpha.md",
                "Projects",
                &["project"],
                &[],
                serde_json::json!({ "status": "paused", "priority": 5 }),
            ),
            sample_record(
                "Archive/Old.md",
                "Archive",
                &["project"],
                &[],
                serde_json::json!({ "status": "active", "priority": 10 }),
            ),
            sample_record(
                "Projects/Gamma.md",
                "Projects",
                &["project"],
                &[],
                serde_json::json!({ "status": "active", "priority": 2 }),
            ),
        ];

        let page1 = evaluate_base_view(&base, Some("Active"), &records, 2, 0).unwrap();
        assert_eq!(page1.total_matches, 3);
        assert_eq!(page1.columns, vec!["file.name", "status", "priority"]);
        assert_eq!(page1.rows.len(), 2);
        assert_eq!(page1.rows[0].rel_path, "Projects/Alpha.md");
        assert_eq!(page1.rows[1].rel_path, "Projects/Beta.md");

        let page2 = evaluate_base_view(&base, Some("Active"), &records, 2, 2).unwrap();
        assert_eq!(page2.total_matches, 3);
        assert_eq!(page2.rows.len(), 1);
        assert_eq!(page2.rows[0].rel_path, "Projects/Gamma.md");
    }

    #[test]
    fn evaluate_expr_supports_contains_isempty_and_haslink() {
        let yaml = r#"
views:
  - name: Check
    filters:
      and:
        - 'file.hasLink("Architecture")'
        - 'aliases.contains("main")'
        - '!notes.isEmpty()'
        - 'file.ext == "md" && file.name.startsWith("Design")'
"#;
        let base = parse_base(yaml).unwrap();
        let rec_match = sample_record(
            "Specs/DesignDoc.md",
            "Specs",
            &[],
            &["docs/Architecture.md"],
            serde_json::json!({ "aliases": ["main", "primary"], "notes": "ready" }),
        );
        let rec_empty = sample_record(
            "Specs/DesignEmpty.md",
            "Specs",
            &[],
            &["docs/Architecture.md"],
            serde_json::json!({ "aliases": ["main"], "notes": "" }),
        );

        let res = evaluate_base_view(&base, Some("Check"), &[rec_match, rec_empty], 10, 0).unwrap();
        assert_eq!(res.total_matches, 1);
        assert_eq!(res.rows[0].rel_path, "Specs/DesignDoc.md");
    }
}
