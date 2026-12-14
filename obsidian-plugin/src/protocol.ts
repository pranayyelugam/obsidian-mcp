import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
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

export interface VaultOverviewOutput {
  mode: string;
  vault_name?: string;
  vault_hash?: string;
  total_entries?: number;
  stats?: VaultStatsDto;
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

export interface TasksAndRemindersOutput {
  action: string;
  vault_hash: string;
  tasks?: TaskDto[];
  task?: TaskDto;
  active_task?: TaskDto;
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
  deleted_task_id?: string;
}

export interface ManageRemindersOutput {
  action: string;
  vault_hash: string;
  reminder?: ReminderDto;
  deleted_reminder_id?: string;
}

export interface McpNotificationEvent {
  method: string;
  params: Record<string, unknown>;
}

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

const MAX_STDOUT_BUFFER_BYTES = 16 * 1024 * 1024;
const MAX_STDERR_CHARS = 8_000;
const SUBSCRIBED_URIS = [
  "obsidian://reminders/due",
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

function isExecutableCandidate(candidate: string): boolean {
  if (!path.isAbsolute(candidate)) {
    return true;
  }
  try {
    const stat = fs.statSync(candidate);
    return stat.isFile();
  } catch {
    return false;
  }
}

export class McpStdioClient {
  private readonly options: Required<McpStdioClientOptions>;
  private proc: ChildProcessWithoutNullStreams | null = null;
  private startPromise: Promise<void> | null = null;
  private nextId = 1;
  private stdoutBuf = "";
  private stderrTail = "";
  private state: ClientConnectionState = "disconnected";
  private lastError: string | null = null;
  private readonly pending = new Map<number, PendingRequest>();
  private readonly notificationHandlers = new Set<(ev: McpNotificationEvent) => void>();
  private readonly stateHandlers = new Set<(state: ClientConnectionState, err?: string | null) => void>();

  constructor(options: McpStdioClientOptions) {
    this.options = {
      binaryPath: options.binaryPath,
      vaultPath: options.vaultPath,
      autoSyncProjections: options.autoSyncProjections ?? true,
      modelDir: options.modelDir ?? "",
      requestTimeoutMs: options.requestTimeoutMs ?? 30_000,
    };
  }

  getState(): ClientConnectionState {
    return this.state;
  }

  getLastError(): string | null {
    return this.lastError;
  }

  getStderrTail(): string {
    return this.stderrTail;
  }

  onNotification(handler: (ev: McpNotificationEvent) => void): () => void {
    this.notificationHandlers.add(handler);
    return () => this.notificationHandlers.delete(handler);
  }

  onStateChange(handler: (state: ClientConnectionState, err?: string | null) => void): () => void {
    this.stateHandlers.add(handler);
    return () => this.stateHandlers.delete(handler);
  }

  private setState(next: ClientConnectionState, err: string | null = null): void {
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
    this.setState("connecting", null);

    const candidates = resolveBinaryCandidates(this.options.binaryPath, os.homedir(), process.platform);
    const executable =
      candidates.find(isExecutableCandidate) ?? (this.options.binaryPath.trim() || "obsidian-mcp");

    const args: string[] = ["--vault", this.options.vaultPath];
    if (!this.options.autoSyncProjections) {
      args.push("--no-projections");
    }
    const modelDir = this.options.modelDir.trim();
    if (modelDir.length > 0) {
      args.push("--model-dir", modelDir);
    }

    const child = spawn(executable, args, {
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
        const msg = `Failed to launch '${executable}': ${err.message}`;
        this.rejectAllPending(new Error(msg));
        if (this.proc === child) {
          this.proc = null;
          this.setState("error", msg);
        }
        reject(new Error(msg));
      });
      child.once("exit", (code, signal) => {
        const msg = `obsidian-mcp exited (code=${code ?? "null"}, signal=${signal ?? "null"})`;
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

      for (const uri of SUBSCRIBED_URIS) {
        try {
          await this.request("resources/subscribe", { uri });
        } catch {
          // Best-effort subscription; tool calls still work.
        }
      }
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

    let nlIndex = this.stdoutBuf.indexOf("\n");
    while (nlIndex !== -1) {
      const line = this.stdoutBuf.slice(0, nlIndex).trim();
      this.stdoutBuf = this.stdoutBuf.slice(nlIndex + 1);
      if (line.length > 0) {
        this.handleJsonLine(line);
      }
      nlIndex = this.stdoutBuf.indexOf("\n");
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
      if (!pending) {
        return;
      }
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
      const ev: McpNotificationEvent = { method: msg.method, params };
      for (const h of this.notificationHandlers) {
        try {
          h(ev);
        } catch {
          // Isolate handler failures.
        }
      }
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
    if (!this.proc || !this.proc.stdin.writable) {
      return;
    }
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

  async stop(): Promise<void> {
    const child = this.proc;
    this.proc = null;
    this.setState("disconnected", null);
    this.rejectAllPending(new Error("obsidian-mcp client stopped"));

    if (!child) {
      return;
    }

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

  // ---- Typed Convenience Methods ----

  vaultStats(): Promise<VaultOverviewOutput> {
    return this.callTool<VaultOverviewOutput>("vault_overview", { mode: "stats" });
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
    status?: TaskStatus;
    priority?: TaskPriority;
    limit?: number;
  }): Promise<TasksAndRemindersOutput> {
    return this.callTool<TasksAndRemindersOutput>("tasks_and_reminders", {
      action: "list_tasks",
      space: params?.space,
      project: params?.project,
      status: params?.status,
      priority: params?.priority,
      limit: params?.limit ?? 200,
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
}
