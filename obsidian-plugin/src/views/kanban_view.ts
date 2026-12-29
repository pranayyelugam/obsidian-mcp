import { ItemView, Notice, setIcon, type WorkspaceLeaf } from "obsidian";
import {
  buildProjectHierarchyLabels,
  collectTaskTagsWithCounts,
  computeTagTransition,
  effectiveActiveSecs,
  formatDurationSecs,
  formatDueLabel,
  formatNoteRefLabel,
  normalizeTag,
  normalizeTaskTags,
  parseQuickAddInput,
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
import {
  CreateOrEditTaskModal,
  CreateProjectModal,
  CreateSpaceModal,
  QuickTagTaskModal,
} from "../modals";

export const VIEW_TYPE_KANBAN = "obsidian-mcp-kanban";

type BoardDensity = "comfortable" | "compact";
type BoardGroupBy = "status" | "tag";

interface KanbanFilterState {
  spaceId: string;
  projectId: string;
  priority: "" | TaskPriority;
  search: string;
  showCancelled: boolean;
  tags: string[];
  tagMatch: "any" | "all";
  untaggedOnly: boolean;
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

const STATUS_LABELS: Record<TaskStatus, string> = {
  todo: "Todo",
  in_progress: "In Progress",
  blocked: "Blocked",
  done: "Done",
  cancelled: "Cancelled",
};

export class KanbanBoardView extends ItemView {
  private readonly plugin: ObsidianMcpPlugin;
  private filter: KanbanFilterState = {
    spaceId: "",
    projectId: "",
    priority: "",
    search: "",
    showCancelled: false,
    tags: [],
    tagMatch: "any",
    untaggedOnly: false,
  };
  private density: BoardDensity = "comfortable";
  private groupBy: BoardGroupBy = "status";
  private activeQuickAddKey: string | null = null;
  private spaces: SpaceDto[] = [];
  private projects: ProjectDto[] = [];
  private tasks: TaskDto[] = [];
  private taskIndex = new Map<
    string,
    { haystack: string; normalizedTags: string[]; normalizedTagSet: Set<string> }
  >();
  private activeTimerBindings: Array<{ task: TaskDto; textEl: HTMLElement }> = [];
  private searchDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  private draggedTaskId: string | null = null;
  private draggedSourceTag: string | null = null;
  private isLoading = false;
  private pendingRefresh = false;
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
    this.pendingRefresh = false;
    if (this.searchDebounceTimer !== null) {
      clearTimeout(this.searchDebounceTimer);
      this.searchDebounceTimer = null;
    }
    this.activeTimerBindings = [];
    this.contentEl.empty();
  }

  async refresh(): Promise<void> {
    if (this.isLoading) {
      this.pendingRefresh = true;
      return;
    }
    this.isLoading = true;
    this.pendingRefresh = false;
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
      this.rebuildTaskIndex();
      this.normalizeFilters();
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
      if (this.pendingRefresh) {
        this.pendingRefresh = false;
        void this.refresh();
      }
    }
  }

  private rebuildTaskIndex(): void {
    this.taskIndex.clear();
    for (const t of this.tasks) {
      const normalizedTags = normalizeTaskTags(t.tags);
      const haystack = `${t.title} ${t.description ?? ""} ${t.note_ref ?? ""} ${t.tags.join(" ")}`.toLowerCase();
      this.taskIndex.set(t.id, {
        haystack,
        normalizedTags,
        normalizedTagSet: new Set(normalizedTags),
      });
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
    this.filter.tags = normalizeTaskTags(this.filter.tags);
    this.pruneStaleTagFilters();
  }

  private pruneStaleTagFilters(): void {
    const scopedTasks = this.projectScopedTasksForTags();
    if (this.filter.tags.length > 0) {
      const validTags = new Set(collectTaskTagsWithCounts(scopedTasks).map((item) => item.tag));
      this.filter.tags = this.filter.tags.filter((tag) => validTags.has(tag));
      if (this.filter.tags.length < 2) {
        this.filter.tagMatch = "any";
      }
    }
    if (this.filter.untaggedOnly) {
      const hasUntagged = scopedTasks.some(
        (t) =>
          (this.taskIndex.get(t.id)?.normalizedTags.length ?? normalizeTaskTags(t.tags).length) ===
          0,
      );
      if (!hasUntagged) {
        this.filter.untaggedOnly = false;
      }
    }
  }

  private hasActiveFilters(): boolean {
    return Boolean(
      this.filter.spaceId ||
        this.filter.projectId ||
        this.filter.priority ||
        this.filter.search.trim() ||
        this.filter.tags.length > 0 ||
        this.filter.untaggedOnly,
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

  private scopedTagNames(spaceId?: string, projectId?: string): string[] {
    const scoped = this.tasks.filter((t) => {
      if (t.deleted) return false;
      if (projectId) return t.project_id === projectId;
      if (spaceId) return t.space_id === spaceId;
      return true;
    });
    return collectTaskTagsWithCounts(scoped).map((item) => item.tag);
  }

  private toggleTagFilter(rawTag: string): void {
    const tag = normalizeTag(rawTag);
    if (!tag) return;
    this.filter.untaggedOnly = false;
    if (this.filter.tags.includes(tag)) {
      this.filter.tags = this.filter.tags.filter((t) => t !== tag);
    } else {
      this.filter.tags = [...this.filter.tags, tag];
    }
    this.render();
  }

  private tickActiveTimers(): void {
    if (this.activeTimerBindings.length === 0) {
      return;
    }
    const now = Date.now();
    for (const { task, textEl } of this.activeTimerBindings) {
      textEl.textContent = formatDurationSecs(effectiveActiveSecs(task, now));
    }
  }

  private projectScopedTasksForTags(): TaskDto[] {
    return this.tasks.filter((t) => {
      if (t.deleted) return false;
      if (!this.filter.showCancelled && t.status === "cancelled") return false;
      if (this.filter.spaceId && t.space_id !== this.filter.spaceId) return false;
      if (this.filter.projectId && t.project_id !== this.filter.projectId) return false;
      if (this.filter.priority && t.priority !== this.filter.priority) return false;
      return true;
    });
  }

  private filteredTasks(): TaskDto[] {
    const q = this.filter.search.trim().toLowerCase();
    const selectedTags = this.filter.tags;
    const hasTagFilter = !this.filter.untaggedOnly && selectedTags.length > 0;
    const matchAll = this.filter.tagMatch === "all";

    return this.tasks.filter((t) => {
      if (t.deleted) return false;
      if (!this.filter.showCancelled && t.status === "cancelled") return false;
      if (this.filter.spaceId && t.space_id !== this.filter.spaceId) return false;
      if (this.filter.projectId && t.project_id !== this.filter.projectId) return false;
      if (this.filter.priority && t.priority !== this.filter.priority) return false;

      const indexed = this.taskIndex.get(t.id);
      if (q) {
        const hay = indexed
          ? indexed.haystack
          : `${t.title} ${t.description ?? ""} ${t.note_ref ?? ""} ${t.tags.join(" ")}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }

      if (this.filter.untaggedOnly) {
        const tagCount = indexed ? indexed.normalizedTags.length : normalizeTaskTags(t.tags).length;
        if (tagCount !== 0) return false;
      } else if (hasTagFilter) {
        const tagSet = indexed ? indexed.normalizedTagSet : new Set(normalizeTaskTags(t.tags));
        if (matchAll) {
          for (const tag of selectedTags) {
            if (!tagSet.has(tag)) return false;
          }
        } else {
          let anyMatch = false;
          for (const tag of selectedTags) {
            if (tagSet.has(tag)) {
              anyMatch = true;
              break;
            }
          }
          if (!anyMatch) return false;
        }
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
    board.querySelectorAll<HTMLElement>(".omcp-col[data-col-key]").forEach((col) => {
      const colKey = col.getAttribute("data-col-key");
      const listEl = col.querySelector<HTMLElement>(".omcp-col-list");
      if (colKey && listEl) {
        columnScrollTops.set(colKey, listEl.scrollTop);
      }
    });
    return {
      boardScrollLeft: board.scrollLeft,
      columnScrollTops,
    };
  }

  private restoreScrollState(boardEl: HTMLElement, state: BoardScrollState): void {
    boardEl.scrollLeft = state.boardScrollLeft;
    if (state.columnScrollTops.size === 0) return;
    const colByKey = new Map<string, HTMLElement>();
    boardEl.querySelectorAll<HTMLElement>(".omcp-col[data-col-key]").forEach((col) => {
      const colKey = col.getAttribute("data-col-key");
      if (colKey) {
        colByKey.set(colKey, col);
      }
    });
    for (const [colKey, scrollTop] of state.columnScrollTops) {
      const col = colByKey.get(colKey);
      if (!col) continue;
      const listEl = col.querySelector<HTMLElement>(".omcp-col-list");
      if (listEl) {
        listEl.scrollTop = scrollTop;
      }
    }
  }

  private render(): void {
    if (this.searchDebounceTimer !== null) {
      clearTimeout(this.searchDebounceTimer);
      this.searchDebounceTimer = null;
    }
    this.activeTimerBindings = [];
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

    // Group-by segmented toggle
    const groupSeg = headerRight.createDiv({
      cls: "omcp-segmented",
      attr: {
        role: "group",
        "aria-label": "Group columns",
        title: "Group columns by status or tag",
      },
    });
    const statusGroupBtn = groupSeg.createEl("button", {
      cls: this.groupBy === "status" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Status",
      attr: { type: "button", title: "Group columns by status or tag" },
    });
    const tagGroupBtn = groupSeg.createEl("button", {
      cls: this.groupBy === "tag" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Tags",
      attr: { type: "button", title: "Group columns by status or tag" },
    });
    statusGroupBtn.addEventListener("click", () => {
      if (this.groupBy === "status") return;
      this.groupBy = "status";
      this.activeQuickAddKey = null;
      this.render();
    });
    tagGroupBtn.addEventListener("click", () => {
      if (this.groupBy === "tag") return;
      this.groupBy = "tag";
      this.activeQuickAddKey = null;
      this.render();
    });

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
      this.pruneStaleTagFilters();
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
      this.pruneStaleTagFilters();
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
      this.pruneStaleTagFilters();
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
      this.filter.tags = [];
      this.filter.tagMatch = "any";
      this.filter.untaggedOnly = false;
      this.render();
    });

    this.renderTagBar(root);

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
      if (this.searchDebounceTimer !== null) {
        clearTimeout(this.searchDebounceTimer);
      }
      this.searchDebounceTimer = setTimeout(() => {
        this.searchDebounceTimer = null;
        const visible = this.filteredTasks();
        countBadge.textContent = this.formatTaskCountText(visible.length);
        clearBtn.toggleClass("is-hidden", !this.hasActiveFilters());
        this.renderColumns(boardEl, spaceById, projectLabels, visible);
      }, 120);
    });

    this.renderColumns(boardEl, spaceById, projectLabels, visibleTasks, savedScroll);
  }

  private renderTagBar(root: HTMLElement): void {
    const hasProjectFilter = Boolean(this.filter.projectId);
    const hasActiveTagFilter = this.filter.tags.length > 0 || this.filter.untaggedOnly;
    if (!hasProjectFilter && !hasActiveTagFilter) {
      return;
    }

    const scopedTasks = this.projectScopedTasksForTags();
    const tagCounts = collectTaskTagsWithCounts(scopedTasks);
    const untaggedCount = scopedTasks.filter(
      (t) =>
        (this.taskIndex.get(t.id)?.normalizedTags.length ?? normalizeTaskTags(t.tags).length) === 0,
    ).length;

    const countByTag = new Map(tagCounts.map((item) => [item.tag, item.count]));
    const displayTags: Array<{ tag: string; count: number }> = hasProjectFilter
      ? [...tagCounts]
      : this.filter.tags
          .filter((tag) => countByTag.has(tag))
          .map((tag) => ({ tag, count: countByTag.get(tag) ?? 0 }));

    const shouldShow =
      displayTags.length > 0 || (hasProjectFilter && untaggedCount > 0) || this.filter.untaggedOnly;
    if (!shouldShow) {
      return;
    }

    const tagBar = root.createDiv({ cls: "omcp-kanban-tagbar" });
    const tagLabel = tagBar.createSpan({
      cls: "omcp-tagbar-label",
      attr: { title: "Filter by tag" },
    });
    setIcon(tagLabel, "tag");

    if (this.filter.tags.length >= 2 && !this.filter.untaggedOnly) {
      const matchSeg = tagBar.createDiv({
        cls: "omcp-segmented omcp-tag-match-seg",
        attr: { role: "group", "aria-label": "Tag filter match mode" },
      });
      const anyBtn = matchSeg.createEl("button", {
        cls: this.filter.tagMatch === "any" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
        text: "Any",
        attr: { type: "button", title: "Match any selected tag (OR)" },
      });
      const allBtn = matchSeg.createEl("button", {
        cls: this.filter.tagMatch === "all" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
        text: "All",
        attr: { type: "button", title: "Match all selected tags (AND)" },
      });
      anyBtn.addEventListener("click", () => {
        if (this.filter.tagMatch === "any") return;
        this.filter.tagMatch = "any";
        this.render();
      });
      allBtn.addEventListener("click", () => {
        if (this.filter.tagMatch === "all") return;
        this.filter.tagMatch = "all";
        this.render();
      });
    }

    for (const { tag, count } of displayTags) {
      const active = !this.filter.untaggedOnly && this.filter.tags.includes(tag);
      const pill = tagBar.createEl("button", {
        cls: active ? "omcp-tag-filter-pill is-active" : "omcp-tag-filter-pill",
        attr: {
          type: "button",
          title: active ? `Remove #${tag} filter` : `Filter by #${tag}`,
          "aria-pressed": String(active),
        },
      });
      pill.createSpan({ text: `#${tag}` });
      pill.createSpan({ cls: "omcp-tag-filter-count", text: String(count) });
      pill.addEventListener("click", () => {
        this.toggleTagFilter(tag);
      });
    }

    if ((hasProjectFilter && untaggedCount > 0) || this.filter.untaggedOnly) {
      const untaggedPill = tagBar.createEl("button", {
        cls: this.filter.untaggedOnly
          ? "omcp-tag-filter-pill omcp-tag-filter-untagged is-active"
          : "omcp-tag-filter-pill omcp-tag-filter-untagged",
        attr: {
          type: "button",
          title: "Filter tasks with no tags",
          "aria-pressed": String(this.filter.untaggedOnly),
        },
      });
      untaggedPill.createSpan({ text: "Untagged" });
      untaggedPill.createSpan({ cls: "omcp-tag-filter-count", text: String(untaggedCount) });
      untaggedPill.addEventListener("click", () => {
        this.filter.untaggedOnly = !this.filter.untaggedOnly;
        if (this.filter.untaggedOnly) {
          this.filter.tags = [];
        }
        this.render();
      });
    }
  }

  private renderColumns(
    boardEl: HTMLElement,
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
    visible: TaskDto[],
    preservedScroll?: BoardScrollState,
  ): void {
    const scrollState = preservedScroll ?? this.captureScrollState(boardEl);
    this.activeTimerBindings = [];
    boardEl.empty();

    const nowMs = Date.now();

    if (this.groupBy === "tag") {
      this.renderTagColumns(boardEl, visible, spaceById, projectLabels, nowMs);
    } else {
      this.renderStatusColumns(boardEl, visible, spaceById, projectLabels, nowMs);
    }

    this.restoreScrollState(boardEl, scrollState);
  }

  private renderStatusColumns(
    boardEl: HTMLElement,
    visible: TaskDto[],
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
    nowMs: number,
  ): void {
    const activeColumns = this.filter.showCancelled ? [...COLUMNS, CANCELLED_COLUMN] : COLUMNS;

    for (const col of activeColumns) {
      const colKey = `status:${col.status}`;
      const colTasks = sortKanbanTasks(
        visible.filter((t) => t.status === col.status),
        col.status,
      );
      const colEl = boardEl.createDiv({ cls: `omcp-col ${col.cls}` });
      colEl.setAttr("data-col-key", colKey);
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
          this.openColumnQuickAdd(colEl, colHeader, colKey, col.status, null, true);
        });
      }

      if (this.activeQuickAddKey === colKey) {
        this.openColumnQuickAdd(colEl, colHeader, colKey, col.status, null, false);
      }

      const listEl = colEl.createDiv({ cls: "omcp-col-list" });
      this.wireStatusDropZone(colEl, col.status);

      if (colTasks.length === 0) {
        listEl.createDiv({ cls: "omcp-empty-col", text: "Drop tasks here" });
      } else {
        for (const task of colTasks) {
          this.renderCard(listEl, task, spaceById, projectLabels, nowMs, null);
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
          this.openColumnQuickAdd(colEl, colHeader, colKey, "todo", null, true);
        });
      }
    }
  }

  private renderTagColumns(
    boardEl: HTMLElement,
    visible: TaskDto[],
    spaceById: Map<string, SpaceDto>,
    projectLabels: Map<string, string>,
    nowMs: number,
  ): void {
    const sortTagGroup = (tasks: TaskDto[]): TaskDto[] => {
      const active: TaskDto[] = [];
      const completed: TaskDto[] = [];
      for (const t of tasks) {
        if (t.status === "done" || t.status === "cancelled") {
          completed.push(t);
        } else {
          active.push(t);
        }
      }
      return [...sortKanbanTasks(active, "todo"), ...sortKanbanTasks(completed, "done")];
    };

    const tasksByTag = new Map<string, TaskDto[]>();
    const untaggedTasks: TaskDto[] = [];
    for (const t of visible) {
      const tags = this.taskIndex.get(t.id)?.normalizedTags ?? normalizeTaskTags(t.tags);
      if (tags.length === 0) {
        untaggedTasks.push(t);
      } else {
        for (const tag of tags) {
          let bucket = tasksByTag.get(tag);
          if (!bucket) {
            bucket = [];
            tasksByTag.set(tag, bucket);
          }
          bucket.push(t);
        }
      }
    }

    let tagNames: string[];
    if (this.filter.untaggedOnly) {
      tagNames = [];
    } else if (this.filter.tags.length > 0) {
      tagNames = [...this.filter.tags].sort((a, b) => {
        const diff = (tasksByTag.get(b)?.length ?? 0) - (tasksByTag.get(a)?.length ?? 0);
        return diff !== 0 ? diff : a.localeCompare(b);
      });
    } else {
      tagNames = Array.from(tasksByTag.keys()).sort((a, b) => {
        const diff = (tasksByTag.get(b)?.length ?? 0) - (tasksByTag.get(a)?.length ?? 0);
        return diff !== 0 ? diff : a.localeCompare(b);
      });
    }

    const includeUntagged =
      this.filter.untaggedOnly ||
      (this.filter.tags.length === 0 && (untaggedTasks.length > 0 || tagNames.length === 0));

    interface TagColumnSpec {
      key: string;
      tag: string | null;
      label: string;
      icon: string;
      cls: string;
      tasks: TaskDto[];
    }

    const tagColumns: TagColumnSpec[] = tagNames.map((tag) => ({
      key: `tag:${tag}`,
      tag,
      label: `#${tag}`,
      icon: "tag",
      cls: "omcp-col-tag",
      tasks: sortTagGroup(tasksByTag.get(tag) ?? []),
    }));

    if (includeUntagged) {
      tagColumns.push({
        key: "tag:__untagged__",
        tag: null,
        label: "Untagged",
        icon: "inbox",
        cls: "omcp-col-untagged",
        tasks: sortTagGroup(untaggedTasks),
      });
    }

    for (const col of tagColumns) {
      const colEl = boardEl.createDiv({ cls: `omcp-col ${col.cls}` });
      colEl.setAttr("data-col-key", col.key);

      const colHeader = colEl.createDiv({ cls: "omcp-col-header" });
      const headerLeft = colHeader.createDiv({ cls: "omcp-col-header-left" });
      const colIcon = headerLeft.createSpan({ cls: "omcp-col-icon" });
      setIcon(colIcon, col.icon);
      headerLeft.createSpan({ cls: "omcp-col-title", text: col.label });
      headerLeft.createSpan({ cls: "omcp-col-count", text: String(col.tasks.length) });

      const addBtn = colHeader.createEl("button", {
        cls: "omcp-col-add-btn",
        attr: {
          type: "button",
          title: col.tag ? `Add task with #${col.tag}` : "Add untagged task",
          "aria-label": col.tag ? `Add task with #${col.tag}` : "Add untagged task",
        },
      });
      setIcon(addBtn, "plus");
      addBtn.addEventListener("click", () => {
        this.openColumnQuickAdd(colEl, colHeader, col.key, "todo", col.tag, true);
      });

      if (this.activeQuickAddKey === col.key) {
        this.openColumnQuickAdd(colEl, colHeader, col.key, "todo", col.tag, false);
      }

      const listEl = colEl.createDiv({ cls: "omcp-col-list" });
      this.wireTagDropZone(colEl, col.tag);

      if (col.tasks.length === 0) {
        listEl.createDiv({ cls: "omcp-empty-col", text: "Drop tasks here" });
      } else {
        for (const task of col.tasks) {
          this.renderCard(listEl, task, spaceById, projectLabels, nowMs, col.tag);
        }
      }
    }
  }

  private openColumnQuickAdd(
    colEl: HTMLElement,
    colHeader: HTMLElement,
    colKey: string,
    status: TaskStatus,
    columnTag: string | null,
    focusInput: boolean,
  ): void {
    this.activeQuickAddKey = colKey;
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
        placeholder: "Task title (optional #tags, Enter to add)...",
      },
    });

    let submitting = false;
    quickInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        this.activeQuickAddKey = null;
        quickRow.remove();
        return;
      }
      if (ev.key === "Enter" && quickInput.value.trim().length > 0 && !submitting) {
        ev.preventDefault();
        submitting = true;
        const rawInput = quickInput.value.trim();
        quickInput.disabled = true;
        void this.handleQuickAdd(rawInput, status, columnTag, quickInput, () => {
          submitting = false;
        });
      }
    });

    quickInput.addEventListener("blur", () => {
      if (!submitting && quickInput.value.trim().length === 0) {
        if (this.activeQuickAddKey === colKey) {
          this.activeQuickAddKey = null;
        }
        quickRow.remove();
      }
    });

    if (focusInput) {
      quickInput.focus();
    }
  }

  private wireStatusDropZone(colEl: HTMLElement, targetStatus: TaskStatus): void {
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
      this.draggedSourceTag = null;
      if (!taskId) return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task || task.status === targetStatus) return;
      void this.handleTransition(taskId, targetStatus);
    });
  }

  private wireTagDropZone(colEl: HTMLElement, targetTag: string | null): void {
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
      const sourceTag = this.draggedSourceTag;
      this.draggedTaskId = null;
      this.draggedSourceTag = null;
      if (!taskId) return;
      if (sourceTag === targetTag) return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task) return;
      const currentNormalized = normalizeTaskTags(task.tags);
      const nextTags = computeTagTransition(currentNormalized, sourceTag, targetTag);
      if (
        nextTags.length === currentNormalized.length &&
        nextTags.every((t, i) => t === currentNormalized[i])
      ) {
        return;
      }
      void this.handleUpdateTags(taskId, nextTags);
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
    sourceTag: string | null,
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
      this.draggedSourceTag = sourceTag;
      card.addClass("omcp-card-dragging");
      if (ev.dataTransfer) {
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", task.id);
      }
    });
    card.addEventListener("dragend", () => {
      this.draggedTaskId = null;
      this.draggedSourceTag = null;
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
      const textEl = timerEl.createSpan({
        cls: "omcp-timer-text",
        text: formatDurationSecs(activeSecs),
      });
      if (task.status === "in_progress") {
        this.activeTimerBindings.push({ task, textEl });
      }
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

    if (this.groupBy === "tag") {
      const statusChip = metaRow.createSpan({
        cls: `omcp-card-status-chip omcp-card-status-${task.status}`,
        attr: { title: `Status: ${STATUS_LABELS[task.status]}` },
      });
      statusChip.createSpan({ cls: "omcp-card-status-dot" });
      statusChip.createSpan({ text: STATUS_LABELS[task.status] });
    }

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

    const taskTags = this.taskIndex.get(task.id)?.normalizedTags ?? normalizeTaskTags(task.tags);
    const { visible: visibleTags, overflow: overflowTags } = partitionVisibleTags(taskTags, 3);
    for (const tag of visibleTags) {
      const isTagActive = !this.filter.untaggedOnly && this.filter.tags.includes(tag);
      const tagBtn = metaRow.createEl("button", {
        cls: isTagActive ? "omcp-tag omcp-tag-clickable is-active" : "omcp-tag omcp-tag-clickable",
        text: `#${tag}`,
        attr: {
          type: "button",
          title: isTagActive ? `Remove #${tag} filter` : `Filter by #${tag}`,
        },
      });
      tagBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        this.toggleTagFilter(tag);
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

    this.createQuickActionBtn(quickActions, "tag", "Manage tags", "", () => {
      this.openQuickTagModal(task);
    });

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
    rawInput: string,
    status: TaskStatus,
    columnTag: string | null,
    inputEl: HTMLInputElement,
    onDone?: () => void,
  ): Promise<void> {
    try {
      const parsed = parseQuickAddInput(rawInput);
      if (!parsed.title) {
        return;
      }
      const tags = normalizeTaskTags([
        ...parsed.tags,
        ...this.filter.tags,
        ...(columnTag ? [columnTag] : []),
      ]);
      const client = await this.plugin.ensureClient();
      await client.createTask({
        title: parsed.title,
        status,
        priority: this.filter.priority || "medium",
        space: this.filter.spaceId || undefined,
        project: this.filter.projectId || undefined,
        tags: tags.length > 0 ? tags : undefined,
      });
      inputEl.value = "";
      this.activeQuickAddKey = null;
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Quick add failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      inputEl.disabled = false;
      onDone?.();
    }
  }

  private async handleUpdateTags(taskId: string, tags: string[]): Promise<void> {
    try {
      const client = await this.plugin.ensureClient();
      await client.updateTask({ task_id: taskId, tags });
      await this.plugin.refreshAllViews();
    } catch (err) {
      new Notice(`Tag update failed: ${err instanceof Error ? err.message : String(err)}`);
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
        defaultTags: !existing && !this.filter.untaggedOnly ? this.filter.tags : undefined,
        availableTags: this.scopedTagNames(
          existing?.space_id ?? (this.filter.spaceId || undefined),
          existing?.project_id ?? (this.filter.projectId || undefined),
        ),
        onSaved: () => this.plugin.refreshAllViews(),
      }).open();
    });
  }

  private openQuickTagModal(task: TaskDto): void {
    void this.plugin.ensureClient().then((client) => {
      new QuickTagTaskModal(this.app, {
        client,
        task,
        availableTags: this.scopedTagNames(
          task.space_id ?? (this.filter.spaceId || undefined),
          task.project_id ?? (this.filter.projectId || undefined),
        ),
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
