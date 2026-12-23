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
});
