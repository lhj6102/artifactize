<script lang="ts">
  // Add or edit an MCP server (J-SET-MCP, D-SET-14): its name, transport (a command and its
  // arguments, or a URL), its environment variables or headers, whose values are write-only, and
  // the projects it is for. A transport the chosen agent does not accept is unavailable and says
  // why; what the library refuses is said under the form in its words.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import Icon from "../shell/Icon.svelte";
  import { TRANSPORT_NAMES } from "./mcp-state.svelte";
  import { getSettingsState } from "./settings-state.svelte";
  import type { ChatMcpTransportKind } from "../ipc/client";

  let { agent }: { agent: string | null } = $props();
  const s = getSettingsState();
  const m = s.mcp;

  const TRANSPORTS: ChatMcpTransportKind[] = ["stdio", "http", "sse"];
  const agentName = $derived(s.chatAgents.find((each) => each.id === agent)?.name ?? agent ?? "");
  const accepts = $derived(agent === null ? undefined : m.accepts.get(agent));
  /** The transports the agent said it does not accept; none while it has not said. */
  const refused = $derived.by(() => {
    const said = accepts?.kind === "known" ? accepts.capabilities : null;
    return said === null ? [] : TRANSPORTS.filter((transport) => !said[transport]);
  });
  const acceptsText = $derived.by(() => {
    if (accepts === undefined || accepts.kind === "loading") return "Asking…";
    if (accepts.kind === "failed") return accepts.error;
    const said = accepts.capabilities;
    if (said === null) return "Takes stdio; HTTP and SSE not known yet";
    return `Takes ${TRANSPORTS.filter((transport) => said[transport]).map((transport) => TRANSPORT_NAMES[transport]).join(", ")}`;
  });
  const stdio = $derived(m.draft?.transport === "stdio");
  /** Saved values go with a change of transport: a variable does not become a header. */
  const dropsSaved = $derived(m.draft !== null && m.draft.savedTransport !== null && m.draft.transport !== m.draft.savedTransport && m.draft.secrets.some((row) => row.saved));
  /** Projects to choose from: those Chat knows, then roots the server has that none of them is. */
  const choices = $derived([
    ...m.projects,
    ...(m.draft?.roots ?? []).filter((root) => !m.projects.some((project) => project.root === root)).map((root) => ({ name: root, root })),
  ]);

  /** Ask what the shown agent takes, as last recorded, whenever another agent is shown. */
  const ask: Attachment = () => {
    const id = agent;
    if (id !== null) untrack(() => void m.readAccepts(id, false));
  };

  function toggleRoot(root: string, on: boolean) {
    const draft = m.draft;
    if (!draft) return;
    draft.roots = on ? [...draft.roots, root] : draft.roots.filter((each) => each !== root);
  }
</script>

{#if m.draft}
  {@const draft = m.draft}
  <section aria-labelledby="mcp-form-title">
    <h2 id="mcp-form-title">{draft.original === null ? "New MCP server" : draft.original}</h2>
    <form
      class="fields"
      aria-label="MCP server"
      onsubmit={(event) => {
        event.preventDefault();
        void m.save();
      }}
    >
      <label for="mcp-name">Name</label>
      <input id="mcp-name" class="input mono" bind:value={draft.name} placeholder="docs-search" autocomplete="off" spellcheck="false" />

      <label for="mcp-agent">Agent</label>
      <div class="agent">
        <select
          id="mcp-agent"
          class="input narrow"
          value={agent ?? ""}
          onchange={(event) => (m.agent = event.currentTarget.value)}
          {@attach ask}
        >
          {#each s.chatAgents as each (each.id)}
            <option value={each.id}>{each.name}</option>
          {/each}
        </select>
        <span class="said" class:error={accepts?.kind === "failed"} data-testid="mcp-accepts">{acceptsText}</span>
        {#if agent !== null}
          {@const id = agent}
          <button class="button" type="button" disabled={accepts?.kind === "loading"} onclick={() => void m.readAccepts(id, true)}>Ask again</button>
        {/if}
      </div>

      <span class="label">Transport</span>
      <div class="transports">
        <div class="row" role="radiogroup" aria-label="Transport">
          {#each TRANSPORTS as transport (transport)}
            <label class:off={refused.includes(transport) && draft.transport !== transport}>
              <input
                type="radio"
                name="mcp-transport"
                value={transport}
                bind:group={draft.transport}
                disabled={refused.includes(transport) && draft.transport !== transport}
              />
              {TRANSPORT_NAMES[transport]}
            </label>
          {/each}
        </div>
        {#each refused as transport (transport)}
          <p class="why" data-testid="mcp-refused-{transport}">{agentName} does not take {TRANSPORT_NAMES[transport]} servers: sessions with it start without them.</p>
        {/each}
      </div>

      {#if stdio}
        <label for="mcp-command">Command</label>
        <input id="mcp-command" class="input mono" bind:value={draft.command} placeholder="/usr/local/bin/docs-mcp" autocomplete="off" spellcheck="false" />
        <label for="mcp-args">Arguments (one per line)</label>
        <textarea id="mcp-args" class="input mono" rows="2" bind:value={draft.argsText} placeholder="--stdio" spellcheck="false"></textarea>
      {:else}
        <label for="mcp-url">URL</label>
        <input id="mcp-url" class="input mono" bind:value={draft.url} placeholder="https://mcp.example.com/mcp" autocomplete="off" spellcheck="false" />
      {/if}

      <span class="label">{stdio ? "Environment" : "Headers"}</span>
      <div class="secrets">
        <ul aria-label={stdio ? "Environment" : "Headers"}>
          {#each draft.secrets as row, at (at)}
            {#if !row.saved || !dropsSaved}
              <li class:removed={row.removed}>
                {#if row.saved}
                  <span class="key mono">{row.key}</span>
                {:else}
                  <input class="input mono" aria-label={stdio ? "Variable" : "Header"} bind:value={row.key} placeholder={stdio ? "API_TOKEN" : "Authorization"} autocomplete="off" spellcheck="false" />
                {/if}
                <input
                  class="input"
                  type="password"
                  aria-label="Value of {row.key || (stdio ? 'the variable' : 'the header')}"
                  bind:value={row.value}
                  disabled={row.removed}
                  placeholder={row.removed ? "Removed on Save" : row.saved ? "Saved; type to replace" : "Value (write-only)"}
                  autocomplete="off"
                  spellcheck="false"
                />
                <button class="button" type="button" onclick={() => m.removeSecret(at)}>{row.saved && row.removed ? "Keep" : "Remove"}</button>
              </li>
            {/if}
          {/each}
        </ul>
        {#if dropsSaved}
          <p class="why">Saving with another transport drops the saved {draft.savedTransport === "stdio" ? "variables" : "headers"}.</p>
        {/if}
        <div class="row">
          <button class="button" type="button" onclick={() => m.addSecret()}><Icon name="add" />{stdio ? "Add variable" : "Add header"}</button>
        </div>
      </div>

      <span class="label">Projects</span>
      <div class="scope">
        <div class="row" role="radiogroup" aria-label="Projects">
          <label><input type="radio" name="mcp-scope" value="allProjects" bind:group={draft.scope} /> All projects</label>
          <label><input type="radio" name="mcp-scope" value="projects" bind:group={draft.scope} /> Chosen projects</label>
        </div>
        {#if draft.scope === "projects"}
          {#if choices.length === 0}
            <p class="why">Chat knows no project yet: start a chat in one first.</p>
          {:else}
            <div class="roots" role="group" aria-label="Chosen projects">
              {#each choices as project (project.root)}
                <label title={project.root}>
                  <input type="checkbox" checked={draft.roots.includes(project.root)} onchange={(event) => toggleRoot(project.root, event.currentTarget.checked)} />
                  {project.name}
                </label>
              {/each}
            </div>
          {/if}
        {/if}
      </div>

      <div class="row">
        <button class="button primary" type="submit" disabled={m.saving}>Save</button>
        <button class="button" type="button" disabled={m.saving} onclick={() => m.closeForm()}>Cancel</button>
      </div>
    </form>
    {#if m.formError}<p class="error" role="alert">{m.formError}</p>{/if}
  </section>
{/if}

<style>
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 480px);
    gap: 8px 12px;
    align-items: start;
    margin-top: 8px;
  }
  .fields > label,
  .fields > .label {
    padding-top: 4px;
    color: var(--label);
  }
  .fields > .row {
    grid-column: 2;
  }
  textarea.input {
    height: auto;
    padding: 4px 8px;
  }
  .mono {
    font-family: var(--mono);
  }
  .agent {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .said,
  .why {
    color: var(--ink-2);
  }
  .said.error {
    color: var(--red);
  }
  .why {
    margin: 0 0 4px;
  }
  .transports .row,
  .scope .row {
    margin: 0 0 4px;
    min-height: var(--control);
  }
  /* A transport the agent does not take: kept in its place, its name in the unavailable ink. */
  label.off {
    color: var(--ink-3);
  }
  .secrets ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .secrets li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) max-content;
    gap: 8px;
    align-items: center;
    margin: 0 0 6px;
  }
  .secrets .key {
    overflow-wrap: anywhere;
  }
  .secrets li.removed .key {
    color: var(--ink-3);
    text-decoration: line-through;
  }
  .secrets .row {
    margin: 0;
  }
  .roots {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
  }
</style>
