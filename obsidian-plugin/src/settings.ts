import { Notice, Platform, PluginSettingTab, Setting, type App } from "obsidian";
import type ObsidianMcpPlugin from "./main";

export type ConnectionMode = "local" | "remote";

export interface ObsidianMcpSettings {
  connectionMode: ConnectionMode;
  remoteUrl: string;
  remoteToken: string;
  binaryPath: string;
  autoSyncProjections: boolean;
  showReminderToasts: boolean;
  refreshOnExternalChange: boolean;
  modelDir: string;
}

export const DEFAULT_SETTINGS: ObsidianMcpSettings = {
  connectionMode: Platform.isDesktopApp ? "local" : "remote",
  remoteUrl: "",
  remoteToken: "",
  binaryPath: "",
  autoSyncProjections: true,
  showReminderToasts: true,
  refreshOnExternalChange: true,
  modelDir: "",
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
  }
}
