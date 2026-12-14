import { Notice, PluginSettingTab, Setting, type App } from "obsidian";
import type ObsidianMcpPlugin from "./main";

export interface ObsidianMcpSettings {
  binaryPath: string;
  autoSyncProjections: boolean;
  showReminderToasts: boolean;
  refreshOnExternalChange: boolean;
  modelDir: string;
}

export const DEFAULT_SETTINGS: ObsidianMcpSettings = {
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

    new Setting(containerEl)
      .setName("Obsidian MCP Workspace")
      .setHeading();

    new Setting(containerEl)
      .setName("obsidian-mcp binary path")
      .setDesc(
        "Path to the compiled obsidian-mcp executable. Leave blank to auto-detect on PATH, ~/.cargo/bin, or Homebrew.",
      )
      .addText((text) =>
        text
          .setPlaceholder("/usr/local/bin/obsidian-mcp")
          .setValue(this.plugin.settings.binaryPath)
          .onChange(async (value) => {
            this.plugin.settings.binaryPath = value.trim();
            await this.plugin.saveSettings();
          }),
      )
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
  }
}
