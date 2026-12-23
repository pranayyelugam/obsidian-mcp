# `obsidian-hub` (`obsidian-mcp-hub`)

**Optional canonical Streamable HTTP hub add-on for `obsidian-mcp`.**

## Why a Separate Crate?

Core [`obsidian-mcp`](../../README.md) is intentionally built as a **pure local-first `stdio` binary with zero listening sockets** (`tokio/net` is not compiled in). Single-PC and corporate/workstation installs get a minimal, socket-free local subprocess with no HTTP server, TLS, or daemon surface.

When you want **one always-on canonical hub** (for example on a Mac mini or Linux VPC) shared across multiple devices (iOS/iPadOS/Android/desktop Obsidian) and remote AI harnesses over MCP Streamable HTTP (`2025-11-25`), build and run `obsidian-mcp-hub` from this crate.

> See the complete architecture and deployment walkthrough in [`docs/HOSTING.md`](../../docs/HOSTING.md).

---

## Build

Requires Rust `1.89+` (Edition 2024):

```bash
cargo build --offline --release -p obsidian-hub
```

The binary is placed at `target/release/obsidian-mcp-hub`. To install onto your `PATH`:

```bash
cargo install --path crates/obsidian-hub --offline
```

---

## Subcommands

| Command | Purpose | Key Flags |
| :--- | :--- | :--- |
| `obsidian-mcp-hub serve` | Run the Streamable HTTP (`2025-11-25`) MCP server + live vault watcher | `--vault <PATH>` (repeatable), `--all-vaults`, `--http <ADDR>` (loopback-only by default, e.g. `127.0.0.1:8787`), `--auth-token-file <PATH>`, `--ephemeral-token`, `--allow-non-loopback`, `--allowed-host <HOST>`, `--allowed-origin <ORIGIN>`, `--identity-key-file <PATH>`, `--require-client-nonce`, `--tls-cert <PATH>`, `--tls-key <PATH>`, `--tls-client-ca <PATH>`, `--watch-interval-ms <MS>`, `--max-sessions <N>`, `--read-only`, `--no-cache`, `--no-projections`, `--model-dir <DIR>` |
| `obsidian-mcp-hub daemon` | Generate bearer tokens, Ed25519 identity, mTLS bundles, and service manifests | `token [--out <PATH>] [--force] [--print] [--json]`, `identity [--out <PATH>] [--force] [--json]`, `tls-init [--host <HOST>] [--out-dir <DIR>] [--client-name <NAME>] [--force] [--json]`, `launchd --vault <PATH> [--bind <ADDR>] [--allowed-host <HOST>] [--apply]`, `systemd --vault <PATH> [--bind <ADDR>] [--allowed-host <HOST>] [--apply]` |
| `obsidian-mcp-hub init <HARNESS>` | Print or apply remote HTTP client configs for supported harnesses | `<claude-desktop \| claude-code \| cursor \| windsurf \| vscode \| antigravity \| gemini-cli \| zed \| cline \| roo-code \| codex \| all>`, `--url <URL>`, `--token-env <VAR>`, `--allow-insecure-http`, `--read-only`, `--project`, `--apply` |
| `obsidian-mcp-hub plugin` | Install/check the Obsidian Companion Plugin in remote HTTP mode | `install [--vault <PATH>] [--plugin-dir <DIR>] [--remote-url <URL>] [--enable] [--force] [--json]`, `status [--vault <PATH>] [--json]` |

---

## Tailscale Serve Example

Keep `obsidian-mcp-hub` bound to loopback (`127.0.0.1:8787`) and let Tailscale Serve terminate private HTTPS on your tailnet:

```bash
# 1. Generate a 256-bit bearer token (0600)
./target/release/obsidian-mcp-hub daemon token

# 2. Install & start launchd service (macOS)
# Keep the hub vault outside ~/Documents/ (e.g. /Users/you/ObsidianVault) so macOS TCC does not block background launchd agents from reading it.
./target/release/obsidian-mcp-hub daemon launchd \
  --vault "/Users/you/ObsidianVault" \
  --allowed-host "mac-mini.tail1234.ts.net" \
  --apply
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.obsidian-mcp-hub.server.plist

# 3. Expose over private tailnet HTTPS
tailscale serve --bg http://127.0.0.1:8787

# 4. Verify health endpoint
curl -fsS https://mac-mini.tail1234.ts.net/health
```

---

## Zero-Trust Hardening

- **Pinned Ed25519 Server Identity + Anti-Replay**: Run `obsidian-mcp-hub daemon identity` (or pass `--identity-key-file <PATH>`) to persist a `0600` non-symlink PKCS#8 Ed25519 keypair. Responses include `X-Obsidian-Server-Proof` signed over `X-Obsidian-Client-Nonce`, request metadata, and response SHA-256; pass `--require-client-nonce` to require anti-replay nonces (`±120s` window) on `/mcp`. In the Companion Plugin (desktop and iOS/iPadOS WKWebView), click **"Verify & Pin Server Key"** to pin the server's public key.
- **Native `rustls` TLS 1.3-only + mTLS**: Generate a pure-Rust `rcgen` Ed25519 private CA and server/client cert bundle (`0600` non-symlink keys) with `obsidian-mcp-hub daemon tls-init --host mac-mini.tail1234.ts.net`, then serve with `--tls-cert`, `--tls-key`, and `--tls-client-ca`.
- **Tailscale Tailnet Lock**: Run `tailscale lock init` to cryptographically sign your hub host's WireGuard node key without trusting Tailscale's control plane.

For full `systemd`, harness `init --url`, Companion Plugin remote setup, and encrypted `restic` off-site backup instructions, see [`../../docs/HOSTING.md`](../../docs/HOSTING.md).
