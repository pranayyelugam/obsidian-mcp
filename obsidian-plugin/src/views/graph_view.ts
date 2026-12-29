import { ItemView, type WorkspaceLeaf } from "obsidian";
import {
  computeGraphLayout,
  type GraphEdgeInput,
  type GraphLayoutNode,
  type GraphNodeInput,
} from "../helpers";
import type ObsidianMcpPlugin from "../main";
import type { QueryGraphOutput, UnresolvedLinkDto } from "../protocol";

export const VIEW_TYPE_GRAPH = "obsidian-mcp-graph";

type GraphMode = "hubs" | "neighborhood" | "orphans" | "unresolved";
const SVG_NS = "http://www.w3.org/2000/svg";

interface EdgeSvgBinding {
  edge: GraphEdgeInput;
  el: SVGLineElement;
}

interface NodeSvgBinding {
  node: GraphLayoutNode;
  g: SVGGElement;
  labelEl: SVGTextElement;
}

export class GraphExplorerView extends ItemView {
  private readonly plugin: ObsidianMcpPlugin;
  private mode: GraphMode = "hubs";
  private targetPath = "";
  private hops = 1;
  private filterText = "";

  private graphData: QueryGraphOutput | null = null;
  private layoutNodes: GraphLayoutNode[] = [];
  private layoutEdges: GraphEdgeInput[] = [];
  private topHubIds = new Set<string>();
  private adjacency = new Map<string, Set<string>>();
  private edgeBindings: EdgeSvgBinding[] = [];
  private nodeBindings: NodeSvgBinding[] = [];
  private baseViewBox = { x: -320, y: -210, width: 640, height: 420 };
  private pan = { x: 0, y: 0, scale: 1 };
  private hoveredId: string | null = null;
  private selectedId: string | null = null;
  private errorMessage: string | null = null;
  private isLoading = false;
  private panRafId: number | null = null;
  private filterDebounceTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(leaf: WorkspaceLeaf, plugin: ObsidianMcpPlugin) {
    super(leaf);
    this.plugin = plugin;
  }

  getViewType(): string {
    return VIEW_TYPE_GRAPH;
  }

  getDisplayText(): string {
    return "MCP Graph Explorer";
  }

  getIcon(): string {
    return "git-fork";
  }

  async openCenter(path: string, hops = 1): Promise<void> {
    this.mode = "neighborhood";
    this.targetPath = path;
    this.hops = Math.max(1, Math.min(3, hops));
    this.selectedId = path;
    await this.refresh();
  }

  async onOpen(): Promise<void> {
    this.addAction("refresh-cw", "Refresh graph", () => {
      void this.refresh();
    });
    const active = this.app.workspace.getActiveFile()?.path;
    if (active) {
      this.targetPath = active;
    }
    await this.refresh();
  }

  async onClose(): Promise<void> {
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

  async refresh(): Promise<void> {
    if (this.isLoading) return;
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
          limit: 120,
        });
      } else {
        this.graphData = await client.queryGraph({
          query: this.mode,
          limit: this.mode === "hubs" ? 60 : 100,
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

  private rebuildLayout(): void {
    this.layoutNodes = [];
    this.layoutEdges = [];
    this.topHubIds.clear();
    this.adjacency.clear();
    this.pan = { x: 0, y: 0, scale: 1 };

    if (!this.graphData) return;

    const rawNodes: GraphNodeInput[] = [];
    const rawEdges: GraphEdgeInput[] = [];

    if (this.mode === "neighborhood" && this.graphData.neighborhood) {
      for (const n of this.graphData.neighborhood.nodes) {
        rawNodes.push({
          id: n.rel_path,
          label: n.rel_path.split("/").pop()?.replace(/\.md$/i, "") ?? n.rel_path,
          in_degree: n.in_degree,
          out_degree: n.out_degree,
          total_degree: n.in_degree + n.out_degree,
          hop: n.hop,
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
          total_degree: h.total_degree,
        });
      }
      // Subtle hub ring/focus edges when viewing top hubs summary
      const sorted = [...rawNodes].sort((a, b) => (b.total_degree ?? 0) - (a.total_degree ?? 0));
      for (let i = 1; i < Math.min(sorted.length, 10); i++) {
        rawEdges.push({ from: sorted[0].id, to: sorted[i].id });
      }
    }

    const res = computeGraphLayout(rawNodes, rawEdges);
    this.layoutNodes = res.nodes;
    this.layoutEdges = res.edges;
    this.baseViewBox = res.viewBox;

    this.topHubIds = new Set(
      [...this.layoutNodes]
        .sort((a, b) => (b.total_degree ?? 0) - (a.total_degree ?? 0))
        .slice(0, 8)
        .map((n) => n.id),
    );

    for (const e of this.layoutEdges) {
      let fromSet = this.adjacency.get(e.from);
      if (!fromSet) {
        fromSet = new Set<string>();
        this.adjacency.set(e.from, fromSet);
      }
      fromSet.add(e.to);

      let toSet = this.adjacency.get(e.to);
      if (!toSet) {
        toSet = new Set<string>();
        this.adjacency.set(e.to, toSet);
      }
      toSet.add(e.from);
    }
  }

  private render(): void {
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
      attr: { title: conn.tooltip },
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
      ["unresolved", "Unresolved Links"],
    ]) {
      const opt = modeSel.createEl("option", { value: val, text: label });
      opt.value = val;
    }
    modeSel.value = this.mode;
    modeSel.addEventListener("change", () => {
      this.mode = modeSel.value as GraphMode;
      void this.refresh();
    });

    if (this.mode === "neighborhood") {
      const pathInput = controls.createEl("input", {
        cls: "omcp-input",
        attr: { type: "text", placeholder: "Note path..." },
      });
      pathInput.value = this.targetPath;
      pathInput.addEventListener("change", () => {
        this.targetPath = pathInput.value.trim();
        void this.refresh();
      });

      const activeBtn = controls.createEl("button", { cls: "omcp-btn", text: "Active Note" });
      activeBtn.addEventListener("click", () => {
        const cur = this.app.workspace.getActiveFile()?.path;
        if (cur) {
          this.targetPath = cur;
          void this.refresh();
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
        void this.refresh();
      });
    }

    const filterInput = controls.createEl("input", {
      cls: "omcp-input",
      attr: { type: "search", placeholder: "Filter..." },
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
      if (!dragging) return;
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
      if (!dragging) return;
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

  private applyViewBox(svg: SVGSVGElement): void {
    const vw = this.baseViewBox.width / this.pan.scale;
    const vh = this.baseViewBox.height / this.pan.scale;
    const cx = this.baseViewBox.x + this.baseViewBox.width / 2 - this.pan.x;
    const cy = this.baseViewBox.y + this.baseViewBox.height / 2 - this.pan.y;
    svg.setAttribute("viewBox", `${cx - vw / 2} ${cy - vh / 2} ${vw} ${vh}`);
  }

  private buildSvgScene(svg: SVGSVGElement, sidebar: HTMLElement): void {
    while (svg.firstChild) svg.removeChild(svg.firstChild);
    this.edgeBindings = [];
    this.nodeBindings = [];

    const byId = new Map<string, GraphLayoutNode>(this.layoutNodes.map((n) => [n.id, n]));
    const svgEl = <K extends keyof SVGElementTagNameMap>(
      tag: K,
      attrs: Record<string, string | number>,
    ): SVGElementTagNameMap[K] => {
      const el = document.createElementNS(SVG_NS, tag);
      for (const [k, v] of Object.entries(attrs)) {
        el.setAttribute(k, String(v));
      }
      return el;
    };

    for (const e of this.layoutEdges) {
      const a = byId.get(e.from);
      const b = byId.get(e.to);
      if (!a || !b) continue;
      const line = svgEl("line", {
        x1: a.x.toFixed(1),
        y1: a.y.toFixed(1),
        x2: b.x.toFixed(1),
        y2: b.y.toFixed(1),
        class: "omcp-edge",
        "stroke-opacity": "0.45",
      });
      svg.appendChild(line);
      this.edgeBindings.push({ edge: e, el: line });
    }

    for (const n of this.layoutNodes) {
      const radius = Math.max(6, Math.min(18, 6 + Math.sqrt(n.total_degree ?? 1) * 1.9));
      const g = svgEl("g", {
        class: "omcp-node",
        opacity: "1",
      });

      const circle = svgEl("circle", {
        cx: n.x.toFixed(1),
        cy: n.y.toFixed(1),
        r: radius.toFixed(1),
        class: n.hop === 0 ? "omcp-node-circle omcp-node-center" : "omcp-node-circle",
      });
      g.appendChild(circle);

      const labelEl = svgEl("text", {
        x: n.x.toFixed(1),
        y: (n.y - radius - 5).toFixed(1),
        "text-anchor": "middle",
        class: "omcp-node-label",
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
        void this.app.workspace.openLinkText(n.id, "", false);
      });

      svg.appendChild(g);
      this.nodeBindings.push({ node: n, g, labelEl });
    }
  }

  private updateSvgVisualState(): void {
    const q = this.filterText.trim().toLowerCase();
    const focus = this.hoveredId || this.selectedId;
    const neighbors = focus ? this.adjacency.get(focus) : undefined;

    for (const { edge, el } of this.edgeBindings) {
      const highlight = Boolean(focus && (edge.from === focus || edge.to === focus));
      el.setAttribute("class", highlight ? "omcp-edge omcp-edge-active" : "omcp-edge");
      el.setAttribute("stroke-opacity", focus ? (highlight ? "0.95" : "0.18") : "0.45");
    }

    for (const { node, g, labelEl } of this.nodeBindings) {
      const matchesFilter = !q || node.id.toLowerCase().includes(q);
      const inNeighborhood = !focus || node.id === focus || Boolean(neighbors?.has(node.id));
      const dimmed = !inNeighborhood || (Boolean(q) && !matchesFilter);
      const isSelected = node.hop === 0 || node.id === this.selectedId;

      g.setAttribute("class", isSelected ? "omcp-node omcp-node-selected" : "omcp-node");
      g.setAttribute("opacity", dimmed ? "0.25" : "1");

      const showLabel =
        node.id === this.hoveredId ||
        node.id === this.selectedId ||
        node.hop === 0 ||
        this.topHubIds.has(node.id) ||
        (Boolean(q) && matchesFilter);
      labelEl.style.display = showLabel ? "" : "none";
    }
  }

  private renderNodeSidebar(sidebar: HTMLElement): void {
    sidebar.empty();
    const target = this.selectedId
      ? this.layoutNodes.find((n) => n.id === this.selectedId)
      : this.layoutNodes[0];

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
      void this.app.workspace.openLinkText(target.id, "", false);
    });

    const centerBtn = btnCol.createEl("button", { cls: "omcp-btn", text: "Center Neighborhood" });
    centerBtn.addEventListener("click", () => {
      void this.openCenter(target.id, this.hops);
    });
  }

  private renderListMode(container: HTMLElement): void {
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
          void this.app.workspace.openLinkText(relPath, "", false);
        });
      }
      return;
    }

    const unresolved: UnresolvedLinkDto[] = (this.graphData?.unresolved ?? []).filter(
      (u) =>
        !q ||
        u.source_path.toLowerCase().includes(q) ||
        u.target.toLowerCase().includes(q),
    );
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
        text: `${u.source_path}:${u.line}`,
      });
      srcBtn.addEventListener("click", () => {
        void this.app.workspace.openLinkText(u.source_path, "", false);
      });
      titleLine.createSpan({ cls: "omcp-muted-note", text: ` → [[${u.target}]]` });

      if (u.suggestions && u.suggestions.length > 0) {
        const meta = main.createDiv({ cls: "omcp-row-meta" });
        meta.createSpan({ cls: "omcp-muted-note", text: "Suggested:" });
        for (const s of u.suggestions.slice(0, 3)) {
          const sugBtn = meta.createEl("button", {
            cls: "omcp-chip omcp-chip-link",
            text: `${s.rel_path} (${Math.round(s.score * 100)}%)`,
          });
          sugBtn.addEventListener("click", () => {
            void this.app.workspace.openLinkText(s.rel_path, "", false);
          });
        }
      }
    }
  }
}
