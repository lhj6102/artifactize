<script lang="ts">
  // The laid-out graph under its tool strip (Find, the zoom group with the zoom in percent, Fit),
  // on a canvas with a faint grid that moves with the camera. It takes the pointer: a click on an
  // Artifact asks for its Detail, a click on the background closes it. The keyboard reaches the
  // nodes with Tab, and Enter on a focused node does what a click does. Its first view shows the
  // whole graph in its canvas, never enlarged beyond its nodes' own size; the Detail is docked
  // over the canvas and takes no part in it. From then on only the person moves the camera, by
  // panning, zooming, Fit View, the Navigator (shown while part of the graph is out of view) or
  // opening what its find field (Ctrl+F) found: that brings the Artifact to the middle of the
  // graph left of the Detail, and keeps it there as the Detail settles to its width, until the
  // camera moves or another Detail opens. Edges are neutral, but for those that leave a RED,
  // ERROR or blocked Artifact, drawn in its colour.
  //
  // A graph of more Artifacts than the window keeps as elements (a Run of tens of thousands)
  // draws its edges on a canvas below them, and keeps as elements only the Artifacts in view
  // while at most that many are and their names read; with more in view, or zoomed out too far
  // for names, they are boxes on the canvas, which a click opens as it opens an element.
  //
  // A whole is a box around its parts (parts.ts), a parent node in Svelte Flow, and a part of
  // several wholes is drawn in each: every copy opens its Artifact, and the opened Artifact's
  // copies all show it. A whole's Minimize button draws it as a node, which shows the opened
  // Artifact too while it hides it, and its Expand button draws its box again; both keep the
  // whole's top left corner where it was on the screen. `m` does what the button does, for the
  // whole focused on the graph or else the whole whose Detail is open.
  //
  // The graph shows what the code declares and is laid out from it: nothing on it moves or
  // edits, on a Current as on a Run. A drag on a whole's face pans, as one on the background
  // does.
  import { GraphViewState, setGraphViewState } from "./graph-view-state.svelte";
  import { tick } from "svelte";
  import { SvelteFlow, useSvelteFlow, useViewport, type Edge, type Node, type Viewport } from "@xyflow/svelte";
  import type { Attachment } from "svelte/attachments";
  import { PRECEDENCE, type Found, type Light, type Shape, type Source } from "../ipc/client";
  import type { GraphWorkspace } from "./graph-workspace.svelte";
  import { getAppState } from "../shell/app.svelte";
  import GraphTools from "./GraphTools.svelte";
  import ArtifactNode from "./ArtifactNode.svelte";
  import GraphFind from "./GraphFind.svelte";
  import Navigator from "./Navigator.svelte";
  import WholeNode from "./WholeNode.svelte";
  import { boxes, copies, copyEdges, drawings, partsCount } from "./parts";
  import { BLOCKING, WORDS, ZOOM_STEP, currentWords, tallyWords, type Point } from "./graph";
  import { area, centred, revealed, whole, zoomedAround, type Area, type Fit, type Insets } from "./camera";
  import { Picture, hit, legible, scene, view, within } from "./scene";
  import { plain } from "../shell/keys";
  import { useCommands } from "../shell/commands.svelte";
  import type { BranchKey } from "../ipc/client";

  let {
    source,
    graph,
    minimized,
    positions,
    branch = null,
    workspace,
    active,
    opened = null,
    current = false,
    empty = "",
    onopen,
    onclose,
    onminimize,
    bottom = 0,
  }: {
    /** The Run or Current the graph is of: its find field searches it. */
    source: Source;
    graph: Shape;
    /** A Current: lit by what verify would do. */
    current?: boolean;
    /** Said under the tool strip when the graph has no Artifacts. */
    empty?: string;
    /** The wholes drawn as nodes, by tree id: those `positions` was laid out for. */
    minimized: readonly string[];
    /** Where the layout put each copy that is no box, by key. */
    positions: Map<string, Point>;
    /** The branch the graph is of: its find field searches it. */
    branch?: BranchKey | null;
    workspace?: GraphWorkspace;
    active?: boolean;
    /** The Artifact whose Detail is open. */
    opened?: string | null;
    /** Open the Detail of the Artifact `id`, on the tab of its eval `tab` or its own. */
    onopen: (id: string, tab?: string | null) => void;
    /** Close the open Detail. */
    onclose: () => void;
    /** Minimize the whole `id`, or expand it; done once the graph is laid out again for it. */
    onminimize: (id: string, minimized: boolean) => Promise<void>;
    /** The band a floating chat covers at the canvas's bottom, in pixels (D-CUR-10). */
    bottom?: number;
  } = $props();
  const v = new GraphViewState();
  setGraphViewState(v);
  const app = getAppState();
  const m = $derived(workspace ?? app.monitor);
  const shown = $derived(active ?? (app.mode === "verify" && !app.monitor.settings));

  const flow = useSvelteFlow();
  const camera = useViewport();
  const nodeTypes = { artifact: ArtifactNode, whole: WholeNode, minimized: WholeNode };
  /** A positive zoom floor clips sufficiently long graphs in the split canvas. Zero lets
   * Fit View choose the positive scale needed to fit any layout, also on a narrow window. */
  const MIN_ZOOM = 0;
  const MAX_ZOOM = 2;
  /** The zoom from which an Artifact's name reads: bringing a found one into view zooms in to
   * it, never out. */
  const READABLE = 0.75;
  /** A graph with more than this many drawn nodes keeps as DOM elements only those in view so
   * zooming and opening Detail stay responsive instead of mounting hundreds of elements at once. */
  const DRAWN = 80;
  /** A graph with more than this many edges offloads edge drawing to the canvas layer instead of
   * mounting hundreds of SVG Bezier paths in the DOM. */
  const DRAWN_EDGES = 150;
  /** How the whole graph fits, its first view and Fit View: never enlarged beyond its nodes'
   * own size, only the person's own zooming goes further. */
  const FIT: Fit = { minZoom: MIN_ZOOM, maxZoom: 1, padding: 0.1 };
  /** The smallest grid cell, in screen pixels, still drawn: further out the grid is left out. */
  const GRID_SHOWN = 8;
  /** The status line's room at the canvas's top, kept free of the graph (D-MAIN-2). */
  const STATUS_ROOM = 32;
  /** The protected view: the canvas less the status line's room and the floating chat's band. */
  const insets: Insets = $derived({ top: STATUS_ROOM, bottom });

  /** Every drawing of an Artifact, each whole before its parts. */
  const drawn = $derived(copies(graph, minimized));
  /** Each copy by key. */
  const byKey = $derived(new Map(drawn.map((copy) => [copy.key, copy])));
  /** Each Artifact's copies by its tree id. */
  const keys = $derived(drawings(drawn));
  /** The copies that show the opened Artifact: its own, and the minimized wholes hiding it. */
  const showing = $derived(new Set(opened === null ? [] : (keys.get(opened) ?? [])));
  /** Where every copy is, wholes around their parts. */
  const rects = $derived(boxes(drawn, positions));
  /** The graph's edges between copies, lit as their edges. */
  const lines = $derived(copyEdges(graph, drawn, current ? PRECEDENCE.current : PRECEDENCE.run).map(({ source, target, edge }) => ({ ...edge, source, target })));
  /** The copies edges reach, and those they leave: each shows its port on that side. */
  const ported = $derived({ inward: new Set(lines.map((edge) => edge.target)), outward: new Set(lines.map((edge) => edge.source)) });
  /** Where every copy is, indexed by area. */
  const laid = $derived(
    scene(
      rects,
      new Set(drawn.filter((copy) => copy.parts.length > 0).map((copy) => copy.key)),
      new Map(drawn.map((copy) => [copy.key, copy.node.id])),
    ),
  );
  /** The whole graph, as Fit View fits it. */
  const bounds = $derived(laid.bounds);
  /** More Artifacts or edges than the window keeps as elements: the canvas draws what they do not. */
  const large = $derived(drawn.length > DRAWN || lines.length > DRAWN_EDGES);
  /** The Artifacts in view are painted as blocks while the zoom alone makes their names too
   * small to read (D-GRAPH-2), never for how many are in view. A zoom of 0 shows nothing yet: the
   * canvas has no size its first fit could use. */
  const painted = $derived(v.area !== null && camera.current.zoom > 0 && !legible(v.font, camera.current.zoom));
  /** In a large graph whose names read, the Artifacts in view by number; none before the canvas
   * has a size. */
  const inView = $derived(large && v.area && !painted ? (within(laid, view(camera.current, v.area.width, v.area.height)) ?? []) : []);
  /** The canvas paints: every edge of a large graph, and whatever is painted as blocks. */
  const canvased = $derived(large || painted);
  /** The copies kept as elements: none while painted; every one of a small graph (`null`); of a
   * large one, those in view. A text key, so that panning over the same ones keeps the same
   * elements. */
  const kept = $derived(painted ? "" : large ? inView.join() : null);

  // Lights change in place; positions only come with a new layout.
  let nodes = $derived.by<Node[]>(() => {
    // A part kept as an element keeps the wholes around it, which hold it.
    const holding = (key: string): string[] => {
      const parent = byKey.get(key)?.parent ?? null;
      return parent === null ? [key] : [key, ...holding(parent)];
    };
    const keep = kept === null ? null : new Set(kept === "" ? [] : kept.split(",").flatMap((number) => holding(laid.ids[Number(number)])));
    return drawn
      .filter((copy) => rects.has(copy.key) && (keep === null || keep.has(copy.key)))
      .map((copy) => {
        const { key, node, parent, parts, minimized: folded } = copy;
        const count = partsCount(copy);
        const [at, around] = [rects.get(key)!, parent === null ? null : rects.get(parent)!];
        const box = parts.length > 0;
        return {
          id: key,
          type: box ? "whole" : folded ? "minimized" : "artifact",
          // A part's place is from its whole's corner.
          position: around ? { x: at.x - around.x, y: at.y - around.y } : { x: at.x, y: at.y },
          parentId: parent ?? undefined,
          // A fixed size: recoloured nodes keep their dimensions and never re-measure. A node
          // object without `measured` makes Svelte Flow drop its handle positions, which hides
          // its edges until it is measured again; every recolour would make them flicker. The
          // first draw goes without it, so the initial fit waits for the laid-out canvas.
          width: at.width,
          height: at.height,
          measured: v.initialized ? { width: at.width, height: at.height } : undefined,
          data: {
            name: node.name,
            light: node.light,
            tally: node.tally,
            open: showing.has(key),
            inward: ported.inward.has(key),
            outward: ported.outward.has(key),
            artifact: node.id,
            count,
            minimized: folded,
            onminimize: () => void minimize(key, !folded),
            onpan: (event: PointerEvent) => pan(event),
          },
          draggable: false,
          connectable: false,
          ariaLabel: `${node.name}: ${node.note ?? (current ? currentWords(node.light) : `${WORDS[node.light]}${tallyWords(node.tally)}`)}${folded ? `, minimized, ${count}` : ""}`,
          domAttributes: { "data-light": node.light, "data-artifact": node.id },
        };
      });
  });
  // A large graph's edges, and a painted one's, are all on the canvas.
  let edges = $derived.by<Edge[]>(() =>
    canvased
      ? []
      : lines.map((edge) => ({
          id: `${edge.source}>${edge.target}`,
          source: edge.source,
          target: edge.target,
          class: BLOCKING.has(edge.light) ? `light-${edge.light} blocking` : undefined,
          selectable: false,
          focusable: false,
          domAttributes: { "data-light": edge.light },
        })),
  );

  /** How much of the canvas the Detail covers, measured as the Detail opens, closes or changes
   * width: from its left edge to the canvas's right, past the margin it pops out at (D-INS-1).
   * The Navigator shows for, and frames, only what shows. */
  const docked: Attachment<HTMLElement> = (canvas) => {
    const pane = opened !== null ? m.panes.detail : undefined;
    if (!pane) {
      v.covered = 0;
      return;
    }
    const sized = new ResizeObserver(() => {
      v.covered = Math.max(0, canvas.getBoundingClientRect().right - pane.getBoundingClientRect().left);
      keepAim();
    });
    sized.observe(pane);
    return () => sized.disconnect();
  };

  /** The canvas, measured whenever it changes size. */
  const measure: Attachment<HTMLElement> = (canvas) => {
    v.canvas = canvas;
    const resized = new ResizeObserver(() => {
      const next = area(canvas.clientWidth, canvas.clientHeight);
      // A hidden canvas has no size; it keeps the camera for when it shows again.
      if (next) follow(next);
    });
    resized.observe(canvas);
    return () => {
      resized.disconnect();
      if (v.canvas === canvas) v.canvas = null;
    };
  };

  /** The canvas's size changed: Fit View fits the new size from now on, and a graph first drawn
   * in a hidden screen gets its first view once its canvas has a size. Nothing else moves the
   * camera. */
  function follow(next: Area) {
    v.area = next;
    first();
  }

  /** The first view, once Svelte Flow drew the graph into a canvas with a size: the whole graph
   * in its canvas. */
  function first() {
    if (v.fitted || !v.initialized || !v.area) return;
    v.fitted = true;
    // The first size notification can follow a Find or a Detail link. Do not fit over it.
    if (aim && opened === aim.node) aimAt(aim.node, aim.point);
    else fitAll();
  }

  /** Fit View: every Artifact, kept as an element or not, in the canvas as it is now, left of a
   * docked Detail. It measures the canvas itself rather than trust the last size change
   * reported, which may not have arrived yet. */
  function fitAll() {
    const now = v.canvas ? area(v.canvas.clientWidth, v.canvas.clientHeight) : null;
    if (now) v.area = now;
    const shown = uncovered();
    if (shown) void flow.setViewport(whole(bounds, shown, FIT, insets), { duration: 0 });
  }

  /** The part of the canvas that shows: left of a docked Detail (D-CUR-10, D-GRAPH-CAMERA). */
  function uncovered(): Area | null {
    if (!v.area) return null;
    return { width: Math.max(1, v.area.width - v.covered), height: v.area.height };
  }

  /** Each Artifact's light by its tree id, for the Navigator. */
  const lights = $derived(new Map<string, Light>(graph.nodes.map((node) => [node.id, node.light])));
  /** How wide the canvas shows left of a docked Detail. */
  const visible = $derived(v.area ? Math.max(0, v.area.width - v.covered) : 0);
  /** The whole graph is in view, left of a docked Detail: no Navigator. */
  const allInView = $derived.by(() => {
    if (!v.area || graph.nodes.length === 0) return true;
    const { x, y, zoom } = camera.current;
    const [left, top] = [-x / zoom, -y / zoom];
    const [right, bottom] = [left + visible / zoom, top + v.area.height / zoom];
    // Half a pixel of slack: a fit view's rounding never shows the Navigator.
    const slack = 0.5 / zoom;
    return bounds.x >= left - slack && bounds.y >= top - slack && bounds.x + bounds.width <= right + slack && bounds.y + bounds.height <= bottom + slack;
  });
  /** Read the grid's cell and the names' font from the --grid and --text-body tokens once the
   * canvas is there. */
  const grid: Attachment<HTMLElement> = (canvas) => {
    const style = getComputedStyle(canvas);
    v.cell = Number.parseFloat(style.getPropertyValue("--grid")) || v.cell;
    v.font = Number.parseFloat(style.getPropertyValue("--text-body")) || v.font;
  };
  const gridSize = $derived(v.cell * camera.current.zoom);

  /** Zoom in or out by one step around the protected view's centre, as the zoom tools do. */
  function zoomBy(factor: number) {
    const now = flow.getViewport();
    const zoom = Math.min(Math.max(now.zoom * factor, MIN_ZOOM), MAX_ZOOM);
    const shown = uncovered();
    if (!shown || zoom === now.zoom) return;
    void flow.setViewport(zoomedAround(now, zoom, shown, insets), { duration: 0 });
  }

  /** The Navigator asked for `point` in the middle of the view, the zoom kept. */
  function navigate(point: Point) {
    if (!v.area) return;
    const zoom = flow.getViewport().zoom;
    void flow.setViewport({ x: visible / 2 - point.x * zoom, y: v.area.height / 2 - point.y * zoom, zoom }, { duration: 0 });
  }

  /** The minimized wholes drawn as nodes by key, with what each says of its parts. */
  const hidden = $derived(new Map(drawn.filter((copy) => copy.minimized && copy.parts.length === 0).map((copy) => [copy.key, partsCount(copy)])));
  /** The graph the large graph's picture paints: its edges between copies. */
  const picturing = $derived({ nodes: graph.nodes, edges: lines });
  /** The large graph's picture, painted around the view and moved as the camera pans. */
  const picture = new Picture();
  /** How long the zoom holds still before a scaled picture is painted sharp at the new zoom:
   * a zoom gesture or animation changes it every frame. */
  const SETTLE = 150;

  /** Show a large graph's canvas in the next frame whenever the camera, the canvas's size, the
   * lights or the painted boxes change; once a zoom settles, paint it sharp. */
  const draw: Attachment<HTMLCanvasElement> = (canvas) => {
    const at = v.area;
    if (!at) return;
    const what = {
      graph: picturing,
      viewport: camera.current,
      width: at.width,
      height: at.height,
      ratio: window.devicePixelRatio || 1,
      boxes: painted,
      opened: showing,
      minimized: hidden,
    };
    const where = laid;
    let settle: ReturnType<typeof setTimeout> | undefined;
    const show = (sharp: boolean) => {
      const [width, height] = [Math.round(what.width * what.ratio), Math.round(what.height * what.ratio)];
      if (canvas.width !== width || canvas.height !== height) [canvas.width, canvas.height] = [width, height];
      const context = canvas.getContext("2d");
      if (context && !picture.show(context, where, what, sharp)) settle = setTimeout(() => (frame = requestAnimationFrame(() => show(true))), SETTLE);
    };
    let frame = requestAnimationFrame(() => show(false));
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(settle);
    };
  };

  /** How far the pointer moves before a press is a drag rather than a click, in screen pixels. */
  const DRAG = 4;

  /** A click on the background: an Artifact painted there opens, as a click on an element
   * does; anywhere else closes the Detail. */
  function background(event: MouseEvent | TouchEvent) {
    const box = v.canvas?.getBoundingClientRect();
    // A touch has no pointer position to find a painted Artifact at.
    if (!(event instanceof MouseEvent)) {
      onclose();
      return;
    }
    const camera = flow.getViewport();
    const point = box && { x: (event.clientX - box.left - camera.x) / camera.zoom, y: (event.clientY - box.top - camera.y) / camera.zoom };
    const key = painted && point ? hit(laid, point) : null;
    const copy = key === null ? undefined : byKey.get(key);
    if (copy) onopen(copy.node.id);
    else onclose();
  }

  /** Open what the find field found, close the field, and bring the Artifact (its first copy)
   * to the middle of the graph left of the Detail once the Detail is there; the keyboard goes
   * to the Detail. */
  async function choose(found: Found) {
    onopen(found.node, found.tab);
    m.finding = false;
    await tick();
    bring(found.node);
    m.panes.detail?.focus();
  }

  /** Bring the Artifact `node` (its first copy) to the middle of the graph left of the Detail,
   * once its Detail is there. */
  function bring(node: string) {
    const first = keys.get(node)?.[0];
    const at = first === undefined ? undefined : rects.get(first);
    if (at) aimAt(node, { x: at.x + at.width / 2, y: at.y + at.height / 2 });
  }

  /** Lend `bring` to the workspace while this graph is mounted: an Artifact reference in the
   * Detail brings its Artifact here as Find does (D-INS-13). */
  const lend: Attachment = () => {
    const workspace = m;
    workspace.bring = bring;
    return () => {
      if (workspace.bring === bring) workspace.bring = null;
    };
  };

  /** The found Artifact kept in the middle of the graph left of the Detail: its point on the
   * graph and the camera that put it there. A Detail that opens narrower and then takes its
   * width moves the middle; the point follows it while the camera stays where it was put and
   * that Artifact's Detail stays open. A null viewport waits for the first sized canvas. */
  let aim: { node: string; point: Point; viewport: Viewport | null } | null = null;

  /** Bring `point` of the Artifact `node` to the middle of the graph left of the Detail as it
   * is docked now, and keep it there as the Detail changes width. */
  function aimAt(node: string, point: Point) {
    const canvas = v.canvas;
    if (!canvas || !v.initialized || !v.area) {
      aim = { node, point, viewport: null };
      return;
    }
    const cover = m.panes.detail?.getBoundingClientRect() ?? null;
    const viewport = centred(point, canvas.getBoundingClientRect(), cover, flow.getViewport().zoom, READABLE, MAX_ZOOM, insets);
    aim = { node, point, viewport };
    void flow.setViewport(viewport, { duration: 0 });
  }

  /** The Detail changed width: the found Artifact follows the middle, unless the camera moved
   * since or another Detail is open, which ends the aim. */
  function keepAim() {
    if (!aim?.viewport) return;
    const now = flow.getViewport();
    const kept = Math.abs(now.x - aim.viewport.x) < 0.5 && Math.abs(now.y - aim.viewport.y) < 0.5 && Math.abs(now.zoom - aim.viewport.zoom) < 1e-6;
    if (kept && opened === aim.node) aimAt(aim.node, aim.point);
    else aim = null;
  }

  /** Minimize the whole drawn as `key`, or expand it, keeping its top left corner where it is
   * on the screen once the graph is laid out again. */
  async function minimize(key: string, folded: boolean) {
    const [copy, before] = [byKey.get(key), rects.get(key)];
    if (!copy || !before) return;
    const { x, y, zoom } = flow.getViewport();
    const corner = { x: before.x * zoom + x, y: before.y * zoom + y };
    await onminimize(copy.node.id, folded);
    await tick();
    const after = rects.get(key);
    const now = flow.getViewport();
    if (after) void flow.setViewport({ x: corner.x - after.x * now.zoom, y: corner.y - after.y * now.zoom, zoom: now.zoom }, { duration: 0 });
  }

  /** A whole's copy, drawn as a box or minimized: one `m` minimizes or expands. */
  const isWhole = (key: string | undefined) => {
    const copy = key === undefined ? undefined : byKey.get(key);
    return copy !== undefined && (copy.parts.length > 0 || copy.minimized);
  };

  /** `m` minimizes or expands a whole as its button does: the whole focused on the graph, or
   * whose button is focused, else the whole whose Detail is open (its first copy), while focus
   * is outside the Pane and no dialog is open. Focus stays on the whole or its button. */
  async function minimizeKey(event: KeyboardEvent) {
    if (event.defaultPrevented || !plain(event, "m") || m.focus === "pane" || !shown || app.palette || app.help || app.asking) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target?.closest('[role="dialog"], [role="alertdialog"]')) return;
    const held = target?.closest<HTMLElement>(".svelte-flow__node");
    const focused = held && v.canvas?.contains(held) ? held.dataset.id : undefined;
    const open = opened === null ? undefined : keys.get(opened)?.find((key) => byKey.get(key)?.node.id === opened);
    const key = isWhole(focused) ? focused : isWhole(open) ? open : undefined;
    if (key === undefined) return;
    event.preventDefault();
    const onButton = key === focused && target?.closest("button") !== null;
    await minimize(key, !byKey.get(key)!.minimized);
    if (key !== focused) return;
    const again = v.canvas?.querySelector<HTMLElement>(`.svelte-flow__node[data-id="${CSS.escape(key)}"]`);
    (onButton ? again?.querySelector<HTMLElement>("button") : again)?.focus({ preventScroll: true });
  }

  /** The whole `m` would minimize or expand now: the focused one, else the one whose Detail is
   * open (its first copy). */
  function wholeAtHand(): string | undefined {
    const focused = v.focused ?? undefined;
    const open = opened === null ? undefined : keys.get(opened)?.find((key) => byKey.get(key)?.node.id === opened);
    return isWhole(focused) ? focused : isWhole(open) ? open : undefined;
  }

  /** The drawn copy focus is on, kept as focus moves in and out of the canvas. */
  function focusIn(event: FocusEvent) {
    const held = event.target instanceof Element ? event.target.closest<HTMLElement>(".svelte-flow__node") : null;
    v.focused = held?.dataset.id ?? null;
    if (held && event.target === held && keyboard(held)) reveal(held.dataset.id);
  }

  /** Focus came by the keyboard, not by a press of the pointer. */
  function keyboard(element: HTMLElement): boolean {
    try {
      return element.matches(":focus-visible");
    } catch {
      return false;
    }
  }

  /** Bring the copy `key`, reached by the keyboard, into the protected view left of the Detail,
   * moving the camera as little as needed (D-CUR-10). */
  function reveal(key: string | undefined) {
    const [at, canvas] = [key === undefined ? undefined : rects.get(key), v.canvas];
    if (!at || !canvas) return;
    const now = flow.getViewport();
    const next = revealed(at, now, canvas.getBoundingClientRect(), m.panes.detail?.getBoundingClientRect() ?? null, insets);
    if (next !== now) void flow.setViewport(next, { duration: 0 });
  }


  /** A drag on a whole's face pans the camera, as one on the background does. */
  function pan(event: PointerEvent) {
    if (event.button !== 0) return;
    const start = { x: event.clientX, y: event.clientY };
    const from = flow.getViewport();
    let moved = false;
    const move = (next: PointerEvent) => {
      const [dx, dy] = [next.clientX - start.x, next.clientY - start.y];
      if (!moved && Math.hypot(dx, dy) < DRAG) return;
      moved = true;
      void flow.setViewport({ x: from.x + dx, y: from.y + dy, zoom: from.zoom }, { duration: 0 });
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      // The click that follows a pan opens nothing.
      if (moved) v.panned = true;
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  useCommands(() => [
    { id: "graph.find", group: "Graph", label: "Find", keys: "Ctrl+F", run: () => (m.finding = true) },
    { id: "graph.zoom-out", group: "Graph", label: "Zoom out", run: () => zoomBy(1 / ZOOM_STEP) },
    { id: "graph.zoom-in", group: "Graph", label: "Zoom in", run: () => zoomBy(ZOOM_STEP) },
    { id: "graph.fit", group: "Graph", label: "Fit", run: fitAll },
    {
      id: "graph.minimize",
      group: "Graph",
      label: "Minimize or expand the whole",
      keys: "m",
      enabled: () => wholeAtHand() !== undefined,
      run: () => {
        const key = wholeAtHand();
        if (key !== undefined) void minimize(key, !byKey.get(key)!.minimized);
      },
    },
  ], () => shown);

  /** Enter on a focused Artifact node opens its Detail, as a click does; on a button in it,
   * the button acts. */
  function keydown(event: KeyboardEvent) {
    const target = event.target as HTMLElement | null;
    if (!target?.classList.contains("svelte-flow__node")) return;
    const key = target.dataset.id;
    const copy = key === undefined ? undefined : byKey.get(key);
    if (!copy || !plain(event, "Enter")) return;
    event.preventDefault();
    onopen(copy.node.id);
  }
</script>

<svelte:window onkeydown={(event) => void minimizeKey(event)} />

<div class="graph">
  <!-- What acts on the graph: its tools, among the stage header's (D-GRAPH-4). On a Current the
       stage that owns its check (Chat's main area, the Current graph window) adds a separator,
       Refresh and Check all or Cancel check after them in the same header row (D-CUR-3). -->
  {#snippet finder()}
    <GraphFind {source} {branch} onchoose={(found) => void choose(found)} onclose={() => (m.finding = false)} />
  {/snippet}
  <GraphTools zoom={camera.current.zoom} act={{ find: () => (m.finding = true), zoomBy, fit: fitAll }} finder={m.finding ? finder : undefined} />
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="canvas"
    class:far={gridSize < GRID_SHOWN}
    class:empty-run={graph.nodes.length === 0 && !current}
    data-graph-area
    style:--float-inset={bottom > 0 ? `${bottom}px` : null}
    style:background-size="{gridSize}px {gridSize}px"
    style:background-position="{camera.current.x}px {camera.current.y}px"
    {@attach measure}
    {@attach docked}
    {@attach grid}
    {@attach lend}
    onkeydown={keydown}
    onfocusin={focusIn}
    onfocusout={() => (v.focused = null)}
    tabindex="-1"
  >
    {#if graph.nodes.length === 0}<p class="empty">{empty}</p>{/if}
    {#if canvased}<canvas class="paint" aria-hidden="true" {@attach draw}></canvas>{/if}
    <SvelteFlow
      bind:nodes
      bind:edges
      {nodeTypes}
      minZoom={MIN_ZOOM}
      maxZoom={MAX_ZOOM}
      nodesDraggable={false}
      nodesConnectable={false}
      elementsSelectable={false}
      autoPanOnNodeFocus={false}
      autoPanOnNodeDrag={false}
      elevateNodesOnSelect={false}
      onlyRenderVisibleElements={drawn.length > 80}
      oninit={() => {
        v.initialized = true;
        // The first draw shows whole; a canvas without a size yet (a hidden screen) gets its
        // first view once it has one.
        first();
      }}
      proOptions={{ hideAttribution: true }}
      onnodeclick={({ node }) => {
        if (v.panned) v.panned = false;
        else onopen(byKey.get(node.id)?.node.id ?? node.id);
      }}
      onpaneclick={({ event }) => background(event)}
    />
    {#if !allInView && v.area}
      <Navigator {laid} {lights} viewport={camera.current} width={visible} height={v.area.height} onmove={navigate} />
    {/if}
  </div>
</div>

<style>
  /* No Artifacts: the sentence stands at the top of the canvas, under the tool strip, which
     acts on the empty canvas as on any. */
  .empty {
    position: absolute;
    inset: 0 0 auto 0;
    z-index: 1;
    margin: 0;
    padding: 6px var(--pad);
    color: var(--ink-2);
    pointer-events: none;
  }
  /* The canvas takes the graph's whole height: its tools stand in the stage header (D-MAIN-1);
     only outside a stage do they keep a strip over it. */
  .graph {
    position: relative;
    height: 100%;
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
  }
  /* The working surface, with a faint grid that moves and scales with the camera, left out
     where its cells grow too small; under a standalone strip, opened by a group line. */
  .canvas {
    position: relative;
    flex: 1 1 0;
    min-height: 0;
    background-color: var(--surface-app);
    background-image:
      linear-gradient(to right, color-mix(in srgb, var(--line-group) 40%, transparent) 1px, transparent 1px),
      linear-gradient(to bottom, color-mix(in srgb, var(--line-group) 40%, transparent) 1px, transparent 1px);
  }
  :global(.graph-tools.standalone) + .canvas {
    border-top: 1px solid var(--line-group);
  }
  .canvas.far {
    background-image: none;
  }
  .canvas.empty-run {
    background: var(--surface-panel);
  }
  /* Under the graph's elements, filling the same box. */
  .paint {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    pointer-events: none;
  }
  /* Svelte Flow's container hides its overflow, which still lets a focused node scroll it:
   * WebKitGTK then shifts the whole graph off the camera. A clipped container cannot scroll. */
  .canvas :global(.svelte-flow) {
    overflow: clip;
    --xy-background-color: transparent;
    --xy-edge-stroke-width: 1.25;
  }
  /* Edges are neutral; one that leaves a RED, ERROR or blocked Artifact takes its colour. */
  .canvas :global(.svelte-flow__edge path) {
    stroke: var(--edge);
  }
  .canvas :global(.svelte-flow__edge.blocking path) {
    stroke: var(--light);
  }
  .canvas :global(.svelte-flow__node) {
    cursor: pointer;
  }
  .canvas :global(.svelte-flow__node:focus-visible) {
    outline: 2px solid var(--focus);
    outline-offset: 5px;
    border-radius: var(--radius-control);
  }
  .canvas :global(.svelte-flow__node:focus-visible:has(.minimized)) {
    outline-offset: 9px;
  }
</style>
