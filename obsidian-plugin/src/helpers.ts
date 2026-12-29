export type TaskStatus = "todo" | "in_progress" | "blocked" | "done" | "cancelled";
export type TaskPriority = "low" | "medium" | "high" | "urgent";

export interface SpaceDto {
  id: string;
  slug: string;
  name: string;
  description?: string;
  archived: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface ProjectDto {
  id: string;
  space_id: string;
  parent_project_id?: string;
  slug: string;
  name: string;
  description?: string;
  status: "active" | "paused" | "archived";
  include_subproject_tasks: boolean;
  primary_notes: string[];
  tags: string[];
  archived: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface WorkIntervalDto {
  started_at_ms: number;
  ended_at_ms?: number;
}

export interface TaskDto {
  id: string;
  title: string;
  description?: string;
  status: TaskStatus;
  priority: TaskPriority;
  space_id?: string;
  project_id?: string;
  note_ref?: string;
  tags: string[];
  due_at_ms?: number;
  estimated_mins?: number;
  active_ms: number;
  active_secs: number;
  started_at_ms?: number;
  completed_at_ms?: number;
  intervals: WorkIntervalDto[];
  blocked_by: string[];
  created_at_ms: number;
  updated_at_ms: number;
  deleted: boolean;
}

export interface GraphNodeInput {
  id: string;
  label?: string;
  in_degree?: number;
  out_degree?: number;
  total_degree?: number;
  hop?: number;
}

export interface GraphEdgeInput {
  from: string;
  to: string;
}

export interface GraphLayoutNode extends GraphNodeInput {
  x: number;
  y: number;
  vx: number;
  vy: number;
}

export interface GraphLayoutResult {
  nodes: GraphLayoutNode[];
  edges: GraphEdgeInput[];
  viewBox: { x: number; y: number; width: number; height: number };
}

/** Format a duration in whole seconds cleanly (`0s`, `45s`, `12m 05s`, `1h 23m`). */
export function formatDurationSecs(totalSecs: number): string {
  const safe = Math.max(0, Math.floor(Number.isFinite(totalSecs) ? totalSecs : 0));
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  if (hours > 0) {
    return `${hours}h ${String(mins).padStart(2, "0")}m`;
  }
  if (mins > 0) {
    return `${mins}m ${String(secs).padStart(2, "0")}s`;
  }
  return `${secs}s`;
}

/**
 * Compute live elapsed seconds for a task as of `nowMs`, combining closed intervals
 * (`active_ms`) and any open `in_progress` interval (`started_at_ms`).
 */
export function effectiveActiveSecs(task: TaskDto, nowMs: number = Date.now()): number {
  let ms = Math.max(0, task.active_ms || 0);
  if (task.status === "in_progress") {
    const openInterval = task.intervals.find((iv) => iv.ended_at_ms == null);
    const openStart = openInterval?.started_at_ms ?? task.started_at_ms;
    if (typeof openStart === "number" && Number.isFinite(openStart) && nowMs > openStart) {
      ms += nowMs - openStart;
    }
  }
  const computed = Math.floor(ms / 1000);
  if (task.status !== "in_progress" && typeof task.active_secs === "number") {
    return Math.max(computed, task.active_secs);
  }
  return computed;
}

/** Format a due timestamp relative to `nowMs` (`Due in 2h`, `Overdue 1d`, etc.). */
export function formatDueLabel(
  dueAtMs: number | undefined,
  nowMs: number = Date.now(),
): { text: string; overdue: boolean } | null {
  if (typeof dueAtMs !== "number" || !Number.isFinite(dueAtMs)) {
    return null;
  }
  const deltaMs = dueAtMs - nowMs;
  const overdue = deltaMs < 0;
  const absMins = Math.floor(Math.abs(deltaMs) / 60_000);
  const absHours = Math.floor(absMins / 60);
  const absDays = Math.floor(absHours / 24);

  let span: string;
  if (absMins < 60) {
    span = `${Math.max(1, absMins)}m`;
  } else if (absHours < 48) {
    span = `${absHours}h`;
  } else {
    span = `${absDays}d`;
  }

  return {
    text: overdue ? `Overdue ${span}` : `Due ${span}`,
    overdue,
  };
}

/**
 * Build human-readable hierarchical project labels (e.g. `Personal / Health › Mom's Health`)
 * keyed by `project.id`, guarded against cycles or missing parents.
 */
export function buildProjectHierarchyLabels(
  spaces: SpaceDto[],
  projects: ProjectDto[],
): Map<string, string> {
  const spaceById = new Map<string, SpaceDto>(spaces.map((s) => [s.id, s]));
  const projectById = new Map<string, ProjectDto>(projects.map((p) => [p.id, p]));
  const out = new Map<string, string>();

  for (const proj of projects) {
    const chain: string[] = [];
    const visited = new Set<string>();
    let cur: ProjectDto | undefined = proj;

    while (cur && !visited.has(cur.id) && chain.length < 8) {
      visited.add(cur.id);
      chain.unshift(cur.name);
      cur = cur.parent_project_id ? projectById.get(cur.parent_project_id) : undefined;
    }

    const spaceName = spaceById.get(proj.space_id)?.name;
    const projectPath = chain.join(" › ");
    out.set(proj.id, spaceName ? `${spaceName} / ${projectPath}` : projectPath);
  }

  return out;
}

/** Compute a deterministic force-directed SVG layout with rest-length springs and fit viewBox. */
export function computeGraphLayout(
  nodes: GraphNodeInput[],
  edges: GraphEdgeInput[],
): GraphLayoutResult {
  const count = nodes.length;
  const layoutNodes: GraphLayoutNode[] = nodes.map((n, i) => {
    const angle = i * 2.399963229728653;
    const radius = i === 0 && count > 3 ? 20 : 85 + Math.sqrt(i + 1) * 48;
    return {
      ...n,
      x: Math.cos(angle) * radius,
      y: Math.sin(angle) * radius,
      vx: 0,
      vy: 0,
    };
  });

  const byId = new Map<string, GraphLayoutNode>(layoutNodes.map((n) => [n.id, n]));
  const REST = 92;

  for (let iter = 0; iter < 160; iter++) {
    for (let i = 0; i < layoutNodes.length; i++) {
      for (let j = i + 1; j < layoutNodes.length; j++) {
        const a = layoutNodes[i];
        const b = layoutNodes[j];
        const dx = a.x - b.x || 0.1;
        const dy = a.y - b.y || 0.1;
        const d2 = dx * dx + dy * dy + 120;
        const f = 14000 / d2;
        const dist = Math.sqrt(d2);
        const fx = (dx / dist) * f;
        const fy = (dy / dist) * f;
        a.vx += fx;
        a.vy += fy;
        b.vx -= fx;
        b.vy -= fy;
      }
    }

    for (const e of edges) {
      const a = byId.get(e.from);
      const b = byId.get(e.to);
      if (!a || !b) continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.hypot(dx, dy) || 0.1;
      const sf = (dist - REST) * 0.055;
      const fx = (dx / dist) * sf;
      const fy = (dy / dist) * sf;
      a.vx += fx;
      a.vy += fy;
      b.vx -= fx;
      b.vy -= fy;
    }

    for (const n of layoutNodes) {
      n.vx = (n.vx - n.x * 0.008) * 0.78;
      n.vy = (n.vy - n.y * 0.008) * 0.78;
      n.x += n.vx;
      n.y += n.vy;
    }
  }

  let viewBox = { x: -320, y: -210, width: 640, height: 420 };
  if (layoutNodes.length > 0) {
    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    for (const n of layoutNodes) {
      if (n.x < minX) minX = n.x;
      if (n.x > maxX) maxX = n.x;
      if (n.y < minY) minY = n.y;
      if (n.y > maxY) maxY = n.y;
    }
    const pad = 70;
    const width = Math.max(320, maxX - minX + pad * 2);
    const height = Math.max(220, maxY - minY + pad * 2);
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    viewBox = {
      x: cx - width / 2,
      y: cy - height / 2,
      width,
      height,
    };
  }

  return { nodes: layoutNodes, edges: [...edges], viewBox };
}

function joinPortablePath(sep: "/" | "\\", ...parts: string[]): string {
  return parts
    .filter((p) => p.length > 0)
    .map((p, idx) => (idx === 0 ? p.replace(/[\\/]+$/, "") : p.replace(/^[\\/]+|[\\/]+$/g, "")))
    .join(sep);
}

/** Return deduplicated ordered candidate `obsidian-mcp` binary paths/names. */
export function resolveBinaryCandidates(
  configuredPath: string,
  homeDir: string,
  platform: string = "darwin",
): string[] {
  const exeName = platform === "win32" ? "obsidian-mcp.exe" : "obsidian-mcp";
  const sep: "/" | "\\" = platform === "win32" ? "\\" : "/";
  const raw: string[] = [];

  const trimmed = configuredPath.trim();
  if (trimmed.length > 0) {
    raw.push(trimmed);
  }
  raw.push(exeName);

  if (homeDir.trim().length > 0) {
    raw.push(joinPortablePath(sep, homeDir, ".cargo", "bin", exeName));
    raw.push(joinPortablePath(sep, homeDir, ".local", "bin", exeName));
  }

  if (platform === "darwin") {
    raw.push("/opt/homebrew/bin/obsidian-mcp");
    raw.push("/usr/local/bin/obsidian-mcp");
  } else if (platform !== "win32") {
    raw.push("/usr/local/bin/obsidian-mcp");
    raw.push("/usr/bin/obsidian-mcp");
  }

  const seen = new Set<string>();
  const out: string[] = [];
  for (const candidate of raw) {
    if (candidate && !seen.has(candidate)) {
      seen.add(candidate);
      out.push(candidate);
    }
  }
  return out;
}

/** Slugify a user string for filenames when promoting scratchpads. */
export function slugifyFilename(input: string): string {
  const cleaned = input
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || "scratchpad-note";
}

/** Format a vault-relative note path into a concise chip label (basename without `.md`). */
export function formatNoteRefLabel(notePath: string): string {
  const normalized = notePath.replace(/\\/g, "/");
  const lastSlash = normalized.lastIndexOf("/");
  const base = lastSlash >= 0 ? normalized.slice(lastSlash + 1) : normalized;
  const stripped = base.replace(/\.md$/i, "").trim();
  return stripped || notePath;
}

const KANBAN_PRIORITY_ORDER: Record<TaskPriority, number> = {
  urgent: 0,
  high: 1,
  medium: 2,
  low: 3,
};

/**
 * Return a sorted copy of `tasks` tailored for a Kanban column `status`
 * without mutating the input array.
 */
export function sortKanbanTasks(tasks: TaskDto[], status: TaskStatus): TaskDto[] {
  const copy = [...tasks];
  if (status === "done" || status === "cancelled") {
    return copy.sort((a, b) => {
      const aDone = a.completed_at_ms ?? a.updated_at_ms;
      const bDone = b.completed_at_ms ?? b.updated_at_ms;
      if (bDone !== aDone) return bDone - aDone;
      if (b.updated_at_ms !== a.updated_at_ms) return b.updated_at_ms - a.updated_at_ms;
      return a.title.localeCompare(b.title);
    });
  }

  return copy.sort((a, b) => {
    const prioDiff =
      (KANBAN_PRIORITY_ORDER[a.priority] ?? 99) - (KANBAN_PRIORITY_ORDER[b.priority] ?? 99);
    if (prioDiff !== 0) return prioDiff;

    const aHasDue = typeof a.due_at_ms === "number" && Number.isFinite(a.due_at_ms);
    const bHasDue = typeof b.due_at_ms === "number" && Number.isFinite(b.due_at_ms);
    if (aHasDue !== bHasDue) return aHasDue ? -1 : 1;
    if (aHasDue && bHasDue && a.due_at_ms! !== b.due_at_ms!) {
      return a.due_at_ms! - b.due_at_ms!;
    }

    if (b.updated_at_ms !== a.updated_at_ms) return b.updated_at_ms - a.updated_at_ms;
    return a.title.localeCompare(b.title);
  });
}

/**
 * Partition card tags into up to `maxVisible` visible tags and any overflow tags.
 */
export function partitionVisibleTags(
  tags: string[],
  maxVisible: number = 3,
): { visible: string[]; overflow: string[] } {
  const limit = Math.max(0, Math.floor(maxVisible));
  return {
    visible: tags.slice(0, limit),
    overflow: tags.slice(limit),
  };
}

/** Split text into plain and inline `` `code` `` segments, preserving unmatched backticks as plain text. */
export function splitInlineCodeSegments(text: string): Array<{ text: string; code: boolean }> {
  const segments: Array<{ text: string; code: boolean }> = [];
  let i = 0;
  let plainStart = 0;

  while (i < text.length) {
    if (text[i] === "`") {
      const close = text.indexOf("`", i + 1);
      if (close === -1) {
        break;
      }
      if (close > i + 1) {
        if (i > plainStart) {
          segments.push({ text: text.slice(plainStart, i), code: false });
        }
        segments.push({ text: text.slice(i + 1, close), code: true });
        i = close + 1;
        plainStart = i;
        continue;
      }
      i = close + 1;
      continue;
    }
    i += 1;
  }

  if (plainStart < text.length) {
    segments.push({ text: text.slice(plainStart), code: false });
  }
  return segments;
}

export interface ConnectionBadgeInfo {
  mode: "local" | "remote";
  shortHost: string;
  pillText: string;
  statusBarText: string;
  tooltip: string;
}

function extractShortHost(remoteUrl?: string): string {
  const raw = (remoteUrl ?? "").trim();
  if (!raw) return "hub";
  try {
    const parsed = new URL(raw);
    const hostname = parsed.hostname.trim();
    if (!hostname) return "hub";
    if (hostname.toLowerCase().endsWith(".ts.net")) {
      const firstLabel = hostname.split(".")[0]?.trim();
      return firstLabel || "hub";
    }
    return hostname;
  } catch {
    return "hub";
  }
}

function connectionStateGlyph(state?: string): string {
  switch (state) {
    case "connected":
      return "●";
    case "connecting":
      return "◐";
    case "error":
      return "✕";
    default:
      return "○";
  }
}

export function sanitizeRemoteUrl(remoteUrl?: string): string {
  const cleanUrl = (remoteUrl ?? "").trim();
  if (!cleanUrl) return "";
  try {
    const parsed = new URL(cleanUrl);
    // Strip any accidental userinfo while preserving protocol/host/port/path
    parsed.username = "";
    parsed.password = "";
    return parsed.toString();
  } catch {
    return cleanUrl;
  }
}

/** Format Live Local vs. Remote connection badge text, status bar text, and tooltip (never includes tokens). */
export function formatConnectionBadge(opts: {
  mode: "local" | "remote";
  remoteUrl?: string;
  state?: string;
  vaultName?: string;
  serverKeyId?: string | null;
  serverIdentityPinned?: boolean;
}): ConnectionBadgeInfo {
  const glyph = connectionStateGlyph(opts.state);
  const vaultName = opts.vaultName?.trim() || undefined;

  if (opts.mode === "remote") {
    const shortHost = extractShortHost(opts.remoteUrl);
    const safeUrl = sanitizeRemoteUrl(opts.remoteUrl);
    const isVerified =
      opts.serverIdentityPinned === true &&
      opts.state !== "disconnected" &&
      opts.state !== "error";

    if (isVerified) {
      const shortKey = opts.serverKeyId ? ` · key:${opts.serverKeyId.slice(0, 8)}` : "";
      const tooltipParts = [
        "Remote Streamable HTTP hub",
        `Ed25519 pinned${shortKey}`,
      ];
      if (safeUrl) tooltipParts.push(safeUrl);
      if (vaultName) tooltipParts.push(`Vault: ${vaultName}`);
      return {
        mode: "remote",
        shortHost,
        pillText: vaultName
          ? `🔒 Verified · ${shortHost} (${vaultName})`
          : `🔒 Verified · ${shortHost}`,
        statusBarText:
          opts.state === "connecting" ? `MCP ${glyph} 🔒 ${shortHost}` : `MCP 🔒 ${shortHost}`,
        tooltip: tooltipParts.join(" · "),
      };
    }

    const tooltipParts = ["Remote Streamable HTTP hub"];
    if (safeUrl) tooltipParts.push(safeUrl);
    if (vaultName) tooltipParts.push(`Vault: ${vaultName}`);
    tooltipParts.push(
      "Server key not pinned (pin Ed25519 key in Settings for zero-trust verification)",
    );
    return {
      mode: "remote",
      shortHost,
      pillText: vaultName ? `🌐 Remote · ${shortHost} (${vaultName})` : `🌐 Remote · ${shortHost}`,
      statusBarText: `MCP ${glyph} Remote (${shortHost})`,
      tooltip: tooltipParts.join(" · "),
    };
  }

  return {
    mode: "local",
    shortHost: "",
    pillText: vaultName ? `💻 Local · ${vaultName}` : "💻 Local",
    statusBarText: `MCP ${glyph} Local`,
    tooltip: vaultName
      ? `Local obsidian-mcp (stdio) · Vault: ${vaultName}`
      : "Local obsidian-mcp (stdio)",
  };
}

export type WorkspaceBannerVariant =
  | "remote-verified"
  | "remote-mirrored"
  | "remote-metadata-only"
  | "remote-offline"
  | "local";

export interface WorkspaceBannerInfo {
  showBanner: boolean;
  variant: WorkspaceBannerVariant;
  bannerText: string;
  leafPillText: string;
  tooltip: string;
  cardHost: string;
  cardTag: string;
  cardSubtitle: string;
}

/** Format workspace-wide Local vs. Remote sidebar card and leaf header pill metadata (never includes tokens). */
export function formatWorkspaceBanner(opts: {
  mode: "local" | "remote";
  remoteUrl?: string;
  state?: string;
  vaultName?: string;
  offlineMirrorEnabled?: boolean;
  mirroredFileCount?: number | null;
  serverKeyId?: string | null;
  serverIdentityPinned?: boolean;
}): WorkspaceBannerInfo {
  const vaultName = opts.vaultName?.trim() || undefined;

  if (opts.mode === "local") {
    return {
      showBanner: false,
      variant: "local",
      bannerText: "",
      leafPillText: "Local",
      tooltip: vaultName
        ? `Local obsidian-mcp (stdio) · Vault: ${vaultName}`
        : "Local obsidian-mcp (stdio)",
      cardHost: vaultName || "local",
      cardTag: "LOCAL",
      cardSubtitle: vaultName || "Local vault",
    };
  }

  const shortHost = extractShortHost(opts.remoteUrl);
  const safeUrl = sanitizeRemoteUrl(opts.remoteUrl);
  const isOffline = opts.state === "disconnected" || opts.state === "error";
  const isVerified = opts.serverIdentityPinned === true && !isOffline;
  const shortKey = opts.serverKeyId ? ` · key:${opts.serverKeyId.slice(0, 8)}` : "";
  const countPart =
    typeof opts.mirroredFileCount === "number" ? ` (${opts.mirroredFileCount} files)` : "";

  let variant: WorkspaceBannerVariant;
  let cardTag: string;
  let cardSubtitle: string;
  let leafPillText: string;
  let bannerText: string;
  let mirrorStatus: string;

  if (isOffline) {
    variant = "remote-offline";
    cardTag = "OFFLINE";
    cardSubtitle = opts.offlineMirrorEnabled
      ? typeof opts.mirroredFileCount === "number"
        ? `Cached mirror · ${opts.mirroredFileCount} files`
        : "Cached local mirror"
      : "Hub unreachable";
    leafPillText = `Offline · ${shortHost}`;
    bannerText = `Offline · ${shortHost} · ${cardSubtitle}`;
    mirrorStatus = opts.offlineMirrorEnabled
      ? "Offline (viewing cached local mirror)"
      : "Offline (disconnected)";
  } else if (isVerified) {
    variant = "remote-verified";
    cardTag = "VERIFIED";
    cardSubtitle = [
      vaultName ?? "",
      opts.serverKeyId ? `key:${opts.serverKeyId.slice(0, 8)}` : "",
      opts.offlineMirrorEnabled
        ? typeof opts.mirroredFileCount === "number"
          ? `${opts.mirroredFileCount} files`
          : "Mirror ON"
        : "Metadata only",
    ]
      .filter(Boolean)
      .join(" · ");
    leafPillText = `Verified · ${shortHost}`;
    mirrorStatus = opts.offlineMirrorEnabled
      ? `Offline Mirror ON${countPart}`
      : "Metadata only (local notes not mirrored)";
    bannerText = `Verified · ${shortHost}${cardSubtitle ? ` · ${cardSubtitle}` : ""}`;
  } else if (opts.offlineMirrorEnabled) {
    variant = "remote-mirrored";
    cardTag = "REMOTE";
    cardSubtitle = [
      vaultName ?? "",
      "Mirror",
      typeof opts.mirroredFileCount === "number" ? `${opts.mirroredFileCount} files` : "",
    ]
      .filter(Boolean)
      .join(" · ");
    leafPillText = `Remote · ${shortHost}`;
    mirrorStatus = `Offline Mirror ON${countPart}`;
    bannerText = `Remote · ${shortHost} · ${cardSubtitle}`;
  } else {
    variant = "remote-metadata-only";
    cardTag = "REMOTE";
    cardSubtitle = "Metadata only · local notes";
    leafPillText = `Remote · ${shortHost}`;
    mirrorStatus = "Metadata only (local notes not mirrored)";
    bannerText = `Remote · ${shortHost} · ${cardSubtitle}`;
  }

  const tooltipParts = ["Remote Streamable HTTP hub"];
  if (isVerified) {
    tooltipParts.push(`Ed25519 pinned${shortKey}`);
  }
  if (safeUrl) tooltipParts.push(safeUrl);
  if (vaultName) tooltipParts.push(`Vault: ${vaultName}`);
  tooltipParts.push(mirrorStatus);
  if (!isVerified) {
    tooltipParts.push(
      "Server key not pinned (pin Ed25519 key in Settings for zero-trust verification)",
    );
  }

  return {
    showBanner: true,
    variant,
    bannerText,
    leafPillText,
    tooltip: tooltipParts.join(" · "),
    cardHost: shortHost,
    cardTag,
    cardSubtitle,
  };
}

/** Normalize a single task tag (trim, strip leading `#`, lowercase, collapse whitespace to `-`). */
export function normalizeTag(raw: string): string {
  const stripped = raw.trim().replace(/^[#\s]+/, "").trim();
  if (!stripped) {
    return "";
  }
  return stripped.toLowerCase().replace(/\s+/g, "-");
}

/** Normalize, filter empty, and deduplicate task tags while preserving first-seen order. */
export function normalizeTaskTags(tags: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of tags) {
    const normalized = normalizeTag(raw);
    if (normalized && !seen.has(normalized)) {
      seen.add(normalized);
      out.push(normalized);
    }
  }
  return out;
}

/**
 * Parse inline `#tag` tokens out of a quick-add task string, preserving `#` inside URLs
 * or standalone `#`. Falls back to trimmed raw text if removing tags empties the title.
 */
export function parseQuickAddInput(raw: string): { title: string; tags: string[] } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { title: "", tags: [] };
  }

  const extracted: string[] = [];
  const stripped = trimmed
    .replace(/(?:^|\s)#([a-zA-Z0-9][a-zA-Z0-9/_-]*)/g, (_match, tag: string) => {
      extracted.push(tag);
      return " ";
    })
    .replace(/\s+/g, " ")
    .trim();

  if (extracted.length === 0) {
    return { title: trimmed, tags: [] };
  }

  return {
    title: stripped || trimmed,
    tags: normalizeTaskTags(extracted),
  };
}

/** Count normalized tags across non-deleted tasks, sorted by count desc then tag asc. */
export function collectTaskTagsWithCounts(
  tasks: TaskDto[],
): Array<{ tag: string; count: number }> {
  const counts = new Map<string, number>();
  for (const task of tasks) {
    if (task.deleted) continue;
    for (const tag of normalizeTaskTags(task.tags)) {
      counts.set(tag, (counts.get(tag) ?? 0) + 1);
    }
  }
  return Array.from(counts.entries())
    .map(([tag, count]) => ({ tag, count }))
    .sort((a, b) => {
      if (b.count !== a.count) return b.count - a.count;
      return a.tag.localeCompare(b.tag);
    });
}

/** Filter tasks by selected tags (`any` or `all` match) or `untaggedOnly` mode. */
export function filterTasksByTags(
  tasks: TaskDto[],
  selectedTags: string[],
  mode: "any" | "all",
  untaggedOnly: boolean = false,
): TaskDto[] {
  if (untaggedOnly) {
    return tasks.filter((t) => normalizeTaskTags(t.tags).length === 0);
  }
  const normalizedSelected = normalizeTaskTags(selectedTags);
  if (normalizedSelected.length === 0) {
    return tasks;
  }
  return tasks.filter((t) => {
    const taskTags = new Set(normalizeTaskTags(t.tags));
    if (mode === "all") {
      return normalizedSelected.every((tag) => taskTags.has(tag));
    }
    return normalizedSelected.some((tag) => taskTags.has(tag));
  });
}

/** Compute updated task tags when dragging a card between tag columns in Group-by-Tag mode. */
export function computeTagTransition(
  currentTags: string[],
  fromTag: string | null,
  toTag: string | null,
): string[] {
  if (toTag === null) {
    return [];
  }
  const normalizedTo = normalizeTag(toTag);
  const normalizedCurrent = normalizeTaskTags(currentTags);
  if (!normalizedTo) {
    return normalizedCurrent;
  }
  const normalizedFrom = fromTag !== null ? normalizeTag(fromTag) : "";
  if (normalizedFrom && normalizedFrom === normalizedTo) {
    return normalizedCurrent;
  }
  const remaining = normalizedFrom
    ? normalizedCurrent.filter((t) => t !== normalizedFrom)
    : normalizedCurrent;
  return normalizeTaskTags([...remaining, normalizedTo]);
}
