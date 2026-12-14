//! Obsidian Bases (`.base`) YAML parser and local view query evaluator.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_saphyr::{DuplicateKeyPolicy, Error as SaphyrError};

use crate::error::{VaultError, VaultResult};

const BASE_MAX_INPUT_BYTES: usize = 512 * 1024;
const BASE_MAX_DEPTH: usize = 32;
const MAX_EXPR_BYTES: usize = 4096;
const MAX_EXPR_TOKENS: usize = 512;
const MAX_EXPR_DEPTH: usize = 32;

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

    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_documents: 1,
            max_anchors: 0,
            max_aliases: 0,
            max_depth: BASE_MAX_DEPTH,
            flow_nesting_limit: BASE_MAX_DEPTH,
            max_nodes: 10_000,
            max_events: 25_000,
            max_total_scalar_bytes: BASE_MAX_INPUT_BYTES,
            max_merge_keys: 0,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 0,
            max_replay_stack_depth: 0,
            max_alias_expansions_per_anchor: 0,
        },
        duplicate_keys: DuplicateKeyPolicy::FirstWins,
    };

    serde_saphyr::from_str_with_options(trimmed, options).map_err(map_saphyr_error)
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
            VaultError::limit_exceeded(format!("Base YAML budget exceeded: {err}"))
        }
        _ => VaultError::validation(format!("Invalid .base YAML: {err}")),
    }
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

    let compiled_global = base.filters.as_ref().map(compile_filter).transpose()?;
    let compiled_view = view
        .and_then(|v| v.filters.as_ref())
        .map(compile_filter)
        .transpose()?;

    let mut matched: Vec<&BaseNoteRecord> = Vec::new();
    for rec in records {
        let global_ok = match &compiled_global {
            Some(filter) => eval_compiled_filter(filter, rec)?,
            None => true,
        };
        if !global_ok {
            continue;
        }
        let view_ok = match &compiled_view {
            Some(filter) => eval_compiled_filter(filter, rec)?,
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

#[derive(Debug, Clone)]
enum CompiledFilter {
    Expr(Expr),
    And(Vec<CompiledFilter>),
    Or(Vec<CompiledFilter>),
    NotSingle(Box<CompiledFilter>),
    NotList(Vec<CompiledFilter>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone)]
enum Expr {
    Literal(serde_json::Value),
    Array(Vec<Expr>),
    Path(Vec<String>),
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Cmp {
        op: CmpOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    MemberAccess {
        target: Box<Expr>,
        member: String,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
}

fn compile_filter(filter: &BaseFilter) -> VaultResult<CompiledFilter> {
    match filter {
        BaseFilter::Expr(expr) => Ok(CompiledFilter::Expr(compile_expr_str(expr)?)),
        BaseFilter::And { and } => {
            let mut items = Vec::with_capacity(and.len());
            for sub in and {
                items.push(compile_filter(sub)?);
            }
            Ok(CompiledFilter::And(items))
        }
        BaseFilter::Or { or } => {
            let mut items = Vec::with_capacity(or.len());
            for sub in or {
                items.push(compile_filter(sub)?);
            }
            Ok(CompiledFilter::Or(items))
        }
        BaseFilter::Not { not } => match not {
            BaseNotTarget::Single(sub) => {
                Ok(CompiledFilter::NotSingle(Box::new(compile_filter(sub)?)))
            }
            BaseNotTarget::List(list) => {
                let mut items = Vec::with_capacity(list.len());
                for sub in list {
                    items.push(compile_filter(sub)?);
                }
                Ok(CompiledFilter::NotList(items))
            }
        },
    }
}

fn compile_expr_str(expr: &str) -> VaultResult<Expr> {
    let tokens = tokenize(expr)?;
    if tokens.is_empty() {
        return Err(VaultError::validation("Empty base filter expression"));
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    let ast = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(VaultError::validation(format!(
            "Unexpected trailing token in base filter expression: '{expr}'"
        )));
    }
    Ok(ast)
}

fn eval_compiled_filter(filter: &CompiledFilter, rec: &BaseNoteRecord) -> VaultResult<bool> {
    match filter {
        CompiledFilter::Expr(expr) => Ok(is_truthy(&eval_expr(expr, rec)?)),
        CompiledFilter::And(items) => {
            for sub in items {
                if !eval_compiled_filter(sub, rec)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        CompiledFilter::Or(items) => {
            for sub in items {
                if eval_compiled_filter(sub, rec)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        CompiledFilter::NotSingle(sub) => Ok(!eval_compiled_filter(sub, rec)?),
        CompiledFilter::NotList(list) => {
            for sub in list {
                if eval_compiled_filter(sub, rec)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
    }
}

fn eval_expr(expr: &Expr, rec: &BaseNoteRecord) -> VaultResult<serde_json::Value> {
    match expr {
        Expr::Literal(val) => Ok(val.clone()),
        Expr::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(eval_expr(item, rec)?);
            }
            Ok(serde_json::Value::Array(out))
        }
        Expr::Path(segments) => Ok(resolve_property(rec, &segments.join("."))),
        Expr::Or(left, right) => {
            let lval = eval_expr(left, rec)?;
            if is_truthy(&lval) {
                Ok(serde_json::Value::Bool(true))
            } else {
                let rval = eval_expr(right, rec)?;
                Ok(serde_json::Value::Bool(is_truthy(&rval)))
            }
        }
        Expr::And(left, right) => {
            let lval = eval_expr(left, rec)?;
            if !is_truthy(&lval) {
                Ok(serde_json::Value::Bool(false))
            } else {
                let rval = eval_expr(right, rec)?;
                Ok(serde_json::Value::Bool(is_truthy(&rval)))
            }
        }
        Expr::Not(inner) => {
            let val = eval_expr(inner, rec)?;
            Ok(serde_json::Value::Bool(!is_truthy(&val)))
        }
        Expr::Cmp { op, left, right } => {
            let lval = eval_expr(left, rec)?;
            let rval = eval_expr(right, rec)?;
            Ok(serde_json::Value::Bool(eval_cmp_op(*op, &lval, &rval)))
        }
        Expr::MemberAccess { target, member } => {
            let val = eval_expr(target, rec)?;
            Ok(match val {
                serde_json::Value::Object(map) => {
                    map.get(member).cloned().unwrap_or(serde_json::Value::Null)
                }
                _ => serde_json::Value::Null,
            })
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
        } => {
            let mut eval_args = Vec::with_capacity(args.len());
            for arg in args {
                eval_args.push(eval_expr(arg, rec)?);
            }
            eval_method(rec, receiver, method, &eval_args)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Number(serde_json::Value),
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

fn push_token(tokens: &mut Vec<Token>, tok: Token) -> VaultResult<()> {
    if tokens.len() >= MAX_EXPR_TOKENS {
        return Err(VaultError::limit_exceeded(format!(
            "Base filter expression exceeds maximum token count of {MAX_EXPR_TOKENS}"
        )));
    }
    tokens.push(tok);
    Ok(())
}

fn tokenize(input: &str) -> VaultResult<Vec<Token>> {
    if input.len() > MAX_EXPR_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "Base filter expression exceeds maximum length of {MAX_EXPR_BYTES} bytes"
        )));
    }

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
                push_token(&mut tokens, Token::Dot)?;
                i += 1;
            }
            ',' => {
                push_token(&mut tokens, Token::Comma)?;
                i += 1;
            }
            '(' => {
                push_token(&mut tokens, Token::LParen)?;
                i += 1;
            }
            ')' => {
                push_token(&mut tokens, Token::RParen)?;
                i += 1;
            }
            '[' => {
                push_token(&mut tokens, Token::LBracket)?;
                i += 1;
            }
            ']' => {
                push_token(&mut tokens, Token::RBracket)?;
                i += 1;
            }
            '&' if i + 1 < chars.len() && chars[i + 1] == '&' => {
                push_token(&mut tokens, Token::AndAnd)?;
                i += 2;
            }
            '|' if i + 1 < chars.len() && chars[i + 1] == '|' => {
                push_token(&mut tokens, Token::OrOr)?;
                i += 2;
            }
            '=' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                push_token(&mut tokens, Token::EqEq)?;
                i += 2;
            }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                push_token(&mut tokens, Token::NotEq)?;
                i += 2;
            }
            '!' => {
                push_token(&mut tokens, Token::Bang)?;
                i += 1;
            }
            '<' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                push_token(&mut tokens, Token::Le)?;
                i += 2;
            }
            '<' => {
                push_token(&mut tokens, Token::Lt)?;
                i += 1;
            }
            '>' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                push_token(&mut tokens, Token::Ge)?;
                i += 2;
            }
            '>' => {
                push_token(&mut tokens, Token::Gt)?;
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
                push_token(&mut tokens, Token::Str(s))?;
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
                let val = if !seen_dot {
                    if let Ok(iv) = raw_num.parse::<i64>() {
                        serde_json::Value::Number(serde_json::Number::from(iv))
                    } else if let Ok(uv) = raw_num.parse::<u64>() {
                        serde_json::Value::Number(serde_json::Number::from(uv))
                    } else {
                        let num: f64 = raw_num.parse().map_err(|_| {
                            VaultError::validation(format!("Invalid number literal: {raw_num}"))
                        })?;
                        number_to_json(num)
                    }
                } else {
                    let num: f64 = raw_num.parse().map_err(|_| {
                        VaultError::validation(format!("Invalid number literal: {raw_num}"))
                    })?;
                    number_to_json(num)
                };
                push_token(&mut tokens, Token::Number(val))?;
            }
            c if is_ident_start(c) => {
                let start = i;
                i += 1;
                while i < chars.len() && is_ident_continue(chars[i]) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let tok = match word.as_str() {
                    "true" => Token::Bool(true),
                    "false" => Token::Bool(false),
                    "null" | "nil" => Token::Null,
                    _ => Token::Ident(word),
                };
                push_token(&mut tokens, tok)?;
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
    depth: usize,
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

    fn enter_depth(&mut self) -> VaultResult<()> {
        self.depth += 1;
        if self.depth > MAX_EXPR_DEPTH {
            return Err(VaultError::limit_exceeded(format!(
                "Base filter expression exceeds maximum nesting depth of {MAX_EXPR_DEPTH}"
            )));
        }
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn with_depth<T>(&mut self, f: impl FnOnce(&mut Self) -> VaultResult<T>) -> VaultResult<T> {
        self.enter_depth()?;
        let res = f(self);
        self.leave_depth();
        res
    }

    fn parse_or(&mut self) -> VaultResult<Expr> {
        let mut left = self.parse_and()?;
        let mut added_depth = 0usize;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.next();
            self.enter_depth()?;
            added_depth += 1;
            let right = self.parse_and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        self.depth = self.depth.saturating_sub(added_depth);
        Ok(left)
    }

    fn parse_and(&mut self) -> VaultResult<Expr> {
        let mut left = self.parse_unary()?;
        let mut added_depth = 0usize;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.next();
            self.enter_depth()?;
            added_depth += 1;
            let right = self.parse_unary()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        self.depth = self.depth.saturating_sub(added_depth);
        Ok(left)
    }

    fn parse_unary(&mut self) -> VaultResult<Expr> {
        if matches!(self.peek(), Some(Token::Bang)) {
            self.next();
            return self.with_depth(|p| {
                let inner = p.parse_unary()?;
                Ok(Expr::Not(Box::new(inner)))
            });
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> VaultResult<Expr> {
        let left = self.parse_postfix()?;
        let op = match self.peek() {
            Some(Token::EqEq) => CmpOp::EqEq,
            Some(Token::NotEq) => CmpOp::NotEq,
            Some(Token::Lt) => CmpOp::Lt,
            Some(Token::Le) => CmpOp::Le,
            Some(Token::Gt) => CmpOp::Gt,
            Some(Token::Ge) => CmpOp::Ge,
            _ => return Ok(left),
        };
        self.next();
        self.with_depth(|p| {
            let right = p.parse_postfix()?;
            Ok(Expr::Cmp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            })
        })
    }

    fn parse_postfix(&mut self) -> VaultResult<Expr> {
        // Handle parenthesized expressions, literals, or dotted identifier chains + method calls.
        let mut current = match self.peek() {
            Some(Token::LParen) => {
                self.next();
                let inner = self.with_depth(|p| p.parse_or())?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::validation(
                        "Missing closing ')' in base filter expression",
                    ));
                }
                inner
            }
            Some(Token::Str(s)) => {
                let val = serde_json::Value::String(s.clone());
                self.next();
                Expr::Literal(val)
            }
            Some(Token::Number(val)) => {
                let val = val.clone();
                self.next();
                Expr::Literal(val)
            }
            Some(Token::Bool(b)) => {
                let val = serde_json::Value::Bool(*b);
                self.next();
                Expr::Literal(val)
            }
            Some(Token::Null) => {
                self.next();
                Expr::Literal(serde_json::Value::Null)
            }
            Some(Token::LBracket) => {
                self.next();
                let items = self.with_depth(|p| {
                    let mut items = Vec::new();
                    if !matches!(p.peek(), Some(Token::RBracket)) {
                        loop {
                            items.push(p.parse_or()?);
                            if matches!(p.peek(), Some(Token::Comma)) {
                                p.next();
                            } else {
                                break;
                            }
                        }
                    }
                    Ok(items)
                })?;
                if !matches!(self.next(), Some(Token::RBracket)) {
                    return Err(VaultError::validation(
                        "Missing closing ']' in array literal",
                    ));
                }
                Expr::Array(items)
            }
            Some(Token::Ident(name)) => {
                let path = vec![name.clone()];
                self.next();
                Expr::Path(path)
            }
            _ => {
                return Err(VaultError::validation(
                    "Unexpected token in base filter expression",
                ));
            }
        };

        let mut chain_depth = 0usize;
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
                let args = self.with_depth(|p| {
                    let mut args = Vec::new();
                    if !matches!(p.peek(), Some(Token::RParen)) {
                        loop {
                            args.push(p.parse_or()?);
                            if matches!(p.peek(), Some(Token::Comma)) {
                                p.next();
                            } else {
                                break;
                            }
                        }
                    }
                    Ok(args)
                })?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::validation(format!(
                        "Missing closing ')' for method '{member}'"
                    )));
                }
                self.enter_depth()?;
                chain_depth += 1;
                current = Expr::MethodCall {
                    receiver: Box::new(current),
                    method: member,
                    args,
                };
            } else {
                current = match current {
                    Expr::Path(mut segments) => {
                        segments.push(member);
                        Expr::Path(segments)
                    }
                    other => {
                        self.enter_depth()?;
                        chain_depth += 1;
                        Expr::MemberAccess {
                            target: Box::new(other),
                            member,
                        }
                    }
                };
            }
        }
        self.depth = self.depth.saturating_sub(chain_depth);

        Ok(current)
    }
}

fn eval_method(
    rec: &BaseNoteRecord,
    receiver: &Expr,
    method: &str,
    args: &[serde_json::Value],
) -> VaultResult<serde_json::Value> {
    if let Expr::Path(segments) = receiver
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
                let matched = args
                    .iter()
                    .any(|arg| arg.as_str().is_some_and(|tag| record_has_tag(rec, tag)));
                return Ok(serde_json::Value::Bool(matched));
            }
            "inFolder" => {
                let folder = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                    VaultError::validation("file.inFolder requires a string argument")
                })?;
                return Ok(serde_json::Value::Bool(record_in_folder(rec, folder)));
            }
            "hasLink" => {
                let target = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                    VaultError::validation("file.hasLink requires a string argument")
                })?;
                return Ok(serde_json::Value::Bool(record_has_link(rec, target)));
            }
            "hasProperty" => {
                let prop = args.first().and_then(|v| v.as_str()).ok_or_else(|| {
                    VaultError::validation("file.hasProperty requires a string argument")
                })?;
                let key = prop.strip_prefix("note.").unwrap_or(prop);
                return Ok(serde_json::Value::Bool(rec.frontmatter.contains_key(key)));
            }
            _ => {}
        }
    }

    let recv_val = eval_expr(receiver, rec)?;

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
            let prefix = args
                .first()
                .and_then(|v| v.as_str())
                .ok_or_else(|| VaultError::validation("startsWith() requires a string argument"))?;
            let matched = recv_val.as_str().is_some_and(|s| s.starts_with(prefix));
            Ok(serde_json::Value::Bool(matched))
        }
        "endsWith" => {
            let suffix = args
                .first()
                .and_then(|v| v.as_str())
                .ok_or_else(|| VaultError::validation("endsWith() requires a string argument"))?;
            let matched = recv_val.as_str().is_some_and(|s| s.ends_with(suffix));
            Ok(serde_json::Value::Bool(matched))
        }
        other => Err(VaultError::validation(format!(
            "Unsupported method '{other}' in base filter expression"
        ))),
    }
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
            matches!(cmp_json_numbers(x, y), Some(Ordering::Equal))
        }
        (serde_json::Value::String(x), serde_json::Value::String(y)) => x == y,
        (serde_json::Value::Array(x), serde_json::Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| values_equal(l, r))
        }
        _ => a == b,
    }
}

fn eval_cmp_op(op: CmpOp, left: &serde_json::Value, right: &serde_json::Value) -> bool {
    match op {
        CmpOp::EqEq => values_equal(left, right),
        CmpOp::NotEq => !values_equal(left, right),
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
            let Some(ord) = partial_cmp_values(left, right) else {
                return false;
            };
            match op {
                CmpOp::Lt => ord == Ordering::Less,
                CmpOp::Le => ord != Ordering::Greater,
                CmpOp::Gt => ord == Ordering::Greater,
                CmpOp::Ge => ord != Ordering::Less,
                CmpOp::EqEq | CmpOp::NotEq => false,
            }
        }
    }
}

const I64_MIN_F64: f64 = -9_223_372_036_854_775_808.0; // -2^63 (exact in f64)
const TWO_POW_63_F64: f64 = 9_223_372_036_854_775_808.0; // 2^63 (exact in f64)
const TWO_POW_64_F64: f64 = 18_446_744_073_709_551_616.0; // 2^64 (exact in f64)

#[inline]
fn normalize_f64_zero(f: f64) -> f64 {
    if f == 0.0 { 0.0 } else { f }
}

#[inline]
fn cmp_f64_total(a: f64, b: f64) -> Ordering {
    normalize_f64_zero(a).total_cmp(&normalize_f64_zero(b))
}

#[inline]
fn cmp_i64_u64(i: i64, u: u64) -> Ordering {
    if i < 0 {
        Ordering::Less
    } else {
        (i as u64).cmp(&u)
    }
}

#[inline]
fn cmp_i64_f64(i: i64, f: f64) -> Ordering {
    if f.is_nan() {
        return if f.is_sign_negative() {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }
    if f == f64::NEG_INFINITY {
        return Ordering::Greater;
    }
    if f == f64::INFINITY {
        return Ordering::Less;
    }
    if f < I64_MIN_F64 {
        return Ordering::Greater;
    }
    if f >= TWO_POW_63_F64 {
        return Ordering::Less;
    }
    let fi = f.trunc() as i64;
    let frac = f.fract();
    match i.cmp(&fi) {
        Ordering::Less => Ordering::Less,
        Ordering::Greater => Ordering::Greater,
        Ordering::Equal => {
            if frac > 0.0 {
                Ordering::Less
            } else if frac < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
    }
}

#[inline]
fn cmp_u64_f64(u: u64, f: f64) -> Ordering {
    if f.is_nan() {
        return if f.is_sign_negative() {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }
    if f == f64::NEG_INFINITY || f < 0.0 {
        return Ordering::Greater;
    }
    if f == f64::INFINITY || f >= TWO_POW_64_F64 {
        return Ordering::Less;
    }
    let fu = f.trunc() as u64;
    let frac = f.fract();
    match u.cmp(&fu) {
        Ordering::Less => Ordering::Less,
        Ordering::Greater => Ordering::Greater,
        Ordering::Equal => {
            if frac > 0.0 {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        }
    }
}

fn cmp_json_numbers(x: &serde_json::Number, y: &serde_json::Number) -> Option<Ordering> {
    if let Some(xi) = x.as_i64() {
        if let Some(yi) = y.as_i64() {
            return Some(xi.cmp(&yi));
        }
        if let Some(yu) = y.as_u64() {
            return Some(cmp_i64_u64(xi, yu));
        }
        return y.as_f64().map(|yf| cmp_i64_f64(xi, yf));
    }
    if let Some(xu) = x.as_u64() {
        if let Some(yi) = y.as_i64() {
            return Some(cmp_i64_u64(yi, xu).reverse());
        }
        if let Some(yu) = y.as_u64() {
            return Some(xu.cmp(&yu));
        }
        return y.as_f64().map(|yf| cmp_u64_f64(xu, yf));
    }
    let xf = x.as_f64()?;
    if let Some(yi) = y.as_i64() {
        return Some(cmp_i64_f64(yi, xf).reverse());
    }
    if let Some(yu) = y.as_u64() {
        return Some(cmp_u64_f64(yu, xf).reverse());
    }
    y.as_f64().map(|yf| cmp_f64_total(xf, yf))
}

fn partial_cmp_values(a: &serde_json::Value, b: &serde_json::Value) -> Option<Ordering> {
    match (a, b) {
        (serde_json::Value::Number(x), serde_json::Value::Number(y)) => cmp_json_numbers(x, y),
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

    #[test]
    fn expr_limits_reject_oversized_tokens_and_deep_nesting() {
        let too_long = format!("status == \"{}\"", "a".repeat(MAX_EXPR_BYTES));
        let err = compile_expr_str(&too_long).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        let too_many_tokens = vec!["a"; MAX_EXPR_TOKENS].join(" || ");
        let err = compile_expr_str(&too_many_tokens).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        let deep_parens = format!(
            "{}true{}",
            "(".repeat(MAX_EXPR_DEPTH + 1),
            ")".repeat(MAX_EXPR_DEPTH + 1)
        );
        let err = compile_expr_str(&deep_parens).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        let deep_bangs = format!("{}true", "!".repeat(MAX_EXPR_DEPTH + 1));
        let err = compile_expr_str(&deep_bangs).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);

        let deep_brackets = format!(
            "{}1{}",
            "[".repeat(MAX_EXPR_DEPTH + 1),
            "]".repeat(MAX_EXPR_DEPTH + 1)
        );
        let err = compile_expr_str(&deep_brackets).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);
    }

    #[test]
    fn exact_numeric_comparator_is_total_and_exact_past_2_pow_53() {
        let exact_2_53 = serde_json::json!(9_007_199_254_740_992_i64);
        let exact_2_53_plus_1 = serde_json::json!(9_007_199_254_740_993_i64);
        let float_2_53 = serde_json::json!(9_007_199_254_740_992.0_f64);

        assert_eq!(
            partial_cmp_values(&exact_2_53, &float_2_53),
            Some(Ordering::Equal)
        );
        assert_eq!(
            partial_cmp_values(&exact_2_53_plus_1, &float_2_53),
            Some(Ordering::Greater)
        );
        assert_eq!(
            partial_cmp_values(&float_2_53, &exact_2_53_plus_1),
            Some(Ordering::Less)
        );

        let neg_one = serde_json::json!(-1_i64);
        let big_u64 = serde_json::json!(u64::MAX);
        assert_eq!(partial_cmp_values(&neg_one, &big_u64), Some(Ordering::Less));
        assert_eq!(
            partial_cmp_values(&big_u64, &neg_one),
            Some(Ordering::Greater)
        );

        // Verify NaN/Inf/total comparator helper consistency
        assert_eq!(cmp_i64_f64(0, f64::NEG_INFINITY), Ordering::Greater);
        assert_eq!(cmp_i64_f64(0, f64::INFINITY), Ordering::Less);
        assert_eq!(cmp_i64_f64(0, f64::NAN), Ordering::Less);
        assert_eq!(cmp_i64_f64(0, -f64::NAN), Ordering::Greater);
        assert_eq!(cmp_i64_f64(0, -0.0), Ordering::Equal);
        assert_eq!(cmp_f64_total(-0.0, 0.0), Ordering::Equal);
    }

    #[test]
    fn parse_base_rejects_deep_yaml_with_limit_exceeded() {
        let mut deep_yaml = String::from("filters:\n");
        for depth in 0..40 {
            let indent = "  ".repeat(depth + 1);
            deep_yaml.push_str(&format!("{indent}and:\n"));
        }
        let leaf_indent = "  ".repeat(41);
        deep_yaml.push_str(&format!("{leaf_indent}- 'true'\n"));

        let err = parse_base(&deep_yaml).unwrap_err();
        assert_eq!(err.code, crate::error::ErrorCode::LimitExceeded);
    }
}
