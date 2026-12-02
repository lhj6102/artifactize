<script lang="ts">
  // + Add from Registry (J-SET-REGISTRY, D-SET-9): the official ACP Registry's entries by name
  // with their version; the chosen one's full pinned spec and Install, which asks for consent
  // to that spec before anything is installed.
  import type { ChatRegistryEntry } from "../ipc/client";
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();
  let chosen = $state.raw<ChatRegistryEntry | null>(null);
</script>

<section aria-labelledby="registry-title">
  <h2 id="registry-title">Add from Registry</h2>
  {#if s.registryLoading}
    <p class="muted">Reading the Registry…</p>
  {:else if s.registryEntries && s.registryEntries.length === 0}
    <p class="muted">The Registry lists no agent for this platform.</p>
  {:else if s.registryEntries}
    <ul class="entries" aria-label="Registry agents">
      {#each s.registryEntries as entry (entry.id)}
        <li>
          <button class="entry" aria-current={chosen?.id === entry.id ? "true" : undefined} onclick={() => (chosen = entry)}>
            {entry.name}<span class="version">{entry.version}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
  <div class="row">
    <button class="button" type="button" disabled={s.registryLoading} onclick={() => void s.loadRegistry()}>Check again</button>
  </div>
</section>
{#if chosen}
  {@const spec = chosen.spec}
  <section aria-labelledby="registry-spec-title">
    <h2 id="registry-spec-title">{chosen.name}</h2>
    {#if chosen.description}<p class="muted">{chosen.description}</p>{/if}
    <dl class="facts" aria-label="{chosen.name} pinned spec">
      <dt>Version</dt>
      <dd class="mono">{spec.exactVersion}</dd>
      <dt>Platform</dt>
      <dd class="mono">{spec.platform}</dd>
      <dt>Distribution</dt>
      <dd class="mono">{spec.distributionKind}</dd>
      <dt>Source</dt>
      <dd class="mono">{spec.packageOrUrl}</dd>
      <dt>Arguments</dt>
      <dd class="mono">{(spec.args ?? []).length > 0 ? (spec.args ?? []).join(" ") : "None"}</dd>
      <dt>Environment</dt>
      <dd class="mono">
        {Object.keys(spec.envPairs ?? {}).length > 0
          ? Object.entries(spec.envPairs ?? {}).map(([key, value]) => `${key}=${value}`).join(", ")
          : "None"}
      </dd>
      <dt>SHA-256</dt>
      <dd class="mono">{spec.artifactSha256 ?? "Not published by the Registry"}</dd>
      <dt>Build scripts</dt>
      <dd>{spec.distributionKind === "npx" || spec.distributionKind === "uvx" ? "Off unless allowed at Install" : "None"}</dd>
    </dl>
    <div class="row">
      <button class="button" type="button" onclick={() => (s.consent = { kind: "registry", spec: { ...spec } })}>Install</button>
    </div>
  </section>
{/if}
{#if s.error}<p class="error" role="alert">{s.error}</p>{/if}

<style>
  .entries { list-style: none; margin: 0; padding: 0; }
  .entry {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: var(--row);
    padding: 2px 8px;
    border: 0;
    border-radius: var(--radius-control);
    background: none;
    color: var(--ink-2);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .entry:not([aria-current="true"]):hover { background: var(--surface-group); }
  .entry[aria-current="true"] { background: var(--selection); color: var(--ink); }
  .version { color: var(--ink-2); }
  .mono { font-family: var(--mono); }
</style>
