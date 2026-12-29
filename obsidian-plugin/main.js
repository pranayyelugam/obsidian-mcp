var __defProp = Object.defineProperty;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __hasOwnProp = Object.prototype.hasOwnProperty;
function __accessProp(key) {
  return this[key];
}
var __toCommonJS = (from) => {
  var entry = (__moduleCache ??= new WeakMap).get(from), desc;
  if (entry)
    return entry;
  entry = __defProp({}, "__esModule", { value: true });
  if (from && typeof from === "object" || typeof from === "function") {
    for (var key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(entry, key))
        __defProp(entry, key, {
          get: __accessProp.bind(from, key),
          enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable
        });
  }
  __moduleCache.set(from, entry);
  return entry;
};
var __moduleCache;
var __returnValue = (v) => v;
function __exportSetter(name, newValue) {
  this[name] = __returnValue.bind(null, newValue);
}
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, {
      get: all[name],
      enumerable: true,
      configurable: true,
      set: __exportSetter.bind(all, name)
    });
};

// src/main.ts
var exports_main = {};
__export(exports_main, {
  default: () => ObsidianMcpPlugin
});
module.exports = __toCommonJS(exports_main);
var import_obsidian7 = require("obsidian");

// src/embed_resize.ts
var import_obsidian = require("obsidian");

// src/embed_resize_utils.ts
function snapResizeWidth(rawPx, minPx = 120, maxPx = 2000, step = 10) {
  const effectiveMax = Math.max(minPx, maxPx);
  if (!Number.isFinite(rawPx)) {
    return minPx;
  }
  const safeStep = step > 0 ? step : 1;
  const rounded = Math.round(rawPx / safeStep) * safeStep;
  return Math.min(effectiveMax, Math.max(minPx, rounded));
}

// src/embed_resize.ts
var IMAGE_EXT_RE = /\.(?:png|jpe?g|webp|gif|svg|bmp|avif)(?:$|[?#])/i;
var VIEW_CONTAINER_SELECTOR = ".markdown-preview-view, .markdown-source-view.is-live-preview";
var EXCALIDRAW_VISUAL_SELECTOR = '.excalidraw-embedded-img, .excalidraw-svg, img[filesource*=".excalidraw"]';
function captureInlineStyles(el) {
  return {
    widthValue: el.style.getPropertyValue("width"),
    widthPriority: el.style.getPropertyPriority("width"),
    maxWidthValue: el.style.getPropertyValue("max-width"),
    maxWidthPriority: el.style.getPropertyPriority("max-width"),
    heightValue: el.style.getPropertyValue("height"),
    heightPriority: el.style.getPropertyPriority("height")
  };
}
function restoreInlineStyles(el, saved) {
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
function isExcalidrawEmbed(embedEl) {
  const srcAttr = (embedEl.getAttribute("src") ?? "").toLowerCase();
  if (srcAttr.includes(".excalidraw")) {
    return true;
  }
  return Boolean(embedEl.querySelector(EXCALIDRAW_VISUAL_SELECTOR));
}
function isResizableEmbedElement(embedEl) {
  if (embedEl.closest(".omcp-root")) {
    return false;
  }
  if (!embedEl.closest(VIEW_CONTAINER_SELECTOR)) {
    return false;
  }
  if (embedEl.tagName === "IMG") {
    if (embedEl.closest(".internal-embed") || embedEl.closest(".markdown-embed") || embedEl.closest(".view-header") || embedEl.closest(".metadata-container")) {
      return false;
    }
    return true;
  }
  if (embedEl.classList.contains("excalidraw-svg")) {
    return !embedEl.closest(".internal-embed");
  }
  if (embedEl.classList.contains("mermaid")) {
    return !embedEl.closest(".internal-embed") && Boolean(embedEl.querySelector("svg"));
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
function findVisualElement(embedEl) {
  if (embedEl.classList.contains("mermaid")) {
    return embedEl.querySelector("svg") ?? embedEl;
  }
  return embedEl.querySelector("img.excalidraw-embedded-img") ?? embedEl.querySelector(".excalidraw-svg svg") ?? embedEl.querySelector(".excalidraw-svg") ?? embedEl.querySelector("img") ?? embedEl;
}

class EmbedResizeController {
  opts;
  originalStyles = new WeakMap;
  handleEl = null;
  badgeEl = null;
  hoveredEmbed = null;
  hoveredVisual = null;
  dragSession = null;
  hoverRafId = null;
  dragRafId = null;
  pendingDragMove = null;
  lastPointerTarget = null;
  started = false;
  constructor(opts) {
    this.opts = opts;
  }
  setEnabled(enabled) {
    if (enabled) {
      this.start();
    } else {
      this.destroy();
    }
  }
  start() {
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
  destroy() {
    if (!this.started) {
      return;
    }
    this.started = false;
    if (this.hoverRafId !== null) {
      cancelAnimationFrame(this.hoverRafId);
      this.hoverRafId = null;
    }
    if (this.dragRafId !== null) {
      cancelAnimationFrame(this.dragRafId);
      this.dragRafId = null;
    }
    this.pendingDragMove = null;
    if (this.dragSession) {
      restoreInlineStyles(this.dragSession.visualEl, this.dragSession.dragStartVisualStyles);
      if (this.dragSession.dragStartEmbedStyles) {
        restoreInlineStyles(this.dragSession.embedEl, this.dragSession.dragStartEmbedStyles);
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
  onDocumentPointerMove = (ev) => {
    if (this.dragSession) {
      this.pendingDragMove = { clientX: ev.clientX, altKey: ev.altKey };
      if (this.dragRafId === null) {
        this.dragRafId = requestAnimationFrame(() => {
          this.dragRafId = null;
          const move = this.pendingDragMove;
          this.pendingDragMove = null;
          if (move && this.dragSession) {
            this.applyDragFrame(move.clientX, move.altKey);
          }
        });
      }
      return;
    }
    this.lastPointerTarget = ev.target;
    if (this.hoverRafId === null) {
      this.hoverRafId = requestAnimationFrame(() => {
        this.hoverRafId = null;
        const target = this.lastPointerTarget;
        this.lastPointerTarget = null;
        this.evaluateHoverTarget(target);
      });
    }
  };
  onDocumentScroll = () => {
    if (!this.hoveredEmbed && !this.dragSession) {
      return;
    }
    if (!this.dragSession) {
      this.hideHandle();
    }
  };
  onWindowBlur = () => {
    if (this.dragSession) {
      this.cancelDrag();
    }
    this.hideHandle();
  };
  onHandlePointerDown = (ev) => {
    if (ev.button !== 0 || !this.opts.isEnabled()) {
      return;
    }
    if (!this.hoveredEmbed || !this.hoveredVisual || !this.handleEl) {
      return;
    }
    ev.preventDefault();
    ev.stopPropagation();
    try {
      this.handleEl.setPointerCapture(ev.pointerId);
    } catch {}
    const visualRect = this.hoveredVisual.getBoundingClientRect();
    const paneContainer = this.hoveredEmbed.closest(".markdown-preview-sizer, .cm-content, .markdown-preview-view, .markdown-source-view") ?? this.hoveredVisual.parentElement;
    const parentContainerWidth = paneContainer ? Math.round(paneContainer.getBoundingClientRect().width) : Math.round(visualRect.width);
    const dragStartVisualStyles = captureInlineStyles(this.hoveredVisual);
    const dragStartEmbedStyles = this.hoveredEmbed !== this.hoveredVisual ? captureInlineStyles(this.hoveredEmbed) : null;
    this.dragSession = {
      pointerId: ev.pointerId,
      embedEl: this.hoveredEmbed,
      visualEl: this.hoveredVisual,
      startX: ev.clientX,
      startWidth: visualRect.width,
      currentWidth: Math.round(visualRect.width),
      parentContainerWidth,
      maxWidth: Math.max(parentContainerWidth, 1600),
      startRectLeft: visualRect.left,
      startRectTop: visualRect.top,
      startRectHeight: visualRect.height,
      aspectRatio: visualRect.width > 0 ? visualRect.height / visualRect.width : 0,
      dragStartVisualStyles,
      dragStartEmbedStyles
    };
    document.body.classList.add("omcp-embed-resizing-active");
    this.handleEl.classList.add("is-dragging", "is-visible");
    this.updateBadge(Math.round(visualRect.width), visualRect, parentContainerWidth);
  };
  onDocumentPointerUp = (ev) => {
    if (!this.dragSession || ev.pointerId !== this.dragSession.pointerId) {
      return;
    }
    if (this.dragRafId !== null) {
      cancelAnimationFrame(this.dragRafId);
      this.dragRafId = null;
    }
    if (this.pendingDragMove) {
      const move = this.pendingDragMove;
      this.pendingDragMove = null;
      this.applyDragFrame(move.clientX, move.altKey);
    }
    const session = this.dragSession;
    this.finishDragVisualState(session);
    if (Math.abs(session.currentWidth - session.startWidth) >= 4) {
      if (!this.originalStyles.has(session.visualEl)) {
        this.originalStyles.set(session.visualEl, session.dragStartVisualStyles);
      }
      if (session.embedEl !== session.visualEl && session.dragStartEmbedStyles && !this.originalStyles.has(session.embedEl)) {
        this.originalStyles.set(session.embedEl, session.dragStartEmbedStyles);
      }
      requestAnimationFrame(() => {
        if (!this.dragSession && session.visualEl.isConnected && this.hoveredVisual === session.visualEl) {
          this.positionHandle(session.visualEl.getBoundingClientRect());
        }
      });
    } else {
      restoreInlineStyles(session.visualEl, session.dragStartVisualStyles);
      if (session.dragStartEmbedStyles) {
        restoreInlineStyles(session.embedEl, session.dragStartEmbedStyles);
      }
    }
  };
  onDocumentPointerCancel = (ev) => {
    if (!this.dragSession || ev.pointerId !== this.dragSession.pointerId) {
      return;
    }
    this.cancelDrag();
  };
  onHandleDoubleClick = (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    if (!this.opts.isEnabled()) {
      return;
    }
    if (!this.hoveredEmbed || !this.hoveredVisual) {
      return;
    }
    const savedVisual = this.originalStyles.get(this.hoveredVisual);
    if (savedVisual) {
      restoreInlineStyles(this.hoveredVisual, savedVisual);
      this.originalStyles.delete(this.hoveredVisual);
    }
    if (this.hoveredEmbed !== this.hoveredVisual) {
      const savedEmbed = this.originalStyles.get(this.hoveredEmbed);
      if (savedEmbed) {
        restoreInlineStyles(this.hoveredEmbed, savedEmbed);
        this.originalStyles.delete(this.hoveredEmbed);
      }
    }
    this.positionHandle(this.hoveredVisual.getBoundingClientRect());
    new import_obsidian.Notice("Reset embed size");
  };
  cancelDrag() {
    const session = this.dragSession;
    if (!session) {
      return;
    }
    if (this.dragRafId !== null) {
      cancelAnimationFrame(this.dragRafId);
      this.dragRafId = null;
    }
    this.pendingDragMove = null;
    this.finishDragVisualState(session);
    restoreInlineStyles(session.visualEl, session.dragStartVisualStyles);
    if (session.dragStartEmbedStyles) {
      restoreInlineStyles(session.embedEl, session.dragStartEmbedStyles);
    }
  }
  finishDragVisualState(session) {
    this.dragSession = null;
    if (this.handleEl) {
      try {
        if (this.handleEl.hasPointerCapture(session.pointerId)) {
          this.handleEl.releasePointerCapture(session.pointerId);
        }
      } catch {}
      this.handleEl.classList.remove("is-dragging");
    }
    if (this.badgeEl) {
      this.badgeEl.classList.remove("is-visible");
    }
    document.body.classList.remove("omcp-embed-resizing-active");
  }
  applyDragFrame(clientX, altKey) {
    const session = this.dragSession;
    if (!session) {
      return;
    }
    const rawWidth = session.startWidth + (clientX - session.startX);
    const step = altKey ? 1 : 10;
    const nextWidth = snapResizeWidth(rawWidth, 120, session.maxWidth, step);
    if (nextWidth === session.currentWidth) {
      return;
    }
    session.currentWidth = nextWidth;
    session.visualEl.style.setProperty("width", `${nextWidth}px`, "important");
    session.visualEl.style.setProperty("max-width", "100%", "important");
    session.visualEl.style.setProperty("height", "auto", "important");
    if (session.embedEl !== session.visualEl && (session.embedEl.style.width || session.embedEl.hasAttribute("width"))) {
      session.embedEl.style.setProperty("width", `${nextWidth}px`, "important");
    }
    const effectiveWidth = session.parentContainerWidth > 0 ? Math.min(nextWidth, session.parentContainerWidth) : nextWidth;
    const effectiveHeight = session.aspectRatio > 0 ? effectiveWidth * session.aspectRatio : session.startRectHeight;
    const rect = {
      left: session.startRectLeft,
      top: session.startRectTop,
      right: session.startRectLeft + effectiveWidth,
      bottom: session.startRectTop + effectiveHeight,
      width: effectiveWidth,
      height: effectiveHeight
    };
    this.positionHandle(rect);
    this.updateBadge(nextWidth, rect, session.parentContainerWidth);
  }
  evaluateHoverTarget(target) {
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
        if (this.handleEl.classList.contains("is-visible")) {
          return;
        }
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
    if (visualEl === this.hoveredVisual && embedEl === this.hoveredEmbed && this.handleEl?.classList.contains("is-visible")) {
      return;
    }
    const rect = visualEl.getBoundingClientRect();
    if (rect.width < 48 || rect.height < 36) {
      this.hideHandle();
      return;
    }
    this.hoveredEmbed = embedEl;
    this.hoveredVisual = visualEl;
    this.positionHandle(rect);
  }
  findCandidateEmbed(el) {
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
    const mermaidEl = el.closest(".mermaid");
    if (mermaidEl instanceof HTMLElement && isResizableEmbedElement(mermaidEl)) {
      return mermaidEl;
    }
    const imgEl = el.closest("img");
    if (imgEl instanceof HTMLElement && isResizableEmbedElement(imgEl)) {
      return imgEl;
    }
    return null;
  }
  positionHandle(rect) {
    if (!this.handleEl) {
      return;
    }
    if (rect.width < 48 || rect.height < 36 || rect.bottom < 0 || rect.top > window.innerHeight || rect.right < 0 || rect.left > window.innerWidth) {
      this.hideHandle();
      return;
    }
    const handleHeight = Math.round(Math.min(56, Math.max(28, rect.height * 0.45)));
    const top = Math.round(Math.min(window.innerHeight - handleHeight - 4, Math.max(4, rect.top + (rect.height - handleHeight) / 2)));
    const left = Math.round(Math.min(window.innerWidth - 14, Math.max(4, rect.right - 6)));
    this.handleEl.style.top = `${top}px`;
    this.handleEl.style.left = `${left}px`;
    this.handleEl.style.height = `${handleHeight}px`;
    this.handleEl.classList.add("is-visible");
  }
  updateBadge(widthPx, rect, parentContainerWidth) {
    if (!this.badgeEl) {
      return;
    }
    const clampedToPane = parentContainerWidth > 0 && widthPx >= Math.round(parentContainerWidth);
    this.badgeEl.textContent = clampedToPane ? `${widthPx}px · 100%` : `${widthPx}px`;
    const top = Math.round(Math.max(8, rect.top + Math.min(24, rect.height * 0.25)));
    const left = Math.round(Math.max(8, Math.min(window.innerWidth - 108, rect.right - 92)));
    this.badgeEl.style.top = `${top}px`;
    this.badgeEl.style.left = `${left}px`;
    this.badgeEl.classList.add("is-visible");
  }
  hideHandle() {
    if (this.handleEl) {
      this.handleEl.classList.remove("is-visible");
    }
    if (!this.dragSession) {
      this.hoveredEmbed = null;
      this.hoveredVisual = null;
    }
  }
}

// src/helpers.ts
function formatDurationSecs(totalSecs) {
  const safe = Math.max(0, Math.floor(Number.isFinite(totalSecs) ? totalSecs : 0));
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor(safe % 3600 / 60);
  const secs = safe % 60;
  if (hours > 0) {
    return `${hours}h ${String(mins).padStart(2, "0")}m`;
  }
  if (mins > 0) {
    return `${mins}m ${String(secs).padStart(2, "0")}s`;
  }
  return `${secs}s`;
}
function effectiveActiveSecs(task, nowMs = Date.now()) {
  let ms = Math.max(0, task.active_ms || 0);
  if (task.status === "in_progress") {
    const openInterval = task.intervals.find((iv) => iv.ended_at_ms == null);
    const openStart = openInterval?.started_at_ms ?? task.started_at_ms;
    if (typeof openStart === "number" && Number.isFinite(openStart) && nowMs > openStart) {
      ms += nowMs - openStart;
    }
  }
  const computed = Math.floor(ms / 1000);
  if (task.status !== "in_progress" && typeof task.active_secs === "number") {
    return Math.max(computed, task.active_secs);
  }
  return computed;
}
function formatDueLabel(dueAtMs, nowMs = Date.now()) {
  if (typeof dueAtMs !== "number" || !Number.isFinite(dueAtMs)) {
    return null;
  }
  const deltaMs = dueAtMs - nowMs;
  const overdue = deltaMs < 0;
  const absMins = Math.floor(Math.abs(deltaMs) / 60000);
  const absHours = Math.floor(absMins / 60);
  const absDays = Math.floor(absHours / 24);
  let span;
  if (absMins < 60) {
    span = `${Math.max(1, absMins)}m`;
  } else if (absHours < 48) {
    span = `${absHours}h`;
  } else {
    span = `${absDays}d`;
  }
  return {
    text: overdue ? `Overdue ${span}` : `Due ${span}`,
    overdue
  };
}
function buildProjectHierarchyLabels(spaces, projects) {
  const spaceById = new Map(spaces.map((s) => [s.id, s]));
  const projectById = new Map(projects.map((p) => [p.id, p]));
  const out = new Map;
  for (const proj of projects) {
    const chain = [];
    const visited = new Set;
    let cur = proj;
    while (cur && !visited.has(cur.id) && chain.length < 8) {
      visited.add(cur.id);
      chain.unshift(cur.name);
      cur = cur.parent_project_id ? projectById.get(cur.parent_project_id) : undefined;
    }
    const spaceName = spaceById.get(proj.space_id)?.name;
    const projectPath = chain.join(" › ");
    out.set(proj.id, spaceName ? `${spaceName} / ${projectPath}` : projectPath);
  }
  return out;
}
function computeGraphLayout(nodes, edges) {
  const count = nodes.length;
  const layoutNodes = nodes.map((n, i) => {
    const angle = i * 2.399963229728653;
    const radius = i === 0 && count > 3 ? 20 : 85 + Math.sqrt(i + 1) * 48;
    return {
      ...n,
      x: Math.cos(angle) * radius,
      y: Math.sin(angle) * radius,
      vx: 0,
      vy: 0
    };
  });
  const byId = new Map(layoutNodes.map((n) => [n.id, n]));
  const REST = 92;
  for (let iter = 0;iter < 160; iter++) {
    for (let i = 0;i < layoutNodes.length; i++) {
      for (let j = i + 1;j < layoutNodes.length; j++) {
        const a = layoutNodes[i];
        const b = layoutNodes[j];
        const dx = a.x - b.x || 0.1;
        const dy = a.y - b.y || 0.1;
        const d2 = dx * dx + dy * dy + 120;
        const f = 14000 / d2;
        const dist = Math.sqrt(d2);
        const fx = dx / dist * f;
        const fy = dy / dist * f;
        a.vx += fx;
        a.vy += fy;
        b.vx -= fx;
        b.vy -= fy;
      }
    }
    for (const e of edges) {
      const a = byId.get(e.from);
      const b = byId.get(e.to);
      if (!a || !b)
        continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.hypot(dx, dy) || 0.1;
      const sf = (dist - REST) * 0.055;
      const fx = dx / dist * sf;
      const fy = dy / dist * sf;
      a.vx += fx;
      a.vy += fy;
      b.vx -= fx;
      b.vy -= fy;
    }
    for (const n of layoutNodes) {
      n.vx = (n.vx - n.x * 0.008) * 0.78;
      n.vy = (n.vy - n.y * 0.008) * 0.78;
      n.x += n.vx;
      n.y += n.vy;
    }
  }
  let viewBox = { x: -320, y: -210, width: 640, height: 420 };
  if (layoutNodes.length > 0) {
    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    for (const n of layoutNodes) {
      if (n.x < minX)
        minX = n.x;
      if (n.x > maxX)
        maxX = n.x;
      if (n.y < minY)
        minY = n.y;
      if (n.y > maxY)
        maxY = n.y;
    }
    const pad = 70;
    const width = Math.max(320, maxX - minX + pad * 2);
    const height = Math.max(220, maxY - minY + pad * 2);
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    viewBox = {
      x: cx - width / 2,
      y: cy - height / 2,
      width,
      height
    };
  }
  return { nodes: layoutNodes, edges: [...edges], viewBox };
}
function joinPortablePath(sep, ...parts) {
  return parts.filter((p) => p.length > 0).map((p, idx) => idx === 0 ? p.replace(/[\\/]+$/, "") : p.replace(/^[\\/]+|[\\/]+$/g, "")).join(sep);
}
function resolveBinaryCandidates(configuredPath, homeDir, platform = "darwin") {
  const exeName = platform === "win32" ? "obsidian-mcp.exe" : "obsidian-mcp";
  const sep = platform === "win32" ? "\\" : "/";
  const raw = [];
  const trimmed = configuredPath.trim();
  if (trimmed.length > 0) {
    raw.push(trimmed);
  }
  raw.push(exeName);
  if (homeDir.trim().length > 0) {
    raw.push(joinPortablePath(sep, homeDir, ".cargo", "bin", exeName));
    raw.push(joinPortablePath(sep, homeDir, ".local", "bin", exeName));
  }
  if (platform === "darwin") {
    raw.push("/opt/homebrew/bin/obsidian-mcp");
    raw.push("/usr/local/bin/obsidian-mcp");
  } else if (platform !== "win32") {
    raw.push("/usr/local/bin/obsidian-mcp");
    raw.push("/usr/bin/obsidian-mcp");
  }
  const seen = new Set;
  const out = [];
  for (const candidate of raw) {
    if (candidate && !seen.has(candidate)) {
      seen.add(candidate);
      out.push(candidate);
    }
  }
  return out;
}
function slugifyFilename(input) {
  const cleaned = input.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
  return cleaned || "scratchpad-note";
}
function formatNoteRefLabel(notePath) {
  const normalized = notePath.replace(/\\/g, "/");
  const lastSlash = normalized.lastIndexOf("/");
  const base = lastSlash >= 0 ? normalized.slice(lastSlash + 1) : normalized;
  const stripped = base.replace(/\.md$/i, "").trim();
  return stripped || notePath;
}
var KANBAN_PRIORITY_ORDER = {
  urgent: 0,
  high: 1,
  medium: 2,
  low: 3
};
function sortKanbanTasks(tasks, status) {
  const copy = [...tasks];
  if (status === "done" || status === "cancelled") {
    return copy.sort((a, b) => {
      const aDone = a.completed_at_ms ?? a.updated_at_ms;
      const bDone = b.completed_at_ms ?? b.updated_at_ms;
      if (bDone !== aDone)
        return bDone - aDone;
      if (b.updated_at_ms !== a.updated_at_ms)
        return b.updated_at_ms - a.updated_at_ms;
      return a.title.localeCompare(b.title);
    });
  }
  return copy.sort((a, b) => {
    const prioDiff = (KANBAN_PRIORITY_ORDER[a.priority] ?? 99) - (KANBAN_PRIORITY_ORDER[b.priority] ?? 99);
    if (prioDiff !== 0)
      return prioDiff;
    const aHasDue = typeof a.due_at_ms === "number" && Number.isFinite(a.due_at_ms);
    const bHasDue = typeof b.due_at_ms === "number" && Number.isFinite(b.due_at_ms);
    if (aHasDue !== bHasDue)
      return aHasDue ? -1 : 1;
    if (aHasDue && bHasDue && a.due_at_ms !== b.due_at_ms) {
      return a.due_at_ms - b.due_at_ms;
    }
    if (b.updated_at_ms !== a.updated_at_ms)
      return b.updated_at_ms - a.updated_at_ms;
    return a.title.localeCompare(b.title);
  });
}
function partitionVisibleTags(tags, maxVisible = 3) {
  const limit = Math.max(0, Math.floor(maxVisible));
  return {
    visible: tags.slice(0, limit),
    overflow: tags.slice(limit)
  };
}
function splitInlineCodeSegments(text) {
  const segments = [];
  let i = 0;
  let plainStart = 0;
  while (i < text.length) {
    if (text[i] === "`") {
      const close = text.indexOf("`", i + 1);
      if (close === -1) {
        break;
      }
      if (close > i + 1) {
        if (i > plainStart) {
          segments.push({ text: text.slice(plainStart, i), code: false });
        }
        segments.push({ text: text.slice(i + 1, close), code: true });
        i = close + 1;
        plainStart = i;
        continue;
      }
      i = close + 1;
      continue;
    }
    i += 1;
  }
  if (plainStart < text.length) {
    segments.push({ text: text.slice(plainStart), code: false });
  }
  return segments;
}
function extractShortHost(remoteUrl) {
  const raw = (remoteUrl ?? "").trim();
  if (!raw)
    return "hub";
  try {
    const parsed = new URL(raw);
    const hostname = parsed.hostname.trim();
    if (!hostname)
      return "hub";
    if (hostname.toLowerCase().endsWith(".ts.net")) {
      const firstLabel = hostname.split(".")[0]?.trim();
      return firstLabel || "hub";
    }
    return hostname;
  } catch {
    return "hub";
  }
}
function connectionStateGlyph(state) {
  switch (state) {
    case "connected":
      return "●";
    case "connecting":
      return "◐";
    case "error":
      return "✕";
    default:
      return "○";
  }
}
function sanitizeRemoteUrl(remoteUrl) {
  const cleanUrl = (remoteUrl ?? "").trim();
  if (!cleanUrl)
    return "";
  try {
    const parsed = new URL(cleanUrl);
    parsed.username = "";
    parsed.password = "";
    return parsed.toString();
  } catch {
    return cleanUrl;
  }
}
function formatConnectionBadge(opts) {
  const glyph = connectionStateGlyph(opts.state);
  const vaultName = opts.vaultName?.trim() || undefined;
  if (opts.mode === "remote") {
    const shortHost = extractShortHost(opts.remoteUrl);
    const safeUrl = sanitizeRemoteUrl(opts.remoteUrl);
    const isVerified = opts.serverIdentityPinned === true && opts.state !== "disconnected" && opts.state !== "error";
    if (isVerified) {
      const shortKey = opts.serverKeyId ? ` · key:${opts.serverKeyId.slice(0, 8)}` : "";
      const tooltipParts2 = [
        "Remote Streamable HTTP hub",
        `Ed25519 pinned${shortKey}`
      ];
      if (safeUrl)
        tooltipParts2.push(safeUrl);
      if (vaultName)
        tooltipParts2.push(`Vault: ${vaultName}`);
      return {
        mode: "remote",
        shortHost,
        pillText: vaultName ? `\uD83D\uDD12 Verified · ${shortHost} (${vaultName})` : `\uD83D\uDD12 Verified · ${shortHost}`,
        statusBarText: opts.state === "connecting" ? `MCP ${glyph} \uD83D\uDD12 ${shortHost}` : `MCP \uD83D\uDD12 ${shortHost}`,
        tooltip: tooltipParts2.join(" · ")
      };
    }
    const tooltipParts = ["Remote Streamable HTTP hub"];
    if (safeUrl)
      tooltipParts.push(safeUrl);
    if (vaultName)
      tooltipParts.push(`Vault: ${vaultName}`);
    tooltipParts.push("Server key not pinned (pin Ed25519 key in Settings for zero-trust verification)");
    return {
      mode: "remote",
      shortHost,
      pillText: vaultName ? `\uD83C\uDF10 Remote · ${shortHost} (${vaultName})` : `\uD83C\uDF10 Remote · ${shortHost}`,
      statusBarText: `MCP ${glyph} Remote (${shortHost})`,
      tooltip: tooltipParts.join(" · ")
    };
  }
  return {
    mode: "local",
    shortHost: "",
    pillText: vaultName ? `\uD83D\uDCBB Local · ${vaultName}` : "\uD83D\uDCBB Local",
    statusBarText: `MCP ${glyph} Local`,
    tooltip: vaultName ? `Local obsidian-mcp (stdio) · Vault: ${vaultName}` : "Local obsidian-mcp (stdio)"
  };
}
function formatWorkspaceBanner(opts) {
  const vaultName = opts.vaultName?.trim() || undefined;
  if (opts.mode === "local") {
    return {
      showBanner: false,
      variant: "local",
      bannerText: "",
      leafPillText: "Local",
      tooltip: vaultName ? `Local obsidian-mcp (stdio) · Vault: ${vaultName}` : "Local obsidian-mcp (stdio)",
      cardHost: vaultName || "local",
      cardTag: "LOCAL",
      cardSubtitle: vaultName || "Local vault"
    };
  }
  const shortHost = extractShortHost(opts.remoteUrl);
  const safeUrl = sanitizeRemoteUrl(opts.remoteUrl);
  const isOffline = opts.state === "disconnected" || opts.state === "error";
  const isVerified = opts.serverIdentityPinned === true && !isOffline;
  const shortKey = opts.serverKeyId ? ` · key:${opts.serverKeyId.slice(0, 8)}` : "";
  const countPart = typeof opts.mirroredFileCount === "number" ? ` (${opts.mirroredFileCount} files)` : "";
  let variant;
  let cardTag;
  let cardSubtitle;
  let leafPillText;
  let bannerText;
  let mirrorStatus;
  if (isOffline) {
    variant = "remote-offline";
    cardTag = "OFFLINE";
    cardSubtitle = opts.offlineMirrorEnabled ? typeof opts.mirroredFileCount === "number" ? `Cached mirror · ${opts.mirroredFileCount} files` : "Cached local mirror" : "Hub unreachable";
    leafPillText = `Offline · ${shortHost}`;
    bannerText = `Offline · ${shortHost} · ${cardSubtitle}`;
    mirrorStatus = opts.offlineMirrorEnabled ? "Offline (viewing cached local mirror)" : "Offline (disconnected)";
  } else if (isVerified) {
    variant = "remote-verified";
    cardTag = "VERIFIED";
    cardSubtitle = [
      vaultName ?? "",
      opts.serverKeyId ? `key:${opts.serverKeyId.slice(0, 8)}` : "",
      opts.offlineMirrorEnabled ? typeof opts.mirroredFileCount === "number" ? `${opts.mirroredFileCount} files` : "Mirror ON" : "Metadata only"
    ].filter(Boolean).join(" · ");
    leafPillText = `Verified · ${shortHost}`;
    mirrorStatus = opts.offlineMirrorEnabled ? `Offline Mirror ON${countPart}` : "Metadata only (local notes not mirrored)";
    bannerText = `Verified · ${shortHost}${cardSubtitle ? ` · ${cardSubtitle}` : ""}`;
  } else if (opts.offlineMirrorEnabled) {
    variant = "remote-mirrored";
    cardTag = "REMOTE";
    cardSubtitle = [
      vaultName ?? "",
      "Mirror",
      typeof opts.mirroredFileCount === "number" ? `${opts.mirroredFileCount} files` : ""
    ].filter(Boolean).join(" · ");
    leafPillText = `Remote · ${shortHost}`;
    mirrorStatus = `Offline Mirror ON${countPart}`;
    bannerText = `Remote · ${shortHost} · ${cardSubtitle}`;
  } else {
    variant = "remote-metadata-only";
    cardTag = "REMOTE";
    cardSubtitle = "Metadata only · local notes";
    leafPillText = `Remote · ${shortHost}`;
    mirrorStatus = "Metadata only (local notes not mirrored)";
    bannerText = `Remote · ${shortHost} · ${cardSubtitle}`;
  }
  const tooltipParts = ["Remote Streamable HTTP hub"];
  if (isVerified) {
    tooltipParts.push(`Ed25519 pinned${shortKey}`);
  }
  if (safeUrl)
    tooltipParts.push(safeUrl);
  if (vaultName)
    tooltipParts.push(`Vault: ${vaultName}`);
  tooltipParts.push(mirrorStatus);
  if (!isVerified) {
    tooltipParts.push("Server key not pinned (pin Ed25519 key in Settings for zero-trust verification)");
  }
  return {
    showBanner: true,
    variant,
    bannerText,
    leafPillText,
    tooltip: tooltipParts.join(" · "),
    cardHost: shortHost,
    cardTag,
    cardSubtitle
  };
}
function normalizeTag(raw) {
  const stripped = raw.trim().replace(/^[#\s]+/, "").trim();
  if (!stripped) {
    return "";
  }
  return stripped.toLowerCase().replace(/\s+/g, "-");
}
function normalizeTaskTags(tags) {
  const seen = new Set;
  const out = [];
  for (const raw of tags) {
    const normalized = normalizeTag(raw);
    if (normalized && !seen.has(normalized)) {
      seen.add(normalized);
      out.push(normalized);
    }
  }
  return out;
}
function parseQuickAddInput(raw) {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { title: "", tags: [] };
  }
  const extracted = [];
  const stripped = trimmed.replace(/(?:^|\s)#([a-zA-Z0-9][a-zA-Z0-9/_-]*)/g, (_match, tag) => {
    extracted.push(tag);
    return " ";
  }).replace(/\s+/g, " ").trim();
  if (extracted.length === 0) {
    return { title: trimmed, tags: [] };
  }
  return {
    title: stripped || trimmed,
    tags: normalizeTaskTags(extracted)
  };
}
function collectTaskTagsWithCounts(tasks) {
  const counts = new Map;
  for (const task of tasks) {
    if (task.deleted)
      continue;
    for (const tag of normalizeTaskTags(task.tags)) {
      counts.set(tag, (counts.get(tag) ?? 0) + 1);
    }
  }
  return Array.from(counts.entries()).map(([tag, count]) => ({ tag, count })).sort((a, b) => {
    if (b.count !== a.count)
      return b.count - a.count;
    return a.tag.localeCompare(b.tag);
  });
}
function computeTagTransition(currentTags, fromTag, toTag) {
  if (toTag === null) {
    return [];
  }
  const normalizedTo = normalizeTag(toTag);
  const normalizedCurrent = normalizeTaskTags(currentTags);
  if (!normalizedTo) {
    return normalizedCurrent;
  }
  const normalizedFrom = fromTag !== null ? normalizeTag(fromTag) : "";
  if (normalizedFrom && normalizedFrom === normalizedTo) {
    return normalizedCurrent;
  }
  const remaining = normalizedFrom ? normalizedCurrent.filter((t) => t !== normalizedFrom) : normalizedCurrent;
  return normalizeTaskTags([...remaining, normalizedTo]);
}

// src/modals.ts
var import_obsidian2 = require("obsidian");
function createInteractiveTagEditor(opts) {
  let tags = normalizeTaskTags(opts.initialTags);
  const allBoardTags = normalizeTaskTags(opts.availableTags ?? []);
  const editorEl = opts.container.createDiv({ cls: "omcp-tag-editor" });
  const chipListEl = editorEl.createDiv({ cls: "omcp-tag-chip-list" });
  const inputEl = editorEl.createEl("input", {
    cls: "omcp-input omcp-tag-input",
    attr: { type: "text", placeholder: opts.placeholder }
  });
  const suggestionsEl = editorEl.createDiv({ cls: "omcp-tag-suggestions" });
  const commitRawText = (raw) => {
    const incoming = normalizeTaskTags(raw.split(","));
    if (incoming.length > 0) {
      tags = normalizeTaskTags([...tags, ...incoming]);
    }
  };
  const renderChipsAndSuggestions = () => {
    chipListEl.empty();
    chipListEl.toggleClass("is-empty", tags.length === 0);
    for (const tag of tags) {
      const chip = chipListEl.createSpan({ cls: "omcp-tag-chip" });
      chip.createSpan({ text: `#${tag}` });
      const removeBtn = chip.createEl("button", {
        cls: "omcp-tag-chip-remove",
        text: "×",
        attr: {
          type: "button",
          title: `Remove #${tag}`,
          "aria-label": `Remove #${tag}`
        }
      });
      removeBtn.addEventListener("click", () => {
        tags = tags.filter((t) => t !== tag);
        renderChipsAndSuggestions();
      });
    }
    suggestionsEl.empty();
    if (opts.suggestionMode === "unused") {
      const unused = allBoardTags.filter((t) => !tags.includes(t));
      suggestionsEl.toggleClass("is-empty", unused.length === 0);
      for (const tag of unused) {
        const pill = suggestionsEl.createEl("button", {
          cls: "omcp-tag-suggestion",
          text: `+ #${tag}`,
          attr: { type: "button", title: `Add #${tag}` }
        });
        pill.addEventListener("click", () => {
          tags = normalizeTaskTags([...tags, tag]);
          renderChipsAndSuggestions();
        });
      }
    } else {
      const pool = normalizeTaskTags([...allBoardTags, ...tags]);
      suggestionsEl.toggleClass("is-empty", pool.length === 0);
      for (const tag of pool) {
        const isActive = tags.includes(tag);
        const pill = suggestionsEl.createEl("button", {
          cls: isActive ? "omcp-tag-suggestion omcp-tag-toggle is-active" : "omcp-tag-suggestion omcp-tag-toggle",
          text: `#${tag}`,
          attr: {
            type: "button",
            title: isActive ? `Remove #${tag}` : `Add #${tag}`,
            "aria-pressed": String(isActive)
          }
        });
        pill.addEventListener("click", () => {
          if (tags.includes(tag)) {
            tags = tags.filter((t) => t !== tag);
          } else {
            tags = normalizeTaskTags([...tags, tag]);
          }
          renderChipsAndSuggestions();
        });
      }
    }
  };
  inputEl.addEventListener("keydown", (ev) => {
    if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
      ev.preventDefault();
      opts.onSubmitShortcut?.();
      return;
    }
    if (ev.key === "Enter" || ev.key === ",") {
      if (inputEl.value.trim().length > 0) {
        ev.preventDefault();
        commitRawText(inputEl.value);
        inputEl.value = "";
        renderChipsAndSuggestions();
      } else {
        ev.preventDefault();
      }
      return;
    }
    if (ev.key === "Backspace" && inputEl.value.length === 0 && tags.length > 0) {
      tags = tags.slice(0, -1);
      renderChipsAndSuggestions();
    }
  });
  inputEl.addEventListener("input", () => {
    if (!inputEl.value.includes(",")) {
      return;
    }
    const parts = inputEl.value.split(",");
    const remainder = parts.pop() ?? "";
    commitRawText(parts.join(","));
    inputEl.value = remainder.trimStart();
    renderChipsAndSuggestions();
  });
  renderChipsAndSuggestions();
  return {
    getTags: () => normalizeTaskTags([...tags, ...inputEl.value.split(",")]),
    focusInput: () => inputEl.focus()
  };
}

class CreateOrEditTaskModal extends import_obsidian2.Modal {
  opts;
  titleVal;
  descVal;
  spaceVal;
  projectVal;
  priorityVal;
  statusVal;
  dueVal;
  noteRefVal;
  initialTags;
  constructor(app, opts) {
    super(app);
    this.opts = opts;
    const t = opts.existing;
    this.titleVal = t?.title ?? "";
    this.descVal = t?.description ?? "";
    this.spaceVal = t?.space_id ?? opts.defaultSpaceId ?? "";
    this.projectVal = t?.project_id ?? opts.defaultProjectId ?? "";
    this.priorityVal = t?.priority ?? "medium";
    this.statusVal = t?.status ?? "todo";
    this.dueVal = t?.due_at_ms ? new Date(t.due_at_ms).toISOString() : "";
    this.noteRefVal = t?.note_ref ?? opts.defaultNotePath ?? "";
    this.initialTags = normalizeTaskTags(t?.tags ?? opts.defaultTags ?? []);
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle(this.opts.existing ? "Edit Task" : "New Task");
    const projectLabels = buildProjectHierarchyLabels(this.opts.spaces, this.opts.projects);
    let projectDropdownEl = null;
    const rebuildProjectOptions = (selectEl) => {
      while (selectEl.firstChild) {
        selectEl.removeChild(selectEl.firstChild);
      }
      const noneOpt = document.createElement("option");
      noneOpt.value = "";
      noneOpt.textContent = "(No project)";
      selectEl.appendChild(noneOpt);
      const filtered = this.opts.projects.filter((p) => !p.archived && (!this.spaceVal || p.space_id === this.spaceVal));
      for (const proj of filtered) {
        const opt = document.createElement("option");
        opt.value = proj.id;
        opt.textContent = projectLabels.get(proj.id) ?? proj.name;
        selectEl.appendChild(opt);
      }
      if (!filtered.some((p) => p.id === this.projectVal)) {
        this.projectVal = "";
      }
      selectEl.value = this.projectVal;
    };
    new import_obsidian2.Setting(contentEl).setName("Title").addText((text) => {
      text.setPlaceholder("What needs doing?").setValue(this.titleVal).onChange((v) => {
        this.titleVal = v;
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Description").addTextArea((area) => {
      area.setPlaceholder("Optional notes or acceptance criteria").setValue(this.descVal).onChange((v) => {
        this.descVal = v;
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Space").addDropdown((dd) => {
      dd.addOption("", "(Inbox / None)");
      for (const s of this.opts.spaces) {
        if (!s.archived) {
          dd.addOption(s.id, s.name);
        }
      }
      dd.setValue(this.spaceVal);
      dd.onChange((v) => {
        this.spaceVal = v;
        if (projectDropdownEl) {
          rebuildProjectOptions(projectDropdownEl);
        }
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Project").addDropdown((dd) => {
      projectDropdownEl = dd.selectEl;
      rebuildProjectOptions(dd.selectEl);
      dd.onChange((v) => {
        this.projectVal = v;
        const proj = this.opts.projects.find((p) => p.id === v);
        if (proj && !this.spaceVal) {
          this.spaceVal = proj.space_id;
        }
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Priority").addDropdown((dd) => {
      dd.addOptions({
        low: "Low",
        medium: "Medium",
        high: "High",
        urgent: "Urgent"
      }).setValue(this.priorityVal).onChange((v) => {
        this.priorityVal = v;
      });
    });
    if (!this.opts.existing) {
      new import_obsidian2.Setting(contentEl).setName("Initial Status").addDropdown((dd) => {
        dd.addOptions({
          todo: "Todo",
          in_progress: "In Progress",
          blocked: "Blocked",
          done: "Done"
        }).setValue(this.statusVal).onChange((v) => {
          this.statusVal = v;
        });
      });
    }
    new import_obsidian2.Setting(contentEl).setName("Due date").setDesc("RFC 3339 timestamp or relative offset (e.g. +2h, +1d, 2026-12-20T17:00:00Z)").addText((text) => text.setPlaceholder("+2d or 2026-12-20T17:00:00Z").setValue(this.dueVal).onChange((v) => {
      this.dueVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Linked note path").addText((text) => text.setPlaceholder("Notes/Design.md").setValue(this.noteRefVal).onChange((v) => {
      this.noteRefVal = v;
    }));
    const tagSetting = new import_obsidian2.Setting(contentEl).setName("Tags").setDesc("Press Enter or comma to add tags");
    tagSetting.settingEl.addClass("omcp-tag-setting");
    const tagEditor = createInteractiveTagEditor({
      container: tagSetting.controlEl,
      initialTags: this.initialTags,
      availableTags: this.opts.availableTags,
      suggestionMode: "unused",
      placeholder: "Add tag (e.g. backend, auth)..."
    });
    new import_obsidian2.Setting(contentEl).addButton((btn) => btn.setButtonText(this.opts.existing ? "Save Changes" : "Create Task").setCta().onClick(async () => {
      const title = this.titleVal.trim();
      if (!title) {
        new import_obsidian2.Notice("Task title cannot be empty.");
        return;
      }
      const tags = tagEditor.getTags();
      btn.setDisabled(true);
      try {
        if (this.opts.existing) {
          await this.opts.client.updateTask({
            task_id: this.opts.existing.id,
            title,
            description: this.descVal.trim() || undefined,
            priority: this.priorityVal,
            space: this.spaceVal || undefined,
            project: this.projectVal || undefined,
            note_ref: this.noteRefVal.trim() || undefined,
            due_at: this.dueVal.trim() || undefined,
            tags
          });
        } else {
          await this.opts.client.createTask({
            title,
            description: this.descVal.trim() || undefined,
            status: this.statusVal,
            priority: this.priorityVal,
            space: this.spaceVal || undefined,
            project: this.projectVal || undefined,
            note_ref: this.noteRefVal.trim() || undefined,
            due_at: this.dueVal.trim() || undefined,
            tags
          });
        }
        this.close();
        await this.opts.onSaved();
      } catch (err) {
        new import_obsidian2.Notice(`Task save failed: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class QuickTagTaskModal extends import_obsidian2.Modal {
  client;
  task;
  availableTags;
  onSaved;
  constructor(app, opts) {
    super(app);
    this.client = opts.client;
    this.task = opts.task;
    this.availableTags = opts.availableTags;
    this.onSaved = opts.onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("Manage Tags");
    contentEl.createDiv({
      cls: "omcp-quick-tag-subtitle",
      text: this.task.title
    });
    let saving = false;
    let saveBtnEl = null;
    let tagEditor = null;
    const handleSave = async () => {
      if (saving || !tagEditor)
        return;
      saving = true;
      if (saveBtnEl) {
        saveBtnEl.disabled = true;
      }
      try {
        const tags = tagEditor.getTags();
        await this.client.updateTask({
          task_id: this.task.id,
          tags
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian2.Notice(`Tag update failed: ${err instanceof Error ? err.message : String(err)}`);
        saving = false;
        if (saveBtnEl) {
          saveBtnEl.disabled = false;
        }
      }
    };
    tagEditor = createInteractiveTagEditor({
      container: contentEl,
      initialTags: this.task.tags,
      availableTags: this.availableTags,
      suggestionMode: "toggle",
      placeholder: "Add tag and press Enter...",
      onSubmitShortcut: () => {
        handleSave();
      }
    });
    contentEl.addEventListener("keydown", (ev) => {
      if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
        ev.preventDefault();
        handleSave();
      }
    });
    new import_obsidian2.Setting(contentEl).addButton((btn) => {
      saveBtnEl = btn.buttonEl;
      btn.setButtonText("Save").setCta().onClick(() => {
        handleSave();
      });
    });
    window.setTimeout(() => {
      tagEditor?.focusInput();
    }, 0);
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateSpaceModal extends import_obsidian2.Modal {
  client;
  onSaved;
  nameVal = "";
  descVal = "";
  constructor(app, client, onSaved) {
    super(app);
    this.client = client;
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Workspace Space");
    new import_obsidian2.Setting(contentEl).setName("Name").addText((t) => t.setPlaceholder("Engineering").onChange((v) => {
      this.nameVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Description").addTextArea((a) => a.setPlaceholder("Optional description").onChange((v) => {
      this.descVal = v;
    }));
    new import_obsidian2.Setting(contentEl).addButton((btn) => btn.setButtonText("Create Space").setCta().onClick(async () => {
      const name = this.nameVal.trim();
      if (!name) {
        new import_obsidian2.Notice("Space name is required.");
        return;
      }
      btn.setDisabled(true);
      try {
        await this.client.createSpace({ name, description: this.descVal.trim() || undefined });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian2.Notice(`Failed to create space: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateProjectModal extends import_obsidian2.Modal {
  client;
  spaces;
  projects;
  onSaved;
  spaceVal;
  parentVal = "";
  nameVal = "";
  descVal = "";
  includeSubprojectTasks = false;
  constructor(app, client, spaces, projects, defaultSpaceId, onSaved) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.spaceVal = defaultSpaceId || spaces.find((s) => !s.archived)?.id || "";
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Project");
    if (this.spaces.filter((s) => !s.archived).length === 0) {
      contentEl.createDiv({
        cls: "omcp-empty",
        text: "Create a Space first before creating a project."
      });
      return;
    }
    const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
    let parentSelectEl = null;
    const rebuildParents = (selectEl) => {
      while (selectEl.firstChild) {
        selectEl.removeChild(selectEl.firstChild);
      }
      const rootOpt = document.createElement("option");
      rootOpt.value = "";
      rootOpt.textContent = "(Top-level project)";
      selectEl.appendChild(rootOpt);
      for (const proj of this.projects.filter((p) => !p.archived && p.space_id === this.spaceVal)) {
        const opt = document.createElement("option");
        opt.value = proj.id;
        opt.textContent = labels.get(proj.id) ?? proj.name;
        selectEl.appendChild(opt);
      }
      selectEl.value = "";
      this.parentVal = "";
    };
    new import_obsidian2.Setting(contentEl).setName("Space").addDropdown((dd) => {
      for (const s of this.spaces) {
        if (!s.archived) {
          dd.addOption(s.id, s.name);
        }
      }
      dd.setValue(this.spaceVal);
      dd.onChange((v) => {
        this.spaceVal = v;
        if (parentSelectEl) {
          rebuildParents(parentSelectEl);
        }
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Parent project (optional)").addDropdown((dd) => {
      parentSelectEl = dd.selectEl;
      rebuildParents(dd.selectEl);
      dd.onChange((v) => {
        this.parentVal = v;
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Project name").addText((t) => t.setPlaceholder("API v2 Migration").onChange((v) => {
      this.nameVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Description").addTextArea((a) => a.setPlaceholder("Optional scope summary").onChange((v) => {
      this.descVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Include sub-project tasks on board").addToggle((t) => t.setValue(false).onChange((v) => {
      this.includeSubprojectTasks = v;
    }));
    new import_obsidian2.Setting(contentEl).addButton((btn) => btn.setButtonText("Create Project").setCta().onClick(async () => {
      const name = this.nameVal.trim();
      if (!this.spaceVal || !name) {
        new import_obsidian2.Notice("Space and project name are required.");
        return;
      }
      btn.setDisabled(true);
      try {
        await this.client.createProject({
          space: this.spaceVal,
          name,
          parent_project: this.parentVal || undefined,
          description: this.descVal.trim() || undefined,
          include_subproject_tasks: this.includeSubprojectTasks
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian2.Notice(`Failed to create project: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateScratchpadModal extends import_obsidian2.Modal {
  client;
  spaces;
  projects;
  onSaved;
  projectVal;
  titleVal = "";
  kindVal = "design_note";
  bodyVal = "";
  tagsVal = "";
  noteRefVal;
  pinVal = false;
  constructor(app, client, spaces, projects, defaultProjectId, defaultNotePath, onSaved) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.projectVal = defaultProjectId || projects.find((p) => !p.archived)?.id || "";
    this.noteRefVal = defaultNotePath ?? "";
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Scratchpad Entry");
    const activeProjects = this.projects.filter((p) => !p.archived);
    if (activeProjects.length === 0) {
      contentEl.createDiv({
        cls: "omcp-empty",
        text: "Create a project before adding scratchpad entries."
      });
      return;
    }
    const labels = buildProjectHierarchyLabels(this.spaces, activeProjects);
    new import_obsidian2.Setting(contentEl).setName("Project").addDropdown((dd) => {
      for (const proj of activeProjects) {
        dd.addOption(proj.id, labels.get(proj.id) ?? proj.name);
      }
      dd.setValue(this.projectVal);
      dd.onChange((v) => {
        this.projectVal = v;
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Title").addText((t) => t.setPlaceholder("Retry budget tradeoff").onChange((v) => {
      this.titleVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Kind").addDropdown((dd) => dd.addOptions({
      design_note: "Design Note",
      investigation: "Investigation",
      bug_trace: "Bug Trace",
      benchmark: "Benchmark",
      decision: "Decision",
      snippet: "Snippet"
    }).setValue(this.kindVal).onChange((v) => {
      this.kindVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Body (Markdown)").addTextArea((a) => {
      a.inputEl.rows = 6;
      a.setPlaceholder("Working thoughts, findings, or code snippets...").onChange((v) => {
        this.bodyVal = v;
      });
    });
    new import_obsidian2.Setting(contentEl).setName("Tags (comma-separated)").addText((t) => t.setPlaceholder("architecture, cache").onChange((v) => {
      this.tagsVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Linked note path").addText((t) => t.setPlaceholder("Notes/Architecture.md").setValue(this.noteRefVal).onChange((v) => {
      this.noteRefVal = v;
    }));
    new import_obsidian2.Setting(contentEl).setName("Pin to project brief").addToggle((t) => t.setValue(this.pinVal).onChange((v) => {
      this.pinVal = v;
    }));
    new import_obsidian2.Setting(contentEl).addButton((btn) => btn.setButtonText("Save Scratchpad").setCta().onClick(async () => {
      const title = this.titleVal.trim();
      const body = this.bodyVal.trim();
      if (!title || !body || !this.projectVal) {
        new import_obsidian2.Notice("Project, title, and body are required.");
        return;
      }
      const proj = this.projects.find((p) => p.id === this.projectVal);
      const tags = this.tagsVal.split(",").map((s) => s.trim()).filter(Boolean);
      const noteRefs = this.noteRefVal.trim() ? [this.noteRefVal.trim()] : undefined;
      btn.setDisabled(true);
      try {
        await this.client.appendScratchpad({
          space: proj?.space_id,
          project: this.projectVal,
          title,
          kind: this.kindVal,
          body,
          tags,
          note_refs: noteRefs,
          pin: this.pinVal
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian2.Notice(`Scratchpad save failed: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

class CreateReminderModal extends import_obsidian2.Modal {
  client;
  projects;
  spaces;
  onSaved;
  messageVal = "";
  triggerType = "at";
  fireAtVal = "+30m";
  notePathVal;
  projectVal = "";
  taskIdVal = "";
  leadMinsVal = "15";
  recurrenceVal = "none";
  constructor(app, client, spaces, projects, defaultNotePath, onSaved) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.notePathVal = defaultNotePath ?? "";
    this.onSaved = onSaved;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Reminder");
    new import_obsidian2.Setting(contentEl).setName("Message").addText((t) => t.setPlaceholder("Review deploy checklist").onChange((v) => {
      this.messageVal = v;
    }));
    const triggerContainer = contentEl.createDiv();
    const renderTriggerFields = () => {
      triggerContainer.empty();
      if (this.triggerType === "at") {
        new import_obsidian2.Setting(triggerContainer).setName("When").setDesc("Relative offset (+15m, +2h) or RFC 3339 timestamp").addText((t) => t.setValue(this.fireAtVal).onChange((v) => {
          this.fireAtVal = v;
        }));
      } else if (this.triggerType === "on_note_read") {
        new import_obsidian2.Setting(triggerContainer).setName("Note path").addText((t) => t.setPlaceholder("Notes/Deploy.md").setValue(this.notePathVal).onChange((v) => {
          this.notePathVal = v;
        }));
      } else if (this.triggerType === "on_project_open") {
        const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
        new import_obsidian2.Setting(triggerContainer).setName("Project").addDropdown((dd) => {
          dd.addOption("", "(Select project)");
          for (const p of this.projects.filter((x) => !x.archived)) {
            dd.addOption(p.id, labels.get(p.id) ?? p.name);
          }
          dd.setValue(this.projectVal);
          dd.onChange((v) => {
            this.projectVal = v;
          });
        });
      } else if (this.triggerType === "on_task_due") {
        new import_obsidian2.Setting(triggerContainer).setName("Task ID").addText((t) => t.setPlaceholder("task_...").setValue(this.taskIdVal).onChange((v) => {
          this.taskIdVal = v;
        }));
        new import_obsidian2.Setting(triggerContainer).setName("Lead minutes before due").addText((t) => t.setValue(this.leadMinsVal).onChange((v) => {
          this.leadMinsVal = v;
        }));
      }
    };
    new import_obsidian2.Setting(contentEl).setName("Trigger").addDropdown((dd) => dd.addOptions({
      at: "At time",
      on_note_read: "When note is read",
      on_project_open: "When project brief is opened",
      on_task_due: "Before task is due"
    }).setValue(this.triggerType).onChange((v) => {
      this.triggerType = v;
      renderTriggerFields();
    }));
    renderTriggerFields();
    new import_obsidian2.Setting(contentEl).setName("Recurrence").addDropdown((dd) => dd.addOptions({
      none: "One-time",
      daily: "Daily",
      weekly: "Weekly"
    }).setValue(this.recurrenceVal).onChange((v) => {
      this.recurrenceVal = v;
    }));
    new import_obsidian2.Setting(contentEl).addButton((btn) => btn.setButtonText("Create Reminder").setCta().onClick(async () => {
      const message = this.messageVal.trim();
      if (!message) {
        new import_obsidian2.Notice("Reminder message is required.");
        return;
      }
      btn.setDisabled(true);
      try {
        const leadParsed = Number.parseInt(this.leadMinsVal, 10);
        await this.client.createReminder({
          message,
          trigger_type: this.triggerType,
          fire_at: this.triggerType === "at" ? this.fireAtVal.trim() : undefined,
          note_path: this.triggerType === "on_note_read" ? this.notePathVal.trim() : undefined,
          project: this.triggerType === "on_project_open" ? this.projectVal : undefined,
          task_id: this.triggerType === "on_task_due" ? this.taskIdVal.trim() : undefined,
          lead_mins: this.triggerType === "on_task_due" && Number.isFinite(leadParsed) ? leadParsed : undefined,
          recurrence: this.recurrenceVal
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new import_obsidian2.Notice(`Failed to create reminder: ${err instanceof Error ? err.message : String(err)}`);
        btn.setDisabled(false);
      }
    }));
  }
  onClose() {
    this.contentEl.empty();
  }
}

// src/mirror.ts
var MAX_MIRROR_FILES = 1e4;
var MAX_MIRROR_FILE_BYTES = 25 * 1024 * 1024;
function hasOwn(obj, key) {
  return Object.prototype.hasOwnProperty.call(obj, key);
}
var SHA256_K = new Uint32Array([
  1116352408,
  1899447441,
  3049323471,
  3921009573,
  961987163,
  1508970993,
  2453635748,
  2870763221,
  3624381080,
  310598401,
  607225278,
  1426881987,
  1925078388,
  2162078206,
  2614888103,
  3248222580,
  3835390401,
  4022224774,
  264347078,
  604807628,
  770255983,
  1249150122,
  1555081692,
  1996064986,
  2554220882,
  2821834349,
  2952996808,
  3210313671,
  3336571891,
  3584528711,
  113926993,
  338241895,
  666307205,
  773529912,
  1294757372,
  1396182291,
  1695183700,
  1986661051,
  2177026350,
  2456956037,
  2730485921,
  2820302411,
  3259730800,
  3345764771,
  3516065817,
  3600352804,
  4094571909,
  275423344,
  430227734,
  506948616,
  659060556,
  883997877,
  958139571,
  1322822218,
  1537002063,
  1747873779,
  1955562222,
  2024104815,
  2227730452,
  2361852424,
  2428436474,
  2756734187,
  3204031479,
  3329325298
]);
function rotr(x, n) {
  return x >>> n | x << 32 - n;
}
function processSha256Blocks(view, byteLength, state, w) {
  let h0 = state[0];
  let h1 = state[1];
  let h2 = state[2];
  let h3 = state[3];
  let h4 = state[4];
  let h5 = state[5];
  let h6 = state[6];
  let h7 = state[7];
  for (let offset = 0;offset < byteLength; offset += 64) {
    for (let i = 0;i < 16; i++) {
      w[i] = view.getInt32(offset + i * 4, false);
    }
    for (let i = 16;i < 64; i++) {
      const w15 = w[i - 15];
      const w2 = w[i - 2];
      const s0 = rotr(w15, 7) ^ rotr(w15, 18) ^ w15 >>> 3;
      const s1 = rotr(w2, 17) ^ rotr(w2, 19) ^ w2 >>> 10;
      w[i] = w[i - 16] + s0 + w[i - 7] + s1 | 0;
    }
    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;
    for (let i = 0;i < 64; i++) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = e & f ^ ~e & g;
      const temp1 = h + S1 + ch + SHA256_K[i] + w[i] | 0;
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = a & b ^ a & c ^ b & c;
      const temp2 = S0 + maj | 0;
      h = g;
      g = f;
      f = e;
      e = d + temp1 | 0;
      d = c;
      c = b;
      b = a;
      a = temp1 + temp2 | 0;
    }
    h0 = h0 + a | 0;
    h1 = h1 + b | 0;
    h2 = h2 + c | 0;
    h3 = h3 + d | 0;
    h4 = h4 + e | 0;
    h5 = h5 + f | 0;
    h6 = h6 + g | 0;
    h7 = h7 + h | 0;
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
function sha256Hex(bytes) {
  const len = bytes.length;
  const fullBlockEnd = len & ~63;
  const rem = len - fullBlockEnd;
  const tailLen = rem + 9 <= 64 ? 64 : 128;
  const tail = new Uint8Array(tailLen);
  if (rem > 0) {
    tail.set(bytes.subarray(fullBlockEnd));
  }
  tail[rem] = 128;
  const tailView = new DataView(tail.buffer);
  const bitLen = len * 8;
  tailView.setUint32(tailLen - 8, Math.floor(bitLen / 4294967296), false);
  tailView.setUint32(tailLen - 4, bitLen >>> 0, false);
  const state = new Int32Array([
    1779033703,
    3144134277,
    1013904242,
    2773480762,
    1359893119,
    2600822924,
    528734635,
    1541459225
  ]);
  const w = new Int32Array(64);
  if (fullBlockEnd > 0) {
    const srcView = new DataView(bytes.buffer, bytes.byteOffset, fullBlockEnd);
    processSha256Blocks(srcView, fullBlockEnd, state, w);
  }
  processSha256Blocks(tailView, tailLen, state, w);
  let hex = "";
  for (let i = 0;i < 8; i++) {
    hex += (state[i] >>> 0).toString(16).padStart(8, "0");
  }
  return hex;
}
var TEXT_EXTENSIONS = [".md", ".canvas", ".base", ".excalidraw"];
var MEDIA_EXTENSIONS = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".pdf"];
var CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;
var WINDOWS_RESERVED_SEGMENT_RE = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?$/i;
function isMirrorableRemotePath(relPath, includeMedia) {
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
    const segments2 = relPath.split("/");
    if (segments2.some((seg) => seg === "..")) {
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
function buildConflictCopyPath(relPath, nowMs, suffixIndex = 0) {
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
function createObsidianMirrorFs(adapter, manifestPath) {
  const rawAdapter = adapter;
  const ensureDirHierarchy = async (relDir) => {
    const parts = relDir.split("/").filter((p) => p.length > 0);
    let current = "";
    for (const part of parts) {
      current = current ? `${current}/${part}` : part;
      try {
        if (!await rawAdapter.exists(current)) {
          await rawAdapter.mkdir(current);
        }
      } catch {}
    }
  };
  return {
    exists(relPath) {
      return rawAdapter.exists(relPath);
    },
    async readBinary(relPath) {
      return new Uint8Array(await rawAdapter.readBinary(relPath));
    },
    async writeBinary(relPath, data) {
      const copy = data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
      await rawAdapter.writeBinary(relPath, copy);
    },
    async mkdir(relDir) {
      try {
        await rawAdapter.mkdir(relDir);
      } catch {}
    },
    async remove(relPath) {
      await rawAdapter.remove(relPath);
    },
    async readManifest() {
      if (!await rawAdapter.exists(manifestPath)) {
        return null;
      }
      try {
        const raw = await rawAdapter.read(manifestPath);
        const parsed = JSON.parse(raw);
        if (!parsed || typeof parsed !== "object" || parsed.version !== 1 || !parsed.files || typeof parsed.files !== "object") {
          return null;
        }
        return parsed;
      } catch {
        return null;
      }
    },
    async writeManifest(manifest) {
      const lastSlash = manifestPath.lastIndexOf("/");
      if (lastSlash > 0) {
        await ensureDirHierarchy(manifestPath.slice(0, lastSlash));
      }
      await rawAdapter.write(manifestPath, JSON.stringify(manifest));
    }
  };
}
var MAX_TREE_DEPTH = 6;
var TREE_PAGE_LIMIT = 500;
var MAX_WALKED_DIRS = 2000;
function hasHiddenSegment(relPath) {
  return relPath.split("/").some((seg) => seg.length === 0 || seg.startsWith("."));
}
async function fetchFullRemoteTree(client, includeMedia) {
  const files = new Map;
  const queue = [""];
  const visitedDirs = new Set([""]);
  while (queue.length > 0 && visitedDirs.size <= MAX_WALKED_DIRS) {
    const folder = queue.shift();
    let cursor = undefined;
    while (true) {
      const res = await client.vaultTree({
        folder: folder || undefined,
        depth: MAX_TREE_DEPTH,
        limit: TREE_PAGE_LIMIT,
        cursor
      });
      for (const entry of res.tree ?? []) {
        if (entry.is_dir) {
          if (entry.depth === MAX_TREE_DEPTH && !hasHiddenSegment(entry.rel_path) && !visitedDirs.has(entry.rel_path) && visitedDirs.size < MAX_WALKED_DIRS) {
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
async function ensureParentDirs(fs, relPath, createdDirs, inFlightDirs) {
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
      pending = fs.mkdir(target).then(() => {
        createdDirs.add(target);
      }).finally(() => {
        inFlightDirs.delete(target);
      });
      inFlightDirs.set(target, pending);
    }
    await pending;
  }
}
async function runBoundedPool(items, concurrency, worker) {
  if (items.length === 0) {
    return;
  }
  let nextIdx = 0;
  const workerCount = Math.min(Math.max(1, concurrency), items.length);
  await Promise.all(Array.from({ length: workerCount }, async () => {
    while (true) {
      const idx = nextIdx++;
      if (idx >= items.length) {
        break;
      }
      await worker(items[idx]);
    }
  }));
}
async function pullVaultMirror(client, fs, options) {
  const startMs = Date.now();
  const nowMs = options.nowMs ?? Date.now();
  const sanitizedRemoteUrl = sanitizeRemoteUrl(options.remoteUrl) || options.remoteUrl.trim();
  const manifest = await fs.readManifest();
  const stats = await client.vaultStats();
  const remoteVaultHash = stats.vault_hash ?? stats.stats?.vault_hash ?? "";
  const vaultName = stats.vault_name ?? stats.stats?.vault_name ?? "";
  const imageCount = stats.stats?.image_count ?? 0;
  const sameRemote = Boolean(manifest && (manifest.remoteUrl === sanitizedRemoteUrl || sanitizeRemoteUrl(manifest.remoteUrl) === sanitizedRemoteUrl));
  if (!options.forceFull && manifest && sameRemote && manifest.lastVaultHash === remoteVaultHash && manifest.lastImageCount === imageCount && manifest.lastIncludeMedia === options.includeMedia) {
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
      durationMs: Date.now() - startMs
    };
  }
  const nextFiles = sameRemote && manifest ? { ...manifest.files } : {};
  let mode = "tree";
  const toPull = [];
  let toDelete = [];
  let unchanged = 0;
  let newFileMerkleHash = "";
  let usedDelta = false;
  if (!options.forceFull && sameRemote && manifest && manifest.lastFileMerkleHash && manifest.lastImageCount === imageCount && manifest.lastIncludeMedia === options.includeMedia) {
    try {
      const changesRes = await client.vaultChanges(manifest.lastFileMerkleHash);
      const changes = changesRes.changes;
      if (changes && changes.added_files.length + changes.modified_files.length + changes.deleted_files.length > 0) {
        usedDelta = true;
        mode = "delta";
        newFileMerkleHash = changes.current_hash;
        const pullPaths = new Set;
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
        const deletePaths = new Set;
        for (const p of changes.deleted_files) {
          if (isMirrorableRemotePath(p, options.includeMedia) && !pullPaths.has(p)) {
            deletePaths.add(p);
          }
        }
        toDelete = Array.from(deletePaths);
        unchanged = changes.unchanged_files;
      }
    } catch {}
  }
  if (!usedDelta) {
    mode = "tree";
    const [remoteTree, changesRes] = await Promise.all([
      fetchFullRemoteTree(client, options.includeMedia),
      client.vaultChanges().catch(() => null)
    ]);
    newFileMerkleHash = changesRes?.changes?.current_hash ?? "";
    const maybeUnchanged = [];
    for (const [relPath, entry] of remoteTree.entries()) {
      const prev = hasOwn(nextFiles, relPath) ? nextFiles[relPath] : undefined;
      if (!options.forceFull && prev && prev.remoteMtimeMs >= 0 && prev.remoteSize === entry.size && prev.remoteMtimeMs === entry.mtime_ms) {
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
  const concurrency = Math.max(1, Math.min(options.concurrency ?? 6, 16));
  const createdDirs = new Set;
  const inFlightDirs = new Map;
  const conflicts = [];
  const errors = [];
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
            reason: "preserved-local-edit"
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
        syncedAtMs: nowMs
      };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      errors.push({ path: item.relPath, message });
    } finally {
      done += 1;
      options.onProgress?.(done, total);
    }
  });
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
              reason: "kept-local-edit-of-deleted-file"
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
  const canAdvanceHashes = errors.length === 0;
  const updatedManifest = {
    version: 1,
    remoteUrl: sanitizedRemoteUrl,
    vaultName,
    lastVaultHash: canAdvanceHashes ? remoteVaultHash : sameRemote && manifest ? manifest.lastVaultHash : "",
    lastFileMerkleHash: canAdvanceHashes ? newFileMerkleHash : sameRemote && manifest ? manifest.lastFileMerkleHash : "",
    lastImageCount: canAdvanceHashes ? imageCount : sameRemote && manifest ? manifest.lastImageCount : 0,
    lastIncludeMedia: canAdvanceHashes ? options.includeMedia : sameRemote && manifest ? manifest.lastIncludeMedia : options.includeMedia,
    lastSyncedAtMs: nowMs,
    files: nextFiles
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
    durationMs: Date.now() - startMs
  };
}

// src/crypto.ts
var HEX_RE = /^[0-9a-fA-F]*$/;
function bytesToHex(bytes) {
  let out = "";
  for (let i = 0;i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}
function hexToBytes(hex) {
  if (typeof hex !== "string" || hex.length % 2 !== 0 || !HEX_RE.test(hex)) {
    throw new Error("Invalid hexadecimal string");
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0;i < out.length; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}
var MASK64 = 0xffffffffffffffffn;
var SHA512_IV = [
  0x6a09e667f3bcc908n,
  0xbb67ae8584caa73bn,
  0x3c6ef372fe94f82bn,
  0xa54ff53a5f1d36f1n,
  0x510e527fade682d1n,
  0x9b05688c2b3e6c1fn,
  0x1f83d9abfb41bd6bn,
  0x5be0cd19137e2179n
];
var SHA512_K = [
  0x428a2f98d728ae22n,
  0x7137449123ef65cdn,
  0xb5c0fbcfec4d3b2fn,
  0xe9b5dba58189dbbcn,
  0x3956c25bf348b538n,
  0x59f111f1b605d019n,
  0x923f82a4af194f9bn,
  0xab1c5ed5da6d8118n,
  0xd807aa98a3030242n,
  0x12835b0145706fben,
  0x243185be4ee4b28cn,
  0x550c7dc3d5ffb4e2n,
  0x72be5d74f27b896fn,
  0x80deb1fe3b1696b1n,
  0x9bdc06a725c71235n,
  0xc19bf174cf692694n,
  0xe49b69c19ef14ad2n,
  0xefbe4786384f25e3n,
  0x0fc19dc68b8cd5b5n,
  0x240ca1cc77ac9c65n,
  0x2de92c6f592b0275n,
  0x4a7484aa6ea6e483n,
  0x5cb0a9dcbd41fbd4n,
  0x76f988da831153b5n,
  0x983e5152ee66dfabn,
  0xa831c66d2db43210n,
  0xb00327c898fb213fn,
  0xbf597fc7beef0ee4n,
  0xc6e00bf33da88fc2n,
  0xd5a79147930aa725n,
  0x06ca6351e003826fn,
  0x142929670a0e6e70n,
  0x27b70a8546d22ffcn,
  0x2e1b21385c26c926n,
  0x4d2c6dfc5ac42aedn,
  0x53380d139d95b3dfn,
  0x650a73548baf63den,
  0x766a0abb3c77b2a8n,
  0x81c2c92e47edaee6n,
  0x92722c851482353bn,
  0xa2bfe8a14cf10364n,
  0xa81a664bbc423001n,
  0xc24b8b70d0f89791n,
  0xc76c51a30654be30n,
  0xd192e819d6ef5218n,
  0xd69906245565a910n,
  0xf40e35855771202an,
  0x106aa07032bbd1b8n,
  0x19a4c116b8d2d0c8n,
  0x1e376c085141ab53n,
  0x2748774cdf8eeb99n,
  0x34b0bcb5e19b48a8n,
  0x391c0cb3c5c95a63n,
  0x4ed8aa4ae3418acbn,
  0x5b9cca4f7763e373n,
  0x682e6ff3d6b2b8a3n,
  0x748f82ee5defb2fcn,
  0x78a5636f43172f60n,
  0x84c87814a1f0ab72n,
  0x8cc702081a6439ecn,
  0x90befffa23631e28n,
  0xa4506cebde82bde9n,
  0xbef9a3f7b2c67915n,
  0xc67178f2e372532bn,
  0xca273eceea26619cn,
  0xd186b8c721c0c207n,
  0xeada7dd6cde0eb1en,
  0xf57d4f7fee6ed178n,
  0x06f067aa72176fban,
  0x0a637dc5a2c898a6n,
  0x113f9804bef90daen,
  0x1b710b35131c471bn,
  0x28db77f523047d84n,
  0x32caab7b40c72493n,
  0x3c9ebe0a15c9bebcn,
  0x431d67c49c100d4cn,
  0x4cc5d4becb3e42b6n,
  0x597f299cfc657e2an,
  0x5fcb6fab3ad6faecn,
  0x6c44198c4a475817n
];
function rotr64(x, n) {
  return (x >> n | x << 64n - n) & MASK64;
}
function sha512(bytes) {
  const len = bytes.length;
  const totalLen = Math.ceil((len + 17) / 128) * 128;
  const padded = new Uint8Array(totalLen);
  padded.set(bytes);
  padded[len] = 128;
  const bitLen = BigInt(len) * 8n;
  const hiLen = bitLen >> 64n & MASK64;
  const loLen = bitLen & MASK64;
  const view = new DataView(padded.buffer);
  view.setBigUint64(totalLen - 16, hiLen, false);
  view.setBigUint64(totalLen - 8, loLen, false);
  let h0 = SHA512_IV[0];
  let h1 = SHA512_IV[1];
  let h2 = SHA512_IV[2];
  let h3 = SHA512_IV[3];
  let h4 = SHA512_IV[4];
  let h5 = SHA512_IV[5];
  let h6 = SHA512_IV[6];
  let h7 = SHA512_IV[7];
  const w = new Array(80);
  for (let offset = 0;offset < totalLen; offset += 128) {
    for (let i = 0;i < 16; i++) {
      w[i] = view.getBigUint64(offset + i * 8, false);
    }
    for (let i = 16;i < 80; i++) {
      const w15 = w[i - 15];
      const w2 = w[i - 2];
      const s0 = rotr64(w15, 1n) ^ rotr64(w15, 8n) ^ w15 >> 7n;
      const s1 = rotr64(w2, 19n) ^ rotr64(w2, 61n) ^ w2 >> 6n;
      w[i] = w[i - 16] + s0 + w[i - 7] + s1 & MASK64;
    }
    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;
    for (let i = 0;i < 80; i++) {
      const S1 = rotr64(e, 14n) ^ rotr64(e, 18n) ^ rotr64(e, 41n);
      const ch = e & f ^ (e ^ MASK64) & g;
      const temp1 = h + S1 + ch + SHA512_K[i] + w[i] & MASK64;
      const S0 = rotr64(a, 28n) ^ rotr64(a, 34n) ^ rotr64(a, 39n);
      const maj = a & b ^ a & c ^ b & c;
      const temp2 = S0 + maj & MASK64;
      h = g;
      g = f;
      f = e;
      e = d + temp1 & MASK64;
      d = c;
      c = b;
      b = a;
      a = temp1 + temp2 & MASK64;
    }
    h0 = h0 + a & MASK64;
    h1 = h1 + b & MASK64;
    h2 = h2 + c & MASK64;
    h3 = h3 + d & MASK64;
    h4 = h4 + e & MASK64;
    h5 = h5 + f & MASK64;
    h6 = h6 + g & MASK64;
    h7 = h7 + h & MASK64;
  }
  const out = new Uint8Array(64);
  const outView = new DataView(out.buffer);
  outView.setBigUint64(0, h0, false);
  outView.setBigUint64(8, h1, false);
  outView.setBigUint64(16, h2, false);
  outView.setBigUint64(24, h3, false);
  outView.setBigUint64(32, h4, false);
  outView.setBigUint64(40, h5, false);
  outView.setBigUint64(48, h6, false);
  outView.setBigUint64(56, h7, false);
  return out;
}
var P = (1n << 255n) - 19n;
var L = (1n << 252n) + 27742317777372353535851937790883648493n;
function modP(a) {
  const r = a % P;
  return r >= 0n ? r : r + P;
}
function modPow(base, exp, modulus) {
  let result = 1n;
  let b = (base % modulus + modulus) % modulus;
  let e = exp;
  while (e > 0n) {
    if ((e & 1n) === 1n) {
      result = result * b % modulus;
    }
    b = b * b % modulus;
    e >>= 1n;
  }
  return result;
}
var D = modP(-121665n * modPow(121666n, P - 2n, P));
var SQRT_M1 = modPow(2n, (P - 1n) / 4n, P);
var IDENTITY_POINT = { X: 0n, Y: 1n, Z: 1n, T: 0n };
var BASE_X = 15112221349535400772501151409588531511454012693041857206046113283949847762202n;
var BASE_Y = 46316835694926478169428394003475163141307993866256225615783033603165251855960n;
var BASE_POINT = {
  X: BASE_X,
  Y: BASE_Y,
  Z: 1n,
  T: BASE_X * BASE_Y % P
};
function pointAdd(p1, p2) {
  const a = modP(p1.Y - p1.X) * modP(p2.Y - p2.X) % P;
  const b = modP(p1.Y + p1.X) * modP(p2.Y + p2.X) % P;
  const c = p1.T * 2n % P * (D * p2.T % P) % P;
  const d = p1.Z * 2n * p2.Z % P;
  const e = modP(b - a);
  const f = modP(d - c);
  const g = modP(d + c);
  const h = modP(b + a);
  return {
    X: e * f % P,
    Y: g * h % P,
    Z: f * g % P,
    T: e * h % P
  };
}
function pointDouble(p) {
  return pointAdd(p, p);
}
function mul8(p) {
  return pointDouble(pointDouble(pointDouble(p)));
}
function scalarMul(scalar, point) {
  let acc = IDENTITY_POINT;
  let cur = point;
  let s = scalar;
  while (s > 0n) {
    if ((s & 1n) === 1n) {
      acc = pointAdd(acc, cur);
    }
    s >>= 1n;
    if (s > 0n) {
      cur = pointDouble(cur);
    }
  }
  return acc;
}
function pointsEqual(p1, p2) {
  if (p1.Z === 0n || p2.Z === 0n)
    return false;
  const xEq = modP(p1.X * p2.Z - p2.X * p1.Z) === 0n;
  const yEq = modP(p1.Y * p2.Z - p2.Y * p1.Z) === 0n;
  return xEq && yEq;
}
function decompressPoint(enc) {
  if (enc.length !== 32)
    return null;
  const signBit = enc[31] >> 7 & 1;
  let y = 0n;
  for (let i = 31;i >= 0; i--) {
    const byte = i === 31 ? enc[i] & 127 : enc[i];
    y = y << 8n | BigInt(byte);
  }
  if (y >= P)
    return null;
  const y2 = y * y % P;
  const u = modP(y2 - 1n);
  const v = modP(D * y2 + 1n);
  const v3 = v * v % P * v % P;
  const v7 = v3 * v3 % P * v % P;
  const uv7 = u * v7 % P;
  let x = u * v3 % P * modPow(uv7, (P - 5n) / 8n, P) % P;
  const vx2 = v * (x * x % P) % P;
  if (vx2 !== u) {
    if (vx2 === modP(-u)) {
      x = x * SQRT_M1 % P;
    } else {
      return null;
    }
  }
  if (x === 0n && signBit === 1) {
    return null;
  }
  if ((x & 1n) !== BigInt(signBit)) {
    x = P - x;
  }
  return { X: x, Y: y, Z: 1n, T: x * y % P };
}
function leBytesToBigInt(bytes) {
  let res = 0n;
  for (let i = bytes.length - 1;i >= 0; i--) {
    res = res << 8n | BigInt(bytes[i]);
  }
  return res;
}
var PUBKEY_POINT_CACHE_MAX = 16;
var pubkeyPointCache = new Map;
function verifyEd25519(publicKeyBytes, message, signatureBytes) {
  try {
    if (!(publicKeyBytes instanceof Uint8Array) || !(message instanceof Uint8Array) || !(signatureBytes instanceof Uint8Array)) {
      return false;
    }
    if (publicKeyBytes.length !== 32 || signatureBytes.length !== 64) {
      return false;
    }
    const rBytes = signatureBytes.subarray(0, 32);
    const sBytes = signatureBytes.subarray(32, 64);
    const S = leBytesToBigInt(sBytes);
    if (S >= L) {
      return false;
    }
    const pubkeyHex = bytesToHex(publicKeyBytes);
    let A = pubkeyPointCache.get(pubkeyHex);
    if (A) {
      pubkeyPointCache.delete(pubkeyHex);
      pubkeyPointCache.set(pubkeyHex, A);
    } else {
      const decompressed = decompressPoint(publicKeyBytes);
      if (!decompressed)
        return false;
      A = decompressed;
      if (pubkeyPointCache.size >= PUBKEY_POINT_CACHE_MAX) {
        const oldestKey = pubkeyPointCache.keys().next().value;
        if (oldestKey !== undefined) {
          pubkeyPointCache.delete(oldestKey);
        }
      }
      pubkeyPointCache.set(pubkeyHex, A);
    }
    const R = decompressPoint(rBytes);
    if (!R)
      return false;
    const kInput = new Uint8Array(64 + message.length);
    kInput.set(rBytes, 0);
    kInput.set(publicKeyBytes, 32);
    kInput.set(message, 64);
    const k = leBytesToBigInt(sha512(kInput)) % L;
    const lhs = mul8(scalarMul(S, BASE_POINT));
    const rhs = mul8(pointAdd(R, scalarMul(k, A)));
    return pointsEqual(lhs, rhs);
  } catch {
    return false;
  }
}
function generateClientNonceHex() {
  const bytes = new Uint8Array(32);
  globalThis.crypto.getRandomValues(bytes);
  return bytesToHex(bytes);
}
function computeKeyId(pubKeyHex) {
  return sha256Hex(hexToBytes(pubKeyHex)).slice(0, 16);
}
function extractHostWithoutPort(rawUrl) {
  const trimmed = rawUrl.trim();
  if (!trimmed)
    return "";
  try {
    const parsed = new URL(trimmed);
    let host = parsed.hostname.toLowerCase();
    if (host.includes(":") && !host.startsWith("[")) {
      host = `[${host}]`;
    }
    return host;
  } catch {
    if (trimmed.startsWith("[")) {
      const close = trimmed.indexOf("]");
      if (close > 0) {
        return `[${trimmed.slice(1, close).toLowerCase()}]`;
      }
    }
    const colonCount = (trimmed.match(/:/g) ?? []).length;
    if (colonCount === 1) {
      const idx = trimmed.indexOf(":");
      return trimmed.slice(0, idx).toLowerCase();
    }
    return trimmed.toLowerCase();
  }
}
var PROOF_TEXT_ENCODER = new TextEncoder;
function buildServerProofMessage(method, path, host, clientNonce, timestampSecs, bodyBytes) {
  const methodUpper = method.trim().toUpperCase();
  const hostNorm = extractHostWithoutPort(host);
  const nonceNorm = clientNonce.trim().toLowerCase();
  const bodySha256Hex = bodyBytes !== null ? sha256Hex(bodyBytes) : "";
  const canonical = `obsidian-mcp-hub-proof-v1
${methodUpper}
${path}
${hostNorm}
${nonceNorm}
${timestampSecs.trim()}
${bodySha256Hex}`;
  return PROOF_TEXT_ENCODER.encode(canonical);
}

// src/protocol.ts
var SUBSCRIBED_URIS = [
  "obsidian://reminders/due",
  "obsidian://stats",
  "ui://obsidian-mcp/board",
  "ui://obsidian-mcp/dashboard"
];
function stripUndefined(obj) {
  const clean = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined) {
      clean[k] = v;
    }
  }
  return clean;
}
function extractToolResult(name, res) {
  if (res && res.isError === true) {
    const content = Array.isArray(res.content) ? res.content : [];
    const firstText = content.find((c) => Boolean(c) && typeof c === "object" && typeof c.text === "string");
    throw new Error(firstText?.text || `Tool '${name}' failed`);
  }
  if (res && res.structuredContent !== undefined) {
    return res.structuredContent;
  }
  if (res && Array.isArray(res.content)) {
    const firstText = res.content.find((c) => Boolean(c) && typeof c === "object" && typeof c.text === "string");
    if (firstText) {
      try {
        return JSON.parse(firstText.text);
      } catch {
        return firstText.text;
      }
    }
  }
  return res;
}

class BaseMcpClient {
  state = "disconnected";
  lastError = null;
  intentionalStop = false;
  notificationHandlers = new Set;
  stateHandlers = new Set;
  getState() {
    return this.state;
  }
  getLastError() {
    return this.lastError;
  }
  isIntentionalStop() {
    return this.intentionalStop;
  }
  getVerifiedServerKeyId() {
    return null;
  }
  getVerifiedServerPubkey() {
    return null;
  }
  isServerIdentityPinned() {
    return false;
  }
  onNotification(handler) {
    this.notificationHandlers.add(handler);
    return () => this.notificationHandlers.delete(handler);
  }
  onStateChange(handler) {
    this.stateHandlers.add(handler);
    return () => this.stateHandlers.delete(handler);
  }
  setState(next, err = null) {
    if (this.state === next && this.lastError === err) {
      return;
    }
    this.state = next;
    this.lastError = err;
    for (const h of this.stateHandlers) {
      try {
        h(next, err);
      } catch {}
    }
  }
  emitNotification(ev) {
    for (const h of this.notificationHandlers) {
      try {
        h(ev);
      } catch {}
    }
  }
  vaultStats() {
    return this.callTool("vault_overview", { mode: "stats" });
  }
  vaultTree(params) {
    return this.callTool("vault_overview", {
      mode: "tree",
      folder: params?.folder || undefined,
      depth: params?.depth,
      limit: params?.limit,
      cursor: params?.cursor || undefined
    });
  }
  vaultChanges(sinceHash) {
    return this.callTool("vault_overview", {
      mode: "changes",
      since_hash: sinceHash || undefined
    });
  }
  async readVaultFileResource(relPath) {
    const uri = "obsidian://note/" + relPath.split("/").map(encodeURIComponent).join("/");
    const res = await this.readResource(uri);
    const item = res?.contents?.[0];
    if (item && typeof item.blob === "string") {
      const decoded = atob(item.blob);
      const bytes = new Uint8Array(decoded.length);
      for (let i = 0;i < decoded.length; i++) {
        bytes[i] = decoded.charCodeAt(i);
      }
      return { bytes, isBinary: true, mimeType: item.mimeType };
    }
    if (item && typeof item.text === "string") {
      const bytes = new TextEncoder().encode(item.text);
      return { bytes, isBinary: false, mimeType: item.mimeType };
    }
    throw new Error(`Resource '${uri}' returned no text or blob content`);
  }
  searchVault(params) {
    return this.callTool("search_vault", {
      query: params.query,
      mode: params.mode ?? "hybrid",
      folder: params.folder || undefined,
      limit: params.limit ?? 30,
      include_snippets: true
    });
  }
  queryGraph(params) {
    return this.callTool("query_graph", params);
  }
  listSpaces(includeArchived = false) {
    return this.callTool("workspace_query", {
      action: "list_spaces",
      include_archived: includeArchived
    });
  }
  listProjects(params) {
    return this.callTool("workspace_query", {
      action: "list_projects",
      space: params?.space,
      parent: params?.parent,
      include_archived: params?.include_archived ?? false
    });
  }
  projectBrief(params) {
    return this.callTool("workspace_query", {
      action: "project_brief",
      project: params.project,
      space: params.space
    });
  }
  listScratchpads(params) {
    return this.callTool("workspace_query", {
      action: "list_scratchpads",
      space: params?.space,
      project: params?.project,
      kind: params?.kind,
      limit: params?.limit ?? 100
    });
  }
  readScratchpad(scratchpadId) {
    return this.callTool("workspace_query", {
      action: "read_scratchpad",
      scratchpad_id: scratchpadId
    });
  }
  storeStats() {
    return this.callTool("workspace_query", {
      action: "store_stats"
    });
  }
  listTasks(params) {
    return this.callTool("tasks_and_reminders", {
      action: "list_tasks",
      space: params?.space,
      project: params?.project,
      note_ref: params?.note_ref,
      status: params?.status,
      priority: params?.priority,
      tag: params?.tag,
      tags: params?.tags,
      tag_match: params?.tag_match,
      untagged: params?.untagged,
      include_deleted: params?.include_deleted,
      limit: params?.limit ?? 200
    });
  }
  listTaskTags(params) {
    return this.callTool("tasks_and_reminders", {
      action: "list_tags",
      space: params?.space,
      project: params?.project,
      note_ref: params?.note_ref,
      status: params?.status,
      priority: params?.priority,
      include_deleted: params?.include_deleted,
      limit: params?.limit
    });
  }
  listReminders(limit = 100) {
    return this.callTool("tasks_and_reminders", {
      action: "list_reminders",
      limit
    });
  }
  dueReminders(limit = 50) {
    return this.callTool("tasks_and_reminders", {
      action: "due_reminders",
      limit
    });
  }
  dailyBriefing() {
    return this.callTool("tasks_and_reminders", {
      action: "daily_briefing"
    });
  }
  createSpace(params) {
    return this.callTool("manage_workspace", {
      action: "create_space",
      name: params.name,
      description: params.description || undefined
    });
  }
  createProject(params) {
    return this.callTool("manage_workspace", {
      action: "create_project",
      space: params.space,
      name: params.name,
      parent_project: params.parent_project || undefined,
      description: params.description || undefined,
      include_subproject_tasks: params.include_subproject_tasks
    });
  }
  appendScratchpad(params) {
    return this.callTool("manage_workspace", {
      action: "append_scratchpad",
      space: params.space || undefined,
      project: params.project,
      title: params.title,
      kind: params.kind ?? "design_note",
      body: params.body,
      tags: params.tags,
      note_refs: params.note_refs,
      pin: params.pin ?? false
    });
  }
  pinScratchpad(scratchpadId, pin) {
    return this.callTool("manage_workspace", {
      action: "pin_scratchpad",
      scratchpad_id: scratchpadId,
      pin
    });
  }
  promoteScratchpad(scratchpadId, destNotePath, section) {
    return this.callTool("manage_workspace", {
      action: "promote_scratchpad",
      scratchpad_id: scratchpadId,
      dest_note_path: destNotePath,
      section: section || undefined
    });
  }
  syncProjections() {
    return this.callTool("manage_workspace", {
      action: "sync_projections"
    });
  }
  createTask(params) {
    return this.callTool("manage_tasks", {
      action: "create_task",
      title: params.title,
      description: params.description || undefined,
      status: params.status ?? "todo",
      priority: params.priority ?? "medium",
      space: params.space || undefined,
      project: params.project || undefined,
      note_ref: params.note_ref || undefined,
      due_at: params.due_at || undefined,
      tags: params.tags && params.tags.length > 0 ? params.tags : undefined
    });
  }
  updateTask(params) {
    return this.callTool("manage_tasks", {
      action: "update_task",
      task_id: params.task_id,
      title: params.title,
      description: params.description,
      priority: params.priority,
      space: params.space,
      project: params.project,
      note_ref: params.note_ref,
      due_at: params.due_at,
      tags: params.tags,
      add_tags: params.add_tags,
      remove_tags: params.remove_tags
    });
  }
  addTaskTags(params) {
    return this.callTool("manage_tasks", {
      action: "add_tags",
      task_id: params.task_id,
      task_ids: params.task_ids,
      tags: params.tags
    });
  }
  removeTaskTags(params) {
    return this.callTool("manage_tasks", {
      action: "remove_tags",
      task_id: params.task_id,
      task_ids: params.task_ids,
      tags: params.tags
    });
  }
  renameTaskTag(params) {
    return this.callTool("manage_tasks", {
      action: "rename_tag",
      from_tag: params.from_tag,
      to_tag: params.to_tag,
      space: params.space,
      project: params.project
    });
  }
  transitionTask(taskId, status, transitionNote) {
    return this.callTool("manage_tasks", {
      action: "transition_task",
      task_id: taskId,
      status,
      transition_note: transitionNote || undefined
    });
  }
  logTime(taskId, secs) {
    return this.callTool("manage_tasks", {
      action: "log_time",
      task_id: taskId,
      secs
    });
  }
  deleteTask(taskId) {
    return this.callTool("manage_tasks", {
      action: "delete_task",
      task_id: taskId
    });
  }
  createReminder(params) {
    return this.callTool("manage_reminders", {
      action: "create_reminder",
      message: params.message,
      trigger_type: params.trigger_type,
      fire_at: params.fire_at || undefined,
      note_path: params.note_path || undefined,
      project: params.project || undefined,
      task_id: params.task_id || undefined,
      lead_mins: params.lead_mins,
      recurrence: params.recurrence ?? "none",
      every_hours: params.every_hours
    });
  }
  snoozeReminder(reminderId, snoozeMins) {
    return this.callTool("manage_reminders", {
      action: "snooze_reminder",
      reminder_id: reminderId,
      snooze_mins: snoozeMins
    });
  }
  dismissReminder(reminderId) {
    return this.callTool("manage_reminders", {
      action: "dismiss_reminder",
      reminder_id: reminderId
    });
  }
  deleteReminder(reminderId) {
    return this.callTool("manage_reminders", {
      action: "delete_reminder",
      reminder_id: reminderId
    });
  }
  editNoteReplace(params) {
    return this.callTool("edit_note", {
      path: params.path,
      mode: "replace",
      old_string: params.old_string,
      new_string: params.new_string,
      replace_all: params.replace_all ?? false
    });
  }
}
var MAX_STDOUT_BUFFER_BYTES = 16 * 1024 * 1024;
var MAX_STDERR_CHARS = 8000;
function lazyNodeRequire(mod) {
  const g = globalThis;
  const reqFn = require;
  if (typeof reqFn !== "function") {
    throw new Error(`Local stdio mode requires Desktop Obsidian/Node ('${mod}' unavailable). Switch Connection Mode to 'remote'.`);
  }
  return reqFn(mod);
}
function isExecutableCandidate(candidate, fsMod) {
  if (!candidate.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(candidate)) {
    return true;
  }
  try {
    return fsMod.statSync(candidate).isFile();
  } catch {
    return false;
  }
}

class McpStdioClient extends BaseMcpClient {
  options;
  proc = null;
  startPromise = null;
  nextId = 1;
  stdoutBuf = "";
  stderrTail = "";
  pending = new Map;
  constructor(options) {
    super();
    this.options = {
      binaryPath: options.binaryPath,
      vaultPath: options.vaultPath,
      autoSyncProjections: options.autoSyncProjections ?? true,
      modelDir: options.modelDir ?? "",
      requestTimeoutMs: options.requestTimeoutMs ?? 30000
    };
  }
  getStderrTail() {
    return this.stderrTail;
  }
  async start() {
    if (this.state === "connected" && this.proc && !this.proc.killed) {
      return;
    }
    if (this.startPromise) {
      return this.startPromise;
    }
    this.startPromise = this.startInternal().finally(() => {
      this.startPromise = null;
    });
    return this.startPromise;
  }
  async startInternal() {
    await this.stop();
    this.intentionalStop = false;
    this.setState("connecting", null);
    const cp = lazyNodeRequire("child_process");
    const fsMod = lazyNodeRequire("fs");
    const osMod = lazyNodeRequire("os");
    const candidates = resolveBinaryCandidates(this.options.binaryPath, osMod.homedir(), osMod.platform());
    const executable = candidates.find((c) => isExecutableCandidate(c, fsMod)) ?? (this.options.binaryPath.trim() || "obsidian-mcp");
    const args = ["--vault", this.options.vaultPath];
    if (!this.options.autoSyncProjections) {
      args.push("--no-projections");
    }
    const modelDir = this.options.modelDir.trim();
    if (modelDir.length > 0) {
      args.push("--model-dir", modelDir);
    }
    const child = cp.spawn(executable, args, {
      stdio: ["pipe", "pipe", "pipe"],
      shell: false
    });
    this.proc = child;
    this.stdoutBuf = "";
    this.stderrTail = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      this.handleStdoutChunk(chunk);
    });
    child.stderr.on("data", (chunk) => {
      this.stderrTail = (this.stderrTail + chunk).slice(-MAX_STDERR_CHARS);
    });
    const spawnFailed = new Promise((_, reject) => {
      child.once("error", (err) => {
        const errMsg = err instanceof Error ? err.message : String(err);
        const msg = `Failed to launch '${executable}': ${errMsg}`;
        this.rejectAllPending(new Error(msg));
        if (this.proc === child) {
          this.proc = null;
          this.setState("error", msg);
        }
        reject(new Error(msg));
      });
      child.once("exit", (code, signal) => {
        const msg = `obsidian-mcp exited (code=${String(code ?? "null")}, signal=${String(signal ?? "null")})`;
        this.rejectAllPending(new Error(msg));
        if (this.proc === child) {
          this.proc = null;
          if (this.state !== "disconnected") {
            this.setState("disconnected", code === 0 ? null : msg);
          }
        }
        reject(new Error(msg));
      });
    });
    const initFlow = (async () => {
      await this.request("initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: {
          name: "obsidian-mcp-plugin",
          version: "0.2.0"
        }
      });
      this.sendNotification("notifications/initialized", {});
      this.setState("connected", null);
      await Promise.allSettled(SUBSCRIBED_URIS.map((uri) => this.request("resources/subscribe", { uri })));
    })();
    try {
      await Promise.race([initFlow, spawnFailed]);
    } catch (err) {
      await this.stop();
      const message = err instanceof Error ? err.message : String(err);
      this.setState("error", message);
      throw err;
    }
  }
  handleStdoutChunk(chunk) {
    this.stdoutBuf += chunk;
    if (this.stdoutBuf.length > MAX_STDOUT_BUFFER_BYTES) {
      this.stdoutBuf = "";
      this.rejectAllPending(new Error("MCP stdout buffer exceeded 16 MiB limit"));
      this.stop();
      this.setState("error", "MCP response exceeded 16 MiB buffer limit");
      return;
    }
    let start = 0;
    let nlIndex = this.stdoutBuf.indexOf(`
`);
    while (nlIndex !== -1) {
      const line = this.stdoutBuf.slice(start, nlIndex).trim();
      if (line.length > 0) {
        this.handleJsonLine(line);
      }
      start = nlIndex + 1;
      nlIndex = this.stdoutBuf.indexOf(`
`, start);
    }
    if (start > 0) {
      this.stdoutBuf = this.stdoutBuf.slice(start);
    }
  }
  handleJsonLine(line) {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (typeof msg.id === "number") {
      const pending = this.pending.get(msg.id);
      if (!pending)
        return;
      this.pending.delete(msg.id);
      clearTimeout(pending.timer);
      if (msg.error && typeof msg.error === "object") {
        const errObj = msg.error;
        const message = typeof errObj.message === "string" ? errObj.message : `MCP error calling ${pending.method}`;
        pending.reject(new Error(message));
      } else {
        pending.resolve(msg.result);
      }
      return;
    }
    if (typeof msg.method === "string") {
      const params = msg.params && typeof msg.params === "object" ? msg.params : {};
      this.emitNotification({ method: msg.method, params });
    }
  }
  rejectAllPending(err) {
    for (const [id, entry] of this.pending.entries()) {
      this.pending.delete(id);
      clearTimeout(entry.timer);
      entry.reject(err);
    }
  }
  sendNotification(method, params) {
    if (!this.proc || !this.proc.stdin.writable)
      return;
    const payload = JSON.stringify({ jsonrpc: "2.0", method, params });
    this.proc.stdin.write(`${payload}
`);
  }
  async request(method, params) {
    if (!this.proc || !this.proc.stdin.writable) {
      throw new Error("obsidian-mcp process is not running");
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: "2.0", id, method, params });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request '${method}' timed out after ${this.options.requestTimeoutMs}ms`));
      }, this.options.requestTimeoutMs);
      this.pending.set(id, {
        resolve,
        reject,
        timer,
        method
      });
      this.proc?.stdin.write(`${payload}
`, (writeErr) => {
        if (writeErr) {
          const entry = this.pending.get(id);
          if (entry) {
            this.pending.delete(id);
            clearTimeout(entry.timer);
            entry.reject(new Error(`Failed to write MCP request '${method}': ${writeErr.message}`));
          }
        }
      });
    });
  }
  async callTool(name, args = {}) {
    if (this.state !== "connected") {
      await this.start();
    }
    const res = await this.request("tools/call", {
      name,
      arguments: stripUndefined(args)
    });
    return extractToolResult(name, res);
  }
  async readResource(uri) {
    if (this.state !== "connected") {
      await this.start();
    }
    return this.request("resources/read", { uri });
  }
  async stop() {
    this.intentionalStop = true;
    const child = this.proc;
    this.proc = null;
    this.setState("disconnected", null);
    this.rejectAllPending(new Error("obsidian-mcp client stopped"));
    if (!child)
      return;
    await new Promise((resolve) => {
      let settled = false;
      const done = () => {
        if (!settled) {
          settled = true;
          clearTimeout(killTimer);
          resolve();
        }
      };
      const killTimer = setTimeout(() => {
        try {
          child.kill("SIGKILL");
        } catch {}
        done();
      }, 1500);
      child.once("exit", done);
      try {
        child.stdin.end();
      } catch {}
      try {
        child.kill("SIGTERM");
      } catch {
        done();
      }
    });
  }
}
function getHeaderCI(headers, name) {
  const lower = name.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === lower) {
      return v;
    }
  }
  return;
}
function tryLoadObsidianRequestUrl() {
  try {
    const g = globalThis;
    const reqFn = require;
    if (typeof reqFn === "function") {
      const mod = reqFn("obsidian");
      if (mod && typeof mod.requestUrl === "function") {
        return mod.requestUrl;
      }
    }
  } catch {}
  return null;
}
function validateRemoteServerUrl(rawUrl) {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    throw new Error("Remote MCP URL is empty. Configure it in Plugin Settings.");
  }
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("https://")) {
    return trimmed;
  }
  if (lower.startsWith("http://")) {
    const after = lower.slice("http://".length);
    const isLoopback = after.startsWith("localhost") || after.startsWith("127.0.0.1") || after.startsWith("[::1]");
    if (isLoopback) {
      return trimmed;
    }
    throw new Error("Remote MCP URL must use https:// (Tailscale Serve / Caddy) unless pointing at localhost.");
  }
  throw new Error("Remote MCP URL must begin with https:// (or http://127.0.0.1).");
}
var MAX_SERVER_PROOF_SKEW_SECS = 120;
var PROOF_ENCODER = new TextEncoder;

class McpHttpClient extends BaseMcpClient {
  serverUrl;
  parsedServerUrl;
  authToken;
  pinnedServerPubkey;
  requestTimeoutMs;
  customRequestFn;
  sessionId = null;
  nextId = 1;
  startPromise = null;
  stopped = true;
  sseAbort = null;
  verifiedServerPubkey = null;
  verifiedServerKeyId = null;
  serverIdentityPinned = false;
  constructor(options) {
    super();
    this.serverUrl = validateRemoteServerUrl(options.serverUrl);
    const parsed = new URL(this.serverUrl);
    this.parsedServerUrl = {
      host: extractHostWithoutPort(this.serverUrl),
      pathname: parsed.pathname
    };
    this.authToken = options.authToken.trim();
    this.pinnedServerPubkey = (options.pinnedServerPubkey ?? "").trim().toLowerCase();
    this.requestTimeoutMs = options.requestTimeoutMs ?? 30000;
    this.customRequestFn = options.customRequestFn;
  }
  getVerifiedServerKeyId() {
    return this.verifiedServerKeyId;
  }
  getVerifiedServerPubkey() {
    return this.verifiedServerPubkey;
  }
  isServerIdentityPinned() {
    return this.serverIdentityPinned;
  }
  verifyServerProof(method, reqUrl, nonce, resp, bodyBytesOverride) {
    const pubkeyRaw = getHeaderCI(resp.headers, "x-obsidian-server-pubkey")?.trim() ?? "";
    const keyIdRaw = getHeaderCI(resp.headers, "x-obsidian-server-key-id")?.trim() ?? "";
    const tsStr = getHeaderCI(resp.headers, "x-obsidian-server-timestamp")?.trim() ?? "";
    const proofHex = getHeaderCI(resp.headers, "x-obsidian-server-proof")?.trim() ?? "";
    const hasAllHeaders = Boolean(pubkeyRaw && keyIdRaw && tsStr && proofHex);
    const bodyBytes = bodyBytesOverride !== undefined ? bodyBytesOverride : PROOF_ENCODER.encode(resp.text);
    if (this.pinnedServerPubkey.length > 0) {
      if (!hasAllHeaders) {
        throw new Error("SERVER IDENTITY MISMATCH: server did not return Ed25519 identity proof headers.");
      }
      const pubkeyLower = pubkeyRaw.toLowerCase();
      if (pubkeyLower !== this.pinnedServerPubkey) {
        throw new Error(`SERVER IDENTITY MISMATCH: expected key ${this.pinnedServerPubkey.slice(0, 12)}..., got ${pubkeyLower.slice(0, 12)}...`);
      }
      const tsNum = Number(tsStr);
      const nowSec = Math.floor(Date.now() / 1000);
      if (!Number.isFinite(tsNum) || Math.abs(nowSec - tsNum) > MAX_SERVER_PROOF_SKEW_SECS) {
        throw new Error("SERVER IDENTITY MISMATCH: server Ed25519 proof timestamp outside +/-120s window.");
      }
      const urlInfo = reqUrl === this.serverUrl ? this.parsedServerUrl : { pathname: new URL(reqUrl).pathname, host: extractHostWithoutPort(reqUrl) };
      const msg = buildServerProofMessage(method, urlInfo.pathname, urlInfo.host, nonce, tsStr, bodyBytes);
      let validSig = false;
      try {
        validSig = verifyEd25519(hexToBytes(pubkeyLower), msg, hexToBytes(proofHex));
      } catch {
        validSig = false;
      }
      if (!validSig) {
        throw new Error("SERVER IDENTITY MISMATCH: invalid Ed25519 signature over response!");
      }
      this.verifiedServerPubkey = pubkeyLower;
      this.verifiedServerKeyId = keyIdRaw.toLowerCase() || computeKeyId(pubkeyLower);
      this.serverIdentityPinned = true;
      return {
        pubkey: this.verifiedServerPubkey,
        keyId: this.verifiedServerKeyId,
        verified: true
      };
    }
    if (hasAllHeaders) {
      const pubkeyLower = pubkeyRaw.toLowerCase();
      const tsNum = Number(tsStr);
      const nowSec = Math.floor(Date.now() / 1000);
      if (!Number.isFinite(tsNum) || Math.abs(nowSec - tsNum) > MAX_SERVER_PROOF_SKEW_SECS) {
        throw new Error("Invalid Ed25519 server identity proof timestamp.");
      }
      const urlInfo = reqUrl === this.serverUrl ? this.parsedServerUrl : { pathname: new URL(reqUrl).pathname, host: extractHostWithoutPort(reqUrl) };
      const msg = buildServerProofMessage(method, urlInfo.pathname, urlInfo.host, nonce, tsStr, bodyBytes);
      let validSig = false;
      try {
        validSig = verifyEd25519(hexToBytes(pubkeyLower), msg, hexToBytes(proofHex));
      } catch {
        validSig = false;
      }
      if (!validSig) {
        throw new Error("Invalid Ed25519 server identity proof signature.");
      }
      this.verifiedServerPubkey = pubkeyLower;
      this.verifiedServerKeyId = keyIdRaw.toLowerCase() || computeKeyId(pubkeyLower);
      this.serverIdentityPinned = false;
      return {
        pubkey: this.verifiedServerPubkey,
        keyId: this.verifiedServerKeyId,
        verified: true
      };
    }
    return { pubkey: "", keyId: "", verified: false };
  }
  async verifyHealthAndIdentity() {
    const parsedUrl = new URL(this.serverUrl);
    if (/\/mcp\/?$/.test(parsedUrl.pathname)) {
      parsedUrl.pathname = parsedUrl.pathname.replace(/\/mcp\/?$/, "/health");
    } else if (!parsedUrl.pathname.endsWith("/health")) {
      parsedUrl.pathname = parsedUrl.pathname.replace(/\/+$/, "") + "/health";
    }
    const healthUrl = parsedUrl.toString();
    const nonce = generateClientNonceHex();
    const ts = String(Math.floor(Date.now() / 1000));
    const resp = await this.sendHttp({
      url: healthUrl,
      method: "GET",
      headers: {
        Accept: "application/json",
        "X-Obsidian-Client-Nonce": nonce,
        "X-Obsidian-Client-Timestamp": ts
      }
    });
    if (resp.status < 200 || resp.status >= 300) {
      throw new Error(`HTTP ${resp.status} checking hub /health: ${resp.text}`);
    }
    const proof = this.verifyServerProof("GET", healthUrl, nonce, resp);
    const body = JSON.parse(resp.text);
    const bodyPubkey = typeof body.server_public_key === "string" ? body.server_public_key.trim().toLowerCase() : "";
    const bodyKeyId = typeof body.server_key_id === "string" ? body.server_key_id.trim().toLowerCase() : "";
    if (proof.verified && bodyPubkey && bodyPubkey !== proof.pubkey) {
      throw new Error("SERVER IDENTITY MISMATCH: /health JSON server_public_key does not match signed header pubkey.");
    }
    return {
      vaultStatus: typeof body.status === "string" ? body.status : "unknown",
      serverPublicKey: proof.pubkey || bodyPubkey,
      serverKeyId: proof.keyId || bodyKeyId,
      proofVerified: proof.verified,
      tlsEnabled: Boolean(body.tls_enabled),
      mtlsEnabled: Boolean(body.mtls_enabled)
    };
  }
  async start() {
    if (this.state === "connected" && this.sessionId) {
      return;
    }
    if (this.startPromise) {
      return this.startPromise;
    }
    this.startPromise = this.startInternal().finally(() => {
      this.startPromise = null;
    });
    return this.startPromise;
  }
  async startInternal() {
    this.intentionalStop = false;
    this.stopped = false;
    this.sessionId = null;
    this.verifiedServerPubkey = null;
    this.verifiedServerKeyId = null;
    this.serverIdentityPinned = false;
    this.closeSse();
    this.setState("connecting", null);
    try {
      const initId = this.nextId++;
      const initNonce = generateClientNonceHex();
      const initTs = String(Math.floor(Date.now() / 1000));
      const initResp = await this.sendHttp({
        url: this.serverUrl,
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Accept: "application/json, text/event-stream",
          Authorization: `Bearer ${this.authToken}`,
          "X-Obsidian-Client-Nonce": initNonce,
          "X-Obsidian-Client-Timestamp": initTs
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: initId,
          method: "initialize",
          params: {
            protocolVersion: "2025-11-25",
            capabilities: {},
            clientInfo: {
              name: "obsidian-mcp-plugin-http",
              version: "0.2.0"
            }
          }
        })
      });
      if (initResp.status === 401 || initResp.status === 403) {
        throw new Error(`HTTP ${initResp.status}: authentication or host check failed`);
      }
      if (initResp.status < 200 || initResp.status >= 300) {
        throw new Error(`HTTP ${initResp.status} initializing session: ${initResp.text}`);
      }
      this.verifyServerProof("POST", this.serverUrl, initNonce, initResp);
      const sid = getHeaderCI(initResp.headers, "mcp-session-id");
      if (!sid) {
        throw new Error("Server omitted required Mcp-Session-Id response header");
      }
      this.sessionId = sid;
      const parsedInit = JSON.parse(initResp.text);
      if (parsedInit.error && typeof parsedInit.error === "object") {
        const msg = parsedInit.error.message ?? "initialize failed";
        throw new Error(msg);
      }
      const notifNonce = generateClientNonceHex();
      const notifTs = String(Math.floor(Date.now() / 1000));
      await this.sendHttp({
        url: this.serverUrl,
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${this.authToken}`,
          "Mcp-Session-Id": sid,
          "X-Obsidian-Client-Nonce": notifNonce,
          "X-Obsidian-Client-Timestamp": notifTs
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          method: "notifications/initialized",
          params: {}
        })
      });
      this.setState("connected", null);
      await Promise.allSettled(SUBSCRIBED_URIS.map((uri) => this.rpcRequest("resources/subscribe", { uri }, false)));
      this.openSseLoop();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.sessionId = null;
      this.setState("error", msg);
      throw err;
    }
  }
  closeSse() {
    if (this.sseAbort) {
      this.sseAbort.abort();
      this.sseAbort = null;
    }
  }
  openSseLoop() {
    if (this.stopped || !this.sessionId || typeof fetch !== "function") {
      return;
    }
    this.closeSse();
    const ac = new AbortController;
    this.sseAbort = ac;
    const sid = this.sessionId;
    (async () => {
      let attempt = 0;
      while (!this.stopped && !ac.signal.aborted && this.sessionId === sid) {
        try {
          const sseNonce = generateClientNonceHex();
          const sseTs = String(Math.floor(Date.now() / 1000));
          const resp = await fetch(this.serverUrl, {
            method: "GET",
            headers: {
              Accept: "text/event-stream",
              Authorization: `Bearer ${this.authToken}`,
              "Mcp-Session-Id": sid,
              "X-Obsidian-Client-Nonce": sseNonce,
              "X-Obsidian-Client-Timestamp": sseTs
            },
            redirect: "error",
            signal: ac.signal
          });
          if (!resp.ok || !resp.body) {
            break;
          }
          const sseHeaders = {};
          resp.headers.forEach((v, k) => {
            sseHeaders[k.toLowerCase()] = v;
          });
          try {
            this.verifyServerProof("GET", this.serverUrl, sseNonce, { status: resp.status, headers: sseHeaders, text: "" }, null);
          } catch (proofErr) {
            const msg = proofErr instanceof Error ? proofErr.message : String(proofErr);
            this.setState("error", msg);
            this.closeSse();
            return;
          }
          attempt = 0;
          const reader = resp.body.getReader();
          const decoder = new TextDecoder;
          let buf = "";
          try {
            while (!ac.signal.aborted && !this.stopped) {
              const { done, value } = await reader.read();
              if (done)
                break;
              buf += decoder.decode(value, { stream: true });
              let start = 0;
              let sepIdx = buf.indexOf(`

`);
              while (sepIdx !== -1) {
                const rawEvent = buf.slice(start, sepIdx);
                this.handleSseFrame(rawEvent);
                start = sepIdx + 2;
                sepIdx = buf.indexOf(`

`, start);
              }
              if (start > 0) {
                buf = buf.slice(start);
              }
            }
          } finally {
            await reader.cancel().catch(() => {});
          }
        } catch {
          if (ac.signal.aborted || this.stopped)
            break;
        }
        attempt += 1;
        if (attempt >= 3 || ac.signal.aborted || this.stopped)
          break;
        await new Promise((resolve) => {
          if (ac.signal.aborted || this.stopped) {
            resolve();
            return;
          }
          let timer;
          const onAbort = () => {
            clearTimeout(timer);
            resolve();
          };
          timer = setTimeout(() => {
            ac.signal.removeEventListener("abort", onAbort);
            resolve();
          }, 1000 * attempt);
          ac.signal.addEventListener("abort", onAbort, { once: true });
        });
      }
    })();
  }
  handleSseFrame(frame) {
    const dataLines = [];
    for (const rawLine of frame.split(/\r?\n/)) {
      if (rawLine.startsWith("data:")) {
        dataLines.push(rawLine.slice(5).trimStart());
      }
    }
    if (dataLines.length === 0)
      return;
    const payload = dataLines.join(`
`).trim();
    if (!payload)
      return;
    try {
      const msg = JSON.parse(payload);
      if (typeof msg.method === "string") {
        const params = msg.params && typeof msg.params === "object" ? msg.params : {};
        this.emitNotification({ method: msg.method, params });
      }
    } catch {}
  }
  async sendHttp(req) {
    if (this.customRequestFn) {
      return this.customRequestFn(req);
    }
    const obsidianReqUrl = tryLoadObsidianRequestUrl();
    if (obsidianReqUrl) {
      const res = await obsidianReqUrl({
        url: req.url,
        method: req.method,
        contentType: req.headers["Content-Type"],
        body: req.body,
        headers: req.headers,
        throw: false
      });
      return {
        status: res.status,
        headers: res.headers ?? {},
        text: res.text ?? ""
      };
    }
    const controller = new AbortController;
    const timer = setTimeout(() => controller.abort(), this.requestTimeoutMs);
    try {
      const resp = await fetch(req.url, {
        method: req.method,
        headers: req.headers,
        body: req.body,
        redirect: "error",
        signal: controller.signal
      });
      const hdrs = {};
      resp.headers.forEach((v, k) => {
        hdrs[k.toLowerCase()] = v;
      });
      const text = await resp.text();
      return { status: resp.status, headers: hdrs, text };
    } finally {
      clearTimeout(timer);
    }
  }
  async rpcRequest(method, params, allowReinit = true) {
    if (!this.sessionId || this.state !== "connected") {
      await this.start();
    }
    const id = this.nextId++;
    const nonce = generateClientNonceHex();
    const ts = String(Math.floor(Date.now() / 1000));
    const resp = await this.sendHttp({
      url: this.serverUrl,
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
        Authorization: `Bearer ${this.authToken}`,
        "Mcp-Session-Id": this.sessionId,
        "X-Obsidian-Client-Nonce": nonce,
        "X-Obsidian-Client-Timestamp": ts
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id,
        method,
        params
      })
    });
    if (resp.status === 404 && allowReinit) {
      this.sessionId = null;
      this.setState("connecting", null);
      await this.start();
      return this.rpcRequest(method, params, false);
    }
    if (resp.status === 401 || resp.status === 403) {
      const errMsg = `HTTP ${resp.status}: unauthorized or forbidden host`;
      this.setState("error", errMsg);
      throw new Error(errMsg);
    }
    if (resp.status < 200 || resp.status >= 300) {
      throw new Error(`HTTP ${resp.status} calling ${method}: ${resp.text}`);
    }
    if (!(resp.status === 202 && resp.text.length === 0)) {
      try {
        this.verifyServerProof("POST", this.serverUrl, nonce, resp);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        this.setState("error", msg);
        throw err;
      }
    }
    const parsed = JSON.parse(resp.text);
    if (parsed.error && typeof parsed.error === "object") {
      const message = typeof parsed.error.message === "string" ? parsed.error.message : `MCP error calling ${method}`;
      throw new Error(message);
    }
    return parsed.result;
  }
  async callTool(name, args = {}) {
    const res = await this.rpcRequest("tools/call", {
      name,
      arguments: stripUndefined(args)
    });
    return extractToolResult(name, res);
  }
  async readResource(uri) {
    return this.rpcRequest("resources/read", { uri });
  }
  async stop() {
    this.intentionalStop = true;
    this.stopped = true;
    const sid = this.sessionId;
    this.sessionId = null;
    this.closeSse();
    this.setState("disconnected", null);
    if (sid) {
      try {
        await this.sendHttp({
          url: this.serverUrl,
          method: "DELETE",
          headers: {
            Authorization: `Bearer ${this.authToken}`,
            "Mcp-Session-Id": sid,
            "X-Obsidian-Client-Nonce": generateClientNonceHex(),
            "X-Obsidian-Client-Timestamp": String(Math.floor(Date.now() / 1000))
          }
        });
      } catch {}
    }
  }
}

// src/settings.ts
var import_obsidian3 = require("obsidian");
var DEFAULT_SETTINGS = {
  connectionMode: import_obsidian3.Platform.isDesktopApp ? "local" : "remote",
  remoteUrl: "",
  remoteToken: "",
  pinnedServerPubkey: "",
  binaryPath: "",
  autoSyncProjections: true,
  showReminderToasts: true,
  refreshOnExternalChange: true,
  enableEmbedDragResize: true,
  modelDir: "",
  offlineMirrorEnabled: false,
  offlineMirrorAutoPull: true,
  offlineMirrorIncludeMedia: true,
  offlineMirrorDeleteRemoved: true
};

class ObsidianMcpSettingTab extends import_obsidian3.PluginSettingTab {
  plugin;
  constructor(app, plugin) {
    super(app, plugin);
    this.plugin = plugin;
  }
  display() {
    const { containerEl } = this;
    containerEl.empty();
    new import_obsidian3.Setting(containerEl).setName("Obsidian MCP Workspace").setHeading();
    if (import_obsidian3.Platform.isDesktopApp) {
      new import_obsidian3.Setting(containerEl).setName("obsidian-mcp binary path").setDesc("Path to the compiled obsidian-mcp executable (pure local stdio). Leave blank to auto-detect on PATH, ~/.cargo/bin, or Homebrew.").addText((text) => text.setPlaceholder("/usr/local/bin/obsidian-mcp").setValue(this.plugin.settings.binaryPath).onChange(async (value) => {
        this.plugin.settings.binaryPath = value.trim();
        await this.plugin.saveSettings();
      }));
      new import_obsidian3.Setting(containerEl).setName("Auto-sync Markdown boards").setDesc("Keep Spaces/_dashboard.md and Spaces/<space>/<project>/_board.md in sync with .obsidian-mcp/store.obsp.").addToggle((toggle) => toggle.setValue(this.plugin.settings.autoSyncProjections).onChange(async (value) => {
        this.plugin.settings.autoSyncProjections = value;
        await this.plugin.saveSettings();
        await this.plugin.reconnectClient().catch(() => {});
      }));
      new import_obsidian3.Setting(containerEl).setName("Local embedding model directory").setDesc("Optional override directory containing model.safetensors, tokenizer.json, and config.json (passed via --model-dir).").addText((text) => text.setPlaceholder("/path/to/model-dir (optional)").setValue(this.plugin.settings.modelDir).onChange(async (value) => {
        this.plugin.settings.modelDir = value.trim();
        await this.plugin.saveSettings();
      }));
    } else {
      containerEl.createDiv({
        cls: "omcp-muted-note",
        text: "Mobile Obsidian connects via Remote Streamable HTTP (https://your-hub.ts.net/mcp)."
      });
      this.renderRemoteFields(containerEl);
    }
    new import_obsidian3.Setting(containerEl).setName("Test & Reconnect").setDesc("Verify connection and fetch live vault stats + Merkle root.").addButton((btn) => btn.setButtonText("Test & Reconnect").setCta().onClick(async () => {
      btn.setDisabled(true);
      btn.setButtonText("Connecting...");
      try {
        const client = await this.plugin.reconnectClient();
        const overview = await client.vaultStats();
        const stats = overview.stats;
        const hashPrefix = (overview.vault_hash ?? "").slice(0, 10) || "n/a";
        new import_obsidian3.Notice(stats ? `Connected to '${stats.vault_name}': ${stats.note_count} notes, hash ${hashPrefix}` : `Connected to obsidian-mcp (hash ${hashPrefix})`, 5000);
        await this.plugin.refreshAllViews();
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        new import_obsidian3.Notice(`obsidian-mcp connection failed: ${msg}`, 7000);
      } finally {
        btn.setDisabled(false);
        btn.setButtonText("Test & Reconnect");
      }
    }));
    new import_obsidian3.Setting(containerEl).setName("Show reminder toast notifications").setDesc("Display native Obsidian notifications when due reminders fire over the MCP session.").addToggle((toggle) => toggle.setValue(this.plugin.settings.showReminderToasts).onChange(async (value) => {
      this.plugin.settings.showReminderToasts = value;
      await this.plugin.saveSettings();
    }));
    new import_obsidian3.Setting(containerEl).setName("Auto-refresh views on external changes").setDesc("Automatically reload open Kanban, Dashboard, and Graph tabs when AI agents or CLI commands update the store.").addToggle((toggle) => toggle.setValue(this.plugin.settings.refreshOnExternalChange).onChange(async (value) => {
      this.plugin.settings.refreshOnExternalChange = value;
      await this.plugin.saveSettings();
    }));
    new import_obsidian3.Setting(containerEl).setName("Drag-to-resize embeds in notes").setDesc("Show a drag handle on embedded Excalidraw drawings, Mermaid diagrams, and images in notes for temporary in-view resizing (double-click handle to reset; does not modify Markdown files).").addToggle((toggle) => toggle.setValue(this.plugin.settings.enableEmbedDragResize).onChange(async (value) => {
      this.plugin.settings.enableEmbedDragResize = value;
      await this.plugin.saveSettings();
      this.plugin.syncEmbedResizeEnabled();
    }));
    if (import_obsidian3.Platform.isDesktopApp) {
      const detailsEl = containerEl.createEl("details", { cls: "omcp-remote-details" });
      detailsEl.open = this.plugin.settings.connectionMode === "remote";
      detailsEl.createEl("summary", {
        text: "Remote Hub Add-On (Optional — obsidian-mcp-hub)"
      });
      new import_obsidian3.Setting(detailsEl).setName("Use Remote Hub (Streamable HTTP)").setDesc("Connect to an external obsidian-mcp-hub server instead of spawning local obsidian-mcp over stdio.").addToggle((toggle) => toggle.setValue(this.plugin.settings.connectionMode === "remote").onChange(async (value) => {
        this.plugin.settings.connectionMode = value ? "remote" : "local";
        await this.plugin.saveSettings();
        this.display();
      }));
      this.renderRemoteFields(detailsEl);
    }
  }
  renderRemoteFields(parentEl) {
    new import_obsidian3.Setting(parentEl).setName("Remote MCP server URL").setDesc("HTTPS endpoint exposed via Tailscale Serve or reverse proxy (e.g. https://mac-mini.tailnet.ts.net/mcp).").addText((text) => text.setPlaceholder("https://mac-mini.tailnet.ts.net/mcp").setValue(this.plugin.settings.remoteUrl).onChange(async (value) => {
      this.plugin.settings.remoteUrl = value.trim();
      await this.plugin.saveSettings();
    }));
    new import_obsidian3.Setting(parentEl).setName("Bearer auth token").setDesc("Secret token generated via 'obsidian-mcp-hub daemon token'.").addText((text) => {
      text.inputEl.type = "password";
      text.setPlaceholder("omcp_...").setValue(this.plugin.settings.remoteToken).onChange(async (value) => {
        this.plugin.settings.remoteToken = value.trim();
        await this.plugin.saveSettings();
      });
    });
    new import_obsidian3.Setting(parentEl).setName("Pinned Server Public Key (Ed25519)").setDesc("Optional 64-char hex Ed25519 public key for zero-trust server identity pinning (verified on every response).").addText((text) => text.setPlaceholder("Optional 64-hex Ed25519 public key").setValue(this.plugin.settings.pinnedServerPubkey).onChange(async (value) => {
      this.plugin.settings.pinnedServerPubkey = value.trim().toLowerCase();
      await this.plugin.saveSettings();
    })).addButton((btn) => btn.setButtonText("Verify & Pin Server Key").onClick(async () => {
      btn.setDisabled(true);
      btn.setButtonText("Verifying...");
      try {
        const probe = new McpHttpClient({
          serverUrl: this.plugin.settings.remoteUrl,
          authToken: this.plugin.settings.remoteToken,
          pinnedServerPubkey: ""
        });
        const res = await probe.verifyHealthAndIdentity();
        if (!res.proofVerified || res.serverPublicKey.length !== 64) {
          throw new Error("Hub did not return a valid signed Ed25519 server identity proof.");
        }
        this.plugin.settings.pinnedServerPubkey = res.serverPublicKey;
        await this.plugin.saveSettings();
        new import_obsidian3.Notice(`Pinned Ed25519 server key: key:${res.serverKeyId.slice(0, 8)} (TLS=${res.tlsEnabled}, mTLS=${res.mtlsEnabled})`, 6000);
        await this.plugin.reconnectClient();
        this.display();
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        new import_obsidian3.Notice(`Failed to verify & pin server key: ${msg}`, 7000);
      } finally {
        btn.setDisabled(false);
        btn.setButtonText("Verify & Pin Server Key");
      }
    }));
    new import_obsidian3.Setting(parentEl).setName("Offline Mirror (Pull-Only from Hub)").setHeading();
    parentEl.createDiv({
      cls: "omcp-muted-note omcp-mirror-warning",
      text: "One-way pull from your remote hub into this device's local vault so notes, images, and Excalidraw drawings work offline (e.g., on flights). Enable ONLY on client devices (MacBook, iPhone, iPad) — never on the Mac mini hosting the canonical vault."
    });
    new import_obsidian3.Setting(parentEl).setName("Enable Offline Mirror (Pull-Only)").setDesc("Mirror remote vault files onto this device for offline reading.").addToggle((toggle) => toggle.setValue(this.plugin.settings.offlineMirrorEnabled).onChange(async (value) => {
      this.plugin.settings.offlineMirrorEnabled = value;
      await this.plugin.saveSettings();
      this.display();
    }));
    if (this.plugin.settings.offlineMirrorEnabled) {
      new import_obsidian3.Setting(parentEl).setName("Auto-pull on connect & live hub updates (SSE)").setDesc("Automatically pull Merkle deltas on startup and when the hub emits resource updates.").addToggle((toggle) => toggle.setValue(this.plugin.settings.offlineMirrorAutoPull).onChange(async (value) => {
        this.plugin.settings.offlineMirrorAutoPull = value;
        await this.plugin.saveSettings();
      }));
      new import_obsidian3.Setting(parentEl).setName("Include images & PDFs").setDesc("Also mirror PNG, JPEG, WebP, GIF, and PDF attachments alongside notes.").addToggle((toggle) => toggle.setValue(this.plugin.settings.offlineMirrorIncludeMedia).onChange(async (value) => {
        this.plugin.settings.offlineMirrorIncludeMedia = value;
        await this.plugin.saveSettings();
      }));
      new import_obsidian3.Setting(parentEl).setName("Delete locally unchanged files removed on hub").setDesc("Remove local mirrored files deleted on the hub only if their local SHA-256 matches the last synced copy.").addToggle((toggle) => toggle.setValue(this.plugin.settings.offlineMirrorDeleteRemoved).onChange(async (value) => {
        this.plugin.settings.offlineMirrorDeleteRemoved = value;
        await this.plugin.saveSettings();
      }));
      const syncSetting = new import_obsidian3.Setting(parentEl).setName("Sync offline copy").setDesc("Checking local mirror status...");
      this.plugin.getMirrorSummary().then((summary) => {
        if (!summary) {
          syncSetting.setDesc("Not synced yet on this device.");
          return;
        }
        const rel = formatRelativeSyncTime(summary.lastSyncedAtMs);
        const local = new Date(summary.lastSyncedAtMs).toLocaleString();
        syncSetting.setDesc(`Last synced ${rel} (${local}) · ${summary.fileCount} mirrored file(s)`);
      });
      syncSetting.addButton((btn) => btn.setButtonText("Pull Now").setCta().onClick(async () => {
        btn.setDisabled(true);
        btn.setButtonText("Pulling...");
        try {
          await this.plugin.pullOfflineMirror({ forceFull: false, quiet: false });
        } finally {
          this.display();
        }
      })).addButton((btn) => btn.setButtonText("Full Resync").onClick(async () => {
        btn.setDisabled(true);
        btn.setButtonText("Resyncing...");
        try {
          await this.plugin.pullOfflineMirror({ forceFull: true, quiet: false });
        } finally {
          this.display();
        }
      }));
    }
  }
}
function formatRelativeSyncTime(tsMs) {
  const diffSecs = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
  if (diffSecs < 60)
    return "just now";
  const mins = Math.floor(diffSecs / 60);
  if (mins < 60)
    return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24)
    return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

// src/views/dashboard_view.ts
var import_obsidian4 = require("obsidian");
var VIEW_TYPE_DASHBOARD = "obsidian-mcp-dashboard";

class WorkspaceDashboardView extends import_obsidian4.ItemView {
  plugin;
  activeTab = "today";
  vaultStats = null;
  storeStats = null;
  briefing = null;
  spaces = [];
  projects = [];
  reminders = [];
  searchQuery = "";
  searchMode = "hybrid";
  searchFolder = "";
  searchHits = [];
  searchTotal = 0;
  searchUsedSemantic = false;
  searchDebounce = null;
  searchRequestSeq = 0;
  activeTimerBindings = [];
  selectedProjectId = "";
  projectBrief = null;
  expandedScratchpads = new Map;
  errorMessage = null;
  isLoading = false;
  constructor(leaf, plugin) {
    super(leaf);
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE_DASHBOARD;
  }
  getDisplayText() {
    return "MCP Workspace Dashboard";
  }
  getIcon() {
    return "layout-dashboard";
  }
  async onOpen() {
    this.addAction("refresh-cw", "Refresh dashboard", () => {
      this.refresh();
    });
    this.registerInterval(window.setInterval(() => {
      this.tickActiveTimers();
    }, 1000));
    await this.refresh();
  }
  async onClose() {
    if (this.searchDebounce) {
      clearTimeout(this.searchDebounce);
      this.searchDebounce = null;
    }
    this.searchRequestSeq++;
    this.activeTimerBindings = [];
    this.expandedScratchpads.clear();
    this.contentEl.empty();
  }
  async refresh() {
    if (this.isLoading)
      return;
    this.isLoading = true;
    this.errorMessage = null;
    this.expandedScratchpads.clear();
    try {
      const client = await this.plugin.ensureClient();
      const preselectedProjectId = this.selectedProjectId;
      const preselectedProject = preselectedProjectId ? this.projects.find((p) => p.id === preselectedProjectId) : undefined;
      const preselectedBriefPromise = preselectedProjectId ? client.projectBrief({ project: preselectedProjectId, space: preselectedProject?.space_id }).catch(() => null) : Promise.resolve(null);
      const [
        overviewRes,
        storeRes,
        briefingRes,
        spacesRes,
        projectsRes,
        remindersRes,
        preselectedBriefRes
      ] = await Promise.all([
        client.vaultStats(),
        client.storeStats(),
        client.dailyBriefing(),
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
        client.listReminders(100),
        preselectedBriefPromise
      ]);
      this.vaultStats = overviewRes.stats ?? null;
      if (this.vaultStats?.vault_name) {
        this.plugin.setConnectedVaultName(this.vaultStats.vault_name);
      }
      this.storeStats = storeRes.stats ?? null;
      this.briefing = briefingRes.daily_briefing ?? null;
      this.spaces = spacesRes.spaces ?? [];
      this.projects = projectsRes.projects ?? [];
      this.reminders = remindersRes.reminders ?? [];
      if (!this.selectedProjectId && this.projects.length > 0) {
        this.selectedProjectId = this.projects[0].id;
      }
      if (this.selectedProjectId) {
        const match = this.projects.find((p) => p.id === this.selectedProjectId);
        if (match) {
          if (preselectedProjectId === match.id && preselectedBriefRes) {
            this.projectBrief = preselectedBriefRes.brief ?? null;
          } else {
            const briefRes = await client.projectBrief({ project: match.id, space: match.space_id });
            this.projectBrief = briefRes.brief ?? null;
          }
        } else {
          this.selectedProjectId = "";
          this.projectBrief = null;
        }
      } else {
        this.projectBrief = null;
      }
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
    }
  }
  tickActiveTimers() {
    if (this.activeTab !== "today" || this.activeTimerBindings.length === 0) {
      return;
    }
    const now = Date.now();
    for (const { task, el } of this.activeTimerBindings) {
      el.textContent = `⏱ ${formatDurationSecs(effectiveActiveSecs(task, now))}`;
    }
  }
  render() {
    if (this.searchDebounce) {
      clearTimeout(this.searchDebounce);
      this.searchDebounce = null;
    }
    this.searchRequestSeq++;
    this.activeTimerBindings = [];
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-dashboard-root");
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({
      cls: "omcp-title-text",
      text: this.vaultStats ? `Workspace: ${this.vaultStats.vault_name}` : "Workspace Dashboard"
    });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip }
    });
    if (this.vaultStats) {
      titleWrap.createSpan({
        cls: "omcp-badge omcp-badge-muted",
        text: this.vaultStats.semantic_enabled ? `Semantic: ${this.vaultStats.model_id}` : "BM25F + Graph"
      });
      titleWrap.createSpan({
        cls: "omcp-badge omcp-badge-muted",
        text: `Hash ${this.vaultStats.vault_hash.slice(0, 8)}`
      });
    }
    const headerActions = header.createDiv({ cls: "omcp-toolbar-controls" });
    if (this.plugin.isRemoteMode()) {
      const mirrorBtn = headerActions.createEl("button", {
        cls: "omcp-btn",
        text: "Pull Mirror",
        attr: { title: "Pull latest offline vault copy from remote hub" }
      });
      mirrorBtn.addEventListener("click", () => {
        mirrorBtn.disabled = true;
        this.plugin.pullOfflineMirror({ quiet: false }).finally(() => {
          mirrorBtn.disabled = false;
        });
      });
    }
    const syncBtn = headerActions.createEl("button", { cls: "omcp-btn", text: "Sync Boards" });
    syncBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => c.syncProjections()).then((res) => {
        const sync = res.projection_sync;
        new import_obsidian4.Notice(sync ? `Synced ${sync.reconciled_tasks} task(s), ${sync.files_written} file(s).` : "Projections synced.");
        return this.plugin.refreshAllViews();
      });
    });
    const refreshBtn = headerActions.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Refresh" });
    refreshBtn.addEventListener("click", () => {
      this.refresh();
    });
    if (this.errorMessage) {
      root.createDiv({ cls: "omcp-error-banner", text: `MCP Error: ${this.errorMessage}` });
    }
    const kpiGrid = root.createDiv({ cls: "omcp-kpi-grid" });
    const addKpi = (label, value) => {
      const card = kpiGrid.createDiv({ cls: "omcp-kpi-card" });
      card.createDiv({ cls: "omcp-kpi-value", text: String(value) });
      card.createDiv({ cls: "omcp-kpi-label", text: label });
    };
    addKpi("Notes", this.vaultStats?.note_count ?? "—");
    addKpi("Excalidraw", this.vaultStats?.excalidraw_count ?? "—");
    addKpi("Canvas", this.vaultStats?.canvas_count ?? "—");
    addKpi("Open Tasks", this.storeStats?.open_tasks_count ?? "—");
    addKpi("Scratchpads", this.storeStats?.active_scratchpads_count ?? "—");
    addKpi("Pending Reminders", this.storeStats?.pending_reminders_count ?? "—");
    const tabBar = root.createDiv({ cls: "omcp-tabs" });
    const tabs = [
      { id: "today", label: "Today" },
      { id: "search", label: "Search" },
      { id: "workspace", label: "Workspace & Scratchpads" },
      { id: "reminders", label: `Reminders (${this.reminders.filter((r) => !r.deleted && r.status !== "dismissed").length})` }
    ];
    for (const tab of tabs) {
      const btn = tabBar.createEl("button", {
        cls: this.activeTab === tab.id ? "omcp-tab omcp-tab-active" : "omcp-tab",
        text: tab.label
      });
      btn.addEventListener("click", () => {
        this.activeTab = tab.id;
        this.render();
      });
    }
    const body = root.createDiv({ cls: "omcp-tab-body" });
    if (this.activeTab === "today") {
      this.renderTodayTab(body);
    } else if (this.activeTab === "search") {
      this.renderSearchTab(body);
    } else if (this.activeTab === "workspace") {
      this.renderWorkspaceTab(body);
    } else {
      this.renderRemindersTab(body);
    }
  }
  renderTodayTab(container) {
    this.activeTimerBindings = [];
    const grid = container.createDiv({ cls: "omcp-two-col" });
    const left = grid.createDiv({ cls: "omcp-panel" });
    const right = grid.createDiv({ cls: "omcp-panel" });
    const nowMs = Date.now();
    left.createEl("h3", { cls: "omcp-section-title", text: "Active Tasks (In Progress)" });
    const activeTasks = this.briefing?.in_progress_tasks ?? [];
    if (activeTasks.length === 0) {
      left.createDiv({ cls: "omcp-empty", text: "No active timers running right now." });
    } else {
      for (const task of activeTasks) {
        const row = left.createDiv({ cls: "omcp-list-row" });
        const main = row.createDiv({ cls: "omcp-row-main" });
        main.createDiv({ cls: "omcp-row-title", text: task.title });
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        const timer = meta.createSpan({
          cls: "omcp-timer omcp-timer-live",
          text: `⏱ ${formatDurationSecs(effectiveActiveSecs(task, nowMs))}`
        });
        timer.setAttr("data-dash-timer-task-id", task.id);
        this.activeTimerBindings.push({ task, el: timer });
        const acts = row.createDiv({ cls: "omcp-row-actions" });
        const pauseBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Pause" });
        pauseBtn.addEventListener("click", () => {
          this.transitionTask(task.id, "todo");
        });
        const doneBtn = acts.createEl("button", { cls: "omcp-btn-xs omcp-btn-success", text: "Done" });
        doneBtn.addEventListener("click", () => {
          this.transitionTask(task.id, "done");
        });
      }
    }
    left.createEl("h3", { cls: "omcp-section-title", text: "Urgent & Upcoming Tasks" });
    const urgent = this.briefing?.urgent_or_due_tasks ?? [];
    if (urgent.length === 0) {
      left.createDiv({ cls: "omcp-empty", text: "No urgent or overdue tasks." });
    } else {
      for (const task of urgent) {
        const row = left.createDiv({ cls: "omcp-list-row" });
        const main = row.createDiv({ cls: "omcp-row-main" });
        main.createDiv({ cls: "omcp-row-title", text: task.title });
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        meta.createSpan({
          cls: `omcp-prio-pill omcp-prio-pill-${task.priority}`,
          text: task.priority
        });
        const due = formatDueLabel(task.due_at_ms, nowMs);
        if (due) {
          meta.createSpan({
            cls: due.overdue ? "omcp-chip omcp-chip-danger" : "omcp-chip omcp-chip-warn",
            text: due.text
          });
        }
        if (task.note_ref) {
          const link = meta.createEl("button", {
            cls: "omcp-chip omcp-chip-link",
            text: `\uD83D\uDCC4 ${formatNoteRefLabel(task.note_ref)}`,
            attr: { title: `Open ${task.note_ref}` }
          });
          link.addEventListener("click", () => {
            this.app.workspace.openLinkText(task.note_ref, "", false);
          });
        }
        const acts = row.createDiv({ cls: "omcp-row-actions" });
        const startBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Start" });
        startBtn.addEventListener("click", () => {
          this.transitionTask(task.id, "in_progress");
        });
      }
    }
    right.createEl("h3", { cls: "omcp-section-title", text: "Due Reminders" });
    const dueRem = this.briefing?.due_reminders ?? [];
    if (dueRem.length === 0) {
      right.createDiv({ cls: "omcp-empty", text: "All clear — no due reminders." });
    } else {
      for (const rem of dueRem) {
        this.renderReminderRow(right, rem);
      }
    }
    right.createEl("h3", { cls: "omcp-section-title", text: "Recent Scratchpads" });
    const recentPads = this.briefing?.recent_scratchpads ?? [];
    if (recentPads.length === 0) {
      right.createDiv({ cls: "omcp-empty", text: "No scratchpad entries yet." });
    } else {
      for (const pad of recentPads) {
        this.renderScratchpadItem(right, pad);
      }
    }
  }
  renderSearchTab(container) {
    const bar = container.createDiv({ cls: "omcp-search-bar" });
    const input = bar.createEl("input", {
      cls: "omcp-input omcp-search-input",
      attr: { type: "search", placeholder: "Search vault (hybrid BM25F + embeddings + graph)..." }
    });
    input.value = this.searchQuery;
    const modeSel = bar.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["hybrid", "Hybrid (RRF)"],
      ["bm25", "BM25F (Lexical)"],
      ["semantic", "Semantic (Vectors)"]
    ]) {
      const opt = modeSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    modeSel.value = this.searchMode;
    const folderInput = bar.createEl("input", {
      cls: "omcp-input",
      attr: { type: "text", placeholder: "Folder filter (optional)" }
    });
    folderInput.value = this.searchFolder;
    const searchBtn = bar.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Search" });
    const resultsEl = container.createDiv({ cls: "omcp-search-results" });
    this.renderSearchResults(resultsEl);
    const triggerSearch = (immediate = false) => {
      this.searchQuery = input.value;
      this.searchMode = modeSel.value;
      this.searchFolder = folderInput.value.trim();
      if (this.searchDebounce)
        clearTimeout(this.searchDebounce);
      const delay = immediate ? 0 : 240;
      this.searchDebounce = setTimeout(() => {
        this.executeSearch(resultsEl);
      }, delay);
    };
    input.addEventListener("input", () => triggerSearch(false));
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter")
        triggerSearch(true);
    });
    modeSel.addEventListener("change", () => triggerSearch(true));
    folderInput.addEventListener("change", () => triggerSearch(true));
    searchBtn.addEventListener("click", () => triggerSearch(true));
  }
  async executeSearch(resultsEl) {
    const reqSeq = ++this.searchRequestSeq;
    if (!this.searchQuery.trim() && !this.searchFolder) {
      this.searchHits = [];
      this.searchTotal = 0;
      this.renderSearchResults(resultsEl);
      return;
    }
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.searchVault({
        query: this.searchQuery,
        mode: this.searchMode,
        folder: this.searchFolder || undefined,
        limit: 30
      });
      if (reqSeq !== this.searchRequestSeq) {
        return;
      }
      this.searchHits = res.hits;
      this.searchTotal = res.total_candidates;
      this.searchUsedSemantic = res.used_semantic;
      this.renderSearchResults(resultsEl);
    } catch (err) {
      if (reqSeq !== this.searchRequestSeq) {
        return;
      }
      resultsEl.empty();
      resultsEl.createDiv({
        cls: "omcp-error-banner",
        text: `Search failed: ${err instanceof Error ? err.message : String(err)}`
      });
    }
  }
  renderSearchResults(resultsEl) {
    resultsEl.empty();
    if (this.searchHits.length === 0) {
      resultsEl.createDiv({
        cls: "omcp-empty",
        text: this.searchQuery.trim() ? "No matching notes found." : "Type a query to search your vault."
      });
      return;
    }
    resultsEl.createDiv({
      cls: "omcp-search-summary",
      text: `Showing ${this.searchHits.length} of ${this.searchTotal} candidate(s) (${this.searchUsedSemantic ? "semantic + lexical" : "lexical + graph"})`
    });
    for (const hit of this.searchHits) {
      const card = resultsEl.createDiv({ cls: "omcp-search-card" });
      const top = card.createDiv({ cls: "omcp-search-card-top" });
      const linkBtn = top.createEl("button", {
        cls: "omcp-link-title",
        text: hit.title || hit.rel_path
      });
      const openTarget = hit.heading_path ? `${hit.rel_path}#${hit.heading_path.split(" > ").pop()}` : hit.rel_path;
      linkBtn.addEventListener("click", () => {
        this.app.workspace.openLinkText(openTarget, "", false);
      });
      const badges = top.createDiv({ cls: "omcp-row-meta" });
      badges.createSpan({
        cls: `omcp-badge omcp-conf-${hit.confidence}`,
        text: `${hit.confidence} (${hit.score.toFixed(3)})`
      });
      badges.createSpan({ cls: "omcp-badge omcp-badge-muted", text: hit.doc_kind });
      card.createDiv({
        cls: "omcp-search-path",
        text: hit.heading_path ? `${hit.rel_path} › ${hit.heading_path}` : hit.rel_path
      });
      if (hit.snippet) {
        card.createDiv({ cls: "omcp-search-snippet", text: hit.snippet });
      }
    }
  }
  renderWorkspaceTab(container) {
    const actionsRow = container.createDiv({ cls: "omcp-subtoolbar" });
    const newSpaceBtn = actionsRow.createEl("button", { cls: "omcp-btn", text: "+ Space" });
    newSpaceBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        new CreateSpaceModal(this.app, c, () => this.plugin.refreshAllViews()).open();
      });
    });
    const newProjBtn = actionsRow.createEl("button", { cls: "omcp-btn", text: "+ Project" });
    newProjBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        const curProj = this.projects.find((p) => p.id === this.selectedProjectId);
        new CreateProjectModal(this.app, c, this.spaces, this.projects, curProj?.space_id, () => this.plugin.refreshAllViews()).open();
      });
    });
    const newPadBtn = actionsRow.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ Scratchpad"
    });
    newPadBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        const activeFile = this.app.workspace.getActiveFile()?.path;
        new CreateScratchpadModal(this.app, c, this.spaces, this.projects, this.selectedProjectId || undefined, activeFile, () => this.plugin.refreshAllViews()).open();
      });
    });
    const split = container.createDiv({ cls: "omcp-workspace-split" });
    const sidebar = split.createDiv({ cls: "omcp-workspace-sidebar" });
    const detail = split.createDiv({ cls: "omcp-workspace-detail" });
    if (this.spaces.length === 0) {
      sidebar.createDiv({ cls: "omcp-empty", text: "No spaces yet. Create one above." });
      detail.createDiv({ cls: "omcp-empty", text: "Select a project to inspect its brief and scratchpads." });
      return;
    }
    const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
    for (const sp of this.spaces) {
      const spBlock = sidebar.createDiv({ cls: "omcp-space-group" });
      spBlock.createDiv({ cls: "omcp-space-heading", text: sp.name });
      const spProjects = this.projects.filter((p) => p.space_id === sp.id);
      if (spProjects.length === 0) {
        spBlock.createDiv({ cls: "omcp-muted-note", text: "(No projects)" });
      } else {
        for (const proj of spProjects) {
          const item = spBlock.createEl("button", {
            cls: proj.id === this.selectedProjectId ? "omcp-proj-item omcp-proj-item-active" : "omcp-proj-item",
            text: labels.get(proj.id)?.replace(`${sp.name} / `, "") ?? proj.name
          });
          item.addEventListener("click", () => {
            this.selectedProjectId = proj.id;
            this.loadProjectBrief(proj.id, proj.space_id);
          });
        }
      }
    }
    if (!this.projectBrief) {
      detail.createDiv({ cls: "omcp-empty", text: "Select a project on the left." });
      return;
    }
    const brief = this.projectBrief;
    const briefHead = detail.createDiv({ cls: "omcp-brief-header" });
    briefHead.createEl("h3", {
      cls: "omcp-section-title",
      text: `${brief.space.name} / ${brief.project.name}`
    });
    const openKanbanBtn = briefHead.createEl("button", {
      cls: "omcp-btn",
      text: "Open in Kanban"
    });
    openKanbanBtn.addEventListener("click", () => {
      this.plugin.activateKanban({ space: brief.space.id, project: brief.project.id });
    });
    if (brief.project.description) {
      detail.createDiv({ cls: "omcp-muted-note", text: brief.project.description });
    }
    if (brief.sub_projects.length > 0) {
      detail.createEl("h4", { cls: "omcp-subsection-title", text: "Sub-projects" });
      const subRow = detail.createDiv({ cls: "omcp-chip-row" });
      for (const sub of brief.sub_projects) {
        const chip = subRow.createEl("button", {
          cls: "omcp-chip omcp-chip-link",
          text: `${sub.name} (${sub.open_tasks_count} open)`
        });
        chip.addEventListener("click", () => {
          this.selectedProjectId = sub.id;
          this.loadProjectBrief(sub.id, brief.space.id);
        });
      }
    }
    detail.createEl("h4", {
      cls: "omcp-subsection-title",
      text: `Open Tasks (${brief.active_tasks.length})`
    });
    if (brief.active_tasks.length === 0) {
      detail.createDiv({ cls: "omcp-empty", text: "No open tasks in this project." });
    } else {
      for (const t of brief.active_tasks) {
        const row = detail.createDiv({ cls: "omcp-list-row" });
        row.createSpan({ cls: "omcp-row-title", text: `[${t.status}] ${t.title}` });
        row.createSpan({ cls: `omcp-prio-pill omcp-prio-pill-${t.priority}`, text: t.priority });
      }
    }
    detail.createEl("h4", {
      cls: "omcp-subsection-title",
      text: `Scratchpads (~${brief.total_scratchpad_tokens} tokens)`
    });
    const combined = [...brief.pinned_scratchpads];
    for (const r of brief.recent_scratchpads) {
      if (!combined.some((c) => c.id === r.id)) {
        combined.push(r);
      }
    }
    if (combined.length === 0) {
      detail.createDiv({ cls: "omcp-empty", text: "No scratchpad entries in this project." });
    } else {
      for (const pad of combined) {
        this.renderScratchpadItem(detail, pad, `${brief.space.slug}/${brief.project.slug}`);
      }
    }
  }
  renderScratchpadItem(container, pad, projectPathSlug) {
    const card = container.createDiv({ cls: "omcp-pad-card" });
    const top = card.createDiv({ cls: "omcp-pad-top" });
    const titleBtn = top.createEl("button", {
      cls: "omcp-link-title",
      text: `${pad.pin ? "\uD83D\uDCCC " : ""}${pad.title}`
    });
    const badges = top.createDiv({ cls: "omcp-row-meta" });
    badges.createSpan({ cls: "omcp-badge", text: pad.kind });
    badges.createSpan({ cls: "omcp-badge omcp-badge-muted", text: `${pad.token_estimate} tok` });
    const pinBtn = badges.createEl("button", {
      cls: "omcp-btn-xs",
      text: pad.pin ? "Unpin" : "Pin"
    });
    pinBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => c.pinScratchpad(pad.id, !pad.pin)).then(() => this.plugin.refreshAllViews());
    });
    const promoteBtn = badges.createEl("button", {
      cls: "omcp-btn-xs",
      text: "Promote"
    });
    promoteBtn.addEventListener("click", () => {
      const folderPrefix = projectPathSlug ? `Spaces/${projectPathSlug}` : "Notes";
      const destPath = `${folderPrefix}/${slugifyFilename(pad.title)}.md`;
      this.plugin.ensureClient().then((c) => c.promoteScratchpad(pad.id, destPath)).then(async (res) => {
        const outPath = res.promoted_note_path ?? destPath;
        new import_obsidian4.Notice(`Promoted scratchpad to ${outPath}`);
        await this.plugin.refreshAllViews();
        await this.app.workspace.openLinkText(outPath, "", false);
      }).catch((err) => {
        new import_obsidian4.Notice(`Promote failed: ${err instanceof Error ? err.message : String(err)}`);
      });
    });
    if (pad.note_refs.length > 0) {
      const refsRow = card.createDiv({ cls: "omcp-chip-row" });
      for (const nr of pad.note_refs) {
        const refBtn = refsRow.createEl("button", {
          cls: "omcp-chip omcp-chip-link",
          text: `\uD83D\uDCC4 ${formatNoteRefLabel(nr)}`,
          attr: { title: `Open ${nr}` }
        });
        refBtn.addEventListener("click", () => {
          this.app.workspace.openLinkText(nr, "", false);
        });
      }
    }
    const bodySlot = card.createDiv({ cls: "omcp-pad-body" });
    const renderBody = (full) => {
      bodySlot.empty();
      if (!full)
        return;
      bodySlot.createEl("pre", { cls: "omcp-pad-pre", text: full.body });
    };
    const cached = this.expandedScratchpads.get(pad.id);
    if (cached)
      renderBody(cached);
    titleBtn.addEventListener("click", () => {
      if (this.expandedScratchpads.has(pad.id)) {
        this.expandedScratchpads.delete(pad.id);
        renderBody(undefined);
        return;
      }
      bodySlot.empty();
      bodySlot.createDiv({ cls: "omcp-muted-note", text: "Loading scratchpad body..." });
      this.plugin.ensureClient().then((c) => c.readScratchpad(pad.id)).then((res) => {
        if (res.scratchpad) {
          this.expandedScratchpads.set(pad.id, res.scratchpad);
          renderBody(res.scratchpad);
        }
      }).catch((err) => {
        bodySlot.empty();
        bodySlot.createDiv({
          cls: "omcp-error-banner",
          text: err instanceof Error ? err.message : String(err)
        });
      });
    });
  }
  renderRemindersTab(container) {
    const actionsRow = container.createDiv({ cls: "omcp-subtoolbar" });
    const addBtn = actionsRow.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ New Reminder"
    });
    addBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => {
        const activeFile = this.app.workspace.getActiveFile()?.path;
        new CreateReminderModal(this.app, c, this.spaces, this.projects, activeFile, () => this.plugin.refreshAllViews()).open();
      });
    });
    const active = this.reminders.filter((r) => !r.deleted && r.status !== "dismissed");
    const archived = this.reminders.filter((r) => !r.deleted && r.status === "dismissed");
    container.createEl("h3", { cls: "omcp-section-title", text: `Active Reminders (${active.length})` });
    if (active.length === 0) {
      container.createDiv({ cls: "omcp-empty", text: "No active reminders." });
    } else {
      for (const rem of active) {
        this.renderReminderRow(container, rem);
      }
    }
    if (archived.length > 0) {
      container.createEl("h3", {
        cls: "omcp-section-title",
        text: `Dismissed (${archived.length})`
      });
      for (const rem of archived.slice(0, 15)) {
        this.renderReminderRow(container, rem);
      }
    }
  }
  renderReminderRow(container, rem) {
    const row = container.createDiv({ cls: "omcp-list-row" });
    const main = row.createDiv({ cls: "omcp-row-main" });
    main.createDiv({ cls: "omcp-row-title", text: rem.message });
    const meta = main.createDiv({ cls: "omcp-row-meta" });
    meta.createSpan({ cls: "omcp-badge", text: rem.status });
    meta.createSpan({ cls: "omcp-badge omcp-badge-muted", text: rem.trigger.trigger_type });
    if (rem.next_fire_at_ms) {
      meta.createSpan({
        cls: "omcp-chip",
        text: new Date(rem.next_fire_at_ms).toLocaleString()
      });
    }
    if (rem.note_ref) {
      const link = meta.createEl("button", {
        cls: "omcp-chip omcp-chip-link",
        text: `\uD83D\uDCC4 ${formatNoteRefLabel(rem.note_ref)}`,
        attr: { title: `Open ${rem.note_ref}` }
      });
      link.addEventListener("click", () => {
        this.app.workspace.openLinkText(rem.note_ref, "", false);
      });
    }
    const acts = row.createDiv({ cls: "omcp-row-actions" });
    if (rem.status !== "dismissed") {
      const snooze15 = acts.createEl("button", { cls: "omcp-btn-xs", text: "+15m" });
      snooze15.addEventListener("click", () => {
        this.plugin.ensureClient().then((c) => c.snoozeReminder(rem.id, 15)).then(() => this.plugin.refreshAllViews());
      });
      const snooze60 = acts.createEl("button", { cls: "omcp-btn-xs", text: "+1h" });
      snooze60.addEventListener("click", () => {
        this.plugin.ensureClient().then((c) => c.snoozeReminder(rem.id, 60)).then(() => this.plugin.refreshAllViews());
      });
      const dismissBtn = acts.createEl("button", { cls: "omcp-btn-xs", text: "Dismiss" });
      dismissBtn.addEventListener("click", () => {
        this.plugin.ensureClient().then((c) => c.dismissReminder(rem.id)).then(() => this.plugin.refreshAllViews());
      });
    }
    const delBtn = acts.createEl("button", { cls: "omcp-btn-xs omcp-btn-danger", text: "✕" });
    delBtn.addEventListener("click", () => {
      this.plugin.ensureClient().then((c) => c.deleteReminder(rem.id)).then(() => this.plugin.refreshAllViews());
    });
  }
  async loadProjectBrief(projectId, spaceId) {
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.projectBrief({ project: projectId, space: spaceId });
      this.projectBrief = res.brief ?? null;
      this.render();
    } catch (err) {
      new import_obsidian4.Notice(`Failed to load project brief: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async transitionTask(taskId, status) {
    try {
      const client = await this.plugin.ensureClient();
      await client.transitionTask(taskId, status);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian4.Notice(`Task update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}

// src/views/graph_view.ts
var import_obsidian5 = require("obsidian");
var VIEW_TYPE_GRAPH = "obsidian-mcp-graph";
var SVG_NS = "http://www.w3.org/2000/svg";

class GraphExplorerView extends import_obsidian5.ItemView {
  plugin;
  mode = "hubs";
  targetPath = "";
  hops = 1;
  filterText = "";
  graphData = null;
  layoutNodes = [];
  layoutEdges = [];
  topHubIds = new Set;
  adjacency = new Map;
  edgeBindings = [];
  nodeBindings = [];
  baseViewBox = { x: -320, y: -210, width: 640, height: 420 };
  pan = { x: 0, y: 0, scale: 1 };
  hoveredId = null;
  selectedId = null;
  errorMessage = null;
  isLoading = false;
  panRafId = null;
  filterDebounceTimer = null;
  constructor(leaf, plugin) {
    super(leaf);
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE_GRAPH;
  }
  getDisplayText() {
    return "MCP Graph Explorer";
  }
  getIcon() {
    return "git-fork";
  }
  async openCenter(path, hops = 1) {
    this.mode = "neighborhood";
    this.targetPath = path;
    this.hops = Math.max(1, Math.min(3, hops));
    this.selectedId = path;
    await this.refresh();
  }
  async onOpen() {
    this.addAction("refresh-cw", "Refresh graph", () => {
      this.refresh();
    });
    const active = this.app.workspace.getActiveFile()?.path;
    if (active) {
      this.targetPath = active;
    }
    await this.refresh();
  }
  async onClose() {
    if (this.panRafId !== null) {
      window.cancelAnimationFrame(this.panRafId);
      this.panRafId = null;
    }
    if (this.filterDebounceTimer !== null) {
      clearTimeout(this.filterDebounceTimer);
      this.filterDebounceTimer = null;
    }
    this.edgeBindings = [];
    this.nodeBindings = [];
    this.contentEl.empty();
  }
  async refresh() {
    if (this.isLoading)
      return;
    this.isLoading = true;
    this.errorMessage = null;
    try {
      const client = await this.plugin.ensureClient();
      if (this.mode === "neighborhood") {
        const active = this.targetPath.trim() || this.app.workspace.getActiveFile()?.path || "";
        if (!active) {
          this.mode = "hubs";
        } else {
          this.targetPath = active;
        }
      }
      if (this.mode === "neighborhood") {
        this.graphData = await client.queryGraph({
          query: "neighborhood",
          path: this.targetPath,
          hops: this.hops,
          limit: 120
        });
      } else {
        this.graphData = await client.queryGraph({
          query: this.mode,
          limit: this.mode === "hubs" ? 60 : 100
        });
      }
      this.rebuildLayout();
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
    }
  }
  rebuildLayout() {
    this.layoutNodes = [];
    this.layoutEdges = [];
    this.topHubIds.clear();
    this.adjacency.clear();
    this.pan = { x: 0, y: 0, scale: 1 };
    if (!this.graphData)
      return;
    const rawNodes = [];
    const rawEdges = [];
    if (this.mode === "neighborhood" && this.graphData.neighborhood) {
      for (const n of this.graphData.neighborhood.nodes) {
        rawNodes.push({
          id: n.rel_path,
          label: n.rel_path.split("/").pop()?.replace(/\.md$/i, "") ?? n.rel_path,
          in_degree: n.in_degree,
          out_degree: n.out_degree,
          total_degree: n.in_degree + n.out_degree,
          hop: n.hop
        });
      }
      for (const e of this.graphData.neighborhood.edges) {
        rawEdges.push({ from: e.from, to: e.to });
      }
    } else if (this.mode === "hubs" && this.graphData.hubs) {
      for (const h of this.graphData.hubs) {
        rawNodes.push({
          id: h.rel_path,
          label: h.rel_path.split("/").pop()?.replace(/\.md$/i, "") ?? h.rel_path,
          in_degree: h.in_degree,
          out_degree: h.out_degree,
          total_degree: h.total_degree
        });
      }
      const sorted = [...rawNodes].sort((a, b) => (b.total_degree ?? 0) - (a.total_degree ?? 0));
      for (let i = 1;i < Math.min(sorted.length, 10); i++) {
        rawEdges.push({ from: sorted[0].id, to: sorted[i].id });
      }
    }
    const res = computeGraphLayout(rawNodes, rawEdges);
    this.layoutNodes = res.nodes;
    this.layoutEdges = res.edges;
    this.baseViewBox = res.viewBox;
    this.topHubIds = new Set([...this.layoutNodes].sort((a, b) => (b.total_degree ?? 0) - (a.total_degree ?? 0)).slice(0, 8).map((n) => n.id));
    for (const e of this.layoutEdges) {
      let fromSet = this.adjacency.get(e.from);
      if (!fromSet) {
        fromSet = new Set;
        this.adjacency.set(e.from, fromSet);
      }
      fromSet.add(e.to);
      let toSet = this.adjacency.get(e.to);
      if (!toSet) {
        toSet = new Set;
        this.adjacency.set(e.to, toSet);
      }
      toSet.add(e.from);
    }
  }
  render() {
    if (this.panRafId !== null) {
      window.cancelAnimationFrame(this.panRafId);
      this.panRafId = null;
    }
    if (this.filterDebounceTimer !== null) {
      clearTimeout(this.filterDebounceTimer);
      this.filterDebounceTimer = null;
    }
    this.edgeBindings = [];
    this.nodeBindings = [];
    const root = this.contentEl;
    root.empty();
    root.addClass("omcp-root", "omcp-graph-root");
    const header = root.createDiv({ cls: "omcp-toolbar" });
    const titleWrap = header.createDiv({ cls: "omcp-toolbar-title" });
    titleWrap.createSpan({ cls: "omcp-title-text", text: "Knowledge Graph" });
    const conn = this.plugin.getConnectionSummary();
    titleWrap.createSpan({
      cls: conn.mode === "remote" ? "omcp-badge omcp-badge-remote" : "omcp-badge omcp-badge-local",
      text: conn.pillText,
      attr: { title: conn.tooltip }
    });
    if (this.graphData) {
      let badgeText = "";
      if (this.mode === "hubs") {
        badgeText = `${this.graphData.hubs?.length ?? 0} of ${this.graphData.total_count ?? 0} hubs`;
      } else if (this.mode === "neighborhood") {
        badgeText = `${this.layoutNodes.length} nodes, ${this.layoutEdges.length} edges`;
      } else if (this.mode === "orphans") {
        badgeText = `${this.graphData.total_count ?? this.graphData.orphans?.length ?? 0} orphans`;
      } else {
        badgeText = `${this.graphData.total_count ?? this.graphData.unresolved?.length ?? 0} unresolved`;
      }
      titleWrap.createSpan({ cls: "omcp-badge omcp-badge-muted", text: badgeText });
    }
    const controls = header.createDiv({ cls: "omcp-toolbar-controls" });
    const modeSel = controls.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["hubs", "Top Hubs"],
      ["neighborhood", "Neighborhood"],
      ["orphans", "Orphans"],
      ["unresolved", "Unresolved Links"]
    ]) {
      const opt = modeSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    modeSel.value = this.mode;
    modeSel.addEventListener("change", () => {
      this.mode = modeSel.value;
      this.refresh();
    });
    if (this.mode === "neighborhood") {
      const pathInput = controls.createEl("input", {
        cls: "omcp-input",
        attr: { type: "text", placeholder: "Note path..." }
      });
      pathInput.value = this.targetPath;
      pathInput.addEventListener("change", () => {
        this.targetPath = pathInput.value.trim();
        this.refresh();
      });
      const activeBtn = controls.createEl("button", { cls: "omcp-btn", text: "Active Note" });
      activeBtn.addEventListener("click", () => {
        const cur = this.app.workspace.getActiveFile()?.path;
        if (cur) {
          this.targetPath = cur;
          this.refresh();
        }
      });
      const hopsSel = controls.createEl("select", { cls: "omcp-select" });
      for (const h of [1, 2, 3]) {
        const opt = hopsSel.createEl("option", { value: String(h), text: `${h} hop` });
        opt.value = String(h);
      }
      hopsSel.value = String(this.hops);
      hopsSel.addEventListener("change", () => {
        this.hops = Number.parseInt(hopsSel.value, 10) || 1;
        this.refresh();
      });
    }
    const filterInput = controls.createEl("input", {
      cls: "omcp-input",
      attr: { type: "search", placeholder: "Filter..." }
    });
    filterInput.value = this.filterText;
    const zoomInBtn = controls.createEl("button", { cls: "omcp-btn", text: "+" });
    const zoomOutBtn = controls.createEl("button", { cls: "omcp-btn", text: "−" });
    const fitBtn = controls.createEl("button", { cls: "omcp-btn", text: "Fit" });
    const refreshBtn = controls.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Refresh" });
    refreshBtn.addEventListener("click", () => void this.refresh());
    if (this.errorMessage) {
      root.createDiv({ cls: "omcp-error-banner", text: `Graph error: ${this.errorMessage}` });
    }
    const body = root.createDiv({ cls: "omcp-graph-body" });
    if (this.mode === "orphans" || this.mode === "unresolved") {
      this.renderListMode(body);
      filterInput.addEventListener("input", () => {
        this.filterText = filterInput.value;
        if (this.filterDebounceTimer !== null) {
          clearTimeout(this.filterDebounceTimer);
        }
        this.filterDebounceTimer = setTimeout(() => {
          this.filterDebounceTimer = null;
          this.renderListMode(body);
        }, 100);
      });
      zoomInBtn.disabled = true;
      zoomOutBtn.disabled = true;
      fitBtn.disabled = true;
      return;
    }
    const canvasWrap = body.createDiv({ cls: "omcp-graph-canvas-wrap" });
    const sidebar = body.createDiv({ cls: "omcp-graph-sidebar" });
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("class", "omcp-graph-svg");
    canvasWrap.appendChild(svg);
    this.buildSvgScene(svg, sidebar);
    this.applyViewBox(svg);
    this.updateSvgVisualState();
    this.renderNodeSidebar(sidebar);
    filterInput.addEventListener("input", () => {
      this.filterText = filterInput.value;
      if (this.filterDebounceTimer !== null) {
        clearTimeout(this.filterDebounceTimer);
      }
      this.filterDebounceTimer = setTimeout(() => {
        this.filterDebounceTimer = null;
        this.updateSvgVisualState();
      }, 100);
    });
    zoomInBtn.addEventListener("click", () => {
      this.pan.scale = Math.min(4, this.pan.scale * 1.25);
      this.applyViewBox(svg);
    });
    zoomOutBtn.addEventListener("click", () => {
      this.pan.scale = Math.max(0.25, this.pan.scale / 1.25);
      this.applyViewBox(svg);
    });
    fitBtn.addEventListener("click", () => {
      this.pan = { x: 0, y: 0, scale: 1 };
      this.applyViewBox(svg);
    });
    svg.addEventListener("wheel", (ev) => {
      ev.preventDefault();
      const factor = ev.deltaY < 0 ? 1.12 : 1 / 1.12;
      this.pan.scale = Math.max(0.25, Math.min(4, this.pan.scale * factor));
      this.applyViewBox(svg);
    });
    let dragging = false;
    let dragStart = { x: 0, y: 0 };
    svg.addEventListener("mousedown", (ev) => {
      if (ev.target === svg) {
        dragging = true;
        dragStart = { x: ev.clientX, y: ev.clientY };
      }
    });
    svg.addEventListener("mousemove", (ev) => {
      if (!dragging)
        return;
      const dx = (ev.clientX - dragStart.x) / this.pan.scale;
      const dy = (ev.clientY - dragStart.y) / this.pan.scale;
      dragStart = { x: ev.clientX, y: ev.clientY };
      this.pan.x += dx;
      this.pan.y += dy;
      if (this.panRafId === null) {
        this.panRafId = window.requestAnimationFrame(() => {
          this.panRafId = null;
          this.applyViewBox(svg);
        });
      }
    });
    const stopDrag = () => {
      if (!dragging)
        return;
      dragging = false;
      if (this.panRafId !== null) {
        window.cancelAnimationFrame(this.panRafId);
        this.panRafId = null;
        this.applyViewBox(svg);
      }
    };
    svg.addEventListener("mouseup", stopDrag);
    svg.addEventListener("mouseleave", stopDrag);
  }
  applyViewBox(svg) {
    const vw = this.baseViewBox.width / this.pan.scale;
    const vh = this.baseViewBox.height / this.pan.scale;
    const cx = this.baseViewBox.x + this.baseViewBox.width / 2 - this.pan.x;
    const cy = this.baseViewBox.y + this.baseViewBox.height / 2 - this.pan.y;
    svg.setAttribute("viewBox", `${cx - vw / 2} ${cy - vh / 2} ${vw} ${vh}`);
  }
  buildSvgScene(svg, sidebar) {
    while (svg.firstChild)
      svg.removeChild(svg.firstChild);
    this.edgeBindings = [];
    this.nodeBindings = [];
    const byId = new Map(this.layoutNodes.map((n) => [n.id, n]));
    const svgEl = (tag, attrs) => {
      const el = document.createElementNS(SVG_NS, tag);
      for (const [k, v] of Object.entries(attrs)) {
        el.setAttribute(k, String(v));
      }
      return el;
    };
    for (const e of this.layoutEdges) {
      const a = byId.get(e.from);
      const b = byId.get(e.to);
      if (!a || !b)
        continue;
      const line = svgEl("line", {
        x1: a.x.toFixed(1),
        y1: a.y.toFixed(1),
        x2: b.x.toFixed(1),
        y2: b.y.toFixed(1),
        class: "omcp-edge",
        "stroke-opacity": "0.45"
      });
      svg.appendChild(line);
      this.edgeBindings.push({ edge: e, el: line });
    }
    for (const n of this.layoutNodes) {
      const radius = Math.max(6, Math.min(18, 6 + Math.sqrt(n.total_degree ?? 1) * 1.9));
      const g = svgEl("g", {
        class: "omcp-node",
        opacity: "1"
      });
      const circle = svgEl("circle", {
        cx: n.x.toFixed(1),
        cy: n.y.toFixed(1),
        r: radius.toFixed(1),
        class: n.hop === 0 ? "omcp-node-circle omcp-node-center" : "omcp-node-circle"
      });
      g.appendChild(circle);
      const labelEl = svgEl("text", {
        x: n.x.toFixed(1),
        y: (n.y - radius - 5).toFixed(1),
        "text-anchor": "middle",
        class: "omcp-node-label"
      });
      labelEl.textContent = n.label ?? n.id;
      labelEl.style.display = "none";
      g.appendChild(labelEl);
      g.addEventListener("mouseenter", () => {
        if (this.hoveredId !== n.id) {
          this.hoveredId = n.id;
          this.updateSvgVisualState();
        }
      });
      g.addEventListener("mouseleave", () => {
        if (this.hoveredId === n.id) {
          this.hoveredId = null;
          this.updateSvgVisualState();
        }
      });
      g.addEventListener("click", (ev) => {
        ev.stopPropagation();
        this.selectedId = n.id;
        this.updateSvgVisualState();
        this.renderNodeSidebar(sidebar);
      });
      g.addEventListener("dblclick", () => {
        this.app.workspace.openLinkText(n.id, "", false);
      });
      svg.appendChild(g);
      this.nodeBindings.push({ node: n, g, labelEl });
    }
  }
  updateSvgVisualState() {
    const q = this.filterText.trim().toLowerCase();
    const focus = this.hoveredId || this.selectedId;
    const neighbors = focus ? this.adjacency.get(focus) : undefined;
    for (const { edge, el } of this.edgeBindings) {
      const highlight = Boolean(focus && (edge.from === focus || edge.to === focus));
      el.setAttribute("class", highlight ? "omcp-edge omcp-edge-active" : "omcp-edge");
      el.setAttribute("stroke-opacity", focus ? highlight ? "0.95" : "0.18" : "0.45");
    }
    for (const { node, g, labelEl } of this.nodeBindings) {
      const matchesFilter = !q || node.id.toLowerCase().includes(q);
      const inNeighborhood = !focus || node.id === focus || Boolean(neighbors?.has(node.id));
      const dimmed = !inNeighborhood || Boolean(q) && !matchesFilter;
      const isSelected = node.hop === 0 || node.id === this.selectedId;
      g.setAttribute("class", isSelected ? "omcp-node omcp-node-selected" : "omcp-node");
      g.setAttribute("opacity", dimmed ? "0.25" : "1");
      const showLabel = node.id === this.hoveredId || node.id === this.selectedId || node.hop === 0 || this.topHubIds.has(node.id) || Boolean(q) && matchesFilter;
      labelEl.style.display = showLabel ? "" : "none";
    }
  }
  renderNodeSidebar(sidebar) {
    sidebar.empty();
    const target = this.selectedId ? this.layoutNodes.find((n) => n.id === this.selectedId) : this.layoutNodes[0];
    if (!target) {
      sidebar.createDiv({ cls: "omcp-empty", text: "Click a node to inspect connections." });
      return;
    }
    sidebar.createEl("h4", { cls: "omcp-subsection-title", text: target.label ?? target.id });
    sidebar.createDiv({ cls: "omcp-muted-note", text: target.id });
    const stats = sidebar.createDiv({ cls: "omcp-chip-row" });
    stats.createSpan({ cls: "omcp-badge", text: `In: ${target.in_degree ?? 0}` });
    stats.createSpan({ cls: "omcp-badge", text: `Out: ${target.out_degree ?? 0}` });
    stats.createSpan({ cls: "omcp-badge omcp-badge-muted", text: `Total: ${target.total_degree ?? 0}` });
    const btnCol = sidebar.createDiv({ cls: "omcp-sidebar-actions" });
    const openBtn = btnCol.createEl("button", { cls: "omcp-btn omcp-btn-primary", text: "Open Note" });
    openBtn.addEventListener("click", () => {
      this.app.workspace.openLinkText(target.id, "", false);
    });
    const centerBtn = btnCol.createEl("button", { cls: "omcp-btn", text: "Center Neighborhood" });
    centerBtn.addEventListener("click", () => {
      this.openCenter(target.id, this.hops);
    });
  }
  renderListMode(container) {
    container.empty();
    const panel = container.createDiv({ cls: "omcp-panel omcp-full-panel" });
    const q = this.filterText.trim().toLowerCase();
    if (this.mode === "orphans") {
      const items = (this.graphData?.orphans ?? []).filter((p) => !q || p.toLowerCase().includes(q));
      if (items.length === 0) {
        panel.createDiv({ cls: "omcp-empty", text: "No orphan notes match the current filter." });
        return;
      }
      for (const relPath of items) {
        const row = panel.createDiv({ cls: "omcp-list-row" });
        const link = row.createEl("button", { cls: "omcp-link-title", text: relPath });
        link.addEventListener("click", () => {
          this.app.workspace.openLinkText(relPath, "", false);
        });
      }
      return;
    }
    const unresolved = (this.graphData?.unresolved ?? []).filter((u) => !q || u.source_path.toLowerCase().includes(q) || u.target.toLowerCase().includes(q));
    if (unresolved.length === 0) {
      panel.createDiv({ cls: "omcp-empty", text: "No unresolved wikilinks found." });
      return;
    }
    for (const u of unresolved) {
      const row = panel.createDiv({ cls: "omcp-list-row" });
      const main = row.createDiv({ cls: "omcp-row-main" });
      const titleLine = main.createDiv({ cls: "omcp-row-title" });
      const srcBtn = titleLine.createEl("button", {
        cls: "omcp-link-title",
        text: `${u.source_path}:${u.line}`
      });
      srcBtn.addEventListener("click", () => {
        this.app.workspace.openLinkText(u.source_path, "", false);
      });
      titleLine.createSpan({ cls: "omcp-muted-note", text: ` → [[${u.target}]]` });
      if (u.suggestions && u.suggestions.length > 0) {
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        meta.createSpan({ cls: "omcp-muted-note", text: "Suggested:" });
        for (const s of u.suggestions.slice(0, 3)) {
          const sugBtn = meta.createEl("button", {
            cls: "omcp-chip omcp-chip-link",
            text: `${s.rel_path} (${Math.round(s.score * 100)}%)`
          });
          sugBtn.addEventListener("click", () => {
            this.app.workspace.openLinkText(s.rel_path, "", false);
          });
        }
      }
    }
  }
}

// src/views/kanban_view.ts
var import_obsidian6 = require("obsidian");
var VIEW_TYPE_KANBAN = "obsidian-mcp-kanban";
var COLUMNS = [
  { status: "todo", label: "Todo", cls: "omcp-col-todo", icon: "circle" },
  { status: "in_progress", label: "In Progress", cls: "omcp-col-progress", icon: "circle-dot" },
  { status: "blocked", label: "Blocked", cls: "omcp-col-blocked", icon: "alert-circle" },
  { status: "done", label: "Done", cls: "omcp-col-done", icon: "check-circle-2" }
];
var CANCELLED_COLUMN = {
  status: "cancelled",
  label: "Cancelled",
  cls: "omcp-col-cancelled",
  icon: "x-circle"
};
var PRIORITY_LABELS = {
  urgent: "Urgent",
  high: "High",
  medium: "Medium",
  low: "Low"
};
var STATUS_LABELS = {
  todo: "Todo",
  in_progress: "In Progress",
  blocked: "Blocked",
  done: "Done",
  cancelled: "Cancelled"
};

class KanbanBoardView extends import_obsidian6.ItemView {
  plugin;
  filter = {
    spaceId: "",
    projectId: "",
    priority: "",
    search: "",
    showCancelled: false,
    tags: [],
    tagMatch: "any",
    untaggedOnly: false
  };
  density = "comfortable";
  groupBy = "status";
  activeQuickAddKey = null;
  spaces = [];
  projects = [];
  tasks = [];
  taskIndex = new Map;
  activeTimerBindings = [];
  searchDebounceTimer = null;
  draggedTaskId = null;
  draggedSourceTag = null;
  isLoading = false;
  pendingRefresh = false;
  errorMessage = null;
  constructor(leaf, plugin) {
    super(leaf);
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE_KANBAN;
  }
  getDisplayText() {
    return "MCP Kanban Board";
  }
  getIcon() {
    return "kanban-square";
  }
  async setFilter(opts) {
    if (opts.space !== undefined) {
      this.filter.spaceId = opts.space;
    }
    if (opts.project !== undefined) {
      this.filter.projectId = opts.project;
    }
    await this.refresh();
  }
  async onOpen() {
    this.addAction("refresh-cw", "Refresh board", () => {
      this.refresh();
    });
    this.addAction("plus", "New task", () => {
      this.openTaskModal();
    });
    this.registerInterval(window.setInterval(() => {
      this.tickActiveTimers();
    }, 1000));
    await this.refresh();
  }
  async onClose() {
    this.pendingRefresh = false;
    if (this.searchDebounceTimer !== null) {
      clearTimeout(this.searchDebounceTimer);
      this.searchDebounceTimer = null;
    }
    this.activeTimerBindings = [];
    this.contentEl.empty();
  }
  async refresh() {
    if (this.isLoading) {
      this.pendingRefresh = true;
      return;
    }
    this.isLoading = true;
    this.pendingRefresh = false;
    this.errorMessage = null;
    try {
      const client = await this.plugin.ensureClient();
      const [spacesRes, projectsRes, tasksRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false }),
        client.listTasks({ limit: 300 })
      ]);
      this.spaces = spacesRes.spaces ?? [];
      this.projects = projectsRes.projects ?? [];
      this.tasks = tasksRes.tasks ?? [];
      this.rebuildTaskIndex();
      this.normalizeFilters();
    } catch (err) {
      this.errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      this.isLoading = false;
      this.render();
      if (this.pendingRefresh) {
        this.pendingRefresh = false;
        this.refresh();
      }
    }
  }
  rebuildTaskIndex() {
    this.taskIndex.clear();
    for (const t of this.tasks) {
      const normalizedTags = normalizeTaskTags(t.tags);
      const haystack = `${t.title} ${t.description ?? ""} ${t.note_ref ?? ""} ${t.tags.join(" ")}`.toLowerCase();
      this.taskIndex.set(t.id, {
        haystack,
        normalizedTags,
        normalizedTagSet: new Set(normalizedTags)
      });
    }
  }
  normalizeFilters() {
    if (this.filter.spaceId) {
      const match = this.spaces.find((s) => s.id === this.filter.spaceId || s.slug === this.filter.spaceId);
      this.filter.spaceId = match ? match.id : "";
    }
    if (this.filter.projectId) {
      const match = this.projects.find((p) => p.id === this.filter.projectId || p.slug === this.filter.projectId);
      if (match) {
        this.filter.projectId = match.id;
        if (!this.filter.spaceId) {
          this.filter.spaceId = match.space_id;
        }
      } else {
        this.filter.projectId = "";
      }
    }
    this.filter.tags = normalizeTaskTags(this.filter.tags);
    this.pruneStaleTagFilters();
  }
  pruneStaleTagFilters() {
    const scopedTasks = this.projectScopedTasksForTags();
    if (this.filter.tags.length > 0) {
      const validTags = new Set(collectTaskTagsWithCounts(scopedTasks).map((item) => item.tag));
      this.filter.tags = this.filter.tags.filter((tag) => validTags.has(tag));
      if (this.filter.tags.length < 2) {
        this.filter.tagMatch = "any";
      }
    }
    if (this.filter.untaggedOnly) {
      const hasUntagged = scopedTasks.some((t) => (this.taskIndex.get(t.id)?.normalizedTags.length ?? normalizeTaskTags(t.tags).length) === 0);
      if (!hasUntagged) {
        this.filter.untaggedOnly = false;
      }
    }
  }
  hasActiveFilters() {
    return Boolean(this.filter.spaceId || this.filter.projectId || this.filter.priority || this.filter.search.trim() || this.filter.tags.length > 0 || this.filter.untaggedOnly);
  }
  totalBoardTaskCount() {
    return this.tasks.filter((t) => !t.deleted && (this.filter.showCancelled || t.status !== "cancelled")).length;
  }
  formatTaskCountText(visibleCount) {
    const total = this.totalBoardTaskCount();
    if (this.hasActiveFilters()) {
      return `${visibleCount} / ${total}`;
    }
    return `${visibleCount} ${visibleCount === 1 ? "task" : "tasks"}`;
  }
  scopedTagNames(spaceId, projectId) {
    const scoped = this.tasks.filter((t) => {
      if (t.deleted)
        return false;
      if (projectId)
        return t.project_id === projectId;
      if (spaceId)
        return t.space_id === spaceId;
      return true;
    });
    return collectTaskTagsWithCounts(scoped).map((item) => item.tag);
  }
  toggleTagFilter(rawTag) {
    const tag = normalizeTag(rawTag);
    if (!tag)
      return;
    this.filter.untaggedOnly = false;
    if (this.filter.tags.includes(tag)) {
      this.filter.tags = this.filter.tags.filter((t) => t !== tag);
    } else {
      this.filter.tags = [...this.filter.tags, tag];
    }
    this.render();
  }
  tickActiveTimers() {
    if (this.activeTimerBindings.length === 0) {
      return;
    }
    const now = Date.now();
    for (const { task, textEl } of this.activeTimerBindings) {
      textEl.textContent = formatDurationSecs(effectiveActiveSecs(task, now));
    }
  }
  projectScopedTasksForTags() {
    return this.tasks.filter((t) => {
      if (t.deleted)
        return false;
      if (!this.filter.showCancelled && t.status === "cancelled")
        return false;
      if (this.filter.spaceId && t.space_id !== this.filter.spaceId)
        return false;
      if (this.filter.projectId && t.project_id !== this.filter.projectId)
        return false;
      if (this.filter.priority && t.priority !== this.filter.priority)
        return false;
      return true;
    });
  }
  filteredTasks() {
    const q = this.filter.search.trim().toLowerCase();
    const selectedTags = this.filter.tags;
    const hasTagFilter = !this.filter.untaggedOnly && selectedTags.length > 0;
    const matchAll = this.filter.tagMatch === "all";
    return this.tasks.filter((t) => {
      if (t.deleted)
        return false;
      if (!this.filter.showCancelled && t.status === "cancelled")
        return false;
      if (this.filter.spaceId && t.space_id !== this.filter.spaceId)
        return false;
      if (this.filter.projectId && t.project_id !== this.filter.projectId)
        return false;
      if (this.filter.priority && t.priority !== this.filter.priority)
        return false;
      const indexed = this.taskIndex.get(t.id);
      if (q) {
        const hay = indexed ? indexed.haystack : `${t.title} ${t.description ?? ""} ${t.note_ref ?? ""} ${t.tags.join(" ")}`.toLowerCase();
        if (!hay.includes(q))
          return false;
      }
      if (this.filter.untaggedOnly) {
        const tagCount = indexed ? indexed.normalizedTags.length : normalizeTaskTags(t.tags).length;
        if (tagCount !== 0)
          return false;
      } else if (hasTagFilter) {
        const tagSet = indexed ? indexed.normalizedTagSet : new Set(normalizeTaskTags(t.tags));
        if (matchAll) {
          for (const tag of selectedTags) {
            if (!tagSet.has(tag))
              return false;
          }
        } else {
          let anyMatch = false;
          for (const tag of selectedTags) {
            if (tagSet.has(tag)) {
              anyMatch = true;
              break;
            }
          }
          if (!anyMatch)
            return false;
        }
      }
      return true;
    });
  }
  captureScrollState(boardEl) {
    const board = boardEl ?? this.contentEl.querySelector(".omcp-board");
    const columnScrollTops = new Map;
    if (!board) {
      return { boardScrollLeft: 0, columnScrollTops };
    }
    board.querySelectorAll(".omcp-col[data-col-key]").forEach((col) => {
      const colKey = col.getAttribute("data-col-key");
      const listEl = col.querySelector(".omcp-col-list");
      if (colKey && listEl) {
        columnScrollTops.set(colKey, listEl.scrollTop);
      }
    });
    return {
      boardScrollLeft: board.scrollLeft,
      columnScrollTops
    };
  }
  restoreScrollState(boardEl, state) {
    boardEl.scrollLeft = state.boardScrollLeft;
    if (state.columnScrollTops.size === 0)
      return;
    const colByKey = new Map;
    boardEl.querySelectorAll(".omcp-col[data-col-key]").forEach((col) => {
      const colKey = col.getAttribute("data-col-key");
      if (colKey) {
        colByKey.set(colKey, col);
      }
    });
    for (const [colKey, scrollTop] of state.columnScrollTops) {
      const col = colByKey.get(colKey);
      if (!col)
        continue;
      const listEl = col.querySelector(".omcp-col-list");
      if (listEl) {
        listEl.scrollTop = scrollTop;
      }
    }
  }
  render() {
    if (this.searchDebounceTimer !== null) {
      clearTimeout(this.searchDebounceTimer);
      this.searchDebounceTimer = null;
    }
    this.activeTimerBindings = [];
    const root = this.contentEl;
    const savedScroll = this.captureScrollState();
    root.empty();
    root.addClass("omcp-root", "omcp-kanban-root");
    const projectLabels = buildProjectHierarchyLabels(this.spaces, this.projects);
    const spaceById = new Map(this.spaces.map((s) => [s.id, s]));
    const header = root.createDiv({ cls: "omcp-kanban-header" });
    const headerLeft = header.createDiv({ cls: "omcp-kanban-header-left" });
    headerLeft.createSpan({ cls: "omcp-kanban-title", text: "Kanban" });
    const conn = this.plugin.getConnectionSummary();
    const cleanConnText = conn.pillText.replace(/^[\u{1F300}-\u{1FAFF}\uFE0F\s]+/u, "").trim();
    const connPill = headerLeft.createSpan({
      cls: conn.mode === "remote" ? "omcp-conn-pill omcp-conn-pill-remote" : "omcp-conn-pill omcp-conn-pill-local",
      attr: { title: conn.tooltip }
    });
    connPill.createSpan({ cls: "omcp-dot" });
    connPill.createSpan({ cls: "omcp-conn-pill-text", text: cleanConnText || conn.pillText });
    const visibleTasks = this.filteredTasks();
    const countBadge = headerLeft.createSpan({
      cls: "omcp-kanban-count",
      text: this.formatTaskCountText(visibleTasks.length)
    });
    const headerRight = header.createDiv({ cls: "omcp-kanban-header-right" });
    const groupSeg = headerRight.createDiv({
      cls: "omcp-segmented",
      attr: {
        role: "group",
        "aria-label": "Group columns",
        title: "Group columns by status or tag"
      }
    });
    const statusGroupBtn = groupSeg.createEl("button", {
      cls: this.groupBy === "status" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Status",
      attr: { type: "button", title: "Group columns by status or tag" }
    });
    const tagGroupBtn = groupSeg.createEl("button", {
      cls: this.groupBy === "tag" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Tags",
      attr: { type: "button", title: "Group columns by status or tag" }
    });
    statusGroupBtn.addEventListener("click", () => {
      if (this.groupBy === "status")
        return;
      this.groupBy = "status";
      this.activeQuickAddKey = null;
      this.render();
    });
    tagGroupBtn.addEventListener("click", () => {
      if (this.groupBy === "tag")
        return;
      this.groupBy = "tag";
      this.activeQuickAddKey = null;
      this.render();
    });
    const densitySeg = headerRight.createDiv({
      cls: "omcp-segmented",
      attr: { role: "group", "aria-label": "Board density" }
    });
    const comfortableBtn = densitySeg.createEl("button", {
      cls: this.density === "comfortable" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Comfortable",
      attr: { type: "button", title: "Comfortable card density" }
    });
    const compactBtn = densitySeg.createEl("button", {
      cls: this.density === "compact" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
      text: "Compact",
      attr: { type: "button", title: "Compact card density" }
    });
    const addSpaceBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-subtle",
      text: "+ Space",
      attr: { type: "button" }
    });
    addSpaceBtn.addEventListener("click", () => this.openSpaceModal());
    const addProjBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-subtle",
      text: "+ Project",
      attr: { type: "button" }
    });
    addProjBtn.addEventListener("click", () => this.openProjectModal());
    const syncBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-icon",
      attr: {
        type: "button",
        title: "Sync Markdown projections",
        "aria-label": "Sync Markdown projections"
      }
    });
    import_obsidian6.setIcon(syncBtn, "refresh-cw");
    syncBtn.addEventListener("click", () => {
      this.handleSync();
    });
    const refreshBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-icon",
      attr: {
        type: "button",
        title: "Refresh board",
        "aria-label": "Refresh board"
      }
    });
    import_obsidian6.setIcon(refreshBtn, "rotate-cw");
    refreshBtn.addEventListener("click", () => {
      this.refresh();
    });
    const addTaskBtn = headerRight.createEl("button", {
      cls: "omcp-btn omcp-btn-primary",
      text: "+ Task",
      attr: { type: "button" }
    });
    addTaskBtn.addEventListener("click", () => this.openTaskModal());
    const filterBar = root.createDiv({ cls: "omcp-kanban-filters" });
    const searchWrap = filterBar.createDiv({ cls: "omcp-search-wrap" });
    const searchIcon = searchWrap.createSpan({ cls: "omcp-search-icon" });
    import_obsidian6.setIcon(searchIcon, "search");
    const searchInput = searchWrap.createEl("input", {
      cls: "omcp-input omcp-search-field",
      attr: { type: "search", placeholder: "Filter tasks..." }
    });
    searchInput.value = this.filter.search;
    const spaceSel = filterBar.createEl("select", { cls: "omcp-select" });
    spaceSel.createEl("option", { value: "", text: "All Spaces" }).value = "";
    for (const sp of this.spaces) {
      spaceSel.createEl("option", { value: sp.id, text: sp.name }).value = sp.id;
    }
    spaceSel.value = this.filter.spaceId;
    spaceSel.addEventListener("change", () => {
      this.filter.spaceId = spaceSel.value;
      if (this.filter.projectId && this.projects.find((p) => p.id === this.filter.projectId)?.space_id !== this.filter.spaceId) {
        this.filter.projectId = "";
      }
      this.pruneStaleTagFilters();
      this.render();
    });
    const projSel = filterBar.createEl("select", { cls: "omcp-select" });
    projSel.createEl("option", { value: "", text: "All Projects" }).value = "";
    for (const p of this.projects) {
      if (!this.filter.spaceId || p.space_id === this.filter.spaceId) {
        projSel.createEl("option", {
          value: p.id,
          text: projectLabels.get(p.id) ?? p.name
        }).value = p.id;
      }
    }
    projSel.value = this.filter.projectId;
    projSel.addEventListener("change", () => {
      this.filter.projectId = projSel.value;
      this.pruneStaleTagFilters();
      this.render();
    });
    const prioSel = filterBar.createEl("select", { cls: "omcp-select" });
    for (const [val, label] of [
      ["", "All Priorities"],
      ["urgent", "Urgent"],
      ["high", "High"],
      ["medium", "Medium"],
      ["low", "Low"]
    ]) {
      prioSel.createEl("option", { value: val, text: label }).value = val;
    }
    prioSel.value = this.filter.priority;
    prioSel.addEventListener("change", () => {
      this.filter.priority = prioSel.value;
      this.pruneStaleTagFilters();
      this.render();
    });
    const cancelBtn = filterBar.createEl("button", {
      cls: this.filter.showCancelled ? "omcp-filter-pill is-active" : "omcp-filter-pill",
      text: "Cancelled",
      attr: { type: "button", title: "Toggle cancelled column" }
    });
    cancelBtn.addEventListener("click", () => {
      this.filter.showCancelled = !this.filter.showCancelled;
      this.render();
    });
    const clearBtn = filterBar.createEl("button", {
      cls: this.hasActiveFilters() ? "omcp-btn-clear" : "omcp-btn-clear is-hidden",
      text: "Clear",
      attr: { type: "button", title: "Clear active filters" }
    });
    clearBtn.addEventListener("click", () => {
      this.filter.spaceId = "";
      this.filter.projectId = "";
      this.filter.priority = "";
      this.filter.search = "";
      this.filter.tags = [];
      this.filter.tagMatch = "any";
      this.filter.untaggedOnly = false;
      this.render();
    });
    this.renderTagBar(root);
    if (this.errorMessage) {
      const errBanner = root.createDiv({ cls: "omcp-error-banner" });
      errBanner.createSpan({ text: `MCP Error: ${this.errorMessage}` });
      const retryBtn = errBanner.createEl("button", {
        cls: "omcp-btn",
        text: "Reconnect",
        attr: { type: "button" }
      });
      retryBtn.addEventListener("click", () => {
        this.plugin.reconnectClient().then(() => this.refresh());
      });
    }
    const boardClasses = ["omcp-board"];
    if (this.filter.showCancelled)
      boardClasses.push("omcp-board-has-cancelled");
    if (this.density === "compact")
      boardClasses.push("omcp-board-compact");
    const boardEl = root.createDiv({ cls: boardClasses.join(" ") });
    const setDensity = (next) => {
      if (this.density === next)
        return;
      this.density = next;
      comfortableBtn.toggleClass("is-active", next === "comfortable");
      compactBtn.toggleClass("is-active", next === "compact");
      boardEl.toggleClass("omcp-board-compact", next === "compact");
    };
    comfortableBtn.addEventListener("click", () => setDensity("comfortable"));
    compactBtn.addEventListener("click", () => setDensity("compact"));
    searchInput.addEventListener("input", () => {
      this.filter.search = searchInput.value;
      if (this.searchDebounceTimer !== null) {
        clearTimeout(this.searchDebounceTimer);
      }
      this.searchDebounceTimer = setTimeout(() => {
        this.searchDebounceTimer = null;
        const visible = this.filteredTasks();
        countBadge.textContent = this.formatTaskCountText(visible.length);
        clearBtn.toggleClass("is-hidden", !this.hasActiveFilters());
        this.renderColumns(boardEl, spaceById, projectLabels, visible);
      }, 120);
    });
    this.renderColumns(boardEl, spaceById, projectLabels, visibleTasks, savedScroll);
  }
  renderTagBar(root) {
    const hasProjectFilter = Boolean(this.filter.projectId);
    const hasActiveTagFilter = this.filter.tags.length > 0 || this.filter.untaggedOnly;
    if (!hasProjectFilter && !hasActiveTagFilter) {
      return;
    }
    const scopedTasks = this.projectScopedTasksForTags();
    const tagCounts = collectTaskTagsWithCounts(scopedTasks);
    const untaggedCount = scopedTasks.filter((t) => (this.taskIndex.get(t.id)?.normalizedTags.length ?? normalizeTaskTags(t.tags).length) === 0).length;
    const countByTag = new Map(tagCounts.map((item) => [item.tag, item.count]));
    const displayTags = hasProjectFilter ? [...tagCounts] : this.filter.tags.filter((tag) => countByTag.has(tag)).map((tag) => ({ tag, count: countByTag.get(tag) ?? 0 }));
    const shouldShow = displayTags.length > 0 || hasProjectFilter && untaggedCount > 0 || this.filter.untaggedOnly;
    if (!shouldShow) {
      return;
    }
    const tagBar = root.createDiv({ cls: "omcp-kanban-tagbar" });
    const tagLabel = tagBar.createSpan({
      cls: "omcp-tagbar-label",
      attr: { title: "Filter by tag" }
    });
    import_obsidian6.setIcon(tagLabel, "tag");
    if (this.filter.tags.length >= 2 && !this.filter.untaggedOnly) {
      const matchSeg = tagBar.createDiv({
        cls: "omcp-segmented omcp-tag-match-seg",
        attr: { role: "group", "aria-label": "Tag filter match mode" }
      });
      const anyBtn = matchSeg.createEl("button", {
        cls: this.filter.tagMatch === "any" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
        text: "Any",
        attr: { type: "button", title: "Match any selected tag (OR)" }
      });
      const allBtn = matchSeg.createEl("button", {
        cls: this.filter.tagMatch === "all" ? "omcp-segmented-btn is-active" : "omcp-segmented-btn",
        text: "All",
        attr: { type: "button", title: "Match all selected tags (AND)" }
      });
      anyBtn.addEventListener("click", () => {
        if (this.filter.tagMatch === "any")
          return;
        this.filter.tagMatch = "any";
        this.render();
      });
      allBtn.addEventListener("click", () => {
        if (this.filter.tagMatch === "all")
          return;
        this.filter.tagMatch = "all";
        this.render();
      });
    }
    for (const { tag, count } of displayTags) {
      const active = !this.filter.untaggedOnly && this.filter.tags.includes(tag);
      const pill = tagBar.createEl("button", {
        cls: active ? "omcp-tag-filter-pill is-active" : "omcp-tag-filter-pill",
        attr: {
          type: "button",
          title: active ? `Remove #${tag} filter` : `Filter by #${tag}`,
          "aria-pressed": String(active)
        }
      });
      pill.createSpan({ text: `#${tag}` });
      pill.createSpan({ cls: "omcp-tag-filter-count", text: String(count) });
      pill.addEventListener("click", () => {
        this.toggleTagFilter(tag);
      });
    }
    if (hasProjectFilter && untaggedCount > 0 || this.filter.untaggedOnly) {
      const untaggedPill = tagBar.createEl("button", {
        cls: this.filter.untaggedOnly ? "omcp-tag-filter-pill omcp-tag-filter-untagged is-active" : "omcp-tag-filter-pill omcp-tag-filter-untagged",
        attr: {
          type: "button",
          title: "Filter tasks with no tags",
          "aria-pressed": String(this.filter.untaggedOnly)
        }
      });
      untaggedPill.createSpan({ text: "Untagged" });
      untaggedPill.createSpan({ cls: "omcp-tag-filter-count", text: String(untaggedCount) });
      untaggedPill.addEventListener("click", () => {
        this.filter.untaggedOnly = !this.filter.untaggedOnly;
        if (this.filter.untaggedOnly) {
          this.filter.tags = [];
        }
        this.render();
      });
    }
  }
  renderColumns(boardEl, spaceById, projectLabels, visible, preservedScroll) {
    const scrollState = preservedScroll ?? this.captureScrollState(boardEl);
    this.activeTimerBindings = [];
    boardEl.empty();
    const nowMs = Date.now();
    if (this.groupBy === "tag") {
      this.renderTagColumns(boardEl, visible, spaceById, projectLabels, nowMs);
    } else {
      this.renderStatusColumns(boardEl, visible, spaceById, projectLabels, nowMs);
    }
    this.restoreScrollState(boardEl, scrollState);
  }
  renderStatusColumns(boardEl, visible, spaceById, projectLabels, nowMs) {
    const activeColumns = this.filter.showCancelled ? [...COLUMNS, CANCELLED_COLUMN] : COLUMNS;
    for (const col of activeColumns) {
      const colKey = `status:${col.status}`;
      const colTasks = sortKanbanTasks(visible.filter((t) => t.status === col.status), col.status);
      const colEl = boardEl.createDiv({ cls: `omcp-col ${col.cls}` });
      colEl.setAttr("data-col-key", colKey);
      colEl.setAttr("data-status", col.status);
      const colHeader = colEl.createDiv({ cls: "omcp-col-header" });
      const headerLeft = colHeader.createDiv({ cls: "omcp-col-header-left" });
      const colIcon = headerLeft.createSpan({ cls: "omcp-col-icon" });
      import_obsidian6.setIcon(colIcon, col.icon);
      headerLeft.createSpan({ cls: "omcp-col-title", text: col.label });
      headerLeft.createSpan({ cls: "omcp-col-count", text: String(colTasks.length) });
      if (col.status !== "cancelled") {
        const addBtn = colHeader.createEl("button", {
          cls: "omcp-col-add-btn",
          attr: {
            type: "button",
            title: `Add task to ${col.label}`,
            "aria-label": `Add task to ${col.label}`
          }
        });
        import_obsidian6.setIcon(addBtn, "plus");
        addBtn.addEventListener("click", () => {
          this.openColumnQuickAdd(colEl, colHeader, colKey, col.status, null, true);
        });
      }
      if (this.activeQuickAddKey === colKey) {
        this.openColumnQuickAdd(colEl, colHeader, colKey, col.status, null, false);
      }
      const listEl = colEl.createDiv({ cls: "omcp-col-list" });
      this.wireStatusDropZone(colEl, col.status);
      if (colTasks.length === 0) {
        listEl.createDiv({ cls: "omcp-empty-col", text: "Drop tasks here" });
      } else {
        for (const task of colTasks) {
          this.renderCard(listEl, task, spaceById, projectLabels, nowMs, null);
        }
      }
      if (col.status === "todo") {
        const footerEl = listEl.createDiv({ cls: "omcp-col-footer" });
        const footerBtn = footerEl.createEl("button", {
          cls: "omcp-col-footer-add",
          attr: { type: "button" }
        });
        const plusEl = footerBtn.createSpan({ cls: "omcp-col-footer-icon" });
        import_obsidian6.setIcon(plusEl, "plus");
        footerBtn.createSpan({ text: "Add task" });
        footerBtn.addEventListener("click", () => {
          listEl.scrollTop = 0;
          this.openColumnQuickAdd(colEl, colHeader, colKey, "todo", null, true);
        });
      }
    }
  }
  renderTagColumns(boardEl, visible, spaceById, projectLabels, nowMs) {
    const sortTagGroup = (tasks) => {
      const active = [];
      const completed = [];
      for (const t of tasks) {
        if (t.status === "done" || t.status === "cancelled") {
          completed.push(t);
        } else {
          active.push(t);
        }
      }
      return [...sortKanbanTasks(active, "todo"), ...sortKanbanTasks(completed, "done")];
    };
    const tasksByTag = new Map;
    const untaggedTasks = [];
    for (const t of visible) {
      const tags = this.taskIndex.get(t.id)?.normalizedTags ?? normalizeTaskTags(t.tags);
      if (tags.length === 0) {
        untaggedTasks.push(t);
      } else {
        for (const tag of tags) {
          let bucket = tasksByTag.get(tag);
          if (!bucket) {
            bucket = [];
            tasksByTag.set(tag, bucket);
          }
          bucket.push(t);
        }
      }
    }
    let tagNames;
    if (this.filter.untaggedOnly) {
      tagNames = [];
    } else if (this.filter.tags.length > 0) {
      tagNames = [...this.filter.tags].sort((a, b) => {
        const diff = (tasksByTag.get(b)?.length ?? 0) - (tasksByTag.get(a)?.length ?? 0);
        return diff !== 0 ? diff : a.localeCompare(b);
      });
    } else {
      tagNames = Array.from(tasksByTag.keys()).sort((a, b) => {
        const diff = (tasksByTag.get(b)?.length ?? 0) - (tasksByTag.get(a)?.length ?? 0);
        return diff !== 0 ? diff : a.localeCompare(b);
      });
    }
    const includeUntagged = this.filter.untaggedOnly || this.filter.tags.length === 0 && (untaggedTasks.length > 0 || tagNames.length === 0);
    const tagColumns = tagNames.map((tag) => ({
      key: `tag:${tag}`,
      tag,
      label: `#${tag}`,
      icon: "tag",
      cls: "omcp-col-tag",
      tasks: sortTagGroup(tasksByTag.get(tag) ?? [])
    }));
    if (includeUntagged) {
      tagColumns.push({
        key: "tag:__untagged__",
        tag: null,
        label: "Untagged",
        icon: "inbox",
        cls: "omcp-col-untagged",
        tasks: sortTagGroup(untaggedTasks)
      });
    }
    for (const col of tagColumns) {
      const colEl = boardEl.createDiv({ cls: `omcp-col ${col.cls}` });
      colEl.setAttr("data-col-key", col.key);
      const colHeader = colEl.createDiv({ cls: "omcp-col-header" });
      const headerLeft = colHeader.createDiv({ cls: "omcp-col-header-left" });
      const colIcon = headerLeft.createSpan({ cls: "omcp-col-icon" });
      import_obsidian6.setIcon(colIcon, col.icon);
      headerLeft.createSpan({ cls: "omcp-col-title", text: col.label });
      headerLeft.createSpan({ cls: "omcp-col-count", text: String(col.tasks.length) });
      const addBtn = colHeader.createEl("button", {
        cls: "omcp-col-add-btn",
        attr: {
          type: "button",
          title: col.tag ? `Add task with #${col.tag}` : "Add untagged task",
          "aria-label": col.tag ? `Add task with #${col.tag}` : "Add untagged task"
        }
      });
      import_obsidian6.setIcon(addBtn, "plus");
      addBtn.addEventListener("click", () => {
        this.openColumnQuickAdd(colEl, colHeader, col.key, "todo", col.tag, true);
      });
      if (this.activeQuickAddKey === col.key) {
        this.openColumnQuickAdd(colEl, colHeader, col.key, "todo", col.tag, false);
      }
      const listEl = colEl.createDiv({ cls: "omcp-col-list" });
      this.wireTagDropZone(colEl, col.tag);
      if (col.tasks.length === 0) {
        listEl.createDiv({ cls: "omcp-empty-col", text: "Drop tasks here" });
      } else {
        for (const task of col.tasks) {
          this.renderCard(listEl, task, spaceById, projectLabels, nowMs, col.tag);
        }
      }
    }
  }
  openColumnQuickAdd(colEl, colHeader, colKey, status, columnTag, focusInput) {
    this.activeQuickAddKey = colKey;
    const existing = colEl.querySelector(".omcp-quick-add");
    if (existing) {
      const existingInput = existing.querySelector("input");
      if (existingInput && focusInput) {
        existingInput.focus();
      }
      return;
    }
    const quickRow = document.createElement("div");
    quickRow.className = "omcp-quick-add";
    colHeader.after(quickRow);
    const quickInput = quickRow.createEl("input", {
      cls: "omcp-input omcp-quick-add-input",
      attr: {
        type: "text",
        placeholder: "Task title (optional #tags, Enter to add)..."
      }
    });
    let submitting = false;
    quickInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        this.activeQuickAddKey = null;
        quickRow.remove();
        return;
      }
      if (ev.key === "Enter" && quickInput.value.trim().length > 0 && !submitting) {
        ev.preventDefault();
        submitting = true;
        const rawInput = quickInput.value.trim();
        quickInput.disabled = true;
        this.handleQuickAdd(rawInput, status, columnTag, quickInput, () => {
          submitting = false;
        });
      }
    });
    quickInput.addEventListener("blur", () => {
      if (!submitting && quickInput.value.trim().length === 0) {
        if (this.activeQuickAddKey === colKey) {
          this.activeQuickAddKey = null;
        }
        quickRow.remove();
      }
    });
    if (focusInput) {
      quickInput.focus();
    }
  }
  wireStatusDropZone(colEl, targetStatus) {
    colEl.addEventListener("dragover", (ev) => {
      ev.preventDefault();
      if (ev.dataTransfer) {
        ev.dataTransfer.dropEffect = "move";
      }
      colEl.addClass("omcp-col-dragover");
    });
    colEl.addEventListener("dragleave", (ev) => {
      if (!colEl.contains(ev.relatedTarget)) {
        colEl.removeClass("omcp-col-dragover");
      }
    });
    colEl.addEventListener("drop", (ev) => {
      ev.preventDefault();
      colEl.removeClass("omcp-col-dragover");
      const taskId = ev.dataTransfer?.getData("text/plain") || this.draggedTaskId;
      this.draggedTaskId = null;
      this.draggedSourceTag = null;
      if (!taskId)
        return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task || task.status === targetStatus)
        return;
      this.handleTransition(taskId, targetStatus);
    });
  }
  wireTagDropZone(colEl, targetTag) {
    colEl.addEventListener("dragover", (ev) => {
      ev.preventDefault();
      if (ev.dataTransfer) {
        ev.dataTransfer.dropEffect = "move";
      }
      colEl.addClass("omcp-col-dragover");
    });
    colEl.addEventListener("dragleave", (ev) => {
      if (!colEl.contains(ev.relatedTarget)) {
        colEl.removeClass("omcp-col-dragover");
      }
    });
    colEl.addEventListener("drop", (ev) => {
      ev.preventDefault();
      colEl.removeClass("omcp-col-dragover");
      const taskId = ev.dataTransfer?.getData("text/plain") || this.draggedTaskId;
      const sourceTag = this.draggedSourceTag;
      this.draggedTaskId = null;
      this.draggedSourceTag = null;
      if (!taskId)
        return;
      if (sourceTag === targetTag)
        return;
      const task = this.tasks.find((t) => t.id === taskId);
      if (!task)
        return;
      const currentNormalized = normalizeTaskTags(task.tags);
      const nextTags = computeTagTransition(currentNormalized, sourceTag, targetTag);
      if (nextTags.length === currentNormalized.length && nextTags.every((t, i) => t === currentNormalized[i])) {
        return;
      }
      this.handleUpdateTags(taskId, nextTags);
    });
  }
  createQuickActionBtn(parent, iconName, title, extraCls, onClick) {
    const btn = parent.createEl("button", {
      cls: extraCls ? `omcp-icon-btn ${extraCls}` : "omcp-icon-btn",
      attr: { type: "button", title, "aria-label": title }
    });
    import_obsidian6.setIcon(btn, iconName);
    btn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      onClick();
    });
    return btn;
  }
  renderCard(listEl, task, spaceById, projectLabels, nowMs, sourceTag) {
    const statusCls = task.status === "done" || task.status === "cancelled" ? " omcp-card-done" : task.status === "in_progress" ? " omcp-card-active" : "";
    const card = listEl.createDiv({ cls: `omcp-card${statusCls}` });
    card.draggable = true;
    card.setAttr("data-task-id", task.id);
    card.addEventListener("dragstart", (ev) => {
      this.draggedTaskId = task.id;
      this.draggedSourceTag = sourceTag;
      card.addClass("omcp-card-dragging");
      if (ev.dataTransfer) {
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", task.id);
      }
    });
    card.addEventListener("dragend", () => {
      this.draggedTaskId = null;
      this.draggedSourceTag = null;
      card.removeClass("omcp-card-dragging");
    });
    card.addEventListener("dblclick", (ev) => {
      if (ev.target?.closest("button"))
        return;
      this.openTaskModal(task);
    });
    const topRow = card.createDiv({ cls: "omcp-card-top" });
    const topLeft = topRow.createDiv({ cls: "omcp-card-top-left" });
    const prioBadge = topLeft.createSpan({
      cls: `omcp-prio-badge omcp-prio-badge-${task.priority}`
    });
    prioBadge.createSpan({ cls: "omcp-prio-dot" });
    prioBadge.createSpan({ cls: "omcp-prio-label", text: PRIORITY_LABELS[task.priority] });
    if (task.project_id && !this.filter.projectId) {
      const label = projectLabels.get(task.project_id) ?? task.project_id;
      topLeft.createSpan({
        cls: "omcp-card-context",
        text: label,
        attr: { title: label }
      });
    } else if (task.space_id && !this.filter.spaceId) {
      const sName = spaceById.get(task.space_id)?.name ?? task.space_id;
      topLeft.createSpan({
        cls: "omcp-card-context",
        text: sName,
        attr: { title: sName }
      });
    }
    const activeSecs = effectiveActiveSecs(task, nowMs);
    if (task.status === "in_progress" || activeSecs > 0) {
      const timerEl = topRow.createSpan({
        cls: task.status === "in_progress" ? "omcp-timer omcp-timer-live" : "omcp-timer"
      });
      if (task.status === "in_progress") {
        timerEl.setAttr("data-timer-task-id", task.id);
        timerEl.createSpan({ cls: "omcp-timer-dot" });
      } else {
        const clockIcon = timerEl.createSpan({ cls: "omcp-timer-icon" });
        import_obsidian6.setIcon(clockIcon, "clock");
      }
      const textEl = timerEl.createSpan({
        cls: "omcp-timer-text",
        text: formatDurationSecs(activeSecs)
      });
      if (task.status === "in_progress") {
        this.activeTimerBindings.push({ task, textEl });
      }
    }
    card.createDiv({
      cls: "omcp-card-title",
      text: task.title,
      attr: { title: task.title }
    });
    if (task.description && task.description.trim().length > 0) {
      const descEl = card.createDiv({
        cls: "omcp-card-desc",
        attr: { title: task.description }
      });
      for (const seg of splitInlineCodeSegments(task.description)) {
        if (seg.code) {
          descEl.createEl("code", { cls: "omcp-inline-code", text: seg.text });
        } else {
          descEl.appendText(seg.text);
        }
      }
    }
    const metaRow = card.createDiv({ cls: "omcp-card-meta" });
    if (this.groupBy === "tag") {
      const statusChip = metaRow.createSpan({
        cls: `omcp-card-status-chip omcp-card-status-${task.status}`,
        attr: { title: `Status: ${STATUS_LABELS[task.status]}` }
      });
      statusChip.createSpan({ cls: "omcp-card-status-dot" });
      statusChip.createSpan({ text: STATUS_LABELS[task.status] });
    }
    const due = formatDueLabel(task.due_at_ms, nowMs);
    if (due) {
      const dueChip = metaRow.createSpan({
        cls: due.overdue ? "omcp-meta-chip omcp-meta-chip-danger" : "omcp-meta-chip omcp-meta-chip-warn"
      });
      const calIcon = dueChip.createSpan({ cls: "omcp-meta-icon" });
      import_obsidian6.setIcon(calIcon, "calendar");
      dueChip.createSpan({ cls: "omcp-meta-label", text: due.text });
    }
    if (task.note_ref) {
      const noteBtn = metaRow.createEl("button", {
        cls: "omcp-meta-chip omcp-meta-chip-link",
        attr: { type: "button", title: `Open ${task.note_ref}` }
      });
      const noteIcon = noteBtn.createSpan({ cls: "omcp-meta-icon" });
      import_obsidian6.setIcon(noteIcon, "file-text");
      noteBtn.createSpan({ cls: "omcp-meta-label", text: formatNoteRefLabel(task.note_ref) });
      noteBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        this.app.workspace.openLinkText(task.note_ref, "", false);
      });
    }
    const taskTags = this.taskIndex.get(task.id)?.normalizedTags ?? normalizeTaskTags(task.tags);
    const { visible: visibleTags, overflow: overflowTags } = partitionVisibleTags(taskTags, 3);
    for (const tag of visibleTags) {
      const isTagActive = !this.filter.untaggedOnly && this.filter.tags.includes(tag);
      const tagBtn = metaRow.createEl("button", {
        cls: isTagActive ? "omcp-tag omcp-tag-clickable is-active" : "omcp-tag omcp-tag-clickable",
        text: `#${tag}`,
        attr: {
          type: "button",
          title: isTagActive ? `Remove #${tag} filter` : `Filter by #${tag}`
        }
      });
      tagBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        this.toggleTagFilter(tag);
      });
    }
    if (overflowTags.length > 0) {
      metaRow.createSpan({
        cls: "omcp-tag omcp-tag-overflow",
        text: `+${overflowTags.length}`,
        attr: { title: overflowTags.map((t) => `#${t}`).join(", ") }
      });
    }
    if (metaRow.childElementCount === 0) {
      metaRow.remove();
    }
    const quickActions = card.createDiv({ cls: "omcp-card-quick-actions" });
    if (task.status === "done" || task.status === "cancelled") {
      this.createQuickActionBtn(quickActions, "rotate-ccw", "Reopen to Todo", "", () => {
        this.handleTransition(task.id, "todo");
      });
    } else if (task.status === "in_progress") {
      this.createQuickActionBtn(quickActions, "pause", "Pause task", "", () => {
        this.handleTransition(task.id, "todo");
      });
      this.createQuickActionBtn(quickActions, "check", "Mark done", "omcp-icon-btn-success", () => {
        this.handleTransition(task.id, "done");
      });
    } else {
      this.createQuickActionBtn(quickActions, "play", "Start task timer", "", () => {
        this.handleTransition(task.id, "in_progress");
      });
      this.createQuickActionBtn(quickActions, "check", "Mark done", "omcp-icon-btn-success", () => {
        this.handleTransition(task.id, "done");
      });
    }
    if (task.status !== "cancelled") {
      this.createQuickActionBtn(quickActions, "clock", "Log +15m", "", () => {
        this.handleLogTime(task.id, 900);
      });
    }
    this.createQuickActionBtn(quickActions, "tag", "Manage tags", "", () => {
      this.openQuickTagModal(task);
    });
    this.createQuickActionBtn(quickActions, "pencil", "Edit task", "", () => {
      this.openTaskModal(task);
    });
    this.createQuickActionBtn(quickActions, "trash-2", "Delete task", "omcp-icon-btn-danger", () => {
      this.handleDelete(task.id);
    });
  }
  async handleQuickAdd(rawInput, status, columnTag, inputEl, onDone) {
    try {
      const parsed = parseQuickAddInput(rawInput);
      if (!parsed.title) {
        return;
      }
      const tags = normalizeTaskTags([
        ...parsed.tags,
        ...this.filter.tags,
        ...columnTag ? [columnTag] : []
      ]);
      const client = await this.plugin.ensureClient();
      await client.createTask({
        title: parsed.title,
        status,
        priority: this.filter.priority || "medium",
        space: this.filter.spaceId || undefined,
        project: this.filter.projectId || undefined,
        tags: tags.length > 0 ? tags : undefined
      });
      inputEl.value = "";
      this.activeQuickAddKey = null;
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Quick add failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      inputEl.disabled = false;
      onDone?.();
    }
  }
  async handleUpdateTags(taskId, tags) {
    try {
      const client = await this.plugin.ensureClient();
      await client.updateTask({ task_id: taskId, tags });
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Tag update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleTransition(taskId, status) {
    try {
      const client = await this.plugin.ensureClient();
      await client.transitionTask(taskId, status);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Task update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleLogTime(taskId, secs) {
    try {
      const client = await this.plugin.ensureClient();
      await client.logTime(taskId, secs);
      new import_obsidian6.Notice("Logged +15m to task.");
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Log time failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleDelete(taskId) {
    try {
      const client = await this.plugin.ensureClient();
      await client.deleteTask(taskId);
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Delete task failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async handleSync() {
    try {
      const client = await this.plugin.ensureClient();
      const res = await client.syncProjections();
      const sync = res.projection_sync;
      new import_obsidian6.Notice(sync ? `Synced: ${sync.reconciled_tasks} task(s) reconciled, ${sync.files_written} file(s) written.` : "Projections synced.");
      await this.plugin.refreshAllViews();
    } catch (err) {
      new import_obsidian6.Notice(`Sync failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  openTaskModal(existing) {
    this.plugin.ensureClient().then((client) => {
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateOrEditTaskModal(this.app, {
        client,
        spaces: this.spaces,
        projects: this.projects,
        existing,
        defaultSpaceId: this.filter.spaceId || undefined,
        defaultProjectId: this.filter.projectId || undefined,
        defaultNotePath: existing ? undefined : activeFile,
        defaultTags: !existing && !this.filter.untaggedOnly ? this.filter.tags : undefined,
        availableTags: this.scopedTagNames(existing?.space_id ?? (this.filter.spaceId || undefined), existing?.project_id ?? (this.filter.projectId || undefined)),
        onSaved: () => this.plugin.refreshAllViews()
      }).open();
    });
  }
  openQuickTagModal(task) {
    this.plugin.ensureClient().then((client) => {
      new QuickTagTaskModal(this.app, {
        client,
        task,
        availableTags: this.scopedTagNames(task.space_id ?? (this.filter.spaceId || undefined), task.project_id ?? (this.filter.projectId || undefined)),
        onSaved: () => this.plugin.refreshAllViews()
      }).open();
    });
  }
  openSpaceModal() {
    this.plugin.ensureClient().then((client) => {
      new CreateSpaceModal(this.app, client, () => this.plugin.refreshAllViews()).open();
    });
  }
  openProjectModal() {
    this.plugin.ensureClient().then((client) => {
      new CreateProjectModal(this.app, client, this.spaces, this.projects, this.filter.spaceId || undefined, () => this.plugin.refreshAllViews()).open();
    });
  }
}

// src/main.ts
class ObsidianMcpPlugin extends import_obsidian7.Plugin {
  settings = { ...DEFAULT_SETTINGS };
  client = null;
  statusBarEl = null;
  sidebarCardEl = null;
  cachedMirrorFileCount = null;
  activeTask = null;
  connectedVaultName = null;
  refreshDebounceTimer = null;
  mirrorDebounceTimer = null;
  reconnectTimer = null;
  workspaceIndicatorsRafId = null;
  lastStatusBarInputKey = null;
  lastStatusBarRenderKey = null;
  lastSidebarCardSig = null;
  lastBodyModeSig = null;
  mirrorInProgress = false;
  reconnectAttempts = 0;
  reconnecting = false;
  unloading = false;
  embedResizeController = null;
  async onload() {
    this.unloading = false;
    await this.loadSettings();
    this.registerView(VIEW_TYPE_KANBAN, (leaf) => new KanbanBoardView(leaf, this));
    this.registerView(VIEW_TYPE_DASHBOARD, (leaf) => new WorkspaceDashboardView(leaf, this));
    this.registerView(VIEW_TYPE_GRAPH, (leaf) => new GraphExplorerView(leaf, this));
    this.addRibbonIcon("kanban-square", "Open MCP Kanban Board", () => {
      this.activateKanban();
    });
    this.addRibbonIcon("layout-dashboard", "Open MCP Workspace Dashboard", () => {
      this.activateDashboard();
    });
    this.addRibbonIcon("git-fork", "Open MCP Knowledge Graph", () => {
      this.activateGraph();
    });
    this.addCommand({
      id: "open-kanban-board",
      name: "Open Kanban Board",
      icon: "kanban-square",
      callback: () => {
        this.activateKanban();
      }
    });
    this.addCommand({
      id: "open-workspace-dashboard",
      name: "Open Workspace Dashboard",
      icon: "layout-dashboard",
      callback: () => {
        this.activateDashboard();
      }
    });
    this.addCommand({
      id: "open-knowledge-graph",
      name: "Open Knowledge Graph",
      icon: "git-fork",
      callback: () => {
        this.activateGraph();
      }
    });
    this.addCommand({
      id: "new-task",
      name: "New Task",
      icon: "check-square",
      callback: () => {
        this.openQuickTaskModal();
      }
    });
    this.addCommand({
      id: "new-scratchpad-entry",
      name: "New Scratchpad Entry",
      icon: "sticky-note",
      callback: () => {
        this.openQuickScratchpadModal();
      }
    });
    this.addCommand({
      id: "new-reminder",
      name: "New Reminder",
      icon: "bell-plus",
      callback: () => {
        this.openQuickReminderModal();
      }
    });
    this.addCommand({
      id: "sync-projections",
      name: "Sync Markdown Boards",
      icon: "refresh-cw",
      callback: () => {
        this.runSyncProjections();
      }
    });
    this.addCommand({
      id: "pull-offline-mirror",
      name: "Pull Offline Vault Copy from Hub",
      icon: "download-cloud",
      callback: () => {
        this.pullOfflineMirror({ forceFull: false, quiet: false });
      }
    });
    this.addCommand({
      id: "graph-neighborhood-active-note",
      name: "Open Graph Neighborhood for Active Note",
      icon: "git-fork",
      checkCallback: (checking) => {
        const active = this.app.workspace.getActiveFile();
        if (!active)
          return false;
        if (!checking) {
          this.activateGraph(active.path);
        }
        return true;
      }
    });
    this.addSettingTab(new ObsidianMcpSettingTab(this.app, this));
    this.registerObsidianProtocolHandler("obsidian-mcp", (params) => {
      this.handleProtocolUri(params);
    });
    this.statusBarEl = this.addStatusBarItem();
    this.statusBarEl.addClass("omcp-statusbar");
    this.statusBarEl.addEventListener("click", () => {
      this.activateKanban();
    });
    this.updateStatusBar();
    this.registerInterval(window.setInterval(() => {
      this.updateStatusBar();
    }, 1000));
    this.app.workspace.onLayoutReady(() => {
      this.refreshMirrorSummaryCache();
      this.updateWorkspaceIndicators();
    });
    this.registerEvent(this.app.workspace.on("layout-change", () => this.scheduleWorkspaceIndicatorsUpdate()));
    this.registerEvent(this.app.workspace.on("active-leaf-change", () => this.scheduleWorkspaceIndicatorsUpdate()));
    this.embedResizeController = new EmbedResizeController({
      isEnabled: () => this.settings.enableEmbedDragResize
    });
    this.syncEmbedResizeEnabled();
    this.ensureClient().then(() => this.syncActiveTimerStatus()).then(() => {
      if (this.shouldAutoPullMirror()) {
        this.pullOfflineMirror({ quiet: true });
      }
    }).catch(() => {
      this.updateStatusBar();
    });
  }
  onunload() {
    this.unloading = true;
    this.clearReconnectTimer();
    if (this.workspaceIndicatorsRafId !== null) {
      cancelAnimationFrame(this.workspaceIndicatorsRafId);
      this.workspaceIndicatorsRafId = null;
    }
    document.body.classList.remove("omcp-mode-remote", "omcp-mode-local", "omcp-mode-offline");
    this.lastBodyModeSig = null;
    this.lastSidebarCardSig = null;
    this.lastStatusBarInputKey = null;
    this.lastStatusBarRenderKey = null;
    if (this.sidebarCardEl) {
      this.sidebarCardEl.remove();
      this.sidebarCardEl = null;
    }
    document.querySelectorAll(".omcp-sidebar-card, .omcp-workspace-banner, .omcp-leaf-badge").forEach((el) => el.remove());
    if (this.refreshDebounceTimer) {
      clearTimeout(this.refreshDebounceTimer);
      this.refreshDebounceTimer = null;
    }
    if (this.mirrorDebounceTimer) {
      clearTimeout(this.mirrorDebounceTimer);
      this.mirrorDebounceTimer = null;
    }
    if (this.embedResizeController) {
      this.embedResizeController.destroy();
      this.embedResizeController = null;
    }
    if (this.client) {
      const c = this.client;
      this.client = null;
      c.stop();
    }
  }
  async loadSettings() {
    const raw = await this.loadData();
    this.settings = { ...DEFAULT_SETTINGS, ...raw ?? {} };
    this.settings.pinnedServerPubkey = (this.settings.pinnedServerPubkey ?? "").trim().toLowerCase();
    if (!import_obsidian7.Platform.isDesktopApp) {
      this.settings.connectionMode = "remote";
    }
  }
  async saveSettings() {
    await this.saveData(this.settings);
    this.updateStatusBar();
    this.scheduleWorkspaceIndicatorsUpdate();
  }
  syncEmbedResizeEnabled() {
    this.embedResizeController?.setEnabled(this.settings.enableEmbedDragResize);
  }
  getVaultBasePath() {
    const adapter = this.app.vault.adapter;
    if (adapter instanceof import_obsidian7.FileSystemAdapter || typeof adapter.getBasePath === "function") {
      return adapter.getBasePath();
    }
    throw new Error("Obsidian MCP Workspace local stdio mode requires a desktop local filesystem vault.");
  }
  async ensureClient() {
    if (!this.client) {
      this.client = this.createClient();
    }
    if (this.client.getState() !== "connected") {
      await this.client.start();
      this.reconnectAttempts = 0;
    }
    return this.client;
  }
  isRemoteMode() {
    return !import_obsidian7.Platform.isDesktopApp || this.settings.connectionMode === "remote";
  }
  shouldAutoPullMirror() {
    return !this.unloading && this.isRemoteMode() && this.settings.offlineMirrorEnabled && this.settings.offlineMirrorAutoPull;
  }
  getMirrorManifestPath() {
    const dir = this.manifest.dir?.trim() || `${this.app.vault.configDir}/plugins/obsidian-mcp`;
    return `${dir}/mirror-manifest.json`;
  }
  async getMirrorSummary() {
    try {
      const m = await createObsidianMirrorFs(this.app.vault.adapter, this.getMirrorManifestPath()).readManifest();
      if (!m) {
        return null;
      }
      return {
        fileCount: Object.keys(m.files).length,
        lastSyncedAtMs: m.lastSyncedAtMs,
        vaultName: m.vaultName
      };
    } catch {
      return null;
    }
  }
  async refreshMirrorSummaryCache() {
    const s = await this.getMirrorSummary();
    this.cachedMirrorFileCount = s ? s.fileCount : null;
    this.updateWorkspaceIndicators();
  }
  async pullOfflineMirror(opts = {}) {
    if (!this.isRemoteMode()) {
      if (!opts.quiet) {
        new import_obsidian7.Notice("Offline Mirror is only available in Remote Hub mode.");
      }
      return null;
    }
    if (!this.settings.remoteUrl.trim()) {
      if (!opts.quiet) {
        new import_obsidian7.Notice("Configure your Remote MCP server URL first.");
      }
      return null;
    }
    if (this.mirrorInProgress) {
      if (!opts.quiet) {
        new import_obsidian7.Notice("Offline mirror sync is already running.");
      }
      return null;
    }
    this.mirrorInProgress = true;
    this.updateStatusBar();
    this.updateWorkspaceIndicators();
    let report = null;
    try {
      const client = await this.ensureClient();
      const fs = createObsidianMirrorFs(this.app.vault.adapter, this.getMirrorManifestPath());
      report = await pullVaultMirror(client, fs, {
        remoteUrl: this.settings.remoteUrl.trim(),
        includeMedia: this.settings.offlineMirrorIncludeMedia,
        deleteRemovedFiles: this.settings.offlineMirrorDeleteRemoved,
        forceFull: opts.forceFull ?? false
      });
      if (!opts.quiet) {
        if (report.mode === "noop") {
          new import_obsidian7.Notice(`Offline mirror up to date (${report.totalTrackedFiles} files).`, 4000);
        } else {
          new import_obsidian7.Notice(`Offline mirror (${report.mode}): pulled ${report.pulled}, adopted ${report.adopted}, deleted ${report.deleted} (${(report.durationMs / 1000).toFixed(1)}s).`, 5000);
        }
        if (report.conflicts.length > 0) {
          new import_obsidian7.Notice(`Offline mirror preserved ${report.conflicts.length} local edit(s) as backup copy / kept on disk.`, 8000);
        }
        if (report.errors.length > 0) {
          new import_obsidian7.Notice(`Offline mirror had ${report.errors.length} error(s): ${report.errors[0].path} — ${report.errors[0].message}`, 8000);
        }
      } else if (report.pulled > 0 || report.deleted > 0 || report.conflicts.length > 0) {
        new import_obsidian7.Notice(`Offline mirror synced: +${report.pulled} / -${report.deleted}${report.conflicts.length ? ` (${report.conflicts.length} conflict(s) preserved)` : ""}.`, 5000);
      }
      return report;
    } catch (err) {
      if (!opts.quiet) {
        new import_obsidian7.Notice(`Offline mirror sync failed: ${err instanceof Error ? err.message : String(err)}`, 7000);
      }
      return null;
    } finally {
      this.mirrorInProgress = false;
      if (report) {
        this.cachedMirrorFileCount = report.totalTrackedFiles;
      }
      this.updateStatusBar();
      this.updateWorkspaceIndicators();
    }
  }
  getConnectionSummary() {
    const mode = !import_obsidian7.Platform.isDesktopApp || this.settings.connectionMode === "remote" ? "remote" : "local";
    const vaultName = this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : undefined);
    return formatConnectionBadge({
      mode,
      remoteUrl: this.settings.remoteUrl,
      state: this.client?.getState() ?? "disconnected",
      vaultName,
      serverKeyId: this.client?.getVerifiedServerKeyId(),
      serverIdentityPinned: this.client?.isServerIdentityPinned()
    });
  }
  setConnectedVaultName(name) {
    const normalized = name?.trim() || null;
    if (this.connectedVaultName === normalized)
      return;
    this.connectedVaultName = normalized;
    this.updateStatusBar();
    this.updateWorkspaceIndicators();
  }
  async reconnectClient() {
    this.reconnecting = true;
    this.clearReconnectTimer();
    this.connectedVaultName = null;
    try {
      if (this.client) {
        await this.client.stop();
        this.client = null;
      }
      this.reconnectAttempts = 0;
      this.updateStatusBar();
      return await this.ensureClient();
    } finally {
      this.reconnecting = false;
    }
  }
  clearReconnectTimer() {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }
  createClient() {
    const useRemote = !import_obsidian7.Platform.isDesktopApp || this.settings.connectionMode === "remote";
    const client = useRemote ? new McpHttpClient({
      serverUrl: this.settings.remoteUrl,
      authToken: this.settings.remoteToken,
      pinnedServerPubkey: this.settings.pinnedServerPubkey
    }) : new McpStdioClient({
      binaryPath: this.settings.binaryPath,
      vaultPath: this.getVaultBasePath(),
      autoSyncProjections: this.settings.autoSyncProjections,
      modelDir: this.settings.modelDir
    });
    client.onStateChange((state) => {
      this.updateStatusBar();
      this.scheduleWorkspaceIndicatorsUpdate();
      if (state === "disconnected" && !this.unloading && !this.reconnecting && !client.isIntentionalStop() && this.reconnectAttempts < 3) {
        this.reconnectAttempts += 1;
        const delayMs = 800 * this.reconnectAttempts;
        this.clearReconnectTimer();
        this.reconnectTimer = setTimeout(() => {
          this.reconnectTimer = null;
          if (!this.unloading && !this.reconnecting && this.client === client && client.getState() === "disconnected") {
            client.start().then(() => this.syncActiveTimerStatus()).catch(() => {});
          }
        }, delayMs);
      }
    });
    client.onNotification((ev) => {
      this.handleMcpNotification(ev);
    });
    return client;
  }
  handleMcpNotification(ev) {
    if (ev.method === "notifications/message") {
      const logger = typeof ev.params.logger === "string" ? ev.params.logger : "";
      const data = ev.params.data;
      let text = "";
      if (typeof data === "string") {
        text = data;
      } else if (data && typeof data === "object") {
        text = typeof data.message === "string" && data.message || JSON.stringify(data);
      }
      if (logger === "obsidian-mcp.reminders" && this.settings.showReminderToasts && text) {
        new import_obsidian7.Notice(`\uD83D\uDD14 Reminder: ${text}`, 8000);
        this.scheduleRefreshAllViews();
      }
      return;
    }
    if (ev.method === "notifications/resources/updated") {
      if (this.settings.refreshOnExternalChange) {
        this.scheduleRefreshAllViews();
      }
      if (this.shouldAutoPullMirror()) {
        this.scheduleAutoMirrorPull();
      }
    }
  }
  scheduleAutoMirrorPull() {
    if (this.mirrorDebounceTimer) {
      clearTimeout(this.mirrorDebounceTimer);
    }
    this.mirrorDebounceTimer = setTimeout(() => {
      this.mirrorDebounceTimer = null;
      if (this.shouldAutoPullMirror()) {
        this.pullOfflineMirror({ quiet: true });
      }
    }, 1500);
  }
  scheduleRefreshAllViews() {
    if (this.refreshDebounceTimer) {
      clearTimeout(this.refreshDebounceTimer);
    }
    this.refreshDebounceTimer = setTimeout(() => {
      this.refreshDebounceTimer = null;
      this.refreshAllViews();
    }, 300);
  }
  async refreshAllViews() {
    const leaves = [
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_KANBAN),
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_DASHBOARD),
      ...this.app.workspace.getLeavesOfType(VIEW_TYPE_GRAPH)
    ];
    await Promise.all([
      this.syncActiveTimerStatus(),
      ...leaves.map(async (leaf) => {
        const view = leaf.view;
        if (view instanceof KanbanBoardView || view instanceof WorkspaceDashboardView || view instanceof GraphExplorerView) {
          await view.refresh();
        }
      })
    ]);
  }
  async syncActiveTimerStatus() {
    if (!this.client || this.client.getState() !== "connected") {
      this.activeTask = null;
      this.updateStatusBar();
      return;
    }
    if (this.connectedVaultName === null) {
      try {
        const statsRes = await this.client.vaultStats();
        this.connectedVaultName = statsRes.stats?.vault_name ?? null;
      } catch {}
    }
    try {
      const res = await this.client.callTool("tasks_and_reminders", {
        action: "active_timer"
      });
      this.activeTask = res.active_task ?? null;
    } catch {
      this.activeTask = null;
    }
    this.updateStatusBar();
  }
  updateStatusBar() {
    if (!this.statusBarEl)
      return;
    const state = this.client?.getState() ?? "disconnected";
    const hasRunningTimer = !this.mirrorInProgress && state === "connected" && this.activeTask !== null;
    const mode = this.isRemoteMode() ? "remote" : "local";
    const vaultName = this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : "");
    const keyId = this.client?.getVerifiedServerKeyId() ?? "";
    const pinned = this.client?.isServerIdentityPinned() ? "1" : "0";
    if (!hasRunningTimer) {
      const inputKey = `${mode}|${this.settings.remoteUrl}|${state}|${vaultName}|${keyId}|${pinned}|${this.mirrorInProgress ? "1" : "0"}`;
      if (this.lastStatusBarInputKey === inputKey) {
        return;
      }
      this.lastStatusBarInputKey = inputKey;
    } else {
      this.lastStatusBarInputKey = null;
    }
    const summary = this.getConnectionSummary();
    let text;
    if (this.mirrorInProgress) {
      text = "⬇ Syncing offline mirror...";
    } else if (state === "connected" && this.activeTask) {
      const secs = effectiveActiveSecs(this.activeTask, Date.now());
      const suffix = summary.mode === "remote" ? `Remote (${summary.shortHost})` : "Local";
      text = `⏱ ${this.activeTask.title} (${formatDurationSecs(secs)}) · ${suffix}`;
    } else {
      text = summary.statusBarText;
    }
    const renderKey = `${text}|${summary.tooltip}|${summary.mode}`;
    if (this.lastStatusBarRenderKey === renderKey) {
      return;
    }
    this.lastStatusBarRenderKey = renderKey;
    this.statusBarEl.setText(text);
    this.statusBarEl.setAttr("title", summary.tooltip);
    this.statusBarEl.toggleClass("omcp-statusbar-remote", summary.mode === "remote");
    this.statusBarEl.toggleClass("omcp-statusbar-local", summary.mode === "local");
  }
  scheduleWorkspaceIndicatorsUpdate() {
    if (this.unloading || this.workspaceIndicatorsRafId !== null) {
      return;
    }
    this.workspaceIndicatorsRafId = requestAnimationFrame(() => {
      this.workspaceIndicatorsRafId = null;
      this.updateWorkspaceIndicators();
    });
  }
  updateWorkspaceIndicators() {
    if (this.unloading)
      return;
    if (this.workspaceIndicatorsRafId !== null) {
      cancelAnimationFrame(this.workspaceIndicatorsRafId);
      this.workspaceIndicatorsRafId = null;
    }
    const mode = this.isRemoteMode() ? "remote" : "local";
    const state = this.client?.getState() ?? "disconnected";
    const info = formatWorkspaceBanner({
      mode,
      remoteUrl: this.settings.remoteUrl,
      state,
      vaultName: this.connectedVaultName ?? (mode === "local" ? this.app.vault.getName() : undefined),
      offlineMirrorEnabled: this.settings.offlineMirrorEnabled,
      mirroredFileCount: this.cachedMirrorFileCount,
      serverKeyId: this.client?.getVerifiedServerKeyId(),
      serverIdentityPinned: this.client?.isServerIdentityPinned()
    });
    const bodyModeSig = `${mode}|${info.variant === "remote-offline" ? 1 : 0}`;
    if (this.lastBodyModeSig !== bodyModeSig) {
      this.lastBodyModeSig = bodyModeSig;
      document.body.classList.toggle("omcp-mode-remote", mode === "remote");
      document.body.classList.toggle("omcp-mode-local", mode === "local");
      document.body.classList.toggle("omcp-mode-offline", info.variant === "remote-offline");
    }
    if (info.showBanner) {
      const fileExplorer = document.querySelector('.workspace-leaf-content[data-type="file-explorer"]');
      if (fileExplorer) {
        if (!this.sidebarCardEl) {
          this.sidebarCardEl = document.createElement("section");
          this.sidebarCardEl.className = "omcp-sidebar-card";
          this.lastSidebarCardSig = null;
        }
        const navFiles = fileExplorer.querySelector(".nav-files-container");
        if (navFiles?.parentElement === fileExplorer) {
          if (navFiles.nextElementSibling !== this.sidebarCardEl) {
            navFiles.after(this.sidebarCardEl);
          }
        } else if (this.sidebarCardEl.parentElement !== fileExplorer) {
          fileExplorer.append(this.sidebarCardEl);
        }
        const cardSig = `${info.variant}|${info.cardHost}|${info.cardTag}|${info.cardSubtitle}|${info.tooltip}|${this.mirrorInProgress ? 1 : 0}`;
        if (this.lastSidebarCardSig !== cardSig) {
          this.lastSidebarCardSig = cardSig;
          this.sidebarCardEl.classList.remove("omcp-card-remote-verified", "omcp-card-remote-mirrored", "omcp-card-remote-metadata-only", "omcp-card-remote-offline");
          this.sidebarCardEl.classList.add(`omcp-card-${info.variant}`);
          const mainEl = document.createElement("div");
          mainEl.setAttribute("role", "button");
          mainEl.tabIndex = 0;
          mainEl.className = "omcp-sidebar-card-main";
          mainEl.title = info.tooltip;
          mainEl.addEventListener("click", () => {
            this.activateDashboard();
          });
          mainEl.addEventListener("keydown", (ev) => {
            if (ev.key === "Enter" || ev.key === " ") {
              ev.preventDefault();
              this.activateDashboard();
            }
          });
          const row1 = document.createElement("div");
          row1.className = "omcp-sidebar-card-row1";
          const dotEl = document.createElement("span");
          dotEl.className = "omcp-dot";
          const hostEl = document.createElement("span");
          hostEl.className = "omcp-sidebar-card-host";
          hostEl.textContent = info.cardHost;
          const tagEl = document.createElement("span");
          tagEl.className = "omcp-sidebar-card-tag";
          tagEl.textContent = info.cardTag;
          row1.append(dotEl, hostEl, tagEl);
          const subEl = document.createElement("div");
          subEl.className = "omcp-sidebar-card-sub";
          subEl.textContent = info.cardSubtitle;
          mainEl.append(row1, subEl);
          const syncBtn = document.createElement("button");
          syncBtn.type = "button";
          syncBtn.className = "omcp-sidebar-card-sync clickable-icon";
          syncBtn.setAttribute("aria-label", "Pull offline mirror");
          syncBtn.title = "Pull offline mirror";
          syncBtn.disabled = this.mirrorInProgress;
          syncBtn.classList.toggle("is-syncing", this.mirrorInProgress);
          import_obsidian7.setIcon(syncBtn, "refresh-cw");
          syncBtn.addEventListener("click", () => {
            this.pullOfflineMirror({ quiet: false });
          });
          this.sidebarCardEl.replaceChildren(mainEl, syncBtn);
        }
      } else if (this.sidebarCardEl) {
        this.sidebarCardEl.remove();
        this.sidebarCardEl = null;
        this.lastSidebarCardSig = null;
      }
    } else if (this.sidebarCardEl) {
      this.sidebarCardEl.remove();
      this.sidebarCardEl = null;
      this.lastSidebarCardSig = null;
    }
    this.app.workspace.iterateAllLeaves((leaf) => {
      const viewType = leaf.view?.getViewType?.() ?? "";
      if (viewType === VIEW_TYPE_KANBAN || viewType === VIEW_TYPE_DASHBOARD || viewType === VIEW_TYPE_GRAPH) {
        return;
      }
      if (viewType !== "markdown" && viewType !== "excalidraw" && viewType !== "canvas" && viewType !== "pdf") {
        return;
      }
      const actions = leaf.view?.containerEl?.querySelector(".view-actions");
      if (!actions)
        return;
      let pill = actions.querySelector(".omcp-leaf-badge");
      if (!pill) {
        pill = document.createElement("button");
        pill.type = "button";
        pill.className = "omcp-leaf-badge";
        actions.prepend(pill);
      }
      if (!pill.dataset.omcpBound) {
        pill.dataset.omcpBound = "1";
        pill.addEventListener("click", () => {
          this.activateDashboard();
        });
      }
      if (pill.dataset.omcpText !== info.leafPillText) {
        pill.dataset.omcpText = info.leafPillText;
        const dotEl = document.createElement("span");
        dotEl.className = "omcp-dot";
        const textEl = document.createElement("span");
        textEl.className = "omcp-leaf-badge-text";
        textEl.textContent = info.leafPillText;
        pill.replaceChildren(dotEl, textEl);
      }
      if (pill.dataset.omcpTooltip !== info.tooltip) {
        pill.dataset.omcpTooltip = info.tooltip;
        pill.title = info.tooltip;
      }
      if (pill.dataset.omcpVariant !== info.variant) {
        pill.dataset.omcpVariant = info.variant;
        pill.classList.toggle("omcp-leaf-badge-verified", info.variant === "remote-verified");
        pill.classList.toggle("omcp-leaf-badge-remote", info.variant === "remote-mirrored" || info.variant === "remote-metadata-only");
        pill.classList.toggle("omcp-leaf-badge-offline", info.variant === "remote-offline");
        pill.classList.toggle("omcp-leaf-badge-local", mode === "local");
      }
    });
  }
  async activateLeaf(viewType) {
    const existing = this.app.workspace.getLeavesOfType(viewType);
    if (existing.length > 0) {
      this.app.workspace.revealLeaf(existing[0]);
      return existing[0];
    }
    const leaf = this.app.workspace.getLeaf("tab");
    await leaf.setViewState({ type: viewType, active: true });
    this.app.workspace.revealLeaf(leaf);
    return leaf;
  }
  async activateKanban(filter) {
    const leaf = await this.activateLeaf(VIEW_TYPE_KANBAN);
    if (filter && leaf.view instanceof KanbanBoardView) {
      await leaf.view.setFilter(filter);
    }
  }
  async activateDashboard() {
    await this.activateLeaf(VIEW_TYPE_DASHBOARD);
  }
  async activateGraph(centerPath) {
    const leaf = await this.activateLeaf(VIEW_TYPE_GRAPH);
    if (centerPath && leaf.view instanceof GraphExplorerView) {
      await leaf.view.openCenter(centerPath, 1);
    }
  }
  async handleProtocolUri(params) {
    const view = (params.view || "dashboard").toLowerCase();
    if (view === "board" || view === "kanban") {
      await this.activateKanban({
        space: params.space || undefined,
        project: params.project || undefined
      });
    } else if (view === "graph") {
      await this.activateGraph(params.path || undefined);
    } else {
      await this.activateDashboard();
    }
  }
  async openQuickTaskModal() {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false })
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateOrEditTaskModal(this.app, {
        client,
        spaces: spacesRes.spaces ?? [],
        projects: projectsRes.projects ?? [],
        defaultNotePath: activeFile,
        onSaved: () => this.refreshAllViews()
      }).open();
    } catch (err) {
      new import_obsidian7.Notice(`Cannot open task modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async openQuickScratchpadModal() {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false })
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateScratchpadModal(this.app, client, spacesRes.spaces ?? [], projectsRes.projects ?? [], undefined, activeFile, () => this.refreshAllViews()).open();
    } catch (err) {
      new import_obsidian7.Notice(`Cannot open scratchpad modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async openQuickReminderModal() {
    try {
      const client = await this.ensureClient();
      const [spacesRes, projectsRes] = await Promise.all([
        client.listSpaces(false),
        client.listProjects({ include_archived: false })
      ]);
      const activeFile = this.app.workspace.getActiveFile()?.path;
      new CreateReminderModal(this.app, client, spacesRes.spaces ?? [], projectsRes.projects ?? [], activeFile, () => this.refreshAllViews()).open();
    } catch (err) {
      new import_obsidian7.Notice(`Cannot open reminder modal: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  async runSyncProjections() {
    try {
      const client = await this.ensureClient();
      const res = await client.syncProjections();
      const sync = res.projection_sync;
      new import_obsidian7.Notice(sync ? `Synced ${sync.reconciled_tasks} task(s), ${sync.files_written} file(s).` : "Projections synced.");
      await this.refreshAllViews();
    } catch (err) {
      new import_obsidian7.Notice(`Sync failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
}
