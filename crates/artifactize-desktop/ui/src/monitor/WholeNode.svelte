<script lang="ts">
  // A whole of a graph, in neutral lines. Drawn as a box (`whole`), it is a box around its parts'
  // nodes under a title row: its status's icon, its name, its tally and its Minimize button,
  // closed below by the strip in its status's colour. A minimized call's box holds its inputs and
  // outputs alone, and says how many more parts it has. Minimized (`minimized`), it is a node of a
  // node's size and anatomy, its parts hidden: its icon, its name with how many parts it has
  // under it, its tally, its Expand button, and a second outline behind it. It is an Artifact of its own: the pointer and the keyboard reach it as they reach a
  // node, its button after it, and the parts of a box, drawn above it, take the pointer within
  // their own boxes. A click on its button only minimizes or expands it, as `m` does (GraphView).
  // A drag on its face pans.
  import { Handle, Position, type NodeProps } from "@xyflow/svelte";
  import type { Light, Tally } from "../ipc/client";
  import Icon from "../shell/Icon.svelte";
  import { LIGHTS } from "../shell/icons";
  import { BOX } from "./parts";

  let {
    data,
    selected,
    type,
  }: NodeProps & {
    data: {
      name: string;
      light: Light;
      tally: Tally | null;
      open: boolean;
      inward: boolean;
      outward: boolean;
      /** What a minimized whole says of the parts it does not draw. */
      count: string;
      minimized: boolean;
      onminimize: () => void;
      onpan?: (event: PointerEvent) => void;
    };
  } = $props();
  /** Drawn as a node, not a box. */
  const node = $derived(type === "minimized");
  const action = $derived(data.minimized ? "Expand" : "Minimize");

  function toggle(event: MouseEvent) {
    // The click is the button's, not the node's: it opens no Detail.
    event.stopPropagation();
    data.onminimize();
  }

  /** A press on the box's face, outside its title row, pans. */
  function press(event: PointerEvent) {
    const target = event.target instanceof Element ? event.target : null;
    if (node || !data.onpan || target?.closest(".title, button")) return;
    data.onpan(event);
  }
</script>

<div
  class="whole graph-face ported light-{data.light}"
  class:inward={data.inward}
  class:outward={data.outward}
  class:minimized={node}
  class:selected
  class:open={data.open}
  onpointerdown={press}
  role="presentation"
  style:--header="{BOX.header}px"
  style:--pad="{BOX.pad}px"
>
  <Handle type="target" position={Position.Left} isConnectable={false} />
  <div class="title">
    <span class="light"><Icon name={LIGHTS[data.light].icon} /></span>
    <span class="text">
      <span class="name">{data.name}</span>
      {#if data.minimized}<span class="count">{data.count}</span>{/if}
    </span>
    {#if data.tally}<span class="tally" aria-hidden="true">{data.tally.passed}/{data.tally.of}</span>{/if}
    <button class="toggle nodrag nopan" type="button" title={action} aria-label="{action} {data.name} (m)" aria-keyshortcuts="m" onclick={toggle}>
      <Icon name={data.minimized ? "add" : "minus"} />
    </button>
  </div>
  <Handle type="source" position={Position.Right} isConnectable={false} />
</div>

<style>
  .whole {
    position: relative;
    width: 100%;
    height: 100%;
    box-sizing: border-box;
    border: 1px solid var(--line-node);
    border-radius: var(--radius-control);
    background: color-mix(in srgb, var(--surface-panel) 40%, transparent);
    color: var(--ink);
  }
  /* Minimized, it has a strip and a second outline behind it for the parts it holds. */
  .minimized {
    --ring-gap: 6px;
    --node-decoration: 3px 3px 0 -1px var(--surface-app), 3px 3px 0 0 var(--line-node), inset 0 calc(-1 * var(--strip)) 0 var(--light);
    background: var(--surface-panel);
  }
  .whole:hover:not(.selected, .open) {
    border-color: var(--ink-3);
  }
  /* The strip in its status's colour runs along the box's top edge, the title row right under
     it, not closed below by a strip. */
  .title {
    box-sizing: border-box;
    height: var(--header);
    display: flex;
    align-items: center;
    gap: 8px;
    padding: var(--strip) 6px 0 calc(var(--pad) - 6px);
    font-weight: 600;
    box-shadow: inset 0 var(--strip) 0 var(--light);
  }
  .minimized .title {
    height: 100%;
    padding-left: 12px;
    font-weight: 500;
    box-shadow: none;
  }
  .light {
    display: inline-flex;
    color: var(--light);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    line-height: 1.2;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* A box's title row has one line: the count follows the name. */
  .whole:not(.minimized) .text {
    flex-direction: row;
    align-items: baseline;
    gap: 8px;
  }
  .count {
    flex: none;
  }
  .count,
  .tally {
    font-size: var(--text-label);
    font-weight: 400;
    color: var(--ink-2);
    font-variant-numeric: tabular-nums;
  }
  .tally {
    flex: none;
  }
  .toggle {
    flex: none;
    width: 20px;
    height: 20px;
    display: grid;
    place-items: center;
    padding: 0;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-control);
    background: var(--surface-group);
    color: var(--ink-2);
    cursor: pointer;
  }
  .toggle:hover {
    border-color: var(--line-input);
    color: var(--ink);
  }
  .toggle:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }
</style>
