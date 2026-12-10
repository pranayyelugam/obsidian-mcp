# obsidian-mcp

Fast, secure, local-first Obsidian knowledgebase [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server written in pure safe Rust (`#![forbid(unsafe_code)]`).

## Overview & Key Differentiators

- **Local-first, zero Obsidian runtime or plugin dependency**: Reads vaults directly from disk (including `.obsidian/app.json`, `.obsidian/daily-notes.json`, and Obsidian's global `obsidian.json` registry). No Obsidian desktop app or Local REST API plugin needs to be running.
- **Pure safe Rust (`#![forbid(unsafe_code)]`)**: Zero C++/ONNX runtime dependencies and no `unsafe` blocks in the crate. Dependency minimums in `Cargo.toml` avoid known RustSec advisories (`cap-std >= 4.0.3`, `blake3 >= 1.8.7`, `serde_json >= 1.0.157`, and `rmcp` with `default-features = false`).
- **Progressive disclosure over 14 focused tools**: Combines vault navigation, structured note reading (`outline`, `frontmatter`, `section`, `lines`, batch reads), hybrid search, graph queries, `.base` view evaluation, `.canvas` graph/layout editing, and `.excalidraw.md` semantic/visual inspection and authoring.
- **Zero in-vault artifacts**: Index state is stored out-of-vault in a `0600` `postcard` cache, keeping your vault clean and sync-friendly.

---

## Architecture Overview

### 1. Security (`VaultJail` & `PathGate`)

Every filesystem access passes through `PathGate` and `VaultJail` (`src/security/`):

- **Capability-based sandbox (`VaultJail`)**: Rooted at the canonical vault directory using `cap-std >= 4.0.3` (`cap_std::fs::Dir`) and `cap_fs_ext::FollowSymlinks::No`. Directory segments are opened step-by-step with symlink checks at every level, and canonical host paths are never exposed in error messages.
- **Lexical & Unicode path gating (`PathGate`)**: Normalizes segments with Unicode NFC and validates NFKC + lowercase forms before touching disk. Rejects `..` / `.` traversal, absolute paths, NUL/control bytes, backslashes, UNC/Windows drive prefixes, percent-encoded traversal/separators (`%2e`, `%2f`, `%5c`, `%00`), trailing dots/spaces, and paths exceeding `512` bytes/chars.
- **Hidden, dot-folder & secret blocking**: Blocks dot-prefixed segments (`.obsidian`, `.git`, `.trash`, `.env*`, etc.) and secret filenames (`*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.kdbx`, `id_rsa*`, `id_ed25519*`, `*credentials*`), plus `.mcpignore` and Obsidian `userIgnoreFilters` regexes. Config access is restricted to an explicit allowlist of `.obsidian/app.json` and `.obsidian/daily-notes.json`.
- **Extension & size bounds**: Writes and move destinations are restricted to `.md`, `.canvas`, `.base`, and `.excalidraw` (including `.excalidraw.md`). Binary reads are restricted to `.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.svg`, `.pdf`, `.excalidraw`, `.canvas`, `.md`, and `.base` (capped at 4 MiB text / 20 MiB binary).
- **Atomic writes & optimistic concurrency**: `write_atomic` creates temporary files with `create_new(true)` + `FollowSymlinks::No`, calls `sync_all()`, and atomically renames under a write mutex. Mutating tools validate `expected_hash` (short SHA-256) to prevent silent overwrites.
- **Safe deletion & read-only enforcement**: `delete_note` soft-deletes to `.trash/` by default; permanent deletion requires both `--allow-permanent-delete` and `permanent: true` with an exact `confirm_path` match. Passing `--read-only` omits all 7 mutating tools from `tools/list` and rejects write calls.

### 2. Knowledgebase Engine (`src/index/`)

- **4-level BLAKE3 Merkle tree & `merkle_diff`**: Domain-separated BLAKE3 hashes across chunks/embeds (`v1:chunk\0`, `v1:embed\0`) and frontmatter (`v1:frontmatter\0`) -> files (`v1:file\0`) -> directories (`v1:dir\0`) -> vault root (`v1:vault\0`). Up to 50 historical snapshots are retained in memory (`MAX_MERKLE_HISTORY`) to compute chunk-level diffs (`diff_snapshots`) via `vault_overview(mode="changes", since_hash=...)`.
- **512-bit cache-line-blocked trigram Bloom filters**: `BlockedTrigramBloom` stores `[u64; 8]` (512-bit) blocks with `k = 4` probes (~6.24 bits/trigram) over lowercased UTF-8 trigrams. `regex-syntax` HIR analysis (`extract_trigram_query_for_regex` / `extract_trigram_query_for_exact`) prunes non-matching files before scanning in `exact` and `regex` modes with zero false negatives.
- **Hybrid 3-way RRF search**:
  - **BM25F**: Field-weighted inverted index (`title: 3.0`, `aliases: 2.5`, `headings: 2.0`, `tags: 1.5`, `body: 1.0`, `k1 = 1.2`, `b = 0.75`).
  - **SIMD `i8` vector slab**: Symmetric `i8` scalar quantization (`scale = max_abs / 127.0`) scanned in parallel (`rayon`) using runtime-dispatched `pulp` SIMD integer dot products (`simd_dot_i8`). Optional local static embeddings use `model2vec-rs` (`local-only`) with `minishlab/potion-base-8M` (`model.safetensors`, `tokenizer.json`, `config.json`).
  - **CSR Personalized PageRank**: Compressed sparse row (CSR) graph over explicit document links and rare shared tags, running 8-iteration PPR (`alpha = 0.85`) seeded from top candidates.
  - **3-way Reciprocal Rank Fusion (RRF)**: Combines BM25F (`1.0`), cosine-gated vector similarity (`0.75`, ignoring matches `< 0.30` to prevent small-model noise), and PPR (`0.35`) with `RRF_K = 60.0`.
- **Out-of-vault `0600` `postcard` cache**: Persisted at `<cache_dir>/obsidian-mcp/<blake3_16_slug>/index.bin` (`0700` dir, `0600` file on Unix) with an `OBSMCP01` magic header, schema version, and trailing BLAKE3 checksum.

### 3. Excalidraw, Canvas, Bases & Visual Pipeline (`src/parsers/`)

- **Excalidraw semantic graph & spatial fallbacks**: Parses `.excalidraw` JSON and `.excalidraw.md` (both `compressed-json` LZ-String and plain `json`, preserving `back_of_note` Markdown) into frames, nodes, edges, standalone text, `vault_links`, and Mermaid output, with spatial/geometric inference for unbound text and connectors.
- **3-tier PNG visual rendering (`<= 1568 px` default)**:
  1. Fresh companion `.excalidraw.png` / `.png` (`mtime >= source_mtime_ns`, when no `frame` zoom is specified)
  2. Fresh companion `.excalidraw.svg` / `.svg` rasterized via `resvg`
  3. Direct pure-Rust Excalidraw scene -> SVG -> `resvg` PNG rendering (also used for `frame` zoom)
  - Standalone images (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.svg`) are bounded (`8000x8000` / 256 MiB max decode) and returned as PNG capped at `max_px` (default `1568`, clamped `200..=2048`).
- **Authoring & mutation**: `edit_excalidraw` creates or incrementally patches `.excalidraw.md` diagrams while preserving layout and LZ-String compression; `edit_canvas` creates or patches `.canvas` files with deterministic non-overlapping auto-layout.

---

## MCP Surface

### Read-Only Tools (7)

| Tool | Purpose | Key Parameters |
| :--- | :--- | :--- |
| `vault_overview` | Inspect vault stats, tree, recent files, tags, frontmatter property schema, configured vaults, or Merkle diffs | `vault`, `mode` (`stats` \| `tree` \| `recent` \| `tags` \| `properties` \| `vaults` \| `changes`), `folder`, `depth`, `since_hash`, `tag_prefix`, `limit`, `cursor` |
| `read_note` | Read a single note, daily note, or batch (up to 20) with view projection and optional graph links | `vault`, `path`, `paths`, `daily`, `date`, `view` (`full` \| `outline` \| `frontmatter` \| `section` \| `lines`), `target_type`, `target`, `start_line`, `end_line`, `include_links` |
| `search_vault` | Search Markdown, Excalidraw, Canvas, and Base documents with metadata filters | `vault`, `query`, `mode` (`hybrid` \| `bm25` \| `semantic` \| `exact` \| `regex`), `folder`, `tags`, `frontmatter`, `doc_type`, `tasks`, `modified_after`, `modified_before`, `limit`, `cursor`, `max_matches_per_file`, `include_snippets` |
| `query_graph` | Traverse the vault link graph | `vault`, `query` (`backlinks` \| `outlinks` \| `neighborhood` \| `orphans` \| `hubs` \| `unresolved` \| `shortest_path`), `path`, `to`, `hops`, `limit` |
| `inspect_visual` | Extract Excalidraw semantic graph + optional PNG preview, or rasterize/inspect vault images with embedders | `vault`, `path`, `include_image`, `frame`, `max_px` |
| `read_canvas` | Read a `.canvas` file as nodes, edges, and referenced vault files | `vault`, `path`, `include_layout` |
| `query_base` | Evaluate an Obsidian Bases (`.base`) YAML view query over indexed notes | `vault`, `path`, `view`, `limit`, `offset` |

### Write Tools (7, disabled by `--read-only`)

| Tool | Purpose | Key Parameters |
| :--- | :--- | :--- |
| `create_note` | Create a note or daily note with optional template (`{{date}}`, `{{time}}`, `{{title}}`) and frontmatter | `vault`, `path`, `daily`, `date`, `content`, `frontmatter`, `template`, `overwrite`, `expected_hash` |
| `edit_note` | Edit a note or daily note via exact/regex replace, heading/block section patch, append, or frontmatter-safe prepend | `vault`, `path`, `daily`, `date`, `mode` (`replace` \| `patch_section` \| `append` \| `prepend`), `old_string`, `new_string`, `replace_all`, `is_regex`, `include_frontmatter`, `target_type`, `target`, `operation`, `content`, `expected_hash` |
| `update_frontmatter` | Atomically set/delete YAML frontmatter keys and add/remove tags or aliases | `vault`, `path`, `set`, `delete`, `add_tags`, `remove_tags`, `add_aliases`, `remove_aliases`, `expected_hash` |
| `move_note` | Move/rename a note or asset and rewrite incoming links across Markdown, Excalidraw, and Canvas | `vault`, `from_path`, `to_path`, `overwrite`, `update_links`, `dry_run`, `expected_hash` |
| `delete_note` | Soft-delete to `.trash/` (default), permanently delete when policy allows and `confirm_path` matches, or remove an empty directory | `vault`, `path`, `permanent`, `confirm_path`, `expected_hash`, `cleanup_empty_parents` |
| `edit_excalidraw` | Create or incrementally patch an `.excalidraw.md` diagram | `vault`, `path`, `action` (`create` \| `patch`), `title`, `frames`, `nodes`, `edges`, `ops`, `back_of_note`, `compress`, `expected_hash` |
| `edit_canvas` | Create or mutate a `.canvas` file (`create`, `add_node`, `add_edge`, `update_node`, `remove_node`, `remove_edge`) | `vault`, `path`, `ops`, `expected_hash` |

### MCP Resources & Resource Templates

- `obsidian://daily/today` (`text/markdown`) — Today's daily note in the default vault (via `.obsidian/daily-notes.json`)
- `obsidian://tags` (`application/json`) — Tag frequency index of the default vault
- `obsidian://stats` (`application/json`) — Summary counts, semantic status, and Merkle root hash
- `obsidian://vaults` (`application/json`) — Metadata for all configured vaults
- `obsidian://note/{+path}` (Resource Template) — Read any `.md`, `.excalidraw.md`, `.excalidraw`, `.canvas`, or `.base` file from the default vault by relative path

### MCP Prompts

- `vault_workflow` (`goal?`) — Progressive-disclosure guide for exploring and reading a vault
- `daily_briefing` (`vault?`, `days?`) — Synthesize today's daily note, open tasks, and recent edits
- `vault_hygiene` (`vault?`) — Audit orphan notes, unresolved links, and frontmatter/tag drift

---

## Quickstart & CLI Reference

### Build from Source

Requires Rust `1.89+` (Edition 2024):

```bash
git clone https://github.com/pranayyelugam/obsidian-mcp.git
cd obsidian-mcp
cargo build --release
# Binary is at target/release/obsidian-mcp
```

### CLI Flags & Environment Variables

`obsidian-mcp` runs the MCP stdio server by default (or explicitly via `obsidian-mcp serve`):

| Flag / Env | Description |
| :--- | :--- |
| `--vault <PATH>` | Vault directory path (repeatable for multi-vault). Overrides `OBSIDIAN_VAULT_PATH` and `obsidian.json`. |
| `--all-vaults` | Expose all valid vaults discovered in Obsidian's `obsidian.json`. |
| `--read-only` | Enforce read-only mode (write tools are omitted from `tools/list` and rejected). |
| `--allow-permanent-delete` | Allow `delete_note(permanent=true)` when `confirm_path` matches `path`. |
| `--no-cache` | Disable out-of-vault `postcard` index caching. |
| `--model-dir <DIR>` | Directory containing local model files (`model.safetensors`, `tokenizer.json`, `config.json`). |
| `OBSIDIAN_VAULT_PATH` | Environment variable fallback when `--vault` is omitted. |

### Optional Local Semantic Embeddings (`minishlab/potion-base-8M`)

Without a local model directory, `obsidian-mcp` automatically runs in BM25F + Graph mode (`NoopEmbedder`). To enable local static vector search in `semantic` and `hybrid` modes (loaded strictly offline via `model2vec-rs`), download `minishlab/potion-base-8M` into the default model cache directory using the built-in CLI:

```bash
# Check current local model cache status
obsidian-mcp model status

# Explicitly download and verify model.safetensors, tokenizer.json, config.json
obsidian-mcp model download
```

Default auto-discovered model cache directory:
- **macOS**: `~/Library/Caches/obsidian-mcp/models/potion-base-8M`
- **Linux**: `~/.cache/obsidian-mcp/models/potion-base-8M`
- **Windows**: `%LOCALAPPDATA%\obsidian-mcp\models\potion-base-8M`

### Automatic Harness Configuration (`init`)

Generate (dry-run) or merge (`--apply`) configuration for any of the 11 supported MCP harnesses:

```bash
# Preview config for a single harness or all 11 harnesses
obsidian-mcp init cursor --vault /path/to/Vault
obsidian-mcp init all --vault /path/to/Vault --read-only

# Merge `"obsidian"` cleanly into the harness config file on disk
obsidian-mcp init claude-code --vault /path/to/Vault --apply
```

---

## Client / Harness Setup (11 Harnesses)

Replace `/path/to/obsidian-mcp` with your installed binary path (e.g. `obsidian-mcp` on `PATH` or `target/release/obsidian-mcp`) and `/path/to/Vault` with your vault directory (or omit `--vault /path/to/Vault` to auto-discover the active vault from `obsidian.json`).

### 1. Claude Desktop
- **`.mcpb` bundle**: Install the `.mcpb` archive built from `manifest.json` via Claude Desktop Extensions settings and select your Obsidian Vault Directory.
- **Manual `claude_desktop_config.json`**:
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

### 2. Claude Code
```bash
claude mcp add obsidian -- /path/to/obsidian-mcp --vault /path/to/Vault
```

### 3. Cursor
Add to `~/.cursor/mcp.json` (global) or `.cursor/mcp.json` (project):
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

### 4. Windsurf
Add to `~/.codeium/windsurf/mcp_config.json`:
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

### 5. VS Code (Copilot / MCP)
Add to `.vscode/mcp.json` or User `mcp.json`:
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

### 6. Antigravity
Add to `~/.gemini/config/mcp_config.json` (or `<workspace>/.agents/mcp_config.json` with `--project`):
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

### 7. Gemini CLI
```bash
gemini mcp add obsidian /path/to/obsidian-mcp -- --vault /path/to/Vault
```
Or add `"mcpServers": { "obsidian": { "command": "/path/to/obsidian-mcp", "args": ["--vault", "/path/to/Vault"] } }` to `~/.gemini/settings.json`.

### 8. Zed
Add to `~/.config/zed/settings.json`:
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

### 9. Cline
Add to Cline's `cline_mcp_settings.json`:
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

### 10. Roo Code
Add to Roo Code's `mcp_settings.json`:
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

### 11. Codex CLI
Add to `~/.codex/config.toml`:
```toml
[mcp_servers.obsidian]
command = "/path/to/obsidian-mcp"
args = ["--vault", "/path/to/Vault"]
```

---

## Security, Contributing & License

- **Security Policy**: See [SECURITY.md](SECURITY.md) for security boundaries and private vulnerability reporting.
- **Contributing**: See [CONTRIBUTING.md](CONTRIBUTING.md) for development checks (`cargo fmt`, `cargo clippy`, `cargo test --release`, `cargo audit`).
- **License**: Dual-licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE).
