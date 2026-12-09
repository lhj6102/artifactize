<script lang="ts">
  // The Artifactize Viewer (J-VIEWER-ARTIFACTIZE, D-VIEW-5): what the project declares under the
  // Artifact, not a Run: a node per declared Artifact and its references as plain connections,
  // panned and zoomed as Verify's graph is. A click on an Artifact opens its panel at the right:
  // its evals with their kind, title, criteria and the Artifacts they read; an Artifact the
  // criteria name opens its panel. While pointing, a click on an Artifact or an eval appends its
  // ID.
  import { SvelteFlow, useSvelteFlow, type Edge, type Node } from "@xyflow/svelte";
  import type { Attachment } from "svelte/attachments";
  import "@xyflow/svelte/dist/style.css";
  import { onMount } from "svelte";
  import GraphTools from "../monitor/GraphTools.svelte";
  import { clampWidth, KEEP, MIN } from "../monitor/detail-width";
  import { layered } from "../monitor/layout";
  import DeclaredNode from "./DeclaredNode.svelte";
  import Instruction from "../shell/Instruction.svelte";
  import { getViewerState } from "./viewer-state.svelte";

  const v = getViewerState();
  const flow = useSvelteFlow();
  const MIN_ZOOM = 0.1;
  const MAX_ZOOM = 2;
  const SIZE = { width: 168, height: 36 };
  const nodeTypes = { declared: DeclaredNode };
  /** The smallest grid cell, in screen pixels, still drawn. */
  const GRID_SHOWN = 8;
  const project = v.project;
  const graph = $derived(project.graph);
  const selected = $derived(project.selected);
  const camera = $derived(project.camera);
  const cell = $derived(project.unit * camera.zoom);
  const gridCell: Attachment<HTMLElement> = (canvas) => {
    const measured = Number.parseFloat(getComputedStyle(canvas).getPropertyValue("--grid"));
    if (measured) project.unit = measured;
  };

  /** Where each declared Artifact is drawn. */
  const places = $derived.by(() => {
    if (!graph) return new Map<string, { x: number; y: number }>();
    const names = graph.nodes.map((node) => node.name);
    return layered({ nodes: names.map((id) => ({ id })), edges: graph.edges, sizes: new Map(names.map((name) => [name, SIZE])) });
  });
  let nodes = $derived<Node[]>(
    graph
      ? graph.nodes.map(({ name, tools }) => ({
          id: name,
          type: "declared",
          position: places.get(name) ?? { x: 0, y: 0 },
          data: { name, kind: tools, selected: selected === name, pointing: v.pointing },
          width: SIZE.width,
          height: SIZE.height,
        }))
      : [],
  );
  let edges = $derived<Edge[]>(graph?.edges.map(({ source, target }) => ({ id: `${source}->${target}`, source, target, style: "stroke: var(--edge)" })) ?? []);
  const shown = $derived(graph?.nodes.find((node) => node.name === selected));

  function clicked(name: string) {
    if (v.pointing) void v.point(name);
    else project.selected = selected === name ? null : name;
  }

  let canvas: HTMLElement | undefined;
  let panel = $state<HTMLElement>();

  /** Resize the dock without moving the graph's camera. */
  function grab(event: PointerEvent) {
    if (event.button !== 0) return;
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }

  function drag(event: PointerEvent) {
    if (!(event.currentTarget as HTMLElement).hasPointerCapture(event.pointerId)) return;
    const box = canvas?.getBoundingClientRect();
    if (box) project.panelWidth = clampWidth(box.right - event.clientX, box.width);
  }

  /** An Artifact reference in an eval's criteria (D-VIEW-5): while pointing it points that
   * Artifact; otherwise it opens that Artifact's panel and brings its node to the middle of the
   * canvas left of the panel, the zoom kept. `null` for an Artifact this graph does not draw. */
  function reference(name: string): (() => void) | null {
    const at = places.get(name);
    if (!graph?.nodes.some((node) => node.name === name) || !at) return null;
    return () => {
      if (v.pointing) {
        void v.point(name);
        return;
      }
      project.selected = name;
      const box = canvas?.getBoundingClientRect();
      if (!box) return;
      const zoom = flow.getZoom();
      const left = box.width - (panel?.offsetWidth ?? 0);
      void flow.setViewport({ x: left / 2 - (at.x + SIZE.width / 2) * zoom, y: box.height / 2 - (at.y + SIZE.height / 2) * zoom, zoom });
    };
  }

  function pointEval(event: MouseEvent, id: string) {
    if (!v.pointing) return;
    event.preventDefault();
    void v.point(id);
  }

  onMount(() => void v.loadDeclarations());
</script>

<div class="declared" style:--panel-min={`${MIN}px`} style:--graph-keep={`${KEEP}px`}
  style:--panel-width={project.panelWidth === null ? null : `${project.panelWidth}px`}>
  <div class="tools" class:docked={!!shown}>
    <GraphTools zoom={camera.zoom} showFind={false} act={graph ? {
      zoomBy: (factor) => void flow.setZoom(Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, flow.getZoom() * factor))),
      fit: () => void flow.fitView({ maxZoom: 1 }),
    } : null} />
  </div>
  <div class="surface">
    <div
      class="canvas"
      class:far={cell < GRID_SHOWN}
      aria-label="Declared graph"
      bind:this={canvas}
      style:background-size="{cell}px {cell}px"
      style:background-position="{camera.x}px {camera.y}px"
      {@attach gridCell}
    >
      {#if project.error}<p class="error">{project.error}</p>{/if}
      {#if graph}
        <SvelteFlow
          bind:nodes
          bind:edges
          bind:viewport={project.camera}
          {nodeTypes}
          fitView
          fitViewOptions={{ maxZoom: 1 }}
          minZoom={MIN_ZOOM}
          maxZoom={MAX_ZOOM}
          nodesDraggable={false}
          nodesConnectable={false}
          elementsSelectable={false}
          proOptions={{ hideAttribution: true }}
          onnodeclick={({ node }) => clicked(node.id)}
        />
      {/if}
    </div>
  </div>
  {#if shown}
    <section class="panel" aria-label="Artifact {shown.name}" bind:this={panel}>
      <div class="edge" role="separator" aria-orientation="vertical" aria-label="Artifact panel width"
        onpointerdown={grab} onpointermove={drag}></div>
      <header><span class="name">{shown.name}</span>{#if shown.tools}<span class="tag">{shown.tools}</span>{/if}</header>
      <div class="evals">
        {#each shown.evals as each (each.id)}
          <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
          <section class="eval" class:pointing={v.pointing} aria-label={each.id} onclick={(event) => pointEval(event, each.id)}>
            <p class="id"><span class="mono">{each.id}</span><span class="tag">{each.kind}</span></p>
            <p class="label">Title</p>
            <p>{each.title}</p>
            {#if each.criteria?.length}
              <p class="label">Criteria</p>
              <p class="criteria"><Instruction parts={each.criteria} opener={reference} /></p>
            {/if}
            {#if each.reads?.length}
              <p class="label">Reads</p>
              <p class="reads">{#each each.reads as read (read)}<span class="tag">{read}</span>{/each}</p>
            {/if}
          </section>
        {:else}
          <p class="quiet">No evals.</p>
        {/each}
      </div>
    </section>
  {/if}
</div>

<style>
  .declared {
    --dock-width: min(clamp(var(--panel-min), var(--panel-width, min(45%, 420px)), 100%), max(0px, calc(100% - var(--graph-keep))));
    position: relative;
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    grid-template-columns: minmax(0, 1fr);
    height: 100%;
    min-height: 0;
  }
  .tools.docked {
    margin-right: var(--dock-width);
  }
  .surface {
    position: relative;
  }
  /* The canvas keeps the whole window; its faint grid moves and scales with the camera, left
     out once its cells are too small to read (D-GRAPH-1, D-GRAPH-6). */
  .canvas {
    border-top: 1px solid var(--line-group);
    position: absolute;
    inset: 0;
    background-color: var(--surface-app);
    background-image:
      linear-gradient(to right, color-mix(in srgb, var(--line-group) 40%, transparent) 1px, transparent 1px),
      linear-gradient(to bottom, color-mix(in srgb, var(--line-group) 40%, transparent) 1px, transparent 1px);
  }
  .canvas.far {
    background-image: none;
  }
  .canvas :global(.svelte-flow) {
    --xy-background-color: transparent;
    --xy-edge-stroke: var(--edge);
  }
  .canvas :global(.svelte-flow__node:focus-visible) {
    outline: 2px solid var(--focus);
    outline-offset: 5px;
    border-radius: var(--radius-control);
  }
  /* The Artifact's panel meets the tools at the top and docks over the canvas at the right. */
  .panel {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: var(--dock-width);
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--surface-panel);
    border-left: 1px solid var(--line-panel);
  }
  .edge {
    position: absolute;
    inset: 0 auto 0 0;
    width: 6px;
    cursor: col-resize;
    touch-action: none;
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: var(--row-head);
    padding: 0 var(--pad);
    border-bottom: 1px solid var(--line-group);
  }
  .name {
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    font-weight: 600;
  }
  .evals {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .eval {
    padding: 8px var(--pad);
    border-bottom: 1px solid var(--line-group);
  }
  .eval.pointing:hover {
    outline: 2px dashed var(--handle);
    box-shadow: inset 0 0 0 2px var(--handle-edge);
    outline-offset: -2px;
    cursor: crosshair;
  }
  .eval p {
    margin: 0 0 4px;
    overflow-wrap: anywhere;
  }
  .id {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .mono {
    font-family: var(--mono);
  }
  .label {
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .criteria {
    white-space: pre-wrap;
  }
  .reads {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .tag {
    padding: 0 4px;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-chip);
    color: var(--ink-2);
    font: var(--text-label) var(--mono);
  }
  .quiet {
    margin: 0;
    padding: 8px var(--pad);
    color: var(--ink-2);
  }
  .error {
    margin: 0;
    padding: 8px var(--pad);
    color: var(--red);
  }
</style>
