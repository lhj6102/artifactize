<script lang="ts">
  // + Custom agent (J-SET-CUSTOM-AGENT, D-SET-9): a machine-local ACP agent's fields; secret
  // values are write-only and never echoed back.
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();

  function toggleRemoveSecret(key: string) {
    const existing = s.customAgentDraft.removeSecretKeys;
    s.customAgentDraft.removeSecretKeys = existing.includes(key) ? existing.filter((item) => item !== key) : [...existing, key];
  }
</script>

<section aria-labelledby="custom-agent-title">
  <h2 id="custom-agent-title">{s.customAgentDraft.editing ? s.customAgentDraft.name || s.customAgentDraft.id : "Custom agent"}</h2>
  <form
    class="fields"
    aria-label="Custom agent"
    onsubmit={(event) => {
      event.preventDefault();
      void s.saveCustomAgent();
    }}
  >
    <label for="agent-id">ID</label>
    <input id="agent-id" class="input" bind:value={s.customAgentDraft.id} readonly={s.customAgentDraft.editing} placeholder="my-acp-agent" autocomplete="off" spellcheck="false" />
    <label for="agent-name">Display name</label>
    <input id="agent-name" class="input" bind:value={s.customAgentDraft.name} placeholder="My ACP Agent" autocomplete="off" spellcheck="false" />
    <label for="agent-command">Command</label>
    <input id="agent-command" class="input mono" bind:value={s.customAgentDraft.command} placeholder="my-agent-acp" autocomplete="off" spellcheck="false" />
    <label for="agent-args">Arguments (one per line)</label>
    <textarea id="agent-args" class="input mono" rows="2" bind:value={s.customAgentDraft.argsText} placeholder="acp" spellcheck="false"></textarea>
    <label for="agent-env">Environment (KEY=VALUE per line)</label>
    <textarea id="agent-env" class="input mono" rows="2" bind:value={s.customAgentDraft.envText} placeholder="FOO=bar" spellcheck="false"></textarea>
    <label for="agent-secret-key">Secret environment</label>
    <div class="secret-row">
      <input id="agent-secret-key" class="input mono" bind:value={s.customAgentDraft.secretKey} placeholder="API_TOKEN" autocomplete="off" spellcheck="false" />
      <input
        id="agent-secret-val"
        class="input"
        type="password"
        aria-label="Secret value"
        bind:value={s.customAgentDraft.secretValue}
        placeholder="Value (write-only)"
        autocomplete="off"
        spellcheck="false"
      />
    </div>
    {#if s.customAgentDraft.savedSecretKeys.length > 0}
      <span class="label">Saved secrets</span>
      <div class="saved-secrets">
        {#each s.customAgentDraft.savedSecretKeys as key (key)}
          <label class="mono">
            <input type="checkbox" checked={s.customAgentDraft.removeSecretKeys.includes(key)} onchange={() => toggleRemoveSecret(key)} /> Remove {key}
          </label>
        {/each}
      </div>
    {/if}
    <span></span>
    <label><input type="checkbox" bind:checked={s.customAgentDraft.mcpStdio} /> Connect the one-turn Verify MCP bridge</label>
    <div class="row">
      <button class="button primary" type="submit" disabled={s.saving}>Save</button>
      {#if s.customAgentDraft.editing}
        {@const id = s.customAgentDraft.id}
        <button class="button" type="button" disabled={s.saving} onclick={() => void s.removeAgent(id)}>Remove agent</button>
      {/if}
    </div>
  </form>
</section>
{#if s.error}<p class="error" role="alert">{s.error}</p>{/if}

<style>
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 420px);
    gap: 8px 12px;
    align-items: start;
    margin-top: 8px;
  }
  .fields > label, .fields .label { padding-top: 4px; color: var(--ink-2); }
  .fields .row { grid-column: 2; }
  textarea.input { height: auto; padding: 4px 8px; }
  .secret-row { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .saved-secrets { display: flex; flex-wrap: wrap; gap: 8px; }
  .mono { font-family: var(--mono); }
</style>
