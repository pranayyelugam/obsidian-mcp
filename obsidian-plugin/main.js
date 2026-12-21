var __defProp = Object.defineProperty;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __hasOwnProp = Object.prototype.hasOwnProperty;
function __accessProp(key) {
  return this[key];
}
var __toCommonJS = (from) => {
  var entry = (__moduleCache ??= new WeakMap).get(from), desc;
  if (entry)
    return entry;
  entry = __defProp({}, "__esModule", { value: true });
  if (from && typeof from === "object" || typeof from === "function") {
    for (var key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(entry, key))
        __defProp(entry, key, {
          get: __accessProp.bind(from, key),
          enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable
        });
  }
  __moduleCache.set(from, entry);
  return entry;
};
var __moduleCache;
var __returnValue = (v) => v;
function __exportSetter(name, newValue) {
  this[name] = __returnValue.bind(null, newValue);
}
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, {
      get: all[name],
      enumerable: true,
      configurable: true,
      set: __exportSetter.bind(all, name)
    });
};

// src/main.ts
var exports_main = {};
__export(exports_main, {
  default: () => ObsidianMcpPlugin
});
module.exports = __toCommonJS(exports_main);
var import_obsidian6 = require("obsidian");

// src/helpers.ts
function formatDurationSecs(totalSecs) {
  const safe = Math.max(0, Math.floor(Number.isFinite(totalSecs) ? totalSecs : 0));
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor(safe % 3600 / 60);
  const secs = safe % 60;
  if (hours > 0) {
    return `${hours}h ${String(mins).padStart(2, "0")}m`;
  }
  if (mins > 0) {
    return `${mins}m ${String(secs).padStart(2, "0")}s`;
  }
  return `${secs}s`;
}
function effectiveActiveSecs(task, nowMs = Date.now()) {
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
function formatDueLabel(dueAtMs, nowMs = Date.now()) {
  if (typeof dueAtMs !== "number" || !Number.isFinite(dueAtMs)) {
    return null;
  }
  const deltaMs = dueAtMs - nowMs;
  const overdue = deltaMs < 0;
  const absMins = Math.floor(Math.abs(deltaMs) / 60000);
  const absHours = Math.floor(absMins / 60);
  const absDays = Math.floor(absHours / 24);
  let span;
  if (absMins < 60) {
    span = `${Math.max(1, absMins)}m`;
  } else if (absHours < 48) {
    span = `${absHours}h`;
  } else {
    span = `${absDays}d`;
  }
  return {
    text: overdue ? `Overdue ${span}` : `Due ${span}`,
    overdue
  };
}
function buildProjectHierarchyLabels(spaces, projects) {
  const spaceById = new Map(spaces.map((s) => [s.id, s]));
  const projectById = new Map(projects.map((p) => [p.id, p]));
  const out = new Map;
  for (const proj of projects) {
    const chain = [];
    const visited = new Set;
    let cur = proj;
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
function computeGraphLayout(nodes, edges) {
  const count = nodes.length;
  const layoutNodes = nodes.map((n, i) => {
    const angle = i * 2.399963229728653;
    const radius = i === 0 && count > 3 ? 20 : 85 + Math.sqrt(i + 1) * 48;
    return {
      ...n,
      x: Math.cos(angle) * radius,
      y: Math.sin(angle) * radius,
      vx: 0,
      vy: 0
    };
  });
  const byId = new Map(layoutNodes.map((n) => [n.id, n]));
  const REST = 92;
  for (let iter = 0;iter < 160; iter++) {
    for (let i = 0;i < layoutNodes.length; i++) {
      for (let j = i + 1;j < layoutNodes.length; j++) {
        const a = layoutNodes[i];
        const b = layoutNodes[j];
        const dx = a.x - b.x || 0.1;
        const dy = a.y - b.y || 0.1;
        const d2 = dx * dx + dy * dy + 120;
        const f = 14000 / d2;
        const dist = Math.sqrt(d2);
        const fx = dx / dist * f;
        const fy = dy / dist * f;
        a.vx += fx;
        a.vy += fy;
        b.vx -= fx;
        b.vy -= fy;
      }
    }
    for (const e of edges) {
      const a = byId.get(e.from);
      const b = byId.get(e.to);
      if (!a || !b)
        continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.hypot(dx, dy) || 0.1;
      const sf = (dist - REST) * 0.055;
      const fx = dx / dist * sf;
      const fy = dy / dist * sf;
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
      if (n.x < minX)
        minX = n.x;
      if (n.x > maxX)
        maxX = n.x;
      if (n.y < minY)
        minY = n.y;
      if (n.y > maxY)
        maxY = n.y;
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
      height
    };
  }
  return { nodes: layoutNodes, edges: [...edges], viewBox };
}
function joinPortablePath(sep, ...parts) {
  return parts.filter((p) => p.length > 0).map((p, idx) => idx === 0 ? p.replace(/[\\/]+$/, "") : p.replace(/^[\\/]+|[\\/]+$/g, "")).join(sep);
}
function resolveBinaryCandidates(configuredPath, homeDir, platform = "darwin") {
  const exeName = platform === "win32" ? "obsidian-mcp.exe" : "obsidian-mcp";
  const sep = platform === "win32" ? "\\" : "/";
  const raw = [];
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
  const seen = new Set;
  const out = [];
  for (const candidate of raw) {
    if (candidate && !seen.has(candidate)) {
      seen.add(candidate);
      out.push(candidate);
    }
  }
  return out;
}
function slugifyFilename(input) {
  const cleaned = input.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
  return cleaned || "scratchpad-note";
}
function formatNoteRefLabel(notePath) {
  const normalized = notePath.replace(/\\/g, "/");
  const lastSlash = normalized.lastIndexOf("/");
  const base = lastSlash >= 0 ? normalized.slice(lastSlash + 1) : normalized;
  const stripped = base.replace(/\.md$/i, "").trim();
  return stripped || notePath;
}
function splitInlineCodeSegments(text) {
  const segments = [];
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
function extractShortHost(remoteUrl) {
  const raw = (remoteUrl ?? "").trim();
  if (!raw)
    return "hub";
  try {
    const parsed = new URL(raw);
    const hostname = parsed.hostname.trim();
    if (!hostname)
      return "hub";
    if (hostname.toLowerCase().endsWith(".ts.net")) {
      const firstLabel = hostname.split(".")[0]?.trim();
      return firstLabel || "hub";
    }
    return hostname;
  } catch {
    return "hub";
  }
}
function connectionStateGlyph(state) {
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
function formatConnectionBadge(opts) {
  const glyph = connectionStateGlyph(opts.state);
  const vaultName = opts.vaultName?.trim() || undefined;
  if (opts.mode === "remote") {
    const shortHost = extractShortHost(opts.remoteUrl);
    const cleanUrl = (opts.remoteUrl ?? "").trim();
    let safeUrl = "";
    if (cleanUrl) {
      try {
        const parsed = new URL(cleanUrl);
        parsed.username = "";
        parsed.password = "";
        safeUrl = parsed.toString();
      } catch {
        safeUrl = cleanUrl;
      }
    }
    const tooltipParts = ["Remote Streamable HTTP hub"];
    if (safeUrl)
      tooltipParts.push(safeUrl);
    if (vaultName)
      tooltipParts.push(`Vault: ${vaultName}`);
    return {
      mode: "remote",
      shortHost,
      pillText: vaultName ? `\uD83C\uDF10 Remote · ${shortHost} (${vaultName})` : `\uD83C\uDF10 Remote · ${shortHost}`,
      statusBarText: `MCP ${glyph} Remote (${shortHost})`,
      tooltip: tooltipParts.join(" · ")
    };
  }
  return {
    mode: "local",
    shortHost: "",
    pillText: vaultName ? `\uD83D\uDCBB Local · ${vaultName}` : "\uD83D\uDCBB Local",
    statusBarText: `MCP ${glyph} Local`,
    tooltip: vaultName ? `Local obsidian-mcp (stdio) · Vault: ${vaultName}` : "Local obsidian-mcp (stdio)"
  };
}

// src/modals.ts
var import_obsidian = require("obsidian");
class CreateOrEditTaskModal extends import_obsidian.Modal {
  opts;
  titleVal;
  descVal;
  spaceVal;
  projectVal;
  priorityVal;
  statusVal;
  dueVal;
  noteRefVal;
  tagsVal;
  constructor(app, opts) {
    super(app);
    this.opts = opts;
    const t = opts.existing;
    this.titleVal = t?.title ?? "";
    this.descVal = t?.description ?? "";
    this.spaceVal = t?.space_id ?? opts.defaultSpaceId ?? "";
    this.projectVal = t?.project_id ?? opts.defaultProjectId ?? "";
    this.priorityVal = t?.priority ?? "medium";
    this.statusVal = t?.status ?? "todo";
    this.dueVal = t?.due_at_ms ? new Date(t.due_at_ms).toISOString() : "";
    this.noteRefVal = t?.note_ref ?? opts.defaultNotePath ?? "";
    this.tagsVal = (t?.tags ?? []).join(", ");
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle(this.opts.existing ? "Edit Task" : "New Task");
    const projectLabels = buildProjectHierarchyLabels(this.opts.spaces, this.opts.projects);
    let projectDropdownEl = null;
    const rebuildProjectOptions = (selectEl) => {
      while (selectEl.firstChild) {
        selectEl.removeChild(selectEl.firstChild);
      }
      const noneOpt = document.createElement("option");
      noneOpt.value = "";
      noneOpt.textContent = "(No project)";
      selectEl.appendChild(noneOpt);
      const filtered = this.opts.projects.filter((p) => !p.archived && (!this.spaceVal || p.space_id === this.spaceVal));
      for (const proj of filtered) {
        const opt = document.createElement("option");
        opt.value = proj.id;
        opt.textContent = projectLabels.get(proj.id) ?? proj.name;
        selectEl.appendChild(opt);
      }
      if (!filtered.some((p) => p.id === this.projectVal)) {
        this.projectVal = "";
      }
      selectEl.value = this.projectVal;
    };
    new import_obsidian.Setting(contentEl).setName("Title").addText((text) => {
      text.setPlaceholder("What needs doing?").setValue(this.titleVal).onChange((v) => {
        this.titleVal = v;
      });
    });
    new import_obsidian.Setting(contentEl).setName("Description").addTextArea((area) => {
      area.setPlaceholder("Optional notes or acceptance criteria").setValue(this.descVal).onChange((v) => {
        this.descVal = v;
      });
    });
    new import_obsidian.Setting(contentEl).setName("Space").addDropdown((dd) => {
      dd.addOption("", "(Inbox / None)");
      for (const s of this.opts.spaces) {
        if (!s.archived) {
          dd.addOption(s.id, s.name);
        }
      }
      dd.setValue(this.spaceVal);
      dd.onChange((v) => {
        this.spaceVal = v;
        if (projectDropdownEl) {
          rebuildProjectOptions(projectDropdownEl);
        }
      });
    });
    new import_obsidian.Setting(contentEl).setName("Project").addDropdown((dd) => {
      projectDropdownEl = dd.selectEl;
      rebuildProjectOptions(dd.selectEl);
      dd.onChange((v) => {
        this.projectVal = v;
        const proj = this.opts.projects.find((p) => p.id === v);
        if (proj && !this.spaceVal) {
          this.spaceVal = proj.space_id;
        }
      });
    });
    new import_obsidian.Setting(contentEl).setName("Priority").addDropdown((dd) => {
      dd.addOptions({
        low: "Low",
        medium: "Medium",
        high: "High",
        urgent: "Urgent"
      }).setValue(this.priorityVal).onChange((v) => {
        this.priorityVal = v;
      });
    });
    if (!this.opts.existing) {
      new import_obsidian.Setting(contentEl).setName("Initial Status").addDropdown((dd) => {
        dd.addOptions({
          todo: "Todo",
          in_progress: "In Progress",
          blocked: "Blocked",
          done: "Done"
        }).setValue(this.statusVal).onChange((v) => {
          this.statusVal = v;
        });
      });
    }
    new import_obsidian.Setting(contentEl).setName("Due date").setDesc("RFC 3339 timestamp or relative offset (e.g. +2h, +1d, 2026-12-20T17:00:00Z)").addText((text) => text.setPlaceholder("+2d or 2026-12-20T17:00:00Z").setValue(this.dueVal).onChange((v) => {
      this.dueVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Linked note path").addText((text) => text.setPlaceholder("Notes/Design.md").setValue(this.noteRefVal).onChange((v) => {
      this.noteRefVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Tags (comma-separated)").addText((text) => text.setPlaceholder("backend, auth").setValue(this.tagsVal).onChange((v) => {
      this.tagsVal = v;
    }));
    new import_obsidian.Setting(contentEl).addButton((btn) => btn.setButtonText(this.opts.existing ? "Save Changes" : "Create Task").setCta().onClick(async () => {
      const title = this.titleVal.trim();
      if (!title) {
        new import_obsidian.Notice("Task title cannot be empty.");
        return;
      }
      const tags = this.tagsVal.split(",").map((s) => s.trim()).filter((s) => s.length > 0);
      btn.setDisabled(true);
      try {
        if (this.opts.existing) {
          await this.opts.client.updateTask({
            task_id: this.opts.existing.id,
            title,
            description: this.descVal.trim() || undefined,
            priority: this.priorityVal,
            space: this.spaceVal || undefined,
            project: this.projectVal || undefined,
            note_ref: this.noteRefVal.trim() || undefined,
            due_at: this.dueVal.trim() || undefined,
            tags
          });
        } else {
          await this.opts.client.createTask({
            title,
            description: this.descVal.trim() || undefined,
            status: this.statusVal,
            priority: this.priorityVal,
            space: this.spaceVal || undefined,
            project: this.projectVal || undefined,
            note_ref: this.noteRefVal.trim() || undefined,
            due_at: this.dueVal.trim() || undefined,
            tags
          });
        }
        this.close();
        await this.opts.onSaved();
      } catch (err) {
        new import_obsidian.Notice(`Task save failed: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateSpaceModal extends import_obsidian.Modal {
  client;
  onSaved;
  nameVal = "";
  descVal = "";
  constructor(app, client, onSaved) {
    super(app);
    this.client = client;
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Workspace Space");
    new import_obsidian.Setting(contentEl).setName("Name").addText((t) => t.setPlaceholder("Engineering").onChange((v) => {
      this.nameVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Description").addTextArea((a) => a.setPlaceholder("Optional description").onChange((v) => {
      this.descVal = v;
    }));
    new import_obsidian.Setting(contentEl).addButton((btn) => btn.setButtonText("Create Space").setCta().onClick(async () => {
      const name = this.nameVal.trim();
      if (!name) {
        new import_obsidian.Notice("Space name is required.");
        return;
      }
      btn.setDisabled(true);
      try {
        await this.client.createSpace({ name, description: this.descVal.trim() || undefined });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian.Notice(`Failed to create space: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateProjectModal extends import_obsidian.Modal {
  client;
  spaces;
  projects;
  onSaved;
  spaceVal;
  parentVal = "";
  nameVal = "";
  descVal = "";
  includeSubprojectTasks = false;
  constructor(app, client, spaces, projects, defaultSpaceId, onSaved) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.spaceVal = defaultSpaceId || spaces.find((s) => !s.archived)?.id || "";
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Project");
    if (this.spaces.filter((s) => !s.archived).length === 0) {
      contentEl.createDiv({
        cls: "omcp-empty",
        text: "Create a Space first before creating a project."
      });
      return;
    }
    const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
    let parentSelectEl = null;
    const rebuildParents = (selectEl) => {
      while (selectEl.firstChild) {
        selectEl.removeChild(selectEl.firstChild);
      }
      const rootOpt = document.createElement("option");
      rootOpt.value = "";
      rootOpt.textContent = "(Top-level project)";
      selectEl.appendChild(rootOpt);
      for (const proj of this.projects.filter((p) => !p.archived && p.space_id === this.spaceVal)) {
        const opt = document.createElement("option");
        opt.value = proj.id;
        opt.textContent = labels.get(proj.id) ?? proj.name;
        selectEl.appendChild(opt);
      }
      selectEl.value = "";
      this.parentVal = "";
    };
    new import_obsidian.Setting(contentEl).setName("Space").addDropdown((dd) => {
      for (const s of this.spaces) {
        if (!s.archived) {
          dd.addOption(s.id, s.name);
        }
      }
      dd.setValue(this.spaceVal);
      dd.onChange((v) => {
        this.spaceVal = v;
        if (parentSelectEl) {
          rebuildParents(parentSelectEl);
        }
      });
    });
    new import_obsidian.Setting(contentEl).setName("Parent project (optional)").addDropdown((dd) => {
      parentSelectEl = dd.selectEl;
      rebuildParents(dd.selectEl);
      dd.onChange((v) => {
        this.parentVal = v;
      });
    });
    new import_obsidian.Setting(contentEl).setName("Project name").addText((t) => t.setPlaceholder("API v2 Migration").onChange((v) => {
      this.nameVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Description").addTextArea((a) => a.setPlaceholder("Optional scope summary").onChange((v) => {
      this.descVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Include sub-project tasks on board").addToggle((t) => t.setValue(false).onChange((v) => {
      this.includeSubprojectTasks = v;
    }));
    new import_obsidian.Setting(contentEl).addButton((btn) => btn.setButtonText("Create Project").setCta().onClick(async () => {
      const name = this.nameVal.trim();
      if (!this.spaceVal || !name) {
        new import_obsidian.Notice("Space and project name are required.");
        return;
      }
      btn.setDisabled(true);
      try {
        await this.client.createProject({
          space: this.spaceVal,
          name,
          parent_project: this.parentVal || undefined,
          description: this.descVal.trim() || undefined,
          include_subproject_tasks: this.includeSubprojectTasks
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian.Notice(`Failed to create project: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateScratchpadModal extends import_obsidian.Modal {
  client;
  spaces;
  projects;
  onSaved;
  projectVal;
  titleVal = "";
  kindVal = "design_note";
  bodyVal = "";
  tagsVal = "";
  noteRefVal;
  pinVal = false;
  constructor(app, client, spaces, projects, defaultProjectId, defaultNotePath, onSaved) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.projectVal = defaultProjectId || projects.find((p) => !p.archived)?.id || "";
    this.noteRefVal = defaultNotePath ?? "";
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Scratchpad Entry");
    const activeProjects = this.projects.filter((p) => !p.archived);
    if (activeProjects.length === 0) {
      contentEl.createDiv({
        cls: "omcp-empty",
        text: "Create a project before adding scratchpad entries."
      });
      return;
    }
    const labels = buildProjectHierarchyLabels(this.spaces, activeProjects);
    new import_obsidian.Setting(contentEl).setName("Project").addDropdown((dd) => {
      for (const proj of activeProjects) {
        dd.addOption(proj.id, labels.get(proj.id) ?? proj.name);
      }
      dd.setValue(this.projectVal);
      dd.onChange((v) => {
        this.projectVal = v;
      });
    });
    new import_obsidian.Setting(contentEl).setName("Title").addText((t) => t.setPlaceholder("Retry budget tradeoff").onChange((v) => {
      this.titleVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Kind").addDropdown((dd) => dd.addOptions({
      design_note: "Design Note",
      investigation: "Investigation",
      bug_trace: "Bug Trace",
      benchmark: "Benchmark",
      decision: "Decision",
      snippet: "Snippet"
    }).setValue(this.kindVal).onChange((v) => {
      this.kindVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Body (Markdown)").addTextArea((a) => {
      a.inputEl.rows = 6;
      a.setPlaceholder("Working thoughts, findings, or code snippets...").onChange((v) => {
        this.bodyVal = v;
      });
    });
    new import_obsidian.Setting(contentEl).setName("Tags (comma-separated)").addText((t) => t.setPlaceholder("architecture, cache").onChange((v) => {
      this.tagsVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Linked note path").addText((t) => t.setPlaceholder("Notes/Architecture.md").setValue(this.noteRefVal).onChange((v) => {
      this.noteRefVal = v;
    }));
    new import_obsidian.Setting(contentEl).setName("Pin to project brief").addToggle((t) => t.setValue(this.pinVal).onChange((v) => {
      this.pinVal = v;
    }));
    new import_obsidian.Setting(contentEl).addButton((btn) => btn.setButtonText("Save Scratchpad").setCta().onClick(async () => {
      const title = this.titleVal.trim();
      const body = this.bodyVal.trim();
      if (!title || !body || !this.projectVal) {
        new import_obsidian.Notice("Project, title, and body are required.");
        return;
      }
      const proj = this.projects.find((p) => p.id === this.projectVal);
      const tags = this.tagsVal.split(",").map((s) => s.trim()).filter(Boolean);
      const noteRefs = this.noteRefVal.trim() ? [this.noteRefVal.trim()] : undefined;
      btn.setDisabled(true);
      try {
        await this.client.appendScratchpad({
          space: proj?.space_id,
          project: this.projectVal,
          title,
          kind: this.kindVal,
          body,
          tags,
          note_refs: noteRefs,
          pin: this.pinVal
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian.Notice(`Scratchpad save failed: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateReminderModal extends import_obsidian.Modal {
  client;
  projects;
  spaces;
  onSaved;
  messageVal = "";
  triggerType = "at";
  fireAtVal = "+30m";
  notePathVal;
  projectVal = "";
  taskIdVal = "";
  leadMinsVal = "15";
  recurrenceVal = "none";
  constructor(app, client, spaces, projects, defaultNotePath, onSaved) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.notePathVal = defaultNotePath ?? "";
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Reminder");
    new import_obsidian.Setting(contentEl).setName("Message").addText((t) => t.setPlaceholder("Review deploy checklist").onChange((v) => {
      this.messageVal = v;
    }));
    const triggerContainer = contentEl.createDiv();
    const renderTriggerFields = () => {
      triggerContainer.empty();
      if (this.triggerType === "at") {
        new import_obsidian.Setting(triggerContainer).setName("When").setDesc("Relative offset (+15m, +2h) or RFC 3339 timestamp").addText((t) => t.setValue(this.fireAtVal).onChange((v) => {
          this.fireAtVal = v;
        }));
      } else if (this.triggerType === "on_note_read") {
        new import_obsidian.Setting(triggerContainer).setName("Note path").addText((t) => t.setPlaceholder("Notes/Deploy.md").setValue(this.notePathVal).onChange((v) => {
          this.notePathVal = v;
        }));
      } else if (this.triggerType === "on_project_open") {
        const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
        new import_obsidian.Setting(triggerContainer).setName("Project").addDropdown((dd) => {
          dd.addOption("", "(Select project)");
          for (const p of this.projects.filter((x) => !x.archived)) {
            dd.addOption(p.id, labels.get(p.id) ?? p.name);
          }
          dd.setValue(this.projectVal);
          dd.onChange((v) => {
            this.projectVal = v;
          });
        });
      } else if (this.triggerType === "on_task_due") {
        new import_obsidian.Setting(triggerContainer).setName("Task ID").addText((t) => t.setPlaceholder("task_...").setValue(this.taskIdVal).onChange((v) => {
          this.taskIdVal = v;
        }));
        new import_obsidian.Setting(triggerContainer).setName("Lead minutes before due").addText((t) => t.setValue(this.leadMinsVal).onChange((v) => {
          this.leadMinsVal = v;
        }));
      }
    };
    new import_obsidian.Setting(contentEl).setName("Trigger").addDropdown((dd) => dd.addOptions({
      at: "At time",
      on_note_read: "When note is read",
      on_project_open: "When project brief is opened",
      on_task_due: "Before task is due"
    }).setValue(this.triggerType).onChange((v) => {
      this.triggerType = v;
      renderTriggerFields();
    }));
    renderTriggerFields();
    new import_obsidian.Setting(contentEl).setName("Recurrence").addDropdown((dd) => dd.addOptions({
      none: "One-time",
      daily: "Daily",
      weekly: "Weekly"
    }).setValue(this.recurrenceVal).onChange((v) => {
      this.recurrenceVal = v;
    }));
    new import_obsidian.Setting(contentEl).addButton((btn) => btn.setButtonText("Create Reminder").setCta().onClick(async () => {
      const message = this.messageVal.trim();
      if (!message) {
        new import_obsidian.Notice("Reminder message is required.");
        return;
      }
      btn.setDisabled(true);
      try {
        const leadParsed = Number.parseInt(this.leadMinsVal, 10);
        await this.client.createReminder({
          message,
          trigger_type: this.triggerType,
          fire_at: this.triggerType === "at" ? this.fireAtVal.trim() : undefined,
          note_path: this.triggerType === "on_note_read" ? this.notePathVal.trim() : undefined,
          project: this.triggerType === "on_project_open" ? this.projectVal : undefined,
          task_id: this.triggerType === "on_task_due" ? this.taskIdVal.trim() : undefined,
          lead_mins: this.triggerType === "on_task_due" && Number.isFinite(leadParsed) ? leadParsed : undefined,
          recurrence: this.recurrenceVal
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian.Notice(`Failed to create reminder: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

// src/protocol.ts
var SUBSCRIBED_URIS = [
  "obsidian://reminders/due",
  "ui://obsidian-mcp/board",
  "ui://obsidian-mcp/dashboard"
];
function stripUndefined(obj) {
  const clean = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined) {
      clean[k] = v;
    }
  }
  return clean;
}
function extractToolResult(name, res) {
  if (res && res.isError === true) {
    const content = Array.isArray(res.content) ? res.content : [];
    const firstText = content.find((c) => Boolean(c) && typeof c === "object" && typeof c.text === "string");
    throw new Error(firstText?.text || `Tool '${name}' failed`);
  }
  if (res && res.structuredContent !== undefined) {
    return res.structuredContent;
  }
  if (res && Array.isArray(res.content)) {
    const firstText = res.content.find((c) => Boolean(c) && typeof c === "object" && typeof c.text === "string");
    if (firstText) {
      try {
        return JSON.parse(firstText.text);
      } catch {
        return firstText.text;
      }
    }
  }
  return res;
}

class BaseMcpClient {
  state = "disconnected";
  lastError = null;
  notificationHandlers = new Set;
  stateHandlers = new Set;
  getState() {
    return this.state;
  }
  getLastError() {
    return this.lastError;
  }
  onNotification(handler) {
    this.notificationHandlers.add(handler);
    return () => this.notificationHandlers.delete(handler);
  }
  onStateChange(handler) {
    this.stateHandlers.add(handler);
    return () => this.stateHandlers.delete(handler);
  }
  setState(next, err = null) {
    this.state = next;
    this.lastError = err;
    for (const h of this.stateHandlers) {
      try {
        h(next, err);
      } catch {}
    }
  }
  emitNotification(ev) {
    for (const h of this.notificationHandlers) {
      try {
        h(ev);
      } catch {}
    }
  }
  vaultStats() {
    return this.callTool("vault_overview", { mode: "stats" });
  }
  searchVault(params) {
    return this.callTool("search_vault", {
      query: params.query,
      mode: params.mode ?? "hybrid",
      folder: params.folder || undefined,
      limit: params.limit ?? 30,
      include_snippets: true
    });
  }
  queryGraph(params) {
    return this.callTool("query_graph", params);
  }
  listSpaces(includeArchived = false) {
    return this.callTool("workspace_query", {
      action: "list_spaces",
      include_archived: includeArchived
    });
  }
  listProjects(params) {
    return this.callTool("workspace_query", {
      action: "list_projects",
      space: params?.space,
      parent: params?.parent,
      include_archived: params?.include_archived ?? false
    });
  }
  projectBrief(params) {
    return this.callTool("workspace_query", {
      action: "project_brief",
      project: params.project,
      space: params.space
    });
  }
  listScratchpads(params) {
    return this.callTool("workspace_query", {
      action: "list_scratchpads",
      space: params?.space,
      project: params?.project,
      kind: params?.kind,
      limit: params?.limit ?? 100
    });
  }
  readScratchpad(scratchpadId) {
    return this.callTool("workspace_query", {
      action: "read_scratchpad",
      scratchpad_id: scratchpadId
    });
  }
  storeStats() {
    return this.callTool("workspace_query", {
      action: "store_stats"
    });
  }
  listTasks(params) {
    return this.callTool("tasks_and_reminders", {
      action: "list_tasks",
      space: params?.space,
      project: params?.project,
      status: params?.status,
      priority: params?.priority,
      limit: params?.limit ?? 200
    });
  }
  listReminders(limit = 100) {
    return this.callTool("tasks_and_reminders", {
      action: "list_reminders",
      limit
    });
  }
  dueReminders(limit = 50) {
    return this.callTool("tasks_and_reminders", {
      action: "due_reminders",
      limit
    });
  }
  dailyBriefing() {
    return this.callTool("tasks_and_reminders", {
      action: "daily_briefing"
    });
  }
  createSpace(params) {
    return this.callTool("manage_workspace", {
      action: "create_space",
      name: params.name,
      description: params.description || undefined
    });
  }
  createProject(params) {
    return this.callTool("manage_workspace", {
      action: "create_project",
      space: params.space,
      name: params.name,
      parent_project: params.parent_project || undefined,
      description: params.description || undefined,
      include_subproject_tasks: params.include_subproject_tasks
    });
  }
  appendScratchpad(params) {
    return this.callTool("manage_workspace", {
      action: "append_scratchpad",
      space: params.space || undefined,
      project: params.project,
      title: params.title,
      kind: params.kind ?? "design_note",
      body: params.body,
      tags: params.tags,
      note_refs: params.note_refs,
      pin: params.pin ?? false
    });
  }
  pinScratchpad(scratchpadId, pin) {
    return this.callTool("manage_workspace", {
      action: "pin_scratchpad",
      scratchpad_id: scratchpadId,
      pin
    });
  }
  promoteScratchpad(scratchpadId, destNotePath, section) {
    return this.callTool("manage_workspace", {
      action: "promote_scratchpad",
      scratchpad_id: scratchpadId,
      dest_note_path: destNotePath,
      section: section || undefined
    });
  }
  syncProjections() {
    return this.callTool("manage_workspace", {
      action: "sync_projections"
    });
  }
  createTask(params) {
    return this.callTool("manage_tasks", {
      action: "create_task",
      title: params.title,
      description: params.description || undefined,
      status: params.status ?? "todo",
      priority: params.priority ?? "medium",
      space: params.space || undefined,
      project: params.project || undefined,
      note_ref: params.note_ref || undefined,
      due_at: params.due_at || undefined,
      tags: params.tags && params.tags.length > 0 ? params.tags : undefined
    });
  }
  updateTask(params) {
    return this.callTool("manage_tasks", {
      action: "update_task",
      task_id: params.task_id,
      title: params.title,
      description: params.description,
      priority: params.priority,
      space: params.space,
      project: params.project,
      note_ref: params.note_ref,
      due_at: params.due_at,
      tags: params.tags
    });
  }
  transitionTask(taskId, status, transitionNote) {
    return this.callTool("manage_tasks", {
      action: "transition_task",
      task_id: taskId,
      status,
      transition_note: transitionNote || undefined
    });
  }
  logTime(taskId, secs) {
    return this.callTool("manage_tasks", {
      action: "log_time",
      task_id: taskId,
      secs
    });
  }
  deleteTask(taskId) {
    return this.callTool("manage_tasks", {
      action: "delete_task",
      task_id: taskId
    });
  }
  createReminder(params) {
    return this.callTool("manage_reminders", {
      action: "create_reminder",
      message: params.message,
      trigger_type: params.trigger_type,
      fire_at: params.fire_at || undefined,
      note_path: params.note_path || undefined,
      project: params.project || undefined,
      task_id: params.task_id || undefined,
      lead_mins: params.lead_mins,
      recurrence: params.recurrence ?? "none",
      every_hours: params.every_hours
    });
  }
  snoozeReminder(reminderId, snoozeMins) {
    return this.callTool("manage_reminders", {
      action: "snooze_reminder",
      reminder_id: reminderId,
      snooze_mins: snoozeMins
    });
  }
  dismissReminder(reminderId) {
    return this.callTool("manage_reminders", {
      action: "dismiss_reminder",
      reminder_id: reminderId
    });
  }
  deleteReminder(reminderId) {
    return this.callTool("manage_reminders", {
      action: "delete_reminder",
      reminder_id: reminderId
    });
  }
}
var MAX_STDOUT_BUFFER_BYTES = 16 * 1024 * 1024;
var MAX_STDERR_CHARS = 8000;
function lazyNodeRequire(mod) {
  const g = globalThis;
  const reqFn = require;
  if (typeof reqFn !== "function") {
    throw new Error(`Local stdio mode requires Desktop Obsidian/Node ('${mod}' unavailable). Switch Connection Mode to 'remote'.`);
  }
  return reqFn(mod);
}
function isExecutableCandidate(candidate, fsMod) {
  if (!candidate.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(candidate)) {
    return true;
  }
  try {
    return fsMod.statSync(candidate).isFile();
  } catch {
    return false;
  }
}

class McpStdioClient extends BaseMcpClient {
  options;
  proc = null;
  startPromise = null;
  nextId = 1;
  stdoutBuf = "";
  stderrTail = "";
  pending = new Map;
  constructor(options) {
    super();
    this.options = {
      binaryPath: options.binaryPath,
      vaultPath: options.vaultPath,
      autoSyncProjections: options.autoSyncProjections ?? true,
      modelDir: options.modelDir ?? "",
      requestTimeoutMs: options.requestTimeoutMs ?? 30000
    };
  }
  getStderrTail() {
    return this.stderrTail;
  }
  async start() {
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
  async startInternal() {
    await this.stop();
    this.setState("connecting", null);
    const cp = lazyNodeRequire("child_process");
    const fsMod = lazyNodeRequire("fs");
    const osMod = lazyNodeRequire("os");
    const candidates = resolveBinaryCandidates(this.options.binaryPath, osMod.homedir(), osMod.platform());
    const executable = candidates.find((c) => isExecutableCandidate(c, fsMod)) ?? (this.options.binaryPath.trim() || "obsidian-mcp");
    const args = ["--vault", this.options.vaultPath];
    if (!this.options.autoSyncProjections) {
      args.push("--no-projections");
    }
    const modelDir = this.options.modelDir.trim();
    if (modelDir.length > 0) {
      args.push("--model-dir", modelDir);
    }
    const child = cp.spawn(executable, args, {
      stdio: ["pipe", "pipe", "pipe"],
      shell: false
    });
    this.proc = child;
    this.stdoutBuf = "";
    this.stderrTail = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      this.handleStdoutChunk(chunk);
    });
    child.stderr.on("data", (chunk) => {
      this.stderrTail = (this.stderrTail + chunk).slice(-MAX_STDERR_CHARS);
    });
    const spawnFailed = new Promise((_, reject) => {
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
          version: "0.2.0"
        }
      });
      this.sendNotification("notifications/initialized", {});
      this.setState("connected", null);
      for (const uri of SUBSCRIBED_URIS) {
        try {
          await this.request("resources/subscribe", { uri });
        } catch {}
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
  handleStdoutChunk(chunk) {
    this.stdoutBuf += chunk;
    if (this.stdoutBuf.length > MAX_STDOUT_BUFFER_BYTES) {
      this.stdoutBuf = "";
      this.rejectAllPending(new Error("MCP stdout buffer exceeded 16 MiB limit"));
      this.stop();
      this.setState("error", "MCP response exceeded 16 MiB buffer limit");
      return;
    }
    let nlIndex = this.stdoutBuf.indexOf(`
`);
    while (nlIndex !== -1) {
      const line = this.stdoutBuf.slice(0, nlIndex).trim();
      this.stdoutBuf = this.stdoutBuf.slice(nlIndex + 1);
      if (line.length > 0) {
        this.handleJsonLine(line);
      }
      nlIndex = this.stdoutBuf.indexOf(`
`);
    }
  }
  handleJsonLine(line) {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (typeof msg.id === "number") {
      const pending = this.pending.get(msg.id);
      if (!pending)
        return;
      this.pending.delete(msg.id);
      clearTimeout(pending.timer);
      if (msg.error && typeof msg.error === "object") {
        const errObj = msg.error;
        const message = typeof errObj.message === "string" ? errObj.message : `MCP error calling ${pending.method}`;
        pending.reject(new Error(message));
      } else {
        pending.resolve(msg.result);
      }
      return;
    }
    if (typeof msg.method === "string") {
      const params = msg.params && typeof msg.params === "object" ? msg.params : {};
      this.emitNotification({ method: msg.method, params });
    }
  }
  rejectAllPending(err) {
    for (const [id, entry] of this.pending.entries()) {
      this.pending.delete(id);
      clearTimeout(entry.timer);
      entry.reject(err);
    }
  }
  sendNotification(method, params) {
    if (!this.proc || !this.proc.stdin.writable)
      return;
    const payload = JSON.stringify({ jsonrpc: "2.0", method, params });
    this.proc.stdin.write(`${payload}
`);
  }
  async request(method, params) {
    if (!this.proc || !this.proc.stdin.writable) {
      throw new Error("obsidian-mcp process is not running");
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: "2.0", id, method, params });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request '${method}' timed out after ${this.options.requestTimeoutMs}ms`));
      }, this.options.requestTimeoutMs);
      this.pending.set(id, {
        resolve,
        reject,
        timer,
        method
      });
      this.proc?.stdin.write(`${payload}
`, (writeErr) => {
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
  async callTool(name, args = {}) {
    if (this.state !== "connected") {
      await this.start();
    }
    const res = await this.request("tools/call", {
      name,
      arguments: stripUndefined(args)
    });
    return extractToolResult(name, res);
  }
  async stop() {
    const child = this.proc;
    this.proc = null;
    this.setState("disconnected", null);
    this.rejectAllPending(new Error("obsidian-mcp client stopped"));
    if (!child)
      return;
    await new Promise((resolve) => {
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
        } catch {}
        done();
      }, 1500);
      child.once("exit", done);
      try {
        child.stdin.end();
      } catch {}
      try {
        child.kill("SIGTERM");
      } catch {
        done();
      }
    });
  }
}
function getHeaderCI(headers, name) {
  const lower = name.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === lower) {
      return v;
    }
  }
  return;
}
function tryLoadObsidianRequestUrl() {
  try {
    const g = globalThis;
    const reqFn = require;
    if (typeof reqFn === "function") {
      const mod = reqFn("obsidian");
      if (mod && typeof mod.requestUrl === "function") {
        return mod.requestUrl;
      }
    }
  } catch {}
  return null;
}
function validateRemoteServerUrl(rawUrl) {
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
    const isLoopback = after.startsWith("localhost") || after.startsWith("127.0.0.1") || after.startsWith("[::1]");
    if (isLoopback) {
      return trimmed;
    }
    throw new Error("Remote MCP URL must use https:// (Tailscale Serve / Caddy) unless pointing at localhost.");
  }
  throw new Error("Remote MCP URL must begin with https:// (or http://127.0.0.1).");
}

class McpHttpClient extends BaseMcpClient {
  serverUrl;
  authToken;
  requestTimeoutMs;
  customRequestFn;
  sessionId = null;
  nextId = 1;
  startPromise = null;
  stopped = true;
  sseAbort = null;
  constructor(options) {
    super();
    this.serverUrl = validateRemoteServerUrl(options.serverUrl);
    this.authToken = options.authToken.trim();
    this.requestTimeoutMs = options.requestTimeoutMs ?? 30000;
    this.customRequestFn = options.customRequestFn;
  }
  async start() {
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
  async startInternal() {
    this.stopped = false;
    this.sessionId = null;
    this.closeSse();
    this.setState("connecting", null);
    try {
      const initId = this.nextId++;
      const initResp = await this.sendHttp({
        url: this.serverUrl,
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Accept: "application/json, text/event-stream",
          Authorization: `Bearer ${this.authToken}`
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
              version: "0.2.0"
            }
          }
        })
      });
      if (initResp.status === 401 || initResp.status === 403) {
        throw new Error(`HTTP ${initResp.status}: authentication or host check failed`);
      }
      if (initResp.status < 200 || initResp.status >= 300) {
        throw new Error(`HTTP ${initResp.status} initializing session: ${initResp.text}`);
      }
      const sid = getHeaderCI(initResp.headers, "mcp-session-id");
      if (!sid) {
        throw new Error("Server omitted required Mcp-Session-Id response header");
      }
      this.sessionId = sid;
      const parsedInit = JSON.parse(initResp.text);
      if (parsedInit.error && typeof parsedInit.error === "object") {
        const msg = parsedInit.error.message ?? "initialize failed";
        throw new Error(msg);
      }
      await this.sendHttp({
        url: this.serverUrl,
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${this.authToken}`,
          "Mcp-Session-Id": sid
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          method: "notifications/initialized",
          params: {}
        })
      });
      this.setState("connected", null);
      for (const uri of SUBSCRIBED_URIS) {
        try {
          await this.rpcRequest("resources/subscribe", { uri }, false);
        } catch {}
      }
      this.openSseLoop();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.sessionId = null;
      this.setState("error", msg);
      throw err;
    }
  }
  closeSse() {
    if (this.sseAbort) {
      this.sseAbort.abort();
      this.sseAbort = null;
    }
  }
  openSseLoop() {
    if (this.stopped || !this.sessionId || typeof fetch !== "function") {
      return;
    }
    this.closeSse();
    const ac = new AbortController;
    this.sseAbort = ac;
    const sid = this.sessionId;
    (async () => {
      let attempt = 0;
      while (!this.stopped && !ac.signal.aborted && this.sessionId === sid) {
        try {
          const resp = await fetch(this.serverUrl, {
            method: "GET",
            headers: {
              Accept: "text/event-stream",
              Authorization: `Bearer ${this.authToken}`,
              "Mcp-Session-Id": sid
            },
            signal: ac.signal
          });
          if (!resp.ok || !resp.body) {
            break;
          }
          attempt = 0;
          const reader = resp.body.getReader();
          const decoder = new TextDecoder;
          let buf = "";
          while (!ac.signal.aborted && !this.stopped) {
            const { done, value } = await reader.read();
            if (done)
              break;
            buf += decoder.decode(value, { stream: true });
            let sepIdx = buf.indexOf(`

`);
            while (sepIdx !== -1) {
              const rawEvent = buf.slice(0, sepIdx);
              buf = buf.slice(sepIdx + 2);
              this.handleSseFrame(rawEvent);
              sepIdx = buf.indexOf(`

`);
            }
          }
        } catch {
          if (ac.signal.aborted || this.stopped)
            break;
        }
        attempt += 1;
        if (attempt >= 3 || ac.signal.aborted || this.stopped)
          break;
        await new Promise((r) => setTimeout(r, 1000 * attempt));
      }
    })();
  }
  handleSseFrame(frame) {
    const dataLines = [];
    for (const rawLine of frame.split(/\r?\n/)) {
      if (rawLine.startsWith("data:")) {
        dataLines.push(rawLine.slice(5).trimStart());
      }
    }
    if (dataLines.length === 0)
      return;
    const payload = dataLines.join(`
`).trim();
    if (!payload)
      return;
    try {
      const msg = JSON.parse(payload);
      if (typeof msg.method === "string") {
        const params = msg.params && typeof msg.params === "object" ? msg.params : {};
        this.emitNotification({ method: msg.method, params });
      }
    } catch {}
  }
  async sendHttp(req) {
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
        throw: false
      });
      return {
        status: res.status,
        headers: res.headers ?? {},
        text: res.text ?? ""
      };
    }
    const controller = new AbortController;
    const timer = setTimeout(() => controller.abort(), this.requestTimeoutMs);
    try {
      const resp = await fetch(req.url, {
        method: req.method,
        headers: req.headers,
        body: req.body,
        signal: controller.signal
      });
      const hdrs = {};
      resp.headers.forEach((v, k) => {
        hdrs[k.toLowerCase()] = v;
      });
      const text = await resp.text();
      return { status: resp.status, headers: hdrs, text };
    } finally {
      clearTimeout(timer);
    }
  }
  async rpcRequest(method, params, allowReinit = true) {
    if (!this.sessionId || this.state !== "connected") {
      await this.start();
    }
    const id = this.nextId++;
    const resp = await this.sendHttp({
      url: this.serverUrl,
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
        Authorization: `Bearer ${this.authToken}`,
        "Mcp-Session-Id": this.sessionId
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id,
        method,
        params
      })
    });
    if (resp.status === 404 && allowReinit) {
      this.sessionId = null;
      this.setState("connecting", null);
      await this.start();
      return this.rpcRequest(method, params, false);
    }
    if (resp.status === 401 || resp.status === 403) {
      const errMsg = `HTTP ${resp.status}: unauthorized or forbidden host`;
      this.setState("error", errMsg);
      throw new Error(errMsg);
    }
    if (resp.status < 200 || resp.status >= 300) {
      throw new Error(`HTTP ${resp.status} calling ${method}: ${resp.text}`);
    }
    const parsed = JSON.parse(resp.text);
    if (parsed.error && typeof parsed.error === "object") {
      const message = typeof parsed.error.message === "string" ? parsed.error.message : `MCP error calling ${method}`;
      throw new Error(message);
    }
    return parsed.result;
  }
  async callTool(name, args = {}) {
    const res = await this.rpcRequest("tools/call", {
      name,
      arguments: stripUndefined(args)
    });
    return extractToolResult(name, res);
  }
  async stop() {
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
            "Mcp-Session-Id": sid
          }
        });
      } catch {}
    }
  }
}

// src/settings.ts
var import_obsidian2 = require("obsidian");
var DEFAULT_SETTINGS = {
  connectionMode: import_obsidian2.Platform.isDesktopApp ? "local" : "remote",
  remoteUrl: "",
  remoteToken: "",
  binaryPath: "",
  autoSyncProjections: true,
  showReminderToasts: true,
  refreshOnExternalChange: true,
  modelDir: ""
};

class ObsidianMcpSettingTab extends import_obsidian2.PluginSettingTab {
  plugin;
  constructor(app, plugin) {
    super(app, plugin);
    this.plugin = plugin;
  }
  display() {
    const { containerEl } = this;
    containerEl.empty();
    new import_obsidian2.Setting(containerEl).setName("Obsidian MCP Workspace").setHeading();
    if (import_obsidian2.Platform.isDesktopApp) {
      new import_obsidian2.Setting(containerEl).setName("obsidian-mcp binary path").setDesc("Path to the compiled obsidian-mcp executable (pure local stdio). Leave blank to auto-detect on PATH, ~/.cargo/bin, or Homebrew.").addText((text) => text.setPlaceholder("/usr/local/bin/obsidian-mcp").setValue(this.plugin.settings.binaryPath).onChange(async (value) => {
        this.plugin.settings.binaryPath = value.trim();
        await this.plugin.saveSettings();
      }));
      new import_obsidian2.Setting(containerEl).setName("Auto-sync Markdown boards").setDesc("Keep Spaces/_dashboard.md and Spaces/<space>/<project>/_board.md in sync with .obsidian-mcp/store.obsp.").addToggle((toggle) => toggle.setValue(this.plugin.settings.autoSyncProjections).onChange(async (value) => {
        this.plugin.settings.autoSyncProjections = value;
        await this.plugin.saveSettings();
        await this.plugin.reconnectClient().catch(() => {});
      }));
      new import_obsidian2.Setting(containerEl).setName("Local embedding model directory").setDesc("Optional override directory containing model.safetensors, tokenizer.json, and config.json (passed via --model-dir).").addText((text) => text.setPlaceholder("/path/to/model-dir (optional)").setValue(this.plugin.settings.modelDir).onChange(async (value) => {
        this.plugin.settings.modelDir = value.trim();
        await this.plugin.saveSettings();
      }));
    } else {
      containerEl.createDiv({
        cls: "omcp-muted-note",
        text: "Mobile Obsidian connects via Remote Streamable HTTP (https://your-hub.ts.net/mcp)."
      });
      this.renderRemoteFields(containerEl);
    }
    new import_obsidian2.Setting(containerEl).setName("Test & Reconnect").setDesc("Verify connection and fetch live vault stats + Merkle root.").addButton((btn) => btn.setButtonText("Test & Reconnect").setCta().onClick(async () => {
      btn.setDisabled(true);
      btn.setButtonText("Connecting...");
      try {
        const client = await this.plugin.reconnectClient();
        const overview = await client.vaultStats();
        const stats = overview.stats;
        const hashPrefix = (overview.vault_hash ?? "").slice(0, 10) || "n/a";
        new import_obsidian2.Notice(stats ? `Connected to '${stats.vault_name}': ${stats.note_count} notes, hash ${hashPrefix}` : `Connected to obsidian-mcp (hash ${hashPrefix})`, 5000);
        await this.plugin.refreshAllViews();
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        new import_obsidian2.Notice(`obsidian-mcp connection failed: ${msg}`, 7000);
      } finally {
        btn.setDisabled(false);
        btn.setButtonText("Test & Reconnect");
      }
    }));
    new import_obsidian2.Setting(containerEl).setName("Show reminder toast notifications").setDesc("Display native Obsidian notifications when due reminders fire over the MCP session.").addToggle((toggle) => toggle.setValue(this.plugin.settings.showReminderToasts).onChange(async (value) => {
      this.plugin.settings.showReminderToasts = value;
      await this.plugin.saveSettings();
    }));
    new import_obsidian2.Setting(containerEl).setName("Auto-refresh views on external changes").setDesc("Automatically reload open Kanban, Dashboard, and Graph tabs when AI agents or CLI commands update the store.").addToggle((toggle) => toggle.setValue(this.plugin.settings.refreshOnExternalChange).onChange(async (value) => {
      this.plugin.settings.refreshOnExternalChange = value;
      await this.plugin.saveSettings();
    }));
    if (import_obsidian2.Platform.isDesktopApp) {
      const detailsEl = containerEl.createEl("details", { cls: "omcp-remote-details" });
      detailsEl.open = this.plugin.settings.connectionMode === "remote";
      detailsEl.createEl("summary", {
        text: "Remote Hub Add-On (Optional — obsidian-mcp-hub)"
      });
      new import_obsidian2.Setting(detailsEl).setName("Use Remote Hub (Streamable HTTP)").setDesc("Connect to an external obsidian-mcp-hub server instead of spawning local obsidian-mcp over stdio.").addToggle((toggle) => toggle.setValue(this.plugin.settings.connectionMode === "remote").onChange(async (value) => {
        this.plugin.settings.connectionMode = value ? "remote" : "local";
        await this.plugin.saveSettings();
        this.display();
      }));
      this.renderRemoteFields(detailsEl);
    }
  }
  renderRemoteFields(parentEl) {
    new import_obsidian2.Setting(parentEl).setName("Remote MCP server URL").setDesc("HTTPS endpoint exposed via Tailscale Serve or reverse proxy (e.g. https://mac-mini.tailnet.ts.net/mcp).").addText((text) => text.setPlaceholder("https://mac-mini.tailnet.ts.net/mcp").setValue(this.plugin.settings.remoteUrl).onChange(async (value) => {
      this.plugin.settings.remoteUrl = value.trim();
      await this.plugin.saveSettings();
    }));
    new import_obsidian2.Setting(parentEl).setName("Bearer auth token").setDesc("Secret token generated via 'obsidian-mcp-hub daemon token'.").addText((text) => {
      text.inputEl.type = "password";
      text.setPlaceholder("omcp_...").setValue(this.plugin.settings.remoteToken).onChange(async (value) => {
        this.plugin.settings.remoteToken = value.trim();
        await this.plugin.saveSettings();
      });
    });
  }
}

// src/views/dashboard_view.ts
var import_obsidian3 = require("obsidian");
var VIEW_TYPE_DASHBOARD = "obsidian-mcp-dashboard";

class WorkspaceDashboardView extends import_obsidian3.ItemView {
  plugin;
  activeTab = "today";
  vaultStats = null;
  storeStats = null;
  briefing = null;
  spaces = [];
  projects = [];
  reminders = [];
  searchQuery = "";
  searchMode = "hybrid";
  searchFolder = "";
  searchHits = [];
  searchTotal = 0;
  searchUsedSemantic = false;
  searchDebounce = null;
  selectedProjectId = "";
  projectBrief = null;
  expandedScratchpads = new Map;
  errorMessage = null;
  isLoading = false;
  constructor(leaf, plugin) {
    super(leaf);
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE_DASHBOARD;
  }
  getDisplayText() {
    return "MCP Workspace Dashboard";
  }
  getIcon() {
    return "layout-dashboard";
  }
  async onOpen() {
    this.addAction("refresh-cw", "Refresh dashboard", () => {
      this.refresh();
    });
    this.registerInterval(window.setInterval(() => {
      this.tickActiveTimers();
    }, 1000));
    await this.refresh();
  }
  async onClose() {
    if (this.searchDebounce) {
      clearTimeout(this.searchDebounce);
      this.searchDebounce = null;
    }
    this.contentEl.empty();
  }
  async refresh() {
    if (this.isLoading)
      return;
    this.isLoading = true;
    this.errorMessage = null;
    try {
      const client = await this.plugin.ensureClient();
      const [overviewRes, storeRes, briefingRes, spacesRes, projectsRes, remindersRes] = await Promise.all([
        client.vaultStats(),
        client.storeStats(),
        client.dailyBriefing(),
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
        client.listReminders(100)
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
          const briefRes = await client.projectBrief({ project: match.id, space: match.space_id });
          this.projectBrief = briefRes.brief ?? null;
        } else {
          this.selectedProjectId = "";
          this.projectBrief = null;
        }
      }
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
    }
  }
  tickActiveTimers() {
    const now = Date.now();
    const els = this.contentEl.querySelectorAll("[data-dash-timer-task-id]");
    els.forEach((el) => {
      const taskId = el.getAttribute("data-dash-timer-task-id");
      if (!taskId)
        return;
      const task = this.briefing?.in_progress_tasks.find((t) => t.id === taskId);
      if (!task)
        return;
      el.textContent = `⏱ ${formatDurationSecs(effectiveActiveSecs(task, now))}`;
    });
  }
  render() {
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-dashboard-root");
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({
      cls: "omcp-title-text",
      text: this.vaultStats ? `Workspace: ${this.vaultStats.vault_name}` : "Workspace Dashboard"
    });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip }
    });
    if (this.vaultStats) {
      titleWrap.createSpan({
        cls: "omcp-badge omcp-badge-muted",
        text: this.vaultStats.semantic_enabled ? `Semantic: ${this.vaultStats.model_id}` : "BM25F + Graph"
      });
      titleWrap.createSpan({
        cls: "omcp-badge omcp-badge-muted",
        text: `Hash ${this.vaultStats.vault_hash.slice(0, 8)}`
      });
    }
    const headerActions = header.createDiv({ cls: "omcp-toolbar-controls" });
    const syncBtn = headerActions.createEl("button", { cls: "omcp-btn", text: "Sync Boards" });
    syncBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => c.syncProjections()).then((res) => {
        const sync = res.projection_sync;
        new import_obsidian3.Notice(sync ? `Synced ${sync.reconciled_tasks} task(s), ${sync.files_written} file(s).` : "Projections synced.");
        return this.plugin.refreshAllViews();
      });
    });
    const refreshBtn = headerActions.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Refresh" });
    refreshBtn.addEventListener("click", () => {
      this.refresh();
    });
    if (this.errorMessage) {
      root.createDiv({ cls: "omcp-error-banner", text: `MCP Error: ${this.errorMessage}` });
    }
    const kpiGrid = root.createDiv({ cls: "omcp-kpi-grid" });
    const addKpi = (label, value) => {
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
    const tabBar = root.createDiv({ cls: "omcp-tabs" });
    const tabs = [
      { id: "today", label: "Today" },
      { id: "search", label: "Search" },
      { id: "workspace", label: "Workspace & Scratchpads" },
      { id: "reminders", label: `Reminders (${this.reminders.filter((r) => !r.deleted && r.status !== "dismissed").length})` }
    ];
    for (const tab of tabs) {
      const btn = tabBar.createEl("button", {
        cls: this.activeTab === tab.id ? "omcp-tab omcp-tab-active" : "omcp-tab",
        text: tab.label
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
  renderTodayTab(container) {
    const grid = container.createDiv({ cls: "omcp-two-col" });
    const left = grid.createDiv({ cls: "omcp-panel" });
    const right = grid.createDiv({ cls: "omcp-panel" });
    const nowMs = Date.now();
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
          text: `⏱ ${formatDurationSecs(effectiveActiveSecs(task, nowMs))}`
        });
        timer.setAttr("data-dash-timer-task-id", task.id);
        const acts = row.createDiv({ cls: "omcp-row-actions" });
        const pauseBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Pause" });
        pauseBtn.addEventListener("click", () => {
          this.transitionTask(task.id, "todo");
        });
        const doneBtn = acts.createEl("button", { cls: "omcp-btn-xs omcp-btn-success", text: "Done" });
        doneBtn.addEventListener("click", () => {
          this.transitionTask(task.id, "done");
        });
      }
    }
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
          text: task.priority
        });
        const due = formatDueLabel(task.due_at_ms, nowMs);
        if (due) {
          meta.createSpan({
            cls: due.overdue ? "omcp-chip omcp-chip-danger" : "omcp-chip omcp-chip-warn",
            text: due.text
          });
        }
        if (task.note_ref) {
          const link = meta.createEl("button", {
            cls: "omcp-chip omcp-chip-link",
            text: `\uD83D\uDCC4 ${formatNoteRefLabel(task.note_ref)}`,
            attr: { title: `Open ${task.note_ref}` }
          });
          link.addEventListener("click", () => {
            this.app.workspace.openLinkText(task.note_ref, "", false);
          });
        }
        const acts = row.createDiv({ cls: "omcp-row-actions" });
        const startBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Start" });
        startBtn.addEventListener("click", () => {
          this.transitionTask(task.id, "in_progress");
        });
      }
    }
    right.createEl("h3", { cls: "omcp-section-title", text: "Due Reminders" });
    const dueRem = this.briefing?.due_reminders ?? [];
    if (dueRem.length === 0) {
      right.createDiv({ cls: "omcp-empty", text: "All clear — no due reminders." });
    } else {
      for (const rem of dueRem) {
        this.renderReminderRow(right, rem);
      }
    }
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
  renderSearchTab(container) {
    const bar = container.createDiv({ cls: "omcp-search-bar" });
    const input = bar.createEl("input", {
      cls: "omcp-input omcp-search-input",
      attr: { type: "search", placeholder: "Search vault (hybrid BM25F + embeddings + graph)..." }
    });
    input.value = this.searchQuery;
    const modeSel = bar.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["hybrid", "Hybrid (RRF)"],
      ["bm25", "BM25F (Lexical)"],
      ["semantic", "Semantic (Vectors)"]
    ]) {
      const opt = modeSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    modeSel.value = this.searchMode;
    const folderInput = bar.createEl("input", {
      cls: "omcp-input",
      attr: { type: "text", placeholder: "Folder filter (optional)" }
    });
    folderInput.value = this.searchFolder;
    const searchBtn = bar.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Search" });
    const resultsEl = container.createDiv({ cls: "omcp-search-results" });
    this.renderSearchResults(resultsEl);
    const triggerSearch = (immediate = false) => {
      this.searchQuery = input.value;
      this.searchMode = modeSel.value;
      this.searchFolder = folderInput.value.trim();
      if (this.searchDebounce)
        clearTimeout(this.searchDebounce);
      const delay = immediate ? 0 : 240;
      this.searchDebounce = setTimeout(() => {
        this.executeSearch(resultsEl);
      }, delay);
    };
    input.addEventListener("input", () => triggerSearch(false));
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter")
        triggerSearch(true);
    });
    modeSel.addEventListener("change", () => triggerSearch(true));
    folderInput.addEventListener("change", () => triggerSearch(true));
    searchBtn.addEventListener("click", () => triggerSearch(true));
  }
  async executeSearch(resultsEl) {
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
        limit: 30
      });
      this.searchHits = res.hits;
      this.searchTotal = res.total_candidates;
      this.searchUsedSemantic = res.used_semantic;
      this.renderSearchResults(resultsEl);
    } catch (err) {
      resultsEl.empty();
      resultsEl.createDiv({
        cls: "omcp-error-banner",
        text: `Search failed: ${err instanceof Error ? err.message : String(err)}`
      });
    }
  }
  renderSearchResults(resultsEl) {
    resultsEl.empty();
    if (this.searchHits.length === 0) {
      resultsEl.createDiv({
        cls: "omcp-empty",
        text: this.searchQuery.trim() ? "No matching notes found." : "Type a query to search your vault."
      });
      return;
    }
    resultsEl.createDiv({
      cls: "omcp-search-summary",
      text: `Showing ${this.searchHits.length} of ${this.searchTotal} candidate(s) (${this.searchUsedSemantic ? "semantic + lexical" : "lexical + graph"})`
    });
    for (const hit of this.searchHits) {
      const card = resultsEl.createDiv({ cls: "omcp-search-card" });
      const top = card.createDiv({ cls: "omcp-search-card-top" });
      const linkBtn = top.createEl("button", {
        cls: "omcp-link-title",
        text: hit.title || hit.rel_path
      });
      const openTarget = hit.heading_path ? `${hit.rel_path}#${hit.heading_path.split(" > ").pop()}` : hit.rel_path;
      linkBtn.addEventListener("click", () => {
        this.app.workspace.openLinkText(openTarget, "", false);
      });
      const badges = top.createDiv({ cls: "omcp-row-meta" });
      badges.createSpan({
        cls: `omcp-badge omcp-conf-${hit.confidence}`,
        text: `${hit.confidence} (${hit.score.toFixed(3)})`
      });
      badges.createSpan({ cls: "omcp-badge omcp-badge-muted", text: hit.doc_kind });
      card.createDiv({
        cls: "omcp-search-path",
        text: hit.heading_path ? `${hit.rel_path} › ${hit.heading_path}` : hit.rel_path
      });
      if (hit.snippet) {
        card.createDiv({ cls: "omcp-search-snippet", text: hit.snippet });
      }
    }
  }
  renderWorkspaceTab(container) {
    const actionsRow = container.createDiv({ cls: "omcp-subtoolbar" });
    const newSpaceBtn = actionsRow.createEl("button", { cls: "omcp-btn", text: "+ Space" });
    newSpaceBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        new CreateSpaceModal(this.app, c, () => this.plugin.refreshAllViews()).open();
      });
    });
    const newProjBtn = actionsRow.createEl("button", { cls: "omcp-btn", text: "+ Project" });
    newProjBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        const curProj = this.projects.find((p) => p.id === this.selectedProjectId);
        new CreateProjectModal(this.app, c, this.spaces, this.projects, curProj?.space_id, () => this.plugin.refreshAllViews()).open();
      });
    });
    const newPadBtn = actionsRow.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ Scratchpad"
    });
    newPadBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        const activeFile = this.app.workspace.getActiveFile()?.path;
        new CreateScratchpadModal(this.app, c, this.spaces, this.projects, this.selectedProjectId || undefined, activeFile, () => this.plugin.refreshAllViews()).open();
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
            cls: proj.id === this.selectedProjectId ? "omcp-proj-item omcp-proj-item-active" : "omcp-proj-item",
            text: labels.get(proj.id)?.replace(`${sp.name} / `, "") ?? proj.name
          });
          item.addEventListener("click", () => {
            this.selectedProjectId = proj.id;
            this.loadProjectBrief(proj.id, proj.space_id);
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
      text: `${brief.space.name} / ${brief.project.name}`
    });
    const openKanbanBtn = briefHead.createEl("button", {
      cls: "omcp-btn",
      text: "Open in Kanban"
    });
    openKanbanBtn.addEventListener("click", () => {
      this.plugin.activateKanban({ space: brief.space.id, project: brief.project.id });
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
          text: `${sub.name} (${sub.open_tasks_count} open)`
        });
        chip.addEventListener("click", () => {
          this.selectedProjectId = sub.id;
          this.loadProjectBrief(sub.id, brief.space.id);
        });
      }
    }
    detail.createEl("h4", {
      cls: "omcp-subsection-title",
      text: `Open Tasks (${brief.active_tasks.length})`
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
      text: `Scratchpads (~${brief.total_scratchpad_tokens} tokens)`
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
  renderScratchpadItem(container, pad, projectPathSlug) {
    const card = container.createDiv({ cls: "omcp-pad-card" });
    const top = card.createDiv({ cls: "omcp-pad-top" });
    const titleBtn = top.createEl("button", {
      cls: "omcp-link-title",
      text: `${pad.pin ? "\uD83D\uDCCC " : ""}${pad.title}`
    });
    const badges = top.createDiv({ cls: "omcp-row-meta" });
    badges.createSpan({ cls: "omcp-badge", text: pad.kind });
    badges.createSpan({ cls: "omcp-badge omcp-badge-muted", text: `${pad.token_estimate} tok` });
    const pinBtn = badges.createEl("button", {
      cls: "omcp-btn-xs",
      text: pad.pin ? "Unpin" : "Pin"
    });
    pinBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => c.pinScratchpad(pad.id, !pad.pin)).then(() => this.plugin.refreshAllViews());
    });
    const promoteBtn = badges.createEl("button", {
      cls: "omcp-btn-xs",
      text: "Promote"
    });
    promoteBtn.addEventListener("click", () => {
      const folderPrefix = projectPathSlug ? `Spaces/${projectPathSlug}` : "Notes";
      const destPath = `${folderPrefix}/${slugifyFilename(pad.title)}.md`;
      this.plugin.ensureClient().then((c) => c.promoteScratchpad(pad.id, destPath)).then(async (res) => {
        const outPath = res.promoted_note_path ?? destPath;
        new import_obsidian3.Notice(`Promoted scratchpad to ${outPath}`);
        await this.plugin.refreshAllViews();
        await this.app.workspace.openLinkText(outPath, "", false);
      }).catch((err) => {
        new import_obsidian3.Notice(`Promote failed: ${err instanceof Error ? err.message : String(err)}`);
      });
    });
    if (pad.note_refs.length > 0) {
      const refsRow = card.createDiv({ cls: "omcp-chip-row" });
      for (const nr of pad.note_refs) {
        const refBtn = refsRow.createEl("button", {
          cls: "omcp-chip omcp-chip-link",
          text: `\uD83D\uDCC4 ${formatNoteRefLabel(nr)}`,
          attr: { title: `Open ${nr}` }
        });
        refBtn.addEventListener("click", () => {
          this.app.workspace.openLinkText(nr, "", false);
        });
      }
    }
    const bodySlot = card.createDiv({ cls: "omcp-pad-body" });
    const renderBody = (full) => {
      bodySlot.empty();
      if (!full)
        return;
      bodySlot.createEl("pre", { cls: "omcp-pad-pre", text: full.body });
    };
    const cached = this.expandedScratchpads.get(pad.id);
    if (cached)
      renderBody(cached);
    titleBtn.addEventListener("click", () => {
      if (this.expandedScratchpads.has(pad.id)) {
        this.expandedScratchpads.delete(pad.id);
        renderBody(undefined);
        return;
      }
      bodySlot.empty();
      bodySlot.createDiv({ cls: "omcp-muted-note", text: "Loading scratchpad body..." });
      this.plugin.ensureClient().then((c) => c.readScratchpad(pad.id)).then((res) => {
        if (res.scratchpad) {
          this.expandedScratchpads.set(pad.id, res.scratchpad);
          renderBody(res.scratchpad);
        }
      }).catch((err) => {
        bodySlot.empty();
        bodySlot.createDiv({
          cls: "omcp-error-banner",
          text: err instanceof Error ? err.message : String(err)
        });
      });
    });
  }
  renderRemindersTab(container) {
    const actionsRow = container.createDiv({ cls: "omcp-subtoolbar" });
    const addBtn = actionsRow.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ New Reminder"
    });
    addBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        const activeFile = this.app.workspace.getActiveFile()?.path;
        new CreateReminderModal(this.app, c, this.spaces, this.projects, activeFile, () => this.plugin.refreshAllViews()).open();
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
        text: `Dismissed (${archived.length})`
      });
      for (const rem of archived.slice(0, 15)) {
        this.renderReminderRow(container, rem);
      }
    }
  }
  renderReminderRow(container, rem) {
    const row = container.createDiv({ cls: "omcp-list-row" });
    const main = row.createDiv({ cls: "omcp-row-main" });
    main.createDiv({ cls: "omcp-row-title", text: rem.message });
    const meta = main.createDiv({ cls: "omcp-row-meta" });
    meta.createSpan({ cls: "omcp-badge", text: rem.status });
    meta.createSpan({ cls: "omcp-badge omcp-badge-muted", text: rem.trigger.trigger_type });
    if (rem.next_fire_at_ms) {
      meta.createSpan({
        cls: "omcp-chip",
        text: new Date(rem.next_fire_at_ms).toLocaleString()
      });
    }
    if (rem.note_ref) {
      const link = meta.createEl("button", {
        cls: "omcp-chip omcp-chip-link",
        text: `\uD83D\uDCC4 ${formatNoteRefLabel(rem.note_ref)}`,
        attr: { title: `Open ${rem.note_ref}` }
      });
      link.addEventListener("click", () => {
        this.app.workspace.openLinkText(rem.note_ref, "", false);
      });
    }
    const acts = row.createDiv({ cls: "omcp-row-actions" });
    if (rem.status !== "dismissed") {
      const snooze15 = acts.createEl("button", { cls: "omcp-btn-xs", text: "+15m" });
      snooze15.addEventListener("click", () => {
        this.plugin.ensureClient().then((c) => c.snoozeReminder(rem.id, 15)).then(() => this.plugin.refreshAllViews());
      });
      const snooze60 = acts.createEl("button", { cls: "omcp-btn-xs", text: "+1h" });
      snooze60.addEventListener("click", () => {
        this.plugin.ensureClient().then((c) => c.snoozeReminder(rem.id, 60)).then(() => this.plugin.refreshAllViews());
      });
      const dismissBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Dismiss" });
      dismissBtn.addEventListener("click", () => {
        this.plugin.ensureClient().then((c) => c.dismissReminder(rem.id)).then(() => this.plugin.refreshAllViews());
      });
    }
    const delBtn = acts.createEl("button", { cls: "omcp-btn-xs omcp-btn-danger", text: "✕" });
    delBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => c.deleteReminder(rem.id)).then(() => this.plugin.refreshAllViews());
    });
  }
  async loadProjectBrief(projectId, spaceId) {
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.projectBrief({ project: projectId, space: spaceId });
      this.projectBrief = res.brief ?? null;
      this.render();
    } catch (err) {
      new import_obsidian3.Notice(`Failed to load project brief: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async transitionTask(taskId, status) {
    try {
      const client = await this.plugin.ensureClient();
      await client.transitionTask(taskId, status);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian3.Notice(`Task update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}

// src/views/graph_view.ts
var import_obsidian4 = require("obsidian");
var VIEW_TYPE_GRAPH = "obsidian-mcp-graph";
var SVG_NS = "http://www.w3.org/2000/svg";

class GraphExplorerView extends import_obsidian4.ItemView {
  plugin;
  mode = "hubs";
  targetPath = "";
  hops = 1;
  filterText = "";
  graphData = null;
  layoutNodes = [];
  layoutEdges = [];
  baseViewBox = { x: -320, y: -210, width: 640, height: 420 };
  pan = { x: 0, y: 0, scale: 1 };
  hoveredId = null;
  selectedId = null;
  errorMessage = null;
  isLoading = false;
  constructor(leaf, plugin) {
    super(leaf);
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE_GRAPH;
  }
  getDisplayText() {
    return "MCP Graph Explorer";
  }
  getIcon() {
    return "git-fork";
  }
  async openCenter(path, hops = 1) {
    this.mode = "neighborhood";
    this.targetPath = path;
    this.hops = Math.max(1, Math.min(3, hops));
    this.selectedId = path;
    await this.refresh();
  }
  async onOpen() {
    this.addAction("refresh-cw", "Refresh graph", () => {
      this.refresh();
    });
    const active = this.app.workspace.getActiveFile()?.path;
    if (active) {
      this.targetPath = active;
    }
    await this.refresh();
  }
  async onClose() {
    this.contentEl.empty();
  }
  async refresh() {
    if (this.isLoading)
      return;
    this.isLoading = true;
    this.errorMessage = null;
    try {
      const client = await this.plugin.ensureClient();
      if (this.mode === "neighborhood") {
        const active = this.targetPath.trim() || this.app.workspace.getActiveFile()?.path || "";
        if (!active) {
          this.mode = "hubs";
        } else {
          this.targetPath = active;
        }
      }
      if (this.mode === "neighborhood") {
        this.graphData = await client.queryGraph({
          query: "neighborhood",
          path: this.targetPath,
          hops: this.hops,
          limit: 120
        });
      } else {
        this.graphData = await client.queryGraph({
          query: this.mode,
          limit: this.mode === "hubs" ? 60 : 100
        });
      }
      this.rebuildLayout();
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
    }
  }
  rebuildLayout() {
    this.layoutNodes = [];
    this.layoutEdges = [];
    this.pan = { x: 0, y: 0, scale: 1 };
    if (!this.graphData)
      return;
    const rawNodes = [];
    const rawEdges = [];
    if (this.mode === "neighborhood" && this.graphData.neighborhood) {
      for (const n of this.graphData.neighborhood.nodes) {
        rawNodes.push({
          id: n.rel_path,
          label: n.rel_path.split("/").pop()?.replace(/\.md$/i, "") ?? n.rel_path,
          in_degree: n.in_degree,
          out_degree: n.out_degree,
          total_degree: n.in_degree + n.out_degree,
          hop: n.hop
        });
      }
      for (const e of this.graphData.neighborhood.edges) {
        rawEdges.push({ from: e.from, to: e.to });
      }
    } else if (this.mode === "hubs" && this.graphData.hubs) {
      for (const h of this.graphData.hubs) {
        rawNodes.push({
          id: h.rel_path,
          label: h.rel_path.split("/").pop()?.replace(/\.md$/i, "") ?? h.rel_path,
          in_degree: h.in_degree,
          out_degree: h.out_degree,
          total_degree: h.total_degree
        });
      }
      const sorted = [...rawNodes].sort((a, b) => (b.total_degree ?? 0) - (a.total_degree ?? 0));
      for (let i = 1;i < Math.min(sorted.length, 10); i++) {
        rawEdges.push({ from: sorted[0].id, to: sorted[i].id });
      }
    }
    const res = computeGraphLayout(rawNodes, rawEdges);
    this.layoutNodes = res.nodes;
    this.layoutEdges = res.edges;
    this.baseViewBox = res.viewBox;
  }
  render() {
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-graph-root");
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({ cls: "omcp-title-text", text: "Knowledge Graph" });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip }
    });
    if (this.graphData) {
      let badgeText = "";
      if (this.mode === "hubs") {
        badgeText = `${this.graphData.hubs?.length ?? 0} of ${this.graphData.total_count ?? 0} hubs`;
      } else if (this.mode === "neighborhood") {
        badgeText = `${this.layoutNodes.length} nodes, ${this.layoutEdges.length} edges`;
      } else if (this.mode === "orphans") {
        badgeText = `${this.graphData.total_count ?? this.graphData.orphans?.length ?? 0} orphans`;
      } else {
        badgeText = `${this.graphData.total_count ?? this.graphData.unresolved?.length ?? 0} unresolved`;
      }
      titleWrap.createSpan({ cls: "omcp-badge omcp-badge-muted", text: badgeText });
    }
    const controls = header.createDiv({ cls: "omcp-toolbar-controls" });
    const modeSel = controls.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["hubs", "Top Hubs"],
      ["neighborhood", "Neighborhood"],
      ["orphans", "Orphans"],
      ["unresolved", "Unresolved Links"]
    ]) {
      const opt = modeSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    modeSel.value = this.mode;
    modeSel.addEventListener("change", () => {
      this.mode = modeSel.value;
      this.refresh();
    });
    if (this.mode === "neighborhood") {
      const pathInput = controls.createEl("input", {
        cls: "omcp-input",
        attr: { type: "text", placeholder: "Note path..." }
      });
      pathInput.value = this.targetPath;
      pathInput.addEventListener("change", () => {
        this.targetPath = pathInput.value.trim();
        this.refresh();
      });
      const activeBtn = controls.createEl("button", { cls: "omcp-btn", text: "Active Note" });
      activeBtn.addEventListener("click", () => {
        const cur = this.app.workspace.getActiveFile()?.path;
        if (cur) {
          this.targetPath = cur;
          this.refresh();
        }
      });
      const hopsSel = controls.createEl("select", { cls: "omcp-select" });
      for (const h of [1, 2, 3]) {
        const opt = hopsSel.createEl("option", { value: String(h), text: `${h} hop` });
        opt.value = String(h);
      }
      hopsSel.value = String(this.hops);
      hopsSel.addEventListener("change", () => {
        this.hops = Number.parseInt(hopsSel.value, 10) || 1;
        this.refresh();
      });
    }
    const filterInput = controls.createEl("input", {
      cls: "omcp-input",
      attr: { type: "search", placeholder: "Filter..." }
    });
    filterInput.value = this.filterText;
    const zoomInBtn = controls.createEl("button", { cls: "omcp-btn", text: "+" });
    const zoomOutBtn = controls.createEl("button", { cls: "omcp-btn", text: "−" });
    const fitBtn = controls.createEl("button", { cls: "omcp-btn", text: "Fit" });
    const refreshBtn = controls.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Refresh" });
    refreshBtn.addEventListener("click", () => void this.refresh());
    if (this.errorMessage) {
      root.createDiv({ cls: "omcp-error-banner", text: `Graph error: ${this.errorMessage}` });
    }
    const body = root.createDiv({ cls: "omcp-graph-body" });
    if (this.mode === "orphans" || this.mode === "unresolved") {
      this.renderListMode(body);
      filterInput.addEventListener("input", () => {
        this.filterText = filterInput.value;
        this.renderListMode(body);
      });
      zoomInBtn.disabled = true;
      zoomOutBtn.disabled = true;
      fitBtn.disabled = true;
      return;
    }
    const canvasWrap = body.createDiv({ cls: "omcp-graph-canvas-wrap" });
    const sidebar = body.createDiv({ cls: "omcp-graph-sidebar" });
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("class", "omcp-graph-svg");
    canvasWrap.appendChild(svg);
    const drawAll = () => {
      this.drawSvg(svg);
      this.renderNodeSidebar(sidebar);
    };
    filterInput.addEventListener("input", () => {
      this.filterText = filterInput.value;
      drawAll();
    });
    zoomInBtn.addEventListener("click", () => {
      this.pan.scale = Math.min(4, this.pan.scale * 1.25);
      this.drawSvg(svg);
    });
    zoomOutBtn.addEventListener("click", () => {
      this.pan.scale = Math.max(0.25, this.pan.scale / 1.25);
      this.drawSvg(svg);
    });
    fitBtn.addEventListener("click", () => {
      this.pan = { x: 0, y: 0, scale: 1 };
      this.drawSvg(svg);
    });
    svg.addEventListener("wheel", (ev) => {
      ev.preventDefault();
      const factor = ev.deltaY < 0 ? 1.12 : 1 / 1.12;
      this.pan.scale = Math.max(0.25, Math.min(4, this.pan.scale * factor));
      this.drawSvg(svg);
    });
    let dragging = false;
    let dragStart = { x: 0, y: 0 };
    svg.addEventListener("mousedown", (ev) => {
      if (ev.target === svg) {
        dragging = true;
        dragStart = { x: ev.clientX, y: ev.clientY };
      }
    });
    svg.addEventListener("mousemove", (ev) => {
      if (!dragging)
        return;
      const dx = (ev.clientX - dragStart.x) / this.pan.scale;
      const dy = (ev.clientY - dragStart.y) / this.pan.scale;
      dragStart = { x: ev.clientX, y: ev.clientY };
      this.pan.x += dx;
      this.pan.y += dy;
      this.drawSvg(svg);
    });
    const stopDrag = () => {
      dragging = false;
    };
    svg.addEventListener("mouseup", stopDrag);
    svg.addEventListener("mouseleave", stopDrag);
    drawAll();
  }
  drawSvg(svg) {
    while (svg.firstChild)
      svg.removeChild(svg.firstChild);
    const vw = this.baseViewBox.width / this.pan.scale;
    const vh = this.baseViewBox.height / this.pan.scale;
    const cx = this.baseViewBox.x + this.baseViewBox.width / 2 - this.pan.x;
    const cy = this.baseViewBox.y + this.baseViewBox.height / 2 - this.pan.y;
    svg.setAttribute("viewBox", `${cx - vw / 2} ${cy - vh / 2} ${vw} ${vh}`);
    const q = this.filterText.trim().toLowerCase();
    const byId = new Map(this.layoutNodes.map((n) => [n.id, n]));
    const focus = this.hoveredId || this.selectedId;
    const neighbors = new Set;
    if (focus) {
      neighbors.add(focus);
      for (const e of this.layoutEdges) {
        if (e.from === focus)
          neighbors.add(e.to);
        if (e.to === focus)
          neighbors.add(e.from);
      }
    }
    const svgEl = (tag, attrs) => {
      const el = document.createElementNS(SVG_NS, tag);
      for (const [k, v] of Object.entries(attrs)) {
        el.setAttribute(k, String(v));
      }
      return el;
    };
    for (const e of this.layoutEdges) {
      const a = byId.get(e.from);
      const b = byId.get(e.to);
      if (!a || !b)
        continue;
      const highlight = Boolean(focus && (e.from === focus || e.to === focus));
      svg.appendChild(svgEl("line", {
        x1: a.x.toFixed(1),
        y1: a.y.toFixed(1),
        x2: b.x.toFixed(1),
        y2: b.y.toFixed(1),
        class: highlight ? "omcp-edge omcp-edge-active" : "omcp-edge",
        "stroke-opacity": focus ? highlight ? "0.95" : "0.18" : "0.45"
      }));
    }
    const topHubIds = new Set([...this.layoutNodes].sort((a, b) => (b.total_degree ?? 0) - (a.total_degree ?? 0)).slice(0, 8).map((n) => n.id));
    for (const n of this.layoutNodes) {
      const matchesFilter = !q || n.id.toLowerCase().includes(q);
      const dimmed = Boolean(focus && !neighbors.has(n.id) || q && !matchesFilter);
      const radius = Math.max(6, Math.min(18, 6 + Math.sqrt(n.total_degree ?? 1) * 1.9));
      const isCenter = n.hop === 0 || n.id === this.selectedId;
      const g = svgEl("g", {
        class: isCenter ? "omcp-node omcp-node-selected" : "omcp-node",
        opacity: dimmed ? "0.25" : "1"
      });
      const circle = svgEl("circle", {
        cx: n.x.toFixed(1),
        cy: n.y.toFixed(1),
        r: radius.toFixed(1),
        class: n.hop === 0 ? "omcp-node-circle omcp-node-center" : "omcp-node-circle"
      });
      g.appendChild(circle);
      const showLabel = n.id === this.hoveredId || n.id === this.selectedId || n.hop === 0 || topHubIds.has(n.id) || Boolean(q) && matchesFilter;
      if (showLabel) {
        const label = svgEl("text", {
          x: n.x.toFixed(1),
          y: (n.y - radius - 5).toFixed(1),
          "text-anchor": "middle",
          class: "omcp-node-label"
        });
        label.textContent = n.label ?? n.id;
        g.appendChild(label);
      }
      g.addEventListener("mouseenter", () => {
        if (this.hoveredId !== n.id) {
          this.hoveredId = n.id;
          this.drawSvg(svg);
        }
      });
      g.addEventListener("mouseleave", () => {
        if (this.hoveredId === n.id) {
          this.hoveredId = null;
          this.drawSvg(svg);
        }
      });
      g.addEventListener("click", (ev) => {
        ev.stopPropagation();
        this.selectedId = n.id;
        this.drawSvg(svg);
        const sidebarEl = this.contentEl.querySelector(".omcp-graph-sidebar");
        if (sidebarEl)
          this.renderNodeSidebar(sidebarEl);
      });
      g.addEventListener("dblclick", () => {
        this.app.workspace.openLinkText(n.id, "", false);
      });
      svg.appendChild(g);
    }
  }
  renderNodeSidebar(sidebar) {
    sidebar.empty();
    const target = this.selectedId ? this.layoutNodes.find((n) => n.id === this.selectedId) : this.layoutNodes[0];
    if (!target) {
      sidebar.createDiv({ cls: "omcp-empty", text: "Click a node to inspect connections." });
      return;
    }
    sidebar.createEl("h4", { cls: "omcp-subsection-title", text: target.label ?? target.id });
    sidebar.createDiv({ cls: "omcp-muted-note", text: target.id });
    const stats = sidebar.createDiv({ cls: "omcp-chip-row" });
    stats.createSpan({ cls: "omcp-badge", text: `In: ${target.in_degree ?? 0}` });
    stats.createSpan({ cls: "omcp-badge", text: `Out: ${target.out_degree ?? 0}` });
    stats.createSpan({ cls: "omcp-badge omcp-badge-muted", text: `Total: ${target.total_degree ?? 0}` });
    const btnCol = sidebar.createDiv({ cls: "omcp-sidebar-actions" });
    const openBtn = btnCol.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Open Note" });
    openBtn.addEventListener("click", () => {
      this.app.workspace.openLinkText(target.id, "", false);
    });
    const centerBtn = btnCol.createEl("button", { cls: "omcp-btn", text: "Center Neighborhood" });
    centerBtn.addEventListener("click", () => {
      this.openCenter(target.id, this.hops);
    });
  }
  renderListMode(container) {
    container.empty();
    const panel = container.createDiv({ cls: "omcp-panel omcp-full-panel" });
    const q = this.filterText.trim().toLowerCase();
    if (this.mode === "orphans") {
      const items = (this.graphData?.orphans ?? []).filter((p) => !q || p.toLowerCase().includes(q));
      if (items.length === 0) {
        panel.createDiv({ cls: "omcp-empty", text: "No orphan notes match the current filter." });
        return;
      }
      for (const relPath of items) {
        const row = panel.createDiv({ cls: "omcp-list-row" });
        const link = row.createEl("button", { cls: "omcp-link-title", text: relPath });
        link.addEventListener("click", () => {
          this.app.workspace.openLinkText(relPath, "", false);
        });
      }
      return;
    }
    const unresolved = (this.graphData?.unresolved ?? []).filter((u) => !q || u.source_path.toLowerCase().includes(q) || u.target.toLowerCase().includes(q));
    if (unresolved.length === 0) {
      panel.createDiv({ cls: "omcp-empty", text: "No unresolved wikilinks found." });
      return;
    }
    for (const u of unresolved) {
      const row = panel.createDiv({ cls: "omcp-list-row" });
      const main = row.createDiv({ cls: "omcp-row-main" });
      const titleLine = main.createDiv({ cls: "omcp-row-title" });
      const srcBtn = titleLine.createEl("button", {
        cls: "omcp-link-title",
        text: `${u.source_path}:${u.line}`
      });
      srcBtn.addEventListener("click", () => {
        this.app.workspace.openLinkText(u.source_path, "", false);
      });
      titleLine.createSpan({ cls: "omcp-muted-note", text: ` → [[${u.target}]]` });
      if (u.suggestions && u.suggestions.length > 0) {
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        meta.createSpan({ cls: "omcp-muted-note", text: "Suggested:" });
        for (const s of u.suggestions.slice(0, 3)) {
          const sugBtn = meta.createEl("button", {
            cls: "omcp-chip omcp-chip-link",
            text: `${s.rel_path} (${Math.round(s.score * 100)}%)`
          });
          sugBtn.addEventListener("click", () => {
            this.app.workspace.openLinkText(s.rel_path, "", false);
          });
        }
      }
    }
  }
}

// src/views/kanban_view.ts
var import_obsidian5 = require("obsidian");
var VIEW_TYPE_KANBAN = "obsidian-mcp-kanban";
var COLUMNS = [
  { status: "todo", label: "Todo", cls: "omcp-col-todo" },
  { status: "in_progress", label: "In Progress", cls: "omcp-col-progress" },
  { status: "blocked", label: "Blocked", cls: "omcp-col-blocked" },
  { status: "done", label: "Done", cls: "omcp-col-done" }
];

class KanbanBoardView extends import_obsidian5.ItemView {
  plugin;
  filter = {
    spaceId: "",
    projectId: "",
    priority: "",
    search: "",
    showCancelled: false
  };
  spaces = [];
  projects = [];
  tasks = [];
  draggedTaskId = null;
  isLoading = false;
  errorMessage = null;
  constructor(leaf, plugin) {
    super(leaf);
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE_KANBAN;
  }
  getDisplayText() {
    return "MCP Kanban Board";
  }
  getIcon() {
    return "kanban-square";
  }
  async setFilter(opts) {
    if (opts.space !== undefined) {
      this.filter.spaceId = opts.space;
    }
    if (opts.project !== undefined) {
      this.filter.projectId = opts.project;
    }
    await this.refresh();
  }
  async onOpen() {
    this.addAction("refresh-cw", "Refresh board", () => {
      this.refresh();
    });
    this.addAction("plus", "New task", () => {
      this.openTaskModal();
    });
    this.registerInterval(window.setInterval(() => {
      this.tickActiveTimers();
    }, 1000));
    await this.refresh();
  }
  async onClose() {
    this.contentEl.empty();
  }
  async refresh() {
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
        client.listTasks({ limit: 300 })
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
  normalizeFilters() {
    if (this.filter.spaceId) {
      const match = this.spaces.find((s) => s.id === this.filter.spaceId || s.slug === this.filter.spaceId);
      this.filter.spaceId = match ? match.id : "";
    }
    if (this.filter.projectId) {
      const match = this.projects.find((p) => p.id === this.filter.projectId || p.slug === this.filter.projectId);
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
  tickActiveTimers() {
    const now = Date.now();
    const els = this.contentEl.querySelectorAll("[data-timer-task-id]");
    els.forEach((el) => {
      const taskId = el.getAttribute("data-timer-task-id");
      if (!taskId)
        return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task)
        return;
      el.textContent = `⏱ ${formatDurationSecs(effectiveActiveSecs(task, now))}`;
    });
  }
  filteredTasks() {
    const q = this.filter.search.trim().toLowerCase();
    return this.tasks.filter((t) => {
      if (t.deleted)
        return false;
      if (!this.filter.showCancelled && t.status === "cancelled")
        return false;
      if (this.filter.spaceId && t.space_id !== this.filter.spaceId)
        return false;
      if (this.filter.projectId && t.project_id !== this.filter.projectId)
        return false;
      if (this.filter.priority && t.priority !== this.filter.priority)
        return false;
      if (q) {
        const hay = `${t.title} ${t.description ?? ""} ${t.note_ref ?? ""} ${t.tags.join(" ")}`.toLowerCase();
        if (!hay.includes(q))
          return false;
      }
      return true;
    });
  }
  render() {
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-kanban-root");
    const projectLabels = buildProjectHierarchyLabels(this.spaces, this.projects);
    const spaceById = new Map(this.spaces.map((s) => [s.id, s]));
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({ cls: "omcp-title-text", text: "Kanban Board" });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip }
    });
    const visibleTasks = this.filteredTasks();
    const countBadge = titleWrap.createSpan({
      cls: "omcp-badge omcp-badge-muted",
      text: `${visibleTasks.length} tasks`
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
      this.handleSync();
    });
    const refreshBtn = controls.createEl("button", { cls: "omcp-btn", text: "Refresh" });
    refreshBtn.addEventListener("click", () => {
      this.refresh();
    });
    const filterBar = root.createDiv({ cls: "omcp-filterbar" });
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
      if (this.filter.projectId && this.projects.find((p) => p.id === this.filter.projectId)?.space_id !== this.filter.spaceId) {
        this.filter.projectId = "";
      }
      this.render();
    });
    const projSel = filterBar.createEl("select", { cls: "omcp-select" });
    const allProjOpt = projSel.createEl("option", { value: "", text: "All Projects" });
    allProjOpt.value = "";
    for (const p of this.projects) {
      if (!this.filter.spaceId || p.space_id === this.filter.spaceId) {
        const opt = projSel.createEl("option", {
          value: p.id,
          text: projectLabels.get(p.id) ?? p.name
        });
        opt.value = p.id;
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
      ["low", "Low"]
    ]) {
      const opt = prioSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    prioSel.value = this.filter.priority;
    prioSel.addEventListener("change", () => {
      this.filter.priority = prioSel.value;
      this.render();
    });
    const searchInput = filterBar.createEl("input", {
      cls: "omcp-input",
      attr: { type: "search", placeholder: "Filter tasks..." }
    });
    searchInput.value = this.filter.search;
    searchInput.addEventListener("input", () => {
      this.filter.search = searchInput.value;
      countBadge.textContent = `${this.filteredTasks().length} tasks`;
      this.renderColumns(boardEl, spaceById, projectLabels);
    });
    const cancelBtn = filterBar.createEl("button", {
      cls: this.filter.showCancelled ? "omcp-btn omcp-btn-active" : "omcp-btn",
      text: "Cancelled",
      attr: { title: "Toggle cancelled column" }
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
        this.plugin.reconnectClient().then(() => this.refresh());
      });
    }
    const boardEl = root.createDiv({
      cls: this.filter.showCancelled ? "omcp-board omcp-board-has-cancelled" : "omcp-board"
    });
    this.renderColumns(boardEl, spaceById, projectLabels);
  }
  renderColumns(boardEl, spaceById, projectLabels) {
    boardEl.empty();
    const visible = this.filteredTasks();
    const activeColumns = this.filter.showCancelled ? [...COLUMNS, { status: "cancelled", label: "Cancelled", cls: "omcp-col-cancelled" }] : COLUMNS;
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
          attr: { type: "text", placeholder: "+ Quick add task (Enter)..." }
        });
        quickInput.addEventListener("keydown", (ev) => {
          if (ev.key === "Enter" && quickInput.value.trim().length > 0) {
            const title = quickInput.value.trim();
            quickInput.disabled = true;
            this.handleQuickAdd(title, quickInput);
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
  wireDropZone(colEl, targetStatus) {
    colEl.addEventListener("dragover", (ev) => {
      ev.preventDefault();
      if (ev.dataTransfer) {
        ev.dataTransfer.dropEffect = "move";
      }
      colEl.addClass("omcp-col-dragover");
    });
    colEl.addEventListener("dragleave", (ev) => {
      if (!colEl.contains(ev.relatedTarget)) {
        colEl.removeClass("omcp-col-dragover");
      }
    });
    colEl.addEventListener("drop", (ev) => {
      ev.preventDefault();
      colEl.removeClass("omcp-col-dragover");
      const taskId = ev.dataTransfer?.getData("text/plain") || this.draggedTaskId;
      this.draggedTaskId = null;
      if (!taskId)
        return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task || task.status === targetStatus)
        return;
      this.handleTransition(taskId, targetStatus);
    });
  }
  renderCard(listEl, task, spaceById, projectLabels, nowMs) {
    const statusCls = task.status === "done" ? " omcp-card-done" : task.status === "in_progress" ? " omcp-card-active" : "";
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
      if (ev.target?.closest("button"))
        return;
      this.openTaskModal(task);
    });
    const topRow = card.createDiv({ cls: "omcp-card-top" });
    topRow.createSpan({
      cls: `omcp-prio-pill omcp-prio-pill-${task.priority}`,
      text: task.priority
    });
    const activeSecs = effectiveActiveSecs(task, nowMs);
    if (task.status === "in_progress" || activeSecs > 0) {
      const timerEl = topRow.createSpan({
        cls: task.status === "in_progress" ? "omcp-timer omcp-timer-live" : "omcp-timer",
        text: `⏱ ${formatDurationSecs(activeSecs)}`
      });
      if (task.status === "in_progress") {
        timerEl.setAttr("data-timer-task-id", task.id);
      }
    }
    card.createDiv({ cls: "omcp-card-title", text: task.title });
    if (task.description) {
      const descEl = card.createDiv({
        cls: "omcp-card-desc",
        attr: { title: task.description }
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
        text: due.text
      });
    }
    if (task.note_ref) {
      const noteChip = metaRow.createEl("button", {
        cls: "omcp-chip omcp-chip-link",
        text: `\uD83D\uDCC4 ${formatNoteRefLabel(task.note_ref)}`,
        attr: { title: `Open ${task.note_ref}` }
      });
      noteChip.addEventListener("click", (ev) => {
        ev.stopPropagation();
        this.app.workspace.openLinkText(task.note_ref, "", false);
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
        attr: { title: "Reopen task to Todo" }
      });
      reopenBtn.addEventListener("click", () => {
        this.handleTransition(task.id, "todo");
      });
    } else if (task.status === "in_progress") {
      const pauseBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "⏸ Pause",
        attr: { title: "Pause task" }
      });
      pauseBtn.addEventListener("click", () => {
        this.handleTransition(task.id, "todo");
      });
      const doneBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs omcp-btn-success",
        text: "✓ Done",
        attr: { title: "Mark task done" }
      });
      doneBtn.addEventListener("click", () => {
        this.handleTransition(task.id, "done");
      });
    } else {
      const startBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "▶ Start",
        attr: { title: "Start task timer" }
      });
      startBtn.addEventListener("click", () => {
        this.handleTransition(task.id, "in_progress");
      });
      const doneBtn = primaryActions.createEl("button", {
        cls: "omcp-btn-xs omcp-btn-success",
        text: "✓ Done",
        attr: { title: "Mark task done" }
      });
      doneBtn.addEventListener("click", () => {
        this.handleTransition(task.id, "done");
      });
    }
    if (task.status !== "cancelled") {
      const logBtn = secondaryActions.createEl("button", {
        cls: "omcp-btn-xs",
        text: "+15m",
        attr: { title: "Log +15m to task" }
      });
      logBtn.addEventListener("click", () => {
        this.handleLogTime(task.id, 900);
      });
    }
    const editBtn = secondaryActions.createEl("button", {
      cls: "omcp-btn-xs",
      text: "Edit",
      attr: { title: "Edit task" }
    });
    editBtn.addEventListener("click", () => this.openTaskModal(task));
    const delBtn = secondaryActions.createEl("button", {
      cls: "omcp-btn-xs omcp-btn-danger",
      text: "✕",
      attr: { title: "Delete task" }
    });
    delBtn.addEventListener("click", () => {
      this.handleDelete(task.id);
    });
  }
  async handleQuickAdd(title, inputEl) {
    try {
      const client = await this.plugin.ensureClient();
      await client.createTask({
        title,
        status: "todo",
        priority: this.filter.priority || "medium",
        space: this.filter.spaceId || undefined,
        project: this.filter.projectId || undefined
      });
      inputEl.value = "";
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian5.Notice(`Quick add failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      inputEl.disabled = false;
    }
  }
  async handleTransition(taskId, status) {
    try {
      const client = await this.plugin.ensureClient();
      await client.transitionTask(taskId, status);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian5.Notice(`Task update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleLogTime(taskId, secs) {
    try {
      const client = await this.plugin.ensureClient();
      await client.logTime(taskId, secs);
      new import_obsidian5.Notice("Logged +15m to task.");
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian5.Notice(`Log time failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleDelete(taskId) {
    try {
      const client = await this.plugin.ensureClient();
      await client.deleteTask(taskId);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian5.Notice(`Delete task failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleSync() {
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.syncProjections();
      const sync = res.projection_sync;
      new import_obsidian5.Notice(sync ? `Synced: ${sync.reconciled_tasks} task(s) reconciled, ${sync.files_written} file(s) written.` : "Projections synced.");
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian5.Notice(`Sync failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  openTaskModal(existing) {
    this.plugin.ensureClient().then((client) => {
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateOrEditTaskModal(this.app, {
        client,
        spaces: this.spaces,
        projects: this.projects,
        existing,
        defaultSpaceId: this.filter.spaceId || undefined,
        defaultProjectId: this.filter.projectId || undefined,
        defaultNotePath: existing ? undefined : activeFile,
        onSaved: () => this.plugin.refreshAllViews()
      }).open();
    });
  }
  openSpaceModal() {
    this.plugin.ensureClient().then((client) => {
      new CreateSpaceModal(this.app, client, () => this.plugin.refreshAllViews()).open();
    });
  }
  openProjectModal() {
    this.plugin.ensureClient().then((client) => {
      new CreateProjectModal(this.app, client, this.spaces, this.projects, this.filter.spaceId || undefined, () => this.plugin.refreshAllViews()).open();
    });
  }
}

// src/main.ts
class ObsidianMcpPlugin extends import_obsidian6.Plugin {
  settings = { ...DEFAULT_SETTINGS };
  client = null;
  statusBarEl = null;
  activeTask = null;
  connectedVaultName = null;
  refreshDebounceTimer = null;
  reconnectAttempts = 0;
  unloading = false;
  async onload() {
    this.unloading = false;
    await this.loadSettings();
    this.registerView(VIEW_TYPE_KANBAN, (leaf) => new KanbanBoardView(leaf, this));
    this.registerView(VIEW_TYPE_DASHBOARD, (leaf) => new WorkspaceDashboardView(leaf, this));
    this.registerView(VIEW_TYPE_GRAPH, (leaf) => new GraphExplorerView(leaf, this));
    this.addRibbonIcon("kanban-square", "Open MCP Kanban Board", () => {
      this.activateKanban();
    });
    this.addRibbonIcon("layout-dashboard", "Open MCP Workspace Dashboard", () => {
      this.activateDashboard();
    });
    this.addRibbonIcon("git-fork", "Open MCP Knowledge Graph", () => {
      this.activateGraph();
    });
    this.addCommand({
      id: "open-kanban-board",
      name: "Open Kanban Board",
      icon: "kanban-square",
      callback: () => {
        this.activateKanban();
      }
    });
    this.addCommand({
      id: "open-workspace-dashboard",
      name: "Open Workspace Dashboard",
      icon: "layout-dashboard",
      callback: () => {
        this.activateDashboard();
      }
    });
    this.addCommand({
      id: "open-knowledge-graph",
      name: "Open Knowledge Graph",
      icon: "git-fork",
      callback: () => {
        this.activateGraph();
      }
    });
    this.addCommand({
      id: "new-task",
      name: "New Task",
      icon: "check-square",
      callback: () => {
        this.openQuickTaskModal();
      }
    });
    this.addCommand({
      id: "new-scratchpad-entry",
      name: "New Scratchpad Entry",
      icon: "sticky-note",
      callback: () => {
        this.openQuickScratchpadModal();
      }
    });
    this.addCommand({
      id: "new-reminder",
      name: "New Reminder",
      icon: "bell-plus",
      callback: () => {
        this.openQuickReminderModal();
      }
    });
    this.addCommand({
      id: "sync-projections",
      name: "Sync Markdown Boards",
      icon: "refresh-cw",
      callback: () => {
        this.runSyncProjections();
      }
    });
    this.addCommand({
      id: "graph-neighborhood-active-note",
      name: "Open Graph Neighborhood for Active Note",
      icon: "git-fork",
      checkCallback: (checking) => {
        const active = this.app.workspace.getActiveFile();
        if (!active)
          return false;
        if (!checking) {
          this.activateGraph(active.path);
        }
        return true;
      }
    });
    this.addSettingTab(new ObsidianMcpSettingTab(this.app, this));
    this.registerObsidianProtocolHandler("obsidian-mcp", (params) => {
      this.handleProtocolUri(params);
    });
    this.statusBarEl = this.addStatusBarItem();
    this.statusBarEl.addClass("omcp-statusbar");
    this.statusBarEl.addEventListener("click", () => {
      this.activateKanban();
    });
    this.updateStatusBar();
    this.registerInterval(window.setInterval(() => {
      this.updateStatusBar();
    }, 1000));
    this.ensureClient().then(() => this.syncActiveTimerStatus()).catch(() => {
      this.updateStatusBar();
    });
  }
  onunload() {
    this.unloading = true;
    if (this.refreshDebounceTimer) {
      clearTimeout(this.refreshDebounceTimer);
      this.refreshDebounceTimer = null;
    }
    if (this.client) {
      const c = this.client;
      this.client = null;
      c.stop();
    }
  }
  async loadSettings() {
    const raw = await this.loadData();
    this.settings = { ...DEFAULT_SETTINGS, ...raw ?? {} };
    if (!import_obsidian6.Platform.isDesktopApp) {
      this.settings.connectionMode = "remote";
    }
  }
  async saveSettings() {
    await this.saveData(this.settings);
  }
  getVaultBasePath() {
    const adapter = this.app.vault.adapter;
    if (adapter instanceof import_obsidian6.FileSystemAdapter || typeof adapter.getBasePath === "function") {
      return adapter.getBasePath();
    }
    throw new Error("Obsidian MCP Workspace local stdio mode requires a desktop local filesystem vault.");
  }
  async ensureClient() {
    if (!this.client) {
      this.client = this.createClient();
    }
    if (this.client.getState() !== "connected") {
      await this.client.start();
      this.reconnectAttempts = 0;
    }
    return this.client;
  }
  getConnectionSummary() {
    const mode = !import_obsidian6.Platform.isDesktopApp || this.settings.connectionMode === "remote" ? "remote" : "local";
    const vaultName = this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : undefined);
    return formatConnectionBadge({
      mode,
      remoteUrl: this.settings.remoteUrl,
      state: this.client?.getState() ?? "disconnected",
      vaultName
    });
  }
  setConnectedVaultName(name) {
    const normalized = name?.trim() || null;
    if (this.connectedVaultName === normalized)
      return;
    this.connectedVaultName = normalized;
    this.updateStatusBar();
  }
  async reconnectClient() {
    this.connectedVaultName = null;
    if (this.client) {
      await this.client.stop();
      this.client = null;
    }
    this.reconnectAttempts = 0;
    this.updateStatusBar();
    return this.ensureClient();
  }
  createClient() {
    const useRemote = !import_obsidian6.Platform.isDesktopApp || this.settings.connectionMode === "remote";
    const client = useRemote ? new McpHttpClient({
      serverUrl: this.settings.remoteUrl,
      authToken: this.settings.remoteToken
    }) : new McpStdioClient({
      binaryPath: this.settings.binaryPath,
      vaultPath: this.getVaultBasePath(),
      autoSyncProjections: this.settings.autoSyncProjections,
      modelDir: this.settings.modelDir
    });
    client.onStateChange((state) => {
      this.updateStatusBar();
      if (state === "disconnected" && !this.unloading && this.reconnectAttempts < 3) {
        this.reconnectAttempts += 1;
        const delayMs = 800 * this.reconnectAttempts;
        setTimeout(() => {
          if (!this.unloading && this.client === client && client.getState() === "disconnected") {
            client.start().then(() => this.syncActiveTimerStatus()).catch(() => {});
          }
        }, delayMs);
      }
    });
    client.onNotification((ev) => {
      this.handleMcpNotification(ev);
    });
    return client;
  }
  handleMcpNotification(ev) {
    if (ev.method === "notifications/message") {
      const logger = typeof ev.params.logger === "string" ? ev.params.logger : "";
      const data = ev.params.data;
      let text = "";
      if (typeof data === "string") {
        text = data;
      } else if (data && typeof data === "object") {
        text = typeof data.message === "string" && data.message || JSON.stringify(data);
      }
      if (logger === "obsidian-mcp.reminders" && this.settings.showReminderToasts && text) {
        new import_obsidian6.Notice(`\uD83D\uDD14 Reminder: ${text}`, 8000);
        this.scheduleRefreshAllViews();
      }
      return;
    }
    if (ev.method === "notifications/resources/updated" && this.settings.refreshOnExternalChange) {
      this.scheduleRefreshAllViews();
    }
  }
  scheduleRefreshAllViews() {
    if (this.refreshDebounceTimer) {
      clearTimeout(this.refreshDebounceTimer);
    }
    this.refreshDebounceTimer = setTimeout(() => {
      this.refreshDebounceTimer = null;
      this.refreshAllViews();
    }, 300);
  }
  async refreshAllViews() {
    await this.syncActiveTimerStatus();
    const leaves = [
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_KANBAN),
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_DASHBOARD),
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_GRAPH)
    ];
    await Promise.all(leaves.map(async (leaf) => {
      const view = leaf.view;
      if (view instanceof KanbanBoardView || view instanceof WorkspaceDashboardView || view instanceof GraphExplorerView) {
        await view.refresh();
      }
    }));
  }
  async syncActiveTimerStatus() {
    if (!this.client || this.client.getState() !== "connected") {
      this.activeTask = null;
      this.updateStatusBar();
      return;
    }
    if (this.connectedVaultName === null) {
      try {
        const statsRes = await this.client.vaultStats();
        this.connectedVaultName = statsRes.stats?.vault_name ?? null;
      } catch {}
    }
    try {
      const res = await this.client.callTool("tasks_and_reminders", {
        action: "active_timer"
      });
      this.activeTask = res.active_task ?? null;
    } catch {
      this.activeTask = null;
    }
    this.updateStatusBar();
  }
  updateStatusBar() {
    if (!this.statusBarEl)
      return;
    const state = this.client?.getState() ?? "disconnected";
    const summary = this.getConnectionSummary();
    if (state === "connected" && this.activeTask) {
      const secs = effectiveActiveSecs(this.activeTask, Date.now());
      const suffix = summary.mode === "remote" ? `Remote (${summary.shortHost})` : "Local";
      this.statusBarEl.setText(`⏱ ${this.activeTask.title} (${formatDurationSecs(secs)}) · ${suffix}`);
    } else {
      this.statusBarEl.setText(summary.statusBarText);
    }
    this.statusBarEl.setAttr("title", summary.tooltip);
    this.statusBarEl.toggleClass("omcp-statusbar-remote", summary.mode === "remote");
    this.statusBarEl.toggleClass("omcp-statusbar-local", summary.mode === "local");
  }
  async activateLeaf(viewType) {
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
  async activateKanban(filter) {
    const leaf = await this.activateLeaf(VIEW_TYPE_KANBAN);
    if (filter && leaf.view instanceof KanbanBoardView) {
      await leaf.view.setFilter(filter);
    }
  }
  async activateDashboard() {
    await this.activateLeaf(VIEW_TYPE_DASHBOARD);
  }
  async activateGraph(centerPath) {
    const leaf = await this.activateLeaf(VIEW_TYPE_GRAPH);
    if (centerPath && leaf.view instanceof GraphExplorerView) {
      await leaf.view.openCenter(centerPath, 1);
    }
  }
  async handleProtocolUri(params) {
    const view = (params.view || "dashboard").toLowerCase();
    if (view === "board" || view === "kanban") {
      await this.activateKanban({
        space: params.space || undefined,
        project: params.project || undefined
      });
    } else if (view === "graph") {
      await this.activateGraph(params.path || undefined);
    } else {
      await this.activateDashboard();
    }
  }
  async openQuickTaskModal() {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false })
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateOrEditTaskModal(this.app, {
        client,
        spaces: spacesRes.spaces ?? [],
        projects: projectsRes.projects ?? [],
        defaultNotePath: activeFile,
        onSaved: () => this.refreshAllViews()
      }).open();
    } catch (err) {
      new import_obsidian6.Notice(`Cannot open task modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async openQuickScratchpadModal() {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false })
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateScratchpadModal(this.app, client, spacesRes.spaces ?? [], projectsRes.projects ?? [], undefined, activeFile, () => this.refreshAllViews()).open();
    } catch (err) {
      new import_obsidian6.Notice(`Cannot open scratchpad modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async openQuickReminderModal() {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false })
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateReminderModal(this.app, client, spacesRes.spaces ?? [], projectsRes.projects ?? [], activeFile, () => this.refreshAllViews()).open();
    } catch (err) {
      new import_obsidian6.Notice(`Cannot open reminder modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async runSyncProjections() {
    try {
      const client = await this.ensureClient();
      const res = await client.syncProjections();
      const sync = res.projection_sync;
      new import_obsidian6.Notice(sync ? `Synced ${sync.reconciled_tasks} task(s), ${sync.files_written} file(s).` : "Projections synced.");
      await this.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Sync failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}
