import type { DataAdapter } from "obsidian";
import { sanitizeRemoteUrl } from "./helpers";
import type { BaseMcpClient, TreeEntryDto } from "./protocol";

export const MAX_MIRROR_FILES = 10_000;
export const MAX_MIRROR_FILE_BYTES = 25 * 1024 * 1024;

function hasOwn(obj: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

// ---------------------------------------------------------------------------
// Pure-TypeScript Synchronous SHA-256 (FIPS 180-4)
// ---------------------------------------------------------------------------

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function rotr(x: number, n: number): number {
  return (x >>> n) | (x << (32 - n));
}

function processSha256Blocks(
  view: DataView,
  byteLength: number,
  state: Int32Array,
  w: Int32Array,
): void {
  let h0 = state[0];
  let h1 = state[1];
  let h2 = state[2];
  let h3 = state[3];
  let h4 = state[4];
  let h5 = state[5];
  let h6 = state[6];
  let h7 = state[7];

  for (let offset = 0; offset < byteLength; offset += 64) {
    for (let i = 0; i < 16; i++) {
      w[i] = view.getInt32(offset + i * 4, false);
    }
    for (let i = 16; i < 64; i++) {
      const w15 = w[i - 15];
      const w2 = w[i - 2];
      const s0 = rotr(w15, 7) ^ rotr(w15, 18) ^ (w15 >>> 3);
      const s1 = rotr(w2, 17) ^ rotr(w2, 19) ^ (w2 >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) | 0;
    }

    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;

    for (let i = 0; i < 64; i++) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = (e & f) ^ (~e & g);
      const temp1 = (h + S1 + ch + SHA256_K[i] + w[i]) | 0;
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) | 0;

      h = g;
      g = f;
      f = e;
      e = (d + temp1) | 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) | 0;
    }

    h0 = (h0 + a) | 0;
    h1 = (h1 + b) | 0;
    h2 = (h2 + c) | 0;
    h3 = (h3 + d) | 0;
    h4 = (h4 + e) | 0;
    h5 = (h5 + f) | 0;
    h6 = (h6 + g) | 0;
    h7 = (h7 + h) | 0;
  }

  state[0] = h0;
  state[1] = h1;
  state[2] = h2;
  state[3] = h3;
  state[4] = h4;
  state[5] = h5;
  state[6] = h6;
  state[7] = h7;
}

/** Computes lowercase hex SHA-256 digest without Node built-ins or full-file padding copies. */
export function sha256Hex(bytes: Uint8Array): string {
  const len = bytes.length;
  const fullBlockEnd = len & ~63;
  const rem = len - fullBlockEnd;
  const tailLen = rem + 9 <= 64 ? 64 : 128;

  const tail = new Uint8Array(tailLen);
  if (rem > 0) {
    tail.set(bytes.subarray(fullBlockEnd));
  }
  tail[rem] = 0x80;

  const tailView = new DataView(tail.buffer);
  const bitLen = len * 8;
  tailView.setUint32(tailLen - 8, Math.floor(bitLen / 0x100000000), false);
  tailView.setUint32(tailLen - 4, bitLen >>> 0, false);

  const state = new Int32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  const w = new Int32Array(64);

  if (fullBlockEnd > 0) {
    const srcView = new DataView(bytes.buffer, bytes.byteOffset, fullBlockEnd);
    processSha256Blocks(srcView, fullBlockEnd, state, w);
  }
  processSha256Blocks(tailView, tailLen, state, w);

  let hex = "";
  for (let i = 0; i < 8; i++) {
    hex += (state[i] >>> 0).toString(16).padStart(8, "0");
  }
  return hex;
}

// ---------------------------------------------------------------------------
// Path Safety & Conflict Naming
// ---------------------------------------------------------------------------

const TEXT_EXTENSIONS = [".md", ".canvas", ".base", ".excalidraw"];
const MEDIA_EXTENSIONS = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".pdf"];
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;
const WINDOWS_RESERVED_SEGMENT_RE = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?$/i;

/** Validates that a remote vault-relative path is safe and allowed to mirror locally. */
export function isMirrorableRemotePath(relPath: string, includeMedia: boolean): boolean {
  if (!relPath || typeof relPath !== "string" || relPath.length > 512) {
    return false;
  }
  if (relPath.startsWith("/") || relPath.endsWith("/") || relPath.includes("\\")) {
    return false;
  }
  if (CONTROL_CHAR_RE.test(relPath)) {
    return false;
  }
  if (relPath.includes("..")) {
    const segments = relPath.split("/");
    if (segments.some((seg) => seg === "..")) {
      return false;
    }
  }

  const segments = relPath.split("/");
  for (const seg of segments) {
    if (seg.length === 0 || seg.startsWith(".") || WINDOWS_RESERVED_SEGMENT_RE.test(seg)) {
      return false;
    }
  }

  const lower = relPath.toLowerCase();
  if (TEXT_EXTENSIONS.some((ext) => lower.endsWith(ext))) {
    return true;
  }
  if (includeMedia && MEDIA_EXTENSIONS.some((ext) => lower.endsWith(ext))) {
    return true;
  }
  return false;
}

/** Builds a non-destructive backup filename for a locally edited file during pull conflicts. */
export function buildConflictCopyPath(relPath: string, nowMs: number, suffixIndex = 0): string {
  const d = new Date(nowMs);
  const yyyy = String(d.getUTCFullYear()).padStart(4, "0");
  const mm = String(d.getUTCMonth() + 1).padStart(2, "0");
  const dd = String(d.getUTCDate()).padStart(2, "0");
  const hh = String(d.getUTCHours()).padStart(2, "0");
  const min = String(d.getUTCMinutes()).padStart(2, "0");
  const stamp = `${yyyy}${mm}${dd}-${hh}${min}`;
  const suffix = suffixIndex > 0 ? `-${suffixIndex + 1}` : "";

  const lastSlash = relPath.lastIndexOf("/");
  const dir = lastSlash >= 0 ? relPath.slice(0, lastSlash + 1) : "";
  const base = lastSlash >= 0 ? relPath.slice(lastSlash + 1) : relPath;

  const lowerBase = base.toLowerCase();
  if (lowerBase.endsWith(".excalidraw.md")) {
    const extLen = ".excalidraw.md".length;
    const stem = base.slice(0, base.length - extLen);
    const ext = base.slice(base.length - extLen);
    return `${dir}${stem}.local-edit-${stamp}${suffix}${ext}`;
  }

  const lastDot = base.lastIndexOf(".");
  if (lastDot > 0) {
    const stem = base.slice(0, lastDot);
    const ext = base.slice(lastDot);
    return `${dir}${stem}.local-edit-${stamp}${suffix}${ext}`;
  }

  return `${dir}${base}.local-edit-${stamp}${suffix}`;
}

// ---------------------------------------------------------------------------
// Manifest & Storage Abstraction
// ---------------------------------------------------------------------------

export interface MirrorFileRecord {
  sha256: string;
  remoteSize: number;
  remoteMtimeMs: number;
  syncedAtMs: number;
}

export interface MirrorManifest {
  version: 1;
  remoteUrl: string;
  vaultName: string;
  lastVaultHash: string;
  lastFileMerkleHash: string;
  lastImageCount: number;
  lastIncludeMedia: boolean;
  lastSyncedAtMs: number;
  files: Record<string, MirrorFileRecord>;
}

export interface MirrorVaultFs {
  exists(relPath: string): Promise<boolean>;
  readBinary(relPath: string): Promise<Uint8Array>;
  writeBinary(relPath: string, data: Uint8Array): Promise<void>;
  mkdir(relDir: string): Promise<void>;
  remove(relPath: string): Promise<void>;
  readManifest(): Promise<MirrorManifest | null>;
  writeManifest(manifest: MirrorManifest): Promise<void>;
}

interface ObsidianDataAdapterLike {
  exists(normalizedPath: string): Promise<boolean>;
  read(normalizedPath: string): Promise<string>;
  write(normalizedPath: string, data: string): Promise<void>;
  readBinary(normalizedPath: string): Promise<ArrayBuffer>;
  writeBinary(normalizedPath: string, data: ArrayBuffer): Promise<void>;
  mkdir(normalizedPath: string): Promise<void>;
  remove(normalizedPath: string): Promise<void>;
}

/** Creates a MirrorVaultFs backed by Obsidian's Vault DataAdapter (works on desktop + mobile). */
export function createObsidianMirrorFs(
  adapter: DataAdapter,
  manifestPath: string,
): MirrorVaultFs {
  const rawAdapter = adapter as unknown as ObsidianDataAdapterLike;

  const ensureDirHierarchy = async (relDir: string): Promise<void> => {
    const parts = relDir.split("/").filter((p) => p.length > 0);
    let current = "";
    for (const part of parts) {
      current = current ? `${current}/${part}` : part;
      try {
        if (!(await rawAdapter.exists(current))) {
          await rawAdapter.mkdir(current);
        }
      } catch {
        // Ignore if already created concurrently.
      }
    }
  };

  return {
    exists(relPath: string): Promise<boolean> {
      return rawAdapter.exists(relPath);
    },

    async readBinary(relPath: string): Promise<Uint8Array> {
      return new Uint8Array(await rawAdapter.readBinary(relPath));
    },

    async writeBinary(relPath: string, data: Uint8Array): Promise<void> {
      const copy = data.buffer.slice(
        data.byteOffset,
        data.byteOffset + data.byteLength,
      ) as ArrayBuffer;
      await rawAdapter.writeBinary(relPath, copy);
    },

    async mkdir(relDir: string): Promise<void> {
      try {
        await rawAdapter.mkdir(relDir);
      } catch {
        // Ignore if directory already exists.
      }
    },

    async remove(relPath: string): Promise<void> {
      await rawAdapter.remove(relPath);
    },

    async readManifest(): Promise<MirrorManifest | null> {
      if (!(await rawAdapter.exists(manifestPath))) {
        return null;
      }
      try {
        const raw = await rawAdapter.read(manifestPath);
        const parsed = JSON.parse(raw) as Partial<MirrorManifest> | null;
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
      const lastSlash = manifestPath.lastIndexOf("/");
      if (lastSlash > 0) {
        await ensureDirHierarchy(manifestPath.slice(0, lastSlash));
      }
      await rawAdapter.write(manifestPath, JSON.stringify(manifest));
    },
  };
}

// ---------------------------------------------------------------------------
// Full Tree Walker
// ---------------------------------------------------------------------------

const MAX_TREE_DEPTH = 6;
const TREE_PAGE_LIMIT = 500;
const MAX_WALKED_DIRS = 2000;

function hasHiddenSegment(relPath: string): boolean {
  return relPath.split("/").some((seg) => seg.length === 0 || seg.startsWith("."));
}

/** Walks the entire remote vault tree (including directories deeper than 6 levels). */
export async function fetchFullRemoteTree(
  client: BaseMcpClient,
  includeMedia: boolean,
): Promise<Map<string, TreeEntryDto>> {
  const files = new Map<string, TreeEntryDto>();
  const queue: string[] = [""];
  const visitedDirs = new Set<string>([""]);

  while (queue.length > 0 && visitedDirs.size <= MAX_WALKED_DIRS) {
    const folder = queue.shift()!;
    let cursor: string | undefined = undefined;

    while (true) {
      const res = await client.vaultTree({
        folder: folder || undefined,
        depth: MAX_TREE_DEPTH,
        limit: TREE_PAGE_LIMIT,
        cursor,
      });

      for (const entry of res.tree ?? []) {
        if (entry.is_dir) {
          if (
            entry.depth === MAX_TREE_DEPTH &&
            !hasHiddenSegment(entry.rel_path) &&
            !visitedDirs.has(entry.rel_path) &&
            visitedDirs.size < MAX_WALKED_DIRS
          ) {
            visitedDirs.add(entry.rel_path);
            queue.push(entry.rel_path);
          }
        } else if (isMirrorableRemotePath(entry.rel_path, includeMedia)) {
          if (!files.has(entry.rel_path) && files.size >= MAX_MIRROR_FILES) {
            throw new Error(`Remote vault exceeds max mirror file limit (${MAX_MIRROR_FILES})`);
          }
          files.set(entry.rel_path, entry);
        }
      }

      if (!res.next_cursor) {
        break;
      }
      cursor = res.next_cursor;
    }
  }

  return files;
}

// ---------------------------------------------------------------------------
// Pull-Only Merkle Incremental Mirror Engine
// ---------------------------------------------------------------------------

export interface MirrorSyncOptions {
  remoteUrl: string;
  includeMedia: boolean;
  deleteRemovedFiles: boolean;
  forceFull?: boolean;
  concurrency?: number;
  nowMs?: number;
  onProgress?: (done: number, total: number) => void;
}

export interface MirrorConflict {
  path: string;
  backupPath?: string;
  reason: "preserved-local-edit" | "kept-local-edit-of-deleted-file";
}

export interface MirrorSyncReport {
  mode: "noop" | "delta" | "tree";
  pulled: number;
  adopted: number;
  unchanged: number;
  deleted: number;
  conflicts: MirrorConflict[];
  errors: Array<{ path: string; message: string }>;
  totalTrackedFiles: number;
  vaultHash: string;
  fileMerkleHash: string;
  durationMs: number;
}

interface PendingPullItem {
  relPath: string;
  size: number;
  mtimeMs: number;
}

async function ensureParentDirs(
  fs: MirrorVaultFs,
  relPath: string,
  createdDirs: Set<string>,
  inFlightDirs: Map<string, Promise<void>>,
): Promise<void> {
  const lastSlash = relPath.lastIndexOf("/");
  if (lastSlash <= 0) {
    return;
  }
  const dirPath = relPath.slice(0, lastSlash);
  if (createdDirs.has(dirPath)) {
    return;
  }

  const parts = dirPath.split("/");
  let current = "";
  for (const part of parts) {
    current = current ? `${current}/${part}` : part;
    if (createdDirs.has(current)) {
      continue;
    }
    let pending = inFlightDirs.get(current);
    if (!pending) {
      const target = current;
      pending = fs
        .mkdir(target)
        .then(() => {
          createdDirs.add(target);
        })
        .finally(() => {
          inFlightDirs.delete(target);
        });
      inFlightDirs.set(target, pending);
    }
    await pending;
  }
}

async function runBoundedPool<T>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T) => Promise<void>,
): Promise<void> {
  if (items.length === 0) {
    return;
  }
  let nextIdx = 0;
  const workerCount = Math.min(Math.max(1, concurrency), items.length);
  await Promise.all(
    Array.from({ length: workerCount }, async () => {
      while (true) {
        const idx = nextIdx++;
        if (idx >= items.length) {
          break;
        }
        await worker(items[idx]);
      }
    }),
  );
}

/** Pulls incremental updates from a remote MCP hub into a local MirrorVaultFs. */
export async function pullVaultMirror(
  client: BaseMcpClient,
  fs: MirrorVaultFs,
  options: MirrorSyncOptions,
): Promise<MirrorSyncReport> {
  const startMs = Date.now();
  const nowMs = options.nowMs ?? Date.now();
  const sanitizedRemoteUrl = sanitizeRemoteUrl(options.remoteUrl) || options.remoteUrl.trim();
  const manifest = await fs.readManifest();

  const stats = await client.vaultStats();
  const remoteVaultHash = stats.vault_hash ?? stats.stats?.vault_hash ?? "";
  const vaultName = stats.vault_name ?? stats.stats?.vault_name ?? "";
  const imageCount = stats.stats?.image_count ?? 0;

  const sameRemote = Boolean(
    manifest &&
      (manifest.remoteUrl === sanitizedRemoteUrl ||
        sanitizeRemoteUrl(manifest.remoteUrl) === sanitizedRemoteUrl),
  );

  // 3. No-op fast path
  if (
    !options.forceFull &&
    manifest &&
    sameRemote &&
    manifest.lastVaultHash === remoteVaultHash &&
    manifest.lastImageCount === imageCount &&
    manifest.lastIncludeMedia === options.includeMedia
  ) {
    const trackedCount = Object.keys(manifest.files).length;
    return {
      mode: "noop",
      pulled: 0,
      adopted: 0,
      unchanged: trackedCount,
      deleted: 0,
      conflicts: [],
      errors: [],
      totalTrackedFiles: trackedCount,
      vaultHash: remoteVaultHash,
      fileMerkleHash: manifest.lastFileMerkleHash,
      durationMs: Date.now() - startMs,
    };
  }

  const nextFiles: Record<string, MirrorFileRecord> =
    sameRemote && manifest ? { ...manifest.files } : {};

  let mode: "delta" | "tree" = "tree";
  const toPull: PendingPullItem[] = [];
  let toDelete: string[] = [];
  let unchanged = 0;
  let newFileMerkleHash = "";
  let usedDelta = false;

  // 4. Fast Merkle Delta path
  if (
    !options.forceFull &&
    sameRemote &&
    manifest &&
    manifest.lastFileMerkleHash &&
    manifest.lastImageCount === imageCount &&
    manifest.lastIncludeMedia === options.includeMedia
  ) {
    try {
      const changesRes = await client.vaultChanges(manifest.lastFileMerkleHash);
      const changes = changesRes.changes;
      if (
        changes &&
        changes.added_files.length +
          changes.modified_files.length +
          changes.deleted_files.length >
          0
      ) {
        usedDelta = true;
        mode = "delta";
        newFileMerkleHash = changes.current_hash;

        const pullPaths = new Set<string>();
        for (const p of changes.added_files) {
          if (isMirrorableRemotePath(p, options.includeMedia)) {
            pullPaths.add(p);
          }
        }
        for (const mod of changes.modified_files) {
          if (isMirrorableRemotePath(mod.rel_path, options.includeMedia)) {
            pullPaths.add(mod.rel_path);
          }
        }
        for (const relPath of pullPaths) {
          toPull.push({ relPath, size: -1, mtimeMs: -1 });
        }

        const deletePaths = new Set<string>();
        for (const p of changes.deleted_files) {
          if (isMirrorableRemotePath(p, options.includeMedia) && !pullPaths.has(p)) {
            deletePaths.add(p);
          }
        }
        toDelete = Array.from(deletePaths);
        unchanged = changes.unchanged_files;
      }
    } catch {
      // Fall through to full tree diff (e.g. hub restart or evicted Merkle snapshot).
    }
  }

  // 5. Tree Diff Fallback
  if (!usedDelta) {
    mode = "tree";
    const [remoteTree, changesRes] = await Promise.all([
      fetchFullRemoteTree(client, options.includeMedia),
      client.vaultChanges().catch(() => null),
    ]);
    newFileMerkleHash = changesRes?.changes?.current_hash ?? "";

    const maybeUnchanged: PendingPullItem[] = [];
    for (const [relPath, entry] of remoteTree.entries()) {
      const prev = hasOwn(nextFiles, relPath) ? nextFiles[relPath] : undefined;
      if (
        !options.forceFull &&
        prev &&
        prev.remoteMtimeMs >= 0 &&
        prev.remoteSize === entry.size &&
        prev.remoteMtimeMs === entry.mtime_ms
      ) {
        maybeUnchanged.push({ relPath, size: entry.size, mtimeMs: entry.mtime_ms });
      } else {
        toPull.push({ relPath, size: entry.size, mtimeMs: entry.mtime_ms });
      }
    }

    await runBoundedPool(maybeUnchanged, 16, async (item) => {
      if (await fs.exists(item.relPath)) {
        unchanged += 1;
      } else {
        toPull.push(item);
      }
    });

    for (const relPath of Object.keys(nextFiles)) {
      if (!remoteTree.has(relPath)) {
        toDelete.push(relPath);
      }
    }
  }

  // 6. Bounded Concurrent Downloads
  const concurrency = Math.max(1, Math.min(options.concurrency ?? 6, 16));
  const createdDirs = new Set<string>();
  const inFlightDirs = new Map<string, Promise<void>>();
  const conflicts: MirrorConflict[] = [];
  const errors: Array<{ path: string; message: string }> = [];

  let pulled = 0;
  let adopted = 0;
  let done = 0;
  const total = toPull.length;

  await runBoundedPool(toPull, concurrency, async (item) => {
    try {
      const res = await client.readVaultFileResource(item.relPath);
      if (res.bytes.byteLength > MAX_MIRROR_FILE_BYTES) {
        throw new Error(`File exceeds max mirror size (${MAX_MIRROR_FILE_BYTES} bytes)`);
      }
      const remoteSha = sha256Hex(res.bytes);
      const prev = hasOwn(nextFiles, item.relPath) ? nextFiles[item.relPath] : undefined;

      if (await fs.exists(item.relPath)) {
        const localBytes = await fs.readBinary(item.relPath);
        const localSha = sha256Hex(localBytes);

        if (localSha === remoteSha) {
          adopted += 1;
        } else if (prev && localSha === prev.sha256) {
          await ensureParentDirs(fs, item.relPath, createdDirs, inFlightDirs);
          await fs.writeBinary(item.relPath, res.bytes);
          pulled += 1;
        } else {
          let suffixIdx = 0;
          let backupPath = buildConflictCopyPath(item.relPath, nowMs, suffixIdx);
          while (await fs.exists(backupPath)) {
            suffixIdx += 1;
            backupPath = buildConflictCopyPath(item.relPath, nowMs, suffixIdx);
          }
          await ensureParentDirs(fs, backupPath, createdDirs, inFlightDirs);
          await fs.writeBinary(backupPath, localBytes);
          await ensureParentDirs(fs, item.relPath, createdDirs, inFlightDirs);
          await fs.writeBinary(item.relPath, res.bytes);
          pulled += 1;
          conflicts.push({
            path: item.relPath,
            backupPath,
            reason: "preserved-local-edit",
          });
        }
      } else {
        await ensureParentDirs(fs, item.relPath, createdDirs, inFlightDirs);
        await fs.writeBinary(item.relPath, res.bytes);
        pulled += 1;
      }

      nextFiles[item.relPath] = {
        sha256: remoteSha,
        remoteSize: item.size >= 0 ? item.size : res.bytes.byteLength,
        remoteMtimeMs: item.mtimeMs,
        syncedAtMs: nowMs,
      };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      errors.push({ path: item.relPath, message });
    } finally {
      done += 1;
      options.onProgress?.(done, total);
    }
  });

  // 7. Conflict-Safe Deletions
  let deleted = 0;
  if (options.deleteRemovedFiles) {
    await runBoundedPool(toDelete, 8, async (relPath) => {
      try {
        const prev = hasOwn(nextFiles, relPath) ? nextFiles[relPath] : undefined;
        if (!prev) {
          return;
        }
        if (await fs.exists(relPath)) {
          const localSha = sha256Hex(await fs.readBinary(relPath));
          if (localSha === prev.sha256) {
            await fs.remove(relPath);
            deleted += 1;
            delete nextFiles[relPath];
          } else {
            delete nextFiles[relPath];
            conflicts.push({
              path: relPath,
              reason: "kept-local-edit-of-deleted-file",
            });
          }
        } else {
          delete nextFiles[relPath];
        }
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        errors.push({ path: relPath, message });
      }
    });
  }

  // 8. Persist manifest (only advance hashes when errors.length === 0)
  const canAdvanceHashes = errors.length === 0;
  const updatedManifest: MirrorManifest = {
    version: 1,
    remoteUrl: sanitizedRemoteUrl,
    vaultName,
    lastVaultHash: canAdvanceHashes
      ? remoteVaultHash
      : sameRemote && manifest
        ? manifest.lastVaultHash
        : "",
    lastFileMerkleHash: canAdvanceHashes
      ? newFileMerkleHash
      : sameRemote && manifest
        ? manifest.lastFileMerkleHash
        : "",
    lastImageCount: canAdvanceHashes
      ? imageCount
      : sameRemote && manifest
        ? manifest.lastImageCount
        : 0,
    lastIncludeMedia: canAdvanceHashes
      ? options.includeMedia
      : sameRemote && manifest
        ? manifest.lastIncludeMedia
        : options.includeMedia,
    lastSyncedAtMs: nowMs,
    files: nextFiles,
  };
  await fs.writeManifest(updatedManifest);

  return {
    mode,
    pulled,
    adopted,
    unchanged,
    deleted,
    conflicts,
    errors,
    totalTrackedFiles: Object.keys(nextFiles).length,
    vaultHash: remoteVaultHash,
    fileMerkleHash: newFileMerkleHash,
    durationMs: Date.now() - startMs,
  };
}

/**
 * Records a locally persisted write that was already synced to the remote hub
 * so the next mirror pull sees matching SHA-256 and avoids conflict backups.
 */
export async function recordMirroredLocalWrite(
  fs: MirrorVaultFs,
  relPath: string,
  bytes: Uint8Array,
  newVaultHash?: string,
): Promise<void> {
  const manifest = await fs.readManifest();
  if (!manifest) {
    return;
  }
  const nowMs = Date.now();
  manifest.files[relPath] = {
    sha256: sha256Hex(bytes),
    remoteSize: bytes.byteLength,
    remoteMtimeMs: nowMs,
    syncedAtMs: nowMs,
  };
  if (newVaultHash && newVaultHash.trim().length > 0) {
    manifest.lastVaultHash = newVaultHash.trim();
  }
  await fs.writeManifest(manifest);
}
