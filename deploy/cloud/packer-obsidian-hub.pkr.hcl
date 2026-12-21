packer {
  required_version = ">= 1.9.0"
  required_plugins {
    amazon = {
      source  = "github.com/hashicorp/amazon"
      version = ">= 1.3.0"
    }
  }
}

variable "aws_region" {
  type    = string
  default = "us-west-2"
}

variable "arch" {
  type    = string
  default = "arm64"
  validation {
    condition     = contains(["amd64", "arm64"], var.arch)
    error_message = "arch must be either 'amd64' or 'arm64'."
  }
}

variable "instance_type" {
  type    = string
  default = "t4g.small"
}

variable "root_volume_size_gb" {
  type    = number
  default = 20
}

variable "ami_name_prefix" {
  type    = string
  default = "obsidian-mcp-hub"
}

variable "hub_binary_path" {
  type        = string
  default     = "../../target/release/obsidian-mcp-hub"
  description = "Path to the compiled Linux obsidian-mcp-hub binary to install into the AMI."
}

locals {
  timestamp = regex_replace(timestamp(), "[- TZ:]", "")
}

source "amazon-ebs" "obsidian_hub" {
  region        = var.aws_region
  instance_type = var.instance_type
  ssh_username  = "ubuntu"
  ami_name      = "${var.ami_name_prefix}-${var.arch}-${local.timestamp}"
  ami_description = "Hardened Ubuntu 24.04 LTS AMI for obsidian-mcp-hub (IMDSv2, EBS encrypted, Tailscale-only UFW)"

  encrypt_boot = true
  imds_support = "v2.0"

  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 1
  }

  source_ami_filter {
    filters = {
      name                = "ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-${var.arch}-server-*"
      root-device-type    = "ebs"
      virtualization-type = "hvm"
    }
    owners      = ["099720109477"] # Canonical
    most_recent = true
  }

  launch_block_device_mappings {
    device_name           = "/dev/sda1"
    volume_type           = "gp3"
    volume_size           = var.root_volume_size_gb
    encrypted             = true
    delete_on_termination = true
  }

  tags = {
    Name    = "${var.ami_name_prefix}-${var.arch}"
    Project = "obsidian-mcp"
    OS      = "ubuntu-24.04"
  }
}

build {
  name    = "obsidian-mcp-hub"
  sources = ["source.amazon-ebs.obsidian_hub"]

  provisioner "file" {
    source      = "harden-linux.sh"
    destination = "/tmp/harden-linux.sh"
  }

  provisioner "file" {
    source      = var.hub_binary_path
    destination = "/tmp/obsidian-mcp-hub"
  }

  provisioner "shell" {
    inline = [
      "set -euo pipefail",
      "sudo install -m 0755 /tmp/obsidian-mcp-hub /usr/local/bin/obsidian-mcp-hub",
      "rm -f /tmp/obsidian-mcp-hub",
      "sudo chmod 0755 /tmp/harden-linux.sh",
      "sudo /tmp/harden-linux.sh",
      "rm -f /tmp/harden-linux.sh",
      # Install hardened systemd unit matching crates/obsidian-hub/src/daemon.rs
      "sudo tee /etc/systemd/system/obsidian-mcp-hub.service >/dev/null <<'UNIT'\n[Unit]\nDescription=obsidian-mcp-hub Streamable HTTP MCP Server\nAfter=network-online.target tailscaled.service\nWants=network-online.target\n\n[Service]\nType=simple\nUser=obsidian-hub\nGroup=obsidian-hub\nEnvironment=XDG_CACHE_HOME=/var/cache/obsidian-hub\nExecStart=/usr/local/bin/obsidian-mcp-hub serve --vault /srv/obsidian/vault --http 127.0.0.1:8787 --auth-token-file /etc/obsidian-hub/http-token\nRestart=on-failure\nRestartSec=3s\nNoNewPrivileges=true\nPrivateTmp=true\nProtectSystem=strict\nProtectHome=true\nProtectKernelTunables=true\nProtectKernelModules=true\nProtectControlGroups=true\nLockPersonality=true\nRestrictSUIDSGID=true\nRestrictRealtime=true\nMemoryDenyWriteExecute=true\nCapabilityBoundingSet=\nUMask=0077\nReadWritePaths=/srv/obsidian/vault /var/cache/obsidian-hub\n\n[Install]\nWantedBy=multi-user.target\nUNIT",
      "sudo chmod 0644 /etc/systemd/system/obsidian-mcp-hub.service",
      "sudo systemctl daemon-reload",
      # Scrub host keys, machine-id, cloud-init artifacts, and logs before AMI snapshot
      "sudo rm -f /etc/ssh/ssh_host_*",
      "sudo truncate -s 0 /etc/machine-id",
      "sudo rm -f /var/lib/dbus/machine-id",
      "sudo cloud-init clean --logs",
      "sudo find /var/log -type f -exec truncate -s 0 {} +",
      "rm -f ~/.bash_history && sudo rm -f /root/.bash_history"
    ]
  }
}
