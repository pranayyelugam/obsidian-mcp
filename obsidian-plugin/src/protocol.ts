import {
  buildServerProofMessage,
  computeKeyId,
  extractHostWithoutPort,
  generateClientNonceHex,
  hexToBytes,
  verifyEd25519,
} from "./crypto";
import {
  resolveBinaryCandidates,
  type ProjectDto,
  type SpaceDto,
  type TaskDto,
  type TaskPriority,
  type TaskStatus,
} from "./helpers";

export type ClientConnectionState = "disconnected" | "connecting" | "connected" | "error";

export type ScratchpadKind =
  | "design_note"
  | "investigation"
  | "bug_trace"
  | "benchmark"
  | "decision"
  | "snippet";

export type ReminderTrigger =
  | { trigger_type: "at"; fire_at_ms: number }
  | { trigger_type: "on_note_read"; note_path: string }
  | { trigger_type: "on_project_open"; project_id: string }
  | { trigger_type: "on_task_due"; task_id: string; lead_mins: number };

export type ReminderTriggerType = "at" | "on_note_read" | "on_project_open" | "on_task_due";
export type ReminderRecurrence = "none" | "daily" | "weekly" | "every_hours";

export interface ReminderDto {
  id: string;
  message: string;
  trigger: ReminderTrigger;
  status: "pending" | "snoozed" | "fired" | "dismissed";
  recurrence: ReminderRecurrence;
  every_hours?: number;
  next_fire_at_ms?: number;
  last_fired_at_ms?: number;
  snooze_until_ms?: number;
  space_id?: string;
  project_id?: string;
  note_ref?: string;
  task_id?: string;
  created_at_ms: number;
  updated_at_ms: number;
  deleted: boolean;
}

export interface ScratchpadSummaryDto {
  id: string;
  space_id: string;
  project_id: string;
  title: string;
  kind: ScratchpadKind;
  tags: string[];
  note_refs: string[];
  pin: boolean;
  superseded_by?: string;
  promoted_to_note?: string;
  archived: boolean;
  created_at_ms: number;
  updated_at_ms: number;
  valid_from_ms?: number;
  valid_until_ms?: number;
  byte_len: number;
  token_estimate: number;
  score?: number;
}

export interface ScratchpadFullDto {
  meta: ScratchpadSummaryDto;
  body: string;
  metadata: Record<string, string>;
}

export interface StoreStatsDto {
  spaces_count: number;
  projects_count: number;
  scratchpads_count: number;
  active_scratchpads_count: number;
  tasks_count: number;
  open_tasks_count: number;
  reminders_count: number;
  pending_reminders_count: number;
  dead_bytes: number;
  live_blob_bytes: number;
  merkle_hex: string;
}

export interface ProjectSubprojectDto {
  id: string;
  slug: string;
  name: string;
  status: "active" | "paused" | "archived";
  open_tasks_count: number;
}

export interface ProjectBriefDto {
  space: SpaceDto;
  project: ProjectDto;
  sub_projects: ProjectSubprojectDto[];
  active_tasks: TaskDto[];
  pinned_scratchpads: ScratchpadSummaryDto[];
  recent_scratchpads: ScratchpadSummaryDto[];
  triggered_reminders: ReminderDto[];
  total_scratchpad_tokens: number;
  total_active_secs: number;
}

export interface DailyBriefingDto {
  in_progress_tasks: TaskDto[];
  urgent_or_due_tasks: TaskDto[];
  due_reminders: ReminderDto[];
  recent_scratchpads: ScratchpadSummaryDto[];
}

export interface VaultStatsDto {
  vault_name: string;
  vault_hash: string;
  note_count: number;
  excalidraw_count: number;
  canvas_count: number;
  base_count: number;
  image_count: number;
  chunk_count: number;
  term_count: number;
  tag_count: number;
  semantic_enabled: boolean;
  model_id: string;
  vector_count: number;
}

export interface TreeEntryDto {
  name: string;
  rel_path: string;
  is_dir: boolean;
  depth: number;
  size: number;
  mtime_ms: number;
}

export interface FileChunkDiffDto {
  rel_path: string;
  changed_chunks: number;
  total_chunks: number;
}

export interface MerkleDiffReportDto {
  since_hash: string;
  current_hash: string;
  added_files: string[];
  modified_files: FileChunkDiffDto[];
  deleted_files: string[];
  unchanged_files: number;
}

export interface VaultOverviewOutput {
  mode: string;
  vault_name?: string;
  vault_hash?: string;
  tree?: TreeEntryDto[];
  total_entries?: number;
  next_cursor?: string;
  stats?: VaultStatsDto;
  changes?: MerkleDiffReportDto;
}

export interface ResourceContentDto {
  uri: string;
  mimeType?: string;
  text?: string;
  blob?: string;
}

export interface ReadResourceResultDto {
  contents: ResourceContentDto[];
}

export interface SearchHitDto {
  rel_path: string;
  doc_kind: string;
  title: string;
  score: number;
  confidence: "high" | "medium" | "low";
  signals: {
    bm25_rank?: number;
    bm25_score?: number;
    semantic_rank?: number;
    semantic_cosine?: number;
    graph_rank?: number;
  };
  heading_path: string;
  snippet: string;
  tags: string[];
  matched_lines: number[];
}

export interface SearchVaultOutput {
  hits: SearchHitDto[];
  total_candidates: number;
  next_cursor?: string;
  pruned_by_bloom: number;
  used_semantic: boolean;
  vault_hash: string;
}

export interface HubEntryDto {
  rel_path: string;
  in_degree: number;
  out_degree: number;
  total_degree: number;
}

export interface NeighborNodeDto {
  rel_path: string;
  hop: number;
  in_degree: number;
  out_degree: number;
}

export interface NeighborEdgeDto {
  from: string;
  to: string;
  source: string;
}

export interface GraphNeighborhoodDto {
  center: string;
  nodes: NeighborNodeDto[];
  edges: NeighborEdgeDto[];
}

export interface UnresolvedLinkDto {
  source_path: string;
  target: string;
  line: number;
  source: string;
  suggestions?: Array<{ rel_path: string; reason: string; score: number }>;
}

export interface QueryGraphOutput {
  query: "backlinks" | "outlinks" | "neighborhood" | "orphans" | "hubs" | "unresolved" | "shortest_path";
  vault_hash: string;
  total_count?: number;
  hubs?: HubEntryDto[];
  neighborhood?: GraphNeighborhoodDto;
  orphans?: string[];
  unresolved?: UnresolvedLinkDto[];
  next_cursor?: string;
}

export interface WorkspaceQueryOutput {
  action: string;
  vault_hash: string;
  spaces?: SpaceDto[];
  projects?: ProjectDto[];
  brief?: ProjectBriefDto;
  scratchpads?: ScratchpadSummaryDto[];
  scratchpad?: ScratchpadFullDto;
  stats?: StoreStatsDto;
}

export type TagMatchMode = "any" | "all";

export interface TaskTagSummaryDto {
  tag: string;
  total_count: number;
  open_count: number;
}

export interface TasksAndRemindersOutput {
  action: string;
  vault_hash: string;
  tasks?: TaskDto[];
  task?: TaskDto;
  active_task?: TaskDto;
  tags?: TaskTagSummaryDto[];
  untagged_count?: number;
  reminders?: ReminderDto[];
  daily_briefing?: DailyBriefingDto;
}

export interface ProjectionSyncDto {
  reconciled_tasks: number;
  files_written: number;
  files: string[];
}

export interface ManageWorkspaceOutput {
  action: string;
  vault_hash: string;
  space?: SpaceDto;
  project?: ProjectDto;
  scratchpad?: ScratchpadSummaryDto;
  promoted_note_path?: string;
  stats?: StoreStatsDto;
  projection_sync?: ProjectionSyncDto;
  preserved_old_folders?: string[];
}

export interface ManageTasksOutput {
  action: string;
  vault_hash: string;
  task?: TaskDto;
  tasks?: TaskDto[];
  affected_count?: number;
  deleted_task_id?: string;
}

export interface ManageRemindersOutput {
  action: string;
  vault_hash: string;
  reminder?: ReminderDto;
  deleted_reminder_id?: string;
}

export interface EditNoteOutput {
  rel_path: string;
  mode: string;
  content_hash: string;
  vault_hash: string;
  size: number;
  replacements?: number;
}

export interface McpNotificationEvent {
  method: string;
  params: Record<string, unknown>;
}

const SUBSCRIBED_URIS = [
  "obsidian://reminders/due",
  "obsidian://stats",
  "ui://obsidian-mcp/board",
  "ui://obsidian-mcp/dashboard",
];

function stripUndefined(obj: Record<string, unknown>): Record<string, unknown> {
  const clean: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined) {
      clean[k] = v;
    }
  }
  return clean;
}

function extractToolResult<T>(name: string, res: Record<string, unknown>): T {
  if (res && res.isError === true) {
    const content = Array.isArray(res.content) ? res.content : [];
    const firstText = content.find(
      (c): c is { text: string } =>
        Boolean(c) && typeof c === "object" && typeof (c as { text?: unknown }).text === "string",
    );
    throw new Error(firstText?.text || `Tool '${name}' failed`);
  }

  if (res && res.structuredContent !== undefined) {
    return res.structuredContent as T;
  }

  if (res && Array.isArray(res.content)) {
    const firstText = res.content.find(
      (c): c is { text: string } =>
        Boolean(c) && typeof c === "object" && typeof (c as { text?: unknown }).text === "string",
    );
    if (firstText) {
      try {
        return JSON.parse(firstText.text) as T;
      } catch {
        return firstText.text as unknown as T;
      }
    }
  }

  return res as unknown as T;
}

/** Shared MCP client surface across local stdio (desktop) and remote Streamable HTTP (desktop + mobile). */
export abstract class BaseMcpClient {
  protected state: ClientConnectionState = "disconnected";
  protected lastError: string | null = null;
  protected intentionalStop = false;
  private readonly notificationHandlers = new Set<(ev: McpNotificationEvent) => void>();
  private readonly stateHandlers = new Set<(state: ClientConnectionState, err?: string | null) => void>();

  getState(): ClientConnectionState {
    return this.state;
  }

  getLastError(): string | null {
    return this.lastError;
  }

  isIntentionalStop(): boolean {
    return this.intentionalStop;
  }

  getVerifiedServerKeyId(): string | null {
    return null;
  }

  getVerifiedServerPubkey(): string | null {
    return null;
  }

  isServerIdentityPinned(): boolean {
    return false;
  }

  onNotification(handler: (ev: McpNotificationEvent) => void): () => void {
    this.notificationHandlers.add(handler);
    return () => this.notificationHandlers.delete(handler);
  }

  onStateChange(handler: (state: ClientConnectionState, err?: string | null) => void): () => void {
    this.stateHandlers.add(handler);
    return () => this.stateHandlers.delete(handler);
  }

  protected setState(next: ClientConnectionState, err: string | null = null): void {
    if (this.state === next && this.lastError === err) {
      return;
    }
    this.state = next;
    this.lastError = err;
    for (const h of this.stateHandlers) {
      try {
        h(next, err);
      } catch {
        // Isolate subscriber errors.
      }
    }
  }

  protected emitNotification(ev: McpNotificationEvent): void {
    for (const h of this.notificationHandlers) {
      try {
        h(ev);
      } catch {
        // Isolate handler failures.
      }
    }
  }

  abstract start(): Promise<void>;
  abstract stop(): Promise<void>;
  abstract callTool<T>(name: string, args?: Record<string, unknown>): Promise<T>;
  abstract readResource(uri: string): Promise<ReadResourceResultDto>;

  // ---- Typed Convenience Methods ----

  vaultStats(): Promise<VaultOverviewOutput> {
    return this.callTool<VaultOverviewOutput>("vault_overview", { mode: "stats" });
  }

  vaultTree(params?: {
    folder?: string;
    depth?: number;
    limit?: number;
    cursor?: string;
  }): Promise<VaultOverviewOutput> {
    return this.callTool<VaultOverviewOutput>("vault_overview", {
      mode: "tree",
      folder: params?.folder || undefined,
      depth: params?.depth,
      limit: params?.limit,
      cursor: params?.cursor || undefined,
    });
  }

  vaultChanges(sinceHash?: string): Promise<VaultOverviewOutput> {
    return this.callTool<VaultOverviewOutput>("vault_overview", {
      mode: "changes",
      since_hash: sinceHash || undefined,
    });
  }

  async readVaultFileResource(
    relPath: string,
  ): Promise<{ bytes: Uint8Array; isBinary: boolean; mimeType?: string }> {
    const uri = "obsidian://note/" + relPath.split("/").map(encodeURIComponent).join("/");
    const res = await this.readResource(uri);
    const item = res?.contents?.[0];
    if (item && typeof item.blob === "string") {
      const decoded = atob(item.blob);
      const bytes = new Uint8Array(decoded.length);
      for (let i = 0; i < decoded.length; i++) {
        bytes[i] = decoded.charCodeAt(i);
      }
      return { bytes, isBinary: true, mimeType: item.mimeType };
    }
    if (item && typeof item.text === "string") {
      const bytes = new TextEncoder().encode(item.text);
      return { bytes, isBinary: false, mimeType: item.mimeType };
    }
    throw new Error(`Resource '${uri}' returned no text or blob content`);
  }

  searchVault(params: {
    query: string;
    mode?: "hybrid" | "bm25" | "semantic" | "exact" | "regex";
    folder?: string;
    limit?: number;
  }): Promise<SearchVaultOutput> {
    return this.callTool<SearchVaultOutput>("search_vault", {
      query: params.query,
      mode: params.mode ?? "hybrid",
      folder: params.folder || undefined,
      limit: params.limit ?? 30,
      include_snippets: true,
    });
  }

  queryGraph(params: {
    query: "hubs" | "neighborhood" | "orphans" | "unresolved" | "backlinks" | "outlinks";
    path?: string;
    hops?: number;
    limit?: number;
  }): Promise<QueryGraphOutput> {
    return this.callTool<QueryGraphOutput>("query_graph", params);
  }

  listSpaces(includeArchived = false): Promise<WorkspaceQueryOutput> {
    return this.callTool<WorkspaceQueryOutput>("workspace_query", {
      action: "list_spaces",
      include_archived: includeArchived,
    });
  }

  listProjects(params?: {
    space?: string;
    parent?: string;
    include_archived?: boolean;
  }): Promise<WorkspaceQueryOutput> {
    return this.callTool<WorkspaceQueryOutput>("workspace_query", {
      action: "list_projects",
      space: params?.space,
      parent: params?.parent,
      include_archived: params?.include_archived ?? false,
    });
  }

  projectBrief(params: { project: string; space?: string }): Promise<WorkspaceQueryOutput> {
    return this.callTool<WorkspaceQueryOutput>("workspace_query", {
      action: "project_brief",
      project: params.project,
      space: params.space,
    });
  }

  listScratchpads(params?: {
    space?: string;
    project?: string;
    kind?: ScratchpadKind;
    limit?: number;
  }): Promise<WorkspaceQueryOutput> {
    return this.callTool<WorkspaceQueryOutput>("workspace_query", {
      action: "list_scratchpads",
      space: params?.space,
      project: params?.project,
      kind: params?.kind,
      limit: params?.limit ?? 100,
    });
  }

  readScratchpad(scratchpadId: string): Promise<WorkspaceQueryOutput> {
    return this.callTool<WorkspaceQueryOutput>("workspace_query", {
      action: "read_scratchpad",
      scratchpad_id: scratchpadId,
    });
  }

  storeStats(): Promise<WorkspaceQueryOutput> {
    return this.callTool<WorkspaceQueryOutput>("workspace_query", {
      action: "store_stats",
    });
  }

  listTasks(params?: {
    space?: string;
    project?: string;
    note_ref?: string;
    status?: TaskStatus;
    priority?: TaskPriority;
    tag?: string;
    tags?: string[];
    tag_match?: TagMatchMode;
    untagged?: boolean;
    include_deleted?: boolean;
    limit?: number;
  }): Promise<TasksAndRemindersOutput> {
    return this.callTool<TasksAndRemindersOutput>("tasks_and_reminders", {
      action: "list_tasks",
      space: params?.space,
      project: params?.project,
      note_ref: params?.note_ref,
      status: params?.status,
      priority: params?.priority,
      tag: params?.tag,
      tags: params?.tags,
      tag_match: params?.tag_match,
      untagged: params?.untagged,
      include_deleted: params?.include_deleted,
      limit: params?.limit ?? 200,
    });
  }

  listTaskTags(params?: {
    space?: string;
    project?: string;
    note_ref?: string;
    status?: TaskStatus;
    priority?: TaskPriority;
    include_deleted?: boolean;
    limit?: number;
  }): Promise<TasksAndRemindersOutput> {
    return this.callTool<TasksAndRemindersOutput>("tasks_and_reminders", {
      action: "list_tags",
      space: params?.space,
      project: params?.project,
      note_ref: params?.note_ref,
      status: params?.status,
      priority: params?.priority,
      include_deleted: params?.include_deleted,
      limit: params?.limit,
    });
  }

  listReminders(limit = 100): Promise<TasksAndRemindersOutput> {
    return this.callTool<TasksAndRemindersOutput>("tasks_and_reminders", {
      action: "list_reminders",
      limit,
    });
  }

  dueReminders(limit = 50): Promise<TasksAndRemindersOutput> {
    return this.callTool<TasksAndRemindersOutput>("tasks_and_reminders", {
      action: "due_reminders",
      limit,
    });
  }

  dailyBriefing(): Promise<TasksAndRemindersOutput> {
    return this.callTool<TasksAndRemindersOutput>("tasks_and_reminders", {
      action: "daily_briefing",
    });
  }

  createSpace(params: { name: string; description?: string }): Promise<ManageWorkspaceOutput> {
    return this.callTool<ManageWorkspaceOutput>("manage_workspace", {
      action: "create_space",
      name: params.name,
      description: params.description || undefined,
    });
  }

  createProject(params: {
    space: string;
    name: string;
    parent_project?: string;
    description?: string;
    include_subproject_tasks?: boolean;
  }): Promise<ManageWorkspaceOutput> {
    return this.callTool<ManageWorkspaceOutput>("manage_workspace", {
      action: "create_project",
      space: params.space,
      name: params.name,
      parent_project: params.parent_project || undefined,
      description: params.description || undefined,
      include_subproject_tasks: params.include_subproject_tasks,
    });
  }

  appendScratchpad(params: {
    space?: string;
    project: string;
    title: string;
    kind?: ScratchpadKind;
    body: string;
    tags?: string[];
    note_refs?: string[];
    pin?: boolean;
  }): Promise<ManageWorkspaceOutput> {
    return this.callTool<ManageWorkspaceOutput>("manage_workspace", {
      action: "append_scratchpad",
      space: params.space || undefined,
      project: params.project,
      title: params.title,
      kind: params.kind ?? "design_note",
      body: params.body,
      tags: params.tags,
      note_refs: params.note_refs,
      pin: params.pin ?? false,
    });
  }

  pinScratchpad(scratchpadId: string, pin: boolean): Promise<ManageWorkspaceOutput> {
    return this.callTool<ManageWorkspaceOutput>("manage_workspace", {
      action: "pin_scratchpad",
      scratchpad_id: scratchpadId,
      pin,
    });
  }

  promoteScratchpad(
    scratchpadId: string,
    destNotePath: string,
    section?: string,
  ): Promise<ManageWorkspaceOutput> {
    return this.callTool<ManageWorkspaceOutput>("manage_workspace", {
      action: "promote_scratchpad",
      scratchpad_id: scratchpadId,
      dest_note_path: destNotePath,
      section: section || undefined,
    });
  }

  syncProjections(): Promise<ManageWorkspaceOutput> {
    return this.callTool<ManageWorkspaceOutput>("manage_workspace", {
      action: "sync_projections",
    });
  }

  createTask(params: {
    title: string;
    description?: string;
    status?: TaskStatus;
    priority?: TaskPriority;
    space?: string;
    project?: string;
    note_ref?: string;
    due_at?: string;
    tags?: string[];
  }): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "create_task",
      title: params.title,
      description: params.description || undefined,
      status: params.status ?? "todo",
      priority: params.priority ?? "medium",
      space: params.space || undefined,
      project: params.project || undefined,
      note_ref: params.note_ref || undefined,
      due_at: params.due_at || undefined,
      tags: params.tags && params.tags.length > 0 ? params.tags : undefined,
    });
  }

  updateTask(params: {
    task_id: string;
    title?: string;
    description?: string;
    priority?: TaskPriority;
    space?: string;
    project?: string;
    note_ref?: string;
    due_at?: string;
    tags?: string[];
    add_tags?: string[];
    remove_tags?: string[];
  }): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "update_task",
      task_id: params.task_id,
      title: params.title,
      description: params.description,
      priority: params.priority,
      space: params.space,
      project: params.project,
      note_ref: params.note_ref,
      due_at: params.due_at,
      tags: params.tags,
      add_tags: params.add_tags,
      remove_tags: params.remove_tags,
    });
  }

  addTaskTags(params: {
    task_id?: string;
    task_ids?: string[];
    tags: string[];
  }): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "add_tags",
      task_id: params.task_id,
      task_ids: params.task_ids,
      tags: params.tags,
    });
  }

  removeTaskTags(params: {
    task_id?: string;
    task_ids?: string[];
    tags: string[];
  }): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "remove_tags",
      task_id: params.task_id,
      task_ids: params.task_ids,
      tags: params.tags,
    });
  }

  renameTaskTag(params: {
    from_tag: string;
    to_tag: string;
    space?: string;
    project?: string;
  }): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "rename_tag",
      from_tag: params.from_tag,
      to_tag: params.to_tag,
      space: params.space,
      project: params.project,
    });
  }

  transitionTask(
    taskId: string,
    status: TaskStatus,
    transitionNote?: string,
  ): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "transition_task",
      task_id: taskId,
      status,
      transition_note: transitionNote || undefined,
    });
  }

  logTime(taskId: string, secs: number): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "log_time",
      task_id: taskId,
      secs,
    });
  }

  deleteTask(taskId: string): Promise<ManageTasksOutput> {
    return this.callTool<ManageTasksOutput>("manage_tasks", {
      action: "delete_task",
      task_id: taskId,
    });
  }

  createReminder(params: {
    message: string;
    trigger_type: ReminderTriggerType;
    fire_at?: string;
    note_path?: string;
    project?: string;
    task_id?: string;
    lead_mins?: number;
    recurrence?: ReminderRecurrence;
    every_hours?: number;
  }): Promise<ManageRemindersOutput> {
    return this.callTool<ManageRemindersOutput>("manage_reminders", {
      action: "create_reminder",
      message: params.message,
      trigger_type: params.trigger_type,
      fire_at: params.fire_at || undefined,
      note_path: params.note_path || undefined,
      project: params.project || undefined,
      task_id: params.task_id || undefined,
      lead_mins: params.lead_mins,
      recurrence: params.recurrence ?? "none",
      every_hours: params.every_hours,
    });
  }

  snoozeReminder(reminderId: string, snoozeMins: number): Promise<ManageRemindersOutput> {
    return this.callTool<ManageRemindersOutput>("manage_reminders", {
      action: "snooze_reminder",
      reminder_id: reminderId,
      snooze_mins: snoozeMins,
    });
  }

  dismissReminder(reminderId: string): Promise<ManageRemindersOutput> {
    return this.callTool<ManageRemindersOutput>("manage_reminders", {
      action: "dismiss_reminder",
      reminder_id: reminderId,
    });
  }

  deleteReminder(reminderId: string): Promise<ManageRemindersOutput> {
    return this.callTool<ManageRemindersOutput>("manage_reminders", {
      action: "delete_reminder",
      reminder_id: reminderId,
    });
  }

  editNoteReplace(params: {
    path: string;
    old_string: string;
    new_string: string;
    replace_all?: boolean;
  }): Promise<EditNoteOutput> {
    return this.callTool<EditNoteOutput>("edit_note", {
      path: params.path,
      mode: "replace",
      old_string: params.old_string,
      new_string: params.new_string,
      replace_all: params.replace_all ?? false,
    });
  }
}

// ---------------------------------------------------------------------------
// Desktop Local Stdio Transport (lazy Node loading so Mobile WebKit never breaks)
// ---------------------------------------------------------------------------

export interface McpStdioClientOptions {
  binaryPath: string;
  vaultPath: string;
  autoSyncProjections?: boolean;
  modelDir?: string;
  requestTimeoutMs?: number;
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
  method: string;
}

interface ChildProcessLike {
  killed: boolean;
  stdin: {
    writable: boolean;
    write(chunk: string, cb?: (err?: Error | null) => void): boolean;
    end(): void;
  };
  stdout: {
    setEncoding(enc: string): void;
    on(ev: string, fn: (chunk: string) => void): void;
  };
  stderr: {
    setEncoding(enc: string): void;
    on(ev: string, fn: (chunk: string) => void): void;
  };
  once(ev: string, fn: (...args: unknown[]) => void): void;
  kill(sig?: string): void;
}

const MAX_STDOUT_BUFFER_BYTES = 16 * 1024 * 1024;
const MAX_STDERR_CHARS = 8_000;

function lazyNodeRequire<T>(mod: string): T {
  const g = globalThis as unknown as {
    require?: (id: string) => unknown;
    process?: { versions?: { node?: string } };
  };
  const reqFn = typeof require === "function" ? require : g.require;
  if (typeof reqFn !== "function") {
    throw new Error(
      `Local stdio mode requires Desktop Obsidian/Node ('${mod}' unavailable). Switch Connection Mode to 'remote'.`,
    );
  }
  return reqFn(mod) as T;
}

function isExecutableCandidate(
  candidate: string,
  fsMod: { statSync(p: string): { isFile(): boolean } },
): boolean {
  if (!candidate.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(candidate)) {
    return true;
  }
  try {
    return fsMod.statSync(candidate).isFile();
  } catch {
    return false;
  }
}

export class McpStdioClient extends BaseMcpClient {
  private readonly options: Required<McpStdioClientOptions>;
  private proc: ChildProcessLike | null = null;
  private startPromise: Promise<void> | null = null;
  private nextId = 1;
  private stdoutBuf = "";
  private stderrTail = "";
  private readonly pending = new Map<number, PendingRequest>();

  constructor(options: McpStdioClientOptions) {
    super();
    this.options = {
      binaryPath: options.binaryPath,
      vaultPath: options.vaultPath,
      autoSyncProjections: options.autoSyncProjections ?? true,
      modelDir: options.modelDir ?? "",
      requestTimeoutMs: options.requestTimeoutMs ?? 30_000,
    };
  }

  getStderrTail(): string {
    return this.stderrTail;
  }

  async start(): Promise<void> {
    if (this.state === "connected" && this.proc && !this.proc.killed) {
      return;
    }
    if (this.startPromise) {
      return this.startPromise;
    }

    this.startPromise = this.startInternal().finally(() => {
      this.startPromise = null;
    });
    return this.startPromise;
  }

  private async startInternal(): Promise<void> {
    await this.stop();
    this.intentionalStop = false;
    this.setState("connecting", null);

    const cp = lazyNodeRequire<{
      spawn: (
        cmd: string,
        args: string[],
        opts: { stdio: [string, string, string]; shell: false },
      ) => ChildProcessLike;
    }>("child_process");
    const fsMod = lazyNodeRequire<{ statSync(p: string): { isFile(): boolean } }>("fs");
    const osMod = lazyNodeRequire<{ homedir(): string; platform(): string }>("os");

    const candidates = resolveBinaryCandidates(
      this.options.binaryPath,
      osMod.homedir(),
      osMod.platform(),
    );
    const executable =
      candidates.find((c) => isExecutableCandidate(c, fsMod)) ??
      (this.options.binaryPath.trim() || "obsidian-mcp");

    const args: string[] = ["--vault", this.options.vaultPath];
    if (!this.options.autoSyncProjections) {
      args.push("--no-projections");
    }
    const modelDir = this.options.modelDir.trim();
    if (modelDir.length > 0) {
      args.push("--model-dir", modelDir);
    }

    const child = cp.spawn(executable, args, {
      stdio: ["pipe", "pipe", "pipe"],
      shell: false,
    });
    this.proc = child;
    this.stdoutBuf = "";
    this.stderrTail = "";

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");

    child.stdout.on("data", (chunk: string) => {
      this.handleStdoutChunk(chunk);
    });

    child.stderr.on("data", (chunk: string) => {
      this.stderrTail = (this.stderrTail + chunk).slice(-MAX_STDERR_CHARS);
    });

    const spawnFailed = new Promise<never>((_, reject) => {
      child.once("error", (err) => {
        const errMsg = err instanceof Error ? err.message : String(err);
        const msg = `Failed to launch '${executable}': ${errMsg}`;
        this.rejectAllPending(new Error(msg));
        if (this.proc === child) {
          this.proc = null;
          this.setState("error", msg);
        }
        reject(new Error(msg));
      });
      child.once("exit", (code, signal) => {
        const msg = `obsidian-mcp exited (code=${String(code ?? "null")}, signal=${String(signal ?? "null")})`;
        this.rejectAllPending(new Error(msg));
        if (this.proc === child) {
          this.proc = null;
          if (this.state !== "disconnected") {
            this.setState("disconnected", code === 0 ? null : msg);
          }
        }
        reject(new Error(msg));
      });
    });

    const initFlow = (async () => {
      await this.request("initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: {
          name: "obsidian-mcp-plugin",
          version: "0.2.0",
        },
      });
      this.sendNotification("notifications/initialized", {});
      this.setState("connected", null);

      await Promise.allSettled(
        SUBSCRIBED_URIS.map((uri) => this.request("resources/subscribe", { uri })),
      );
    })();

    try {
      await Promise.race([initFlow, spawnFailed]);
    } catch (err) {
      await this.stop();
      const message = err instanceof Error ? err.message : String(err);
      this.setState("error", message);
      throw err;
    }
  }

  private handleStdoutChunk(chunk: string): void {
    this.stdoutBuf += chunk;
    if (this.stdoutBuf.length > MAX_STDOUT_BUFFER_BYTES) {
      this.stdoutBuf = "";
      this.rejectAllPending(new Error("MCP stdout buffer exceeded 16 MiB limit"));
      void this.stop();
      this.setState("error", "MCP response exceeded 16 MiB buffer limit");
      return;
    }

    let start = 0;
    let nlIndex = this.stdoutBuf.indexOf("\n");
    while (nlIndex !== -1) {
      const line = this.stdoutBuf.slice(start, nlIndex).trim();
      if (line.length > 0) {
        this.handleJsonLine(line);
      }
      start = nlIndex + 1;
      nlIndex = this.stdoutBuf.indexOf("\n", start);
    }
    if (start > 0) {
      this.stdoutBuf = this.stdoutBuf.slice(start);
    }
  }

  private handleJsonLine(line: string): void {
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(line) as Record<string, unknown>;
    } catch {
      return;
    }

    if (typeof msg.id === "number") {
      const pending = this.pending.get(msg.id);
      if (!pending) return;
      this.pending.delete(msg.id);
      clearTimeout(pending.timer);

      if (msg.error && typeof msg.error === "object") {
        const errObj = msg.error as Record<string, unknown>;
        const message =
          typeof errObj.message === "string"
            ? errObj.message
            : `MCP error calling ${pending.method}`;
        pending.reject(new Error(message));
      } else {
        pending.resolve(msg.result);
      }
      return;
    }

    if (typeof msg.method === "string") {
      const params =
        msg.params && typeof msg.params === "object"
          ? (msg.params as Record<string, unknown>)
          : {};
      this.emitNotification({ method: msg.method, params });
    }
  }

  private rejectAllPending(err: Error): void {
    for (const [id, entry] of this.pending.entries()) {
      this.pending.delete(id);
      clearTimeout(entry.timer);
      entry.reject(err);
    }
  }

  private sendNotification(method: string, params: Record<string, unknown>): void {
    if (!this.proc || !this.proc.stdin.writable) return;
    const payload = JSON.stringify({ jsonrpc: "2.0", method, params });
    this.proc.stdin.write(`${payload}\n`);
  }

  async request<T = unknown>(method: string, params: Record<string, unknown>): Promise<T> {
    if (!this.proc || !this.proc.stdin.writable) {
      throw new Error("obsidian-mcp process is not running");
    }

    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: "2.0", id, method, params });

    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request '${method}' timed out after ${this.options.requestTimeoutMs}ms`));
      }, this.options.requestTimeoutMs);

      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
        method,
      });

      this.proc?.stdin.write(`${payload}\n`, (writeErr) => {
        if (writeErr) {
          const entry = this.pending.get(id);
          if (entry) {
            this.pending.delete(id);
            clearTimeout(entry.timer);
            entry.reject(new Error(`Failed to write MCP request '${method}': ${writeErr.message}`));
          }
        }
      });
    });
  }

  async callTool<T>(name: string, args: Record<string, unknown> = {}): Promise<T> {
    if (this.state !== "connected") {
      await this.start();
    }
    const res = await this.request<Record<string, unknown>>("tools/call", {
      name,
      arguments: stripUndefined(args),
    });
    return extractToolResult<T>(name, res);
  }

  async readResource(uri: string): Promise<ReadResourceResultDto> {
    if (this.state !== "connected") {
      await this.start();
    }
    return this.request<ReadResourceResultDto>("resources/read", { uri });
  }

  async stop(): Promise<void> {
    this.intentionalStop = true;
    const child = this.proc;
    this.proc = null;
    this.setState("disconnected", null);
    this.rejectAllPending(new Error("obsidian-mcp client stopped"));

    if (!child) return;

    await new Promise<void>((resolve) => {
      let settled = false;
      const done = () => {
        if (!settled) {
          settled = true;
          clearTimeout(killTimer);
          resolve();
        }
      };

      const killTimer = setTimeout(() => {
        try {
          child.kill("SIGKILL");
        } catch {
          // Ignore if already exited.
        }
        done();
      }, 1500);

      child.once("exit", done);
      try {
        child.stdin.end();
      } catch {
        // Ignore broken pipe.
      }
      try {
        child.kill("SIGTERM");
      } catch {
        done();
      }
    });
  }
}

// ---------------------------------------------------------------------------
// Remote Streamable HTTP MCP 2025-11-25 Transport (Desktop + Mobile!)
// ---------------------------------------------------------------------------

export interface HttpTransportRequest {
  url: string;
  method: string;
  headers: Record<string, string>;
  body?: string;
}

export interface HttpTransportResponse {
  status: number;
  headers: Record<string, string>;
  text: string;
}

export interface McpHttpClientOptions {
  serverUrl: string;
  authToken: string;
  pinnedServerPubkey?: string;
  requestTimeoutMs?: number;
  customRequestFn?: (req: HttpTransportRequest) => Promise<HttpTransportResponse>;
}

function getHeaderCI(headers: Record<string, string>, name: string): string | undefined {
  const lower = name.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === lower) {
      return v;
    }
  }
  return undefined;
}

function tryLoadObsidianRequestUrl():
  | ((req: {
      url: string;
      method?: string;
      contentType?: string;
      body?: string;
      headers?: Record<string, string>;
      throw?: boolean;
    }) => Promise<{ status: number; headers: Record<string, string>; text: string }>)
  | null {
  try {
    const g = globalThis as unknown as { require?: (id: string) => unknown };
    const reqFn = typeof require === "function" ? require : g.require;
    if (typeof reqFn === "function") {
      const mod = reqFn("obsidian") as { requestUrl?: unknown };
      if (mod && typeof mod.requestUrl === "function") {
        return mod.requestUrl as (req: {
          url: string;
          method?: string;
          contentType?: string;
          body?: string;
          headers?: Record<string, string>;
          throw?: boolean;
        }) => Promise<{ status: number; headers: Record<string, string>; text: string }>;
      }
    }
  } catch {
    // Running outside Obsidian (e.g. Bun tests) -> use fetch.
  }
  return null;
}

export function validateRemoteServerUrl(rawUrl: string): string {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    throw new Error("Remote MCP URL is empty. Configure it in Plugin Settings.");
  }
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("https://")) {
    return trimmed;
  }
  if (lower.startsWith("http://")) {
    const after = lower.slice("http://".length);
    const isLoopback =
      after.startsWith("localhost") ||
      after.startsWith("127.0.0.1") ||
      after.startsWith("[::1]");
    if (isLoopback) {
      return trimmed;
    }
    throw new Error(
      "Remote MCP URL must use https:// (Tailscale Serve / Caddy) unless pointing at localhost.",
    );
  }
  throw new Error("Remote MCP URL must begin with https:// (or http://127.0.0.1).");
}

const MAX_SERVER_PROOF_SKEW_SECS = 120;
const PROOF_ENCODER = new TextEncoder();

export interface HealthIdentityVerificationResult {
  vaultStatus: string;
  serverPublicKey: string;
  serverKeyId: string;
  proofVerified: boolean;
  tlsEnabled: boolean;
  mtlsEnabled: boolean;
}

export class McpHttpClient extends BaseMcpClient {
  private readonly serverUrl: string;
  private readonly parsedServerUrl: { host: string; pathname: string };
  private readonly authToken: string;
  private readonly pinnedServerPubkey: string;
  private readonly requestTimeoutMs: number;
  private readonly customRequestFn?: (req: HttpTransportRequest) => Promise<HttpTransportResponse>;
  private sessionId: string | null = null;
  private nextId = 1;
  private startPromise: Promise<void> | null = null;
  private stopped = true;
  private sseAbort: AbortController | null = null;
  private verifiedServerPubkey: string | null = null;
  private verifiedServerKeyId: string | null = null;
  private serverIdentityPinned = false;

  constructor(options: McpHttpClientOptions) {
    super();
    this.serverUrl = validateRemoteServerUrl(options.serverUrl);
    const parsed = new URL(this.serverUrl);
    this.parsedServerUrl = {
      host: extractHostWithoutPort(this.serverUrl),
      pathname: parsed.pathname,
    };
    this.authToken = options.authToken.trim();
    this.pinnedServerPubkey = (options.pinnedServerPubkey ?? "").trim().toLowerCase();
    this.requestTimeoutMs = options.requestTimeoutMs ?? 30_000;
    this.customRequestFn = options.customRequestFn;
  }

  override getVerifiedServerKeyId(): string | null {
    return this.verifiedServerKeyId;
  }

  override getVerifiedServerPubkey(): string | null {
    return this.verifiedServerPubkey;
  }

  override isServerIdentityPinned(): boolean {
    return this.serverIdentityPinned;
  }

  private verifyServerProof(
    method: string,
    reqUrl: string,
    nonce: string,
    resp: HttpTransportResponse,
    bodyBytesOverride?: Uint8Array | null,
  ): { pubkey: string; keyId: string; verified: boolean } {
    const pubkeyRaw = getHeaderCI(resp.headers, "x-obsidian-server-pubkey")?.trim() ?? "";
    const keyIdRaw = getHeaderCI(resp.headers, "x-obsidian-server-key-id")?.trim() ?? "";
    const tsStr = getHeaderCI(resp.headers, "x-obsidian-server-timestamp")?.trim() ?? "";
    const proofHex = getHeaderCI(resp.headers, "x-obsidian-server-proof")?.trim() ?? "";

    const hasAllHeaders = Boolean(pubkeyRaw && keyIdRaw && tsStr && proofHex);
    const bodyBytes =
      bodyBytesOverride !== undefined ? bodyBytesOverride : PROOF_ENCODER.encode(resp.text);

    if (this.pinnedServerPubkey.length > 0) {
      if (!hasAllHeaders) {
        throw new Error(
          "SERVER IDENTITY MISMATCH: server did not return Ed25519 identity proof headers.",
        );
      }

      const pubkeyLower = pubkeyRaw.toLowerCase();
      if (pubkeyLower !== this.pinnedServerPubkey) {
        throw new Error(
          `SERVER IDENTITY MISMATCH: expected key ${this.pinnedServerPubkey.slice(0, 12)}..., got ${pubkeyLower.slice(0, 12)}...`,
        );
      }

      const tsNum = Number(tsStr);
      const nowSec = Math.floor(Date.now() / 1000);
      if (!Number.isFinite(tsNum) || Math.abs(nowSec - tsNum) > MAX_SERVER_PROOF_SKEW_SECS) {
        throw new Error(
          "SERVER IDENTITY MISMATCH: server Ed25519 proof timestamp outside +/-120s window.",
        );
      }

      const urlInfo =
        reqUrl === this.serverUrl
          ? this.parsedServerUrl
          : { pathname: new URL(reqUrl).pathname, host: extractHostWithoutPort(reqUrl) };
      const msg = buildServerProofMessage(
        method,
        urlInfo.pathname,
        urlInfo.host,
        nonce,
        tsStr,
        bodyBytes,
      );

      let validSig = false;
      try {
        validSig = verifyEd25519(hexToBytes(pubkeyLower), msg, hexToBytes(proofHex));
      } catch {
        validSig = false;
      }
      if (!validSig) {
        throw new Error(
          "SERVER IDENTITY MISMATCH: invalid Ed25519 signature over response!",
        );
      }

      this.verifiedServerPubkey = pubkeyLower;
      this.verifiedServerKeyId = keyIdRaw.toLowerCase() || computeKeyId(pubkeyLower);
      this.serverIdentityPinned = true;
      return {
        pubkey: this.verifiedServerPubkey,
        keyId: this.verifiedServerKeyId,
        verified: true,
      };
    }

    if (hasAllHeaders) {
      const pubkeyLower = pubkeyRaw.toLowerCase();
      const tsNum = Number(tsStr);
      const nowSec = Math.floor(Date.now() / 1000);
      if (!Number.isFinite(tsNum) || Math.abs(nowSec - tsNum) > MAX_SERVER_PROOF_SKEW_SECS) {
        throw new Error("Invalid Ed25519 server identity proof timestamp.");
      }

      const urlInfo =
        reqUrl === this.serverUrl
          ? this.parsedServerUrl
          : { pathname: new URL(reqUrl).pathname, host: extractHostWithoutPort(reqUrl) };
      const msg = buildServerProofMessage(
        method,
        urlInfo.pathname,
        urlInfo.host,
        nonce,
        tsStr,
        bodyBytes,
      );

      let validSig = false;
      try {
        validSig = verifyEd25519(hexToBytes(pubkeyLower), msg, hexToBytes(proofHex));
      } catch {
        validSig = false;
      }
      if (!validSig) {
        throw new Error("Invalid Ed25519 server identity proof signature.");
      }

      this.verifiedServerPubkey = pubkeyLower;
      this.verifiedServerKeyId = keyIdRaw.toLowerCase() || computeKeyId(pubkeyLower);
      this.serverIdentityPinned = false;
      return {
        pubkey: this.verifiedServerPubkey,
        keyId: this.verifiedServerKeyId,
        verified: true,
      };
    }

    return { pubkey: "", keyId: "", verified: false };
  }

  async verifyHealthAndIdentity(): Promise<HealthIdentityVerificationResult> {
    const parsedUrl = new URL(this.serverUrl);
    if (/\/mcp\/?$/.test(parsedUrl.pathname)) {
      parsedUrl.pathname = parsedUrl.pathname.replace(/\/mcp\/?$/, "/health");
    } else if (!parsedUrl.pathname.endsWith("/health")) {
      parsedUrl.pathname = parsedUrl.pathname.replace(/\/+$/, "") + "/health";
    }
    const healthUrl = parsedUrl.toString();

    const nonce = generateClientNonceHex();
    const ts = String(Math.floor(Date.now() / 1000));

    const resp = await this.sendHttp({
      url: healthUrl,
      method: "GET",
      headers: {
        Accept: "application/json",
        "X-Obsidian-Client-Nonce": nonce,
        "X-Obsidian-Client-Timestamp": ts,
      },
    });

    if (resp.status < 200 || resp.status >= 300) {
      throw new Error(`HTTP ${resp.status} checking hub /health: ${resp.text}`);
    }

    const proof = this.verifyServerProof("GET", healthUrl, nonce, resp);
    const body = JSON.parse(resp.text) as Record<string, unknown>;
    const bodyPubkey =
      typeof body.server_public_key === "string"
        ? body.server_public_key.trim().toLowerCase()
        : "";
    const bodyKeyId =
      typeof body.server_key_id === "string" ? body.server_key_id.trim().toLowerCase() : "";

    if (proof.verified && bodyPubkey && bodyPubkey !== proof.pubkey) {
      throw new Error(
        "SERVER IDENTITY MISMATCH: /health JSON server_public_key does not match signed header pubkey.",
      );
    }

    return {
      vaultStatus: typeof body.status === "string" ? body.status : "unknown",
      serverPublicKey: proof.pubkey || bodyPubkey,
      serverKeyId: proof.keyId || bodyKeyId,
      proofVerified: proof.verified,
      tlsEnabled: Boolean(body.tls_enabled),
      mtlsEnabled: Boolean(body.mtls_enabled),
    };
  }

  async start(): Promise<void> {
    if (this.state === "connected" && this.sessionId) {
      return;
    }
    if (this.startPromise) {
      return this.startPromise;
    }
    this.startPromise = this.startInternal().finally(() => {
      this.startPromise = null;
    });
    return this.startPromise;
  }

  private async startInternal(): Promise<void> {
    this.intentionalStop = false;
    this.stopped = false;
    this.sessionId = null;
    this.verifiedServerPubkey = null;
    this.verifiedServerKeyId = null;
    this.serverIdentityPinned = false;
    this.closeSse();
    this.setState("connecting", null);

    try {
      const initId = this.nextId++;
      const initNonce = generateClientNonceHex();
      const initTs = String(Math.floor(Date.now() / 1000));
      const initResp = await this.sendHttp({
        url: this.serverUrl,
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Accept: "application/json, text/event-stream",
          Authorization: `Bearer ${this.authToken}`,
          "X-Obsidian-Client-Nonce": initNonce,
          "X-Obsidian-Client-Timestamp": initTs,
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: initId,
          method: "initialize",
          params: {
            protocolVersion: "2025-11-25",
            capabilities: {},
            clientInfo: {
              name: "obsidian-mcp-plugin-http",
              version: "0.2.0",
            },
          },
        }),
      });

      if (initResp.status === 401 || initResp.status === 403) {
        throw new Error(`HTTP ${initResp.status}: authentication or host check failed`);
      }
      if (initResp.status < 200 || initResp.status >= 300) {
        throw new Error(`HTTP ${initResp.status} initializing session: ${initResp.text}`);
      }

      this.verifyServerProof("POST", this.serverUrl, initNonce, initResp);

      const sid = getHeaderCI(initResp.headers, "mcp-session-id");
      if (!sid) {
        throw new Error("Server omitted required Mcp-Session-Id response header");
      }
      this.sessionId = sid;

      const parsedInit = JSON.parse(initResp.text) as Record<string, unknown>;
      if (parsedInit.error && typeof parsedInit.error === "object") {
        const msg = (parsedInit.error as { message?: string }).message ?? "initialize failed";
        throw new Error(msg);
      }

      const notifNonce = generateClientNonceHex();
      const notifTs = String(Math.floor(Date.now() / 1000));
      await this.sendHttp({
        url: this.serverUrl,
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${this.authToken}`,
          "Mcp-Session-Id": sid,
          "X-Obsidian-Client-Nonce": notifNonce,
          "X-Obsidian-Client-Timestamp": notifTs,
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          method: "notifications/initialized",
          params: {},
        }),
      });

      this.setState("connected", null);

      await Promise.allSettled(
        SUBSCRIBED_URIS.map((uri) => this.rpcRequest("resources/subscribe", { uri }, false)),
      );

      this.openSseLoop();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.sessionId = null;
      this.setState("error", msg);
      throw err;
    }
  }

  private closeSse(): void {
    if (this.sseAbort) {
      this.sseAbort.abort();
      this.sseAbort = null;
    }
  }

  private openSseLoop(): void {
    if (this.stopped || !this.sessionId || typeof fetch !== "function") {
      return;
    }
    this.closeSse();
    const ac = new AbortController();
    this.sseAbort = ac;
    const sid = this.sessionId;

    void (async () => {
      let attempt = 0;
      while (!this.stopped && !ac.signal.aborted && this.sessionId === sid) {
        try {
          const sseNonce = generateClientNonceHex();
          const sseTs = String(Math.floor(Date.now() / 1000));
          const resp = await fetch(this.serverUrl, {
            method: "GET",
            headers: {
              Accept: "text/event-stream",
              Authorization: `Bearer ${this.authToken}`,
              "Mcp-Session-Id": sid,
              "X-Obsidian-Client-Nonce": sseNonce,
              "X-Obsidian-Client-Timestamp": sseTs,
            },
            redirect: "error",
            signal: ac.signal,
          });
          if (!resp.ok || !resp.body) {
            break;
          }

          const sseHeaders: Record<string, string> = {};
          resp.headers.forEach((v, k) => {
            sseHeaders[k.toLowerCase()] = v;
          });
          try {
            this.verifyServerProof(
              "GET",
              this.serverUrl,
              sseNonce,
              { status: resp.status, headers: sseHeaders, text: "" },
              null,
            );
          } catch (proofErr) {
            const msg = proofErr instanceof Error ? proofErr.message : String(proofErr);
            this.setState("error", msg);
            this.closeSse();
            return;
          }

          attempt = 0;
          const reader = resp.body.getReader();
          const decoder = new TextDecoder();
          let buf = "";

          try {
            while (!ac.signal.aborted && !this.stopped) {
              const { done, value } = await reader.read();
              if (done) break;
              buf += decoder.decode(value, { stream: true });

              let start = 0;
              let sepIdx = buf.indexOf("\n\n");
              while (sepIdx !== -1) {
                const rawEvent = buf.slice(start, sepIdx);
                this.handleSseFrame(rawEvent);
                start = sepIdx + 2;
                sepIdx = buf.indexOf("\n\n", start);
              }
              if (start > 0) {
                buf = buf.slice(start);
              }
            }
          } finally {
            await reader.cancel().catch(() => {});
          }
        } catch {
          // WebView CORS/network restrictions on background SSE are non-fatal;
          // tool calls use Obsidian requestUrl or fetch independently.
          if (ac.signal.aborted || this.stopped) break;
        }
        attempt += 1;
        if (attempt >= 3 || ac.signal.aborted || this.stopped) break;
        await new Promise<void>((resolve) => {
          if (ac.signal.aborted || this.stopped) {
            resolve();
            return;
          }
          let timer: ReturnType<typeof setTimeout>;
          const onAbort = () => {
            clearTimeout(timer);
            resolve();
          };
          timer = setTimeout(() => {
            ac.signal.removeEventListener("abort", onAbort);
            resolve();
          }, 1000 * attempt);
          ac.signal.addEventListener("abort", onAbort, { once: true });
        });
      }
    })();
  }

  private handleSseFrame(frame: string): void {
    const dataLines: string[] = [];
    for (const rawLine of frame.split(/\r?\n/)) {
      if (rawLine.startsWith("data:")) {
        dataLines.push(rawLine.slice(5).trimStart());
      }
    }
    if (dataLines.length === 0) return;
    const payload = dataLines.join("\n").trim();
    if (!payload) return;
    try {
      const msg = JSON.parse(payload) as Record<string, unknown>;
      if (typeof msg.method === "string") {
        const params =
          msg.params && typeof msg.params === "object"
            ? (msg.params as Record<string, unknown>)
            : {};
        this.emitNotification({ method: msg.method, params });
      }
    } catch {
      // Ignore malformed SSE JSON payload.
    }
  }

  private async sendHttp(req: HttpTransportRequest): Promise<HttpTransportResponse> {
    if (this.customRequestFn) {
      return this.customRequestFn(req);
    }

    const obsidianReqUrl = tryLoadObsidianRequestUrl();
    if (obsidianReqUrl) {
      const res = await obsidianReqUrl({
        url: req.url,
        method: req.method,
        contentType: req.headers["Content-Type"],
        body: req.body,
        headers: req.headers,
        throw: false,
      });
      return {
        status: res.status,
        headers: res.headers ?? {},
        text: res.text ?? "",
      };
    }

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), this.requestTimeoutMs);
    try {
      const resp = await fetch(req.url, {
        method: req.method,
        headers: req.headers,
        body: req.body,
        redirect: "error",
        signal: controller.signal,
      });
      const hdrs: Record<string, string> = {};
      resp.headers.forEach((v, k) => {
        hdrs[k.toLowerCase()] = v;
      });
      const text = await resp.text();
      return { status: resp.status, headers: hdrs, text };
    } finally {
      clearTimeout(timer);
    }
  }

  private async rpcRequest<T = unknown>(
    method: string,
    params: Record<string, unknown>,
    allowReinit = true,
  ): Promise<T> {
    if (!this.sessionId || this.state !== "connected") {
      await this.start();
    }

    const id = this.nextId++;
    const nonce = generateClientNonceHex();
    const ts = String(Math.floor(Date.now() / 1000));
    const resp = await this.sendHttp({
      url: this.serverUrl,
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
        Authorization: `Bearer ${this.authToken}`,
        "Mcp-Session-Id": this.sessionId!,
        "X-Obsidian-Client-Nonce": nonce,
        "X-Obsidian-Client-Timestamp": ts,
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id,
        method,
        params,
      }),
    });

    if (resp.status === 404 && allowReinit) {
      this.sessionId = null;
      this.setState("connecting", null);
      await this.start();
      return this.rpcRequest<T>(method, params, false);
    }

    if (resp.status === 401 || resp.status === 403) {
      const errMsg = `HTTP ${resp.status}: unauthorized or forbidden host`;
      this.setState("error", errMsg);
      throw new Error(errMsg);
    }

    if (resp.status < 200 || resp.status >= 300) {
      throw new Error(`HTTP ${resp.status} calling ${method}: ${resp.text}`);
    }

    if (!(resp.status === 202 && resp.text.length === 0)) {
      try {
        this.verifyServerProof("POST", this.serverUrl, nonce, resp);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        this.setState("error", msg);
        throw err;
      }
    }

    const parsed = JSON.parse(resp.text) as Record<string, unknown>;
    if (parsed.error && typeof parsed.error === "object") {
      const message =
        typeof (parsed.error as { message?: unknown }).message === "string"
          ? ((parsed.error as { message: string }).message)
          : `MCP error calling ${method}`;
      throw new Error(message);
    }
    return parsed.result as T;
  }

  async callTool<T>(name: string, args: Record<string, unknown> = {}): Promise<T> {
    const res = await this.rpcRequest<Record<string, unknown>>("tools/call", {
      name,
      arguments: stripUndefined(args),
    });
    return extractToolResult<T>(name, res);
  }

  async readResource(uri: string): Promise<ReadResourceResultDto> {
    return this.rpcRequest<ReadResourceResultDto>("resources/read", { uri });
  }

  async stop(): Promise<void> {
    this.intentionalStop = true;
    this.stopped = true;
    const sid = this.sessionId;
    this.sessionId = null;
    this.closeSse();
    this.setState("disconnected", null);

    if (sid) {
      try {
        await this.sendHttp({
          url: this.serverUrl,
          method: "DELETE",
          headers: {
            Authorization: `Bearer ${this.authToken}`,
            "Mcp-Session-Id": sid,
            "X-Obsidian-Client-Nonce": generateClientNonceHex(),
            "X-Obsidian-Client-Timestamp": String(Math.floor(Date.now() / 1000)),
          },
        });
      } catch {
        // Best-effort remote session close.
      }
    }
  }
}
