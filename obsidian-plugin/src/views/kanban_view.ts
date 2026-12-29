import { ItemView, Notice, setIcon, type WorkspaceLeaf } from "obsidian";
import {
  buildProjectHierarchyLabels,
  effectiveActiveSecs,
  formatDurationSecs,
  formatDueLabel,
  formatNoteRefLabel,
  partitionVisibleTags,
  sortKanbanTasks,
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

type BoardDensity = "comfortable" | "compact";

interface KanbanFilterState {
  spaceId: string;
  projectId: string;
  priority: "" | TaskPriority;
  search: string;
  showCancelled: boolean;
}

interface BoardScrollState {
  boardScrollLeft: number;
  columnScrollTops: Map<string, number>;
}

interface ColumnConfig {
  status: TaskStatus;
  label: string;
  cls: string;
  icon: string;
}

const COLUMNS: ColumnConfig[] = [
  { status: "todo", label: "Todo", cls: "omcp-col-todo", icon: "circle" },
  { status: "in_progress", label: "In Progress", cls: "omcp-col-progress", icon: "circle-dot" },
  { status: "blocked", label: "Blocked", cls: "omcp-col-blocked", icon: "alert-circle" },
  { status: "done", label: "Done", cls: "omcp-col-done", icon: "check-circle-2" },
];

const CANCELLED_COLUMN: ColumnConfig = {
  status: "cancelled",
  label: "Cancelled",
  cls: "omcp-col-cancelled",
  icon: "x-circle",
};

const PRIORITY_LABELS: Record<TaskPriority, string> = {
  urgent: "Urgent",
  high: "High",
  medium: "Medium",
  low: "Low",
};

export class KanbanBoardView extends ItemView {
  private readonly plugin: ObsidianMcpPlugin;
  private filter: KanbanFilterState = {
    spaceId: "",
    projectId: "",
    priority: "",
    search: "",
    showCancelled: false,
  };
  private density: BoardDensity = "comfortable";
  private activeQuickAddStatus: TaskStatus | null = null;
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

  private hasActiveFilters(): boolean {
    return Boolean(
      this.filter.spaceId ||
        this.filter.projectId ||
        this.filter.priority ||
        this.filter.search.trim(),
    );
  }

  private totalBoardTaskCount(): number {
    return this.tasks.filter(
      (t) => !t.deleted && (this.filter.showCancelled || t.status !== "cancelled"),
    ).length;
  }

  private formatTaskCountText(visibleCount: number): string {
    const total = this.totalBoardTaskCount();
    if (this.hasActiveFilters()) {
      return `${visibleCount} / ${total}`;
    }
    return `${visibleCount} ${visibleCount === 1 ? "task" : "tasks"}`;
  }

  private tickActiveTimers(): void {
    const now = Date.now();
    const els = this.contentEl.querySelectorAll<HTMLElement>("[data-timer-task-id]");
    els.forEach((el) => {
      const taskId = el.getAttribute("data-timer-task-id");
      if (!taskId) return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task) return;
      const textEl = el.querySelector<HTMLElement>(".omcp-timer-text") ?? el;
      textEl.textContent = formatDurationSecs(effectiveActiveSecs(task, now));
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

  private captureScrollState(boardEl?: HTMLElement | null): BoardScrollState {
    const board = boardEl ?? this.contentEl.querySelector<HTMLElement>(".omcp-board");
    const columnScrollTops = new Map<string, number>();
    if (!board) {
      return { boardScrollLeft: 0, columnScrollTops };
    }
    board.querySelectorAll<HTMLElement>(".omcp-col[data-status]").forEach((col) => {
      const status = col.getAttribute("data-status");
      const listEl = col.querySelector<HTMLElement>(".omcp-col-list");
      if (status && listEl) {
        columnScrollTops.set(status, listEl.scrollTop);
      }
    });
    return {
      boardScrollLeft: board.scrollLeft,
      columnScrollTops,
    };
  }

  private restoreScrollState(boardEl: HTMLElement, state: BoardScrollState): void {
    boardEl.scrollLeft = state.boardScrollLeft;
    for (const [status, scrollTop] of state.columnScrollTops) {
      const listEl = boardEl.querySelector<HTMLElement>(
        `.omcp-col[data-status="${status}"] .omcp-col-list`,
      );
      if (listEl) {
        listEl.scrollTop = scrollTop;
      }
    }
  }

  private render(): void {
    const root = this.contentEl;
    const savedScroll = this.captureScrollState();
    root.empty();
    root.addClass("omcp-root", "omcp-kanban-root");

    const projectLabels = buildProjectHierarchyLabels(this.spaces, this.projects);
    const spaceById = new Map<string, SpaceDto>(this.spaces.map((s) => [s.id, s]));

    // Row 1: Streamlined Header
    const header = root.createDiv({ cls: "omcp-kanban-header" });
    const headerLeft = header.createDiv({ cls: "omcp-kanban-header-left" });
    headerLeft.createSpan({ cls: "omcp-kanban-title", text: "Kanban" });

    const conn = this.plugin.getConnectionSummary();
    const cleanConnText = conn.pillText.replace(/^[\u{1F300}-\u{1FAFF}\uFE0F\s]+/u, "").trim();
    const connPill = headerLeft.createSpan({
      cls: conn.mode === "remote" ? "omcp-conn-pill omcp-conn-pill-remote" : "omcp-conn-pill omcp-conn-pill-local",
      attr: { title: conn.tooltip },
    });
    connPill.createSpan({ cls: "omcp-dot" });
    connPill.createSpan({ cls: "omcp-conn-pill-text", text: cleanConnText || conn.pillText });

    const visibleTasks = this.filteredTasks();
    const countBadge = headerLeft.createSpan({
      cls: "omcp-kanban-count",
      text: this.formatTaskCountText(visibleTasks.length),
    });

    const headerRight = header.createDiv({ cls: "omcp-kanban-header-right" });

    // Density segmented toggle
    const densitySeg = headerRight.createDiv({
      cls: "omcp-segmented",
      attr: { role: "group", "aria-label": "Board density" },
    });
    const comfortableBtn = densitySeg.createEl("button", {
      cls: this.density === "comfortable" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Comfortable",
      attr: { type: "button", title: "Comfortable card density" },
    });
    const compactBtn = densitySeg.createEl("button", {
      cls: this.density === "compact" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Compact",
      attr: { type: "button", title: "Compact card density" },
    });

    const addSpaceBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-subtle",
      text: "+ Space",
      attr: { type: "button" },
    });
    addSpaceBtn.addEventListener("click", () => this.openSpaceModal());

    const addProjBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-subtle",
      text: "+ Project",
      attr: { type: "button" },
    });
    addProjBtn.addEventListener("click", () => this.openProjectModal());

    const syncBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-icon",
      attr: {
        type: "button",
        title: "Sync Markdown projections",
        "aria-label": "Sync Markdown projections",
      },
    });
    setIcon(syncBtn, "refresh-cw");
    syncBtn.addEventListener("click", () => {
      void this.handleSync();
    });

    const refreshBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-icon",
      attr: {
        type: "button",
        title: "Refresh board",
        "aria-label": "Refresh board",
      },
    });
    setIcon(refreshBtn, "rotate-cw");
    refreshBtn.addEventListener("click", () => {
      void this.refresh();
    });

    const addTaskBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ Task",
      attr: { type: "button" },
    });
    addTaskBtn.addEventListener("click", () => this.openTaskModal());

    // Row 2: Compact Filter Bar
    const filterBar = root.createDiv({ cls: "omcp-kanban-filters" });

    const searchWrap = filterBar.createDiv({ cls: "omcp-search-wrap" });
    const searchIcon = searchWrap.createSpan({ cls: "omcp-search-icon" });
    setIcon(searchIcon, "search");
    const searchInput = searchWrap.createEl("input", {
      cls: "omcp-input omcp-search-field",
      attr: { type: "search", placeholder: "Filter tasks..." },
    });
    searchInput.value = this.filter.search;

    const spaceSel = filterBar.createEl("select", { cls: "omcp-select" });
    spaceSel.createEl("option", { value: "", text: "All Spaces" }).value = "";
    for (const sp of this.spaces) {
      spaceSel.createEl("option", { value: sp.id, text: sp.name }).value = sp.id;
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

    const projSel = filterBar.createEl("select", { cls: "omcp-select" });
    projSel.createEl("option", { value: "", text: "All Projects" }).value = "";
    for (const p of this.projects) {
      if (!this.filter.spaceId || p.space_id === this.filter.spaceId) {
        projSel.createEl("option", {
          value: p.id,
          text: projectLabels.get(p.id) ?? p.name,
        }).value = p.id;
      }
    }
    projSel.value = this.filter.projectId;
    projSel.addEventListener("change", () => {
      this.filter.projectId = projSel.value;
      this.render();
    });

    const prioSel = filterBar.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["", "All Priorities"],
      ["urgent", "Urgent"],
      ["high", "High"],
      ["medium", "Medium"],
      ["low", "Low"],
    ]) {
      prioSel.createEl("option", { value: val, text: label }).value = val;
    }
    prioSel.value = this.filter.priority;
    prioSel.addEventListener("change", () => {
      this.filter.priority = prioSel.value as "" | TaskPriority;
      this.render();
    });

    const cancelBtn = filterBar.createEl("button", {
      cls: this.filter.showCancelled ? "omcp-filter-pill is-active" : "omcp-filter-pill",
      text: "Cancelled",
      attr: { type: "button", title: "Toggle cancelled column" },
    });
    cancelBtn.addEventListener("click", () => {
      this.filter.showCancelled = !this.filter.showCancelled;
      this.render();
    });

    const clearBtn = filterBar.createEl("button", {
      cls: this.hasActiveFilters() ? "omcp-btn-clear" : "omcp-btn-clear is-hidden",
      text: "Clear",
      attr: { type: "button", title: "Clear active filters" },
    });
    clearBtn.addEventListener("click", () => {
      this.filter.spaceId = "";
      this.filter.projectId = "";
      this.filter.priority = "";
      this.filter.search = "";
      this.render();
    });

    if (this.errorMessage) {
      const errBanner = root.createDiv({ cls: "omcp-error-banner" });
      errBanner.createSpan({ text: `MCP Error: ${this.errorMessage}` });
      const retryBtn = errBanner.createEl("button", {
        cls: "omcp-btn",
        text: "Reconnect",
        attr: { type: "button" },
      });
      retryBtn.addEventListener("click", () => {
        void this.plugin.reconnectClient().then(() => this.refresh());
      });
    }

    const boardClasses = ["omcp-board"];
    if (this.filter.showCancelled) boardClasses.push("omcp-board-has-cancelled");
    if (this.density === "compact") boardClasses.push("omcp-board-compact");

    const boardEl = root.createDiv({ cls: boardClasses.join(" ") });

    const setDensity = (next: BoardDensity): void => {
      if (this.density === next) return;
      this.density = next;
      comfortableBtn.toggleClass("is-active", next === "comfortable");
      compactBtn.toggleClass("is-active", next === "compact");
      boardEl.toggleClass("omcp-board-compact", next === "compact");
    };
    comfortableBtn.addEventListener("click", () => setDensity("comfortable"));
    compactBtn.addEventListener("click", () => setDensity("compact"));

    searchInput.addEventListener("input", () => {
      this.filter.search = searchInput.value;
      countBadge.textContent = this.formatTaskCountText(this.filteredTasks().length);
      clearBtn.toggleClass("is-hidden", !this.hasActiveFilters());
      this.renderColumns(boardEl, spaceById, projectLabels);
    });

    this.renderColumns(boardEl, spaceById, projectLabels, savedScroll);
  }

  private renderColumns(
    boardEl: HTMLElement,
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
    preservedScroll?: BoardScrollState,
  ): void {
    const scrollState = preservedScroll ?? this.captureScrollState(boardEl);
    boardEl.empty();

    const visible = this.filteredTasks();
    const activeColumns = this.filter.showCancelled ? [...COLUMNS, CANCELLED_COLUMN] : COLUMNS;
    const nowMs = Date.now();

    for (const col of activeColumns) {
      const colTasks = sortKanbanTasks(
        visible.filter((t) => t.status === col.status),
        col.status,
      );
      const colEl = boardEl.createDiv({ cls: `omcp-col ${col.cls}` });
      colEl.setAttr("data-status", col.status);

      const colHeader = colEl.createDiv({ cls: "omcp-col-header" });
      const headerLeft = colHeader.createDiv({ cls: "omcp-col-header-left" });
      const colIcon = headerLeft.createSpan({ cls: "omcp-col-icon" });
      setIcon(colIcon, col.icon);
      headerLeft.createSpan({ cls: "omcp-col-title", text: col.label });
      headerLeft.createSpan({ cls: "omcp-col-count", text: String(colTasks.length) });

      if (col.status !== "cancelled") {
        const addBtn = colHeader.createEl("button", {
          cls: "omcp-col-add-btn",
          attr: {
            type: "button",
            title: `Add task to ${col.label}`,
            "aria-label": `Add task to ${col.label}`,
          },
        });
        setIcon(addBtn, "plus");
        addBtn.addEventListener("click", () => {
          this.openColumnQuickAdd(colEl, colHeader, col.status, true);
        });
      }

      if (this.activeQuickAddStatus === col.status) {
        this.openColumnQuickAdd(colEl, colHeader, col.status, false);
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

      if (col.status === "todo") {
        const footerEl = listEl.createDiv({ cls: "omcp-col-footer" });
        const footerBtn = footerEl.createEl("button", {
          cls: "omcp-col-footer-add",
          attr: { type: "button" },
        });
        const plusEl = footerBtn.createSpan({ cls: "omcp-col-footer-icon" });
        setIcon(plusEl, "plus");
        footerBtn.createSpan({ text: "Add task" });
        footerBtn.addEventListener("click", () => {
          listEl.scrollTop = 0;
          this.openColumnQuickAdd(colEl, colHeader, "todo", true);
        });
      }
    }

    this.restoreScrollState(boardEl, scrollState);
  }

  private openColumnQuickAdd(
    colEl: HTMLElement,
    colHeader: HTMLElement,
    status: TaskStatus,
    focusInput: boolean,
  ): void {
    this.activeQuickAddStatus = status;
    const existing = colEl.querySelector<HTMLElement>(".omcp-quick-add");
    if (existing) {
      const existingInput = existing.querySelector<HTMLInputElement>("input");
      if (existingInput && focusInput) {
        existingInput.focus();
      }
      return;
    }

    const quickRow = document.createElement("div");
    quickRow.className = "omcp-quick-add";
    colHeader.after(quickRow);

    const quickInput = quickRow.createEl("input", {
      cls: "omcp-input omcp-quick-add-input",
      attr: {
        type: "text",
        placeholder: "Task title (Enter to add, Esc to cancel)...",
      },
    });

    let submitting = false;
    quickInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        this.activeQuickAddStatus = null;
        quickRow.remove();
        return;
      }
      if (ev.key === "Enter" && quickInput.value.trim().length > 0 && !submitting) {
        ev.preventDefault();
        submitting = true;
        const title = quickInput.value.trim();
        quickInput.disabled = true;
        void this.handleQuickAdd(title, status, quickInput, () => {
          submitting = false;
        });
      }
    });

    quickInput.addEventListener("blur", () => {
      if (!submitting && quickInput.value.trim().length === 0) {
        if (this.activeQuickAddStatus === status) {
          this.activeQuickAddStatus = null;
        }
        quickRow.remove();
      }
    });

    if (focusInput) {
      quickInput.focus();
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

  private createQuickActionBtn(
    parent: HTMLElement,
    iconName: string,
    title: string,
    extraCls: string,
    onClick: () => void,
  ): HTMLButtonElement {
    const btn = parent.createEl("button", {
      cls: extraCls ? `omcp-icon-btn ${extraCls}` : "omcp-icon-btn",
      attr: { type: "button", title, "aria-label": title },
    });
    setIcon(btn, iconName);
    btn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      onClick();
    });
    return btn;
  }

  private renderCard(
    listEl: HTMLElement,
    task: TaskDto,
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
    nowMs: number,
  ): void {
    const statusCls =
      task.status === "done" || task.status === "cancelled"
        ? " omcp-card-done"
        : task.status === "in_progress"
          ? " omcp-card-active"
          : "";
    const card = listEl.createDiv({ cls: `omcp-card${statusCls}` });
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

    // Top row: priority badge + context breadcrumb + active/logged timer
    const topRow = card.createDiv({ cls: "omcp-card-top" });
    const topLeft = topRow.createDiv({ cls: "omcp-card-top-left" });

    const prioBadge = topLeft.createSpan({
      cls: `omcp-prio-badge omcp-prio-badge-${task.priority}`,
    });
    prioBadge.createSpan({ cls: "omcp-prio-dot" });
    prioBadge.createSpan({ cls: "omcp-prio-label", text: PRIORITY_LABELS[task.priority] });

    if (task.project_id && !this.filter.projectId) {
      const label = projectLabels.get(task.project_id) ?? task.project_id;
      topLeft.createSpan({
        cls: "omcp-card-context",
        text: label,
        attr: { title: label },
      });
    } else if (task.space_id && !this.filter.spaceId) {
      const sName = spaceById.get(task.space_id)?.name ?? task.space_id;
      topLeft.createSpan({
        cls: "omcp-card-context",
        text: sName,
        attr: { title: sName },
      });
    }

    const activeSecs = effectiveActiveSecs(task, nowMs);
    if (task.status === "in_progress" || activeSecs > 0) {
      const timerEl = topRow.createSpan({
        cls: task.status === "in_progress" ? "omcp-timer omcp-timer-live" : "omcp-timer",
      });
      if (task.status === "in_progress") {
        timerEl.setAttr("data-timer-task-id", task.id);
        timerEl.createSpan({ cls: "omcp-timer-dot" });
      } else {
        const clockIcon = timerEl.createSpan({ cls: "omcp-timer-icon" });
        setIcon(clockIcon, "clock");
      }
      timerEl.createSpan({ cls: "omcp-timer-text", text: formatDurationSecs(activeSecs) });
    }

    // Title
    card.createDiv({
      cls: "omcp-card-title",
      text: task.title,
      attr: { title: task.title },
    });

    // Optional description
    if (task.description && task.description.trim().length > 0) {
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

    // Footer metadata row
    const metaRow = card.createDiv({ cls: "omcp-card-meta" });

    const due = formatDueLabel(task.due_at_ms, nowMs);
    if (due) {
      const dueChip = metaRow.createSpan({
        cls: due.overdue ? "omcp-meta-chip omcp-meta-chip-danger" : "omcp-meta-chip omcp-meta-chip-warn",
      });
      const calIcon = dueChip.createSpan({ cls: "omcp-meta-icon" });
      setIcon(calIcon, "calendar");
      dueChip.createSpan({ cls: "omcp-meta-label", text: due.text });
    }

    if (task.note_ref) {
      const noteBtn = metaRow.createEl("button", {
        cls: "omcp-meta-chip omcp-meta-chip-link",
        attr: { type: "button", title: `Open ${task.note_ref}` },
      });
      const noteIcon = noteBtn.createSpan({ cls: "omcp-meta-icon" });
      setIcon(noteIcon, "file-text");
      noteBtn.createSpan({ cls: "omcp-meta-label", text: formatNoteRefLabel(task.note_ref) });
      noteBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        void this.app.workspace.openLinkText(task.note_ref!, "", false);
      });
    }

    const { visible: visibleTags, overflow: overflowTags } = partitionVisibleTags(task.tags, 3);
    for (const tag of visibleTags) {
      metaRow.createSpan({
        cls: "omcp-tag",
        text: `#${tag}`,
        attr: { title: `#${tag}` },
      });
    }
    if (overflowTags.length > 0) {
      metaRow.createSpan({
        cls: "omcp-tag omcp-tag-overflow",
        text: `+${overflowTags.length}`,
        attr: { title: overflowTags.map((t) => `#${t}`).join(", ") },
      });
    }

    if (metaRow.childElementCount === 0) {
      metaRow.remove();
    }

    // Hover-revealed floating quick actions
    const quickActions = card.createDiv({ cls: "omcp-card-quick-actions" });
    if (task.status === "done" || task.status === "cancelled") {
      this.createQuickActionBtn(quickActions, "rotate-ccw", "Reopen to Todo", "", () => {
        void this.handleTransition(task.id, "todo");
      });
    } else if (task.status === "in_progress") {
      this.createQuickActionBtn(quickActions, "pause", "Pause task", "", () => {
        void this.handleTransition(task.id, "todo");
      });
      this.createQuickActionBtn(
        quickActions,
        "check",
        "Mark done",
        "omcp-icon-btn-success",
        () => {
          void this.handleTransition(task.id, "done");
        },
      );
    } else {
      this.createQuickActionBtn(quickActions, "play", "Start task timer", "", () => {
        void this.handleTransition(task.id, "in_progress");
      });
      this.createQuickActionBtn(
        quickActions,
        "check",
        "Mark done",
        "omcp-icon-btn-success",
        () => {
          void this.handleTransition(task.id, "done");
        },
      );
    }

    if (task.status !== "cancelled") {
      this.createQuickActionBtn(quickActions, "clock", "Log +15m", "", () => {
        void this.handleLogTime(task.id, 900);
      });
    }

    this.createQuickActionBtn(quickActions, "pencil", "Edit task", "", () => {
      this.openTaskModal(task);
    });

    this.createQuickActionBtn(
      quickActions,
      "trash-2",
      "Delete task",
      "omcp-icon-btn-danger",
      () => {
        void this.handleDelete(task.id);
      },
    );
  }

  private async handleQuickAdd(
    title: string,
    status: TaskStatus,
    inputEl: HTMLInputElement,
    onDone?: () => void,
  ): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.createTask({
        title,
        status,
        priority: this.filter.priority || "medium",
        space: this.filter.spaceId || undefined,
        project: this.filter.projectId || undefined,
      });
      inputEl.value = "";
      this.activeQuickAddStatus = null;
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Quick add failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      inputEl.disabled = false;
      onDone?.();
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
