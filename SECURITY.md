# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `0.2.x` | Yes |
| `0.1.x` | Security fixes only |

## Defense-in-Depth Architecture

`obsidian-mcp` isolates pure-local workstation usage from optional remote multi-device hosting across distinct binaries, memory-safe Rust crates, OS sandboxes, and supply-chain verification gates.

### 1. Core Local Server (`obsidian-mcp`) vs Optional Remote Hub (`obsidian-mcp-hub`)

- **Pure-local `stdio` core (`obsidian-mcp`)**: Communicates strictly over standard input/output (`stdio`). It has zero `tokio/net` dependencies, opens zero listening TCP/UDP sockets, and exposes no `--http`, `daemon`, `--url`, `--remote-url`, or `tailscale` flags (enforced in CI).
- **Optional remote Streamable HTTP hub (`crates/obsidian-hub` / `obsidian-mcp-hub`)**: Isolates all network listeners, HTTP/1.1 parsing, authentication, and daemon installers into a separate crate and binary so single-device workstations never carry network-listening code.

### 2. Core Rust & Filesystem Sandbox (`obsidian-core`)

- **Memory safety**: `#![forbid(unsafe_code)]` across the server and core crates, with `clippy.toml` banning direct `std::fs` and `std::process::Command::new` calls outside narrow, audited boundaries.
- **Capability filesystem jail (`VaultJail`)**: Every vault file operation routes through `cap-std` (`>= 4.0.3`) and `cap_fs_ext::FollowSymlinks::No`, traversing directory components one-by-one without following symlinks and never leaking canonical host paths in error messages.
- **Lexical & Unicode path gating (`PathGate`)**: Normalizes paths with Unicode NFC, validates NFKC forms, and blocks traversal (`..`, `.`), percent-encoded separators, dot-prefixed internal paths (`.obsidian`, `.git`, `.trash`, `.env*`), secret filenames, and ignore patterns (`.mcpignore` and `userIgnoreFilters`).
- **Bounded parsing & rendering**: Caps text reads at 4 MiB, binary reads at 20 MiB, LZ-String decompression at 32 MiB, raster inputs at `8000x8000`, and disables external SVG `<image>` href resolution.
- **Offline `serve`**: Runtime MCP serving is strictly offline (`model2vec-rs` uses `local-only`; model files are fetched only when the user explicitly runs `obsidian-mcp model download`).

### 3. Remote Streamable HTTP Hub Hardening (`obsidian-mcp-hub`)

- **Loopback-only default & optional native TLS 1.3 / mTLS**: Refuses non-loopback binds (`0.0.0.0`) unless `--allow-non-loopback` is explicitly supplied. Traffic can be terminated by Tailscale Serve / a local reverse proxy on loopback or directly by `obsidian-mcp-hub` via native `rustls` TLS 1.3-only (`--tls-cert`, `--tls-key`) with optional WebPKI mutual TLS (`--tls-client-ca`). Private keys (`--tls-key`, `--identity-key-file`) are enforced to be `0600` non-symlinks.
- **Pure-Rust Ed25519 CA & mTLS bundle (`obsidian-mcp-hub daemon tls-init`)**: Generates a local Ed25519 private Root CA, server certificate chain, and client mTLS certificate bundle via `rcgen` (`ca.crt`/`ca.key`, `server.crt`/`server.key`, `client.crt`/`client.key`) with `0600` private key permissions.
- **Pinned Ed25519 server identity & challenge-response anti-replay**: `obsidian-mcp-hub daemon identity` (or `serve --identity-key-file <PATH>`) manages a `0600` PKCS#8 Ed25519 server identity keypair. Responses attach `X-Obsidian-Server-Pubkey`, `X-Obsidian-Server-Key-Id`, `X-Obsidian-Server-Timestamp`, and `X-Obsidian-Server-Proof` (signing canonical `obsidian-mcp-hub-proof-v1` over method, path, host, `X-Obsidian-Client-Nonce`, server timestamp, and body SHA-256). Enabling `--require-client-nonce` enforces `X-Obsidian-Client-Nonce` + `X-Obsidian-Client-Timestamp` (`±120s` skew, bounded `8192`-entry sliding-window replay guard) on `/mcp`.
- **Tailscale Tailnet Lock**: Pair with `tailscale lock init` to cryptographically sign your Mac mini's WireGuard node key so peers do not rely solely on Tailscale's control plane.
- **Constant-time 256-bit Bearer authentication**: Tokens are generated via OS CSPRNG (`getrandom`) into `0600` non-symlink files (checked to be `<= 8 KiB` and `>= 32` characters) and verified via SHA-256 + `subtle::ConstantTimeEq`. Configuration `Debug` output redacts secrets (`[REDACTED]`).
- **DNS-rebinding & Origin guards**: Every request validates the `Host` header against loopback names and explicit `--allowed-host` entries (`403 Forbidden` otherwise). Browser/WebView `Origin` headers are restricted to `app://obsidian.md`, `capacitor://localhost`, loopback origins, and explicit `--allowed-origin` entries.
- **HTTP security headers**: All responses emit `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'`, and `Cache-Control: no-store`.
- **Fail-closed peer-IP auth rate limiting**: Repeated authentication failures per socket peer IP trigger `429 Too Many Requests` via a bounded-memory `AuthRateLimiter` (`10` failures / `60s` window, max `1024` tracked IPs), deliberately ignoring untrusted `X-Forwarded-For` headers so attackers cannot spoof client IPs.
- **Dedicated SSE concurrency isolation**: Caps active `GET /mcp` SSE streams at `MAX_SSE_CONNECTIONS = 32` inside `MAX_CONCURRENT_CONNECTIONS = 64` (returning `503 Service Unavailable` when exhausted), preventing long-lived SSE streams from starving `POST /mcp`, `DELETE /mcp`, or `GET /health`.
- **Bounded HTTP/1.1 parser & session lifecycle**: Enforces 64 max concurrent connections, 16 KiB header limit, 64 headers max, 8 MiB body limit, strict header/chunked validation, read/response timeouts, and 1-hour idle session expiry (`SESSION_IDLE_TTL`).

### 4. Companion Plugin Offline Mirror Hardening

- **1-click Ed25519 server key pinning**: Tap **"Verify & Pin Server Key"** in plugin settings (supported on desktop and iOS/iPadOS WKWebView) to verify `X-Obsidian-Server-Proof` against an `X-Obsidian-Client-Nonce` challenge and pin the hub's Ed25519 public key.
- **Redirect & credential isolation**: Plugin `fetch` calls enforce `redirect: "error"` so Bearer tokens cannot leak across HTTP redirects, and URLs are stripped of embedded credentials before persisting `mirror-manifest.json`.
- **Path & size caps**: Rejects mirror paths exceeding 512 characters, targeting dot-prefixed internal directories, or using Windows-reserved filenames, and bounds downloads at 25 MiB per file and 10,000 files total.
- **Prototype-safe state & non-destructive conflict recovery**: Manifest lookups are prototype-safe, and conflicting local edits are preserved as non-destructive `.local-edit-*` backup files rather than overwritten.

### 5. OS, Container, Cloud & Backup Hardening

- **Linux `systemd --user` (`obsidian-mcp-hub daemon systemd`)**: CIS-aligned isolation with `NoNewPrivileges=true`, `PrivateTmp=true`, `PrivateDevices=true`, `ProtectSystem=strict`, `ProtectControlGroups=true`, `ProtectKernelTunables=true`, `ProtectKernelModules=true`, `ProtectKernelLogs=true`, `ProtectClock=true`, `ProtectHostname=true`, `ProtectProc=invisible`, `ProcSubset=pid`, `RestrictNamespaces=true`, `RestrictSUIDSGID=true`, `LockPersonality=true`, `MemoryDenyWriteExecute=true`, `SystemCallArchitectures=native`, `SystemCallFilter`, `CapabilityBoundingSet=`, `AmbientCapabilities=`, `UMask=0077`, `LimitNOFILE=4096`, `TasksMax=128`, and `MemoryMax=1G`.
- **macOS `launchd` (`obsidian-mcp-hub daemon launchd`)**: Sets `Umask` (`63` / `0077`), `ProcessType` (`Background`), and `SoftResourceLimits` (`NumberOfFiles=4096`).
- **Rootless Distroless Docker (`Dockerfile`, `deploy/docker/`)**: Runs `gcr.io/distroless/cc-debian12:nonroot` as UID/GID `65532:65532` with `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, bounded `pids_limit`/`mem_limit`/`ulimits`, and a custom seccomp syscall allowlist (`deploy/docker/seccomp-obsidian-hub.json`).
- **Hardened AWS AMI (`deploy/cloud/packer-obsidian-hub.pkr.hcl`, `deploy/cloud/harden-linux.sh`)**: Enforces IMDSv2 (`http_tokens = "required"`), encrypted GP3 EBS volumes (`encrypt_boot = true`), Tailscale-only UFW ingress (`tailscale0`), hardened SSH/sysctl defaults, and a strict `systemd` unit.
- **Ransomware-resistant backups (`deploy/cloud/cloud-init.yaml`)**: Runs `restic rest-server --append-only` in a `0700` locked-down repository over Tailscale Serve so compromised client hosts can append encrypted snapshots without deleting or overwriting history.

### 6. Software Supply-Chain Security

- **Dependency & license gates**: Enforced on every PR via `cargo audit` and `cargo deny check advisories licenses bans sources` (`deny.toml`), plus automated weekly Dependabot updates across `cargo`, `github-actions`, `docker`, and `npm` (`/obsidian-plugin`).
- **Container vulnerability gating**: CI and release pipelines scan built images with Trivy (`CRITICAL,HIGH`, `ignore-unfixed: true`, `exit-code: "1"`) before publishing.
- **SBOMs & SLSA Level 3 provenance**: Tagged releases (`v*`) generate CycloneDX and SPDX SBOMs (`anchore/sbom-action`), SHA-256 checksums, multi-arch OCI provenance (`provenance: mode=max`, `sbom: true`), and cryptographically signed SLSA Level 3 Build Provenance attestations (`actions/attest-build-provenance`) for both release archives and container digests.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through GitHub Security Advisories:
- https://github.com/pranayyelugam/obsidian-mcp/security/advisories/new

Include reproduction steps, affected version, and impact details. We aim to acknowledge reports within 72 hours and ship a tested fix promptly.
