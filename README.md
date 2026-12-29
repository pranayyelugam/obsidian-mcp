# Obsidian MCP

[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-forbidden-brightgreen.svg)](#security-model)
[![MCP 2025-11-25](https://img.shields.io/badge/MCP-2025--11--25-blue.svg)](https://modelcontextprotocol.io/)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#contributing-and-license)
[![Version](https://img.shields.io/badge/version-0.2.0-informational.svg)](Cargo.toml)

`obsidian-mcp` is a local-first Model Context Protocol (MCP) server and vault indexing engine written in safe Rust (`#![forbid(unsafe_code)]`) for Obsidian vaults. It provides indexed search, progressive-disclosure note reading, link graph queries, Excalidraw and JSON Canvas editing, and an `OBSPv1` binary workspace store for agent scratchpads, time-tracked tasks, and reminders.

---

## Table of Contents

- [Overview](#overview)
- [Installation and Setup](#installation-and-setup)
  - [Local Setup (Single Machine / Workstation)](#local-setup-single-machine--workstation)
  - [Remote Hub Setup (Optional `obsidian-mcp-hub` Add-On)](#remote-hub-setup-optional-obsidian-mcp-hub-add-on)
- [Architecture](#architecture)
  - [Module Breakdown](#module-breakdown)
  - [The `.obsp` Binary Store](#the-obsp-binary-store)
- [Companion Plugin](#companion-plugin)
- [MCP Surface Reference](#mcp-surface-reference)
  - [Read-Only Tools (9)](#read-only-tools-9)
  - [Write Tools (12)](#write-tools-12)
  - [Resources, Subscriptions, and Push Reminders](#resources-subscriptions-and-push-reminders)
  - [Prompts (3)](#prompts-3)
- [CLI Reference](#cli-reference)
- [Client Configuration (11 Harnesses)](#client-configuration-11-harnesses)
- [Security Model](#security-model)
- [Development and Testing](#development-and-testing)
- [Contributing and License](#contributing-and-license)

---

## Overview

Basic Obsidian MCP servers wrap raw filesystem calls and substring grep, which forces callers to read entire notes, breaks wikilinks on moves, dumps raw Excalidraw JSON, and writes agent state into Markdown notes. `obsidian-mcp` indexes vault structure and stores agent state separately:

| Capability | Typical File/Grep MCP | `obsidian-mcp` v0.2.0 |
| :--- | :--- | :--- |
| **Reading notes** | Loads full file every call | Progressive disclosure (`outline`, `section`, `frontmatter`, `lines`, up to 20-note batches) |
| **Search ranking** | Flat substring grep | 3-way Reciprocal Rank Fusion (`BM25F` + `pulp` SIMD `i8` vectors + CSR PageRank) with `confidence`, per-signal breakdown, and opaque query-bound cursors |
| **Exact / Regex scan** | Full-vault disk read | 512-bit cache-line-blocked trigram Bloom prefiltering + HIR pruning (0 false negatives) |
| **Write safety and undo** | Unchecked overwrites and deletes | Mandatory hash-checked concurrency, unified `diff` returned per write, soft-delete to `.trash/` + `manage_trash` restore |
| **Excalidraw and Canvas** | Raw JSON dump or none | LZ-String decode/encode, Mermaid + 3-tier `resvg` PNG render, nested geometry (`inside`/`below`/`right_of`), style and move/resize patches |
| **Links, `.base`, and folders** | Breaks links on moves | Evaluates `.base` views, suggests repairs for broken links, rewrites links across `.md`/`.excalidraw.md`/`.canvas` on file or folder move |
| **Agent scratchpads and tasks** | Written into Markdown design notes | Vault-scoped `OBSPv1` binary store (`manifest -> Bloom/SIMD search -> O(1) seek`), native time-tracked tasks, MCP push reminders, and read-only Obsidian Markdown boards |

---

## Installation and Setup

`obsidian-mcp` (core local binary) and `obsidian-mcp-hub` (optional remote add-on in `crates/obsidian-hub`) live in separate crates so single-machine builds do not compile network-listening code.

| Aspect | Local Mode (`obsidian-mcp`) | Remote Hub Mode (`obsidian-mcp-hub`) |
| :--- | :--- | :--- |
| **Target environment** | Single PC, laptop, or corporate workstation | Mac mini, Linux server, or Docker shared across devices and mobile |
| **Transport and sockets** | Pure `stdio`; zero listening sockets (`tokio/net`, `getrandom`, `subtle` excluded) | Streamable HTTP (`2025-11-25`) on `127.0.0.1:8787` behind Tailscale Serve / Caddy, or native `rustls` TLS 1.3-only + mTLS (`--tls-cert`, `--tls-key`, `--tls-client-ca`) |
| **Runtime network and auth** | Zero runtime network calls; optional `--read-only` mode | 256-bit constant-time bearer auth (`0600` token), pinned Ed25519 server identity (`X-Obsidian-Server-Proof`), `X-Obsidian-Client-Nonce` anti-replay (`--require-client-nonce`), `Host`/`Origin` validation, per-IP `429` rate limit, strict HTTP security headers |
| **Obsidian Companion Plugin** | Local `stdio` mode (`MCP ● Local` badge) | Remote HTTP mode on desktop and iOS/Android (`MCP ● Remote (<host>)` badge) |

### Local Setup (Single Machine / Workstation)

**Prerequisite**: Rust `1.89+` (Edition 2024).

1. **Build only the core binary**:

   ```bash
   git clone https://github.com/pranayyelugam/obsidian-mcp.git
   cd obsidian-mcp
   cargo build --release --locked -p obsidian-mcp

   # Optional: fat-LTO build (--profile dist) or install onto PATH
   cargo build --profile dist --locked -p obsidian-mcp
   cargo install --path . --locked
   ```

   Verify that no remote or hub flags exist in `--help`:

   ```bash
   ./target/release/obsidian-mcp --help | grep -E -- '(--http|daemon|--url|--remote-url|tailscale|--tls|--identity)' \
     || echo "OK: zero remote/hub flags in core obsidian-mcp"
   ```

2. **(Optional) Download a local static embedding model**:

   BM25F, Bloom filters, and Personalized PageRank run without model files or network access. To add SIMD-accelerated local semantic similarity (via `model2vec-rs` and `pulp`), download one of the bundled presets (runtime `serve` remains strictly offline):

   ```bash
   obsidian-mcp model download --model potion-base-8m
   # Optional higher-precision 32M retrieval preset (auto-preferred when both are installed)
   obsidian-mcp model download --model potion-retrieval-32m

   obsidian-mcp model status
   ```

3. **Configure any of the 11 local MCP harnesses**:

   ```bash
   # Dry run: inspect generated config without modifying files
   obsidian-mcp init claude-code --vault /path/to/Vault

   # Apply directly to the harness configuration
   obsidian-mcp init claude-code --vault /path/to/Vault --apply

   # Optional: hide all 12 write tools and enforce read-only mode
   obsidian-mcp init claude-code --vault /path/to/Vault --read-only --apply
   ```

4. **(Optional) Install the Obsidian Companion Plugin in local `stdio` mode**:

   `obsidian-plugin/main.js` is pre-built in the repository. Install it directly, or rebuild it first with `bun`:

   ```bash
   # Optional rebuild if modifying plugin TypeScript sources:
   (cd obsidian-plugin && bun run build)

   ./target/release/obsidian-mcp plugin install --vault /path/to/Vault --enable
   ```

5. **Local Safety Properties**:
   - **No listening sockets**: `obsidian-mcp` uses `stdio` only (`tokio/net` is excluded from the core crate).
   - **No background daemon**: The MCP client spawns `obsidian-mcp` only for active sessions.
   - **Capability-jailed vault**: All reads and writes route through `cap-std` with `FollowSymlinks::No` and lexical/Unicode/secret path gating.
   - **Soft-delete and hash checks**: Deletions move files to `.trash/` by default with `manage_trash` restore, and writes require `expected_hash`.
   - **Memory safety**: `#![forbid(unsafe_code)]` across core and server crates.

### Remote Hub Setup (Optional `obsidian-mcp-hub` Add-On)

1. **Build the optional hub binary**:

   ```bash
   cargo build --release --locked -p obsidian-hub
   ```

2. **Generate credentials and optional identity/TLS bundles**:

   Generate a `0600` 256-bit HTTP bearer token, and optionally an Ed25519 identity key and `rcgen` TLS 1.3 / mTLS bundle:

   ```bash
   ./target/release/obsidian-mcp-hub daemon token
   ./target/release/obsidian-mcp-hub daemon identity
   ./target/release/obsidian-mcp-hub daemon tls-init --host mac-mini.tail1234.ts.net
   ```

   Pass `--identity-key-file`, `--require-client-nonce`, `--tls-cert`, `--tls-key`, and `--tls-client-ca` to `serve` when enabling direct TLS 1.3-only mTLS or strict anti-replay (`X-Obsidian-Client-Nonce` / `X-Obsidian-Server-Proof`). For Tailscale nodes, run `tailscale lock init` to sign your hub's WireGuard key.

3. **Start the hub daemon** (choose one host option):

   - **macOS `launchd` + Tailscale Serve**: Store the hub vault at `/Users/you/ObsidianVault` (outside `~/Documents/`) so macOS TCC does not block background `launchd` agents from reading vault files.

     ```bash
     ./target/release/obsidian-mcp-hub daemon launchd \
       --vault "/Users/you/ObsidianVault" \
       --allowed-host "mac-mini.tail1234.ts.net" \
       --apply
     launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.obsidian-mcp-hub.server.plist
     tailscale serve --bg http://127.0.0.1:8787
     ```

   - **Linux `systemd --user` + Tailscale Serve**:

     ```bash
     ./target/release/obsidian-mcp-hub daemon systemd \
       --vault "/srv/obsidian/vault" \
       --allowed-host "<tailnet-host>" \
       --apply
     systemctl --user enable --now obsidian-mcp-hub.service
     loginctl enable-linger "$USER"
     tailscale serve --bg http://127.0.0.1:8787
     ```

   - **Rootless Distroless Docker + Seccomp**:

     Use [`deploy/docker/docker-compose.yml`](deploy/docker/docker-compose.yml) to run `gcr.io/distroless/cc-debian12:nonroot` (`65532:65532`) with a read-only root filesystem, `cap_drop: [ALL]`, `no-new-privileges:true`, and the seccomp profile in [`deploy/docker/seccomp-obsidian-hub.json`](deploy/docker/seccomp-obsidian-hub.json).

4. **Configure remote AI harnesses**:

   Export your token in your shell profile (`~/.zshrc` or `~/.bashrc`), then generate and apply the remote config (`claude-code` emits `"type": "http"`):

   ```bash
   export OBSIDIAN_MCP_TOKEN="omcp_..."
   obsidian-mcp-hub init claude-code --url https://<tailnet-host>/mcp --apply
   ```

5. **Connect the Obsidian Companion Plugin on Desktop and Mobile**:

   ```bash
   ./target/release/obsidian-mcp-hub plugin install \
     --vault /path/to/Vault \
     --remote-url https://<tailnet-host>/mcp \
     --enable
   ```

   - **Exclude `.obsidian-mcp/` from note sync** (Obsidian Sync or LiveSync) so `store.obsp` has a single canonical writer on the hub.
   - **Verify & Pin Server Key**: Tap **Verify & Pin Server Key** in plugin settings (works on desktop and iOS/iPadOS) to pin the hub's Ed25519 public key via `X-Obsidian-Client-Nonce` and `X-Obsidian-Server-Proof`.
   - **Offline Mirror (Pull-Only from Hub)**: Enable **Offline Mirror (Pull-Only from Hub)** in plugin settings to Merkle-sync notes and media one-way from the hub for offline reading.
   - Verify the status bar badge reads `MCP ● Remote (<host>)`.

6. **Further Reading**:
   - [`docs/HOSTING.md`](docs/HOSTING.md): Mac mini, Linux VPC, mobile setup, and `restic` backup runbook
   - [`crates/obsidian-hub/README.md`](crates/obsidian-hub/README.md): Hub crate CLI reference and Tailscale Serve details
   - [`deploy/README.md`](deploy/README.md): Hardened Docker, Packer AWS AMI, and append-only `restic` deployments
   - [`SECURITY.md`](SECURITY.md): Defense-in-depth architecture and threat model

---

## Architecture

`obsidian-mcp` runs locally over MCP `stdio` with no listening sockets (`tokio/net` is not compiled into the core binary), no external daemons, no runtime network calls, and `#![forbid(unsafe_code)]`. Remote Streamable HTTP hosting is isolated in the optional [`crates/obsidian-hub`](crates/obsidian-hub/README.md) (`obsidian-mcp-hub`) crate.

```mermaid
flowchart LR
    Client["MCP Client / Harness\n(stdio JSON-RPC 2.0 + Push Notifications)"]
    MCP["MCP Surface\nsrc/mcp/{server,tools_read,tools_write}"]
    Index["Knowledgebase Engine\nMerkle · Bloom · BM25F · CSR Graph · SIMD Vector"]
    Store["VaultStore (.obsp)\nSpaces · Projects · Scratchpads · Tasks · Reminders"]
    Parsers["Parsers & Visual\nMarkdown · Excalidraw · Canvas · Bases · resvg PNG"]
    Jail["VaultJail & PathGate\ncap-std FollowSymlinks::No · Atomic Rename"]
    Vault[("Obsidian Vault\n*.md · *.canvas · *.base\n.obsidian-mcp/store.obsp")]

    Client <--> MCP
    MCP --> Index
    MCP --> Store
    Index --> Parsers
    Parsers --> Jail
    Store --> Jail
    Jail <--> Vault
```

### Module Breakdown

| Module | Responsibility | Key Components |
| :--- | :--- | :--- |
| `crates/obsidian-core/src/security/` | Capability sandbox and path policy | `PathGate` (Unicode NFC/NFKC, traversal/hidden/secret blocking), `VaultJail` (`cap-std >= 4.0.3`, `FollowSymlinks::No`, `.trash/` restore, folder moves, `.obsidian-mcp/` allowlist) |
| `crates/obsidian-core/src/parsers/` | Zero-Obsidian-dependency file codecs | Pulldown-cmark Markdown/wikilinks/blocks/frontmatter, bidirectional Myers unified diffs, LZ-String + Excalidraw scene graph and nested layout, JSON Canvas, Obsidian `.base` query evaluator, `resvg` 3-tier PNG renderer |
| `crates/obsidian-core/src/index/` | Incremental indexing and hybrid RAG | 4-level domain-separated BLAKE3 Merkle tree, 512-bit trigram Bloom filters, BM25F inverted index, CSR Personalized PageRank + link repair suggestions, `pulp` SIMD `i8` `VectorSlab`, split `0600` out-of-vault `postcard` cache (`chunks` / `vectors` / `graph`) |
| `crates/obsidian-core/src/store/` | Binary workspace, tasks, and reminders | `OBSPv1` footer-indexed binary engine, Spaces/Projects/bi-temporal Scratchpads, event-sourced `TaskRecord` timer intervals, min-indexed `ReminderRecord`, CRDT LWW merge, compaction, and Markdown board generator |
| `src/mcp/` | MCP 2025-11-25 server surface | Split read (`9`) / write (`12`) `ToolRouter`s, resources, `resources/subscribe`, `ui://obsidian-mcp/*` MCP Apps HTML views, `completion/complete`, `logging/setLevel`, Tokio push reminder and staleness watchers, prompts |
| `src/cli/` | Local tooling and setup automation | `init` (11 harnesses), `model` (`potion-base-8m` / `potion-retrieval-32m` downloader), `tasks`, `reminders`, `store`, and `plugin` subcommands |
| `crates/obsidian-hub/` | Optional remote hub add-on (`obsidian-mcp-hub`) | Streamable HTTP (`2025-11-25`) server, bearer auth, Ed25519 server identity proofs + anti-replay, native `rustls` TLS 1.3-only / mTLS, `daemon` (`token`/`identity`/`tls-init`/`launchd`/`systemd`), remote `init --url`, and remote `plugin install` |
| `crates/obsidian-core/src/config/` | Vault discovery and Obsidian settings | Parses global `obsidian.json`, `.obsidian/app.json`, `.obsidian/daily-notes.json`, and `.mcpignore` |

### The `.obsp` Binary Store

Every vault workspace lives in `<vault>/.obsidian-mcp/store.obsp` using a footer-indexed single-file binary layout (`OBSPv1`) with CQRS projections:

```
┌────────────────────────────────────────────────────────────────────────────┐
│ OBSPv1 Binary Layout (<vault>/.obsidian-mcp/store.obsp)                   │
├──────────────────┬─────────────────────────────────┬─────────────┬─────────┤
│ Header (16 B)    │ Immutable Framed Scratchpad     │ Index       │ Trailer │
│ "OBSPv1\0\0"     │ Blobs [len|kind|blake3|postcard]│ Footer      │ (48 B)  │
│ flags + reserved │ (never loaded into RAM on open) │ (postcard)  │ off+len │
│                  │                                 │ Spaces/Proj │ +blake3 │
│                  │                                 │ Manifests   │ +"OBSP" │
│                  │                                 │ Blooms+Vecs │         │
│                  │                                 │ Tasks/Rem   │         │
└──────────────────┴─────────────────────────────────┴─────────────┴─────────┘
        │                                                       │
        ├── Agents & CLI ──► O(1) footer seek + Bloom/SIMD scan + O(1) blob seek
        └── Obsidian UI  ──► Companion Plugin (Kanban, Search, Scratchpads, Graph) + Spaces/_dashboard.md & _board.md
                             (marked `obsidian-mcp-generated: true`; skipped by search index)
```

- **Minimal token footprint**: `workspace_query(action="list_scratchpads" | "search_scratchpads")` reads only `ObspFooter` manifests (titles, tags, kinds, token estimates, Bloom filters, and optional `i8` embeddings) with zero blob reads; only `read_scratchpad` performs an exact `SeekFrom::Start(blob_offset)` to fetch one scratchpad body.
- **Event-sourced task timing**: Transitioning a task `todo -> in_progress ⇄ blocked -> done` opens and closes `WorkInterval` spans, accumulating elapsed `active_ms` and `active_secs`.
- **Dual human and agent sync**: When workspace state changes (or on startup when `.obsp` is non-empty), Markdown boards (`Spaces/_dashboard.md` and per-project `Spaces/<space>/<project>/_board.md`) with deep links into the Obsidian plugin are projected for plain-text viewing (opt out with `--no-projections`). Toggling `- [ ]` and `- [x]` on projected tasks in Obsidian reconciles back into `.obsp` using `merkle_root` validation, while `obsidian-mcp-generated: true` excludes projections from `search_vault` and link graphs.

---

## Companion Plugin

The Obsidian companion plugin in [`obsidian-plugin/`](obsidian-plugin/README.md) provides drag-and-drop Kanban boards, task timers, bi-temporal scratchpads, hybrid search, reminders, and interactive graph exploration inside Obsidian:

- **Desktop local `stdio` mode** (`MCP ● Local` badge): Zero open ports. See [Local Setup (Single Machine / Workstation)](#local-setup-single-machine--workstation).
- **Desktop and mobile Remote HTTP mode** (`MCP ● Remote (<host>)` badge): Connects to `obsidian-mcp-hub` over Tailscale/HTTPS. See [Remote Hub Setup (Optional `obsidian-mcp-hub` Add-On)](#remote-hub-setup-optional-obsidian-mcp-hub-add-on) and [`docs/HOSTING.md`](docs/HOSTING.md).

---

## MCP Surface Reference

All **21 tools** expose strict JSON Schemas (`schemars`), `outputSchema` definitions, explicit MCP tool annotations (`readOnlyHint`, `destructiveHint`, `openWorldHint`), and unified vault Merkle hashes (`vault_hash`) for determinism and change proofs.

### Read-Only Tools (9)

Always available; only these 9 are registered when `--read-only` is set.

| Tool | Purpose | Key Parameters |
| :--- | :--- | :--- |
| `vault_overview` | Vault stats, tree, recent edits, tags, property schemas, multi-vault inventory, or Merkle diff | `vault`, `mode` (`stats` \| `tree` \| `recent` \| `tags` \| `properties` \| `vaults` \| `changes`), `folder`, `depth`, `since_hash`, `tag_prefix`, `limit`, `cursor` |
| `read_note` | Progressive-disclosure note reading (single, daily, or up to 20-note batch) + `triggered_reminders` | `vault`, `path`, `paths`, `daily`, `date`, `view` (`full` \| `outline` \| `frontmatter` \| `section` \| `lines`), `target_type`, `target`, `start_line`, `end_line`, `include_links` |
| `search_vault` | Ranked hybrid, BM25F, semantic, exact, or regex search with `confidence`, `signals`, and opaque cursors | `vault`, `query`, `mode` (`hybrid` \| `bm25` \| `semantic` \| `exact` \| `regex`), `folder`, `tags`, `frontmatter`, `doc_type`, `tasks`, `modified_after`, `modified_before`, `limit`, `cursor`, `include_snippets` |
| `query_graph` | Link graph traversal, hubs, orphans, shortest paths, and normalized/fuzzy broken-link repair suggestions | `vault`, `query` (`backlinks` \| `outlinks` \| `neighborhood` \| `orphans` \| `hubs` \| `unresolved` \| `shortest_path`), `path`, `to`, `hops`, `limit`, `cursor` |
| `inspect_visual` | Excalidraw semantic graph + Mermaid summary + optional `resvg` PNG, or vault image inspection | `vault`, `path`, `include_image`, `frame`, `max_px` |
| `read_canvas` | Semantic graph of JSON Canvas nodes, edges, referenced files, and optional layout coordinates | `vault`, `path`, `include_layout` |
| `query_base` | Evaluate Obsidian Bases (`.base`) YAML filters, formulas, sorts, and projected columns | `vault`, `path`, `view`, `limit`, `offset` |
| `workspace_query` | Query Spaces, Projects, project briefs, manifest-only and bi-temporal scratchpads, Bloom/SIMD search, O(1) blob reads, and store stats | `vault`, `action` (`list_spaces` \| `list_projects` \| `project_brief` \| `list_scratchpads` \| `read_scratchpad` \| `search_scratchpads` \| `store_stats`), `space`, `project`, `parent`, `scratchpad_id`, `query`, `kind`, `tags`, `as_of`, `limit` |
| `tasks_and_reminders` | Query native tasks, active work timers, reminders, due alerts, and `daily_briefing` | `vault`, `action` (`list_tasks` \| `get_task` \| `active_timer` \| `list_reminders` \| `due_reminders` \| `daily_briefing`), `task_id`, `space`, `project`, `note_ref`, `status`, `priority`, `tag`, `limit` |

### Write Tools (12)

Omitted when `--read-only` is set; mutating writes return unified diffs and verify `expected_hash`.

| Tool | Purpose | Key Parameters |
| :--- | :--- | :--- |
| `create_note` | Create a note or daily note with template expansion (`{{date}}`, `{{time}}`, `{{title}}`) and overwrite diff | `vault`, `path`, `daily`, `date`, `content`, `frontmatter`, `template`, `overwrite`, `expected_hash` |
| `edit_note` | Patch notes via exact/regex replace, heading/block section patch, newline-safe append, or prepend | `vault`, `path`, `daily`, `date`, `mode` (`replace` \| `patch_section` \| `append` \| `prepend`), `old_string`, `new_string`, `replace_all`, `is_regex`, `target_type`, `target`, `operation`, `content`, `expected_hash` |
| `batch_edit_notes` | Batch up to 25 note edits in one call with per-item `expected_hash`, unified diffs, incremental index updates, and `stop_on_error` | `vault`, `edits`, `stop_on_error` |
| `update_frontmatter` | Atomically set/delete YAML keys and add/remove tags or aliases with unified diff | `vault`, `path`, `set`, `delete`, `add_tags`, `remove_tags`, `add_aliases`, `remove_aliases`, `expected_hash` |
| `move_note` | Move/rename a file or folder and rewrite incoming/self links across Markdown, Excalidraw, Canvas, and `.obsp` refs | `vault`, `from_path`, `to_path`, `overwrite`, `update_links`, `dry_run`, `expected_hash`, `dest_expected_hash` |
| `delete_note` | Soft-delete to `.trash/` (default), permanently delete with `confirm_path` + policy flag, or remove empty dirs | `vault`, `path`, `permanent`, `confirm_path`, `expected_hash`, `cleanup_empty_parents` |
| `manage_trash` | List files currently in `.trash/` and restore them to original or custom paths | `vault`, `action` (`list` \| `restore`), `path`, `dest_path`, `overwrite` |
| `edit_excalidraw` | Author or patch `.excalidraw.md` with nesting (`inside`), relative layout, styles, `move_element`, `resize_element`, and `update_style` | `vault`, `path`, `action` (`create` \| `patch`), `title`, `frames`, `nodes`, `edges`, `ops`, `back_of_note`, `compress`, `expected_hash` |
| `edit_canvas` | Create or mutate `.canvas` graphs with deterministic non-overlapping spacing | `vault`, `path`, `ops`, `expected_hash` |
| `manage_workspace` | Create/update Spaces and Projects (incl. nested sub-projects and `detach_parent`), append/supersede/pin/promote bi-temporal scratchpads, sync boards, and compact `.obsp` | `vault`, `action` (`create_space` \| `update_space` \| `create_project` \| `update_project` \| `append_scratchpad` \| `update_scratchpad` \| `supersede_scratchpad` \| `pin_scratchpad` \| `promote_scratchpad` \| `compact_store` \| `sync_projections`), `space`, `project`, `parent_project`, `detach_parent`, `include_subproject_tasks`, `scratchpad_id`, `title`, `body`, `kind`, `tags`, `note_refs`, `valid_from`, `valid_until`, `dest_note_path` |
| `manage_tasks` | Create, update, transition (`todo`/`in_progress`/`blocked`/`done`/`cancelled`), track timers, log time, and delete tasks | `vault`, `action` (`create_task` \| `update_task` \| `transition_task` \| `log_time` \| `delete_task`), `task_id`, `title`, `status`, `priority`, `space`, `project`, `note_ref`, `due_at`, `secs` |
| `manage_reminders` | Schedule `at`, `on_note_read`, `on_project_open`, or `on_task_due` reminders; snooze, dismiss, or delete | `vault`, `action` (`create_reminder` \| `snooze_reminder` \| `dismiss_reminder` \| `delete_reminder`), `reminder_id`, `message`, `trigger_type`, `fire_at`, `note_path`, `project`, `task_id`, `lead_mins`, `recurrence`, `snooze_mins` |

### Resources, Subscriptions, and Push Reminders

- `obsidian://daily/today` (`text/markdown`): Today's daily note resolved via `.obsidian/daily-notes.json`
- `obsidian://tags` (`application/json`): Normalized vault tag counts
- `obsidian://stats` (`application/json`): Vault document/chunk counts, semantic status, and Merkle root hash
- `obsidian://vaults` (`application/json`): Configured multi-vault inventory
- `obsidian://reminders/due` (`application/json`): Pending or snoozed reminders due right now (`resources/subscribe` supported)
- `obsidian://note/{+path}` (Resource Template): Direct read access to any `.md`, `.excalidraw.md`, `.excalidraw`, `.canvas`, or `.base` text file, plus base64 binary `blob` reads for `.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, and `.pdf` assets
- `ui://obsidian-mcp/dashboard`, `ui://obsidian-mcp/board`, `ui://obsidian-mcp/graph` (`text/html;profile=mcp-app`): Interactive SEP-1865 MCP Apps wired to `vault_overview`, `tasks_and_reminders`, and `query_graph` (with side-pane and global entrypoints) for search/note previews, drag-and-drop Kanban task transitions, and interactive SVG graph views

**Push Delivery, Completions, and Logging**: When an `at` or `on_task_due` reminder becomes due while an MCP `stdio` session is active, a background Tokio timer task emits `notifications/message` (logger `obsidian-mcp.reminders`, filtered by `logging/setLevel`) and `notifications/resources/updated` (`obsidian://reminders/due`). A background staleness watcher monitors external `.obsidian-mcp/store.obsp` updates and external edits to subscribed `obsidian://note/{+path}` and `obsidian://daily/today` resources, refreshing the index and emitting `notifications/resources/updated`. Passive `on_note_read` triggers are returned inside `read_note` responses. MCP `completion/complete` provides prefix and substring autocomplete for `obsidian://note/{+path}` paths and prompt arguments (`vault`, `days`, `goal`).

### Prompts (3)

- `vault_workflow` (`goal?`): Progressive-disclosure navigation guide
- `daily_briefing` (`vault?`, `days?`): Synthesizes daily notes, tasks, due reminders, and recent changes
- `vault_hygiene` (`vault?`): Audits orphan notes, broken links, and metadata drift

---

## CLI Reference

Running `obsidian-mcp` with no subcommand (or `obsidian-mcp serve`) launches the local MCP `stdio` server (with zero listening sockets and `tokio/net` excluded at compile time).

| Command | Purpose | Key Flags / Subcommands |
| :--- | :--- | :--- |
| `obsidian-mcp [serve]` | Start local `stdio` MCP server | `--vault <PATH>` (repeatable), `--all-vaults`, `--read-only`, `--allow-permanent-delete`, `--no-cache`, `--no-projections`, `--model-dir <DIR>` |
| `obsidian-mcp init <HARNESS>` | Print or write local `stdio` client config | `<claude-desktop \| claude-code \| cursor \| windsurf \| vscode \| antigravity \| gemini-cli \| zed \| cline \| roo-code \| codex \| all>`, `--vault`, `--read-only`, `--project`, `--apply` |
| `obsidian-mcp model` | Manage local embeddings | `status`, `download [--model potion-base-8m \| potion-retrieval-32m] [--model-dir <DIR>]` |
| `obsidian-mcp spaces` | Manage workspace `.obsp` spaces | `list`, `create <NAME> [--slug] [--description]` (`--vault`, `--json`, `--no-projections`) |
| `obsidian-mcp projects` | Manage workspace `.obsp` projects | `list [--space] [--parent]`, `create <NAME> --space <SPACE> [--parent <P>] [--include-subproject-tasks] [--slug] [--description]` (`--vault`, `--json`, `--no-projections`) |
| `obsidian-mcp tasks` | Manage native `.obsp` tasks | `list`, `create <TITLE>`, `start <ID>`, `pause <ID>`, `done <ID>` (`--vault`, `--space`, `--project`, `--json`, `--no-projections`) |
| `obsidian-mcp reminders` | Manage `.obsp` reminders | `list`, `due`, `add <MSG> [--at \| --on-note \| --on-project \| --task]`, `dismiss <ID>` (`--vault`, `--json`) |
| `obsidian-mcp store` | Maintain `.obsp` binary store | `status`, `compact`, `merge --from <OTHER.obsp>`, `sync` (`--vault`, `--json`) |
| `obsidian-mcp plugin` | Install/check local Obsidian plugin | `install [--vault <PATH>] [--plugin-dir <DIR>] [--binary <PATH>] [--enable] [--force] [--json]`, `status [--vault <PATH>] [--json]` |

For remote Streamable HTTP hosting or daemon management, use the optional [`obsidian-mcp-hub`](crates/obsidian-hub/README.md) binary (`cargo build --release --locked -p obsidian-hub`), which provides `serve --http`, `daemon` (`token`, `identity`, `tls-init`, `launchd`, `systemd`), `init <HARNESS> --url ...`, and `plugin install --remote-url ...`.

---

## Client Configuration (11 Harnesses)

Replace `/path/to/obsidian-mcp` with your built binary (or `obsidian-mcp` on `PATH`) and `/path/to/Vault` with your vault path (or omit `--vault` to auto-discover the active vault in `obsidian.json`). Every snippet below can also be generated or applied via `obsidian-mcp init <harness> [--apply]`.

<details>
<summary>1. Claude Code & Claude Desktop</summary>

- **Claude Code**:
  ```bash
  claude mcp add obsidian -- /path/to/obsidian-mcp --vault /path/to/Vault
  ```
- **Claude Desktop** (`.mcpb` extension from `manifest.json`, or `claude_desktop_config.json`):
  ```json
  {
    "mcpServers": {
      "obsidian": {
        "command": "/path/to/obsidian-mcp",
        "args": ["--vault", "/path/to/Vault"]
      }
    }
  }
  ```

</details>

<details>
<summary>2. Cursor, Windsurf, VS Code, Antigravity & Gemini CLI</summary>

- **Cursor** (`~/.cursor/mcp.json` or `.cursor/mcp.json`) / **Windsurf** (`~/.codeium/windsurf/mcp_config.json`) / **Antigravity** (`~/.gemini/config/mcp_config.json`):
  ```json
  {
    "mcpServers": {
      "obsidian": {
        "command": "/path/to/obsidian-mcp",
        "args": ["--vault", "/path/to/Vault"]
      }
    }
  }
  ```
- **VS Code** (`.vscode/mcp.json` or User `mcp.json`):
  ```json
  {
    "servers": {
      "obsidian": {
        "type": "stdio",
        "command": "/path/to/obsidian-mcp",
        "args": ["--vault", "/path/to/Vault"]
      }
    }
  }
  ```
- **Gemini CLI**:
  ```bash
  gemini mcp add obsidian /path/to/obsidian-mcp -- --vault /path/to/Vault
  ```

</details>

<details>
<summary>3. Zed, Cline, Roo Code & Codex CLI</summary>

- **Zed** (`~/.config/zed/settings.json`):
  ```json
  {
    "context_servers": {
      "obsidian": {
        "command": {
          "path": "/path/to/obsidian-mcp",
          "args": ["--vault", "/path/to/Vault"],
          "env": {}
        }
      }
    }
  }
  ```
- **Cline** (`cline_mcp_settings.json`) and **Roo Code** (`mcp_settings.json`):
  ```json
  {
    "mcpServers": {
      "obsidian": {
        "command": "/path/to/obsidian-mcp",
        "args": ["--vault", "/path/to/Vault"],
        "disabled": false
      }
    }
  }
  ```
- **Codex CLI** (`~/.codex/config.toml`):
  ```toml
  [mcp_servers.obsidian]
  command = "/path/to/obsidian-mcp"
  args = ["--vault", "/path/to/Vault"]
  ```

</details>

---

## Security Model

1. **No `unsafe` and no direct `std::fs` or `Command` calls**: `#![forbid(unsafe_code)]` is enforced crate-wide; `clippy.toml` forbids `std::fs::*` and `std::process::Command::new` in production code.
2. **Capability filesystem sandbox (`cap-std` + `FollowSymlinks::No`)**: Every path resolves segment-by-segment inside the canonical vault handle; symlinks and directory escapes are refused with `POLICY_DENIED` without leaking host paths.
3. **Lexical, Unicode, and secret gating**: Enforces NFC/NFKC validation, rejects `..`/NUL/control/UNC/percent-encoded traversal, blocks dot-directories (including `.obsidian`, `.git`, `.trash`, `.obsidian-mcp`) and private keys (`*.pem`, `*.key`, `id_rsa*`, etc.), and honors `.mcpignore` + Obsidian `userIgnoreFilters`.
4. **Input size and depth limits**: Enforces 4 MiB text read/write bounds, 20 MiB binary limits, 64 KiB/depth-32 YAML frontmatter guard (anchors, aliases, and prototype keys rejected), 32 MiB LZ-String decompression cap, and `8000x8000` / 256 MiB image decode limits.
5. **Conservative mutations**: Optimistic hash checks (`expected_hash`), temp-file + `sync_all()` + atomic rename, unified write diffs returned in-response, and soft-delete to `.trash/` by default with `manage_trash` restore.

See [SECURITY.md](SECURITY.md) for the threat model and vulnerability disclosure policy.

---

## Development and Testing

All `cargo` checks below support `--offline` once dependencies have been fetched:

```bash
# Formatting and strict workspace lints (includes disallowed std::fs / Command checks)
cargo fmt --all -- --check
cargo clippy --offline --workspace --all-targets -- -D warnings

# Dev-profile test suite (dependencies compiled at opt-level 2)
cargo test --offline --workspace

# Release-profile test suite (thin-LTO, opt-level 3)
cargo test --offline --workspace --release

# Fat-LTO distribution binary (profile.dist: lto = "fat", codegen-units = 1)
cargo build --offline --profile dist

# Vulnerability scan
cargo audit --no-fetch

# Companion plugin TypeScript tests
(cd obsidian-plugin && bun test)
```

Optional: set `RUSTC_WRAPPER=sccache` (`brew install sccache`) to share compiled dependencies across git worktrees.

---

## Contributing and License

- **Contributing**: See [CONTRIBUTING.md](CONTRIBUTING.md) for PR requirements, test gates, and style rules.
- **License**: Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
