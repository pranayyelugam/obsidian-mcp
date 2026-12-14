# Obsidian MCP Workspace (Native Obsidian Companion Plugin)

Desktop companion plugin in [`obsidian-plugin/`](./) that brings the `obsidian-mcp` workspace directly into native Obsidian `ItemView` tabs—with **no external network ports** and full live `.obsp` synchronization alongside AI agents and CLI workflows.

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

## Build & Test

Requires [Bun](https://bun.sh/) (`>= 1.0`, zero npm runtime dependencies):

```bash
cd obsidian-plugin
bun run build   # emits CommonJS bundle main.js
bun test        # unit tests + real obsidian-mcp binary E2E lifecycle test
```

## Install into an Obsidian Vault

From the repository root after building both Rust (`cargo build --offline --release`) and the plugin (`bun run build`):

```bash
./target/release/obsidian-mcp plugin install --vault "/path/to/Vault" --enable
./target/release/obsidian-mcp plugin status --vault "/path/to/Vault"
```

This atomically copies `manifest.json`, `main.js`, and `styles.css` into `<vault>/.obsidian/plugins/obsidian-mcp/`, initializes `data.json` with the binary path, and enables the plugin in `.obsidian/community-plugins.json`. Reload/reopen Obsidian to activate the new tabs.
