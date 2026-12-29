import { Notice, type App, type TFile } from "obsidian";
import {
  embedTargetsMatch,
  snapResizeWidth,
  updateEmbedWidthInMarkdown,
} from "./embed_resize_utils";

export interface EmbedResizeControllerOptions {
  isEnabled: () => boolean;
  persistResize: (
    file: TFile,
    oldSnippet: string,
    newSnippet: string,
    updatedContent: string,
  ) => Promise<void>;
}

interface SavedInlineStyles {
  widthValue: string;
  widthPriority: string;
  maxWidthValue: string;
  maxWidthPriority: string;
  heightValue: string;
  heightPriority: string;
}

interface DragSession {
  pointerId: number;
  embedEl: HTMLElement;
  visualEl: HTMLElement;
  startX: number;
  startWidth: number;
  currentWidth: number;
  parentContainerWidth: number;
  maxWidth: number;
  savedVisualStyles: SavedInlineStyles;
  savedEmbedStyles: SavedInlineStyles | null;
}

const IMAGE_EXT_RE = /\.(?:png|jpe?g|webp|gif|svg|bmp|avif)(?:$|[?#])/i;
const VIEW_CONTAINER_SELECTOR = ".markdown-preview-view, .markdown-source-view.is-live-preview";
const EXCALIDRAW_VISUAL_SELECTOR =
  '.excalidraw-embedded-img, .excalidraw-svg, img[filesource*=".excalidraw"]';

function captureInlineStyles(el: HTMLElement): SavedInlineStyles {
  return {
    widthValue: el.style.getPropertyValue("width"),
    widthPriority: el.style.getPropertyPriority("width"),
    maxWidthValue: el.style.getPropertyValue("max-width"),
    maxWidthPriority: el.style.getPropertyPriority("max-width"),
    heightValue: el.style.getPropertyValue("height"),
    heightPriority: el.style.getPropertyPriority("height"),
  };
}

function restoreInlineStyles(el: HTMLElement, saved: SavedInlineStyles): void {
  if (saved.widthValue) {
    el.style.setProperty("width", saved.widthValue, saved.widthPriority);
  } else {
    el.style.removeProperty("width");
  }
  if (saved.maxWidthValue) {
    el.style.setProperty("max-width", saved.maxWidthValue, saved.maxWidthPriority);
  } else {
    el.style.removeProperty("max-width");
  }
  if (saved.heightValue) {
    el.style.setProperty("height", saved.heightValue, saved.heightPriority);
  } else {
    el.style.removeProperty("height");
  }
}

function clearInlineWidthOverrides(el: HTMLElement): void {
  el.style.removeProperty("width");
  el.style.removeProperty("max-width");
  el.style.removeProperty("height");
}

function isExcalidrawEmbed(embedEl: HTMLElement): boolean {
  const srcAttr = (embedEl.getAttribute("src") ?? "").toLowerCase();
  if (srcAttr.includes(".excalidraw")) {
    return true;
  }
  return Boolean(embedEl.querySelector(EXCALIDRAW_VISUAL_SELECTOR));
}

function isResizableEmbedElement(embedEl: HTMLElement): boolean {
  if (embedEl.closest(".omcp-root")) {
    return false;
  }
  if (!embedEl.closest(VIEW_CONTAINER_SELECTOR)) {
    return false;
  }
  if (embedEl.tagName === "IMG") {
    if (
      embedEl.closest(".internal-embed") ||
      embedEl.closest(".markdown-embed") ||
      embedEl.closest(".view-header") ||
      embedEl.closest(".metadata-container")
    ) {
      return false;
    }
    return true;
  }

  if (embedEl.classList.contains("excalidraw-svg")) {
    return !embedEl.closest(".internal-embed");
  }

  if (!embedEl.classList.contains("internal-embed")) {
    return false;
  }
  if (isExcalidrawEmbed(embedEl)) {
    return true;
  }
  if (embedEl.classList.contains("markdown-embed")) {
    return false;
  }
  if (embedEl.classList.contains("image-embed")) {
    return true;
  }
  const srcAttr = embedEl.getAttribute("src") ?? "";
  if (srcAttr && IMAGE_EXT_RE.test(srcAttr)) {
    return Boolean(embedEl.querySelector("img"));
  }
  const img = embedEl.querySelector("img");
  return Boolean(img && !img.closest(".markdown-embed-content"));
}

function findVisualElement(embedEl: HTMLElement): HTMLElement {
  return (
    embedEl.querySelector<HTMLElement>("img.excalidraw-embedded-img") ??
    embedEl.querySelector<HTMLElement>(".excalidraw-svg svg") ??
    embedEl.querySelector<HTMLElement>(".excalidraw-svg") ??
    embedEl.querySelector<HTMLElement>("img") ??
    embedEl
  );
}

function extractPathFromUrl(rawSrc: string): string | null {
  const trimmed = rawSrc.trim();
  if (!trimmed || trimmed.startsWith("data:") || trimmed.startsWith("blob:")) {
    return null;
  }
  if (/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) {
    try {
      const url = new URL(trimmed);
      return url.pathname.replace(/^\/+/, "") || null;
    } catch {
      return trimmed.split(/[?#]/)[0] || null;
    }
  }
  return trimmed.split(/[?#]/)[0] || null;
}

function resolveDomSrc(embedEl: HTMLElement, visualEl: HTMLElement): string | null {
  const embedSrc = embedEl.getAttribute("src")?.trim();
  if (embedSrc) {
    return embedSrc;
  }
  const visualFileSource = visualEl.getAttribute("filesource")?.trim();
  if (visualFileSource) {
    return visualFileSource;
  }
  const embedFileSource = embedEl.getAttribute("filesource")?.trim();
  if (embedFileSource) {
    return embedFileSource;
  }
  const imgEl =
    visualEl instanceof HTMLImageElement
      ? visualEl
      : embedEl.querySelector<HTMLImageElement>("img");
  if (imgEl) {
    const rawAttr = imgEl.getAttribute("src") || imgEl.src || "";
    const parsed = extractPathFromUrl(rawAttr);
    if (parsed) {
      return parsed;
    }
  }
  const alt = visualEl.getAttribute("alt")?.trim() || embedEl.getAttribute("alt")?.trim();
  return alt || null;
}

/**
 * Non-invasive floating drag-to-resize controller for embedded Excalidraw drawings
 * and images inside Markdown notes (Reading View and Live Preview).
 */
export class EmbedResizeController {
  private readonly app: App;
  private readonly opts: EmbedResizeControllerOptions;

  private handleEl: HTMLDivElement | null = null;
  private badgeEl: HTMLDivElement | null = null;
  private hoveredEmbed: HTMLElement | null = null;
  private hoveredVisual: HTMLElement | null = null;
  private dragSession: DragSession | null = null;
  private hoverRafId: number | null = null;
  private lastPointerTarget: EventTarget | null = null;
  private committing = false;
  private started = false;

  constructor(app: App, opts: EmbedResizeControllerOptions) {
    this.app = app;
    this.opts = opts;
  }

  start(): void {
    if (this.started) {
      return;
    }
    this.started = true;

    const handle = document.createElement("div");
    handle.className = "omcp-embed-resize-handle";
    handle.setAttribute("role", "separator");
    handle.setAttribute("aria-orientation", "vertical");
    handle.setAttribute("aria-label", "Drag to resize embed width");
    handle.title = "Drag to resize · Double-click to reset";

    const badge = document.createElement("div");
    badge.className = "omcp-embed-resize-badge";
    badge.setAttribute("aria-hidden", "true");

    document.body.append(handle, badge);
    this.handleEl = handle;
    this.badgeEl = badge;

    handle.addEventListener("pointerdown", this.onHandlePointerDown);
    handle.addEventListener("dblclick", this.onHandleDoubleClick);

    document.addEventListener("pointermove", this.onDocumentPointerMove, { passive: true });
    document.addEventListener("pointerup", this.onDocumentPointerUp);
    document.addEventListener("pointercancel", this.onDocumentPointerCancel);
    document.addEventListener("scroll", this.onDocumentScroll, true);
    window.addEventListener("blur", this.onWindowBlur);
  }

  destroy(): void {
    if (!this.started) {
      return;
    }
    this.started = false;

    if (this.hoverRafId !== null) {
      cancelAnimationFrame(this.hoverRafId);
      this.hoverRafId = null;
    }

    if (this.dragSession) {
      restoreInlineStyles(this.dragSession.visualEl, this.dragSession.savedVisualStyles);
      if (this.dragSession.savedEmbedStyles) {
        restoreInlineStyles(this.dragSession.embedEl, this.dragSession.savedEmbedStyles);
      }
      this.dragSession = null;
    }

    document.body.classList.remove("omcp-embed-resizing-active");

    document.removeEventListener("pointermove", this.onDocumentPointerMove);
    document.removeEventListener("pointerup", this.onDocumentPointerUp);
    document.removeEventListener("pointercancel", this.onDocumentPointerCancel);
    document.removeEventListener("scroll", this.onDocumentScroll, true);
    window.removeEventListener("blur", this.onWindowBlur);

    if (this.handleEl) {
      this.handleEl.removeEventListener("pointerdown", this.onHandlePointerDown);
      this.handleEl.removeEventListener("dblclick", this.onHandleDoubleClick);
      this.handleEl.remove();
      this.handleEl = null;
    }
    if (this.badgeEl) {
      this.badgeEl.remove();
      this.badgeEl = null;
    }

    this.hoveredEmbed = null;
    this.hoveredVisual = null;
    this.lastPointerTarget = null;
  }

  private onDocumentPointerMove = (ev: PointerEvent): void => {
    if (this.dragSession) {
      this.updateDrag(ev);
      return;
    }
    this.lastPointerTarget = ev.target;
    if (this.hoverRafId === null) {
      this.hoverRafId = requestAnimationFrame(() => {
        this.hoverRafId = null;
        this.evaluateHoverTarget(this.lastPointerTarget);
      });
    }
  };

  private onDocumentScroll = (): void => {
    if (!this.dragSession) {
      this.hideHandle();
    }
  };

  private onWindowBlur = (): void => {
    if (this.dragSession) {
      this.cancelDrag();
    }
    this.hideHandle();
  };

  private onHandlePointerDown = (ev: PointerEvent): void => {
    if (ev.button !== 0 || !this.opts.isEnabled() || this.committing) {
      return;
    }
    if (!this.hoveredEmbed || !this.hoveredVisual || !this.handleEl) {
      return;
    }

    ev.preventDefault();
    ev.stopPropagation();

    try {
      this.handleEl.setPointerCapture(ev.pointerId);
    } catch {
      // Ignore if synthetic pointer event does not support capture.
    }

    const visualRect = this.hoveredVisual.getBoundingClientRect();
    const paneContainer =
      (this.hoveredEmbed.closest(
        ".markdown-preview-sizer, .cm-content, .markdown-preview-view, .markdown-source-view",
      ) as HTMLElement | null) ?? this.hoveredVisual.parentElement;
    const parentContainerWidth = paneContainer
      ? Math.round(paneContainer.getBoundingClientRect().width)
      : Math.round(visualRect.width);

    const savedVisualStyles = captureInlineStyles(this.hoveredVisual);
    const savedEmbedStyles =
      this.hoveredEmbed !== this.hoveredVisual ? captureInlineStyles(this.hoveredEmbed) : null;

    this.dragSession = {
      pointerId: ev.pointerId,
      embedEl: this.hoveredEmbed,
      visualEl: this.hoveredVisual,
      startX: ev.clientX,
      startWidth: visualRect.width,
      currentWidth: Math.round(visualRect.width),
      parentContainerWidth,
      maxWidth: Math.max(parentContainerWidth, 1600),
      savedVisualStyles,
      savedEmbedStyles,
    };

    document.body.classList.add("omcp-embed-resizing-active");
    this.handleEl.classList.add("is-dragging", "is-visible");
    this.updateBadge(Math.round(visualRect.width), visualRect, parentContainerWidth);
  };

  private onDocumentPointerUp = (ev: PointerEvent): void => {
    if (!this.dragSession || ev.pointerId !== this.dragSession.pointerId) {
      return;
    }
    const session = this.dragSession;
    this.finishDragVisualState(session);

    const finalWidth = session.currentWidth;
    if (Math.abs(finalWidth - session.startWidth) >= 4) {
      void this.commitResize(
        session.embedEl,
        session.visualEl,
        finalWidth,
        false,
        session.savedVisualStyles,
        session.savedEmbedStyles,
      );
    } else {
      restoreInlineStyles(session.visualEl, session.savedVisualStyles);
      if (session.savedEmbedStyles) {
        restoreInlineStyles(session.embedEl, session.savedEmbedStyles);
      }
    }
  };

  private onDocumentPointerCancel = (ev: PointerEvent): void => {
    if (!this.dragSession || ev.pointerId !== this.dragSession.pointerId) {
      return;
    }
    this.cancelDrag();
  };

  private onHandleDoubleClick = (ev: MouseEvent): void => {
    ev.preventDefault();
    ev.stopPropagation();
    if (!this.opts.isEnabled() || this.committing) {
      return;
    }
    if (!this.hoveredEmbed || !this.hoveredVisual) {
      return;
    }
    void this.commitResize(this.hoveredEmbed, this.hoveredVisual, null, true);
  };

  private cancelDrag(): void {
    const session = this.dragSession;
    if (!session) {
      return;
    }
    this.finishDragVisualState(session);
    restoreInlineStyles(session.visualEl, session.savedVisualStyles);
    if (session.savedEmbedStyles) {
      restoreInlineStyles(session.embedEl, session.savedEmbedStyles);
    }
  }

  private finishDragVisualState(session: DragSession): void {
    this.dragSession = null;
    if (this.handleEl) {
      try {
        if (this.handleEl.hasPointerCapture(session.pointerId)) {
          this.handleEl.releasePointerCapture(session.pointerId);
        }
      } catch {
        // Ignore capture release errors.
      }
      this.handleEl.classList.remove("is-dragging");
    }
    if (this.badgeEl) {
      this.badgeEl.classList.remove("is-visible");
    }
    document.body.classList.remove("omcp-embed-resizing-active");
  }

  private updateDrag(ev: PointerEvent): void {
    const session = this.dragSession;
    if (!session) {
      return;
    }
    const rawWidth = session.startWidth + (ev.clientX - session.startX);
    const step = ev.altKey ? 1 : 10;
    const nextWidth = snapResizeWidth(rawWidth, 120, session.maxWidth, step);
    session.currentWidth = nextWidth;

    session.visualEl.style.setProperty("width", `${nextWidth}px`, "important");
    session.visualEl.style.setProperty("max-width", "100%", "important");
    session.visualEl.style.setProperty("height", "auto", "important");

    if (
      session.embedEl !== session.visualEl &&
      (session.embedEl.style.width || session.embedEl.hasAttribute("width"))
    ) {
      session.embedEl.style.setProperty("width", `${nextWidth}px`, "important");
    }

    const rect = session.visualEl.getBoundingClientRect();
    this.positionHandle(rect);
    this.updateBadge(nextWidth, rect, session.parentContainerWidth);
  }

  private evaluateHoverTarget(target: EventTarget | null): void {
    if (!this.opts.isEnabled()) {
      this.hideHandle();
      return;
    }
    if (!(target instanceof Node)) {
      this.hideHandle();
      return;
    }
    if (this.handleEl && (target === this.handleEl || this.handleEl.contains(target))) {
      if (this.hoveredVisual && this.hoveredVisual.isConnected) {
        this.positionHandle(this.hoveredVisual.getBoundingClientRect());
        return;
      }
      this.hideHandle();
      return;
    }

    const el = target instanceof Element ? target : target.parentElement;
    if (!el) {
      this.hideHandle();
      return;
    }

    const embedEl = this.findCandidateEmbed(el);
    if (!embedEl) {
      this.hideHandle();
      return;
    }

    const visualEl = findVisualElement(embedEl);
    const rect = visualEl.getBoundingClientRect();
    if (rect.width < 48 || rect.height < 36) {
      this.hideHandle();
      return;
    }

    this.hoveredEmbed = embedEl;
    this.hoveredVisual = visualEl;
    this.positionHandle(rect);
  }

  private findCandidateEmbed(el: Element): HTMLElement | null {
    if (el.closest(".omcp-root")) {
      return null;
    }
    const internalEmbed = el.closest(".internal-embed");
    if (internalEmbed instanceof HTMLElement && isResizableEmbedElement(internalEmbed)) {
      return internalEmbed;
    }
    const excalidrawSvg = el.closest(".excalidraw-svg");
    if (excalidrawSvg instanceof HTMLElement && isResizableEmbedElement(excalidrawSvg)) {
      return excalidrawSvg;
    }
    const imgEl = el.closest("img");
    if (imgEl instanceof HTMLElement && isResizableEmbedElement(imgEl)) {
      return imgEl;
    }
    return null;
  }

  private positionHandle(rect: DOMRect): void {
    if (!this.handleEl) {
      return;
    }
    if (
      rect.width < 48 ||
      rect.height < 36 ||
      rect.bottom < 0 ||
      rect.top > window.innerHeight ||
      rect.right < 0 ||
      rect.left > window.innerWidth
    ) {
      this.hideHandle();
      return;
    }

    const handleHeight = Math.round(Math.min(56, Math.max(28, rect.height * 0.45)));
    const top = Math.round(
      Math.min(
        window.innerHeight - handleHeight - 4,
        Math.max(4, rect.top + (rect.height - handleHeight) / 2),
      ),
    );
    const left = Math.round(
      Math.min(window.innerWidth - 14, Math.max(4, rect.right - 6)),
    );

    this.handleEl.style.top = `${top}px`;
    this.handleEl.style.left = `${left}px`;
    this.handleEl.style.height = `${handleHeight}px`;
    this.handleEl.classList.add("is-visible");
  }

  private updateBadge(widthPx: number, rect: DOMRect, parentContainerWidth: number): void {
    if (!this.badgeEl) {
      return;
    }
    const clampedToPane =
      parentContainerWidth > 0 && widthPx >= Math.round(parentContainerWidth);
    this.badgeEl.textContent = clampedToPane ? `${widthPx}px · 100%` : `${widthPx}px`;

    const top = Math.round(Math.max(8, rect.top + Math.min(24, rect.height * 0.25)));
    const left = Math.round(Math.max(8, Math.min(window.innerWidth - 108, rect.right - 92)));
    this.badgeEl.style.top = `${top}px`;
    this.badgeEl.style.left = `${left}px`;
    this.badgeEl.classList.add("is-visible");
  }

  private hideHandle(): void {
    if (this.handleEl) {
      this.handleEl.classList.remove("is-visible");
    }
    if (!this.dragSession) {
      this.hoveredEmbed = null;
      this.hoveredVisual = null;
    }
  }

  private resolveLeafAndFile(embedEl: HTMLElement): {
    file: TFile | null;
    containerEl: HTMLElement | null;
  } {
    let matchedFile: TFile | null = null;
    let matchedContainer: HTMLElement | null = null;

    this.app.workspace.iterateAllLeaves((leaf) => {
      if (matchedFile && matchedContainer) {
        return;
      }
      const container = leaf.view?.containerEl;
      if (container && container.contains(embedEl)) {
        const viewWithFile = leaf.view as { file?: TFile | null } | undefined;
        matchedFile = viewWithFile?.file ?? null;
        matchedContainer =
          (embedEl.closest(VIEW_CONTAINER_SELECTOR) as HTMLElement | null) ?? container;
      }
    });

    if (!matchedFile) {
      matchedFile = this.app.workspace.getActiveFile();
    }
    if (!matchedContainer) {
      matchedContainer = embedEl.closest(VIEW_CONTAINER_SELECTOR) as HTMLElement | null;
    }

    return { file: matchedFile, containerEl: matchedContainer };
  }

  private computeOccurrenceIndex(
    containerEl: HTMLElement | null,
    embedEl: HTMLElement,
    domSrc: string,
  ): number {
    if (!containerEl) {
      return 0;
    }
    const candidates = Array.from(
      containerEl.querySelectorAll<HTMLElement>(".internal-embed, .excalidraw-svg, img"),
    );
    let idx = 0;
    for (const cand of candidates) {
      if (!isResizableEmbedElement(cand)) {
        continue;
      }
      const candVisual = findVisualElement(cand);
      const candSrc = resolveDomSrc(cand, candVisual);
      if (!candSrc || !embedTargetsMatch(candSrc, domSrc)) {
        continue;
      }
      if (cand === embedEl || cand.contains(embedEl)) {
        return idx;
      }
      idx += 1;
    }
    return 0;
  }

  private async commitResize(
    embedEl: HTMLElement,
    visualEl: HTMLElement,
    newWidthPx: number | null,
    isReset: boolean,
    savedVisualStyles?: SavedInlineStyles,
    savedEmbedStyles?: SavedInlineStyles | null,
  ): Promise<void> {
    this.committing = true;
    let persisted = false;
    try {
      const { file, containerEl } = this.resolveLeafAndFile(embedEl);
      if (!file) {
        return;
      }
      const domSrc = resolveDomSrc(embedEl, visualEl);
      if (!domSrc) {
        return;
      }
      const occurrenceIndex = this.computeOccurrenceIndex(containerEl, embedEl, domSrc);
      const content = await this.app.vault.read(file);
      const res = updateEmbedWidthInMarkdown(content, domSrc, occurrenceIndex, newWidthPx);
      if (!res) {
        return;
      }
      if (res.oldSnippet !== res.newSnippet) {
        await this.opts.persistResize(file, res.oldSnippet, res.newSnippet, res.updated);
        persisted = true;
        if (isReset) {
          new Notice("Reset embed width to default");
        }
      }
    } finally {
      if (isReset) {
        clearInlineWidthOverrides(visualEl);
        if (embedEl !== visualEl) {
          clearInlineWidthOverrides(embedEl);
        }
      } else if (!persisted && savedVisualStyles) {
        restoreInlineStyles(visualEl, savedVisualStyles);
        if (savedEmbedStyles) {
          restoreInlineStyles(embedEl, savedEmbedStyles);
        }
      }
      this.committing = false;
    }
  }
}
