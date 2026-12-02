<script lang="ts">
  // An API provider's setup (J-SET-KEY, D-SET-10) or a custom provider's form (J-SET-CUSTOM,
  // D-SET-6). Keys are typed, saved and never read back.
  import type { EndpointApi, Provider } from "../ipc/client";
  import Icon from "../shell/Icon.svelte";
  import { PROVIDER_NAMES } from "./provider-names";
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();

  const aliasChoices = $derived(s.providers?.aliasTargets ?? []);
  const APIS: Record<EndpointApi, string> = {
    openaiResponses: "OpenAI Responses",
    openaiChat: "OpenAI Chat Completions",
    anthropic: "Anthropic Messages",
    gemini: "Gemini",
  };
  const ROOTS: Record<EndpointApi, string> = {
    openaiResponses: "https://api.openai.com/v1",
    openaiChat: "http://localhost:11434/v1",
    anthropic: "https://api.anthropic.com",
    gemini: "https://generativelanguage.googleapis.com",
  };

  /** The chosen built-in API provider's key status. */
  const keyStatus = $derived.by(() => {
    const choice = s.choice;
    return choice.kind === "provider" ? (s.providers?.keys.find((key) => key.provider === choice.provider) ?? null) : null;
  });
  /** A saved custom provider's state in its header row. */
  const customRow = $derived(s.choice.kind === "custom" ? s.providerRow(s.choice) : null);

  function saveKey(event: SubmitEvent, provider: Provider) {
    event.preventDefault();
    void s.saveKey(provider);
  }

  function saveCustom(event: SubmitEvent) {
    event.preventDefault();
    void s.saveCustom();
  }
</script>

{#if s.choice.kind === "provider"}
  {@const provider = s.choice.provider}
  {@const set = keyStatus !== null && keyStatus.source !== "absent"}
  <section aria-labelledby="key-title">
    <h2 id="key-title">
      {PROVIDER_NAMES[provider]}
      {#if keyStatus}
        <span class="state" class:muted={!set} data-testid="provider-state"><span class="dot" class:on={set}></span>{set ? "Key set" : "No key"}</span>
      {/if}
    </h2>
    <dl class="facts" aria-label="{PROVIDER_NAMES[provider]} setup">
      <dt>Key</dt>
      <dd data-testid="key-{provider}">
        {#if !keyStatus}
          …
        {:else if keyStatus.source === "environment"}
          set from the environment ({keyStatus.variable}){keyStatus.saved ? "; a key is also saved here" : ""}
        {:else if keyStatus.source === "saved"}
          saved here
        {:else}
          not set
        {/if}
      </dd>
      <dt>Chat</dt>
      <dd>direct · artifactize tools</dd>
      <dt>Review</dt>
      <dd>artifactize harness</dd>
    </dl>
    <form class="row" onsubmit={(event) => saveKey(event, provider)}>
      <input id="provider-key" class="input" type="password" bind:value={s.key} aria-label="API key" placeholder="Paste a key to save" autocomplete="off" spellcheck="false" />
      <button class="button" type="submit" disabled={s.saving}>Save key</button>
      {#if keyStatus?.saved}
        <button class="button" type="button" disabled={s.saving} onclick={() => void s.removeKey(provider)}>Remove saved key</button>
      {/if}
    </form>
  </section>
{:else}
  <section aria-labelledby="custom-title">
    <h2 id="custom-title">
      {s.choice.kind === "custom" ? s.choice.name : "Custom provider"}
      {#if customRow}
        <span class="state" class:muted={!customRow.connected} data-testid="provider-state"
          ><span class="dot" class:on={customRow.connected}></span>{customRow.connected ? (s.draft.kind === "endpoint" ? "Endpoint set" : "Key set") : "No key"}</span
        >
      {/if}
    </h2>
    <form class="fields" onsubmit={saveCustom} aria-label="Custom provider">
      <label for="custom-name">Name</label>
      <input
        id="custom-name"
        class="input"
        bind:value={s.draft.name}
        readonly={s.choice.kind === "custom"}
        placeholder="my-provider"
        autocomplete="off"
        spellcheck="false"
      />
      <span class="label">Kind</span>
      <div class="row" role="radiogroup" aria-label="Kind">
        <label><input type="radio" name="custom-kind" value="alias" bind:group={s.draft.kind} /> alias of an API provider</label>
        <label><input type="radio" name="custom-kind" value="endpoint" bind:group={s.draft.kind} /> endpoint</label>
      </div>
      {#if s.draft.kind === "alias"}
        <label for="custom-provider">Provider</label>
        <select id="custom-provider" class="input" bind:value={s.draft.provider}>
          {#each aliasChoices as provider (provider)}
            <option value={provider}>{PROVIDER_NAMES[provider]}</option>
          {/each}
        </select>
      {:else}
        <label for="custom-api">API</label>
        <div class="api-choice">
          <select id="custom-api" class="input" bind:value={s.draft.api}>
            {#each Object.entries(APIS) as [value, name] (value)}
              <option {value}>{name}</option>
            {/each}
          </select>
          <span aria-hidden="true"><Icon name="unfold" /></span>
        </div>
        <label for="custom-url">Base URL</label>
        <input id="custom-url" class="input" bind:value={s.draft.url} placeholder={ROOTS[s.draft.api]} autocomplete="off" spellcheck="false" />
        <label for="custom-key">Key</label>
        <input
          id="custom-key"
          class="input"
          type="password"
          bind:value={s.draft.key}
          disabled={s.draft.noKey}
          placeholder={s.draft.saved ? "Saved; type to replace" : "Optional"}
          autocomplete="off"
          spellcheck="false"
        />
        <span></span>
        <label><input type="checkbox" bind:checked={s.draft.noKey} /> No key</label>
      {/if}
      <div class="row">
        <button class="button primary" type="submit" disabled={s.saving}>Save</button>
        {#if s.choice.kind === "custom"}
          {@const name = s.choice.name}
          <button class="button" type="button" disabled={s.saving} onclick={() => void s.removeCustom(name)}>Remove provider</button>
        {/if}
      </div>
    </form>
  </section>
{/if}
{#if s.error}<p class="error" role="alert">{s.error}</p>{/if}

<style>
  /* D-SET-5: the state at the header row's right, at its weight. */
  .state {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
    font-weight: 400;
    color: var(--ink);
  }
  .state.muted { color: var(--ink-2); }
  .dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--surface-panel);
    box-shadow: inset 0 0 0 1.5px var(--ink-2);
  }
  .dot.on { background: var(--ink); box-shadow: none; }
  .api-choice { position: relative; min-width: 0; }
  .api-choice select {
    appearance: none;
    width: 100%;
    padding-inline-end: calc(var(--control) + 4px);
    text-overflow: ellipsis;
  }
  .api-choice span {
    position: absolute;
    inset: 0 6px 0 auto;
    display: flex;
    align-items: center;
    color: var(--ink-2);
    pointer-events: none;
  }
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 420px);
    gap: 8px 12px;
    align-items: center;
    margin-top: 8px;
  }
  .fields .row { grid-column: 2; }
  .label { color: var(--label); }
</style>
