import { describe, expect, test } from "bun:test";
import {
  embedTargetsMatch,
  isWidthDimensionSegment,
  normalizeEmbedTarget,
  snapResizeWidth,
  updateEmbedWidthInMarkdown,
} from "../src/embed_resize_utils";
import {
  recordMirroredLocalWrite,
  sha256Hex,
  type MirrorManifest,
  type MirrorVaultFs,
} from "../src/mirror";

describe("embed_resize_utils", () => {
  test("normalizeEmbedTarget strips subpaths, decodes URI escapes, normalizes slashes, and lowercases", () => {
    expect(normalizeEmbedTarget("./Excalidraw/My%20Diagram.excalidraw#^group=1")).toBe(
      "excalidraw/my diagram.excalidraw",
    );
    expect(normalizeEmbedTarget("/assets\\Architecture\\Flow.png#heading")).toBe(
      "assets/architecture/flow.png",
    );
  });

  test("embedTargetsMatch handles path suffixes and optional .md extension", () => {
    expect(embedTargetsMatch("foo.excalidraw", "Excalidraw/foo.excalidraw.md")).toBe(true);
    expect(embedTargetsMatch("Excalidraw/foo.excalidraw.md", "foo.excalidraw")).toBe(true);
    expect(embedTargetsMatch("img/a.png", "Vault/Assets/img/a.png")).toBe(true);
    expect(embedTargetsMatch("a.png", "other-a.png")).toBe(false);
  });

  test("isWidthDimensionSegment matches numeric widths, WxH, and percentages only", () => {
    expect(isWidthDimensionSegment("500")).toBe(true);
    expect(isWidthDimensionSegment("500x300")).toBe(true);
    expect(isWidthDimensionSegment("100%")).toBe(true);
    expect(isWidthDimensionSegment("Architecture Diagram")).toBe(false);
    expect(isWidthDimensionSegment("500px")).toBe(false);
  });

  test("snapResizeWidth rounds to step and clamps to [minPx, maxPx]", () => {
    expect(snapResizeWidth(716)).toBe(720);
    expect(snapResizeWidth(714)).toBe(710);
    expect(snapResizeWidth(40)).toBe(120);
    expect(snapResizeWidth(2600)).toBe(2000);
    expect(snapResizeWidth(437, 120, 1600, 1)).toBe(437);
  });

  test("adds width to wikilink Excalidraw embed without existing width", () => {
    const md = "Intro\n\n![[Drawing.excalidraw]]\n\nOutro";
    const res = updateEmbedWidthInMarkdown(md, "Drawing.excalidraw.md", 0, 720);
    expect(res).not.toBeNull();
    expect(res!.oldSnippet).toBe("![[Drawing.excalidraw]]");
    expect(res!.newSnippet).toBe("![[Drawing.excalidraw|720]]");
    expect(res!.updated).toBe("Intro\n\n![[Drawing.excalidraw|720]]\n\nOutro");
  });

  test("replaces existing |500, |500x300, and |100% widths cleanly", () => {
    for (const widthToken of ["500", "500x300", "100%"]) {
      const md = `![[Drawing.excalidraw|${widthToken}]]`;
      const res = updateEmbedWidthInMarkdown(md, "Drawing.excalidraw", 0, 720);
      expect(res).not.toBeNull();
      expect(res!.newSnippet).toBe("![[Drawing.excalidraw|720]]");
    }
  });

  test("preserves alias on wikilink Excalidraw embed when adding or updating width", () => {
    const mdNoWidth = "![[foo.excalidraw.md|Architecture Diagram]]";
    const added = updateEmbedWidthInMarkdown(mdNoWidth, "foo.excalidraw", 0, 720);
    expect(added?.newSnippet).toBe("![[foo.excalidraw.md|Architecture Diagram|720]]");

    const mdWithWidth = "![[foo.excalidraw.md|Architecture Diagram|480]]";
    const updated = updateEmbedWidthInMarkdown(mdWithWidth, "foo.excalidraw.md", 0, 720);
    expect(updated?.newSnippet).toBe("![[foo.excalidraw.md|Architecture Diagram|720]]");
  });

  test("preserves #^group=abc subpath on wikilink Excalidraw embed", () => {
    const md = "![[foo.excalidraw#^group=abc|500]]";
    const res = updateEmbedWidthInMarkdown(md, "Excalidraw/foo.excalidraw.md", 0, 640);
    expect(res?.newSnippet).toBe("![[foo.excalidraw#^group=abc|640]]");

    const reset = updateEmbedWidthInMarkdown(res!.updated, "foo.excalidraw", 0, null);
    expect(reset?.newSnippet).toBe("![[foo.excalidraw#^group=abc]]");
  });

  test("matches foo.excalidraw against Excalidraw/foo.excalidraw.md", () => {
    const md = "![[foo.excalidraw]]";
    const res = updateEmbedWidthInMarkdown(md, "Excalidraw/foo.excalidraw.md", 0, 560);
    expect(res?.updated).toBe("![[foo.excalidraw|560]]");
  });

  test("reset (newWidthPx = null) strips trailing width while preserving alias and subpath", () => {
    const md = "![[foo.excalidraw#^frame=1|Architecture Diagram|720]]";
    const res = updateEmbedWidthInMarkdown(md, "foo.excalidraw", 0, null);
    expect(res?.newSnippet).toBe("![[foo.excalidraw#^frame=1|Architecture Diagram]]");
  });

  test("updates and resets standard Markdown image embeds", () => {
    const md = "![diagram](img/a.png)";
    const added = updateEmbedWidthInMarkdown(md, "img/a.png", 0, 600);
    expect(added?.newSnippet).toBe("![diagram|600](img/a.png)");

    const mdSized = "![diagram|400](img/a.png)";
    const updated = updateEmbedWidthInMarkdown(mdSized, "img/a.png", 0, 720);
    expect(updated?.newSnippet).toBe("![diagram|720](img/a.png)");

    const reset = updateEmbedWidthInMarkdown(updated!.updated, "img/a.png", 0, null);
    expect(reset?.newSnippet).toBe("![diagram](img/a.png)");

    const angleMd = "![|400](<assets/my diagram.png>)";
    const angleUpdated = updateEmbedWidthInMarkdown(angleMd, "assets/my%20diagram.png", 0, 520);
    expect(angleUpdated?.newSnippet).toBe("![|520](<assets/my diagram.png>)");
  });

  test("updates only the specified occurrenceIndex when multiple identical embeds exist", () => {
    const md = [
      "First: ![[Drawing.excalidraw|300]]",
      "Second: ![[Drawing.excalidraw|400]]",
      "Third: ![[Drawing.excalidraw|500]]",
    ].join("\n");

    const res = updateEmbedWidthInMarkdown(md, "Drawing.excalidraw.md", 1, 720);
    expect(res).not.toBeNull();
    expect(res!.oldSnippet).toBe("![[Drawing.excalidraw|400]]");
    expect(res!.newSnippet).toBe("![[Drawing.excalidraw|720]]");
    expect(res!.updated).toBe(
      [
        "First: ![[Drawing.excalidraw|300]]",
        "Second: ![[Drawing.excalidraw|720]]",
        "Third: ![[Drawing.excalidraw|500]]",
      ].join("\n"),
    );
  });

  test("ignores embeds inside fenced code blocks and inline code spans", () => {
    const md = [
      "Example inline: `![[Drawing.excalidraw|100]]` and `![img](img/a.png)`.",
      "",
      "```markdown",
      "![[Drawing.excalidraw|200]]",
      "![diagram|200](img/a.png)",
      "```",
      "",
      "~~~",
      "![[Drawing.excalidraw|300]]",
      "~~~",
      "",
      "Live embed: ![[Drawing.excalidraw|400]]",
    ].join("\n");

    const res = updateEmbedWidthInMarkdown(md, "Drawing.excalidraw", 0, 720);
    expect(res).not.toBeNull();
    expect(res!.oldSnippet).toBe("![[Drawing.excalidraw|400]]");
    expect(res!.updated).toContain("`![[Drawing.excalidraw|100]]`");
    expect(res!.updated).toContain("![[Drawing.excalidraw|200]]");
    expect(res!.updated).toContain("![[Drawing.excalidraw|300]]");
    expect(res!.updated).toContain("Live embed: ![[Drawing.excalidraw|720]]");

    const imgOnlyInCode = updateEmbedWidthInMarkdown(md, "img/a.png", 0, 720);
    expect(imgOnlyInCode).toBeNull();
  });
});

describe("recordMirroredLocalWrite", () => {
  test("updates manifest file sha256 and lastVaultHash when manifest exists, and no-ops if null", async () => {
    let manifest: MirrorManifest | null = null;
    const memFs: MirrorVaultFs = {
      async exists() {
        return false;
      },
      async readBinary() {
        return new Uint8Array(0);
      },
      async writeBinary() {},
      async mkdir() {},
      async remove() {},
      async readManifest() {
        return manifest;
      },
      async writeManifest(next) {
        manifest = next;
      },
    };

    const bytes = new TextEncoder().encode("![[Drawing.excalidraw|720]]");
    await recordMirroredLocalWrite(memFs, "Notes/Arch.md", bytes, "vault-hash-2");
    expect(manifest).toBeNull();

    manifest = {
      version: 1,
      remoteUrl: "https://example.ts.net/mcp",
      vaultName: "TestVault",
      lastVaultHash: "vault-hash-1",
      lastFileMerkleHash: "merkle-1",
      lastImageCount: 0,
      lastIncludeMedia: true,
      lastSyncedAtMs: 1000,
      files: {},
    };

    await recordMirroredLocalWrite(memFs, "Notes/Arch.md", bytes, "vault-hash-2");
    expect(manifest.lastVaultHash).toBe("vault-hash-2");
    expect(manifest.files["Notes/Arch.md"]?.sha256).toBe(sha256Hex(bytes));
    expect(manifest.files["Notes/Arch.md"]?.remoteSize).toBe(bytes.byteLength);
  });
});
