use std::collections::{BTreeMap, HashSet};

use rmcp::model::{JsonObject, MetaObject};
use serde::Serialize;

use crate::error::VaultResult;
use crate::index::VaultEngine;
use crate::index::graph::DocKind;
use crate::store::{TaskStatus, now_epoch_ms};

const MAX_UI_TASKS: usize = 200;
const MAX_UI_GRAPH_NODES: usize = 40;
const MAX_UI_GRAPH_EDGES: usize = 150;
const MAX_UI_LIST_ITEMS: usize = 100;

/// Builds MCP Tool `_meta` advertising a `ui://` resource and Antigravity side-pane / global entrypoints.
#[must_use]
pub(crate) fn ui_tool_meta(resource_uri: &str, title: &str) -> MetaObject {
    let mut ui_obj = serde_json::Map::new();
    ui_obj.insert(
        "resourceUri".to_string(),
        serde_json::Value::String(resource_uri.to_string()),
    );

    let entrypoints = serde_json::json!([
        { "type": "aux_pane", "title": title },
        { "type": "global", "title": title }
    ]);
    let mut agy_obj = serde_json::Map::new();
    agy_obj.insert("entrypoints".to_string(), entrypoints);

    let mut root = JsonObject::new();
    root.insert("ui".to_string(), serde_json::Value::Object(ui_obj));
    root.insert(
        "com.google.antigravity/ui".to_string(),
        serde_json::Value::Object(agy_obj),
    );
    MetaObject(root)
}

/// Builds MCP Resource `_meta` setting `ui.prefersBorder = false`.
#[must_use]
pub(crate) fn ui_resource_meta() -> MetaObject {
    let mut ui_obj = serde_json::Map::new();
    ui_obj.insert("prefersBorder".to_string(), serde_json::Value::Bool(false));
    let mut root = JsonObject::new();
    root.insert("ui".to_string(), serde_json::Value::Object(ui_obj));
    MetaObject(root)
}

pub(crate) fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Neutralizes HTML/script breakouts (`</script>`, `&`, U+2028, U+2029) when embedding JSON in `<script type="application/json">`.
pub(crate) fn escape_json_for_script_tag(raw_json: &str) -> String {
    let mut out = String::with_capacity(raw_json.len());
    for ch in raw_json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

fn serialize_script_data<T: Serialize>(value: &T) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    escape_json_for_script_tag(&raw)
}

const SHARED_UI_CSS: &str = r#"
:root {
  color-scheme: light dark;
  --color-background-primary: #0b1120;
  --color-background-secondary: #131c31;
  --color-background-tertiary: #1b2640;
  --color-text-primary: #e2e8f0;
  --color-text-secondary: #94a3b8;
  --color-border-primary: #293548;
  --color-ring-primary: #38bdf8;
  --color-background-info: rgba(56, 189, 248, 0.14);
  --color-text-info: #7dd3fc;
  --color-background-success: rgba(34, 197, 94, 0.14);
  --color-text-success: #86efac;
  --color-background-warning: rgba(245, 158, 11, 0.16);
  --color-text-warning: #fcd34d;
  --color-background-danger: rgba(239, 68, 68, 0.16);
  --color-text-danger: #fca5a5;
  --font-sans: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
}
html[data-theme="light"] {
  --color-background-primary: #f8fafc;
  --color-background-secondary: #ffffff;
  --color-background-tertiary: #f1f5f9;
  --color-text-primary: #0f172a;
  --color-text-secondary: #475569;
  --color-border-primary: #cbd5e1;
  --color-ring-primary: #0284c7;
  --color-background-info: rgba(2, 132, 199, 0.12);
  --color-text-info: #0369a1;
  --color-background-success: rgba(22, 163, 74, 0.12);
  --color-text-success: #15803d;
  --color-background-warning: rgba(217, 119, 6, 0.12);
  --color-text-warning: #b45309;
  --color-background-danger: rgba(220, 38, 38, 0.12);
  --color-text-danger: #b91c1c;
}
@media (prefers-color-scheme: light) {
  html:not([data-theme]) {
    --color-background-primary: #f8fafc;
    --color-background-secondary: #ffffff;
    --color-background-tertiary: #f1f5f9;
    --color-text-primary: #0f172a;
    --color-text-secondary: #475569;
    --color-border-primary: #cbd5e1;
    --color-ring-primary: #0284c7;
    --color-background-info: rgba(2, 132, 199, 0.12);
    --color-text-info: #0369a1;
    --color-background-success: rgba(22, 163, 74, 0.12);
    --color-text-success: #15803d;
    --color-background-warning: rgba(217, 119, 6, 0.12);
    --color-text-warning: #b45309;
    --color-background-danger: rgba(220, 38, 38, 0.12);
    --color-text-danger: #b91c1c;
  }
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 16px;
  background: var(--color-background-primary);
  color: var(--color-text-primary);
  font-family: var(--font-sans);
  font-size: 13px;
  line-height: 1.45;
}
h1 { margin: 0; font-size: 18px; font-weight: 650; letter-spacing: -0.01em; }
h2 { margin: 0 0 10px; font-size: 14px; font-weight: 600; }
h3 { margin: 0 0 8px; font-size: 13px; font-weight: 600; }
code, .mono { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 11.5px; }
.muted { color: var(--color-text-secondary); font-size: 12px; }
.header {
  display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
  gap: 10px; margin-bottom: 14px; padding-bottom: 10px;
  border-bottom: 1px solid var(--color-border-primary);
}
.row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 10px; margin-bottom: 14px; }
.split { display: grid; grid-template-columns: minmax(0, 1.35fr) minmax(260px, 1fr); gap: 12px; align-items: start; }
@media (max-width: 780px) { .split { grid-template-columns: 1fr; } }
.card {
  background: var(--color-background-secondary);
  border: 1px solid var(--color-border-primary);
  border-radius: 10px;
  padding: 12px;
}
.stat-val { font-size: 20px; font-weight: 700; margin-top: 2px; }
input, select, button {
  font: inherit;
  color: var(--color-text-primary);
  background: var(--color-background-tertiary);
  border: 1px solid var(--color-border-primary);
  border-radius: 7px;
  padding: 6px 10px;
}
input:focus, select:focus, button:focus { outline: 2px solid var(--color-ring-primary); outline-offset: 1px; }
button { cursor: pointer; font-weight: 500; transition: opacity 0.12s ease, border-color 0.12s ease; }
button:hover:not(:disabled) { border-color: var(--color-ring-primary); }
button:disabled { opacity: 0.45; cursor: not-allowed; }
button.primary { background: var(--color-background-info); color: var(--color-text-info); border-color: transparent; }
button.small { padding: 3px 8px; font-size: 11.5px; }
.pill {
  display: inline-flex; align-items: center; gap: 4px;
  padding: 2px 8px; border-radius: 999px;
  font-size: 11px; font-weight: 500;
  background: var(--color-background-tertiary);
  border: 1px solid var(--color-border-primary);
}
.pill.info { background: var(--color-background-info); color: var(--color-text-info); border-color: transparent; }
.pill.success { background: var(--color-background-success); color: var(--color-text-success); border-color: transparent; }
.pill.warning { background: var(--color-background-warning); color: var(--color-text-warning); border-color: transparent; }
.pill.danger { background: var(--color-background-danger); color: var(--color-text-danger); border-color: transparent; }
.pill.btn { cursor: pointer; }
.pill.active { outline: 2px solid var(--color-ring-primary); }
table { width: 100%; border-collapse: collapse; }
th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--color-border-primary); vertical-align: top; }
tr.clickable { cursor: pointer; }
tr.clickable:hover td { background: var(--color-background-tertiary); }
.list { display: flex; flex-direction: column; gap: 6px; max-height: 360px; overflow-y: auto; }
.list-item {
  padding: 8px 10px; border-radius: 8px;
  border: 1px solid var(--color-border-primary);
  background: var(--color-background-tertiary);
  cursor: pointer; text-align: left; width: 100%;
}
.list-item:hover { border-color: var(--color-ring-primary); }
pre.preview-body {
  margin: 8px 0 0; padding: 10px;
  border-radius: 8px;
  background: var(--color-background-primary);
  border: 1px solid var(--color-border-primary);
  white-space: pre-wrap; word-break: break-word;
  max-height: 320px; overflow-y: auto; font-size: 12px;
}
.status-bar {
  font-size: 11.5px; color: var(--color-text-secondary);
  min-height: 18px; margin-bottom: 10px;
}
.cols { display: grid; grid-template-columns: repeat(4, minmax(210px, 1fr)); gap: 10px; align-items: start; }
@media (max-width: 920px) { .cols { grid-template-columns: repeat(2, minmax(210px, 1fr)); } }
@media (max-width: 520px) { .cols { grid-template-columns: 1fr; } }
.lane {
  background: var(--color-background-secondary);
  border: 1px solid var(--color-border-primary);
  border-radius: 10px;
  padding: 10px;
  min-height: 220px;
  display: flex; flex-direction: column; gap: 8px;
  transition: border-color 0.12s ease, background 0.12s ease;
}
.lane.drag-over { border-color: var(--color-ring-primary); background: var(--color-background-tertiary); }
.task-card {
  background: var(--color-background-tertiary);
  border: 1px solid var(--color-border-primary);
  border-radius: 8px; padding: 9px;
  display: flex; flex-direction: column; gap: 6px;
}
.task-card[draggable="true"] { cursor: grab; }
.tabs { display: flex; gap: 6px; margin-bottom: 10px; }
.svg-wrap {
  position: relative; width: 100%; height: 420px;
  background: var(--color-background-primary);
  border: 1px solid var(--color-border-primary);
  border-radius: 9px; overflow: hidden;
}
svg { width: 100%; height: 100%; display: block; cursor: grab; }
svg:active { cursor: grabbing; }
.hidden { display: none !important; }
"#;

const SHARED_BRIDGE_JS: &str = r#"
function createMcpAppBridge(appName, handlers) {
  const inIframe = typeof window !== 'undefined' && window.parent && window.parent !== window;
  let nextId = 1;
  const pending = new Map();
  let hostCapabilities = {};
  let hostContext = {};
  let connected = false;
  let resizeTimer = null;

  function applyTheme(ctx) {
    if (!ctx) return;
    hostContext = ctx;
    if (ctx.theme === 'light' || ctx.theme === 'dark') {
      document.documentElement.setAttribute('data-theme', ctx.theme);
    }
    const vars = ctx.styles && ctx.styles.variables;
    if (vars && typeof vars === 'object') {
      const root = document.documentElement.style;
      for (const [k, v] of Object.entries(vars)) {
        if (typeof k === 'string' && k.startsWith('--') && typeof v === 'string') {
          root.setProperty(k, v);
        }
      }
    }
  }

  function postRaw(msg) {
    if (!inIframe) return;
    window.parent.postMessage(msg, '*');
  }

  function sendNotification(method, params) {
    postRaw({ jsonrpc: '2.0', method, params: params || {} });
  }

  function request(method, params, timeoutMs) {
    if (!inIframe) {
      return Promise.reject(new Error('MCP host bridge unavailable outside iframe'));
    }
    const id = nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error('MCP host request timed out: ' + method));
      }, timeoutMs || 15000);
      pending.set(id, { resolve, reject, timer });
      postRaw({ jsonrpc: '2.0', id, method, params: params || {} });
    });
  }

  window.addEventListener('message', (ev) => {
    if (inIframe && ev.source !== window.parent) return;
    const msg = ev && ev.data;
    if (!msg || typeof msg !== 'object' || msg.jsonrpc !== '2.0') return;

    if (Object.prototype.hasOwnProperty.call(msg, 'id') && !msg.method) {
      const entry = pending.get(msg.id);
      if (!entry) return;
      clearTimeout(entry.timer);
      pending.delete(msg.id);
      if (msg.error) {
        entry.reject(new Error(msg.error.message || 'MCP host error'));
      } else {
        entry.resolve(msg.result);
      }
      return;
    }

    if (msg.method === 'ping' && Object.prototype.hasOwnProperty.call(msg, 'id')) {
      postRaw({ jsonrpc: '2.0', id: msg.id, result: {} });
      return;
    }

    if (msg.method === 'ui/notifications/host-context-changed') {
      applyTheme(msg.params);
      if (handlers && handlers.onHostContext) handlers.onHostContext(hostContext);
    } else if (msg.method === 'ui/notifications/tool-input') {
      if (handlers && handlers.onToolInput) handlers.onToolInput(msg.params || {});
    } else if (msg.method === 'ui/notifications/tool-result') {
      if (handlers && handlers.onToolResult) handlers.onToolResult(msg.params || {});
    } else if (msg.method === 'ui/notifications/tool-cancelled') {
      if (handlers && handlers.onToolCancelled) handlers.onToolCancelled(msg.params || {});
    }
  });

  function reportSize() {
    if (!inIframe || !connected) return;
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      const el = document.documentElement;
      const height = Math.max(220, Math.min(800, Math.ceil(el.scrollHeight || 400)));
      const width = Math.ceil(el.scrollWidth || 640);
      sendNotification('ui/notifications/size-changed', { width, height });
    }, 60);
  }

  async function connect() {
    if (!inIframe) {
      if (handlers && handlers.onReady) handlers.onReady({ standalone: true, capabilities: {} });
      return;
    }
    try {
      const res = await request('ui/initialize', {
        protocolVersion: '2026-01-26',
        appInfo: { name: appName, version: '0.2.0' },
        appCapabilities: {}
      }, 6000);
      hostCapabilities = (res && res.hostCapabilities) || {};
      applyTheme(res && res.hostContext);
      connected = true;
      sendNotification('ui/notifications/initialized', {});
      if (typeof ResizeObserver !== 'undefined') {
        new ResizeObserver(() => reportSize()).observe(document.body);
      }
      reportSize();
      if (handlers && handlers.onReady) handlers.onReady({ standalone: false, capabilities: hostCapabilities, context: hostContext });
    } catch (_err) {
      if (handlers && handlers.onReady) handlers.onReady({ standalone: true, capabilities: {} });
    }
  }

  async function callServerTool(name, args) {
    const res = await request('tools/call', { name, arguments: args || {} }, 25000);
    if (res && res.isError) {
      const txt = res.content && res.content[0] && res.content[0].text;
      throw new Error(txt || ('Tool error: ' + name));
    }
    return res;
  }

  async function sendMessage(text) {
    if (!hostCapabilities || !hostCapabilities.message) return false;
    await request('ui/message', {
      role: 'user',
      content: [{ type: 'text', text }]
    });
    return true;
  }

  async function attachContext(label, text, resourceUri) {
    if (!hostCapabilities || !hostCapabilities.updateModelContext) return false;
    const content = [];
    if (text) {
      content.push({
        type: 'text',
        text,
        _meta: { 'com.google.antigravity/ui': { label: label || 'Vault Context' } }
      });
    }
    if (resourceUri) {
      content.push({
        type: 'resource_link',
        uri: resourceUri,
        name: label || resourceUri,
        title: label || resourceUri
      });
    }
    await request('ui/update-model-context', { content });
    return true;
  }

  return {
    inIframe,
    connect,
    callServerTool,
    sendMessage,
    attachContext,
    getCapabilities: () => hostCapabilities,
    reportSize
  };
}

function el(tag, props, children) {
  const node = document.createElement(tag);
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v === undefined || v === null) continue;
      if (k === 'className') node.className = v;
      else if (k === 'text') node.textContent = String(v);
      else if (k === 'style' && typeof v === 'object') Object.assign(node.style, v);
      else if (k.startsWith('on') && typeof v === 'function') node.addEventListener(k.slice(2).toLowerCase(), v);
      else if (k in node && typeof v === 'boolean') node[k] = v;
      else node.setAttribute(k, String(v));
    }
  }
  if (Array.isArray(children)) {
    for (const c of children) {
      if (c === undefined || c === null) continue;
      node.appendChild(typeof c === 'string' ? document.createTextNode(c) : c);
    }
  }
  return node;
}

function clearEl(node) {
  while (node.firstChild) node.removeChild(node.firstChild);
}
"#;

fn render_interactive_shell<T: Serialize>(
    title: &str,
    initial_data: &T,
    body_markup: &str,
    app_script: &str,
) -> String {
    let esc_title = escape_html(title);
    let data_json = serialize_script_data(initial_data);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <title>{esc_title}</title>\n\
         <style>{SHARED_UI_CSS}</style>\n</head>\n<body>\n\
         {body_markup}\n\
         <script id=\"initial-data\" type=\"application/json\">{data_json}</script>\n\
         <script>{SHARED_BRIDGE_JS}\n{app_script}</script>\n\
         </body>\n</html>"
    )
}

#[derive(Serialize)]
struct DashboardSpaceItem {
    id: String,
    slug: String,
    name: String,
}

#[derive(Serialize)]
struct DashboardProjectItem {
    id: String,
    space_id: String,
    parent_project_id: Option<String>,
    slug: String,
    name: String,
    status: String,
}

#[derive(Serialize)]
struct DashboardNoteItem {
    rel_path: String,
    title: String,
    size: u64,
}

#[derive(Serialize)]
struct DashboardTagItem {
    tag: String,
    count: usize,
}

#[derive(Serialize)]
struct DashboardInitialData {
    vault_name: String,
    vault_hash: String,
    read_only: bool,
    note_count: usize,
    excalidraw_count: usize,
    canvas_count: usize,
    base_count: usize,
    open_tasks_count: usize,
    pending_reminders_count: usize,
    spaces_count: usize,
    projects_count: usize,
    spaces: Vec<DashboardSpaceItem>,
    projects: Vec<DashboardProjectItem>,
    recent: Vec<DashboardNoteItem>,
    top_tags: Vec<DashboardTagItem>,
}

/// Renders the interactive MCP App view for `ui://obsidian-mcp/dashboard`.
pub(crate) fn render_dashboard_app(engine: &VaultEngine, read_only: bool) -> VaultResult<String> {
    let stats = engine.stats();
    let recent = engine
        .recent_files(None, 30)
        .into_iter()
        .map(|f| DashboardNoteItem {
            rel_path: f.rel_path,
            title: f.title,
            size: f.size,
        })
        .collect();
    let top_tags = engine
        .list_tags(None, 30)
        .into_iter()
        .map(|t| DashboardTagItem {
            tag: t.tag,
            count: t.count,
        })
        .collect();

    let (store_stats, spaces, projects) = engine.with_store(|s| {
        let st = s.stats();
        let spaces: Vec<DashboardSpaceItem> = s
            .list_spaces(false)
            .into_iter()
            .take(MAX_UI_LIST_ITEMS)
            .map(|sp| DashboardSpaceItem {
                id: sp.id.clone(),
                slug: sp.slug.clone(),
                name: sp.name.clone(),
            })
            .collect();
        let projects: Vec<DashboardProjectItem> = s
            .list_projects(None, None, None, false)?
            .into_iter()
            .take(MAX_UI_LIST_ITEMS)
            .map(|pr| DashboardProjectItem {
                id: pr.id.clone(),
                space_id: pr.space_id.clone(),
                parent_project_id: pr.parent_project_id.clone(),
                slug: pr.slug.clone(),
                name: pr.name.clone(),
                status: pr.status.as_str().to_string(),
            })
            .collect();
        Ok((st, spaces, projects))
    })?;

    let initial = DashboardInitialData {
        vault_name: stats.vault_name.clone(),
        vault_hash: stats.vault_hash,
        read_only,
        note_count: stats.note_count,
        excalidraw_count: stats.excalidraw_count,
        canvas_count: stats.canvas_count,
        base_count: stats.base_count,
        open_tasks_count: store_stats.open_tasks_count,
        pending_reminders_count: store_stats.pending_reminders_count,
        spaces_count: store_stats.spaces_count,
        projects_count: store_stats.projects_count,
        spaces,
        projects,
        recent,
        top_tags,
    };

    let body = r#"
<div class="header">
  <div>
    <h1 id="vault-title">Workspace Dashboard</h1>
    <div class="row muted">
      <span>Merkle: <code id="vault-hash"></code></span>
      <button id="copy-hash-btn" class="small" type="button">Copy Hash</button>
      <span id="ro-badge" class="pill warning hidden">Read-Only</span>
    </div>
  </div>
  <div class="row">
    <button id="refresh-btn" class="primary" type="button">Refresh</button>
  </div>
</div>
<div id="status-bar" class="status-bar">Ready</div>
<div class="grid" id="stat-grid"></div>
<div class="card" style="margin-bottom:14px">
  <form id="search-form" class="row">
    <input id="search-input" type="search" placeholder="Search vault (hybrid, BM25F, exact, regex)..." style="flex:1;min-width:200px">
    <select id="search-mode">
      <option value="hybrid">Hybrid</option>
      <option value="bm25">BM25F</option>
      <option value="exact">Exact</option>
      <option value="regex">Regex</option>
    </select>
    <button class="primary" type="submit">Search</button>
    <button id="clear-search-btn" type="button" class="hidden">Clear</button>
  </form>
  <div id="tag-chips" class="row" style="margin-top:8px"></div>
</div>
<div class="split">
  <div style="display:flex;flex-direction:column;gap:12px">
    <div class="card">
      <h2>Spaces &amp; Projects</h2>
      <div id="space-chips" class="row" style="margin-bottom:8px"></div>
      <div id="project-list" class="list" style="max-height:200px"></div>
    </div>
    <div class="card">
      <h2 id="notes-heading">Recent Notes</h2>
      <div style="overflow-x:auto">
        <table>
          <thead><tr><th>Note</th><th>Info</th></tr></thead>
          <tbody id="notes-tbody"></tbody>
        </table>
      </div>
    </div>
  </div>
  <div class="card" id="inspector-card">
    <div class="row" style="justify-content:space-between;margin-bottom:8px">
      <h2 id="inspector-title" style="margin:0">Inspector</h2>
      <div class="row" id="inspector-actions"></div>
    </div>
    <div id="inspector-meta" class="muted">Select a note, search hit, or project to inspect.</div>
    <div id="inspector-tags" class="row" style="margin-top:6px"></div>
    <div id="inspector-extra" style="margin-top:8px"></div>
    <pre id="inspector-body" class="preview-body hidden"></pre>
  </div>
</div>
"#;

    let script = r#"
(function() {
  const data = JSON.parse(document.getElementById('initial-data').textContent || '{}');
  let selectedSpaceId = null;
  let searchHits = null;
  let hostState = { standalone: true, capabilities: {} };
  let activeNote = null;
  let activeProject = null;

  const statusBar = document.getElementById('status-bar');
  function setStatus(msg) { statusBar.textContent = msg; }

  const bridge = createMcpAppBridge('obsidian-dashboard', {
    onReady(info) {
      hostState = info;
      setStatus(info.standalone ? 'Standalone preview mode (local filtering)' : 'Connected to MCP host');
      renderInspectorActions();
    },
    onToolResult(res) {
      const sc = res && res.structuredContent;
      if (!sc) return;
      if (sc.vault_hash) data.vault_hash = sc.vault_hash;
      if (sc.stats && typeof sc.stats.note_count === 'number') {
        Object.assign(data, {
          vault_name: sc.stats.vault_name,
          note_count: sc.stats.note_count,
          excalidraw_count: sc.stats.excalidraw_count,
          canvas_count: sc.stats.canvas_count,
          base_count: sc.stats.base_count
        });
      }
      if (Array.isArray(sc.recent)) {
        data.recent = sc.recent.map(r => ({ rel_path: r.rel_path, title: r.title, size: r.size }));
      }
      if (Array.isArray(sc.tags)) data.top_tags = sc.tags;
      if (Array.isArray(sc.hits)) {
        searchHits = sc.hits;
      }
      renderAll();
    }
  });

  function renderStats() {
    document.getElementById('vault-title').textContent = (data.vault_name || 'Vault') + ' Dashboard';
    document.getElementById('vault-hash').textContent = (data.vault_hash || '').slice(0, 16) + '...';
    document.getElementById('ro-badge').classList.toggle('hidden', !data.read_only);
    const grid = document.getElementById('stat-grid');
    clearEl(grid);
    const items = [
      ['Notes', String(data.note_count || 0)],
      ['Visuals / Canvases / Bases', (data.excalidraw_count || 0) + ' / ' + (data.canvas_count || 0) + ' / ' + (data.base_count || 0)],
      ['Open Tasks / Due', (data.open_tasks_count || 0) + ' / ' + (data.pending_reminders_count || 0)],
      ['Spaces / Projects', (data.spaces_count || 0) + ' / ' + (data.projects_count || 0)]
    ];
    for (const [k, v] of items) {
      grid.appendChild(el('div', { className: 'card' }, [
        el('div', { className: 'muted', text: k }),
        el('div', { className: 'stat-val', text: v })
      ]));
    }
  }

  function renderTags() {
    const wrap = document.getElementById('tag-chips');
    clearEl(wrap);
    for (const t of (data.top_tags || []).slice(0, 12)) {
      wrap.appendChild(el('button', {
        type: 'button',
        className: 'pill btn',
        text: '#' + t.tag + ' (' + t.count + ')',
        onClick: () => {
          document.getElementById('search-input').value = '#' + t.tag;
          runSearch('#' + t.tag);
        }
      }));
    }
  }

  function renderSpacesAndProjects() {
    const chips = document.getElementById('space-chips');
    clearEl(chips);
    chips.appendChild(el('button', {
      type: 'button',
      className: 'pill btn' + (selectedSpaceId === null ? ' active info' : ''),
      text: 'All Spaces',
      onClick: () => { selectedSpaceId = null; renderSpacesAndProjects(); }
    }));
    for (const sp of (data.spaces || [])) {
      chips.appendChild(el('button', {
        type: 'button',
        className: 'pill btn' + (selectedSpaceId === sp.id ? ' active info' : ''),
        text: sp.name,
        onClick: () => { selectedSpaceId = sp.id; renderSpacesAndProjects(); }
      }));
    }

    const plist = document.getElementById('project-list');
    clearEl(plist);
    const filtered = (data.projects || []).filter(p => !selectedSpaceId || p.space_id === selectedSpaceId);
    if (filtered.length === 0) {
      plist.appendChild(el('div', { className: 'muted', text: 'No projects in scope.' }));
      return;
    }
    for (const p of filtered) {
      const sp = (data.spaces || []).find(s => s.id === p.space_id);
      const item = el('button', {
        type: 'button',
        className: 'list-item',
        onClick: () => inspectProject(sp ? sp.slug : p.space_id, p)
      }, [
        el('div', { style: { display: 'flex', justifyContent: 'space-between', gap: '8px' } }, [
          el('strong', { text: (p.parent_project_id ? '↳ ' : '') + p.name }),
          el('span', { className: 'pill', text: p.status })
        ]),
        el('div', { className: 'muted', text: (sp ? sp.slug + '/' : '') + p.slug })
      ]);
      plist.appendChild(item);
    }
  }

  function renderNotesTable() {
    const tbody = document.getElementById('notes-tbody');
    const heading = document.getElementById('notes-heading');
    clearEl(tbody);

    if (searchHits !== null) {
      heading.textContent = 'Search Results (' + searchHits.length + ')';
      document.getElementById('clear-search-btn').classList.remove('hidden');
      if (searchHits.length === 0) {
        tbody.appendChild(el('tr', null, [el('td', { colSpan: 2, className: 'muted', text: 'No matching notes.' })]));
        return;
      }
      for (const h of searchHits) {
        const badgeCls = h.confidence === 'high' ? 'success' : (h.confidence === 'medium' ? 'info' : 'warning');
        const tr = el('tr', { className: 'clickable', onClick: () => inspectNote(h.rel_path, h.title) }, [
          el('td', null, [
            el('div', { text: h.title || h.rel_path, style: { fontWeight: '600' } }),
            el('div', { className: 'muted mono', text: h.rel_path + (h.heading_path ? ' › ' + h.heading_path : '') }),
            h.snippet ? el('div', { className: 'muted', text: h.snippet }) : null
          ]),
          el('td', null, [
            el('span', { className: 'pill ' + badgeCls, text: h.confidence + ' (' + Number(h.score || 0).toFixed(2) + ')' })
          ])
        ]);
        tbody.appendChild(tr);
      }
      return;
    }

    heading.textContent = 'Recent Notes (' + (data.recent || []).length + ')';
    document.getElementById('clear-search-btn').classList.add('hidden');
    for (const n of (data.recent || [])) {
      const tr = el('tr', { className: 'clickable', onClick: () => inspectNote(n.rel_path, n.title) }, [
        el('td', null, [
          el('div', { text: n.title || n.rel_path, style: { fontWeight: '600' } }),
          el('div', { className: 'muted mono', text: n.rel_path })
        ]),
        el('td', { className: 'muted', text: n.size + ' B' })
      ]);
      tbody.appendChild(tr);
    }
  }

  function renderInspectorActions() {
    const actions = document.getElementById('inspector-actions');
    clearEl(actions);
    const caps = hostState.capabilities || {};
    if (activeNote) {
      if (caps.updateModelContext) {
        actions.appendChild(el('button', {
          type: 'button', className: 'small', text: 'Attach Note',
          onClick: async () => {
            await bridge.attachContext(activeNote.rel_path, activeNote.content || '', 'obsidian://note/' + encodeURI(activeNote.rel_path));
            setStatus('Attached ' + activeNote.rel_path + ' to next message');
          }
        }));
      }
      if (caps.message) {
        actions.appendChild(el('button', {
          type: 'button', className: 'small primary', text: 'Ask Agent',
          onClick: async () => {
            await bridge.sendMessage('Please inspect note `' + activeNote.rel_path + '` in the vault.');
            setStatus('Sent message referencing ' + activeNote.rel_path);
          }
        }));
      }
    } else if (activeProject && caps.message) {
      actions.appendChild(el('button', {
        type: 'button', className: 'small primary', text: 'Ask Agent About Project',
        onClick: async () => {
          await bridge.sendMessage('Summarize active tasks and scratchpads for project `' + activeProject.slug + '`.');
        }
      }));
    }
  }

  async function inspectNote(relPath, fallbackTitle) {
    activeProject = null;
    activeNote = { rel_path: relPath, title: fallbackTitle || relPath, content: '' };
    document.getElementById('inspector-title').textContent = fallbackTitle || relPath;
    document.getElementById('inspector-meta').textContent = relPath;
    clearEl(document.getElementById('inspector-tags'));
    clearEl(document.getElementById('inspector-extra'));
    const bodyEl = document.getElementById('inspector-body');
    bodyEl.classList.add('hidden');
    renderInspectorActions();

    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      setStatus('Select a note while connected to an MCP host to load full contents');
      return;
    }
    setStatus('Loading ' + relPath + '...');
    try {
      const [outlineRes, fullRes] = await Promise.all([
        bridge.callServerTool('read_note', { path: relPath, view: 'outline' }),
        bridge.callServerTool('read_note', { path: relPath, view: 'full' })
      ]);
      const o = outlineRes.structuredContent && outlineRes.structuredContent.notes && outlineRes.structuredContent.notes[0];
      const f = fullRes.structuredContent && fullRes.structuredContent.notes && fullRes.structuredContent.notes[0];
      activeNote = { rel_path: relPath, title: (f && f.title) || fallbackTitle, content: (f && f.content) || '' };
      document.getElementById('inspector-title').textContent = activeNote.title || relPath;
      document.getElementById('inspector-meta').textContent = relPath + (f && f.size ? ' (' + f.size + ' B)' : '');

      const tagsEl = document.getElementById('inspector-tags');
      clearEl(tagsEl);
      for (const tg of ((o && o.tags) || [])) {
        tagsEl.appendChild(el('span', { className: 'pill', text: '#' + tg }));
      }

      const extraEl = document.getElementById('inspector-extra');
      clearEl(extraEl);
      if (o && Array.isArray(o.headings) && o.headings.length) {
        const hWrap = el('div', { className: 'muted' }, [el('strong', { text: 'Outline: ' })]);
        hWrap.appendChild(document.createTextNode(o.headings.slice(0, 8).map(x => x.title).join(' · ')));
        extraEl.appendChild(hWrap);
      }

      if (f && f.content) {
        bodyEl.textContent = f.content;
        bodyEl.classList.remove('hidden');
      }
      renderInspectorActions();
      setStatus('Loaded ' + relPath);
      bridge.reportSize();
    } catch (err) {
      setStatus('Failed to load note: ' + err.message);
    }
  }

  async function inspectProject(spaceSlug, proj) {
    activeNote = null;
    activeProject = proj;
    document.getElementById('inspector-title').textContent = proj.name;
    document.getElementById('inspector-meta').textContent = spaceSlug + '/' + proj.slug + ' (' + proj.status + ')';
    clearEl(document.getElementById('inspector-tags'));
    const extraEl = document.getElementById('inspector-extra');
    clearEl(extraEl);
    document.getElementById('inspector-body').classList.add('hidden');
    renderInspectorActions();

    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      return;
    }
    setStatus('Loading project brief for ' + proj.name + '...');
    try {
      const res = await bridge.callServerTool('workspace_query', {
        action: 'project_brief',
        space: spaceSlug,
        project: proj.slug
      });
      const brief = res.structuredContent && res.structuredContent.brief;
      if (!brief) { setStatus('No brief returned'); return; }
      extraEl.appendChild(el('div', { className: 'muted', text: 'Active tasks: ' + brief.active_tasks.length + ' · Scratchpad tokens: ' + brief.total_scratchpad_tokens }));
      if (brief.active_tasks.length) {
        extraEl.appendChild(el('h3', { text: 'Open Tasks', style: { marginTop: '10px' } }));
        for (const t of brief.active_tasks.slice(0, 8)) {
          extraEl.appendChild(el('div', { className: 'pill', style: { margin: '2px 4px 2px 0' }, text: '[' + t.status + '] ' + t.title }));
        }
      }
      const pads = (brief.pinned_scratchpads || []).concat(brief.recent_scratchpads || []);
      if (pads.length) {
        extraEl.appendChild(el('h3', { text: 'Scratchpads', style: { marginTop: '10px' } }));
        for (const p of pads.slice(0, 6)) {
          extraEl.appendChild(el('div', { className: 'muted', text: '• ' + p.title + ' (' + p.kind + ')' }));
        }
      }
      setStatus('Loaded project brief: ' + proj.name);
      bridge.reportSize();
    } catch (err) {
      setStatus('Project brief error: ' + err.message);
    }
  }

  async function runSearch(query) {
    const q = (query || '').trim();
    if (!q) { searchHits = null; renderNotesTable(); return; }
    const mode = document.getElementById('search-mode').value;
    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      const lower = q.toLowerCase();
      searchHits = (data.recent || [])
        .filter(n => n.rel_path.toLowerCase().includes(lower) || (n.title || '').toLowerCase().includes(lower))
        .map(n => ({ rel_path: n.rel_path, title: n.title, score: 1, confidence: 'high', heading_path: '', snippet: '' }));
      renderNotesTable();
      setStatus('Filtered recent notes locally for "' + q + '"');
      return;
    }
    setStatus('Searching vault (' + mode + ')...');
    try {
      const res = await bridge.callServerTool('search_vault', { query: q, mode, limit: 20, include_snippets: true });
      searchHits = (res.structuredContent && res.structuredContent.hits) || [];
      renderNotesTable();
      setStatus('Found ' + searchHits.length + ' match(es) for "' + q + '"');
      bridge.reportSize();
    } catch (err) {
      setStatus('Search failed: ' + err.message);
    }
  }

  async function refreshDashboard() {
    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      renderAll();
      return;
    }
    setStatus('Refreshing workspace & index...');
    try {
      const [statsRes, recentRes, tagsRes, storeRes, spacesRes, projRes] = await Promise.all([
        bridge.callServerTool('vault_overview', { mode: 'stats' }),
        bridge.callServerTool('vault_overview', { mode: 'recent', limit: 30 }),
        bridge.callServerTool('vault_overview', { mode: 'tags', limit: 30 }),
        bridge.callServerTool('workspace_query', { action: 'store_stats' }),
        bridge.callServerTool('workspace_query', { action: 'list_spaces' }),
        bridge.callServerTool('workspace_query', { action: 'list_projects' })
      ]);
      const vs = statsRes.structuredContent && statsRes.structuredContent.stats;
      if (vs) Object.assign(data, vs);
      if (recentRes.structuredContent && Array.isArray(recentRes.structuredContent.recent)) {
        data.recent = recentRes.structuredContent.recent.map(r => ({ rel_path: r.rel_path, title: r.title, size: r.size }));
      }
      if (tagsRes.structuredContent && Array.isArray(tagsRes.structuredContent.tags)) {
        data.top_tags = tagsRes.structuredContent.tags;
      }
      const ss = storeRes.structuredContent && storeRes.structuredContent.stats;
      if (ss) Object.assign(data, ss);
      if (spacesRes.structuredContent && Array.isArray(spacesRes.structuredContent.spaces)) {
        data.spaces = spacesRes.structuredContent.spaces;
      }
      if (projRes.structuredContent && Array.isArray(projRes.structuredContent.projects)) {
        data.projects = projRes.structuredContent.projects;
      }
      renderAll();
      setStatus('Refreshed at ' + new Date().toLocaleTimeString());
    } catch (err) {
      setStatus('Refresh failed: ' + err.message);
    }
  }

  function renderAll() {
    renderStats();
    renderTags();
    renderSpacesAndProjects();
    renderNotesTable();
    renderInspectorActions();
    bridge.reportSize();
  }

  document.getElementById('search-form').addEventListener('submit', (e) => {
    e.preventDefault();
    runSearch(document.getElementById('search-input').value);
  });
  document.getElementById('clear-search-btn').addEventListener('click', () => {
    document.getElementById('search-input').value = '';
    searchHits = null;
    renderNotesTable();
  });
  document.getElementById('refresh-btn').addEventListener('click', refreshDashboard);
  document.getElementById('copy-hash-btn').addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(data.vault_hash || ''); setStatus('Copied Merkle hash'); }
    catch (_e) { setStatus(data.vault_hash || ''); }
  });

  renderAll();
  bridge.connect();
})();
"#;

    Ok(render_interactive_shell(
        "Obsidian Workspace Dashboard",
        &initial,
        body,
        script,
    ))
}

#[derive(Serialize)]
struct BoardSpaceItem {
    id: String,
    slug: String,
    name: String,
}

#[derive(Serialize)]
struct BoardProjectItem {
    id: String,
    space_id: String,
    slug: String,
    name: String,
}

#[derive(Serialize)]
struct BoardTaskItem {
    id: String,
    title: String,
    description: Option<String>,
    status: String,
    priority: String,
    space_id: Option<String>,
    project_id: Option<String>,
    note_ref: Option<String>,
    tags: Vec<String>,
    due_at_ms: Option<i64>,
    active_secs: u64,
    started_at_ms: Option<i64>,
}

#[derive(Serialize)]
struct BoardInitialData {
    vault_name: String,
    vault_hash: String,
    read_only: bool,
    spaces: Vec<BoardSpaceItem>,
    projects: Vec<BoardProjectItem>,
    tasks: Vec<BoardTaskItem>,
}

/// Renders the interactive MCP App view for `ui://obsidian-mcp/board`.
pub(crate) fn render_board_app(engine: &VaultEngine, read_only: bool) -> VaultResult<String> {
    let vault_name = engine.descriptor().name.clone();
    let vault_hash = engine.vault_hash();
    let now_ms = now_epoch_ms();

    let (spaces, projects, tasks) = engine.with_store(|s| {
        let spaces: Vec<BoardSpaceItem> = s
            .list_spaces(false)
            .into_iter()
            .take(MAX_UI_LIST_ITEMS)
            .map(|sp| BoardSpaceItem {
                id: sp.id.clone(),
                slug: sp.slug.clone(),
                name: sp.name.clone(),
            })
            .collect();
        let projects: Vec<BoardProjectItem> = s
            .list_projects(None, None, None, false)?
            .into_iter()
            .take(MAX_UI_LIST_ITEMS)
            .map(|pr| BoardProjectItem {
                id: pr.id.clone(),
                space_id: pr.space_id.clone(),
                slug: pr.slug.clone(),
                name: pr.name.clone(),
            })
            .collect();
        let tasks: Vec<BoardTaskItem> = s
            .list_tasks(None, None, None, None, None, None, false)?
            .into_iter()
            .filter(|t| t.status != TaskStatus::Cancelled)
            .take(MAX_UI_TASKS)
            .map(|t| BoardTaskItem {
                id: t.id.clone(),
                title: t.title.clone(),
                description: t.description.clone(),
                status: t.status.as_str().to_string(),
                priority: t.priority.as_str().to_string(),
                space_id: t.space_id.clone(),
                project_id: t.project_id.clone(),
                note_ref: t.note_ref.clone(),
                tags: t.tags.clone(),
                due_at_ms: t.due_at_ms,
                active_secs: t.effective_active_secs(now_ms),
                started_at_ms: t.started_at_ms,
            })
            .collect();
        Ok((spaces, projects, tasks))
    })?;

    let initial = BoardInitialData {
        vault_name,
        vault_hash,
        read_only,
        spaces,
        projects,
        tasks,
    };

    let body = r#"
<div class="header">
  <div>
    <h1 id="board-title">Kanban Task Board</h1>
    <div class="row muted">
      <span id="board-counts"></span>
      <span id="board-ro" class="pill warning hidden">Read-Only</span>
    </div>
  </div>
  <div class="row">
    <button id="sync-btn" type="button">Sync Obsidian Boards</button>
    <button id="refresh-btn" class="primary" type="button">Refresh</button>
  </div>
</div>
<div id="status-bar" class="status-bar">Ready</div>
<div class="card" style="margin-bottom:12px">
  <div class="row" style="margin-bottom:8px">
    <input id="filter-q" type="search" placeholder="Filter tasks..." style="flex:1;min-width:160px">
    <select id="filter-space"><option value="">All spaces</option></select>
    <select id="filter-project"><option value="">All projects</option></select>
    <select id="filter-priority">
      <option value="">All priorities</option>
      <option value="urgent">Urgent</option>
      <option value="high">High</option>
      <option value="medium">Medium</option>
      <option value="low">Low</option>
    </select>
  </div>
  <form id="create-form" class="row">
    <input id="new-title" type="text" placeholder="Quick add task..." required style="flex:1;min-width:180px">
    <select id="new-priority">
      <option value="medium">Medium</option>
      <option value="high">High</option>
      <option value="urgent">Urgent</option>
      <option value="low">Low</option>
    </select>
    <select id="new-space"><option value="">Inbox (no space)</option></select>
    <select id="new-project"><option value="">No project</option></select>
    <button class="primary" type="submit">Add Task</button>
  </form>
</div>
<div class="cols" id="kanban-cols"></div>
<div id="note-modal" class="card hidden" style="margin-top:12px">
  <div class="row" style="justify-content:space-between">
    <h2 id="note-modal-title" style="margin:0">Linked Note</h2>
    <button id="close-note-btn" class="small" type="button">Close</button>
  </div>
  <pre id="note-modal-body" class="preview-body"></pre>
</div>
"#;

    let script = r#"
(function() {
  const data = JSON.parse(document.getElementById('initial-data').textContent || '{}');
  let hostState = { standalone: true, capabilities: {} };
  let draggedTaskId = null;
  let lastRenderEpoch = Math.floor(Date.now() / 1000);

  const COLUMNS = [
    { key: 'todo', label: 'Todo', cls: '' },
    { key: 'in_progress', label: 'In Progress', cls: 'info' },
    { key: 'blocked', label: 'Blocked', cls: 'danger' },
    { key: 'done', label: 'Done', cls: 'success' }
  ];

  const statusBar = document.getElementById('status-bar');
  function setStatus(msg) { statusBar.textContent = msg; }

  function canMutate() {
    return !data.read_only && !hostState.standalone && hostState.capabilities && hostState.capabilities.serverTools;
  }

  const bridge = createMcpAppBridge('obsidian-kanban', {
    onReady(info) {
      hostState = info;
      document.getElementById('sync-btn').classList.toggle('hidden', !canMutate());
      document.getElementById('create-form').classList.toggle('hidden', !canMutate());
      setStatus(info.standalone ? 'Standalone preview (filtering active; connect to MCP host to edit tasks)' : 'Connected to MCP host');
      renderBoard();
    },
    onToolResult(res) {
      const sc = res && res.structuredContent;
      if (!sc) return;
      if (Array.isArray(sc.tasks)) {
        data.tasks = sc.tasks.filter(t => t.status !== 'cancelled');
        lastRenderEpoch = Math.floor(Date.now() / 1000);
        renderBoard();
      } else if (sc.task && sc.task.id) {
        const idx = (data.tasks || []).findIndex(t => t.id === sc.task.id);
        if (sc.task.status === 'cancelled' || sc.task.deleted) {
          if (idx >= 0) data.tasks.splice(idx, 1);
        } else if (idx >= 0) {
          data.tasks[idx] = sc.task;
        } else {
          data.tasks.unshift(sc.task);
        }
        lastRenderEpoch = Math.floor(Date.now() / 1000);
        renderBoard();
      }
    }
  });

  function formatDuration(secs) {
    const s = Math.max(0, Math.floor(secs || 0));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const rem = s % 60;
    if (h > 0) return h + 'h ' + m + 'm';
    if (m > 0) return m + 'm ' + rem + 's';
    return rem + 's';
  }

  function populateSelectors() {
    const fSpace = document.getElementById('filter-space');
    const nSpace = document.getElementById('new-space');
    const fProj = document.getElementById('filter-project');
    const nProj = document.getElementById('new-project');

    const prevFSpace = fSpace.value;
    const prevNSpace = nSpace.value;
    clearEl(fSpace); fSpace.appendChild(el('option', { value: '', text: 'All spaces' }));
    clearEl(nSpace); nSpace.appendChild(el('option', { value: '', text: 'Inbox (no space)' }));
    for (const sp of (data.spaces || [])) {
      fSpace.appendChild(el('option', { value: sp.id, text: sp.name }));
      nSpace.appendChild(el('option', { value: sp.slug, text: sp.name }));
    }
    fSpace.value = prevFSpace;
    nSpace.value = prevNSpace;

    const prevFProj = fProj.value;
    const prevNProj = nProj.value;
    clearEl(fProj); fProj.appendChild(el('option', { value: '', text: 'All projects' }));
    clearEl(nProj); nProj.appendChild(el('option', { value: '', text: 'No project' }));
    for (const pr of (data.projects || [])) {
      const sp = (data.spaces || []).find(s => s.id === pr.space_id);
      const label = (sp ? sp.slug + '/' : '') + pr.name;
      fProj.appendChild(el('option', { value: pr.id, text: label }));
      if (!nSpace.value || (sp && sp.slug === nSpace.value)) {
        nProj.appendChild(el('option', { value: pr.slug, text: label }));
      }
    }
    fProj.value = prevFProj;
    if (Array.from(nProj.options).some(o => o.value === prevNProj)) nProj.value = prevNProj;
  }

  function filteredTasks() {
    const q = document.getElementById('filter-q').value.trim().toLowerCase();
    const sp = document.getElementById('filter-space').value;
    const pr = document.getElementById('filter-project').value;
    const prio = document.getElementById('filter-priority').value;
    return (data.tasks || []).filter(t => {
      if (sp && t.space_id !== sp) return false;
      if (pr && t.project_id !== pr) return false;
      if (prio && t.priority !== prio) return false;
      if (q) {
        const hay = ((t.title || '') + ' ' + (t.description || '') + ' ' + (t.note_ref || '') + ' ' + (t.tags || []).join(' ')).toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }

  async function transitionTask(taskId, targetStatus) {
    if (!canMutate()) return;
    setStatus('Moving task ' + taskId + ' to ' + targetStatus + '...');
    try {
      const res = await bridge.callServerTool('manage_tasks', {
        action: 'transition_task',
        task_id: taskId,
        status: targetStatus
      });
      const updated = res.structuredContent && res.structuredContent.task;
      if (updated) {
        const idx = data.tasks.findIndex(t => t.id === updated.id);
        if (idx >= 0) data.tasks[idx] = updated;
        lastRenderEpoch = Math.floor(Date.now() / 1000);
        renderBoard();
      } else {
        await refreshTasks();
      }
      setStatus('Moved task to ' + targetStatus);
    } catch (err) {
      setStatus('Transition failed: ' + err.message);
    }
  }

  async function previewNote(relPath) {
    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) return;
    setStatus('Loading ' + relPath + '...');
    try {
      const res = await bridge.callServerTool('read_note', { path: relPath, view: 'full' });
      const n = res.structuredContent && res.structuredContent.notes && res.structuredContent.notes[0];
      document.getElementById('note-modal-title').textContent = relPath;
      document.getElementById('note-modal-body').textContent = (n && n.content) || '(empty note)';
      document.getElementById('note-modal').classList.remove('hidden');
      setStatus('Loaded ' + relPath);
      bridge.reportSize();
    } catch (err) {
      setStatus('Failed to load note: ' + err.message);
    }
  }

  function renderBoard() {
    document.getElementById('board-title').textContent = (data.vault_name || 'Vault') + ' Kanban Board';
    document.getElementById('board-ro').classList.toggle('hidden', !data.read_only);
    document.getElementById('sync-btn').classList.toggle('hidden', !canMutate());
    document.getElementById('create-form').classList.toggle('hidden', !canMutate());

    const visible = filteredTasks();
    const counts = { todo: 0, in_progress: 0, blocked: 0, done: 0 };
    for (const t of visible) if (counts[t.status] !== undefined) counts[t.status]++;
    document.getElementById('board-counts').textContent =
      counts.todo + ' Todo · ' + counts.in_progress + ' In Progress · ' + counts.blocked + ' Blocked · ' + counts.done + ' Done';

    const container = document.getElementById('kanban-cols');
    clearEl(container);
    const mutable = canMutate();
    const caps = hostState.capabilities || {};

    for (const col of COLUMNS) {
      const colTasks = visible.filter(t => t.status === col.key);
      const lane = el('div', { className: 'lane' });
      if (mutable) {
        lane.addEventListener('dragover', (e) => { e.preventDefault(); lane.classList.add('drag-over'); });
        lane.addEventListener('dragleave', () => lane.classList.remove('drag-over'));
        lane.addEventListener('drop', (e) => {
          e.preventDefault();
          lane.classList.remove('drag-over');
          const tid = draggedTaskId || (e.dataTransfer && e.dataTransfer.getData('text/plain'));
          if (tid) transitionTask(tid, col.key);
          draggedTaskId = null;
        });
      }

      lane.appendChild(el('div', { className: 'row', style: { justifyContent: 'space-between' } }, [
        el('span', { className: 'pill ' + col.cls, text: col.label + ' (' + colTasks.length + ')' })
      ]));

      if (colTasks.length === 0) {
        lane.appendChild(el('div', { className: 'muted', text: 'No tasks' }));
      }

      for (const t of colTasks) {
        const prioCls = t.priority === 'urgent' ? 'danger' : (t.priority === 'high' ? 'warning' : (t.priority === 'medium' ? 'info' : ''));
        const elapsed = Number(t.active_secs || 0) + (t.status === 'in_progress' ? Math.max(0, Math.floor(Date.now() / 1000) - lastRenderEpoch) : 0);
        const card = el('div', {
          className: 'task-card',
          draggable: mutable ? 'true' : 'false'
        });
        if (mutable) {
          card.addEventListener('dragstart', (e) => {
            draggedTaskId = t.id;
            if (e.dataTransfer) e.dataTransfer.setData('text/plain', t.id);
          });
        }

        const pr = (data.projects || []).find(p => p.id === t.project_id);
        card.appendChild(el('div', { className: 'row', style: { justifyContent: 'space-between' } }, [
          el('span', { className: 'pill ' + prioCls, text: t.priority }),
          el('span', {
            className: 'muted',
            'data-task-timer': t.status === 'in_progress' ? t.id : null,
            'data-base-secs': t.status === 'in_progress' ? String(t.active_secs || 0) : null,
            text: elapsed > 0 || t.status === 'in_progress' ? '⏱ ' + formatDuration(elapsed) : ''
          })
        ]));
        card.appendChild(el('strong', { text: t.title }));
        if (t.description) card.appendChild(el('div', { className: 'muted', text: t.description }));

        const metaRow = el('div', { className: 'row' });
        if (pr) metaRow.appendChild(el('span', { className: 'pill', text: pr.name }));
        if (t.note_ref) {
          metaRow.appendChild(el('button', {
            type: 'button', className: 'small', text: '📄 ' + t.note_ref,
            onClick: () => previewNote(t.note_ref)
          }));
        }
        if (metaRow.childNodes.length) card.appendChild(metaRow);

        const btnRow = el('div', { className: 'row' });
        if (mutable) {
          if (t.status !== 'in_progress') {
            btnRow.appendChild(el('button', { type: 'button', className: 'small primary', text: 'Start', onClick: () => transitionTask(t.id, 'in_progress') }));
          } else {
            btnRow.appendChild(el('button', { type: 'button', className: 'small', text: 'Pause', onClick: () => transitionTask(t.id, 'todo') }));
          }
          if (t.status !== 'blocked') {
            btnRow.appendChild(el('button', { type: 'button', className: 'small', text: 'Block', onClick: () => transitionTask(t.id, 'blocked') }));
          }
          if (t.status !== 'done') {
            btnRow.appendChild(el('button', { type: 'button', className: 'small', text: 'Done', onClick: () => transitionTask(t.id, 'done') }));
          } else {
            btnRow.appendChild(el('button', { type: 'button', className: 'small', text: 'Reopen', onClick: () => transitionTask(t.id, 'todo') }));
          }
        }
        if (caps.updateModelContext) {
          btnRow.appendChild(el('button', {
            type: 'button', className: 'small', text: 'Attach',
            onClick: () => bridge.attachContext(t.title, 'Task ' + t.id + ' [' + t.status + ']: ' + t.title, null)
          }));
        }
        if (caps.message) {
          btnRow.appendChild(el('button', {
            type: 'button', className: 'small', text: 'Ask',
            onClick: () => bridge.sendMessage('Help me work on task `' + t.id + '` ("' + t.title + '").')
          }));
        }
        if (btnRow.childNodes.length) card.appendChild(btnRow);
        lane.appendChild(card);
      }
      container.appendChild(lane);
    }
    bridge.reportSize();
  }

  async function refreshTasks() {
    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      renderBoard();
      return;
    }
    setStatus('Refreshing tasks...');
    try {
      const [tasksRes, spacesRes, projRes] = await Promise.all([
        bridge.callServerTool('tasks_and_reminders', { action: 'list_tasks', limit: 200 }),
        bridge.callServerTool('workspace_query', { action: 'list_spaces' }),
        bridge.callServerTool('workspace_query', { action: 'list_projects' })
      ]);
      if (tasksRes.structuredContent && Array.isArray(tasksRes.structuredContent.tasks)) {
        data.tasks = tasksRes.structuredContent.tasks.filter(t => t.status !== 'cancelled');
      }
      if (spacesRes.structuredContent && Array.isArray(spacesRes.structuredContent.spaces)) {
        data.spaces = spacesRes.structuredContent.spaces;
      }
      if (projRes.structuredContent && Array.isArray(projRes.structuredContent.projects)) {
        data.projects = projRes.structuredContent.projects;
      }
      lastRenderEpoch = Math.floor(Date.now() / 1000);
      populateSelectors();
      renderBoard();
      setStatus('Refreshed ' + data.tasks.length + ' task(s)');
    } catch (err) {
      setStatus('Refresh failed: ' + err.message);
    }
  }

  document.getElementById('create-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!canMutate()) return;
    const title = document.getElementById('new-title').value.trim();
    if (!title) return;
    const priority = document.getElementById('new-priority').value;
    const space = document.getElementById('new-space').value || undefined;
    const project = document.getElementById('new-project').value || undefined;
    setStatus('Creating task...');
    try {
      await bridge.callServerTool('manage_tasks', { action: 'create_task', title, priority, space, project });
      document.getElementById('new-title').value = '';
      await refreshTasks();
    } catch (err) {
      setStatus('Create failed: ' + err.message);
    }
  });

  document.getElementById('sync-btn').addEventListener('click', async () => {
    if (!canMutate()) return;
    setStatus('Syncing projections with Obsidian Markdown & Canvas boards...');
    try {
      await bridge.callServerTool('manage_workspace', { action: 'sync_projections' });
      await refreshTasks();
      setStatus('Boards synced');
    } catch (err) {
      setStatus('Sync failed: ' + err.message);
    }
  });

  document.getElementById('refresh-btn').addEventListener('click', refreshTasks);
  document.getElementById('close-note-btn').addEventListener('click', () => {
    document.getElementById('note-modal').classList.add('hidden');
  });
  for (const id of ['filter-q', 'filter-space', 'filter-project', 'filter-priority']) {
    document.getElementById(id).addEventListener('input', renderBoard);
    document.getElementById(id).addEventListener('change', renderBoard);
  }
  document.getElementById('new-space').addEventListener('change', populateSelectors);

  populateSelectors();
  renderBoard();
  setInterval(() => {
    const delta = Math.max(0, Math.floor(Date.now() / 1000) - lastRenderEpoch);
    for (const timerEl of document.querySelectorAll('[data-task-timer]')) {
      const base = Number(timerEl.getAttribute('data-base-secs') || 0);
      timerEl.textContent = '⏱ ' + formatDuration(base + delta);
    }
  }, 1000);
  bridge.connect();
})();
"#;

    Ok(render_interactive_shell(
        "Obsidian Kanban Board",
        &initial,
        body,
        script,
    ))
}

#[derive(Serialize)]
struct GraphHubItem {
    rel_path: String,
    in_degree: usize,
    out_degree: usize,
    total_degree: usize,
}

#[derive(Serialize)]
struct GraphCanvasNode {
    id: String,
    kind: String,
    in_degree: usize,
    out_degree: usize,
    total_degree: usize,
}

#[derive(Serialize)]
struct GraphCanvasEdge {
    from: String,
    to: String,
}

#[derive(Serialize)]
struct GraphSuggestionItem {
    rel_path: String,
    reason: String,
}

#[derive(Serialize)]
struct GraphUnresolvedItem {
    source_path: String,
    target: String,
    line: usize,
    suggestions: Vec<GraphSuggestionItem>,
}

#[derive(Serialize)]
struct GraphInitialData {
    vault_name: String,
    vault_hash: String,
    read_only: bool,
    total_hubs: usize,
    total_orphans: usize,
    total_unresolved: usize,
    hubs: Vec<GraphHubItem>,
    graph_nodes: Vec<GraphCanvasNode>,
    graph_edges: Vec<GraphCanvasEdge>,
    orphans: Vec<String>,
    unresolved: Vec<GraphUnresolvedItem>,
}

fn doc_kind_label(kind: Option<DocKind>) -> &'static str {
    match kind {
        Some(DocKind::Markdown) => "markdown",
        Some(DocKind::Excalidraw) => "excalidraw",
        Some(DocKind::Canvas) => "canvas",
        Some(DocKind::Base) => "base",
        None => "markdown",
    }
}

/// Renders the interactive MCP App view for `ui://obsidian-mcp/graph`.
pub(crate) fn render_graph_app(engine: &VaultEngine, read_only: bool) -> String {
    let stats = engine.stats();
    let (hubs_raw, total_hubs) = engine.hubs_with_total(MAX_UI_GRAPH_NODES);
    let all_orphans = engine.orphans();
    let total_orphans = all_orphans.len();
    let orphans: Vec<String> = all_orphans.into_iter().take(MAX_UI_LIST_ITEMS).collect();
    let all_unresolved = engine.unresolved();
    let total_unresolved = all_unresolved.len();
    let unresolved: Vec<GraphUnresolvedItem> = all_unresolved
        .into_iter()
        .take(MAX_UI_LIST_ITEMS)
        .map(|u| GraphUnresolvedItem {
            source_path: u.source_path,
            target: u.target,
            line: u.line,
            suggestions: u
                .suggestions
                .into_iter()
                .take(3)
                .map(|s| GraphSuggestionItem {
                    rel_path: s.rel_path,
                    reason: s.reason,
                })
                .collect(),
        })
        .collect();

    let node_set: HashSet<String> = hubs_raw.iter().map(|h| h.rel_path.clone()).collect();
    let graph_nodes: Vec<GraphCanvasNode> = hubs_raw
        .iter()
        .map(|h| GraphCanvasNode {
            id: h.rel_path.clone(),
            kind: doc_kind_label(engine.get_doc(&h.rel_path).map(|d| d.kind)).to_string(),
            in_degree: h.in_degree,
            out_degree: h.out_degree,
            total_degree: h.total_degree,
        })
        .collect();

    let mut edge_seen = BTreeMap::<(String, String), ()>::new();
    let mut graph_edges = Vec::new();
    'edge_loop: for h in &hubs_raw {
        if let Ok(outlinks) = engine.outlinks(&h.rel_path) {
            for ol in outlinks {
                if let Some(dst) = ol.resolved_path
                    && dst != h.rel_path
                    && node_set.contains(&dst)
                    && edge_seen
                        .insert((h.rel_path.clone(), dst.clone()), ())
                        .is_none()
                {
                    graph_edges.push(GraphCanvasEdge {
                        from: h.rel_path.clone(),
                        to: dst,
                    });
                    if graph_edges.len() >= MAX_UI_GRAPH_EDGES {
                        break 'edge_loop;
                    }
                }
            }
        }
    }

    let hubs: Vec<GraphHubItem> = hubs_raw
        .into_iter()
        .take(30)
        .map(|h| GraphHubItem {
            rel_path: h.rel_path,
            in_degree: h.in_degree,
            out_degree: h.out_degree,
            total_degree: h.total_degree,
        })
        .collect();

    let initial = GraphInitialData {
        vault_name: stats.vault_name,
        vault_hash: stats.vault_hash,
        read_only,
        total_hubs,
        total_orphans,
        total_unresolved,
        hubs,
        graph_nodes,
        graph_edges,
        orphans,
        unresolved,
    };

    let body = r#"
<div class="header">
  <div>
    <h1 id="graph-title">Knowledge Graph Explorer</h1>
    <div class="row muted">
      <span id="graph-summary"></span>
    </div>
  </div>
  <div class="row">
    <input id="filter-input" type="search" placeholder="Filter nodes, orphans, or broken links...">
    <button id="refresh-btn" class="primary" type="button">Refresh</button>
  </div>
</div>
<div id="status-bar" class="status-bar">Click a node to explore its neighborhood or drag to rearrange.</div>
<div class="tabs">
  <button id="tab-graph" class="pill btn active info" type="button">Graph &amp; Hubs</button>
  <button id="tab-orphans" class="pill btn" type="button">Orphans</button>
  <button id="tab-unresolved" class="pill btn" type="button">Unresolved Links</button>
</div>
<div id="view-graph" class="split">
  <div class="card">
    <div class="row" style="justify-content:space-between;margin-bottom:8px">
      <span class="muted">Interactive Subgraph (drag nodes, scroll to zoom)</span>
      <div class="row">
        <button id="zoom-in" class="small" type="button">+</button>
        <button id="zoom-out" class="small" type="button">−</button>
        <button id="zoom-reset" class="small" type="button">Reset</button>
      </div>
    </div>
    <div class="svg-wrap">
      <svg id="graph-svg" viewBox="-320 -210 640 420"></svg>
    </div>
    <h2 style="margin-top:12px">Hubs</h2>
    <table>
      <thead><tr><th>Path</th><th>In</th><th>Out</th><th>Total</th></tr></thead>
      <tbody id="hubs-tbody"></tbody>
    </table>
  </div>
  <div class="card">
    <div class="row" style="justify-content:space-between;margin-bottom:8px">
      <h2 id="node-title" style="margin:0">Node Inspector</h2>
      <div id="node-actions" class="row"></div>
    </div>
    <div id="node-meta" class="muted">Click any node in the graph or hub table.</div>
    <div id="node-links" style="margin-top:10px"></div>
  </div>
</div>
<div id="view-orphans" class="card hidden">
  <h2>Orphan Notes</h2>
  <div id="orphans-list" class="list"></div>
</div>
<div id="view-unresolved" class="card hidden">
  <h2>Unresolved Links &amp; Repair Suggestions</h2>
  <div id="unresolved-list" class="list"></div>
</div>
"#;

    let script = r#"
(function() {
  const data = JSON.parse(document.getElementById('initial-data').textContent || '{}');
  let hostState = { standalone: true, capabilities: {} };
  let activeTab = 'graph';
  let selectedNode = null;
  let hoveredNode = null;
  let nodesState = [];
  let edgesState = [];
  let pan = { x: 0, y: 0, scale: 1 };
  let dragNode = null;
  let panDrag = null;

  const statusBar = document.getElementById('status-bar');
  function setStatus(msg) { statusBar.textContent = msg; }

  const bridge = createMcpAppBridge('obsidian-graph', {
    onReady(info) {
      hostState = info;
      renderNodeInspectorActions();
      bridge.reportSize();
    },
    onToolResult(res) {
      const sc = res && res.structuredContent;
      if (!sc) return;
      if (sc.neighborhood && Array.isArray(sc.neighborhood.nodes)) {
        edgesState = (sc.neighborhood.edges || []).map(e => ({ from: e.from, to: e.to }));
        initLayout(sc.neighborhood.nodes.map(n => ({
          id: n.rel_path, kind: 'markdown', in_degree: n.in_degree, out_degree: n.out_degree,
          total_degree: (n.in_degree || 0) + (n.out_degree || 0)
        })), edgesState);
        selectedNode = sc.neighborhood.center;
        drawSvg();
      } else if (Array.isArray(sc.hubs)) {
        data.hubs = sc.hubs;
        if (sc.total_count !== undefined) data.total_hubs = sc.total_count;
        renderTables();
      } else if (Array.isArray(sc.orphans)) {
        data.orphans = sc.orphans;
        if (sc.total_count !== undefined) data.total_orphans = sc.total_count;
        renderTables();
      } else if (Array.isArray(sc.unresolved)) {
        data.unresolved = sc.unresolved;
        if (sc.total_count !== undefined) data.total_unresolved = sc.total_count;
        renderTables();
      }
    }
  });

  function kindColor(kind) {
    if (kind === 'excalidraw') return '#f59e0b';
    if (kind === 'canvas') return '#10b981';
    if (kind === 'base') return '#a855f7';
    return '#38bdf8';
  }

  function fitGraphToView() {
    if (!nodesState.length) {
      pan = { x: 0, y: 0, scale: 1 };
      return;
    }
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const n of nodesState) {
      if (n.x < minX) minX = n.x;
      if (n.x > maxX) maxX = n.x;
      if (n.y < minY) minY = n.y;
      if (n.y > maxY) maxY = n.y;
    }
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    const spanX = Math.max(140, (maxX - minX) + 90);
    const spanY = Math.max(100, (maxY - minY) + 80);
    pan.scale = Math.max(0.35, Math.min(1.6, Math.min(640 / spanX, 420 / spanY)));
    pan.x = -cx;
    pan.y = -cy;
  }

  function initLayout(nodes, edges) {
    const nCount = nodes.length;
    nodesState = nodes.map((n, i) => {
      const angle = i * 2.399963229728653;
      const radius = i === 0 && nCount > 3 ? 20 : 85 + Math.sqrt(i + 1) * 48;
      return {
        ...n,
        x: Math.cos(angle) * radius,
        y: Math.sin(angle) * radius,
        vx: 0,
        vy: 0
      };
    });
    edgesState = edges || [];
    const byId = new Map(nodesState.map(n => [n.id, n]));
    const REST = 92;
    for (let iter = 0; iter < 160; iter++) {
      for (let i = 0; i < nodesState.length; i++) {
        for (let j = i + 1; j < nodesState.length; j++) {
          const a = nodesState[i], b = nodesState[j];
          const dx = a.x - b.x || 0.1, dy = a.y - b.y || 0.1;
          const d2 = dx * dx + dy * dy + 120;
          const f = 14000 / d2;
          const dist = Math.sqrt(d2);
          const fx = (dx / dist) * f, fy = (dy / dist) * f;
          a.vx += fx; a.vy += fy; b.vx -= fx; b.vy -= fy;
        }
      }
      for (const e of edgesState) {
        const a = byId.get(e.from), b = byId.get(e.to);
        if (!a || !b) continue;
        const dx = b.x - a.x, dy = b.y - a.y;
        const dist = Math.hypot(dx, dy) || 0.1;
        const sf = (dist - REST) * 0.055;
        const fx = (dx / dist) * sf, fy = (dy / dist) * sf;
        a.vx += fx; a.vy += fy;
        b.vx -= fx; b.vy -= fy;
      }
      for (const n of nodesState) {
        n.vx = (n.vx - n.x * 0.008) * 0.78;
        n.vy = (n.vy - n.y * 0.008) * 0.78;
        n.x += n.vx;
        n.y += n.vy;
      }
    }
    fitGraphToView();
  }

  function svgEl(tag, attrs) {
    const node = document.createElementNS('http://www.w3.org/2000/svg', tag);
    for (const [k, v] of Object.entries(attrs || {})) node.setAttribute(k, String(v));
    return node;
  }

  function drawSvg() {
    const svg = document.getElementById('graph-svg');
    while (svg.firstChild) svg.removeChild(svg.firstChild);
    const w = 640 / pan.scale, h = 420 / pan.scale;
    svg.setAttribute('viewBox', `${-w / 2 - pan.x} ${-h / 2 - pan.y} ${w} ${h}`);

    const q = document.getElementById('filter-input').value.trim().toLowerCase();
    const byId = new Map(nodesState.map(n => [n.id, n]));
    const activeNeighbors = new Set();
    const focus = hoveredNode || selectedNode;
    if (focus) {
      activeNeighbors.add(focus);
      for (const e of edgesState) {
        if (e.from === focus) activeNeighbors.add(e.to);
        if (e.to === focus) activeNeighbors.add(e.from);
      }
    }

    for (const e of edgesState) {
      const a = byId.get(e.from), b = byId.get(e.to);
      if (!a || !b) continue;
      const highlight = focus && (e.from === focus || e.to === focus);
      svg.appendChild(svgEl('line', {
        x1: a.x.toFixed(1), y1: a.y.toFixed(1), x2: b.x.toFixed(1), y2: b.y.toFixed(1),
        stroke: highlight ? '#38bdf8' : '#475569',
        'stroke-opacity': focus ? (highlight ? '0.9' : '0.18') : '0.45',
        'stroke-width': highlight ? '1.8' : '1'
      }));
    }

    const topHubIds = new Set(
      nodesState
        .slice()
        .sort((a, b) => (b.total_degree || 0) - (a.total_degree || 0))
        .slice(0, 8)
        .map(n => n.id)
    );

    for (const n of nodesState) {
      const matchesFilter = !q || n.id.toLowerCase().includes(q);
      const dimmed = (focus && !activeNeighbors.has(n.id)) || !matchesFilter;
      const r = Math.max(5, Math.min(16, 4 + Math.sqrt(n.total_degree || 1) * 2.2));
      const g = svgEl('g', {
        transform: `translate(${n.x.toFixed(1)}, ${n.y.toFixed(1)})`,
        opacity: dimmed ? '0.25' : '1',
        style: 'cursor:pointer'
      });
      const tip = svgEl('title', {});
      tip.textContent = n.id;
      g.appendChild(tip);
      const circle = svgEl('circle', {
        r: r.toFixed(1),
        fill: kindColor(n.kind),
        stroke: n.id === selectedNode ? '#ffffff' : '#0f172a',
        'stroke-width': n.id === selectedNode ? '2.4' : '1.2'
      });
      g.appendChild(circle);

      const showLabel =
        topHubIds.has(n.id) ||
        n.id === hoveredNode ||
        n.id === selectedNode ||
        (focus && activeNeighbors.has(n.id)) ||
        (q && matchesFilter) ||
        pan.scale >= 1.5;
      if (showLabel) {
        const labelTxt = n.id.split('/').pop().replace(/\.md$/, '');
        const text = svgEl('text', {
          x: '0', y: (r + 10).toFixed(1), 'text-anchor': 'middle',
          fill: 'currentColor', 'font-size': '9.5'
        });
        text.textContent = labelTxt.length > 22 ? labelTxt.slice(0, 21) + '…' : labelTxt;
        g.appendChild(text);
      }

      g.addEventListener('mouseenter', () => { hoveredNode = n.id; drawSvg(); });
      g.addEventListener('mouseleave', () => { hoveredNode = null; drawSvg(); });
      g.addEventListener('mousedown', (ev) => {
        ev.stopPropagation();
        dragNode = { node: n, moved: false, startX: ev.clientX, startY: ev.clientY };
      });
      svg.appendChild(g);
    }
  }

  async function selectNode(relPath) {
    selectedNode = relPath;
    document.getElementById('node-title').textContent = relPath;
    const nodeObj = nodesState.find(n => n.id === relPath);
    document.getElementById('node-meta').textContent = nodeObj
      ? ('in: ' + nodeObj.in_degree + ' · out: ' + nodeObj.out_degree + ' · kind: ' + nodeObj.kind)
      : relPath;
    renderNodeInspectorActions();
    drawSvg();

    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      return;
    }
    setStatus('Expanding 1-hop neighborhood for ' + relPath + '...');
    try {
      const [nbRes, blRes, olRes] = await Promise.all([
        bridge.callServerTool('query_graph', { query: 'neighborhood', path: relPath, hops: 1, limit: 40 }),
        bridge.callServerTool('query_graph', { query: 'backlinks', path: relPath, limit: 25 }),
        bridge.callServerTool('query_graph', { query: 'outlinks', path: relPath, limit: 25 })
      ]);
      const nb = nbRes.structuredContent && nbRes.structuredContent.neighborhood;
      if (nb && Array.isArray(nb.nodes) && nb.nodes.length) {
        initLayout(nb.nodes.map(x => ({
          id: x.rel_path, kind: 'markdown', in_degree: x.in_degree, out_degree: x.out_degree,
          total_degree: (x.in_degree || 0) + (x.out_degree || 0)
        })), (nb.edges || []).map(e => ({ from: e.from, to: e.to })));
        drawSvg();
      }
      const linksEl = document.getElementById('node-links');
      clearEl(linksEl);
      const bls = (blRes.structuredContent && blRes.structuredContent.backlinks) || [];
      const ols = (olRes.structuredContent && olRes.structuredContent.outlinks) || [];
      linksEl.appendChild(el('h3', { text: 'Backlinks (' + bls.length + ')' }));
      for (const b of bls.slice(0, 12)) {
        linksEl.appendChild(el('button', {
          type: 'button', className: 'list-item', style: { marginBottom: '4px' },
          text: '← ' + b.source_path,
          onClick: () => selectNode(b.source_path)
        }));
      }
      linksEl.appendChild(el('h3', { text: 'Outlinks (' + ols.length + ')', style: { marginTop: '8px' } }));
      for (const o of ols.slice(0, 12)) {
        const target = o.resolved_path || o.raw_target;
        linksEl.appendChild(el('button', {
          type: 'button', className: 'list-item', style: { marginBottom: '4px' },
          text: (o.resolved_path ? '→ ' : '? ') + target,
          onClick: () => { if (o.resolved_path) selectNode(o.resolved_path); }
        }));
      }
      setStatus('Focused on ' + relPath);
      bridge.reportSize();
    } catch (err) {
      setStatus('Graph inspection error: ' + err.message);
    }
  }

  function renderNodeInspectorActions() {
    const wrap = document.getElementById('node-actions');
    clearEl(wrap);
    if (!selectedNode) return;
    const caps = hostState.capabilities || {};
    if (caps.updateModelContext) {
      wrap.appendChild(el('button', {
        type: 'button', className: 'small', text: 'Attach',
        onClick: () => bridge.attachContext(selectedNode, 'Knowledge graph node: ' + selectedNode, 'obsidian://note/' + encodeURI(selectedNode))
      }));
    }
    if (caps.message) {
      wrap.appendChild(el('button', {
        type: 'button', className: 'small primary', text: 'Ask Agent',
        onClick: () => bridge.sendMessage('Analyze links and connections around `' + selectedNode + '`.')
      }));
    }
  }

  function renderTables() {
    document.getElementById('graph-title').textContent = (data.vault_name || 'Vault') + ' Knowledge Graph';
    const orphTotal = data.total_orphans !== undefined ? data.total_orphans : (data.orphans || []).length;
    const unresTotal = data.total_unresolved !== undefined ? data.total_unresolved : (data.unresolved || []).length;
    document.getElementById('graph-summary').textContent =
      (data.total_hubs || 0) + ' hubs · ' + orphTotal + ' orphans · ' + unresTotal + ' unresolved';

    const q = document.getElementById('filter-input').value.trim().toLowerCase();
    const hubsTbody = document.getElementById('hubs-tbody');
    clearEl(hubsTbody);
    for (const h of (data.hubs || []).filter(x => !q || x.rel_path.toLowerCase().includes(q))) {
      hubsTbody.appendChild(el('tr', { className: 'clickable', onClick: () => selectNode(h.rel_path) }, [
        el('td', { className: 'mono', text: h.rel_path }),
        el('td', { text: h.in_degree }),
        el('td', { text: h.out_degree }),
        el('td', { text: h.total_degree })
      ]));
    }

    const orphList = document.getElementById('orphans-list');
    clearEl(orphList);
    for (const p of (data.orphans || []).filter(x => !q || x.toLowerCase().includes(q))) {
      orphList.appendChild(el('button', {
        type: 'button', className: 'list-item mono', text: p,
        onClick: () => { switchTab('graph'); selectNode(p); }
      }));
    }

    const unresList = document.getElementById('unresolved-list');
    clearEl(unresList);
    const caps = hostState.capabilities || {};
    for (const u of (data.unresolved || []).filter(x => !q || x.source_path.toLowerCase().includes(q) || x.target.toLowerCase().includes(q))) {
      const suggs = (u.suggestions || []).map(s => s.rel_path + ' (' + s.reason + ')').join(', ');
      const row = el('div', { className: 'list-item' }, [
        el('div', { style: { display: 'flex', justifyContent: 'space-between', gap: '8px' } }, [
          el('span', { className: 'mono', text: u.source_path + ':' + u.line + ' → [[' + u.target + ']]' }),
          caps.message ? el('button', {
            type: 'button', className: 'small primary', text: 'Ask Agent to Fix',
            onClick: () => bridge.sendMessage('Repair broken link `[[' + u.target + ']]` in `' + u.source_path + '` (line ' + u.line + ')' + (suggs ? '; candidates: ' + suggs : '') + '.')
          }) : null
        ]),
        suggs ? el('div', { className: 'muted', text: 'Suggestions: ' + suggs }) : null
      ]);
      unresList.appendChild(row);
    }
  }

  function switchTab(tab) {
    activeTab = tab;
    document.getElementById('view-graph').classList.toggle('hidden', tab !== 'graph');
    document.getElementById('view-orphans').classList.toggle('hidden', tab !== 'orphans');
    document.getElementById('view-unresolved').classList.toggle('hidden', tab !== 'unresolved');
    document.getElementById('tab-graph').classList.toggle('active', tab === 'graph');
    document.getElementById('tab-graph').classList.toggle('info', tab === 'graph');
    document.getElementById('tab-orphans').classList.toggle('active', tab === 'orphans');
    document.getElementById('tab-orphans').classList.toggle('info', tab === 'orphans');
    document.getElementById('tab-unresolved').classList.toggle('active', tab === 'unresolved');
    document.getElementById('tab-unresolved').classList.toggle('info', tab === 'unresolved');
    bridge.reportSize();
  }

  const svg = document.getElementById('graph-svg');
  svg.addEventListener('mousedown', (ev) => {
    panDrag = { startX: ev.clientX, startY: ev.clientY, origX: pan.x, origY: pan.y };
  });
  window.addEventListener('mousemove', (ev) => {
    if (dragNode) {
      const dx = (ev.clientX - dragNode.startX) / pan.scale;
      const dy = (ev.clientY - dragNode.startY) / pan.scale;
      if (Math.abs(dx) > 3 || Math.abs(dy) > 3) dragNode.moved = true;
      dragNode.node.x += dx; dragNode.node.y += dy;
      dragNode.startX = ev.clientX; dragNode.startY = ev.clientY;
      drawSvg();
    } else if (panDrag) {
      pan.x = panDrag.origX + (ev.clientX - panDrag.startX) / pan.scale;
      pan.y = panDrag.origY + (ev.clientY - panDrag.startY) / pan.scale;
      drawSvg();
    }
  });
  window.addEventListener('mouseup', () => {
    if (dragNode && !dragNode.moved) selectNode(dragNode.node.id);
    dragNode = null;
    panDrag = null;
  });
  svg.addEventListener('wheel', (ev) => {
    ev.preventDefault();
    const factor = ev.deltaY < 0 ? 1.15 : 0.87;
    pan.scale = Math.max(0.4, Math.min(3.5, pan.scale * factor));
    drawSvg();
  }, { passive: false });

  document.getElementById('zoom-in').addEventListener('click', () => { pan.scale = Math.min(3.5, pan.scale * 1.25); drawSvg(); });
  document.getElementById('zoom-out').addEventListener('click', () => { pan.scale = Math.max(0.4, pan.scale * 0.8); drawSvg(); });
  document.getElementById('zoom-reset').addEventListener('click', () => {
    pan = { x: 0, y: 0, scale: 1 };
    initLayout(data.graph_nodes || [], data.graph_edges || []);
    drawSvg();
  });

  document.getElementById('tab-graph').addEventListener('click', () => switchTab('graph'));
  document.getElementById('tab-orphans').addEventListener('click', () => switchTab('orphans'));
  document.getElementById('tab-unresolved').addEventListener('click', () => switchTab('unresolved'));
  document.getElementById('filter-input').addEventListener('input', () => { renderTables(); drawSvg(); });
  document.getElementById('refresh-btn').addEventListener('click', async () => {
    if (hostState.standalone || !(hostState.capabilities && hostState.capabilities.serverTools)) {
      initLayout(data.graph_nodes || [], data.graph_edges || []);
      renderTables(); drawSvg();
      return;
    }
    setStatus('Refreshing graph...');
    try {
      const [hubsRes, orphRes, unresRes] = await Promise.all([
        bridge.callServerTool('query_graph', { query: 'hubs', limit: 30 }),
        bridge.callServerTool('query_graph', { query: 'orphans', limit: 100 }),
        bridge.callServerTool('query_graph', { query: 'unresolved', limit: 100 })
      ]);
      if (hubsRes.structuredContent && Array.isArray(hubsRes.structuredContent.hubs)) {
        data.hubs = hubsRes.structuredContent.hubs;
        if (hubsRes.structuredContent.total_count !== undefined) data.total_hubs = hubsRes.structuredContent.total_count;
      }
      if (orphRes.structuredContent && Array.isArray(orphRes.structuredContent.orphans)) {
        data.orphans = orphRes.structuredContent.orphans;
        if (orphRes.structuredContent.total_count !== undefined) data.total_orphans = orphRes.structuredContent.total_count;
      }
      if (unresRes.structuredContent && Array.isArray(unresRes.structuredContent.unresolved)) {
        data.unresolved = unresRes.structuredContent.unresolved;
        if (unresRes.structuredContent.total_count !== undefined) data.total_unresolved = unresRes.structuredContent.total_count;
      }
      renderTables(); drawSvg();
      setStatus('Graph refreshed');
    } catch (err) {
      setStatus('Graph refresh failed: ' + err.message);
    }
  });

  initLayout(data.graph_nodes || [], data.graph_edges || []);
  renderTables();
  drawSvg();
  bridge.connect();
})();
"#;

    render_interactive_shell("Obsidian Knowledge Graph", &initial, body, script)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use tempfile::TempDir;

    use super::*;
    use crate::config::VaultDescriptor;
    use crate::index::vector::NoopEmbedder;

    #[test]
    fn ui_meta_helpers_emit_valid_sep1865_and_antigravity_shapes() {
        let t_meta = ui_tool_meta("ui://obsidian-mcp/dashboard", "Obsidian Dashboard");
        let val = serde_json::to_value(t_meta).unwrap();
        assert_eq!(val["ui"]["resourceUri"], "ui://obsidian-mcp/dashboard");
        let eps = val["com.google.antigravity/ui"]["entrypoints"]
            .as_array()
            .unwrap();
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0]["type"], "aux_pane");
        assert_eq!(eps[1]["type"], "global");

        let r_meta = ui_resource_meta();
        let r_val = serde_json::to_value(r_meta).unwrap();
        assert_eq!(r_val["ui"]["prefersBorder"], false);
    }

    #[test]
    fn script_tag_json_escaping_neutralizes_breakout_payloads() {
        let evil =
            serde_json::json!({ "title": "</script><script>alert(1)</script>&\u{2028}\u{2029}" });
        let escaped = escape_json_for_script_tag(&evil.to_string());
        assert!(!escaped.contains("</script>"));
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('>'));
        assert!(!escaped.contains('&'));
        assert!(escaped.contains("\\u003c/script\\u003e"));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn ui_renderers_produce_interactive_xss_safe_apps() {
        let tmp = TempDir::new().unwrap();
        let vault_root = tmp.path().join("Vault</script><script>alert(1)</script>");
        let vault_root_str = vault_root.display().to_string();
        std::fs::create_dir_all(&vault_root).unwrap();
        std::fs::write(
            vault_root.join("Home.md"),
            "# </script><script>alert(1)</script>\n\n[[MissingTarget]]\n",
        )
        .unwrap();

        let desc = VaultDescriptor {
            id: "test-vault".into(),
            name: "Vault</script><script>alert(1)</script>".into(),
            path: vault_root,
            ts: 0,
            open: true,
        };
        let engine = VaultEngine::open_with_options(
            &desc,
            false,
            false,
            None,
            Arc::new(NoopEmbedder),
            false,
            false,
        )
        .unwrap();

        let dash = render_dashboard_app(&engine, false).unwrap();
        let board = render_board_app(&engine, true).unwrap();
        let graph = render_graph_app(&engine, false);

        for html in [&dash, &board, &graph] {
            assert!(html.contains("<!doctype html>"));
            assert!(html.contains("id=\"initial-data\""));
            assert!(html.contains("ui/initialize"));
            assert!(html.contains("ev.source !== window.parent"));
            assert!(html.contains("--color-background-primary"));
            assert!(!html.contains("</script><script>alert(1)</script>"));
            assert!(!html.contains(&vault_root_str));
        }
        assert!(board.contains("\"read_only\":true"));
        assert!(board.contains("setInterval("));
        assert!(graph.contains("\"total_unresolved\":1"));
        assert!(graph.contains("fitGraphToView"));
        assert!(!dash.contains("vault_root"));
    }
}
