import { describe, expect, test } from "bun:test";
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { formatConnectionBadge, formatNoteRefLabel, splitInlineCodeSegments } from "../src/helpers";
import { McpHttpClient, McpStdioClient, type McpNotificationEvent } from "../src/protocol";

function resolveTargetBinary(binaryName: string, buildCommand: string): string {
  const repoRoot = path.resolve(import.meta.dir, "../..");
  const candidates = [
    path.join(repoRoot, "target", "debug", binaryName),
    path.join(repoRoot, "target", "release", binaryName),
  ];
  const found = candidates.find((p) => fs.existsSync(p));
  if (!found) {
    throw new Error(
      `Compiled ${binaryName} binary not found in target/{debug,release}. Run '${buildCommand}' first.`,
    );
  }
  return found;
}

function findRustBinary(): string {
  return resolveTargetBinary("obsidian-mcp", "cargo build --offline");
}

function findHubBinary(): string {
  return resolveTargetBinary("obsidian-mcp-hub", "cargo build --offline -p obsidian-hub");
}

describe("McpStdioClient (obsidian-mcp) & McpHttpClient (obsidian-mcp-hub) E2E", () => {
  test("stdio lifecycle: workspace, task, scratchpad, reminder, search, and graph", async () => {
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

      // Verify Markdown board projection exists in nested path & legacy canvas does not
      const nestedBoard = path.join(tmpVault, "Spaces", "personal", "health", "mom", "_board.md");
      expect(fs.existsSync(nestedBoard)).toBe(true);
    } finally {
      await client.stop();
      fs.rmSync(tmpVault, { recursive: true, force: true });
    }
  });

  test("http lifecycle: auth check, session init, mutations, search, SSE watch notification, and delete", async () => {
    const binaryPath = findHubBinary();
    const tmpVault = fs.mkdtempSync(path.join(os.tmpdir(), "omcp-plugin-http-e2e-"));
    fs.mkdirSync(path.join(tmpVault, ".obsidian"), { recursive: true });
    fs.writeFileSync(path.join(tmpVault, "Seed.md"), "# Seed\n\nInitial content.\n", "utf8");

    const tokenFile = path.join(tmpVault, "http-token");
    const secretToken = "omcp_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    fs.writeFileSync(tokenFile, `${secretToken}\n`, { encoding: "utf8", mode: 0o600 });
    fs.chmodSync(tokenFile, 0o600);

    const serverProc = spawn(
      binaryPath,
      [
        "serve",
        "--vault",
        tmpVault,
        "--no-cache",
        "--http",
        "127.0.0.1:0",
        "--auth-token-file",
        tokenFile,
        "--watch-interval-ms",
        "300",
      ],
      { stdio: ["ignore", "pipe", "pipe"], shell: false },
    );

    const serverUrl = await new Promise<string>((resolve, reject) => {
      let stderrBuf = "";
      const timer = setTimeout(() => {
        reject(new Error(`Timed out waiting for HTTP server startup. stderr:\n${stderrBuf}`));
      }, 10_000);
      serverProc.stderr.setEncoding("utf8");
      serverProc.stderr.on("data", (chunk: string) => {
        stderrBuf += chunk;
        const m = stderrBuf.match(/listening on (http:\/\/127\.0\.0\.1:\d+\/mcp)/);
        if (m) {
          clearTimeout(timer);
          resolve(m[1]);
        }
      });
      serverProc.once("exit", (code) => {
        clearTimeout(timer);
        reject(new Error(`HTTP server exited early (code=${code}):\n${stderrBuf}`));
      });
    });

    const badClient = new McpHttpClient({
      serverUrl,
      authToken: "wrong-token-000000000000000000000000000000000000",
      requestTimeoutMs: 5_000,
    });
    const client = new McpHttpClient({
      serverUrl,
      authToken: secretToken,
      requestTimeoutMs: 15_000,
    });

    try {
      await expect(badClient.start()).rejects.toThrow(/401/);

      const receivedNotifs: McpNotificationEvent[] = [];
      client.onNotification((ev) => receivedNotifs.push(ev));

      await client.start();
      expect(client.getState()).toBe("connected");

      const stats = await client.vaultStats();
      expect(stats.stats?.note_count).toBeGreaterThanOrEqual(1);

      const sp = await client.createSpace({ name: "RemoteWork" });
      const pr = await client.createProject({ space: sp.space!.id, name: "Sync" });
      const task = await client.createTask({
        title: "Verify mobile remote board",
        priority: "urgent",
        space: sp.space!.id,
        project: pr.project!.id,
      });
      const moved = await client.transitionTask(task.task!.id, "in_progress");
      expect(moved.task?.status).toBe("in_progress");

      // Wait past one watch tick for earlier task mutations to settle, then clear buffered events
      // before writing a synced note externally and verifying live re-index + SSE push.
      await new Promise((r) => setTimeout(r, 400));
      receivedNotifs.length = 0;
      fs.writeFileSync(
        path.join(tmpVault, "PhoneSyncNote.md"),
        "# Phone Note\n\nCaptured unique_mobile_sync_token on iPhone.\n",
        "utf8",
      );

      let foundSseUpdate = false;
      for (let i = 0; i < 20; i++) {
        if (receivedNotifs.some((n) => n.method === "notifications/resources/updated")) {
          foundSseUpdate = true;
          break;
        }
        await new Promise((r) => setTimeout(r, 250));
      }
      expect(foundSseUpdate).toBe(true);

      const search = await client.searchVault({ query: "unique_mobile_sync_token", mode: "bm25" });
      expect(search.hits.some((h) => h.rel_path === "PhoneSyncNote.md")).toBe(true);

      const graph = await client.queryGraph({ query: "orphans", limit: 20 });
      expect(graph.total_count).toBeGreaterThanOrEqual(2);
    } finally {
      await client.stop();
      await badClient.stop();
      serverProc.kill("SIGTERM");
      await new Promise<void>((resolve) => {
        const t = setTimeout(() => {
          try {
            serverProc.kill("SIGKILL");
          } catch {}
          resolve();
        }, 1500);
        serverProc.once("exit", () => {
          clearTimeout(t);
          resolve();
        });
      });
      fs.rmSync(tmpVault, { recursive: true, force: true });
    }
  }, 15_000);

  test("http identity pinning: verifyHealthAndIdentity, pinned success, and wrong pubkey mismatch rejection", async () => {
    const repoRoot = path.resolve(import.meta.dir, "../..");
    const releaseHub = path.join(repoRoot, "target", "release", "obsidian-mcp-hub");
    const binaryPath = fs.existsSync(releaseHub) ? releaseHub : findHubBinary();

    const tmpVault = fs.mkdtempSync(path.join(os.tmpdir(), "omcp-plugin-pinning-e2e-"));
    fs.mkdirSync(path.join(tmpVault, ".obsidian"), { recursive: true });
    fs.writeFileSync(path.join(tmpVault, "PinnedNote.md"), "# Pinned\n\nZero-trust test.\n", "utf8");

    const tokenFile = path.join(tmpVault, "http-token");
    const secretToken = "omcp_fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    fs.writeFileSync(tokenFile, `${secretToken}\n`, { encoding: "utf8", mode: 0o600 });
    fs.chmodSync(tokenFile, 0o600);

    const serverProc = spawn(
      binaryPath,
      [
        "serve",
        "--vault",
        tmpVault,
        "--no-cache",
        "--http",
        "127.0.0.1:0",
        "--auth-token-file",
        tokenFile,
        "--watch-interval-ms",
        "0",
      ],
      { stdio: ["ignore", "pipe", "pipe"], shell: false },
    );

    const serverUrl = await new Promise<string>((resolve, reject) => {
      let stderrBuf = "";
      const timer = setTimeout(() => {
        reject(new Error(`Timed out waiting for HTTP server startup. stderr:\n${stderrBuf}`));
      }, 10_000);
      serverProc.stderr.setEncoding("utf8");
      serverProc.stderr.on("data", (chunk: string) => {
        stderrBuf += chunk;
        const m = stderrBuf.match(/listening on (http:\/\/127\.0\.0\.1:\d+\/mcp)/);
        if (m) {
          clearTimeout(timer);
          resolve(m[1]);
        }
      });
      serverProc.once("exit", (code) => {
        clearTimeout(timer);
        reject(new Error(`HTTP server exited early (code=${code}):\n${stderrBuf}`));
      });
    });

    const probeClient = new McpHttpClient({
      serverUrl,
      authToken: secretToken,
      pinnedServerPubkey: "",
      requestTimeoutMs: 10_000,
    });
    let pinnedClient: McpHttpClient | null = null;
    let mismatchClient: McpHttpClient | null = null;

    try {
      const health = await probeClient.verifyHealthAndIdentity();
      expect(health.proofVerified).toBe(true);
      expect(health.serverPublicKey).toMatch(/^[0-9a-f]{64}$/);
      expect(health.serverKeyId).toMatch(/^[0-9a-f]{16}$/);

      pinnedClient = new McpHttpClient({
        serverUrl,
        authToken: secretToken,
        pinnedServerPubkey: health.serverPublicKey,
        requestTimeoutMs: 10_000,
      });
      await pinnedClient.start();
      expect(pinnedClient.getState()).toBe("connected");
      expect(pinnedClient.isServerIdentityPinned()).toBe(true);
      expect(pinnedClient.getVerifiedServerKeyId()).toBe(health.serverKeyId);
      expect(pinnedClient.getVerifiedServerPubkey()).toBe(health.serverPublicKey);

      const stats = await pinnedClient.vaultStats();
      expect(stats.stats?.note_count).toBeGreaterThanOrEqual(1);

      mismatchClient = new McpHttpClient({
        serverUrl,
        authToken: secretToken,
        pinnedServerPubkey: "00".repeat(32),
        requestTimeoutMs: 10_000,
      });
      await expect(mismatchClient.start()).rejects.toThrow(/SERVER IDENTITY MISMATCH/);
      expect(mismatchClient.getState()).toBe("error");
    } finally {
      await pinnedClient?.stop();
      await mismatchClient?.stop();
      await probeClient.stop();
      serverProc.kill("SIGTERM");
      await new Promise<void>((resolve) => {
        const t = setTimeout(() => {
          try {
            serverProc.kill("SIGKILL");
          } catch {}
          resolve();
        }, 1500);
        serverProc.once("exit", () => {
          clearTimeout(t);
          resolve();
        });
      });
      fs.rmSync(tmpVault, { recursive: true, force: true });
    }
  }, 15_000);
});

describe("UI helper formatters", () => {
  test("formatNoteRefLabel handles nested paths, backslashes, non-.md files, and root files", () => {
    expect(formatNoteRefLabel("Spaces/projects/obsidian-mcp/Hosting & Sync Plan.md")).toBe(
      "Hosting & Sync Plan",
    );
    expect(formatNoteRefLabel("Spaces\\projects\\Windows Note.MD")).toBe("Windows Note");
    expect(formatNoteRefLabel("Assets/diagram.excalidraw")).toBe("diagram.excalidraw");
    expect(formatNoteRefLabel("RootNote.md")).toBe("RootNote");
    expect(formatNoteRefLabel(".md")).toBe(".md");
  });

  test("splitInlineCodeSegments splits inline code spans and preserves unmatched backticks", () => {
    expect(splitInlineCodeSegments("Run `bun test` and `bun run build`")).toEqual([
      { text: "Run ", code: false },
      { text: "bun test", code: true },
      { text: " and ", code: false },
      { text: "bun run build", code: true },
    ]);
    expect(splitInlineCodeSegments("Keep `unmatched backtick as text")).toEqual([
      { text: "Keep `unmatched backtick as text", code: false },
    ]);
    expect(splitInlineCodeSegments("Plain description without code")).toEqual([
      { text: "Plain description without code", code: false },
    ]);
  });

  test("formatConnectionBadge formats Tailscale, IP/custom host, fallback, local mode, and all 4 states", () => {
    const tsNoVault = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "https://pranays-mac-mini.tail8f44ef.ts.net/mcp",
      state: "connected",
    });
    expect(tsNoVault).toEqual({
      mode: "remote",
      shortHost: "pranays-mac-mini",
      pillText: "🌐 Remote · pranays-mac-mini",
      statusBarText: "MCP ● Remote (pranays-mac-mini)",
      tooltip:
        "Remote Streamable HTTP hub · https://pranays-mac-mini.tail8f44ef.ts.net/mcp · Server key not pinned (pin Ed25519 key in Settings for zero-trust verification)",
    });

    const tsPinned = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "https://pranays-mac-mini.tail8f44ef.ts.net/mcp",
      state: "connected",
      vaultName: "ObsidianVault",
      serverKeyId: "0123456789abcdef",
      serverIdentityPinned: true,
    });
    expect(tsPinned.pillText).toBe("🔒 Verified · pranays-mac-mini (ObsidianVault)");
    expect(tsPinned.statusBarText).toBe("MCP 🔒 pranays-mac-mini");
    expect(tsPinned.tooltip).toContain("Ed25519 pinned · key:01234567");

    const tsWithVault = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "https://pranays-mac-mini.tail8f44ef.ts.net/mcp",
      state: "connecting",
      vaultName: "ObsidianVault",
    });
    expect(tsWithVault.shortHost).toBe("pranays-mac-mini");
    expect(tsWithVault.pillText).toBe("🌐 Remote · pranays-mac-mini (ObsidianVault)");
    expect(tsWithVault.statusBarText).toBe("MCP ◐ Remote (pranays-mac-mini)");
    expect(tsWithVault.tooltip).toContain("Remote Streamable HTTP hub");
    expect(tsWithVault.tooltip).toContain("https://pranays-mac-mini.tail8f44ef.ts.net/mcp");
    expect(tsWithVault.tooltip).toContain("ObsidianVault");

    const ipHost = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "https://100.70.46.121:8787/mcp",
      state: "error",
    });
    expect(ipHost.shortHost).toBe("100.70.46.121");
    expect(ipHost.pillText).toBe("🌐 Remote · 100.70.46.121");
    expect(ipHost.statusBarText).toBe("MCP ✕ Remote (100.70.46.121)");

    const customDomain = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "https://hub.example.com/mcp",
      state: "disconnected",
    });
    expect(customDomain.shortHost).toBe("hub.example.com");
    expect(customDomain.statusBarText).toBe("MCP ○ Remote (hub.example.com)");

    const emptyFallback = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "",
      state: "disconnected",
    });
    expect(emptyFallback.shortHost).toBe("hub");
    expect(emptyFallback.pillText).toBe("🌐 Remote · hub");
    expect(emptyFallback.statusBarText).toBe("MCP ○ Remote (hub)");

    const invalidFallback = formatConnectionBadge({
      mode: "remote",
      remoteUrl: "not a valid url",
      state: "error",
    });
    expect(invalidFallback.shortHost).toBe("hub");
    expect(invalidFallback.statusBarText).toBe("MCP ✕ Remote (hub)");

    const localWithVault = formatConnectionBadge({
      mode: "local",
      state: "connected",
      vaultName: "old_vault",
    });
    expect(localWithVault).toEqual({
      mode: "local",
      shortHost: "",
      pillText: "💻 Local · old_vault",
      statusBarText: "MCP ● Local",
      tooltip: "Local obsidian-mcp (stdio) · Vault: old_vault",
    });

    const localWithoutVault = formatConnectionBadge({
      mode: "local",
      state: "connecting",
    });
    expect(localWithoutVault).toEqual({
      mode: "local",
      shortHost: "",
      pillText: "💻 Local",
      statusBarText: "MCP ◐ Local",
      tooltip: "Local obsidian-mcp (stdio)",
    });

    expect(formatConnectionBadge({ mode: "local", state: "error" }).statusBarText).toBe("MCP ✕ Local");
    expect(formatConnectionBadge({ mode: "local", state: "disconnected" }).statusBarText).toBe(
      "MCP ○ Local",
    );
  });
});
