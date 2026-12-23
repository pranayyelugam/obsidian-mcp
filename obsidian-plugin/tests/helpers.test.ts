import { describe, expect, test } from "bun:test";
import {
  buildProjectHierarchyLabels,
  computeGraphLayout,
  effectiveActiveSecs,
  formatDurationSecs,
  formatDueLabel,
  formatWorkspaceBanner,
  resolveBinaryCandidates,
  slugifyFilename,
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

  test("formatWorkspaceBanner covers local, remote variants, and strips URL credentials", () => {
    const localNoVault = formatWorkspaceBanner({ mode: "local" });
    expect(localNoVault).toEqual({
      showBanner: false,
      variant: "local",
      bannerText: "",
      leafPillText: "💻 Local",
      tooltip: "Local obsidian-mcp (stdio)",
    });

    const localWithVault = formatWorkspaceBanner({
      mode: "local",
      vaultName: "PersonalNotes",
    });
    expect(localWithVault.showBanner).toBe(false);
    expect(localWithVault.variant).toBe("local");
    expect(localWithVault.leafPillText).toBe("💻 Local");
    expect(localWithVault.tooltip).toBe("Local obsidian-mcp (stdio) · Vault: PersonalNotes");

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
    expect(mirroredNoCount.bannerText).toBe(
      "🌐 REMOTE · hub (MainVault) · Offline Mirror ON",
    );
    expect(mirroredNoCount.leafPillText).toBe("🌐 Remote · hub");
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
    expect(mirroredWithCount.bannerText).toBe(
      "🌐 REMOTE · my-mac (MainVault) · Offline Mirror ON (142 files)",
    );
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
    expect(metadataOnly.bannerText).toBe(
      "🌐 REMOTE HUB · notes.example.com · Metadata only (local notes not mirrored)",
    );
    expect(metadataOnly.leafPillText).toBe("🌐 Remote · notes.example.com");

    const offlineWithMirror = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "disconnected",
      offlineMirrorEnabled: true,
    });
    expect(offlineWithMirror.showBanner).toBe(true);
    expect(offlineWithMirror.variant).toBe("remote-offline");
    expect(offlineWithMirror.bannerText).toBe(
      "🌐 REMOTE (OFFLINE) · hub · Viewing cached local mirror",
    );
    expect(offlineWithMirror.leafPillText).toBe("🌐 Remote (Offline)");

    const offlineWithoutMirror = formatWorkspaceBanner({
      mode: "remote",
      remoteUrl: "https://hub.tailnet.ts.net/mcp",
      state: "error",
      offlineMirrorEnabled: false,
    });
    expect(offlineWithoutMirror.showBanner).toBe(true);
    expect(offlineWithoutMirror.variant).toBe("remote-offline");
    expect(offlineWithoutMirror.bannerText).toBe("🌐 REMOTE (OFFLINE) · hub");
    expect(offlineWithoutMirror.leafPillText).toBe("🌐 Remote (Offline)");
  });
});
