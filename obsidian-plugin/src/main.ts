import { FileSystemAdapter, Notice, Platform, Plugin, setIcon, type WorkspaceLeaf } from "obsidian";
import { EmbedResizeController } from "./embed_resize";
import {
  effectiveActiveSecs,
  formatConnectionBadge,
  formatDurationSecs,
  formatWorkspaceBanner,
  type ConnectionBadgeInfo,
  type TaskDto,
} from "./helpers";
import { CreateOrEditTaskModal, CreateReminderModal, CreateScratchpadModal } from "./modals";
import {
  createObsidianMirrorFs,
  pullVaultMirror,
  type MirrorSyncReport,
} from "./mirror";
import {
  BaseMcpClient,
  McpHttpClient,
  McpStdioClient,
  type McpNotificationEvent,
} from "./protocol";
import { DEFAULT_SETTINGS, ObsidianMcpSettingTab, type ObsidianMcpSettings } from "./settings";
import { VIEW_TYPE_DASHBOARD, WorkspaceDashboardView } from "./views/dashboard_view";
import { GraphExplorerView, VIEW_TYPE_GRAPH } from "./views/graph_view";
import { KanbanBoardView, VIEW_TYPE_KANBAN } from "./views/kanban_view";

export default class ObsidianMcpPlugin extends Plugin {
  settings: ObsidianMcpSettings = { ...DEFAULT_SETTINGS };
  private client: BaseMcpClient | null = null;
  private statusBarEl: HTMLElement | null = null;
  private sidebarCardEl: HTMLElement | null = null;
  private cachedMirrorFileCount: number | null = null;
  private activeTask: TaskDto | null = null;
  private connectedVaultName: string | null = null;
  private refreshDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  private mirrorDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private workspaceIndicatorsRafId: number | null = null;
  private lastStatusBarInputKey: string | null = null;
  private lastStatusBarRenderKey: string | null = null;
  private lastSidebarCardSig: string | null = null;
  private lastBodyModeSig: string | null = null;
  private mirrorInProgress = false;
  private reconnectAttempts = 0;
  private reconnecting = false;
  private unloading = false;
  private embedResizeController: EmbedResizeController | null = null;

  async onload(): Promise<void> {
    this.unloading = false;
    await this.loadSettings();

    this.registerView(VIEW_TYPE_KANBAN, (leaf) => new KanbanBoardView(leaf, this));
    this.registerView(VIEW_TYPE_DASHBOARD, (leaf) => new WorkspaceDashboardView(leaf, this));
    this.registerView(VIEW_TYPE_GRAPH, (leaf) => new GraphExplorerView(leaf, this));

    this.addRibbonIcon("kanban-square", "Open MCP Kanban Board", () => {
      void this.activateKanban();
    });
    this.addRibbonIcon("layout-dashboard", "Open MCP Workspace Dashboard", () => {
      void this.activateDashboard();
    });
    this.addRibbonIcon("git-fork", "Open MCP Knowledge Graph", () => {
      void this.activateGraph();
    });

    this.addCommand({
      id: "open-kanban-board",
      name: "Open Kanban Board",
      icon: "kanban-square",
      callback: () => {
        void this.activateKanban();
      },
    });

    this.addCommand({
      id: "open-workspace-dashboard",
      name: "Open Workspace Dashboard",
      icon: "layout-dashboard",
      callback: () => {
        void this.activateDashboard();
      },
    });

    this.addCommand({
      id: "open-knowledge-graph",
      name: "Open Knowledge Graph",
      icon: "git-fork",
      callback: () => {
        void this.activateGraph();
      },
    });

    this.addCommand({
      id: "new-task",
      name: "New Task",
      icon: "check-square",
      callback: () => {
        void this.openQuickTaskModal();
      },
    });

    this.addCommand({
      id: "new-scratchpad-entry",
      name: "New Scratchpad Entry",
      icon: "sticky-note",
      callback: () => {
        void this.openQuickScratchpadModal();
      },
    });

    this.addCommand({
      id: "new-reminder",
      name: "New Reminder",
      icon: "bell-plus",
      callback: () => {
        void this.openQuickReminderModal();
      },
    });

    this.addCommand({
      id: "sync-projections",
      name: "Sync Markdown Boards",
      icon: "refresh-cw",
      callback: () => {
        void this.runSyncProjections();
      },
    });

    this.addCommand({
      id: "pull-offline-mirror",
      name: "Pull Offline Vault Copy from Hub",
      icon: "download-cloud",
      callback: () => {
        void this.pullOfflineMirror({ forceFull: false, quiet: false });
      },
    });

    this.addCommand({
      id: "graph-neighborhood-active-note",
      name: "Open Graph Neighborhood for Active Note",
      icon: "git-fork",
      checkCallback: (checking) => {
        const active = this.app.workspace.getActiveFile();
        if (!active) return false;
        if (!checking) {
          void this.activateGraph(active.path);
        }
        return true;
      },
    });

    this.addSettingTab(new ObsidianMcpSettingTab(this.app, this));

    this.registerObsidianProtocolHandler("obsidian-mcp", (params) => {
      void this.handleProtocolUri(params);
    });

    this.statusBarEl = this.addStatusBarItem();
    this.statusBarEl.addClass("omcp-statusbar");
    this.statusBarEl.addEventListener("click", () => {
      void this.activateKanban();
    });
    this.updateStatusBar();

    this.registerInterval(
      window.setInterval(() => {
        this.updateStatusBar();
      }, 1000),
    );

    this.app.workspace.onLayoutReady(() => {
      void this.refreshMirrorSummaryCache();
      this.updateWorkspaceIndicators();
    });
    this.registerEvent(
      this.app.workspace.on("layout-change", () => this.scheduleWorkspaceIndicatorsUpdate()),
    );
    this.registerEvent(
      this.app.workspace.on("active-leaf-change", () => this.scheduleWorkspaceIndicatorsUpdate()),
    );

    this.embedResizeController = new EmbedResizeController({
      isEnabled: () => this.settings.enableEmbedDragResize,
    });
    this.syncEmbedResizeEnabled();

    // Connect lazily in background without blocking Obsidian startup.
    void this.ensureClient()
      .then(() => this.syncActiveTimerStatus())
      .then(() => {
        if (this.shouldAutoPullMirror()) {
          void this.pullOfflineMirror({ quiet: true });
        }
      })
      .catch(() => {
        this.updateStatusBar();
      });
  }

  onunload(): void {
    this.unloading = true;
    this.clearReconnectTimer();
    if (this.workspaceIndicatorsRafId !== null) {
      cancelAnimationFrame(this.workspaceIndicatorsRafId);
      this.workspaceIndicatorsRafId = null;
    }
    document.body.classList.remove("omcp-mode-remote", "omcp-mode-local", "omcp-mode-offline");
    this.lastBodyModeSig = null;
    this.lastSidebarCardSig = null;
    this.lastStatusBarInputKey = null;
    this.lastStatusBarRenderKey = null;
    if (this.sidebarCardEl) {
      this.sidebarCardEl.remove();
      this.sidebarCardEl = null;
    }
    document
      .querySelectorAll(".omcp-sidebar-card, .omcp-workspace-banner, .omcp-leaf-badge")
      .forEach((el) => el.remove());
    if (this.refreshDebounceTimer) {
      clearTimeout(this.refreshDebounceTimer);
      this.refreshDebounceTimer = null;
    }
    if (this.mirrorDebounceTimer) {
      clearTimeout(this.mirrorDebounceTimer);
      this.mirrorDebounceTimer = null;
    }
    if (this.embedResizeController) {
      this.embedResizeController.destroy();
      this.embedResizeController = null;
    }
    if (this.client) {
      const c = this.client;
      this.client = null;
      void c.stop();
    }
  }

  async loadSettings(): Promise<void> {
    const raw = (await this.loadData()) as Partial<ObsidianMcpSettings> | null;
    this.settings = { ...DEFAULT_SETTINGS, ...(raw ?? {}) };
    this.settings.pinnedServerPubkey = (this.settings.pinnedServerPubkey ?? "").trim().toLowerCase();
    if (!Platform.isDesktopApp) {
      this.settings.connectionMode = "remote";
    }
  }

  async saveSettings(): Promise<void> {
    await this.saveData(this.settings);
    this.updateStatusBar();
    this.scheduleWorkspaceIndicatorsUpdate();
  }

  syncEmbedResizeEnabled(): void {
    this.embedResizeController?.setEnabled(this.settings.enableEmbedDragResize);
  }

  getVaultBasePath(): string {
    const adapter = this.app.vault.adapter;
    if (
      adapter instanceof FileSystemAdapter ||
      typeof (adapter as FileSystemAdapter).getBasePath === "function"
    ) {
      return (adapter as FileSystemAdapter).getBasePath();
    }
    throw new Error("Obsidian MCP Workspace local stdio mode requires a desktop local filesystem vault.");
  }

  async ensureClient(): Promise<BaseMcpClient> {
    if (!this.client) {
      this.client = this.createClient();
    }
    if (this.client.getState() !== "connected") {
      await this.client.start();
      this.reconnectAttempts = 0;
    }
    return this.client;
  }

  isRemoteMode(): boolean {
    return !Platform.isDesktopApp || this.settings.connectionMode === "remote";
  }

  private shouldAutoPullMirror(): boolean {
    return (
      !this.unloading &&
      this.isRemoteMode() &&
      this.settings.offlineMirrorEnabled &&
      this.settings.offlineMirrorAutoPull
    );
  }

  private getMirrorManifestPath(): string {
    const dir = this.manifest.dir?.trim() || `${this.app.vault.configDir}/plugins/obsidian-mcp`;
    return `${dir}/mirror-manifest.json`;
  }

  async getMirrorSummary(): Promise<{
    fileCount: number;
    lastSyncedAtMs: number;
    vaultName: string;
  } | null> {
    try {
      const m = await createObsidianMirrorFs(
        this.app.vault.adapter,
        this.getMirrorManifestPath(),
      ).readManifest();
      if (!m) {
        return null;
      }
      return {
        fileCount: Object.keys(m.files).length,
        lastSyncedAtMs: m.lastSyncedAtMs,
        vaultName: m.vaultName,
      };
    } catch {
      return null;
    }
  }

  private async refreshMirrorSummaryCache(): Promise<void> {
    const s = await this.getMirrorSummary();
    this.cachedMirrorFileCount = s ? s.fileCount : null;
    this.updateWorkspaceIndicators();
  }

  async pullOfflineMirror(
    opts: { forceFull?: boolean; quiet?: boolean } = {},
  ): Promise<MirrorSyncReport | null> {
    if (!this.isRemoteMode()) {
      if (!opts.quiet) {
        new Notice("Offline Mirror is only available in Remote Hub mode.");
      }
      return null;
    }
    if (!this.settings.remoteUrl.trim()) {
      if (!opts.quiet) {
        new Notice("Configure your Remote MCP server URL first.");
      }
      return null;
    }
    if (this.mirrorInProgress) {
      if (!opts.quiet) {
        new Notice("Offline mirror sync is already running.");
      }
      return null;
    }

    this.mirrorInProgress = true;
    this.updateStatusBar();
    this.updateWorkspaceIndicators();

    let report: MirrorSyncReport | null = null;
    try {
      const client = await this.ensureClient();
      const fs = createObsidianMirrorFs(this.app.vault.adapter, this.getMirrorManifestPath());
      report = await pullVaultMirror(client, fs, {
        remoteUrl: this.settings.remoteUrl.trim(),
        includeMedia: this.settings.offlineMirrorIncludeMedia,
        deleteRemovedFiles: this.settings.offlineMirrorDeleteRemoved,
        forceFull: opts.forceFull ?? false,
      });

      if (!opts.quiet) {
        if (report.mode === "noop") {
          new Notice(`Offline mirror up to date (${report.totalTrackedFiles} files).`, 4000);
        } else {
          new Notice(
            `Offline mirror (${report.mode}): pulled ${report.pulled}, adopted ${report.adopted}, deleted ${report.deleted} (${(report.durationMs / 1000).toFixed(1)}s).`,
            5000,
          );
        }
        if (report.conflicts.length > 0) {
          new Notice(
            `Offline mirror preserved ${report.conflicts.length} local edit(s) as backup copy / kept on disk.`,
            8000,
          );
        }
        if (report.errors.length > 0) {
          new Notice(
            `Offline mirror had ${report.errors.length} error(s): ${report.errors[0].path} — ${report.errors[0].message}`,
            8000,
          );
        }
      } else if (report.pulled > 0 || report.deleted > 0 || report.conflicts.length > 0) {
        new Notice(
          `Offline mirror synced: +${report.pulled} / -${report.deleted}${report.conflicts.length ? ` (${report.conflicts.length} conflict(s) preserved)` : ""}.`,
          5000,
        );
      }

      return report;
    } catch (err) {
      if (!opts.quiet) {
        new Notice(
          `Offline mirror sync failed: ${err instanceof Error ? err.message : String(err)}`,
          7000,
        );
      }
      return null;
    } finally {
      this.mirrorInProgress = false;
      if (report) {
        this.cachedMirrorFileCount = report.totalTrackedFiles;
      }
      this.updateStatusBar();
      this.updateWorkspaceIndicators();
    }
  }

  getConnectionSummary(): ConnectionBadgeInfo {
    const mode: "local" | "remote" =
      !Platform.isDesktopApp || this.settings.connectionMode === "remote" ? "remote" : "local";
    const vaultName =
      this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : undefined);
    return formatConnectionBadge({
      mode,
      remoteUrl: this.settings.remoteUrl,
      state: this.client?.getState() ?? "disconnected",
      vaultName,
      serverKeyId: this.client?.getVerifiedServerKeyId(),
      serverIdentityPinned: this.client?.isServerIdentityPinned(),
    });
  }

  setConnectedVaultName(name: string | null): void {
    const normalized = name?.trim() || null;
    if (this.connectedVaultName === normalized) return;
    this.connectedVaultName = normalized;
    this.updateStatusBar();
    this.updateWorkspaceIndicators();
  }

  async reconnectClient(): Promise<BaseMcpClient> {
    this.reconnecting = true;
    this.clearReconnectTimer();
    this.connectedVaultName = null;
    try {
      if (this.client) {
        await this.client.stop();
        this.client = null;
      }
      this.reconnectAttempts = 0;
      this.updateStatusBar();
      return await this.ensureClient();
    } finally {
      this.reconnecting = false;
    }
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private createClient(): BaseMcpClient {
    const useRemote = !Platform.isDesktopApp || this.settings.connectionMode === "remote";
    const client: BaseMcpClient = useRemote
      ? new McpHttpClient({
          serverUrl: this.settings.remoteUrl,
          authToken: this.settings.remoteToken,
          pinnedServerPubkey: this.settings.pinnedServerPubkey,
        })
      : new McpStdioClient({
          binaryPath: this.settings.binaryPath,
          vaultPath: this.getVaultBasePath(),
          autoSyncProjections: this.settings.autoSyncProjections,
          modelDir: this.settings.modelDir,
        });

    client.onStateChange((state) => {
      this.updateStatusBar();
      this.scheduleWorkspaceIndicatorsUpdate();
      if (
        state === "disconnected" &&
        !this.unloading &&
        !this.reconnecting &&
        !client.isIntentionalStop() &&
        this.reconnectAttempts < 3
      ) {
        this.reconnectAttempts += 1;
        const delayMs = 800 * this.reconnectAttempts;
        this.clearReconnectTimer();
        this.reconnectTimer = setTimeout(() => {
          this.reconnectTimer = null;
          if (
            !this.unloading &&
            !this.reconnecting &&
            this.client === client &&
            client.getState() === "disconnected"
          ) {
            void client.start().then(() => this.syncActiveTimerStatus()).catch(() => {});
          }
        }, delayMs);
      }
    });

    client.onNotification((ev) => {
      this.handleMcpNotification(ev);
    });

    return client;
  }

  private handleMcpNotification(ev: McpNotificationEvent): void {
    if (ev.method === "notifications/message") {
      const logger = typeof ev.params.logger === "string" ? ev.params.logger : "";
      const data = ev.params.data as Record<string, unknown> | string | undefined;
      let text = "";
      if (typeof data === "string") {
        text = data;
      } else if (data && typeof data === "object") {
        text =
          (typeof data.message === "string" && data.message) ||
          JSON.stringify(data);
      }
      if (logger === "obsidian-mcp.reminders" && this.settings.showReminderToasts && text) {
        new Notice(`🔔 Reminder: ${text}`, 8000);
        this.scheduleRefreshAllViews();
      }
      return;
    }

    if (ev.method === "notifications/resources/updated") {
      if (this.settings.refreshOnExternalChange) {
        this.scheduleRefreshAllViews();
      }
      if (this.shouldAutoPullMirror()) {
        this.scheduleAutoMirrorPull();
      }
    }
  }

  private scheduleAutoMirrorPull(): void {
    if (this.mirrorDebounceTimer) {
      clearTimeout(this.mirrorDebounceTimer);
    }
    this.mirrorDebounceTimer = setTimeout(() => {
      this.mirrorDebounceTimer = null;
      if (this.shouldAutoPullMirror()) {
        void this.pullOfflineMirror({ quiet: true });
      }
    }, 1500);
  }

  private scheduleRefreshAllViews(): void {
    if (this.refreshDebounceTimer) {
      clearTimeout(this.refreshDebounceTimer);
    }
    this.refreshDebounceTimer = setTimeout(() => {
      this.refreshDebounceTimer = null;
      void this.refreshAllViews();
    }, 300);
  }

  async refreshAllViews(): Promise<void> {
    const leaves: WorkspaceLeaf[] = [
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_KANBAN),
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_DASHBOARD),
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_GRAPH),
    ];

    await Promise.all([
      this.syncActiveTimerStatus(),
      ...leaves.map(async (leaf) => {
        const view = leaf.view;
        if (
          view instanceof KanbanBoardView ||
          view instanceof WorkspaceDashboardView ||
          view instanceof GraphExplorerView
        ) {
          await view.refresh();
        }
      }),
    ]);
  }

  private async syncActiveTimerStatus(): Promise<void> {
    if (!this.client || this.client.getState() !== "connected") {
      this.activeTask = null;
      this.updateStatusBar();
      return;
    }
    if (this.connectedVaultName === null) {
      try {
        const statsRes = await this.client.vaultStats();
        this.connectedVaultName = statsRes.stats?.vault_name ?? null;
      } catch {
        // Ignore vaultStats errors so timer status still updates.
      }
    }
    try {
      const res = await this.client.callTool<{ active_task?: TaskDto }>("tasks_and_reminders", {
        action: "active_timer",
      });
      this.activeTask = res.active_task ?? null;
    } catch {
      this.activeTask = null;
    }
    this.updateStatusBar();
  }

  private updateStatusBar(): void {
    if (!this.statusBarEl) return;
    const state = this.client?.getState() ?? "disconnected";
    const hasRunningTimer =
      !this.mirrorInProgress && state === "connected" && this.activeTask !== null;
    const mode: "local" | "remote" = this.isRemoteMode() ? "remote" : "local";
    const vaultName =
      this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : "");
    const keyId = this.client?.getVerifiedServerKeyId() ?? "";
    const pinned = this.client?.isServerIdentityPinned() ? "1" : "0";

    if (!hasRunningTimer) {
      const inputKey = `${mode}|${this.settings.remoteUrl}|${state}|${vaultName}|${keyId}|${pinned}|${this.mirrorInProgress ? "1" : "0"}`;
      if (this.lastStatusBarInputKey === inputKey) {
        return;
      }
      this.lastStatusBarInputKey = inputKey;
    } else {
      this.lastStatusBarInputKey = null;
    }

    const summary = this.getConnectionSummary();
    let text: string;
    if (this.mirrorInProgress) {
      text = "⬇ Syncing offline mirror...";
    } else if (state === "connected" && this.activeTask) {
      const secs = effectiveActiveSecs(this.activeTask, Date.now());
      const suffix = summary.mode === "remote" ? `Remote (${summary.shortHost})` : "Local";
      text = `⏱ ${this.activeTask.title} (${formatDurationSecs(secs)}) · ${suffix}`;
    } else {
      text = summary.statusBarText;
    }

    const renderKey = `${text}|${summary.tooltip}|${summary.mode}`;
    if (this.lastStatusBarRenderKey === renderKey) {
      return;
    }
    this.lastStatusBarRenderKey = renderKey;

    this.statusBarEl.setText(text);
    this.statusBarEl.setAttr("title", summary.tooltip);
    this.statusBarEl.toggleClass("omcp-statusbar-remote", summary.mode === "remote");
    this.statusBarEl.toggleClass("omcp-statusbar-local", summary.mode === "local");
  }

  private scheduleWorkspaceIndicatorsUpdate(): void {
    if (this.unloading || this.workspaceIndicatorsRafId !== null) {
      return;
    }
    this.workspaceIndicatorsRafId = requestAnimationFrame(() => {
      this.workspaceIndicatorsRafId = null;
      this.updateWorkspaceIndicators();
    });
  }

  private updateWorkspaceIndicators(): void {
    if (this.unloading) return;
    if (this.workspaceIndicatorsRafId !== null) {
      cancelAnimationFrame(this.workspaceIndicatorsRafId);
      this.workspaceIndicatorsRafId = null;
    }

    const mode: "local" | "remote" = this.isRemoteMode() ? "remote" : "local";
    const state = this.client?.getState() ?? "disconnected";
    const info = formatWorkspaceBanner({
      mode,
      remoteUrl: this.settings.remoteUrl,
      state,
      vaultName:
        this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : undefined),
      offlineMirrorEnabled: this.settings.offlineMirrorEnabled,
      mirroredFileCount: this.cachedMirrorFileCount,
      serverKeyId: this.client?.getVerifiedServerKeyId(),
      serverIdentityPinned: this.client?.isServerIdentityPinned(),
    });

    const bodyModeSig = `${mode}|${info.variant === "remote-offline" ? 1 : 0}`;
    if (this.lastBodyModeSig !== bodyModeSig) {
      this.lastBodyModeSig = bodyModeSig;
      document.body.classList.toggle("omcp-mode-remote", mode === "remote");
      document.body.classList.toggle("omcp-mode-local", mode === "local");
      document.body.classList.toggle("omcp-mode-offline", info.variant === "remote-offline");
    }

    if (info.showBanner) {
      const fileExplorer = document.querySelector(
        '.workspace-leaf-content[data-type="file-explorer"]',
      );
      if (fileExplorer) {
        if (!this.sidebarCardEl) {
          this.sidebarCardEl = document.createElement("section");
          this.sidebarCardEl.className = "omcp-sidebar-card";
          this.lastSidebarCardSig = null;
        }
        const navFiles = fileExplorer.querySelector(".nav-files-container");
        if (navFiles?.parentElement === fileExplorer) {
          if (navFiles.nextElementSibling !== this.sidebarCardEl) {
            navFiles.after(this.sidebarCardEl);
          }
        } else if (this.sidebarCardEl.parentElement !== fileExplorer) {
          fileExplorer.append(this.sidebarCardEl);
        }

        const cardSig = `${info.variant}|${info.cardHost}|${info.cardTag}|${info.cardSubtitle}|${info.tooltip}|${this.mirrorInProgress ? 1 : 0}`;
        if (this.lastSidebarCardSig !== cardSig) {
          this.lastSidebarCardSig = cardSig;
          this.sidebarCardEl.classList.remove(
            "omcp-card-remote-verified",
            "omcp-card-remote-mirrored",
            "omcp-card-remote-metadata-only",
            "omcp-card-remote-offline",
          );
          this.sidebarCardEl.classList.add(`omcp-card-${info.variant}`);

          const mainEl = document.createElement("div");
          mainEl.setAttribute("role", "button");
          mainEl.tabIndex = 0;
          mainEl.className = "omcp-sidebar-card-main";
          mainEl.title = info.tooltip;
          mainEl.addEventListener("click", () => {
            void this.activateDashboard();
          });
          mainEl.addEventListener("keydown", (ev) => {
            if (ev.key === "Enter" || ev.key === " ") {
              ev.preventDefault();
              void this.activateDashboard();
            }
          });

          const row1 = document.createElement("div");
          row1.className = "omcp-sidebar-card-row1";

          const dotEl = document.createElement("span");
          dotEl.className = "omcp-dot";

          const hostEl = document.createElement("span");
          hostEl.className = "omcp-sidebar-card-host";
          hostEl.textContent = info.cardHost;

          const tagEl = document.createElement("span");
          tagEl.className = "omcp-sidebar-card-tag";
          tagEl.textContent = info.cardTag;

          row1.append(dotEl, hostEl, tagEl);

          const subEl = document.createElement("div");
          subEl.className = "omcp-sidebar-card-sub";
          subEl.textContent = info.cardSubtitle;

          mainEl.append(row1, subEl);

          const syncBtn = document.createElement("button");
          syncBtn.type = "button";
          syncBtn.className = "omcp-sidebar-card-sync clickable-icon";
          syncBtn.setAttribute("aria-label", "Pull offline mirror");
          syncBtn.title = "Pull offline mirror";
          syncBtn.disabled = this.mirrorInProgress;
          syncBtn.classList.toggle("is-syncing", this.mirrorInProgress);
          setIcon(syncBtn, "refresh-cw");
          syncBtn.addEventListener("click", () => {
            void this.pullOfflineMirror({ quiet: false });
          });

          this.sidebarCardEl.replaceChildren(mainEl, syncBtn);
        }
      } else if (this.sidebarCardEl) {
        this.sidebarCardEl.remove();
        this.sidebarCardEl = null;
        this.lastSidebarCardSig = null;
      }
    } else if (this.sidebarCardEl) {
      this.sidebarCardEl.remove();
      this.sidebarCardEl = null;
      this.lastSidebarCardSig = null;
    }

    this.app.workspace.iterateAllLeaves((leaf) => {
      const viewType = leaf.view?.getViewType?.() ?? "";
      if (
        viewType === VIEW_TYPE_KANBAN ||
        viewType === VIEW_TYPE_DASHBOARD ||
        viewType === VIEW_TYPE_GRAPH
      ) {
        return;
      }
      if (
        viewType !== "markdown" &&
        viewType !== "excalidraw" &&
        viewType !== "canvas" &&
        viewType !== "pdf"
      ) {
        return;
      }
      const actions = leaf.view?.containerEl?.querySelector(".view-actions") as HTMLElement | null;
      if (!actions) return;

      let pill = actions.querySelector(".omcp-leaf-badge") as HTMLButtonElement | null;
      if (!pill) {
        pill = document.createElement("button");
        pill.type = "button";
        pill.className = "omcp-leaf-badge";
        actions.prepend(pill);
      }
      if (!pill.dataset.omcpBound) {
        pill.dataset.omcpBound = "1";
        pill.addEventListener("click", () => {
          void this.activateDashboard();
        });
      }
      if (pill.dataset.omcpText !== info.leafPillText) {
        pill.dataset.omcpText = info.leafPillText;
        const dotEl = document.createElement("span");
        dotEl.className = "omcp-dot";
        const textEl = document.createElement("span");
        textEl.className = "omcp-leaf-badge-text";
        textEl.textContent = info.leafPillText;
        pill.replaceChildren(dotEl, textEl);
      }
      if (pill.dataset.omcpTooltip !== info.tooltip) {
        pill.dataset.omcpTooltip = info.tooltip;
        pill.title = info.tooltip;
      }
      if (pill.dataset.omcpVariant !== info.variant) {
        pill.dataset.omcpVariant = info.variant;
        pill.classList.toggle("omcp-leaf-badge-verified", info.variant === "remote-verified");
        pill.classList.toggle(
          "omcp-leaf-badge-remote",
          info.variant === "remote-mirrored" || info.variant === "remote-metadata-only",
        );
        pill.classList.toggle("omcp-leaf-badge-offline", info.variant === "remote-offline");
        pill.classList.toggle("omcp-leaf-badge-local", mode === "local");
      }
    });
  }

  private async activateLeaf(viewType: string): Promise<WorkspaceLeaf> {
    const existing = this.app.workspace.getLeavesOfType(viewType);
    if (existing.length > 0) {
      this.app.workspace.revealLeaf(existing[0]);
      return existing[0];
    }
    const leaf = this.app.workspace.getLeaf("tab");
    await leaf.setViewState({ type: viewType, active: true });
    this.app.workspace.revealLeaf(leaf);
    return leaf;
  }

  async activateKanban(filter?: { space?: string; project?: string }): Promise<void> {
    const leaf = await this.activateLeaf(VIEW_TYPE_KANBAN);
    if (filter && leaf.view instanceof KanbanBoardView) {
      await leaf.view.setFilter(filter);
    }
  }

  async activateDashboard(): Promise<void> {
    await this.activateLeaf(VIEW_TYPE_DASHBOARD);
  }

  async activateGraph(centerPath?: string): Promise<void> {
    const leaf = await this.activateLeaf(VIEW_TYPE_GRAPH);
    if (centerPath && leaf.view instanceof GraphExplorerView) {
      await leaf.view.openCenter(centerPath, 1);
    }
  }

  private async handleProtocolUri(params: Record<string, string>): Promise<void> {
    const view = (params.view || "dashboard").toLowerCase();
    if (view === "board" || view === "kanban") {
      await this.activateKanban({
        space: params.space || undefined,
        project: params.project || undefined,
      });
    } else if (view === "graph") {
      await this.activateGraph(params.path || undefined);
    } else {
      await this.activateDashboard();
    }
  }

  private async openQuickTaskModal(): Promise<void> {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateOrEditTaskModal(this.app, {
        client,
        spaces: spacesRes.spaces ?? [],
        projects: projectsRes.projects ?? [],
        defaultNotePath: activeFile,
        onSaved: () => this.refreshAllViews(),
      }).open();
    } catch (err) {
      new Notice(`Cannot open task modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async openQuickScratchpadModal(): Promise<void> {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateScratchpadModal(
        this.app,
        client,
        spacesRes.spaces ?? [],
        projectsRes.projects ?? [],
        undefined,
        activeFile,
        () => this.refreshAllViews(),
      ).open();
    } catch (err) {
      new Notice(`Cannot open scratchpad modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async openQuickReminderModal(): Promise<void> {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateReminderModal(
        this.app,
        client,
        spacesRes.spaces ?? [],
        projectsRes.projects ?? [],
        activeFile,
        () => this.refreshAllViews(),
      ).open();
    } catch (err) {
      new Notice(`Cannot open reminder modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async runSyncProjections(): Promise<void> {
    try {
      const client = await this.ensureClient();
      const res = await client.syncProjections();
      const sync = res.projection_sync;
      new Notice(
        sync
          ? `Synced ${sync.reconciled_tasks} task(s), ${sync.files_written} file(s).`
          : "Projections synced.",
      );
      await this.refreshAllViews();
    } catch (err) {
      new Notice(`Sync failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}
