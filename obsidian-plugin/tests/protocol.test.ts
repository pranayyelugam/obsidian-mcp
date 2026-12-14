import { describe, expect, test } from "bun:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { McpStdioClient } from "../src/protocol";

function findRustBinary(): string {
  const repoRoot = path.resolve(import.meta.dir, "../..");
  const candidates = [
    path.join(repoRoot, "target", "debug", "obsidian-mcp"),
    path.join(repoRoot, "target", "release", "obsidian-mcp"),
  ];
  const found = candidates.find((p) => fs.existsSync(p));
  if (!found) {
    throw new Error(
      `Compiled obsidian-mcp binary not found in target/{debug,release}. Run 'cargo build --offline' first.`,
    );
  }
  return found;
}

describe("McpStdioClient E2E against real obsidian-mcp binary", () => {
  test("full workspace, task, scratchpad, reminder, search, and graph lifecycle", async () => {
    const binaryPath = findRustBinary();
    const tmpVault = fs.mkdtempSync(path.join(os.tmpdir(), "omcp-plugin-e2e-"));
    fs.mkdirSync(path.join(tmpVault, ".obsidian"), { recursive: true });
    fs.writeFileSync(
      path.join(tmpVault, "Architecture.md"),
      "# System Architecture\n\nSee [[Networking]] for mutual TLS handshakes.\n",
      "utf8",
    );
    fs.writeFileSync(
      path.join(tmpVault, "Networking.md"),
      "# Networking\n\nmTLS certificates and mesh routing.\n",
      "utf8",
    );

    const client = new McpStdioClient({
      binaryPath,
      vaultPath: tmpVault,
      autoSyncProjections: true,
      requestTimeoutMs: 20_000,
    });

    try {
      await client.start();
      expect(client.getState()).toBe("connected");

      const stats = await client.vaultStats();
      expect(stats.stats?.note_count).toBeGreaterThanOrEqual(2);

      const spaceRes = await client.createSpace({
        name: "Personal",
        description: "Life and health workspace",
      });
      const spaceId = spaceRes.space!.id;

      const parentProj = await client.createProject({
        space: spaceId,
        name: "Health",
        include_subproject_tasks: true,
      });
      const childProj = await client.createProject({
        space: spaceId,
        name: "Mom",
        parent_project: parentProj.project!.id,
      });
      expect(childProj.project?.parent_project_id).toBe(parentProj.project!.id);

      const taskRes = await client.createTask({
        title: "Schedule annual checkup",
        priority: "high",
        space: spaceId,
        project: childProj.project!.id,
        note_ref: "Architecture.md",
      });
      const taskId = taskRes.task!.id;
      expect(taskRes.task?.status).toBe("todo");

      const started = await client.transitionTask(taskId, "in_progress");
      expect(started.task?.status).toBe("in_progress");

      const finished = await client.transitionTask(taskId, "done");
      expect(finished.task?.status).toBe("done");

      const padCreated = await client.appendScratchpad({
        space: spaceId,
        project: childProj.project!.id,
        title: "Clinic phone notes",
        kind: "investigation",
        body: "Open Mon-Fri 8am-5pm.",
        pin: true,
      });
      const padId = padCreated.scratchpad!.id;

      const padFull = await client.readScratchpad(padId);
      expect(padFull.scratchpad?.body).toBe("Open Mon-Fri 8am-5pm.");

      const unpinned = await client.pinScratchpad(padId, false);
      expect(unpinned.scratchpad?.pin).toBe(false);

      const rem = await client.createReminder({
        message: "Follow up on clinic labs",
        trigger_type: "at",
        fire_at: "+1h",
        project: childProj.project!.id,
      });
      expect(rem.reminder?.message).toBe("Follow up on clinic labs");

      const remList = await client.listReminders();
      expect((remList.reminders ?? []).some((r) => r.id === rem.reminder!.id)).toBe(true);

      const graph = await client.queryGraph({ query: "hubs", limit: 10 });
      expect((graph.hubs ?? []).length).toBeGreaterThanOrEqual(2);

      const search = await client.searchVault({ query: "mutual TLS", mode: "hybrid" });
      expect(search.hits.length).toBeGreaterThan(0);

      // Verify auto-generated projection exists in nested path
      const nestedBoard = path.join(tmpVault, "Spaces", "personal", "health", "mom", "_board.md");
      expect(fs.existsSync(nestedBoard)).toBe(true);
    } finally {
      await client.stop();
      fs.rmSync(tmpVault, { recursive: true, force: true });
    }
  });
});
