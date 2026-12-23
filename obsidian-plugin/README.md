# Obsidian MCP Workspace (Native Obsidian Companion Plugin)

Desktop **and mobile** companion plugin in [`obsidian-plugin/`](./) that brings the `obsidian-mcp` workspace directly into native Obsidian `ItemView` tabs.

- **Local-first by default on desktop**: Spawns core `obsidian-mcp` over pure `stdio` (zero listening sockets; `tokio/net` is not compiled into core `obsidian-mcp` for clean single-PC and work usage).
- **Optional Remote Hub Add-On**: On desktop (inside the collapsible **Remote Hub Add-On (Optional — obsidian-mcp-hub)** settings section) and on mobile (iOS/iPadOS/Android), connects over Streamable HTTP (`2025-11-25`) to the optional [`crates/obsidian-hub`](../crates/obsidian-hub/README.md) (`obsidian-mcp-hub`) server—see [`docs/HOSTING.md`](../docs/HOSTING.md).

## Views & Features

- **MCP Kanban Board (`kanban-square` ribbon / Command Palette)**:
  - Drag-and-drop task transitions across `Todo`, `In Progress`, `Blocked`, and `Done` (plus optional `Cancelled` toggle)
  - Hierarchical Space / Project / Sub-project filtering (`Personal / Health › Mom`), priority filter, text search, and 1-Enter quick-add
  - Live 1-second active work timers (`active_ms` + open interval), `+15m` time logging, linked note chips, and two-way `Sync` with `Spaces/` Markdown boards
- **MCP Workspace Dashboard (`layout-dashboard` ribbon / Command Palette)**:
  - Vault & store KPIs (Notes, Excalidraw, Canvas, Open Tasks, Active Scratchpads, Pending Reminders, Merkle hash)
  - **Today**: Running timers, urgent/due tasks, due reminders, and recent scratchpads
  - **Search**: Instant debounced `hybrid` / `bm25` / `semantic` search with confidence scores, snippets, and direct heading jumps
  - **Workspace & Scratchpads**: Space/Project/Sub-project tree, `project_brief` inspector, lazy scratchpad body expansion, `Pin/Unpin`, and one-click `Promote` to Markdown note
  - **Reminders**: Create (`at`, `on_note_read`, `on_project_open`, `on_task_due`), snooze (`+15m` / `+1h`), dismiss, or delete
- **MCP Knowledge Graph (`git-fork` ribbon / Command Palette)**:
  - Interactive SVG pan/zoom explorer for **Top Hubs** and **K-hop Neighborhoods**, plus **Orphans** and **Unresolved Links** (with repair suggestions)
  - Click nodes to inspect degree stats or double-click to open directly in Obsidian
- **Deep Links & Push Notifications**:
  - `obsidian://obsidian-mcp?view=board&space=...&project=...`
  - `obsidian://obsidian-mcp?view=dashboard`
  - `obsidian://obsidian-mcp?view=graph&path=...`
  - Real-time Obsidian `Notice` toasts for due `obsidian-mcp.reminders` push notifications and automatic view refreshes when AI agents mutate `.obsidian-mcp/store.obsp`
- **Pull-Only Offline Mirror (Remote Hub Mode)**:
  - One-way Merkle delta sync from `obsidian-mcp-hub` into the device's local vault so notes, Excalidraw drawings, canvases, images, and PDFs work offline (e.g., on flights)
  - Enable **only on client devices** (laptop, iPhone, iPad) — never on the hub host running the canonical vault
  - Conflict-safe: preserves unexpected local edits as `.local-edit-*` backup copies and never syncs `.obsidian-mcp/`

## Build & Test

Requires [Bun](https://bun.sh/) (`>= 1.0`, zero npm runtime dependencies):

```bash
cd obsidian-plugin
bun run build   # emits CommonJS bundle main.js
bun test        # unit tests + stdio (obsidian-mcp) & HTTP (obsidian-mcp-hub) E2E lifecycle tests
```

## Install into an Obsidian Vault

From the repository root after building core `obsidian-mcp` (`cargo build --offline --release`) and the plugin (`bun run build`):

```bash
./target/release/obsidian-mcp plugin install --vault "/path/to/Vault" --enable
./target/release/obsidian-mcp plugin status --vault "/path/to/Vault"
```

For remote/mobile installs pointing at your `obsidian-mcp-hub` endpoint, use [`obsidian-mcp-hub plugin install --remote-url ...`](../crates/obsidian-hub/README.md).

This atomically copies `manifest.json`, `main.js`, and `styles.css` into `<vault>/.obsidian/plugins/obsidian-mcp/`, initializes `data.json` with the binary path (or remote URL), and enables the plugin in `.obsidian/community-plugins.json`. Reload/reopen Obsidian to activate the new tabs.
