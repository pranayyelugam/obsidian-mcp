import { ItemView, Notice, type WorkspaceLeaf } from "obsidian";
import {
  buildProjectHierarchyLabels,
  effectiveActiveSecs,
  formatDurationSecs,
  formatDueLabel,
  formatNoteRefLabel,
  slugifyFilename,
  type ProjectDto,
  type SpaceDto,
  type TaskDto,
} from "../helpers";
import type ObsidianMcpPlugin from "../main";
import { CreateProjectModal, CreateReminderModal, CreateScratchpadModal, CreateSpaceModal } from "../modals";
import type {
  DailyBriefingDto,
  ProjectBriefDto,
  ReminderDto,
  ScratchpadFullDto,
  ScratchpadSummaryDto,
  SearchHitDto,
  StoreStatsDto,
  VaultStatsDto,
} from "../protocol";

export const VIEW_TYPE_DASHBOARD = "obsidian-mcp-dashboard";

type DashboardTab = "today" | "search" | "workspace" | "reminders";
type SearchMode = "hybrid" | "bm25" | "semantic";

export class WorkspaceDashboardView extends ItemView {
  private readonly plugin: ObsidianMcpPlugin;
  private activeTab: DashboardTab = "today";
  private vaultStats: VaultStatsDto | null = null;
  private storeStats: StoreStatsDto | null = null;
  private briefing: DailyBriefingDto | null = null;
  private spaces: SpaceDto[] = [];
  private projects: ProjectDto[] = [];
  private reminders: ReminderDto[] = [];

  // Search tab state
  private searchQuery = "";
  private searchMode: SearchMode = "hybrid";
  private searchFolder = "";
  private searchHits: SearchHitDto[] = [];
  private searchTotal = 0;
  private searchUsedSemantic = false;
  private searchDebounce: ReturnType<typeof setTimeout> | null = null;
  private searchRequestSeq = 0;
  private activeTimerBindings: Array<{ task: TaskDto; el: HTMLElement }> = [];

  // Workspace / scratchpads tab state
  private selectedProjectId = "";
  private projectBrief: ProjectBriefDto | null = null;
  private expandedScratchpads = new Map<string, ScratchpadFullDto>();

  private errorMessage: string | null = null;
  private isLoading = false;

  constructor(leaf: WorkspaceLeaf, plugin: ObsidianMcpPlugin) {
    super(leaf);
    this.plugin = plugin;
  }

  getViewType(): string {
    return VIEW_TYPE_DASHBOARD;
  }

  getDisplayText(): string {
    return "MCP Workspace Dashboard";
  }

  getIcon(): string {
    return "layout-dashboard";
  }

  async onOpen(): Promise<void> {
    this.addAction("refresh-cw", "Refresh dashboard", () => {
      void this.refresh();
    });

    this.registerInterval(
      window.setInterval(() => {
        this.tickActiveTimers();
      }, 1000),
    );

    await this.refresh();
  }

  async onClose(): Promise<void> {
    if (this.searchDebounce) {
      clearTimeout(this.searchDebounce);
      this.searchDebounce = null;
    }
    this.searchRequestSeq++;
    this.activeTimerBindings = [];
    this.expandedScratchpads.clear();
    this.contentEl.empty();
  }

  async refresh(): Promise<void> {
    if (this.isLoading) return;
    this.isLoading = true;
    this.errorMessage = null;
    this.expandedScratchpads.clear();
    try {
      const client = await this.plugin.ensureClient();
      const preselectedProjectId = this.selectedProjectId;
      const preselectedProject = preselectedProjectId
        ? this.projects.find((p) => p.id === preselectedProjectId)
        : undefined;
      const preselectedBriefPromise = preselectedProjectId
        ? client
            .projectBrief({ project: preselectedProjectId, space: preselectedProject?.space_id })
            .catch(() => null)
        : Promise.resolve(null);

      const [
        overviewRes,
        storeRes,
        briefingRes,
        spacesRes,
        projectsRes,
        remindersRes,
        preselectedBriefRes,
      ] = await Promise.all([
        client.vaultStats(),
        client.storeStats(),
        client.dailyBriefing(),
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
        client.listReminders(100),
        preselectedBriefPromise,
      ]);

      this.vaultStats = overviewRes.stats ?? null;
      if (this.vaultStats?.vault_name) {
        this.plugin.setConnectedVaultName(this.vaultStats.vault_name);
      }
      this.storeStats = storeRes.stats ?? null;
      this.briefing = briefingRes.daily_briefing ?? null;
      this.spaces = spacesRes.spaces ?? [];
      this.projects = projectsRes.projects ?? [];
      this.reminders = remindersRes.reminders ?? [];

      if (!this.selectedProjectId && this.projects.length > 0) {
        this.selectedProjectId = this.projects[0].id;
      }
      if (this.selectedProjectId) {
        const match = this.projects.find((p) => p.id === this.selectedProjectId);
        if (match) {
          if (preselectedProjectId === match.id && preselectedBriefRes) {
            this.projectBrief = preselectedBriefRes.brief ?? null;
          } else {
            const briefRes = await client.projectBrief({ project: match.id, space: match.space_id });
            this.projectBrief = briefRes.brief ?? null;
          }
        } else {
          this.selectedProjectId = "";
          this.projectBrief = null;
        }
      } else {
        this.projectBrief = null;
      }
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
    }
  }

  private tickActiveTimers(): void {
    if (this.activeTab !== "today" || this.activeTimerBindings.length === 0) {
      return;
    }
    const now = Date.now();
    for (const { task, el } of this.activeTimerBindings) {
      el.textContent = `⏱ ${formatDurationSecs(effectiveActiveSecs(task, now))}`;
    }
  }

  private render(): void {
    if (this.searchDebounce) {
      clearTimeout(this.searchDebounce);
      this.searchDebounce = null;
    }
    this.searchRequestSeq++;
    this.activeTimerBindings = [];
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-dashboard-root");

    // Top Header
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({
      cls: "omcp-title-text",
      text: this.vaultStats ? `Workspace: ${this.vaultStats.vault_name}` : "Workspace Dashboard",
    });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip },
    });
    if (this.vaultStats) {
      titleWrap.createSpan({
        cls: "omcp-badge omcp-badge-muted",
        text: this.vaultStats.semantic_enabled
          ? `Semantic: ${this.vaultStats.model_id}`
          : "BM25F + Graph",
      });
      titleWrap.createSpan({
        cls: "omcp-badge omcp-badge-muted",
        text: `Hash ${this.vaultStats.vault_hash.slice(0, 8)}`,
      });
    }

    const headerActions = header.createDiv({ cls: "omcp-toolbar-controls" });
    if (this.plugin.isRemoteMode()) {
      const mirrorBtn = headerActions.createEl("button", {
        cls: "omcp-btn",
        text: "Pull Mirror",
        attr: { title: "Pull latest offline vault copy from remote hub" },
      });
      mirrorBtn.addEventListener("click", () => {
        mirrorBtn.disabled = true;
        void this.plugin.pullOfflineMirror({ quiet: false }).finally(() => {
          mirrorBtn.disabled = false;
        });
      });
    }
    const syncBtn = headerActions.createEl("button", { cls: "omcp-btn", text: "Sync Boards" });
    syncBtn.addEventListener("click", () => {
      void this.plugin
        .ensureClient()
        .then((c) => c.syncProjections())
        .then((res) => {
          const sync = res.projection_sync;
          new Notice(
            sync
              ? `Synced ${sync.reconciled_tasks} task(s), ${sync.files_written} file(s).`
              : "Projections synced.",
          );
          return this.plugin.refreshAllViews();
        });
    });

    const refreshBtn = headerActions.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Refresh" });
    refreshBtn.addEventListener("click", () => {
      void this.refresh();
    });

    if (this.errorMessage) {
      root.createDiv({ cls: "omcp-error-banner", text: `MCP Error: ${this.errorMessage}` });
    }

    // KPI Strip
    const kpiGrid = root.createDiv({ cls: "omcp-kpi-grid" });
    const addKpi = (label: string, value: string | number) => {
      const card = kpiGrid.createDiv({ cls: "omcp-kpi-card" });
      card.createDiv({ cls: "omcp-kpi-value", text: String(value) });
      card.createDiv({ cls: "omcp-kpi-label", text: label });
    };
    addKpi("Notes", this.vaultStats?.note_count ?? "—");
    addKpi("Excalidraw", this.vaultStats?.excalidraw_count ?? "—");
    addKpi("Canvas", this.vaultStats?.canvas_count ?? "—");
    addKpi("Open Tasks", this.storeStats?.open_tasks_count ?? "—");
    addKpi("Scratchpads", this.storeStats?.active_scratchpads_count ?? "—");
    addKpi("Pending Reminders", this.storeStats?.pending_reminders_count ?? "—");

    // Tab bar
    const tabBar = root.createDiv({ cls: "omcp-tabs" });
    const tabs: Array<{ id: DashboardTab; label: string }> = [
      { id: "today", label: "Today" },
      { id: "search", label: "Search" },
      { id: "workspace", label: "Workspace & Scratchpads" },
      { id: "reminders", label: `Reminders (${this.reminders.filter((r) => !r.deleted && r.status !== "dismissed").length})` },
    ];
    for (const tab of tabs) {
      const btn = tabBar.createEl("button", {
        cls: this.activeTab === tab.id ? "omcp-tab omcp-tab-active" : "omcp-tab",
        text: tab.label,
      });
      btn.addEventListener("click", () => {
        this.activeTab = tab.id;
        this.render();
      });
    }

    const body = root.createDiv({ cls: "omcp-tab-body" });
    if (this.activeTab === "today") {
      this.renderTodayTab(body);
    } else if (this.activeTab === "search") {
      this.renderSearchTab(body);
    } else if (this.activeTab === "workspace") {
      this.renderWorkspaceTab(body);
    } else {
      this.renderRemindersTab(body);
    }
  }

  private renderTodayTab(container: HTMLElement): void {
    this.activeTimerBindings = [];
    const grid = container.createDiv({ cls: "omcp-two-col" });
    const left = grid.createDiv({ cls: "omcp-panel" });
    const right = grid.createDiv({ cls: "omcp-panel" });
    const nowMs = Date.now();

    // Active In-Progress Tasks
    left.createEl("h3", { cls: "omcp-section-title", text: "Active Tasks (In Progress)" });
    const activeTasks = this.briefing?.in_progress_tasks ?? [];
    if (activeTasks.length === 0) {
      left.createDiv({ cls: "omcp-empty", text: "No active timers running right now." });
    } else {
      for (const task of activeTasks) {
        const row = left.createDiv({ cls: "omcp-list-row" });
        const main = row.createDiv({ cls: "omcp-row-main" });
        main.createDiv({ cls: "omcp-row-title", text: task.title });
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        const timer = meta.createSpan({
          cls: "omcp-timer omcp-timer-live",
          text: `⏱ ${formatDurationSecs(effectiveActiveSecs(task, nowMs))}`,
        });
        timer.setAttr("data-dash-timer-task-id", task.id);
        this.activeTimerBindings.push({ task, el: timer });

        const acts = row.createDiv({ cls: "omcp-row-actions" });
        const pauseBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Pause" });
        pauseBtn.addEventListener("click", () => {
          void this.transitionTask(task.id, "todo");
        });
        const doneBtn = acts.createEl("button", { cls: "omcp-btn-xs omcp-btn-success", text: "Done" });
        doneBtn.addEventListener("click", () => {
          void this.transitionTask(task.id, "done");
        });
      }
    }

    // Urgent / Due Tasks
    left.createEl("h3", { cls: "omcp-section-title", text: "Urgent & Upcoming Tasks" });
    const urgent = this.briefing?.urgent_or_due_tasks ?? [];
    if (urgent.length === 0) {
      left.createDiv({ cls: "omcp-empty", text: "No urgent or overdue tasks." });
    } else {
      for (const task of urgent) {
        const row = left.createDiv({ cls: "omcp-list-row" });
        const main = row.createDiv({ cls: "omcp-row-main" });
        main.createDiv({ cls: "omcp-row-title", text: task.title });
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        meta.createSpan({
          cls: `omcp-prio-pill omcp-prio-pill-${task.priority}`,
          text: task.priority,
        });
        const due = formatDueLabel(task.due_at_ms, nowMs);
        if (due) {
          meta.createSpan({
            cls: due.overdue ? "omcp-chip omcp-chip-danger" : "omcp-chip omcp-chip-warn",
            text: due.text,
          });
        }
        if (task.note_ref) {
          const link = meta.createEl("button", {
            cls: "omcp-chip omcp-chip-link",
            text: `📄 ${formatNoteRefLabel(task.note_ref)}`,
            attr: { title: `Open ${task.note_ref}` },
          });
          link.addEventListener("click", () => {
            void this.app.workspace.openLinkText(task.note_ref!, "", false);
          });
        }
        const acts = row.createDiv({ cls: "omcp-row-actions" });
        const startBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Start" });
        startBtn.addEventListener("click", () => {
          void this.transitionTask(task.id, "in_progress");
        });
      }
    }

    // Due Reminders
    right.createEl("h3", { cls: "omcp-section-title", text: "Due Reminders" });
    const dueRem = this.briefing?.due_reminders ?? [];
    if (dueRem.length === 0) {
      right.createDiv({ cls: "omcp-empty", text: "All clear — no due reminders." });
    } else {
      for (const rem of dueRem) {
        this.renderReminderRow(right, rem);
      }
    }

    // Recent Scratchpads
    right.createEl("h3", { cls: "omcp-section-title", text: "Recent Scratchpads" });
    const recentPads = this.briefing?.recent_scratchpads ?? [];
    if (recentPads.length === 0) {
      right.createDiv({ cls: "omcp-empty", text: "No scratchpad entries yet." });
    } else {
      for (const pad of recentPads) {
        this.renderScratchpadItem(right, pad);
      }
    }
  }

  private renderSearchTab(container: HTMLElement): void {
    const bar = container.createDiv({ cls: "omcp-search-bar" });
    const input = bar.createEl("input", {
      cls: "omcp-input omcp-search-input",
      attr: { type: "search", placeholder: "Search vault (hybrid BM25F + embeddings + graph)..." },
    });
    input.value = this.searchQuery;

    const modeSel = bar.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["hybrid", "Hybrid (RRF)"],
      ["bm25", "BM25F (Lexical)"],
      ["semantic", "Semantic (Vectors)"],
    ]) {
      const opt = modeSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    modeSel.value = this.searchMode;

    const folderInput = bar.createEl("input", {
      cls: "omcp-input",
      attr: { type: "text", placeholder: "Folder filter (optional)" },
    });
    folderInput.value = this.searchFolder;

    const searchBtn = bar.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Search" });

    const resultsEl = container.createDiv({ cls: "omcp-search-results" });
    this.renderSearchResults(resultsEl);

    const triggerSearch = (immediate = false) => {
      this.searchQuery = input.value;
      this.searchMode = modeSel.value as SearchMode;
      this.searchFolder = folderInput.value.trim();
      if (this.searchDebounce) clearTimeout(this.searchDebounce);
      const delay = immediate ? 0 : 240;
      this.searchDebounce = setTimeout(() => {
        void this.executeSearch(resultsEl);
      }, delay);
    };

    input.addEventListener("input", () => triggerSearch(false));
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") triggerSearch(true);
    });
    modeSel.addEventListener("change", () => triggerSearch(true));
    folderInput.addEventListener("change", () => triggerSearch(true));
    searchBtn.addEventListener("click", () => triggerSearch(true));
  }

  private async executeSearch(resultsEl: HTMLElement): Promise<void> {
    const reqSeq = ++this.searchRequestSeq;
    if (!this.searchQuery.trim() && !this.searchFolder) {
      this.searchHits = [];
      this.searchTotal = 0;
      this.renderSearchResults(resultsEl);
      return;
    }
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.searchVault({
        query: this.searchQuery,
        mode: this.searchMode,
        folder: this.searchFolder || undefined,
        limit: 30,
      });
      if (reqSeq !== this.searchRequestSeq) {
        return;
      }
      this.searchHits = res.hits;
      this.searchTotal = res.total_candidates;
      this.searchUsedSemantic = res.used_semantic;
      this.renderSearchResults(resultsEl);
    } catch (err) {
      if (reqSeq !== this.searchRequestSeq) {
        return;
      }
      resultsEl.empty();
      resultsEl.createDiv({
        cls: "omcp-error-banner",
        text: `Search failed: ${err instanceof Error ? err.message : String(err)}`,
      });
    }
  }

  private renderSearchResults(resultsEl: HTMLElement): void {
    resultsEl.empty();
    if (this.searchHits.length === 0) {
      resultsEl.createDiv({
        cls: "omcp-empty",
        text: this.searchQuery.trim() ? "No matching notes found." : "Type a query to search your vault.",
      });
      return;
    }

    resultsEl.createDiv({
      cls: "omcp-search-summary",
      text: `Showing ${this.searchHits.length} of ${this.searchTotal} candidate(s) (${
        this.searchUsedSemantic ? "semantic + lexical" : "lexical + graph"
      })`,
    });

    for (const hit of this.searchHits) {
      const card = resultsEl.createDiv({ cls: "omcp-search-card" });
      const top = card.createDiv({ cls: "omcp-search-card-top" });

      const linkBtn = top.createEl("button", {
        cls: "omcp-link-title",
        text: hit.title || hit.rel_path,
      });
      const openTarget = hit.heading_path
        ? `${hit.rel_path}#${hit.heading_path.split(" > ").pop()}`
        : hit.rel_path;
      linkBtn.addEventListener("click", () => {
        void this.app.workspace.openLinkText(openTarget, "", false);
      });

      const badges = top.createDiv({ cls: "omcp-row-meta" });
      badges.createSpan({
        cls: `omcp-badge omcp-conf-${hit.confidence}`,
        text: `${hit.confidence} (${hit.score.toFixed(3)})`,
      });
      badges.createSpan({ cls: "omcp-badge omcp-badge-muted", text: hit.doc_kind });

      card.createDiv({
        cls: "omcp-search-path",
        text: hit.heading_path ? `${hit.rel_path} › ${hit.heading_path}` : hit.rel_path,
      });

      if (hit.snippet) {
        card.createDiv({ cls: "omcp-search-snippet", text: hit.snippet });
      }
    }
  }

  private renderWorkspaceTab(container: HTMLElement): void {
    const actionsRow = container.createDiv({ cls: "omcp-subtoolbar" });
    const newSpaceBtn = actionsRow.createEl("button", { cls: "omcp-btn", text: "+ Space" });
    newSpaceBtn.addEventListener("click", () => {
      void this.plugin.ensureClient().then((c) => {
        new CreateSpaceModal(this.app, c, () => this.plugin.refreshAllViews()).open();
      });
    });

    const newProjBtn = actionsRow.createEl("button", { cls: "omcp-btn", text: "+ Project" });
    newProjBtn.addEventListener("click", () => {
      void this.plugin.ensureClient().then((c) => {
        const curProj = this.projects.find((p) => p.id === this.selectedProjectId);
        new CreateProjectModal(
          this.app,
          c,
          this.spaces,
          this.projects,
          curProj?.space_id,
          () => this.plugin.refreshAllViews(),
        ).open();
      });
    });

    const newPadBtn = actionsRow.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ Scratchpad",
    });
    newPadBtn.addEventListener("click", () => {
      void this.plugin.ensureClient().then((c) => {
        const activeFile = this.app.workspace.getActiveFile()?.path;
        new CreateScratchpadModal(
          this.app,
          c,
          this.spaces,
          this.projects,
          this.selectedProjectId || undefined,
          activeFile,
          () => this.plugin.refreshAllViews(),
        ).open();
      });
    });

    const split = container.createDiv({ cls: "omcp-workspace-split" });
    const sidebar = split.createDiv({ cls: "omcp-workspace-sidebar" });
    const detail = split.createDiv({ cls: "omcp-workspace-detail" });

    if (this.spaces.length === 0) {
      sidebar.createDiv({ cls: "omcp-empty", text: "No spaces yet. Create one above." });
      detail.createDiv({ cls: "omcp-empty", text: "Select a project to inspect its brief and scratchpads." });
      return;
    }

    const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
    for (const sp of this.spaces) {
      const spBlock = sidebar.createDiv({ cls: "omcp-space-group" });
      spBlock.createDiv({ cls: "omcp-space-heading", text: sp.name });
      const spProjects = this.projects.filter((p) => p.space_id === sp.id);
      if (spProjects.length === 0) {
        spBlock.createDiv({ cls: "omcp-muted-note", text: "(No projects)" });
      } else {
        for (const proj of spProjects) {
          const item = spBlock.createEl("button", {
            cls:
              proj.id === this.selectedProjectId
                ? "omcp-proj-item omcp-proj-item-active"
                : "omcp-proj-item",
            text: labels.get(proj.id)?.replace(`${sp.name} / `, "") ?? proj.name,
          });
          item.addEventListener("click", () => {
            this.selectedProjectId = proj.id;
            void this.loadProjectBrief(proj.id, proj.space_id);
          });
        }
      }
    }

    if (!this.projectBrief) {
      detail.createDiv({ cls: "omcp-empty", text: "Select a project on the left." });
      return;
    }

    const brief = this.projectBrief;
    const briefHead = detail.createDiv({ cls: "omcp-brief-header" });
    briefHead.createEl("h3", {
      cls: "omcp-section-title",
      text: `${brief.space.name} / ${brief.project.name}`,
    });
    const openKanbanBtn = briefHead.createEl("button", {
      cls: "omcp-btn",
      text: "Open in Kanban",
    });
    openKanbanBtn.addEventListener("click", () => {
      void this.plugin.activateKanban({ space: brief.space.id, project: brief.project.id });
    });

    if (brief.project.description) {
      detail.createDiv({ cls: "omcp-muted-note", text: brief.project.description });
    }

    if (brief.sub_projects.length > 0) {
      detail.createEl("h4", { cls: "omcp-subsection-title", text: "Sub-projects" });
      const subRow = detail.createDiv({ cls: "omcp-chip-row" });
      for (const sub of brief.sub_projects) {
        const chip = subRow.createEl("button", {
          cls: "omcp-chip omcp-chip-link",
          text: `${sub.name} (${sub.open_tasks_count} open)`,
        });
        chip.addEventListener("click", () => {
          this.selectedProjectId = sub.id;
          void this.loadProjectBrief(sub.id, brief.space.id);
        });
      }
    }

    detail.createEl("h4", {
      cls: "omcp-subsection-title",
      text: `Open Tasks (${brief.active_tasks.length})`,
    });
    if (brief.active_tasks.length === 0) {
      detail.createDiv({ cls: "omcp-empty", text: "No open tasks in this project." });
    } else {
      for (const t of brief.active_tasks) {
        const row = detail.createDiv({ cls: "omcp-list-row" });
        row.createSpan({ cls: "omcp-row-title", text: `[${t.status}] ${t.title}` });
        row.createSpan({ cls: `omcp-prio-pill omcp-prio-pill-${t.priority}`, text: t.priority });
      }
    }

    detail.createEl("h4", {
      cls: "omcp-subsection-title",
      text: `Scratchpads (~${brief.total_scratchpad_tokens} tokens)`,
    });
    const combined = [...brief.pinned_scratchpads];
    for (const r of brief.recent_scratchpads) {
      if (!combined.some((c) => c.id === r.id)) {
        combined.push(r);
      }
    }
    if (combined.length === 0) {
      detail.createDiv({ cls: "omcp-empty", text: "No scratchpad entries in this project." });
    } else {
      for (const pad of combined) {
        this.renderScratchpadItem(detail, pad, `${brief.space.slug}/${brief.project.slug}`);
      }
    }
  }

  private renderScratchpadItem(
    container: HTMLElement,
    pad: ScratchpadSummaryDto,
    projectPathSlug?: string,
  ): void {
    const card = container.createDiv({ cls: "omcp-pad-card" });
    const top = card.createDiv({ cls: "omcp-pad-top" });

    const titleBtn = top.createEl("button", {
      cls: "omcp-link-title",
      text: `${pad.pin ? "📌 " : ""}${pad.title}`,
    });

    const badges = top.createDiv({ cls: "omcp-row-meta" });
    badges.createSpan({ cls: "omcp-badge", text: pad.kind });
    badges.createSpan({ cls: "omcp-badge omcp-badge-muted", text: `${pad.token_estimate} tok` });

    const pinBtn = badges.createEl("button", {
      cls: "omcp-btn-xs",
      text: pad.pin ? "Unpin" : "Pin",
    });
    pinBtn.addEventListener("click", () => {
      void this.plugin
        .ensureClient()
        .then((c) => c.pinScratchpad(pad.id, !pad.pin))
        .then(() => this.plugin.refreshAllViews());
    });

    const promoteBtn = badges.createEl("button", {
      cls: "omcp-btn-xs",
      text: "Promote",
    });
    promoteBtn.addEventListener("click", () => {
      const folderPrefix = projectPathSlug ? `Spaces/${projectPathSlug}` : "Notes";
      const destPath = `${folderPrefix}/${slugifyFilename(pad.title)}.md`;
      void this.plugin
        .ensureClient()
        .then((c) => c.promoteScratchpad(pad.id, destPath))
        .then(async (res) => {
          const outPath = res.promoted_note_path ?? destPath;
          new Notice(`Promoted scratchpad to ${outPath}`);
          await this.plugin.refreshAllViews();
          await this.app.workspace.openLinkText(outPath, "", false);
        })
        .catch((err) => {
          new Notice(`Promote failed: ${err instanceof Error ? err.message : String(err)}`);
        });
    });

    if (pad.note_refs.length > 0) {
      const refsRow = card.createDiv({ cls: "omcp-chip-row" });
      for (const nr of pad.note_refs) {
        const refBtn = refsRow.createEl("button", {
          cls: "omcp-chip omcp-chip-link",
          text: `📄 ${formatNoteRefLabel(nr)}`,
          attr: { title: `Open ${nr}` },
        });
        refBtn.addEventListener("click", () => {
          void this.app.workspace.openLinkText(nr, "", false);
        });
      }
    }

    const bodySlot = card.createDiv({ cls: "omcp-pad-body" });
    const renderBody = (full?: ScratchpadFullDto) => {
      bodySlot.empty();
      if (!full) return;
      bodySlot.createEl("pre", { cls: "omcp-pad-pre", text: full.body });
    };

    const cached = this.expandedScratchpads.get(pad.id);
    if (cached) renderBody(cached);

    titleBtn.addEventListener("click", () => {
      if (this.expandedScratchpads.has(pad.id)) {
        this.expandedScratchpads.delete(pad.id);
        renderBody(undefined);
        return;
      }
      bodySlot.empty();
      bodySlot.createDiv({ cls: "omcp-muted-note", text: "Loading scratchpad body..." });
      void this.plugin
        .ensureClient()
        .then((c) => c.readScratchpad(pad.id))
        .then((res) => {
          if (res.scratchpad) {
            this.expandedScratchpads.set(pad.id, res.scratchpad);
            renderBody(res.scratchpad);
          }
        })
        .catch((err) => {
          bodySlot.empty();
          bodySlot.createDiv({
            cls: "omcp-error-banner",
            text: err instanceof Error ? err.message : String(err),
          });
        });
    });
  }

  private renderRemindersTab(container: HTMLElement): void {
    const actionsRow = container.createDiv({ cls: "omcp-subtoolbar" });
    const addBtn = actionsRow.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ New Reminder",
    });
    addBtn.addEventListener("click", () => {
      void this.plugin.ensureClient().then((c) => {
        const activeFile = this.app.workspace.getActiveFile()?.path;
        new CreateReminderModal(
          this.app,
          c,
          this.spaces,
          this.projects,
          activeFile,
          () => this.plugin.refreshAllViews(),
        ).open();
      });
    });

    const active = this.reminders.filter((r) => !r.deleted && r.status !== "dismissed");
    const archived = this.reminders.filter((r) => !r.deleted && r.status === "dismissed");

    container.createEl("h3", { cls: "omcp-section-title", text: `Active Reminders (${active.length})` });
    if (active.length === 0) {
      container.createDiv({ cls: "omcp-empty", text: "No active reminders." });
    } else {
      for (const rem of active) {
        this.renderReminderRow(container, rem);
      }
    }

    if (archived.length > 0) {
      container.createEl("h3", {
        cls: "omcp-section-title",
        text: `Dismissed (${archived.length})`,
      });
      for (const rem of archived.slice(0, 15)) {
        this.renderReminderRow(container, rem);
      }
    }
  }

  private renderReminderRow(container: HTMLElement, rem: ReminderDto): void {
    const row = container.createDiv({ cls: "omcp-list-row" });
    const main = row.createDiv({ cls: "omcp-row-main" });
    main.createDiv({ cls: "omcp-row-title", text: rem.message });
    const meta = main.createDiv({ cls: "omcp-row-meta" });
    meta.createSpan({ cls: "omcp-badge", text: rem.status });
    meta.createSpan({ cls: "omcp-badge omcp-badge-muted", text: rem.trigger.trigger_type });
    if (rem.next_fire_at_ms) {
      meta.createSpan({
        cls: "omcp-chip",
        text: new Date(rem.next_fire_at_ms).toLocaleString(),
      });
    }
    if (rem.note_ref) {
      const link = meta.createEl("button", {
        cls: "omcp-chip omcp-chip-link",
        text: `📄 ${formatNoteRefLabel(rem.note_ref)}`,
        attr: { title: `Open ${rem.note_ref}` },
      });
      link.addEventListener("click", () => {
        void this.app.workspace.openLinkText(rem.note_ref!, "", false);
      });
    }

    const acts = row.createDiv({ cls: "omcp-row-actions" });
    if (rem.status !== "dismissed") {
      const snooze15 = acts.createEl("button", { cls: "omcp-btn-xs", text: "+15m" });
      snooze15.addEventListener("click", () => {
        void this.plugin
          .ensureClient()
          .then((c) => c.snoozeReminder(rem.id, 15))
          .then(() => this.plugin.refreshAllViews());
      });
      const snooze60 = acts.createEl("button", { cls: "omcp-btn-xs", text: "+1h" });
      snooze60.addEventListener("click", () => {
        void this.plugin
          .ensureClient()
          .then((c) => c.snoozeReminder(rem.id, 60))
          .then(() => this.plugin.refreshAllViews());
      });
      const dismissBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Dismiss" });
      dismissBtn.addEventListener("click", () => {
        void this.plugin
          .ensureClient()
          .then((c) => c.dismissReminder(rem.id))
          .then(() => this.plugin.refreshAllViews());
      });
    }
    const delBtn = acts.createEl("button", { cls: "omcp-btn-xs omcp-btn-danger", text: "✕" });
    delBtn.addEventListener("click", () => {
      void this.plugin
        .ensureClient()
        .then((c) => c.deleteReminder(rem.id))
        .then(() => this.plugin.refreshAllViews());
    });
  }

  private async loadProjectBrief(projectId: string, spaceId?: string): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.projectBrief({ project: projectId, space: spaceId });
      this.projectBrief = res.brief ?? null;
      this.render();
    } catch (err) {
      new Notice(`Failed to load project brief: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async transitionTask(taskId: string, status: "todo" | "in_progress" | "blocked" | "done"): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.transitionTask(taskId, status);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Task update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}
