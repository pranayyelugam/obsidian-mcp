import { Notice, Platform, PluginSettingTab, Setting, type App } from "obsidian";
import type ObsidianMcpPlugin from "./main";
import { McpHttpClient } from "./protocol";

export type ConnectionMode = "local" | "remote";

export interface ObsidianMcpSettings {
  connectionMode: ConnectionMode;
  remoteUrl: string;
  remoteToken: string;
  pinnedServerPubkey: string;
  binaryPath: string;
  autoSyncProjections: boolean;
  showReminderToasts: boolean;
  refreshOnExternalChange: boolean;
  enableEmbedDragResize: boolean;
  modelDir: string;
  offlineMirrorEnabled: boolean;
  offlineMirrorAutoPull: boolean;
  offlineMirrorIncludeMedia: boolean;
  offlineMirrorDeleteRemoved: boolean;
}

export const DEFAULT_SETTINGS: ObsidianMcpSettings = {
  connectionMode: Platform.isDesktopApp ? "local" : "remote",
  remoteUrl: "",
  remoteToken: "",
  pinnedServerPubkey: "",
  binaryPath: "",
  autoSyncProjections: true,
  showReminderToasts: true,
  refreshOnExternalChange: true,
  enableEmbedDragResize: true,
  modelDir: "",
  offlineMirrorEnabled: false,
  offlineMirrorAutoPull: true,
  offlineMirrorIncludeMedia: true,
  offlineMirrorDeleteRemoved: true,
};

export class ObsidianMcpSettingTab extends PluginSettingTab {
  private readonly plugin: ObsidianMcpPlugin;

  constructor(app: App, plugin: ObsidianMcpPlugin) {
    super(app, plugin);
    this.plugin = plugin;
  }

  display(): void {
    const { containerEl } = this;
    containerEl.empty();

    new Setting(containerEl).setName("Obsidian MCP Workspace").setHeading();

    if (Platform.isDesktopApp) {
      new Setting(containerEl)
        .setName("obsidian-mcp binary path")
        .setDesc(
          "Path to the compiled obsidian-mcp executable (pure local stdio). Leave blank to auto-detect on PATH, ~/.cargo/bin, or Homebrew.",
        )
        .addText((text) =>
          text
            .setPlaceholder("/usr/local/bin/obsidian-mcp")
            .setValue(this.plugin.settings.binaryPath)
            .onChange(async (value) => {
              this.plugin.settings.binaryPath = value.trim();
              await this.plugin.saveSettings();
            }),
        );

      new Setting(containerEl)
        .setName("Auto-sync Markdown boards")
        .setDesc(
          "Keep Spaces/_dashboard.md and Spaces/<space>/<project>/_board.md in sync with .obsidian-mcp/store.obsp.",
        )
        .addToggle((toggle) =>
          toggle
            .setValue(this.plugin.settings.autoSyncProjections)
            .onChange(async (value) => {
              this.plugin.settings.autoSyncProjections = value;
              await this.plugin.saveSettings();
              await this.plugin.reconnectClient().catch(() => {});
            }),
        );

      new Setting(containerEl)
        .setName("Local embedding model directory")
        .setDesc(
          "Optional override directory containing model.safetensors, tokenizer.json, and config.json (passed via --model-dir).",
        )
        .addText((text) =>
          text
            .setPlaceholder("/path/to/model-dir (optional)")
            .setValue(this.plugin.settings.modelDir)
            .onChange(async (value) => {
              this.plugin.settings.modelDir = value.trim();
              await this.plugin.saveSettings();
            }),
        );
    } else {
      containerEl.createDiv({
        cls: "omcp-muted-note",
        text: "Mobile Obsidian connects via Remote Streamable HTTP (https://your-hub.ts.net/mcp).",
      });
      this.renderRemoteFields(containerEl);
    }

    new Setting(containerEl)
      .setName("Test & Reconnect")
      .setDesc("Verify connection and fetch live vault stats + Merkle root.")
      .addButton((btn) =>
        btn
          .setButtonText("Test & Reconnect")
          .setCta()
          .onClick(async () => {
            btn.setDisabled(true);
            btn.setButtonText("Connecting...");
            try {
              const client = await this.plugin.reconnectClient();
              const overview = await client.vaultStats();
              const stats = overview.stats;
              const hashPrefix = (overview.vault_hash ?? "").slice(0, 10) || "n/a";
              new Notice(
                stats
                  ? `Connected to '${stats.vault_name}': ${stats.note_count} notes, hash ${hashPrefix}`
                  : `Connected to obsidian-mcp (hash ${hashPrefix})`,
                5000,
              );
              await this.plugin.refreshAllViews();
            } catch (err) {
              const msg = err instanceof Error ? err.message : String(err);
              new Notice(`obsidian-mcp connection failed: ${msg}`, 7000);
            } finally {
              btn.setDisabled(false);
              btn.setButtonText("Test & Reconnect");
            }
          }),
      );

    new Setting(containerEl)
      .setName("Show reminder toast notifications")
      .setDesc(
        "Display native Obsidian notifications when due reminders fire over the MCP session.",
      )
      .addToggle((toggle) =>
        toggle
          .setValue(this.plugin.settings.showReminderToasts)
          .onChange(async (value) => {
            this.plugin.settings.showReminderToasts = value;
            await this.plugin.saveSettings();
          }),
      );

    new Setting(containerEl)
      .setName("Auto-refresh views on external changes")
      .setDesc(
        "Automatically reload open Kanban, Dashboard, and Graph tabs when AI agents or CLI commands update the store.",
      )
      .addToggle((toggle) =>
        toggle
          .setValue(this.plugin.settings.refreshOnExternalChange)
          .onChange(async (value) => {
            this.plugin.settings.refreshOnExternalChange = value;
            await this.plugin.saveSettings();
          }),
      );

    new Setting(containerEl)
      .setName("Drag-to-resize embeds in notes")
      .setDesc(
        "Show a drag handle on embedded Excalidraw drawings, Mermaid diagrams, and images in notes for temporary in-view resizing (double-click handle to reset; does not modify Markdown files).",
      )
      .addToggle((toggle) =>
        toggle
          .setValue(this.plugin.settings.enableEmbedDragResize)
          .onChange(async (value) => {
            this.plugin.settings.enableEmbedDragResize = value;
            await this.plugin.saveSettings();
            this.plugin.syncEmbedResizeEnabled();
          }),
      );

    if (Platform.isDesktopApp) {
      const detailsEl = containerEl.createEl("details", { cls: "omcp-remote-details" });
      detailsEl.open = this.plugin.settings.connectionMode === "remote";
      detailsEl.createEl("summary", {
        text: "Remote Hub Add-On (Optional — obsidian-mcp-hub)",
      });

      new Setting(detailsEl)
        .setName("Use Remote Hub (Streamable HTTP)")
        .setDesc(
          "Connect to an external obsidian-mcp-hub server instead of spawning local obsidian-mcp over stdio.",
        )
        .addToggle((toggle) =>
          toggle
            .setValue(this.plugin.settings.connectionMode === "remote")
            .onChange(async (value) => {
              this.plugin.settings.connectionMode = value ? "remote" : "local";
              await this.plugin.saveSettings();
              this.display();
            }),
        );

      this.renderRemoteFields(detailsEl);
    }
  }

  private renderRemoteFields(parentEl: HTMLElement): void {
    new Setting(parentEl)
      .setName("Remote MCP server URL")
      .setDesc(
        "HTTPS endpoint exposed via Tailscale Serve or reverse proxy (e.g. https://mac-mini.tailnet.ts.net/mcp).",
      )
      .addText((text) =>
        text
          .setPlaceholder("https://mac-mini.tailnet.ts.net/mcp")
          .setValue(this.plugin.settings.remoteUrl)
          .onChange(async (value) => {
            this.plugin.settings.remoteUrl = value.trim();
            await this.plugin.saveSettings();
          }),
      );

    new Setting(parentEl)
      .setName("Bearer auth token")
      .setDesc("Secret token generated via 'obsidian-mcp-hub daemon token'.")
      .addText((text) => {
        text.inputEl.type = "password";
        text
          .setPlaceholder("omcp_...")
          .setValue(this.plugin.settings.remoteToken)
          .onChange(async (value) => {
            this.plugin.settings.remoteToken = value.trim();
            await this.plugin.saveSettings();
          });
      });

    new Setting(parentEl)
      .setName("Pinned Server Public Key (Ed25519)")
      .setDesc(
        "Optional 64-char hex Ed25519 public key for zero-trust server identity pinning (verified on every response).",
      )
      .addText((text) =>
        text
          .setPlaceholder("Optional 64-hex Ed25519 public key")
          .setValue(this.plugin.settings.pinnedServerPubkey)
          .onChange(async (value) => {
            this.plugin.settings.pinnedServerPubkey = value.trim().toLowerCase();
            await this.plugin.saveSettings();
          }),
      )
      .addButton((btn) =>
        btn.setButtonText("Verify & Pin Server Key").onClick(async () => {
          btn.setDisabled(true);
          btn.setButtonText("Verifying...");
          try {
            const probe = new McpHttpClient({
              serverUrl: this.plugin.settings.remoteUrl,
              authToken: this.plugin.settings.remoteToken,
              pinnedServerPubkey: "",
            });
            const res = await probe.verifyHealthAndIdentity();
            if (!res.proofVerified || res.serverPublicKey.length !== 64) {
              throw new Error(
                "Hub did not return a valid signed Ed25519 server identity proof.",
              );
            }
            this.plugin.settings.pinnedServerPubkey = res.serverPublicKey;
            await this.plugin.saveSettings();
            new Notice(
              `Pinned Ed25519 server key: key:${res.serverKeyId.slice(0, 8)} (TLS=${res.tlsEnabled}, mTLS=${res.mtlsEnabled})`,
              6000,
            );
            await this.plugin.reconnectClient();
            this.display();
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err);
            new Notice(`Failed to verify & pin server key: ${msg}`, 7000);
          } finally {
            btn.setDisabled(false);
            btn.setButtonText("Verify & Pin Server Key");
          }
        }),
      );

    new Setting(parentEl).setName("Offline Mirror (Pull-Only from Hub)").setHeading();

    parentEl.createDiv({
      cls: "omcp-muted-note omcp-mirror-warning",
      text: "One-way pull from your remote hub into this device's local vault so notes, images, and Excalidraw drawings work offline (e.g., on flights). Enable ONLY on client devices (MacBook, iPhone, iPad) — never on the Mac mini hosting the canonical vault.",
    });

    new Setting(parentEl)
      .setName("Enable Offline Mirror (Pull-Only)")
      .setDesc("Mirror remote vault files onto this device for offline reading.")
      .addToggle((toggle) =>
        toggle
          .setValue(this.plugin.settings.offlineMirrorEnabled)
          .onChange(async (value) => {
            this.plugin.settings.offlineMirrorEnabled = value;
            await this.plugin.saveSettings();
            this.display();
          }),
      );

    if (this.plugin.settings.offlineMirrorEnabled) {
      new Setting(parentEl)
        .setName("Auto-pull on connect & live hub updates (SSE)")
        .setDesc(
          "Automatically pull Merkle deltas on startup and when the hub emits resource updates.",
        )
        .addToggle((toggle) =>
          toggle
            .setValue(this.plugin.settings.offlineMirrorAutoPull)
            .onChange(async (value) => {
              this.plugin.settings.offlineMirrorAutoPull = value;
              await this.plugin.saveSettings();
            }),
        );

      new Setting(parentEl)
        .setName("Include images & PDFs")
        .setDesc("Also mirror PNG, JPEG, WebP, GIF, and PDF attachments alongside notes.")
        .addToggle((toggle) =>
          toggle
            .setValue(this.plugin.settings.offlineMirrorIncludeMedia)
            .onChange(async (value) => {
              this.plugin.settings.offlineMirrorIncludeMedia = value;
              await this.plugin.saveSettings();
            }),
        );

      new Setting(parentEl)
        .setName("Delete locally unchanged files removed on hub")
        .setDesc(
          "Remove local mirrored files deleted on the hub only if their local SHA-256 matches the last synced copy.",
        )
        .addToggle((toggle) =>
          toggle
            .setValue(this.plugin.settings.offlineMirrorDeleteRemoved)
            .onChange(async (value) => {
              this.plugin.settings.offlineMirrorDeleteRemoved = value;
              await this.plugin.saveSettings();
            }),
        );

      const syncSetting = new Setting(parentEl)
        .setName("Sync offline copy")
        .setDesc("Checking local mirror status...");

      void this.plugin.getMirrorSummary().then((summary) => {
        if (!summary) {
          syncSetting.setDesc("Not synced yet on this device.");
          return;
        }
        const rel = formatRelativeSyncTime(summary.lastSyncedAtMs);
        const local = new Date(summary.lastSyncedAtMs).toLocaleString();
        syncSetting.setDesc(
          `Last synced ${rel} (${local}) · ${summary.fileCount} mirrored file(s)`,
        );
      });

      syncSetting
        .addButton((btn) =>
          btn
            .setButtonText("Pull Now")
            .setCta()
            .onClick(async () => {
              btn.setDisabled(true);
              btn.setButtonText("Pulling...");
              try {
                await this.plugin.pullOfflineMirror({ forceFull: false, quiet: false });
              } finally {
                this.display();
              }
            }),
        )
        .addButton((btn) =>
          btn.setButtonText("Full Resync").onClick(async () => {
            btn.setDisabled(true);
            btn.setButtonText("Resyncing...");
            try {
              await this.plugin.pullOfflineMirror({ forceFull: true, quiet: false });
            } finally {
              this.display();
            }
          }),
        );
    }
  }
}

function formatRelativeSyncTime(tsMs: number): string {
  const diffSecs = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
  if (diffSecs < 60) return "just now";
  const mins = Math.floor(diffSecs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}
