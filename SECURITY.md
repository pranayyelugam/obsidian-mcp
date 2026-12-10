# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `0.1.x` | Yes |

## Security Architecture

`obsidian-mcp` is designed as a pure safe Rust (`#![forbid(unsafe_code)]`), local-first MCP server:

- **Capability filesystem jail (`VaultJail`)**: All vault file operations go through `cap-std` (`>= 4.0.3`) and `cap_fs_ext::FollowSymlinks::No`, walking directory components one-by-one without following symlinks and never leaking canonical host paths in errors.
- **Lexical & Unicode path gating (`PathGate`)**: Normalizes with Unicode NFC, validates NFKC forms, and blocks traversal (`..`, `.`), percent-encoded separators, dot-prefixed paths (`.obsidian`, `.git`, `.trash`, `.env*`), secret filenames, and ignore patterns (`.mcpignore` and `userIgnoreFilters`).
- **Bounded parsing & rendering**: Caps text reads at 4 MiB, binary reads at 20 MiB, LZ-String decompression at 32 MiB, raster inputs at `8000x8000`, and disables external SVG `<image>` href resolution.
- **No network egress during `serve`**: Runtime MCP serving is strictly offline (`model2vec-rs` uses `local-only`; model files are fetched only when the user explicitly runs `obsidian-mcp model download`).
- **Clippy-enforced invariants**: `clippy.toml` forbids direct `std::fs` and `std::process::Command::new` calls outside narrow, reviewed boundaries.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through GitHub Security Advisories:
- https://github.com/pranayyelugam/obsidian-mcp/security/advisories/new

Include reproduction steps, affected version, and impact details. We aim to acknowledge reports within 72 hours and ship a tested fix promptly.
