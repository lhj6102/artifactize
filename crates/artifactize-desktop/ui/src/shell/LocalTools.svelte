<script lang="ts">
  import { Dialog } from "bits-ui";
  import CurrentView from "../chat/CurrentView.svelte";
  import ScanState from "../chat/ScanState.svelte";
  import { getAppState } from "./app.svelte";
  import { chord, editable } from "./keys";
  import Stage from "./Stage.svelte";
  import type { LocalTools } from "./local-tools.svelte";

  let { tools }: { tools: LocalTools } = $props();
  const { current } = getAppState();
  const graph = $derived(tools.graph);
  const tool = $derived(tools.preview?.tool);

  function graphKey(event: KeyboardEvent) {
    if (!graph || event.defaultPrevented) return;
    if (chord(event, "f") && !editable(event.target)) {
      event.preventDefault();
      graph.workspace.finding = true;
    } else if (chord(event, "r") || event.key === "F5") {
      event.preventDefault();
      void current.open(graph.branchKey, true);
    }
  }
</script>

<Dialog.Root open={!!tool} onOpenChange={(open) => { if (!open) tools.preview = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog">
      {#if tool}
        <Dialog.Title class="dialog-title">Run a local tool?</Dialog.Title>
        <div class="dialog-body">
          <Dialog.Description>{tool.artifact} · {tool.operation} ({tool.kind})</Dialog.Description>
          <pre>{tool.action}</pre>
          {#if tools.index < 0}<p role="alert">{tool.error ?? "This tool is no longer available as shown. Reopen it to check the current operation."}</p>{/if}
        </div>
        <div class="dialog-actions">
          <Dialog.Close class="button">Cancel</Dialog.Close>
          <button class="button primary" disabled={tools.index < 0} onclick={() => void tools.confirm()}>Run locally</button>
        </div>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<Dialog.Root open={!!tools.blockedViewer} onOpenChange={(open) => { if (!open) tools.blockedViewer = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog">
      <Dialog.Title class="dialog-title">Open viewer</Dialog.Title>
      {#if tools.blockedViewer}
        <a href="/?viewer={tools.blockedViewer.session}" target="_blank" rel="noopener noreferrer">{tools.blockedViewer.title}</a>
      {/if}
      <div class="dialog-actions"><Dialog.Close class="button">Close</Dialog.Close></div>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<Dialog.Root open={!!graph} onOpenChange={(open) => { if (!open) tools.graph = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog local-graph" aria-label="Current graph">
      {#if graph}
        {@const branch = graph.branchKey}
        {@const workspace = graph.workspace}
        <Stage label="Current graph" bind:element={workspace.panes.main} onkeydown={graphKey}>
          {#snippet status()}<ScanState {branch} />{/snippet}
          {#snippet tools()}
            <!-- The Current's own tools, after the graph's Fit and a separator (D-CUR-3). -->
            <span class="tool-sep"></span>
            <button class="tool" onclick={() => void current.open(branch, true)}>Refresh</button>
            {#if current.scanning}
              <button class="tool" onclick={() => void current.cancel(branch)}>Cancel check</button>
            {:else}
              <button class="tool" disabled={!current.of(branch) || current.loading} onclick={() => void current.scan(branch)}>Check all</button>
            {/if}
            <Dialog.Close class="tool">Close</Dialog.Close>
          {/snippet}
          <CurrentView {branch} {workspace} />
        </Stage>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  .dialog-body { overflow-wrap: anywhere; }
  pre { font: var(--text-small) var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
  [role="alert"] { color: var(--red); }
  :global(.dialog.local-graph) {
    --dialog-top: var(--pad);
    width: calc(100vw - 2 * var(--pad));
    height: calc(100dvh - 2 * var(--pad));
    max-height: none;
    display: grid;
    grid-template: minmax(0, 1fr) / minmax(0, 1fr);
    padding: 0;
    background: var(--surface-app);
  }
</style>
