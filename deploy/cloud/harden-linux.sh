#!/usr/bin/env bash
set -euo pipefail

# CIS-aligned Linux host hardening for obsidian-mcp-hub
# Must be run as root on Debian/Ubuntu systems.

if [[ "${EUID}" -ne 0 ]]; then
  echo "error: harden-linux.sh must run as root" >&2
  exit 1
fi

export DEBIAN_FRONTEND=noninteractive

apt-get update
apt-get install -y --no-install-recommends \
  ufw \
  unattended-upgrades \
  apt-listchanges \
  ca-certificates

# 1. Kernel & network sysctl hardening
cat <<'EOF' > /etc/sysctl.d/99-obsidian-hub.conf
kernel.unprivileged_bpf_disabled = 1
kernel.kptr_restrict = 2
kernel.dmesg_restrict = 1
kernel.yama.ptrace_scope = 2

fs.protected_symlinks = 1
fs.protected_hardlinks = 1
fs.suid_dumpable = 0

net.ipv4.conf.all.rp_filter = 1
net.ipv4.conf.default.rp_filter = 1
net.ipv4.tcp_syncookies = 1
net.ipv4.conf.all.accept_redirects = 0
net.ipv6.conf.all.accept_redirects = 0
net.ipv4.conf.all.send_redirects = 0
EOF
chmod 0644 /etc/sysctl.d/99-obsidian-hub.conf
sysctl --system

# 2. Firewall: zero public ports, allow ingress only over Tailscale
ufw --force reset
ufw default deny incoming
ufw default allow outgoing
ufw allow in on tailscale0
ufw --force enable

# 3. SSH hardening drop-in
install -d -m 0755 /etc/ssh/sshd_config.d
cat <<'EOF' > /etc/ssh/sshd_config.d/99-obsidian-hub.conf
PermitRootLogin no
PasswordAuthentication no
KbdInteractiveAuthentication no
X11Forwarding no
AllowAgentForwarding no
MaxAuthTries 3
EOF
chmod 0644 /etc/ssh/sshd_config.d/99-obsidian-hub.conf

if command -v sshd >/dev/null 2>&1; then
  sshd -t
  systemctl reload ssh 2>/dev/null || systemctl reload sshd 2>/dev/null || true
fi

# 4. Enable unattended security updates
cat <<'EOF' > /etc/apt/apt.conf.d/20auto-upgrades
APT::Periodic::Update-Package-Lists "1";
APT::Periodic::Unattended-Upgrade "1";
APT::Periodic::AutocleanInterval "7";
EOF
chmod 0644 /etc/apt/apt.conf.d/20auto-upgrades
systemctl enable --now unattended-upgrades || true

# 5. Dedicated unprivileged service user and locked-down directories
if ! id -u obsidian-hub >/dev/null 2>&1; then
  useradd --system --no-create-home --shell /usr/sbin/nologin obsidian-hub
fi

install -d -m 0700 -o obsidian-hub -g obsidian-hub /srv/obsidian
install -d -m 0700 -o obsidian-hub -g obsidian-hub /srv/obsidian/vault
install -d -m 0700 -o obsidian-hub -g obsidian-hub /var/cache/obsidian-hub
install -d -m 0700 -o obsidian-hub -g obsidian-hub /etc/obsidian-hub

echo "Hardening complete for obsidian-hub."
