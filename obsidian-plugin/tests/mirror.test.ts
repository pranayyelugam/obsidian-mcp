import { describe, expect, test } from "bun:test";
import { spawn } from "node:child_process";
import * as crypto from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  MAX_MIRROR_FILE_BYTES,
  buildConflictCopyPath,
  isMirrorableRemotePath,
  pullVaultMirror,
  sha256Hex,
  type MirrorManifest,
  type MirrorVaultFs,
} from "../src/mirror";
import { McpHttpClient, type BaseMcpClient } from "../src/protocol";

function findHubBinary(): string {
  const repoRoot = path.resolve(import.meta.dir, "../..");
  const candidates = [
    path.join(repoRoot, "target", "debug", "obsidian-mcp-hub"),
    path.join(repoRoot, "target", "release", "obsidian-mcp-hub"),
  ];
  const found = candidates.find((p) => fs.existsSync(p));
  if (!found) {
    throw new Error(
      "Compiled obsidian-mcp-hub binary not found in target/{debug,release}. Run 'cargo build --offline -p obsidian-hub' first.",
    );
  }
  return found;
}

function createNodeMirrorFs(rootDir: string, manifestRelPath: string): MirrorVaultFs {
  const resolveInside = (relPath: string): string => {
    const clean = relPath.replace(/^\/+/, "");
    const abs = path.resolve(rootDir, clean);
    const rootWithSep = rootDir.endsWith(path.sep) ? rootDir : rootDir + path.sep;
    if (abs !== rootDir && !abs.startsWith(rootWithSep)) {
      throw new Error(`Path escapes client vault root: ${relPath}`);
    }
    return abs;
  };

  return {
    async exists(relPath: string): Promise<boolean> {
      return fs.existsSync(resolveInside(relPath));
    },
    async readBinary(relPath: string): Promise<Uint8Array> {
      return new Uint8Array(fs.readFileSync(resolveInside(relPath)));
    },
    async writeBinary(relPath: string, data: Uint8Array): Promise<void> {
      const abs = resolveInside(relPath);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, data);
    },
    async mkdir(relDir: string): Promise<void> {
      fs.mkdirSync(resolveInside(relDir), { recursive: true });
    },
    async remove(relPath: string): Promise<void> {
      fs.rmSync(resolveInside(relPath), { force: true });
    },
    async readManifest(): Promise<MirrorManifest | null> {
      const abs = resolveInside(manifestRelPath);
      if (!fs.existsSync(abs)) {
        return null;
      }
      try {
        const parsed = JSON.parse(fs.readFileSync(abs, "utf8")) as Partial<MirrorManifest> | null;
        if (
          !parsed ||
          typeof parsed !== "object" ||
          parsed.version !== 1 ||
          !parsed.files ||
          typeof parsed.files !== "object"
        ) {
          return null;
        }
        return parsed as MirrorManifest;
      } catch {
        return null;
      }
    },
    async writeManifest(manifest: MirrorManifest): Promise<void> {
      const abs = resolveInside(manifestRelPath);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, JSON.stringify(manifest, null, 2), "utf8");
    },
  };
}

// Valid minimal 1x1 transparent PNG (67 bytes)
const MINIMAL_PNG_BYTES = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

describe("mirror unit helpers", () => {
  test("sha256Hex matches known vectors and multi-block inputs", () => {
    expect(sha256Hex(new Uint8Array(0))).toBe(
      "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    );
    expect(sha256Hex(new TextEncoder().encode("hello"))).toBe(
      "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
    );

    const longInput = new TextEncoder().encode("Obsidian-MCP Merkle Mirror Test ".repeat(20));
    const expected = crypto.createHash("sha256").update(longInput).digest("hex");
    expect(sha256Hex(longInput)).toBe(expected);
  });

  test("isMirrorableRemotePath blocks unsafe/hidden paths and gates media by includeMedia", () => {
    expect(isMirrorableRemotePath(".obsidian-mcp/store.obsp", true)).toBe(false);
    expect(isMirrorableRemotePath(".obsidian/data.json", true)).toBe(false);
    expect(isMirrorableRemotePath("../escape.md", true)).toBe(false);
    expect(isMirrorableRemotePath(".git/config", true)).toBe(false);
    expect(isMirrorableRemotePath("foo\\bar.md", true)).toBe(false);
    expect(isMirrorableRemotePath("archive.zip", true)).toBe(false);
    expect(isMirrorableRemotePath("", true)).toBe(false);
    expect(isMirrorableRemotePath("/leading.md", true)).toBe(false);
    expect(isMirrorableRemotePath("trailing/", true)).toBe(false);
    expect(isMirrorableRemotePath("bad\x00note.md", true)).toBe(false);

    expect(isMirrorableRemotePath("Notes/Test.md", false)).toBe(true);
    expect(isMirrorableRemotePath("Diagrams/Arch.excalidraw.md", false)).toBe(true);
    expect(isMirrorableRemotePath("Boards/Roadmap.canvas", false)).toBe(true);
    expect(isMirrorableRemotePath("Views/Projects.base", false)).toBe(true);

    expect(isMirrorableRemotePath("Assets/image.png", false)).toBe(false);
    expect(isMirrorableRemotePath("Docs/spec.pdf", false)).toBe(false);
    expect(isMirrorableRemotePath("Assets/image.PNG", true)).toBe(true);
    expect(isMirrorableRemotePath("Docs/spec.pdf", true)).toBe(true);

    // Windows reserved device names (bare or before first '.') on any segment
    expect(isMirrorableRemotePath("CON.md", true)).toBe(false);
    expect(isMirrorableRemotePath("Notes/NUL.md", true)).toBe(false);
    expect(isMirrorableRemotePath("aux.excalidraw.md", true)).toBe(false);
    expect(isMirrorableRemotePath("COM1.pdf", true)).toBe(false);
    expect(isMirrorableRemotePath("lpt9.png", true)).toBe(false);
    expect(isMirrorableRemotePath("PRN/note.md", true)).toBe(false);
    expect(isMirrorableRemotePath("Console.md", false)).toBe(true);

    // Reject paths exceeding 512 characters
    const ok512 = `${"a".repeat(509)}.md`;
    expect(ok512.length).toBe(512);
    expect(isMirrorableRemotePath(ok512, false)).toBe(true);
    expect(isMirrorableRemotePath(`${"a".repeat(510)}.md`, false)).toBe(false);
  });

  function createMemoryMirrorFs(): {
    fs: MirrorVaultFs;
    files: Map<string, Uint8Array>;
    getManifest: () => MirrorManifest | null;
  } {
    const files = new Map<string, Uint8Array>();
    let manifest: MirrorManifest | null = null;
    return {
      files,
      getManifest: () => manifest,
      fs: {
        async exists(relPath: string): Promise<boolean> {
          return files.has(relPath);
        },
        async readBinary(relPath: string): Promise<Uint8Array> {
          const data = files.get(relPath);
          if (!data) throw new Error(`Missing file: ${relPath}`);
          return data;
        },
        async writeBinary(relPath: string, data: Uint8Array): Promise<void> {
          files.set(relPath, new Uint8Array(data));
        },
        async mkdir(): Promise<void> {},
        async remove(relPath: string): Promise<void> {
          files.delete(relPath);
        },
        async readManifest(): Promise<MirrorManifest | null> {
          return manifest;
        },
        async writeManifest(next: MirrorManifest): Promise<void> {
          manifest = next;
        },
      },
    };
  }

  test("pullVaultMirror strips URL credentials before saving manifest.remoteUrl", async () => {
    const mem = createMemoryMirrorFs();
    const noteBytes = new TextEncoder().encode("# Hello\n");
    const mockClient = {
      async vaultStats() {
        return {
          vault_hash: "vh-1",
          vault_name: "TestVault",
          stats: { vault_hash: "vh-1", vault_name: "TestVault", image_count: 0 },
        };
      },
      async vaultTree() {
        return {
          tree: [
            {
              rel_path: "Hello.md",
              is_dir: false,
              depth: 1,
              size: noteBytes.byteLength,
              mtime_ms: 1000,
            },
          ],
          next_cursor: undefined,
        };
      },
      async vaultChanges() {
        return { changes: { current_hash: "fm-1" } };
      },
      async readVaultFileResource() {
        return { bytes: noteBytes, isBinary: false, mimeType: "text/markdown" };
      },
    } as unknown as BaseMcpClient;

    const report = await pullVaultMirror(mockClient, mem.fs, {
      remoteUrl: "https://user:secret@example.com/mcp",
      includeMedia: false,
      deleteRemovedFiles: true,
    });

    expect(report.errors).toEqual([]);
    expect(report.pulled).toBe(1);
    expect(mem.getManifest()?.remoteUrl).toBe("https://example.com/mcp");
  });

  test("pullVaultMirror skips oversized files and records error without advancing lastVaultHash", async () => {
    const mem = createMemoryMirrorFs();
    const smallBytes = new TextEncoder().encode("# Small\n");
    const oversizedBytes = new Uint8Array(MAX_MIRROR_FILE_BYTES + 1);

    const mockClient = {
      async vaultStats() {
        return {
          vault_hash: "vh-2",
          vault_name: "TestVault",
          stats: { vault_hash: "vh-2", vault_name: "TestVault", image_count: 0 },
        };
      },
      async vaultTree() {
        return {
          tree: [
            {
              rel_path: "Small.md",
              is_dir: false,
              depth: 1,
              size: smallBytes.byteLength,
              mtime_ms: 1000,
            },
            {
              rel_path: "TooBig.md",
              is_dir: false,
              depth: 1,
              size: oversizedBytes.byteLength,
              mtime_ms: 1000,
            },
          ],
          next_cursor: undefined,
        };
      },
      async vaultChanges() {
        return { changes: { current_hash: "fm-2" } };
      },
      async readVaultFileResource(relPath: string) {
        if (relPath === "TooBig.md") {
          return { bytes: oversizedBytes, isBinary: false, mimeType: "text/markdown" };
        }
        return { bytes: smallBytes, isBinary: false, mimeType: "text/markdown" };
      },
    } as unknown as BaseMcpClient;

    const report = await pullVaultMirror(mockClient, mem.fs, {
      remoteUrl: "https://example.com/mcp",
      includeMedia: false,
      deleteRemovedFiles: true,
    });

    expect(report.pulled).toBe(1);
    expect(mem.files.has("Small.md")).toBe(true);
    expect(mem.files.has("TooBig.md")).toBe(false);
    expect(report.errors.length).toBe(1);
    expect(report.errors[0].path).toBe("TooBig.md");
    expect(report.errors[0].message).toContain(`${MAX_MIRROR_FILE_BYTES}`);
    expect(mem.getManifest()?.lastVaultHash).toBe("");
  });

  test("buildConflictCopyPath preserves .excalidraw.md, .md, dirs, and suffixIndex", () => {
    const ts = Date.UTC(2026, 11, 22, 20, 30, 0); // 2026-12-22 20:30 UTC
    expect(buildConflictCopyPath("Arch.excalidraw.md", ts)).toBe(
      "Arch.local-edit-20261222-2030.excalidraw.md",
    );
    expect(buildConflictCopyPath("Notes/A.md", ts)).toBe(
      "Notes/A.local-edit-20261222-2030.md",
    );
    expect(buildConflictCopyPath("Notes/A.md", ts, 1)).toBe(
      "Notes/A.local-edit-20261222-2030-2.md",
    );
    expect(buildConflictCopyPath("Diagrams/Flow.Excalidraw.md", ts, 2)).toBe(
      "Diagrams/Flow.local-edit-20261222-2030-3.Excalidraw.md",
    );
  });
});

describe("pullVaultMirror E2E with obsidian-mcp-hub", () => {
  test("tree initial pull, noop, merkle delta, and conflict-safe edits/deletes", async () => {
    const binaryPath = findHubBinary();
    const hubVault = fs.mkdtempSync(path.join(os.tmpdir(), "omcp-mirror-hub-"));
    const clientVault = fs.mkdtempSync(path.join(os.tmpdir(), "omcp-mirror-client-"));

    fs.mkdirSync(path.join(hubVault, ".obsidian"), { recursive: true });
    fs.mkdirSync(path.join(hubVault, "Spaces", "projects"), { recursive: true });
    fs.mkdirSync(path.join(hubVault, "Diagrams"), { recursive: true });
    fs.mkdirSync(path.join(hubVault, "Assets"), { recursive: true });

    const initialFiles: Array<[string, string | Buffer]> = [
      ["Root.md", "# Root Note\n\nInitial root body.\n"],
      ["Spaces/projects/Architecture & Design.md", "# Architecture & Design\n\nDesign doc.\n"],
      ["Spaces/projects/ToDelete.md", "# To Delete\n\nWill be deleted later.\n"],
      ["Spaces/projects/EditConflict.md", "# Edit Conflict\n\nOriginal synced content.\n"],
      ["Spaces/projects/DeleteConflict.md", "# Delete Conflict\n\nOriginal before remote delete.\n"],
      [
        "Diagrams/System.excalidraw.md",
        "---\nexcalidraw-plugin: parsed\n---\n# Excalidraw\n```json\n{\"type\":\"excalidraw\"}\n```\n",
      ],
      ["Assets/pixel.png", MINIMAL_PNG_BYTES],
    ];

    for (const [relPath, content] of initialFiles) {
      const abs = path.join(hubVault, relPath);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, content);
    }

    const tokenFile = path.join(hubVault, "http-token");
    const secretToken = "omcp_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    fs.writeFileSync(tokenFile, `${secretToken}\n`, { encoding: "utf8", mode: 0o600 });
    fs.chmodSync(tokenFile, 0o600);

    const serverProc = spawn(
      binaryPath,
      [
        "serve",
        "--vault",
        hubVault,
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

    const client = new McpHttpClient({
      serverUrl,
      authToken: secretToken,
      requestTimeoutMs: 15_000,
    });
    const clientFs = createNodeMirrorFs(clientVault, ".obsidian/plugins/obsidian-mcp/mirror-manifest.json");

    try {
      await client.start();

      // Create .obsidian-mcp/store.obsp on hub to verify it is NEVER mirrored to client
      await client.createSpace({ name: "CoreSpace", description: "Mirror isolation check" });
      expect(fs.existsSync(path.join(hubVault, ".obsidian-mcp", "store.obsp"))).toBe(true);

      // 2. First pull into empty client vault -> tree mode
      const report1 = await pullVaultMirror(client, clientFs, {
        remoteUrl: serverUrl,
        includeMedia: true,
        deleteRemovedFiles: true,
      });
      expect(report1.mode).toBe("tree");
      expect(report1.errors).toEqual([]);
      expect(report1.conflicts).toEqual([]);
      expect(report1.pulled).toBeGreaterThanOrEqual(initialFiles.length);
      expect(fs.existsSync(path.join(clientVault, ".obsidian-mcp"))).toBe(false);

      for (const [relPath] of initialFiles) {
        const hubBytes = fs.readFileSync(path.join(hubVault, relPath));
        const clientBytes = fs.readFileSync(path.join(clientVault, relPath));
        expect(Buffer.compare(clientBytes, hubBytes)).toBe(0);
      }

      const manifest1 = await clientFs.readManifest();
      expect(manifest1).not.toBeNull();
      expect(manifest1?.version).toBe(1);
      expect(manifest1?.lastVaultHash).toBe(report1.vaultHash);

      // 3. Second pull with no changes -> noop mode
      const report2 = await pullVaultMirror(client, clientFs, {
        remoteUrl: serverUrl,
        includeMedia: true,
        deleteRemovedFiles: true,
      });
      expect(report2.mode).toBe("noop");
      expect(report2.pulled).toBe(0);

      // 4. Create new note, modify existing note, and delete note on hub -> delta mode
      fs.writeFileSync(
        path.join(hubVault, "Spaces", "projects", "NewDeltaNote.md"),
        "# New Delta Note\n\nAdded while away.\n",
        "utf8",
      );
      fs.writeFileSync(
        path.join(hubVault, "Root.md"),
        "# Root Note\n\nUpdated on hub.\n",
        "utf8",
      );
      fs.rmSync(path.join(hubVault, "Spaces", "projects", "ToDelete.md"));

      // Wait for hub watch tick (~300ms interval)
      await new Promise((r) => setTimeout(r, 700));

      const report3 = await pullVaultMirror(client, clientFs, {
        remoteUrl: serverUrl,
        includeMedia: true,
        deleteRemovedFiles: true,
      });
      expect(report3.mode).toBe("delta");
      expect(report3.errors).toEqual([]);
      expect(report3.pulled).toBe(2);
      expect(report3.deleted).toBe(1);
      expect(fs.existsSync(path.join(clientVault, "Spaces", "projects", "ToDelete.md"))).toBe(false);
      expect(fs.readFileSync(path.join(clientVault, "Spaces", "projects", "NewDeltaNote.md"), "utf8")).toBe(
        "# New Delta Note\n\nAdded while away.\n",
      );
      expect(fs.readFileSync(path.join(clientVault, "Root.md"), "utf8")).toBe(
        "# Root Note\n\nUpdated on hub.\n",
      );

      // 5. Modify mirrored note locally (flight edit) AND on hub -> preserved-local-edit conflict
      const flightEditContent = "# Edit Conflict\n\nLocal flight edit on iPad.\n";
      const hubLatestContent = "# Edit Conflict\n\nHub latest content from desktop.\n";
      fs.writeFileSync(
        path.join(clientVault, "Spaces", "projects", "EditConflict.md"),
        flightEditContent,
        "utf8",
      );
      fs.writeFileSync(
        path.join(hubVault, "Spaces", "projects", "EditConflict.md"),
        hubLatestContent,
        "utf8",
      );

      await new Promise((r) => setTimeout(r, 700));

      const conflictNowMs = Date.UTC(2026, 11, 22, 20, 30, 0);
      const report4 = await pullVaultMirror(client, clientFs, {
        remoteUrl: serverUrl,
        includeMedia: true,
        deleteRemovedFiles: true,
        nowMs: conflictNowMs,
      });
      expect(report4.errors).toEqual([]);
      expect(report4.conflicts.length).toBe(1);
      expect(report4.conflicts[0].reason).toBe("preserved-local-edit");
      expect(report4.conflicts[0].path).toBe("Spaces/projects/EditConflict.md");
      expect(report4.conflicts[0].backupPath).toBe(
        "Spaces/projects/EditConflict.local-edit-20261222-2030.md",
      );
      expect(
        fs.readFileSync(path.join(clientVault, report4.conflicts[0].backupPath!), "utf8"),
      ).toBe(flightEditContent);
      expect(
        fs.readFileSync(path.join(clientVault, "Spaces", "projects", "EditConflict.md"), "utf8"),
      ).toBe(hubLatestContent);

      // 6. Modify another mirrored note locally AND delete it on hub -> kept-local-edit-of-deleted-file
      const keptLocalEdit = "# Delete Conflict\n\nUser kept editing offline.\n";
      fs.writeFileSync(
        path.join(clientVault, "Spaces", "projects", "DeleteConflict.md"),
        keptLocalEdit,
        "utf8",
      );
      fs.rmSync(path.join(hubVault, "Spaces", "projects", "DeleteConflict.md"));

      await new Promise((r) => setTimeout(r, 700));

      const report5 = await pullVaultMirror(client, clientFs, {
        remoteUrl: serverUrl,
        includeMedia: true,
        deleteRemovedFiles: true,
      });
      expect(report5.errors).toEqual([]);
      expect(
        report5.conflicts.some(
          (c) =>
            c.path === "Spaces/projects/DeleteConflict.md" &&
            c.reason === "kept-local-edit-of-deleted-file",
        ),
      ).toBe(true);
      expect(
        fs.existsSync(path.join(clientVault, "Spaces", "projects", "DeleteConflict.md")),
      ).toBe(true);
      expect(
        fs.readFileSync(path.join(clientVault, "Spaces", "projects", "DeleteConflict.md"), "utf8"),
      ).toBe(keptLocalEdit);
    } finally {
      await client.stop();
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
      fs.rmSync(hubVault, { recursive: true, force: true });
      fs.rmSync(clientVault, { recursive: true, force: true });
    }
  }, 20_000);
});
