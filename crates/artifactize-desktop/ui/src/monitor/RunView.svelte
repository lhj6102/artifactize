<script lang="ts">
  // The shown Run in the view it was left in (J-RUN-CODE): its graph, where a click on an
  // Artifact opens its Detail, or its code, where a click on a declaration opens the same.
  import type { BranchKey, RunPanel } from "../ipc/client";
  import GraphTools from "./GraphTools.svelte";
  import CodeView from "./CodeView.svelte";
  import type { RunViewName } from "./monitor-state.svelte";

  let {
    run,
    branch,
    revision,
    view,
    opened = null,
    openedTab = null,
    onopen,
    onclose,
  }: {
    run: RunPanel;
    /** The branch the Run is of. */
    branch: BranchKey;
    /** The browse revision: a new snapshot relights the graph. */
    revision: number;
    view: RunViewName;
    /** The Artifact whose Detail is open, and the tab it shows. */
    opened?: string | null;
    openedTab?: string | null;
    onopen: (id: string, tab?: string | null) => void;
    onclose: () => void;
  } = $props();
</script>

<div class="run">
  {#if view === "code"}
    {#key run.id}
      <CodeView run={run.id} {branch} {revision} opened={opened === null ? null : { node: opened, tab: openedTab }} {onopen} {onclose} />
    {/key}
  {:else}
    <!-- Loaded on first use: the graph's libraries stay out of the window's start-up. -->
    {#await import("./SourceGraph.svelte")}
      <div class="pending"><GraphTools /><p class="empty">Loading the Run…</p></div>
    {:then { default: SourceGraph }}
      <SourceGraph source={{ kind: "run", run: run.id }} {branch} {revision} {opened} {onopen} {onclose} />
    {/await}
  {/if}
</div>

<style>
  .run {
    height: 100%;
    display: grid;
    grid-template-rows: minmax(0, 1fr);
    grid-template-columns: minmax(0, 1fr);
    min-height: 0;
  }
  /* Nothing to act on yet: the tool strip in its place, the line below it. */
  .pending {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    min-height: 0;
  }
  .empty {
    margin: 0;
    padding: 6px var(--pad);
    color: var(--ink-2);
  }
</style>
