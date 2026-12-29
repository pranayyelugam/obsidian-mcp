import { describe, expect, test } from "bun:test";
import {
  buildProjectHierarchyLabels,
  collectTaskTagsWithCounts,
  computeGraphLayout,
  computeTagTransition,
  effectiveActiveSecs,
  filterTasksByTags,
  formatDurationSecs,
  formatDueLabel,
  formatWorkspaceBanner,
  normalizeTag,
  normalizeTaskTags,
  parseQuickAddInput,
  partitionVisibleTags,
  resolveBinaryCandidates,
  slugifyFilename,
  sortKanbanTasks,
  type ProjectDto,
  type SpaceDto,
  type TaskDto,
} from "../src/helpers";

describe("helpers", () => {
  test("formatDurationSecs formats seconds, minutes, and hours cleanly", () => {
    expect(formatDurationSecs(0)).toBe("0s");
    expect(formatDurationSecs(-5)).toBe("0s");
    expect(formatDurationSecs(45)).toBe("45s");
    expect(formatDurationSecs(125)).toBe("2m 05s");
    expect(formatDurationSecs(3665)).toBe("1h 01m");
  });

  test("effectiveActiveSecs ticks live in_progress intervals", () => {
    const baseTask: TaskDto = {
      id: "task_1",
      title: "Benchmark index",
      status: "in_progress",
      priority: "high",
      tags: [],
      active_ms: 10_000,
      active_secs: 10,
      started_at_ms: 1_000_000,
      intervals: [{ started_at_ms: 1_000_000 }],
      blocked_by: [],
      created_at_ms: 900_000,
      updated_at_ms: 1_000_000,
      deleted: false,
    };
    expect(effectiveActiveSecs(baseTask, 1_005_500)).toBe(15);

    const pausedTask: TaskDto = { ...baseTask, status: "todo", active_ms: 22_000, active_secs: 22 };
    expect(effectiveActiveSecs(pausedTask, 1_090_000)).toBe(22);
  });

  test("formatDueLabel detects overdue and future times", () => {
    const now = 1_000_000_000;
    expect(formatDueLabel(undefined, now)).toBeNull();
    expect(formatDueLabel(now - 90 * 60_000, now)).toEqual({ text: "Overdue 1h", overdue: true });
    expect(formatDueLabel(now + 30 * 60_000, now)).toEqual({ text: "Due 30m", overdue: false });
    expect(formatDueLabel(now + 72 * 3600_000, now)).toEqual({ text: "Due 3d", overdue: false });
  });

  test("buildProjectHierarchyLabels builds nested paths and survives cycles", () => {
    const spaces: SpaceDto[] = [
      { id: "sp1", slug: "personal", name: "Personal", archived: false, created_at_ms: 1, updated_at_ms: 1 },
    ];
    const projects: ProjectDto[] = [
      {
        id: "p1",
        space_id: "sp1",
        slug: "health",
        name: "Health",
        status: "active",
        include_subproject_tasks: true,
        primary_notes: [],
        tags: [],
        archived: false,
        created_at_ms: 1,
        updated_at_ms: 1,
      },
      {
        id: "p2",
        space_id: "sp1",
        parent_project_id: "p1",
        slug: "mom",
        name: "Mom",
        status: "active",
        include_subproject_tasks: false,
        primary_notes: [],
        tags: [],
        archived: false,
        created_at_ms: 1,
        updated_at_ms: 1,
      },
      {
        id: "p3",
        space_id: "sp1",
        parent_project_id: "p4",
        slug: "cyc1",
        name: "Cycle A",
        status: "active",
        include_subproject_tasks: false,
        primary_notes: [],
        tags: [],
        archived: false,
        created_at_ms: 1,
        updated_at_ms: 1,
      },
      {
        id: "p4",
        space_id: "sp1",
        parent_project_id: "p3",
        slug: "cyc2",
        name: "Cycle B",
        status: "active",
        include_subproject_tasks: false,
        primary_notes: [],
        tags: [],
        archived: false,
        created_at_ms: 1,
        updated_at_ms: 1,
      },
    ];

    const labels = buildProjectHierarchyLabels(spaces, projects);
    expect(labels.get("p1")).toBe("Personal / Health");
    expect(labels.get("p2")).toBe("Personal / Health › Mom");
    expect(labels.get("p3")).toBe("Personal / Cycle B › Cycle A");
  });

  test("computeGraphLayout spreads connected nodes instead of collapsing to origin", () => {
    const nodes = [
      { id: "Center.md", total_degree: 4 },
      { id: "Alpha.md", total_degree: 2 },
      { id: "Beta.md", total_degree: 2 },
      { id: "Gamma.md", total_degree: 1 },
    ];
    const edges = [
      { from: "Center.md", to: "Alpha.md" },
      { from: "Center.md", to: "Beta.md" },
      { from: "Alpha.md", to: "Gamma.md" },
    ];
    const layout = computeGraphLayout(nodes, edges);
    expect(layout.nodes).toHaveLength(4);

    let minPairDist = Infinity;
    for (let i = 0; i < layout.nodes.length; i++) {
      for (let j = i + 1; j < layout.nodes.length; j++) {
        const d = Math.hypot(
          layout.nodes[i].x - layout.nodes[j].x,
          layout.nodes[i].y - layout.nodes[j].y,
        );
        minPairDist = Math.min(minPairDist, d);
      }
    }
    expect(minPairDist).toBeGreaterThan(35);
    expect(layout.viewBox.width).toBeGreaterThanOrEqual(320);
  });

  test("resolveBinaryCandidates prioritizes explicit path and deduplicates", () => {
    const candidates = resolveBinaryCandidates("/custom/obsidian-mcp", "/Users/alice", "darwin");
    expect(candidates[0]).toBe("/custom/obsidian-mcp");
    expect(candidates).toContain("obsidian-mcp");
    expect(candidates).toContain("/Users/alice/.cargo/bin/obsidian-mcp");
    expect(candidates).toContain("/opt/homebrew/bin/obsidian-mcp");
    expect(new Set(candidates).size).toBe(candidates.length);
  });

  test("slugifyFilename sanitizes special characters", () => {
    expect(slugifyFilename("API v2: Retry Budget!")).toBe("api-v2-retry-budget");
    expect(slugifyFilename("   ")).toBe("scratchpad-note");
  });

  test("formatWorkspaceBanner covers all 5 variants, new card fields, emoji-free pills, and strips URL credentials", () => {
    const localNoVault = formatWorkspaceBanner({ mode: "local" });
    expect(localNoVault).toEqual({
      showBanner: false,
      variant: "local",
      bannerText: "",
      leafPillText: "Local",
      tooltip: "Local obsidian-mcp (stdio)",
      cardHost: "local",
      cardTag: "LOCAL",
      cardSubtitle: "Local vault",
    });

    const localWithVault = formatWorkspaceBanner({
      mode: "local",
      vaultName: "PersonalNotes",
    });
    expect(localWithVault.showBanner).toBe(false);
    expect(localWithVault.variant).toBe("local");
    expect(localWithVault.leafPillText).toBe("Local");
    expect(localWithVault.cardHost).toBe("PersonalNotes");
    expect(localWithVault.cardTag).toBe("LOCAL");
    expect(localWithVault.cardSubtitle).toBe("PersonalNotes");
    expect(localWithVault.tooltip).toBe("Local obsidian-mcp (stdio) · Vault: PersonalNotes");

    const verifiedMirrored = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "connected",
      vaultName: "MainVault",
      offlineMirrorEnabled: true,
      mirroredFileCount: 84,
      serverKeyId: "abcdef1234567890",
      serverIdentityPinned: true,
    });
    expect(verifiedMirrored).toMatchObject({
      showBanner: true,
      variant: "remote-verified",
      leafPillText: "Verified · hub",
      cardHost: "hub",
      cardTag: "VERIFIED",
      cardSubtitle: "MainVault · key:abcdef12 · 84 files",
    });
    expect(verifiedMirrored.tooltip).toContain("Ed25519 pinned · key:abcdef12");

    const verifiedMetadata = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "connecting",
      offlineMirrorEnabled: false,
      serverKeyId: "1234567890abcdef",
      serverIdentityPinned: true,
    });
    expect(verifiedMetadata).toMatchObject({
      showBanner: true,
      variant: "remote-verified",
      leafPillText: "Verified · hub",
      cardHost: "hub",
      cardTag: "VERIFIED",
      cardSubtitle: "key:12345678 · Metadata only",
    });

    const mirroredNoCount = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "connected",
      vaultName: "MainVault",
      offlineMirrorEnabled: true,
      mirroredFileCount: null,
    });
    expect(mirroredNoCount.showBanner).toBe(true);
    expect(mirroredNoCount.variant).toBe("remote-mirrored");
    expect(mirroredNoCount.cardHost).toBe("hub");
    expect(mirroredNoCount.cardTag).toBe("REMOTE");
    expect(mirroredNoCount.cardSubtitle).toBe("MainVault · Mirror");
    expect(mirroredNoCount.leafPillText).toBe("Remote · hub");
    expect(mirroredNoCount.tooltip).toContain("Remote Streamable HTTP hub");
    expect(mirroredNoCount.tooltip).toContain("https://hub.tailnet.ts.net/mcp");
    expect(mirroredNoCount.tooltip).toContain("Vault: MainVault");

    const mirroredWithCount = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://user:supersecret@my-mac.ts.net:8443/mcp",
      state: "connected",
      vaultName: "MainVault",
      offlineMirrorEnabled: true,
      mirroredFileCount: 142,
    });
    expect(mirroredWithCount.variant).toBe("remote-mirrored");
    expect(mirroredWithCount.cardHost).toBe("my-mac");
    expect(mirroredWithCount.cardTag).toBe("REMOTE");
    expect(mirroredWithCount.cardSubtitle).toBe("MainVault · Mirror · 142 files");
    expect(mirroredWithCount.leafPillText).toBe("Remote · my-mac");
    expect(mirroredWithCount.tooltip).not.toContain("user");
    expect(mirroredWithCount.tooltip).not.toContain("supersecret");
    expect(mirroredWithCount.tooltip).toContain("https://my-mac.ts.net:8443/mcp");

    const metadataOnly = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://notes.example.com/mcp",
      state: "connected",
      offlineMirrorEnabled: false,
    });
    expect(metadataOnly.showBanner).toBe(true);
    expect(metadataOnly.variant).toBe("remote-metadata-only");
    expect(metadataOnly.cardHost).toBe("notes.example.com");
    expect(metadataOnly.cardTag).toBe("REMOTE");
    expect(metadataOnly.cardSubtitle).toBe("Metadata only · local notes");
    expect(metadataOnly.leafPillText).toBe("Remote · notes.example.com");

    const offlineWithMirrorCount = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "disconnected",
      offlineMirrorEnabled: true,
      mirroredFileCount: 55,
      serverIdentityPinned: true,
    });
    expect(offlineWithMirrorCount.showBanner).toBe(true);
    expect(offlineWithMirrorCount.variant).toBe("remote-offline");
    expect(offlineWithMirrorCount.cardHost).toBe("hub");
    expect(offlineWithMirrorCount.cardTag).toBe("OFFLINE");
    expect(offlineWithMirrorCount.cardSubtitle).toBe("Cached mirror · 55 files");
    expect(offlineWithMirrorCount.leafPillText).toBe("Offline · hub");

    const offlineWithMirrorNoCount = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "disconnected",
      offlineMirrorEnabled: true,
    });
    expect(offlineWithMirrorNoCount.variant).toBe("remote-offline");
    expect(offlineWithMirrorNoCount.cardSubtitle).toBe("Cached local mirror");
    expect(offlineWithMirrorNoCount.leafPillText).toBe("Offline · hub");

    const offlineWithoutMirror = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "error",
      offlineMirrorEnabled: false,
    });
    expect(offlineWithoutMirror.showBanner).toBe(true);
    expect(offlineWithoutMirror.variant).toBe("remote-offline");
    expect(offlineWithoutMirror.cardTag).toBe("OFFLINE");
    expect(offlineWithoutMirror.cardSubtitle).toBe("Hub unreachable");
    expect(offlineWithoutMirror.leafPillText).toBe("Offline · hub");

    const emojiRegex = /[\u{1F300}-\u{1FAFF}]/u;
    for (const sample of [
      localNoVault,
      verifiedMirrored,
      mirroredWithCount,
      metadataOnly,
      offlineWithMirrorCount,
      offlineWithoutMirror,
    ]) {
      expect(emojiRegex.test(sample.leafPillText)).toBe(false);
      expect(emojiRegex.test(sample.cardHost)).toBe(false);
      expect(emojiRegex.test(sample.cardTag)).toBe(false);
      expect(emojiRegex.test(sample.cardSubtitle)).toBe(false);
    }
  });

  test("sortKanbanTasks sorts active columns by priority, due date, then updated_at_ms without mutating input", () => {
    const mkTask = (overrides: Partial<TaskDto>): TaskDto => ({
      id: "t",
      title: "Task",
      status: "todo",
      priority: "medium",
      tags: [],
      active_ms: 0,
      active_secs: 0,
      intervals: [],
      blocked_by: [],
      created_at_ms: 100,
      updated_at_ms: 100,
      deleted: false,
      ...overrides,
    });

    const tasks: TaskDto[] = [
      mkTask({ id: "low", title: "Low", priority: "low", updated_at_ms: 900 }),
      mkTask({ id: "med-nodue-new", title: "Med new", priority: "medium", updated_at_ms: 500 }),
      mkTask({ id: "med-nodue-old", title: "Med old", priority: "medium", updated_at_ms: 200 }),
      mkTask({ id: "med-due-late", title: "Med due late", priority: "medium", due_at_ms: 2000, updated_at_ms: 100 }),
      mkTask({ id: "med-due-soon", title: "Med due soon", priority: "medium", due_at_ms: 1000, updated_at_ms: 100 }),
      mkTask({ id: "high", title: "High", priority: "high", updated_at_ms: 100 }),
      mkTask({ id: "urgent", title: "Urgent", priority: "urgent", updated_at_ms: 50 }),
    ];
    const originalOrder = tasks.map((t) => t.id);

    const sorted = sortKanbanTasks(tasks, "todo");
    expect(tasks.map((t) => t.id)).toEqual(originalOrder);
    expect(sorted.map((t) => t.id)).toEqual([
      "urgent",
      "high",
      "med-due-soon",
      "med-due-late",
      "med-nodue-new",
      "med-nodue-old",
      "low",
    ]);
  });

  test("sortKanbanTasks sorts done and cancelled columns by completion/updated time desc then title asc", () => {
    const mkDone = (overrides: Partial<TaskDto>): TaskDto => ({
      id: "d",
      title: "Done",
      status: "done",
      priority: "low",
      tags: [],
      active_ms: 0,
      active_secs: 0,
      intervals: [],
      blocked_by: [],
      created_at_ms: 100,
      updated_at_ms: 100,
      deleted: false,
      ...overrides,
    });

    const tasks: TaskDto[] = [
      mkDone({ id: "old", title: "Old", completed_at_ms: 100, updated_at_ms: 500 }),
      mkDone({ id: "tie-b", title: "Beta", completed_at_ms: 300, updated_at_ms: 300 }),
      mkDone({ id: "tie-a", title: "Alpha", completed_at_ms: 300, updated_at_ms: 300 }),
      mkDone({ id: "fallback", title: "Fallback", updated_at_ms: 400 }),
    ];

    expect(sortKanbanTasks(tasks, "done").map((t) => t.id)).toEqual([
      "fallback",
      "tie-a",
      "tie-b",
      "old",
    ]);
    expect(sortKanbanTasks(tasks, "cancelled").map((t) => t.id)).toEqual([
      "fallback",
      "tie-a",
      "tie-b",
      "old",
    ]);
  });

  test("partitionVisibleTags splits visible tags and overflow cleanly", () => {
    expect(partitionVisibleTags([])).toEqual({ visible: [], overflow: [] });
    expect(partitionVisibleTags(["a", "b"])).toEqual({ visible: ["a", "b"], overflow: [] });
    expect(partitionVisibleTags(["a", "b", "c"])).toEqual({
      visible: ["a", "b", "c"],
      overflow: [],
    });
    expect(partitionVisibleTags(["a", "b", "c", "d", "e"], 3)).toEqual({
      visible: ["a", "b", "c"],
      overflow: ["d", "e"],
    });
    expect(partitionVisibleTags(["a", "b"], 0)).toEqual({
      visible: [],
      overflow: ["a", "b"],
    });
  });

  test("normalizeTag and normalizeTaskTags clean, lowercase, collapse whitespace, and deduplicate", () => {
    expect(normalizeTag("  ##Backend  ")).toBe("backend");
    expect(normalizeTag("  #API   v2 ")).toBe("api-v2");
    expect(normalizeTag("#  Perf")).toBe("perf");
    expect(normalizeTag("   ")).toBe("");
    expect(normalizeTag("###")).toBe("");

    expect(
      normalizeTaskTags(["#Backend", "backend", "  ", "###", "#API v2", "perf", "API   v2"]),
    ).toEqual(["backend", "api-v2", "perf"]);
  });

  test("parseQuickAddInput extracts inline #tags while preserving URLs, standalone #, and non-empty fallback", () => {
    expect(parseQuickAddInput("Fix cache race #perf #backend")).toEqual({
      title: "Fix cache race",
      tags: ["perf", "backend"],
    });
    expect(parseQuickAddInput("#Urgent Fix #API/v2 #urgent")).toEqual({
      title: "Fix",
      tags: ["urgent", "api/v2"],
    });
    expect(parseQuickAddInput("Review https://example.com/docs#section # 123 #docs")).toEqual({
      title: "Review https://example.com/docs#section # 123",
      tags: ["docs"],
    });
    expect(parseQuickAddInput("   #perf #backend  ")).toEqual({
      title: "#perf #backend",
      tags: ["perf", "backend"],
    });
    expect(parseQuickAddInput("   ")).toEqual({ title: "", tags: [] });
  });

  test("collectTaskTagsWithCounts counts normalized tags on non-deleted tasks sorted by count desc then tag asc", () => {
    const mkTask = (id: string, tags: string[], deleted = false): TaskDto => ({
      id,
      title: id,
      status: "todo",
      priority: "medium",
      tags,
      active_ms: 0,
      active_secs: 0,
      intervals: [],
      blocked_by: [],
      created_at_ms: 1,
      updated_at_ms: 1,
      deleted,
    });

    const tasks: TaskDto[] = [
      mkTask("t1", ["hosting", "#Security", "security"]),
      mkTask("t2", ["hosting", "ops"]),
      mkTask("t3", ["api", "hosting"]),
      mkTask("t4", ["deleted-tag", "hosting"], true),
      mkTask("t5", []),
    ];

    expect(collectTaskTagsWithCounts(tasks)).toEqual([
      { tag: "hosting", count: 3 },
      { tag: "api", count: 1 },
      { tag: "ops", count: 1 },
      { tag: "security", count: 1 },
    ]);
  });

  test("filterTasksByTags handles any, all, empty selection, and untaggedOnly", () => {
    const mkTask = (id: string, tags: string[]): TaskDto => ({
      id,
      title: id,
      status: "todo",
      priority: "medium",
      tags,
      active_ms: 0,
      active_secs: 0,
      intervals: [],
      blocked_by: [],
      created_at_ms: 1,
      updated_at_ms: 1,
      deleted: false,
    });

    const tasks: TaskDto[] = [
      mkTask("a", ["perf", "backend"]),
      mkTask("b", ["perf"]),
      mkTask("c", ["frontend"]),
      mkTask("d", []),
    ];

    expect(filterTasksByTags(tasks, [], "any").map((t) => t.id)).toEqual(["a", "b", "c", "d"]);
    expect(filterTasksByTags(tasks, ["#Perf", "frontend"], "any").map((t) => t.id)).toEqual([
      "a",
      "b",
      "c",
    ]);
    expect(filterTasksByTags(tasks, ["perf", "backend"], "all").map((t) => t.id)).toEqual(["a"]);
    expect(filterTasksByTags(tasks, ["perf"], "any", true).map((t) => t.id)).toEqual(["d"]);
  });

  test("computeTagTransition updates tags for drag-and-drop between tag columns and Untagged", () => {
    expect(computeTagTransition(["a", "b"], "a", "c")).toEqual(["b", "c"]);
    expect(computeTagTransition(["a", "b"], "a", "b")).toEqual(["b"]);
    expect(computeTagTransition(["a", "b"], "a", "a")).toEqual(["a", "b"]);
    expect(computeTagTransition([], null, "#Backend")).toEqual(["backend"]);
    expect(computeTagTransition(["a", "b"], "a", null)).toEqual([]);
    expect(computeTagTransition(["#A", "b"], "a", "#C")).toEqual(["b", "c"]);
  });
});
