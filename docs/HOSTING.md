# Single-Hub Multi-Device & Remote Harness Hosting Runbook

This guide sets up **one canonical always-on `obsidian-mcp-hub` brain** (from the optional [`crates/obsidian-hub`](../crates/obsidian-hub/README.md) add-on crate; recommended host: your Mac mini) so every AI harness (Claude Code, Antigravity, Cursor, Codex, VS Code, Gemini CLI, etc.) and every Obsidian client (macOS, Windows, Linux, iOS, iPadOS, Android) shares one hot in-memory Merkle/BM25F/SIMD index and one conflict-free `.obsidian-mcp/store.obsp` workspace. Core `obsidian-mcp` stays pure local-first `stdio` with zero listening sockets (`tokio/net` not compiled in) for clean single-PC installs.

```text
                    ┌──────────────────────────────────────────┐
                    │       Mac Mini (Canonical Home Hub)      │
                    │  • Vault (~/.vault) + .obsp store        │
                    │  • obsidian-mcp-hub serve --http 127...  │
                    │    (launchd daemon + live file watcher)  │
                    │  • Tailscale Serve (auto HTTPS TLS)      │
                    └───────────────────┬──────────────────────┘
                                        │  Private Tailscale Mesh (WireGuard)
           ┌────────────────────────────┼────────────────────────────┐
           ▼                            ▼                            ▼
  ┌─────────────────┐        ┌─────────────────────┐      ┌─────────────────────┐
  │ AI Harnesses    │        │ Obsidian on Devices │      │ Your VPC            │
  │ (MacBook, VMs,  │        │ (Mac, iPhone, iPad) │      │ (Encrypted Backup)  │
  │  Claude Code,   │        │ • Notes: Obsidian   │      │ • Hourly restic     │
  │  Antigravity,   │        │   Sync or LiveSync  │      │   snapshots over    │
  │  Cursor, Codex) │        │   (skip .obsp!)     │      │   Tailscale         │
  │                 │        │ • Plugin: Remote    │      │ • Optional Caddy    │
  │ Single MCP URL: │        │   HTTP MCP mode     │      │   relay if cloud    │
  │ https://mini... │        │   (Desktop + Mobile)│      │   connectors needed │
  └─────────────────┘        └─────────────────────┘      └─────────────────────┘
```

---

## 1. Security Defaults Built Into `obsidian-mcp-hub`

1. **Loopback-only by default (or native `rustls` TLS 1.3-only + mTLS)**: `serve --http` refuses non-loopback binds (`0.0.0.0`) unless `--allow-non-loopback` is passed explicitly. Terminate HTTPS via Tailscale Serve / Caddy on loopback, or pass `--tls-cert`, `--tls-key`, and `--tls-client-ca` (generated via `daemon tls-init --host <HOST>` using a pure-Rust `rcgen` Ed25519 private CA) for direct TLS 1.3-only + mTLS with `0600` non-symlink key enforcement.
2. **Constant-time 256-bit Bearer Auth**: Every `/mcp` request (`POST`, `GET`, `DELETE`) requires `Authorization: Bearer <token>`, verified via SHA-256 + `subtle::ConstantTimeEq`. Token files must be non-symlinks with `0600` (or stricter) permissions.
3. **Pinned Ed25519 Server Identity + Challenge-Response Anti-Replay**: `daemon identity` / `--identity-key-file` maintains a `0600` Ed25519 keypair that signs every response (`X-Obsidian-Server-Proof` bound to `X-Obsidian-Client-Nonce` and response SHA-256). Pass `--require-client-nonce` to require `X-Obsidian-Client-Nonce` + `X-Obsidian-Client-Timestamp` (`±120s` replay window) on `/mcp`.
4. **DNS-Rebinding & Origin Protection**: Every request checks the `Host` header against `localhost` / `127.0.0.1` / `[::1]` plus explicit `--allowed-host` entries (`403 Forbidden` otherwise). Browser/WebView `Origin` headers allow only `app://obsidian.md`, `capacitor://localhost`, loopback origins, and explicit `--allowed-origin` entries.
5. **Bounded HTTP/1.1 Parser**: 64 concurrent connections max, 16 KiB header limit, 8 MiB body limit, strict header/chunked validation, idle session expiry (1 hour).

---

## 2. Mac Mini Hub Setup (Recommended)

### Step A: Build Hub Binary & Optional Local Embeddings

```bash
cargo build --offline --release -p obsidian-hub

# Optional: build core CLI to download local embedding presets
cargo build --offline --release
./target/release/obsidian-mcp model download --model potion-retrieval-32m
```

### Step B: Generate Bearer Token & Server Identity

```bash
./target/release/obsidian-mcp-hub daemon token
# Writes 0600 file at: ~/.config/obsidian-mcp/http-token (macOS: ~/Library/Application Support/obsidian-mcp/http-token)

# Optional: pre-generate/inspect the persistent 0600 Ed25519 server identity keypair
./target/release/obsidian-mcp-hub daemon identity
```

### Step C: Install & Start the `launchd` Background Service

Replace `<VAULT_PATH>` and `<TAILNET_HOST>` (your Mac mini's Tailscale MagicDNS hostname, e.g. `mac-mini.tail1234.ts.net`):

> **macOS TCC note**: Keep the hub vault outside `~/Documents/` (for example `/Users/you/ObsidianVault`) because macOS TCC blocks background `launchd` agents from reading `~/Documents/` and can cause startup hangs.

```bash
./target/release/obsidian-mcp-hub daemon launchd \
  --vault "/Users/you/ObsidianVault" \
  --allowed-host "mac-mini.tail1234.ts.net" \
  --apply

launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.obsidian-mcp-hub.server.plist
```

### Step D: Expose Over Private HTTPS With Tailscale Serve

```bash
tailscale serve --bg http://127.0.0.1:8787
```

Verify unauthenticated health check and authenticated MCP reachability:

```bash
curl -fsS https://mac-mini.tail1234.ts.net/health
```

### Step E: Zero-Trust Hardening (Optional)

- **Tailscale Tailnet Lock** (cryptographically sign your Mac mini's WireGuard node key without trusting Tailscale's control plane):
  ```bash
  tailscale lock init
  ```
- **Native `rustls` TLS 1.3-only + Mutual TLS (mTLS)** (pure-Rust `rcgen` Ed25519 private CA + `0600` non-symlink key enforcement):
  ```bash
  ./target/release/obsidian-mcp-hub daemon tls-init --host mac-mini.tail1234.ts.net
  ./target/release/obsidian-mcp-hub serve \
    --vault "/Users/you/ObsidianVault" \
    --http 127.0.0.1:8787 \
    --allowed-host "mac-mini.tail1234.ts.net" \
    --identity-key-file ~/.config/obsidian-mcp/identity.ed25519 \
    --require-client-nonce \
    --tls-cert ~/.config/obsidian-mcp/tls/server.crt \
    --tls-key ~/.config/obsidian-mcp/tls/server.key \
    --tls-client-ca ~/.config/obsidian-mcp/tls/ca.crt
  ```

---

## 3. Linux VPC Alternative (`systemd --user`)

If you prefer running the canonical hub on a Linux VPC instead of your Mac mini (keep disk encryption enabled and restrict ingress to Tailscale or TLS + Caddy):

```bash
./target/release/obsidian-mcp-hub daemon token
./target/release/obsidian-mcp-hub daemon systemd \
  --vault "/srv/obsidian/vault" \
  --allowed-host "vault-hub.tail1234.ts.net" \
  --apply

systemctl --user enable --now obsidian-mcp-hub.service
loginctl enable-linger "$USER"
tailscale serve --bg http://127.0.0.1:8787
```

---

## 4. Wire Every AI Harness (`init --url`)

On your laptop, workstation, or cloud dev box, export the token in your shell profile (`~/.zshrc` / `~/.bashrc`):

```bash
export OBSIDIAN_MCP_TOKEN="omcp_..."
```

Then configure any of the 11 supported harnesses with one command:

```bash
# Dry-run print for any harness
obsidian-mcp-hub init claude-code --url https://mac-mini.tail1234.ts.net/mcp
obsidian-mcp-hub init cursor      --url https://mac-mini.tail1234.ts.net/mcp --apply
obsidian-mcp-hub init antigravity --url https://mac-mini.tail1234.ts.net/mcp --apply
obsidian-mcp-hub init codex       --url https://mac-mini.tail1234.ts.net/mcp --apply
```

---

## 5. Note Sync & Companion Plugin (Desktop + iOS / Android)

### Note Sync (Exclude `.obsidian-mcp/`)
- **Pull-Only Offline Mirror (Recommended for Read-Heavy & Flight Use)**: Built directly into the companion plugin in Remote Hub mode—enable **Offline Mirror (Pull-Only from Hub)** on client devices only (MacBook, iPhone, iPad; never on the hub host) for zero-infrastructure one-way Merkle delta sync of notes and media with conflict-safe `.local-edit-*` backups.
- **Two-Way Sync (Obsidian Sync or Self-Hosted LiveSync)**: If you edit notes heavily across devices, Markdown/Excalidraw files can sync via **Obsidian Sync** or **Self-Hosted LiveSync** (CouchDB on your Mac mini over Tailscale).

**Critical rule**: Never sync `.obsidian-mcp/` between devices. Exclude `.obsidian-mcp` in your sync plugin / ignore filters so `store.obsp` has a single canonical writer on the hub (Offline Mirror never syncs `.obsidian-mcp/`).

### Companion Plugin in Remote Mode (Works on Mobile Too)
1. Build and install the plugin on your desktop vault:
   ```bash
   (cd obsidian-plugin && bun run build)
   ./target/release/obsidian-mcp-hub plugin install \
     --vault "/Users/you/ObsidianVault" \
     --remote-url "https://mac-mini.tail1234.ts.net/mcp" \
     --enable
   ```
2. On iPhone/iPad/Android (or desktop devices under **Remote Hub Add-On (Optional — obsidian-mcp-hub)**), open **Settings → Community plugins → Obsidian MCP Workspace**:
   - On desktop, expand **Remote Hub Add-On (Optional — obsidian-mcp-hub)** and enable **Use Remote Hub (Streamable HTTP)** (mobile connects via Remote Streamable HTTP automatically)
   - **Remote MCP server URL**: `https://mac-mini.tail1234.ts.net/mcp`
   - **Bearer auth token**: paste your `omcp_...` token (from `obsidian-mcp-hub daemon token`) and tap **Test & Reconnect**.
   - **Verify & Pin Server Key**: tap **"Verify & Pin Server Key"** (works on desktop AND iOS/iPadOS WKWebView!) to run an `X-Obsidian-Client-Nonce` / `X-Obsidian-Server-Proof` challenge-response check and pin the hub's Ed25519 public key.

Now mobile edits sync to the Mac mini vault → `obsidian-mcp-hub`'s live watcher (`--watch-interval-ms`, default `2000`) incrementally re-indexes only the changed chunks → SSE notifies your connected Obsidian tabs and AI harnesses automatically.

---

## 6. Off-Site Encrypted Backup to Your VPC (`restic`)

Use your VPC as an encrypted off-site backup target over Tailscale (`sftp:` / `rest:`):

```bash
# Run hourly via launchd/cron on Mac mini
export RESTIC_REPOSITORY="sftp:backup@vpc.tail1234.ts.net:/var/backups/obsidian-restic"
export RESTIC_PASSWORD_FILE="$HOME/.config/obsidian-mcp/restic-pass"

restic backup "/Users/you/ObsidianVault" --exclude ".obsidian-mcp/*.tmp*"
restic forget --keep-hourly 24 --keep-daily 14 --keep-weekly 8 --prune
```

---

## 7. Hardened Production Deployment & Append-Only Backups

For production container, cloud VM, and ransomware-resistant backup deployments, see the full runbook in [`deploy/README.md`](../deploy/README.md):

- **Rootless Distroless Docker + Seccomp** ([`deploy/docker/docker-compose.yml`](../deploy/docker/docker-compose.yml) + [`deploy/docker/seccomp-obsidian-hub.json`](../deploy/docker/seccomp-obsidian-hub.json)): Runs the `gcr.io/distroless/cc-debian12:nonroot` (`65532:65532`) image with a read-only root filesystem, `cap_drop: [ALL]`, `no-new-privileges:true`, resource limits, and a strict seccomp syscall allowlist bound to `127.0.0.1:8787` (with an optional Tailscale Serve sidecar).
- **Hardened AWS AMI via Packer** ([`deploy/cloud/packer-obsidian-hub.pkr.hcl`](../deploy/cloud/packer-obsidian-hub.pkr.hcl) + [`deploy/cloud/harden-linux.sh`](../deploy/cloud/harden-linux.sh)): Builds an encrypted GP3 EBS Ubuntu 24.04 LTS AMI with IMDSv2 required (`http_tokens = "required"`), Tailscale-only UFW rules (`tailscale0`, zero public ports), CIS `sysctl` hardening, and a strict `systemd` service unit.
- **Ransomware-Resistant VPC Backups** ([`deploy/cloud/cloud-init.yaml`](../deploy/cloud/cloud-init.yaml)): Provisions an isolated backup node running `restic rest-server --append-only` behind Tailscale Serve so hub hosts can push hourly encrypted snapshots without having permission to delete or overwrite historical backups.
