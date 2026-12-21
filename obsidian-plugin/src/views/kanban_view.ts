import { ItemView, Notice, type WorkspaceLeaf } from "obsidian";
import {
  buildProjectHierarchyLabels,
  effectiveActiveSecs,
  formatDurationSecs,
  formatDueLabel,
  formatNoteRefLabel,
  splitInlineCodeSegments,
  type ProjectDto,
  type SpaceDto,
  type TaskDto,
  type TaskPriority,
  type TaskStatus,
} from "../helpers";
import type ObsidianMcpPlugin from "../main";
import { CreateOrEditTaskModal, CreateProjectModal, CreateSpaceModal } from "../modals";

export const VIEW_TYPE_KANBAN = "obsidian-mcp-kanban";

interface KanbanFilterState {
  spaceId: string;
  projectId: string;
  priority: "" | TaskPriority;
  search: string;
  showCancelled: boolean;
}

const COLUMNS: Array<{ status: TaskStatus; label: string; cls: string }> = [
  { status: "todo", label: "Todo", cls: "omcp-col-todo" },
  { status: "in_progress", label: "In Progress", cls: "omcp-col-progress" },
  { status: "blocked", label: "Blocked", cls: "omcp-col-blocked" },
  { status: "done", label: "Done", cls: "omcp-col-done" },
];

export class KanbanBoardView extends ItemView {
  private readonly plugin: ObsidianMcpPlugin;
  private filter: KanbanFilterState = {
    spaceId: "",
    projectId: "",
    priority: "",
    search: "",
    showCancelled: false,
  };
  private spaces: SpaceDto[] = [];
  private projects: ProjectDto[] = [];
  private tasks: TaskDto[] = [];
  private draggedTaskId: string | null = null;
  private isLoading = false;
  private errorMessage: string | null = null;

  constructor(leaf: WorkspaceLeaf, plugin: ObsidianMcpPlugin) {
    super(leaf);
    this.plugin = plugin;
  }

  getViewType(): string {
    return VIEW_TYPE_KANBAN;
  }

  getDisplayText(): string {
    return "MCP Kanban Board";
  }

  getIcon(): string {
    return "kanban-square";
  }

  async setFilter(opts: { space?: string; project?: string }): Promise<void> {
    if (opts.space !== undefined) {
      this.filter.spaceId = opts.space;
    }
    if (opts.project !== undefined) {
      this.filter.projectId = opts.project;
    }
    await this.refresh();
  }

  async onOpen(): Promise<void> {
    this.addAction("refresh-cw", "Refresh board", () => {
      void this.refresh();
    });
    this.addAction("plus", "New task", () => {
      this.openTaskModal();
    });

    this.registerInterval(
      window.setInterval(() => {
        this.tickActiveTimers();
      }, 1000),
    );

    await this.refresh();
  }

  async onClose(): Promise<void> {
    this.contentEl.empty();
  }

  async refresh(): Promise<void> {
    if (this.isLoading) {
      return;
    }
    this.isLoading = true;
    this.errorMessage = null;
    try {
      const client = await this.plugin.ensureClient();
      const [spacesRes, projectsRes, tasksRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
        client.listTasks({ limit: 300 }),
      ]);
      this.spaces = spacesRes.spaces ?? [];
      this.projects = projectsRes.projects ?? [];
      this.tasks = tasksRes.tasks ?? [];
      this.normalizeFilters();
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
    }
  }

  private normalizeFilters(): void {
    if (this.filter.spaceId) {
      const match = this.spaces.find(
        (s) => s.id === this.filter.spaceId || s.slug === this.filter.spaceId,
      );
      this.filter.spaceId = match ? match.id : "";
    }
    if (this.filter.projectId) {
      const match = this.projects.find(
        (p) => p.id === this.filter.projectId || p.slug === this.filter.projectId,
      );
      if (match) {
        this.filter.projectId = match.id;
        if (!this.filter.spaceId) {
          this.filter.spaceId = match.space_id;
        }
      } else {
        this.filter.projectId = "";
      }
    }
  }

  private tickActiveTimers(): void {
    const now = Date.now();
    const els = this.contentEl.querySelectorAll<HTMLElement>("[data-timer-task-id]");
    els.forEach((el) => {
      const taskId = el.getAttribute("data-timer-task-id");
      if (!taskId) return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task) return;
      el.textContent = `⏱ ${formatDurationSecs(effectiveActiveSecs(task, now))}`;
    });
  }

  private filteredTasks(): TaskDto[] {
    const q = this.filter.search.trim().toLowerCase();
    return this.tasks.filter((t) => {
      if (t.deleted) return false;
      if (!this.filter.showCancelled && t.status === "cancelled") return false;
      if (this.filter.spaceId && t.space_id !== this.filter.spaceId) return false;
      if (this.filter.projectId && t.project_id !== this.filter.projectId) return false;
      if (this.filter.priority && t.priority !== this.filter.priority) return false;
      if (q) {
        const hay = `${t.title} ${t.description ?? ""} ${t.note_ref ?? ""} ${t.tags.join(" ")}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }

  private render(): void {
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-kanban-root");

    const projectLabels = buildProjectHierarchyLabels(this.spaces, this.projects);
    const spaceById = new Map<string, SpaceDto>(this.spaces.map((s) => [s.id, s]));

    // Header & Toolbar (Row 1)
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({ cls: "omcp-title-text", text: "Kanban Board" });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip },
    });
    const visibleTasks = this.filteredTasks();
    const countBadge = titleWrap.createSpan({
      cls: "omcp-badge omcp-badge-muted",
      text: `${visibleTasks.length} tasks`,
    });

    const controls = header.createDiv({ cls: "omcp-toolbar-controls" });
    const addTaskBtn = controls.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "+ Task" });
    addTaskBtn.addEventListener("click", () => this.openTaskModal());

    const addSpaceBtn = controls.createEl("button", { cls: "omcp-btn", text: "+ Space" });
    addSpaceBtn.addEventListener("click", () => this.openSpaceModal());

    const addProjBtn = controls.createEl("button", { cls: "omcp-btn", text: "+ Project" });
    addProjBtn.addEventListener("click", () => this.openProjectModal());

    const syncBtn = controls.createEl("button", { cls: "omcp-btn", text: "Sync" });
    syncBtn.addEventListener("click", () => {
      void this.handleSync();
    });

    const refreshBtn = controls.createEl("button", { cls: "omcp-btn", text: "Refresh" });
    refreshBtn.addEventListener("click", () => {
      void this.refresh();
    });

    // Filter Bar (Row 2)
    const filterBar = root.createDiv({ cls: "omcp-filterbar" });

    // Space filter
    const spaceSel = filterBar.createEl("select", { cls: "omcp-select" });
    const allSpaceOpt = spaceSel.createEl("option", { value: "", text: "All Spaces" });
    allSpaceOpt.value = "";
    for (const sp of this.spaces) {
      const opt = spaceSel.createEl("option", { value: sp.id, text: sp.name });
      opt.value = sp.id;
    }
    spaceSel.value = this.filter.spaceId;
    spaceSel.addEventListener("change", () => {
      this.filter.spaceId = spaceSel.value;
      if (
        this.filter.projectId &&
        this.projects.find((p) => p.id === this.filter.projectId)?.space_id !== this.filter.spaceId
      ) {
        this.filter.projectId = "";
      }
      this.render();
    });

    // Project filter
    const projSel = filterBar.createEl("select", { cls: "omcp-select" });
    const allProjOpt = projSel.createEl("option", { value: "", text: "All Projects" });
    allProjOpt.value = "";
    for (const p of this.projects) {
      if (!this.filter.spaceId || p.space_id === this.filter.spaceId) {
        const opt = projSel.createEl("option", {
          value: p.id,
          text: projectLabels.get(p.id) ?? p.name,
        });
        opt.value = p.id;
      }
    }
    projSel.value = this.filter.projectId;
    projSel.addEventListener("change", () => {
      this.filter.projectId = projSel.value;
      this.render();
    });

    // Priority filter
    const prioSel = filterBar.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["", "All Priorities"],
      ["urgent", "Urgent"],
      ["high", "High"],
      ["medium", "Medium"],
      ["low", "Low"],
    ]) {
      const opt = prioSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    prioSel.value = this.filter.priority;
    prioSel.addEventListener("change", () => {
      this.filter.priority = prioSel.value as "" | TaskPriority;
      this.render();
    });

    // Search filter
    const searchInput = filterBar.createEl("input", {
      cls: "omcp-input",
      attr: { type: "search", placeholder: "Filter tasks..." },
    });
    searchInput.value = this.filter.search;
    searchInput.addEventListener("input", () => {
      this.filter.search = searchInput.value;
      countBadge.textContent = `${this.filteredTasks().length} tasks`;
      this.renderColumns(boardEl, spaceById, projectLabels);
    });

    // Show cancelled toggle button
    const cancelBtn = filterBar.createEl("button", {
      cls: this.filter.showCancelled ? "omcp-btn omcp-btn-active" : "omcp-btn",
      text: "Cancelled",
      attr: { title: "Toggle cancelled column" },
    });
    cancelBtn.addEventListener("click", () => {
      this.filter.showCancelled = !this.filter.showCancelled;
      this.render();
    });

    if (this.errorMessage) {
      const errBanner = root.createDiv({ cls: "omcp-error-banner" });
      errBanner.createSpan({ text: `MCP Error: ${this.errorMessage}` });
      const retryBtn = errBanner.createEl("button", { cls: "omcp-btn", text: "Reconnect" });
      retryBtn.addEventListener("click", () => {
        void this.plugin.reconnectClient().then(() => this.refresh());
      });
    }

    const boardEl = root.createDiv({
      cls: this.filter.showCancelled ? "omcp-board omcp-board-has-cancelled" : "omcp-board",
    });
    this.renderColumns(boardEl, spaceById, projectLabels);
  }

  private renderColumns(
    boardEl: HTMLElement,
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
  ): void {
    boardEl.empty();
    const visible = this.filteredTasks();
    const activeColumns = this.filter.showCancelled
      ? [...COLUMNS, { status: "cancelled" as TaskStatus, label: "Cancelled", cls: "omcp-col-cancelled" }]
      : COLUMNS;

    const nowMs = Date.now();

    for (const col of activeColumns) {
      const colTasks = visible.filter((t) => t.status === col.status);
      const colEl = boardEl.createDiv({ cls: `omcp-col ${col.cls}` });
      colEl.setAttr("data-status", col.status);

      const colHeader = colEl.createDiv({ cls: "omcp-col-header" });
      colHeader.createSpan({ cls: "omcp-col-title", text: col.label });
      colHeader.createSpan({ cls: "omcp-col-count", text: String(colTasks.length) });

      if (col.status === "todo") {
        const quickRow = colEl.createDiv({ cls: "omcp-quick-add" });
        const quickInput = quickRow.createEl("input", {
          cls: "omcp-input omcp-quick-add-input",
          attr: { type: "text", placeholder: "+ Quick add task (Enter)..." },
        });
        quickInput.addEventListener("keydown", (ev) => {
          if (ev.key === "Enter" && quickInput.value.trim().length > 0) {
            const title = quickInput.value.trim();
            quickInput.disabled = true;
            void this.handleQuickAdd(title, quickInput);
          }
        });
      }

      const listEl = colEl.createDiv({ cls: "omcp-col-list" });
      this.wireDropZone(colEl, col.status);

      if (colTasks.length === 0) {
        listEl.createDiv({ cls: "omcp-empty-col", text: "Drop tasks here" });
      } else {
        for (const task of colTasks) {
          this.renderCard(listEl, task, spaceById, projectLabels, nowMs);
        }
      }
    }
  }

  private wireDropZone(colEl: HTMLElement, targetStatus: TaskStatus): void {
    colEl.addEventListener("dragover", (ev) => {
      ev.preventDefault();
      if (ev.dataTransfer) {
        ev.dataTransfer.dropEffect = "move";
      }
      colEl.addClass("omcp-col-dragover");
    });

    colEl.addEventListener("dragleave", (ev) => {
      if (!colEl.contains(ev.relatedTarget as Node | null)) {
        colEl.removeClass("omcp-col-dragover");
      }
    });

    colEl.addEventListener("drop", (ev) => {
      ev.preventDefault();
      colEl.removeClass("omcp-col-dragover");
      const taskId = ev.dataTransfer?.getData("text/plain") || this.draggedTaskId;
      this.draggedTaskId = null;
      if (!taskId) return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task || task.status === targetStatus) return;
      void this.handleTransition(taskId, targetStatus);
    });
  }

  private renderCard(
    listEl: HTMLElement,
    task: TaskDto,
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
    nowMs: number,
  ): void {
    const statusCls =
      task.status === "done"
        ? " omcp-card-done"
        : task.status === "in_progress"
          ? " omcp-card-active"
          : "";
    const card = listEl.createDiv({ cls: `omcp-card omcp-prio-${task.priority}${statusCls}` });
    card.draggable = true;
    card.setAttr("data-task-id", task.id);

    card.addEventListener("dragstart", (ev) => {
      this.draggedTaskId = task.id;
      card.addClass("omcp-card-dragging");
      if (ev.dataTransfer) {
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", task.id);
      }
    });
    card.addEventListener("dragend", () => {
      this.draggedTaskId = null;
      card.removeClass("omcp-card-dragging");
    });
    card.addEventListener("dblclick", (ev) => {
      if ((ev.target as HTMLElement | null)?.closest("button")) return;
      this.openTaskModal(task);
    });

    const topRow = card.createDiv({ cls: "omcp-card-top" });
    topRow.createSpan({
      cls: `omcp-prio-pill omcp-prio-pill-${task.priority}`,
      text: task.priority,
    });

    const activeSecs = effectiveActiveSecs(task, nowMs);
    if (task.status === "in_progress" || activeSecs > 0) {
      const timerEl = topRow.createSpan({
        cls: task.status === "in_progress" ? "omcp-timer omcp-timer-live" : "omcp-timer",
        text: `⏱ ${formatDurationSecs(activeSecs)}`,
      });
      if (task.status === "in_progress") {
        timerEl.setAttr("data-timer-task-id", task.id);
      }
    }

    card.createDiv({ cls: "omcp-card-title", text: task.title });

    if (task.description) {
      const descEl = card.createDiv({
        cls: "omcp-card-desc",
        attr: { title: task.description },
      });
      for (const seg of splitInlineCodeSegments(task.description)) {
        if (seg.code) {
          descEl.createEl("code", { cls: "omcp-inline-code", text: seg.text });
        } else {
          descEl.appendText(seg.text);
        }
      }
    }

    const metaRow = card.createDiv({ cls: "omcp-card-meta" });
    if (task.project_id) {
      if (!this.filter.projectId) {
        const label = projectLabels.get(task.project_id) ?? task.project_id;
        metaRow.createSpan({ cls: "omcp-chip", text: label });
      }
    } else if (task.space_id && !this.filter.spaceId) {
      const sName = spaceById.get(task.space_id)?.name ?? task.space_id;
      metaRow.createSpan({ cls: "omcp-chip", text: sName });
    }

    const due = formatDueLabel(task.due_at_ms, nowMs);
    if (due) {
      metaRow.createSpan({
        cls: due.overdue ? "omcp-chip omcp-chip-danger" : "omcp-chip omcp-chip-warn",
        text: due.text,
      });
    }

    if (task.note_ref) {
      const noteChip = metaRow.createEl("button", {
        cls: "omcp-chip omcp-chip-link",
        text: `📄 ${formatNoteRefLabel(task.note_ref)}`,
        attr: { title: `Open ${task.note_ref}` },
      });
      noteChip.addEventListener("click", (ev) => {
        ev.stopPropagation();
        void this.app.workspace.openLinkText(task.note_ref!, "", false);
      });
    }

    for (const tag of task.tags) {
      metaRow.createSpan({ cls: "omcp-tag", text: `#${tag}` });
    }

    if (metaRow.childElementCount === 0) {
      metaRow.remove();
    }

    const actions = card.createDiv({ cls: "omcp-card-actions" });
    const primaryActions = actions.createDiv({ cls: "omcp-card-actions-primary" });
    const secondaryActions = actions.createDiv({ cls: "omcp-card-actions-secondary" });

    if (task.status === "done" || task.status === "cancelled") {
      const reopenBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "↺ Reopen",
        attr: { title: "Reopen task to Todo" },
      });
      reopenBtn.addEventListener("click", () => {
        void this.handleTransition(task.id, "todo");
      });
    } else if (task.status === "in_progress") {
      const pauseBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "⏸ Pause",
        attr: { title: "Pause task" },
      });
      pauseBtn.addEventListener("click", () => {
        void this.handleTransition(task.id, "todo");
      });

      const doneBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs omcp-btn-success",
        text: "✓ Done",
        attr: { title: "Mark task done" },
      });
      doneBtn.addEventListener("click", () => {
        void this.handleTransition(task.id, "done");
      });
    } else {
      const startBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "▶ Start",
        attr: { title: "Start task timer" },
      });
      startBtn.addEventListener("click", () => {
        void this.handleTransition(task.id, "in_progress");
      });

      const doneBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs omcp-btn-success",
        text: "✓ Done",
        attr: { title: "Mark task done" },
      });
      doneBtn.addEventListener("click", () => {
        void this.handleTransition(task.id, "done");
      });
    }

    if (task.status !== "cancelled") {
      const logBtn = secondaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "+15m",
        attr: { title: "Log +15m to task" },
      });
      logBtn.addEventListener("click", () => {
        void this.handleLogTime(task.id, 900);
      });
    }

    const editBtn = secondaryActions.createEl("button", {
      cls: "omcp-btn-xs",
      text: "Edit",
      attr: { title: "Edit task" },
    });
    editBtn.addEventListener("click", () => this.openTaskModal(task));

    const delBtn = secondaryActions.createEl("button", {
      cls: "omcp-btn-xs omcp-btn-danger",
      text: "✕",
      attr: { title: "Delete task" },
    });
    delBtn.addEventListener("click", () => {
      void this.handleDelete(task.id);
    });
  }

  private async handleQuickAdd(title: string, inputEl: HTMLInputElement): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.createTask({
        title,
        status: "todo",
        priority: this.filter.priority || "medium",
        space: this.filter.spaceId || undefined,
        project: this.filter.projectId || undefined,
      });
      inputEl.value = "";
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Quick add failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      inputEl.disabled = false;
    }
  }

  private async handleTransition(taskId: string, status: TaskStatus): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.transitionTask(taskId, status);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Task update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async handleLogTime(taskId: string, secs: number): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.logTime(taskId, secs);
      new Notice("Logged +15m to task.");
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Log time failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async handleDelete(taskId: string): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.deleteTask(taskId);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Delete task failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private async handleSync(): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.syncProjections();
      const sync = res.projection_sync;
      new Notice(
        sync
          ? `Synced: ${sync.reconciled_tasks} task(s) reconciled, ${sync.files_written} file(s) written.`
          : "Projections synced.",
      );
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Sync failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  private openTaskModal(existing?: TaskDto): void {
    void this.plugin.ensureClient().then((client) => {
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateOrEditTaskModal(this.app, {
        client,
        spaces: this.spaces,
        projects: this.projects,
        existing,
        defaultSpaceId: this.filter.spaceId || undefined,
        defaultProjectId: this.filter.projectId || undefined,
        defaultNotePath: existing ? undefined : activeFile,
        onSaved: () => this.plugin.refreshAllViews(),
      }).open();
    });
  }

  private openSpaceModal(): void {
    void this.plugin.ensureClient().then((client) => {
      new CreateSpaceModal(this.app, client, () => this.plugin.refreshAllViews()).open();
    });
  }

  private openProjectModal(): void {
    void this.plugin.ensureClient().then((client) => {
      new CreateProjectModal(
        this.app,
        client,
        this.spaces,
        this.projects,
        this.filter.spaceId || undefined,
        () => this.plugin.refreshAllViews(),
      ).open();
    });
  }
}
