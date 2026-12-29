/** Pure Markdown embed parsing and width-updating helpers (zero Obsidian runtime dependencies). */

export interface EmbedWidthUpdateResult {
  updated: string;
  oldSnippet: string;
  newSnippet: string;
}

interface ParsedEmbedMatch {
  kind: "wikilink" | "markdown";
  start: number;
  end: number;
  oldSnippet: string;
  target: string;
  innerOrAlt: string;
  rawParenInner?: string;
}

/**
 * Normalizes an embed target or DOM src for comparison:
 * strips `#subpath`, safely decodes `%20`/URI components, normalizes `\` to `/`,
 * strips leading `./` or `/`, and lowercases.
 */
export function normalizeEmbedTarget(raw: string): string {
  if (!raw || typeof raw !== "string") {
    return "";
  }
  let s = raw.trim();
  const hashIdx = s.indexOf("#");
  if (hashIdx >= 0) {
    s = s.slice(0, hashIdx);
  }
  try {
    s = decodeURIComponent(s);
  } catch {
    s = s.replace(/%20/gi, " ");
  }
  s = s.replace(/\\/g, "/");
  s = s.replace(/^(?:\.\/|\/)+/, "");
  return s.trim().toLowerCase();
}

function targetsEqualOrSuffix(a: string, b: string): boolean {
  if (a === b) {
    return true;
  }
  return a.endsWith(`/${b}`) || b.endsWith(`/${a}`);
}

/**
 * Returns true if a Markdown embed target refers to the same asset as a DOM `src`,
 * supporting path-suffix matching on `/` boundaries and optional trailing `.md`
 * (e.g. `[[Drawing.excalidraw]]` vs `Excalidraw/Drawing.excalidraw.md`).
 */
export function embedTargetsMatch(markdownTarget: string, domSrc: string): boolean {
  const a = normalizeEmbedTarget(markdownTarget);
  const b = normalizeEmbedTarget(domSrc);
  if (!a || !b) {
    return false;
  }
  if (targetsEqualOrSuffix(a, b)) {
    return true;
  }
  const aNoMd = a.endsWith(".md") ? a.slice(0, -3) : a;
  const bNoMd = b.endsWith(".md") ? b.slice(0, -3) : b;
  if (!aNoMd || !bNoMd) {
    return false;
  }
  return targetsEqualOrSuffix(aNoMd, bNoMd);
}

/** Rounds `rawPx` to the nearest `step` (default 10px) and clamps to `[minPx, maxPx]`. */
export function snapResizeWidth(
  rawPx: number,
  minPx = 120,
  maxPx = 2000,
  step = 10,
): number {
  const effectiveMax = Math.max(minPx, maxPx);
  if (!Number.isFinite(rawPx)) {
    return minPx;
  }
  const safeStep = step > 0 ? step : 1;
  const rounded = Math.round(rawPx / safeStep) * safeStep;
  return Math.min(effectiveMax, Math.max(minPx, rounded));
}

/** Returns true if `segment` is an Obsidian embed size suffix (`500`, `500x300`, `100%`). */
export function isWidthDimensionSegment(segment: string): boolean {
  const s = segment.trim();
  return /^\d+(?:x\d+)?$/i.test(s) || /^\d+%$/.test(s);
}

function isEscaped(text: string, index: number): boolean {
  let backslashes = 0;
  let i = index - 1;
  while (i >= 0 && text[i] === "\\") {
    backslashes += 1;
    i -= 1;
  }
  return backslashes % 2 === 1;
}

function matchFenceLine(
  text: string,
  lineStart: number,
): { char: "`" | "~"; len: number; lineEnd: number; hasBacktickInInfo: boolean } | null {
  let i = lineStart;
  while (i < text.length && (text[i] === " " || text[i] === "\t")) {
    i += 1;
  }
  const ch = text[i];
  if (ch !== "`" && ch !== "~") {
    return null;
  }
  let len = 0;
  while (i + len < text.length && text[i + len] === ch) {
    len += 1;
  }
  if (len < 3) {
    return null;
  }
  let lineEnd = text.indexOf("\n", i + len);
  if (lineEnd < 0) {
    lineEnd = text.length;
  }
  const info = text.slice(i + len, lineEnd);
  const hasBacktickInInfo = ch === "`" && info.includes("`");
  return { char: ch, len, lineEnd, hasBacktickInInfo };
}

function isClosingFenceLine(
  text: string,
  lineStart: number,
  fenceChar: "`" | "~",
  minLen: number,
): number | null {
  let i = lineStart;
  while (i < text.length && (text[i] === " " || text[i] === "\t")) {
    i += 1;
  }
  let len = 0;
  while (i + len < text.length && text[i + len] === fenceChar) {
    len += 1;
  }
  if (len < minLen) {
    return null;
  }
  let j = i + len;
  while (j < text.length && (text[j] === " " || text[j] === "\t" || text[j] === "\r")) {
    j += 1;
  }
  if (j === text.length || text[j] === "\n") {
    return j < text.length ? j + 1 : j;
  }
  return null;
}

function findInlineCodeSpanEnd(text: string, start: number, tickLen: number): number | null {
  let i = start + tickLen;
  while (i < text.length) {
    if (text[i] === "\n") {
      // Stop at blank line (paragraph boundary) so an unclosed backtick doesn't swallow the file.
      let next = i + 1;
      while (next < text.length && (text[next] === " " || text[next] === "\t" || text[next] === "\r")) {
        next += 1;
      }
      if (next < text.length && text[next] === "\n") {
        return null;
      }
    }
    if (text[i] === "`") {
      let runLen = 0;
      while (i + runLen < text.length && text[i + runLen] === "`") {
        runLen += 1;
      }
      if (runLen === tickLen) {
        return i + runLen;
      }
      i += runLen;
      continue;
    }
    i += 1;
  }
  return null;
}

function parseMarkdownImageAt(
  text: string,
  start: number,
): { end: number; alt: string; destPath: string; rawParenInner: string } | null {
  // Assumes text[start] === "!" && text[start + 1] === "[" && text[start + 2] !== "["
  let i = start + 2;
  let bracketDepth = 1;
  while (i < text.length) {
    const ch = text[i];
    if (ch === "\\" && i + 1 < text.length) {
      i += 2;
      continue;
    }
    if (ch === "\n") {
      return null;
    }
    if (ch === "[") {
      bracketDepth += 1;
    } else if (ch === "]") {
      bracketDepth -= 1;
      if (bracketDepth === 0) {
        break;
      }
    }
    i += 1;
  }
  if (bracketDepth !== 0 || i >= text.length || text[i + 1] !== "(") {
    return null;
  }

  const alt = text.slice(start + 2, i);
  const openParen = i + 1;
  let j = openParen + 1;
  while (j < text.length && (text[j] === " " || text[j] === "\t")) {
    j += 1;
  }
  if (j >= text.length || text[j] === "\n") {
    return null;
  }

  let destPath = "";
  if (text[j] === "<") {
    j += 1;
    const destStart = j;
    while (j < text.length && text[j] !== ">" && text[j] !== "\n") {
      if (text[j] === "\\" && j + 1 < text.length) {
        j += 2;
        continue;
      }
      j += 1;
    }
    if (j >= text.length || text[j] !== ">") {
      return null;
    }
    destPath = text.slice(destStart, j);
    j += 1;
  } else {
    const destStart = j;
    let parenDepth = 0;
    while (j < text.length) {
      const ch = text[j];
      if (ch === "\\" && j + 1 < text.length) {
        j += 2;
        continue;
      }
      if (ch === " " || ch === "\t" || ch === "\n" || ch === "\r") {
        break;
      }
      if (ch === "(") {
        parenDepth += 1;
      } else if (ch === ")") {
        if (parenDepth === 0) {
          break;
        }
        parenDepth -= 1;
      }
      j += 1;
    }
    destPath = text.slice(destStart, j);
    if (!destPath) {
      return null;
    }
  }

  // Advance to closing `)` of the image destination (allowing optional title).
  let parenDepth = 1;
  let quote: string | null = null;
  while (j < text.length) {
    const ch = text[j];
    if (ch === "\\" && j + 1 < text.length) {
      j += 2;
      continue;
    }
    if (ch === "\n") {
      return null;
    }
    if (quote) {
      if (ch === quote) {
        quote = null;
      }
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "(") {
      parenDepth += 1;
    } else if (ch === ")") {
      parenDepth -= 1;
      if (parenDepth === 0) {
        const rawParenInner = text.slice(openParen + 1, j);
        return {
          end: j + 1,
          alt,
          destPath,
          rawParenInner,
        };
      }
    }
    j += 1;
  }
  return null;
}

function scanEmbedMatches(markdown: string, domSrc: string): ParsedEmbedMatch[] {
  const matches: ParsedEmbedMatch[] = [];
  let i = 0;
  let atLineStart = true;

  while (i < markdown.length) {
    if (atLineStart) {
      const fence = matchFenceLine(markdown, i);
      if (fence && !fence.hasBacktickInInfo) {
        let scan = fence.lineEnd < markdown.length ? fence.lineEnd + 1 : markdown.length;
        while (scan < markdown.length) {
          const closedEnd = isClosingFenceLine(markdown, scan, fence.char, fence.len);
          if (closedEnd !== null) {
            scan = closedEnd;
            break;
          }
          const nl = markdown.indexOf("\n", scan);
          scan = nl < 0 ? markdown.length : nl + 1;
        }
        i = scan;
        atLineStart = true;
        continue;
      }
    }

    const ch = markdown[i];
    if (ch === "\n") {
      atLineStart = true;
      i += 1;
      continue;
    }
    atLineStart = false;

    if (ch === "`") {
      let tickLen = 0;
      while (i + tickLen < markdown.length && markdown[i + tickLen] === "`") {
        tickLen += 1;
      }
      const spanEnd = findInlineCodeSpanEnd(markdown, i, tickLen);
      if (spanEnd !== null) {
        i = spanEnd;
        atLineStart = i > 0 && markdown[i - 1] === "\n";
        continue;
      }
      i += tickLen;
      continue;
    }

    if (ch === "!" && !isEscaped(markdown, i)) {
      if (markdown.startsWith("![[", i)) {
        const lineEnd = markdown.indexOf("\n", i + 3);
        const searchLimit = lineEnd < 0 ? markdown.length : lineEnd;
        const closeIdx = markdown.indexOf("]]", i + 3);
        if (closeIdx >= 0 && closeIdx < searchLimit) {
          const inner = markdown.slice(i + 3, closeIdx);
          const pipeIdx = inner.indexOf("|");
          const rawTarget = pipeIdx >= 0 ? inner.slice(0, pipeIdx) : inner;
          if (rawTarget.trim() && embedTargetsMatch(rawTarget, domSrc)) {
            matches.push({
              kind: "wikilink",
              start: i,
              end: closeIdx + 2,
              oldSnippet: markdown.slice(i, closeIdx + 2),
              target: rawTarget,
              innerOrAlt: inner,
            });
          }
          i = closeIdx + 2;
          continue;
        }
      } else if (markdown[i + 1] === "[") {
        const parsed = parseMarkdownImageAt(markdown, i);
        if (parsed) {
          if (embedTargetsMatch(parsed.destPath, domSrc)) {
            matches.push({
              kind: "markdown",
              start: i,
              end: parsed.end,
              oldSnippet: markdown.slice(i, parsed.end),
              target: parsed.destPath,
              innerOrAlt: parsed.alt,
              rawParenInner: parsed.rawParenInner,
            });
          }
          i = parsed.end;
          continue;
        }
      }
    }

    i += 1;
  }

  return matches;
}

function buildUpdatedWidthParts(parts: string[], newWidthPx: number | null): string[] {
  const next = [...parts];
  if (next.length > 0 && isWidthDimensionSegment(next[next.length - 1])) {
    next.pop();
  }
  if (newWidthPx !== null) {
    next.push(String(Math.round(newWidthPx)));
  }
  return next;
}

/**
 * Updates (or resets when `newWidthPx === null`) the width segment of a specific
 * embed occurrence in a Markdown note while preserving aliases, subpaths, and code blocks.
 */
export function updateEmbedWidthInMarkdown(
  markdown: string,
  domSrc: string,
  occurrenceIndex: number,
  newWidthPx: number | null,
): EmbedWidthUpdateResult | null {
  const matches = scanEmbedMatches(markdown, domSrc);
  if (matches.length === 0) {
    return null;
  }

  let chosen =
    occurrenceIndex >= 0 && occurrenceIndex < matches.length
      ? matches[occurrenceIndex]
      : undefined;
  if (!chosen && matches.length === 1) {
    chosen = matches[0];
  }
  if (!chosen) {
    return null;
  }

  let newSnippet: string;
  if (chosen.kind === "wikilink") {
    const parts = chosen.innerOrAlt.split("|");
    const pathAndSubpath = parts[0];
    const rest = buildUpdatedWidthParts(parts.slice(1), newWidthPx);
    newSnippet = `![[${[pathAndSubpath, ...rest].join("|")}]]`;
  } else {
    const altParts = chosen.innerOrAlt.split("|");
    const updatedAlt = buildUpdatedWidthParts(altParts, newWidthPx).join("|");
    newSnippet = `![${updatedAlt}](${chosen.rawParenInner ?? ""})`;
  }

  if (newSnippet === chosen.oldSnippet) {
    return {
      updated: markdown,
      oldSnippet: chosen.oldSnippet,
      newSnippet,
    };
  }

  const updated =
    markdown.slice(0, chosen.start) + newSnippet + markdown.slice(chosen.end);
  return {
    updated,
    oldSnippet: chosen.oldSnippet,
    newSnippet,
  };
}
