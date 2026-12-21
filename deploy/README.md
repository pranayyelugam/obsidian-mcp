# Deployment & Security Guide

`obsidian-mcp` separates the **zero-socket local `stdio` core** (`obsidian-mcp`) from the **optional Streamable HTTP hub** (`obsidian-mcp-hub`) so single-workstation installs carry zero listening sockets while multi-device deployments get strict transport, OS, and backup isolation.

## Threat Model & Deployment Matrix

| Deployment Tier | Transport / Exposure | Sandbox & Isolation | Primary Threat Mitigated | Recommended Use |
| :--- | :--- | :--- | :--- | :--- |
| **1. Work PC (`obsidian-mcp`)** | `stdio` only (no `tokio/net`, 0 sockets) | `cap-std` directory-FD sandbox, non-symlink checks | Network exposure, corporate firewall / socket audit findings | Single-PC local AI harnesses |
| **2. Mac mini (`launchd` + Tailscale Serve)** | `127.0.0.1:8787` -> Tailscale Serve HTTPS | `0600` 256-bit Bearer token, `Host`/`Origin` allowlist, FileVault | LAN eavesdropping, DNS rebinding, multi-writer `.obsp` corruption | Home canonical hub + mobile Obsidian |
| **3. Rootless Distroless Docker + Seccomp** | `127.0.0.1:8787` (optional Tailscale sidecar) | UID `65532:65532`, `read_only`, `cap_drop: ALL`, custom seccomp allowlist | Container escape, privilege escalation, noisy-neighbor OOM/fork bombs | Linux server / portable containerized hub |
| **4. Hardened AWS AMI (Packer)** | Tailscale-only UFW (`tailscale0`), 0 public ports | IMDSv2 required, encrypted GP3 EBS, CIS `sysctl`, strict `systemd` | SSRF-to-IMDS credential theft, volume snooping, SSH brute-force | Always-on cloud hub |
| **5. VPC `restic` Append-Only Backup** | Tailscale Serve -> `127.0.0.1:8000` | `rest-server --append-only`, `0700` repo, strict `systemd` | Ransomware wiping off-site backups via compromised hub credentials | Encrypted off-site vault snapshots |

---

## Quickstart Commands

### 1. Work PC (Pure-Local `stdio`)

```bash
cargo build --release --locked
./target/release/obsidian-mcp init claude-code --vault "/path/to/Vault" --apply
```

### 2. Mac mini (`launchd` + Tailscale Serve)

```bash
cargo build --release --locked -p obsidian-hub
./target/release/obsidian-mcp-hub daemon token
./target/release/obsidian-mcp-hub daemon launchd \
  --vault "/Users/you/Documents/ObsidianVault" \
  --allowed-host "mac-mini.tail1234.ts.net" \
  --apply
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.obsidian-mcp-hub.server.plist
tailscale serve --bg http://127.0.0.1:8787
```

### 3. Rootless Distroless Docker + Seccomp

Prepare the vault directory and `0400` token file owned by Distroless UID/GID `65532:65532`:

```bash
mkdir -p deploy/docker/vault deploy/docker/secrets
openssl rand -hex 32 | sed 's/^/omcp_/' > deploy/docker/secrets/http_token
chown 65532:65532 deploy/docker/vault deploy/docker/secrets/http_token
chmod 0400 deploy/docker/secrets/http_token

# Build and start hardened container
docker compose -f deploy/docker/docker-compose.yml up -d --build
curl -fsS http://127.0.0.1:8787/health
```

For multi-arch builds (`linux/amd64`, `linux/arm64`):

```bash
docker buildx build --platform linux/amd64,linux/arm64 -t obsidian-mcp-hub:latest .
```

### 4. Hardened AWS AMI (Packer)

Cross-compile or build the Linux `obsidian-mcp-hub` binary for your target architecture (`arm64` / `amd64`), then build the encrypted IMDSv2 AMI:

```bash
cd deploy/cloud
packer init packer-obsidian-hub.pkr.hcl
packer validate packer-obsidian-hub.pkr.hcl
packer build -var "hub_binary_path=/path/to/linux/obsidian-mcp-hub" packer-obsidian-hub.pkr.hcl
```

After booting an instance from the AMI, authenticate Tailscale, create `/etc/obsidian-hub/http-token` (`0600`, owned by `obsidian-hub`), and start the unit:

```bash
sudo tailscale up
sudo install -m 0600 -o obsidian-hub -g obsidian-hub <(openssl rand -hex 32 | sed 's/^/omcp_/') /etc/obsidian-hub/http-token
sudo systemctl enable --now obsidian-mcp-hub.service
sudo tailscale serve --bg http://127.0.0.1:8787
```

### 5. Append-Only VPC `restic` Backup Node (`cloud-init`)

Launch a small VPC instance with [`deploy/cloud/cloud-init.yaml`](cloud/cloud-init.yaml) as user-data and zero inbound security-group rules (Tailscale outbound WireGuard only). Once booted:

```bash
# On the backup VPC node:
sudo tailscale up
sudo tailscale serve --bg http://127.0.0.1:8000

# On the hub host (initialize once, then run hourly):
export RESTIC_REPOSITORY="rest:https://backup-vpc.tail1234.ts.net/"
export RESTIC_PASSWORD_FILE="/etc/obsidian-hub/restic-pass"
restic init
restic backup /srv/obsidian/vault --exclude ".obsidian-mcp/*.tmp*"
```

Because `rest-server` runs with `--append-only`, compromised client hosts can append new encrypted snapshots but **cannot delete or overwrite historical snapshots**. Perform periodic `restic forget --prune` maintenance locally on the backup host (or with a separate admin snapshot policy).

---

## Key Rotation & Backup Drill Notes

- **HTTP Bearer Token Rotation**:
  - Host daemon: run `obsidian-mcp-hub daemon token --force`, restart the service (`launchctl kickstart -k ...` or `systemctl restart obsidian-mcp-hub`), and update `OBSIDIAN_MCP_TOKEN` / mobile plugin settings.
  - Docker: atomically replace `deploy/docker/secrets/http_token` (`chmod 0400`, owner `65532:65532`) and run `docker compose -f deploy/docker/docker-compose.yml restart obsidian-mcp-hub`.
- **Backup Integrity & Restore Drill (Monthly)**:
  - Verify repository metadata and data packs: `restic check --read-data-subset=5%`.
  - Test-restore into an isolated scratch directory and verify `.obsidian-mcp/store.obsp` and Markdown notes:
    ```bash
    restic restore latest --target /tmp/vault-restore-drill
    obsidian-mcp store status --vault /tmp/vault-restore-drill
    rm -rf /tmp/vault-restore-drill
    ```
