<script lang="ts">
  // The MCP tab (J-SET-MCP, D-SET-14): the MCP servers Chat gives an ACP agent in session/new.
  // The built-in Artifactize server is pinned first, on or off per project; then the person's
  // servers, each with its transport, its scope, its switch, Edit and Remove. ACP fixes a
  // session's servers when it starts, so every change applies from the next session.
  import { Dialog } from "bits-ui";
  import Icon from "../shell/Icon.svelte";
  import McpServerForm from "./McpServerForm.svelte";
  import { TRANSPORT_NAMES } from "./mcp-state.svelte";
  import { getSettingsState } from "./settings-state.svelte";
  import type { ChatMcpServer } from "../ipc/client";

  const s = getSettingsState();
  const m = s.mcp;

  /** The agent the form checks transports against: the one chosen, else the first ready for Chat. */
  const agent = $derived(m.agent ?? s.chatAgents.find((each) => s.agentRow(each.id).chat)?.id ?? s.chatAgents[0]?.id ?? null);
  const projectName = $derived(m.project === null ? null : (m.projects.find((project) => project.root === m.project)?.name ?? m.project));

  function where(server: ChatMcpServer): string {
    const transport = server.transport;
    return transport.kind === "stdio" ? [transport.command, ...transport.args].join(" ") : transport.url;
  }

  function scope(server: ChatMcpServer): string {
    return server.scope.kind === "allProjects" ? "All projects" : server.scope.roots.map((root) => m.rootName(root)).join(", ");
  }

  function open(server: ChatMcpServer | null) {
    if (server) m.openEdit(server);
    else m.openAdd();
  }

  /** A switch the library refused turns back to what is saved. */
  async function turn(box: HTMLInputElement, change: (on: boolean) => Promise<boolean>) {
    const on = box.checked;
    if (!(await change(on))) box.checked = !on;
  }
</script>

<p class="muted">Changes apply from the next session: ACP cannot change the MCP servers of a session that has started.</p>
{#if m.error}<p class="error" role="alert">{m.error}</p>{/if}

{#if m.settings}
  {@const builtIn = m.settings.builtIn}
  <section aria-labelledby="mcp-builtin-title" aria-busy={m.builtInBusy}>
    <h2 id="mcp-builtin-title">Artifactize <span class="pinned">Built in</span></h2>
    <div class="row">
      <label for="mcp-project">For</label>
      <select
        id="mcp-project"
        class="input narrow"
        value={m.project ?? ""}
        onchange={(event) => void m.chooseProject(event.currentTarget.value === "" ? null : event.currentTarget.value)}
      >
        <option value="">Every project</option>
        {#each m.projects as project (project.root)}
          <option value={project.root}>{project.name}</option>
        {/each}
      </select>
      <label>
        <input
          type="checkbox"
          checked={builtIn.enabled}
          disabled={m.builtInBusy}
          onchange={(event) => void turn(event.currentTarget, (on) => m.setBuiltIn(on))}
        />
        Give Chat's agents the Artifactize MCP server
      </label>
      {#if m.project !== null && builtIn.enabled !== builtIn.enabledByDefault}
        <button class="button" type="button" disabled={m.builtInBusy} onclick={() => void m.setBuiltIn(null)}
          >Use the default ({builtIn.enabledByDefault ? "on" : "off"})</button
        >
      {/if}
    </div>
    {#if !builtIn.runReferencesAvailable}
      <p class="warn" role="status" data-testid="mcp-no-runs">
        {projectName === null ? "New Chat sessions" : `New Chat sessions in ${projectName}`} will have no Run references: their agent cannot verify
        through Artifactize.
      </p>
    {/if}
  </section>

  <section aria-labelledby="mcp-servers-title">
    <h2 id="mcp-servers-title">Servers</h2>
    {#if m.settings.servers.length === 0}
      <p class="muted">No MCP servers.</p>
    {:else}
      <ul class="servers" aria-label="MCP servers">
        {#each m.settings.servers as server (server.name)}
          <li data-server={server.name}>
            <input
              type="checkbox"
              aria-label="{server.name} on"
              checked={server.enabled}
              disabled={m.switching.has(server.name)}
              onchange={(event) => void turn(event.currentTarget, (on) => m.setEnabled(server.name, on))}
            />
            <span class="name">{server.name}</span>
            <span class="transport">{TRANSPORT_NAMES[server.transport.kind]}</span>
            <span class="where">{where(server)}</span>
            <span class="scope">{scope(server)}</span>
            <button class="button" type="button" onclick={() => open(server)}>Edit</button>
            <button class="button" type="button" onclick={() => m.openRemove(server.name)}>Remove…</button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if m.draft === null}
      <div class="row"><button class="button" type="button" onclick={() => open(null)}><Icon name="add" />Add server</button></div>
    {/if}
  </section>

  {#if m.draft}
    <McpServerForm {agent} />
  {/if}
{/if}

<!-- Remove MCP server: a removal that cannot be undone, said once (J-SET-MCP). -->
<Dialog.Root
  open={m.removing !== null}
  onOpenChange={(open) => {
    if (!open && !m.removing?.busy) m.removing = null;
  }}
>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog remove-mcp">
      <Dialog.Title class="dialog-title">Remove MCP server</Dialog.Title>
      {#if m.removing}
        {@const removing = m.removing}
        <form
          class="dialog-layout"
          onsubmit={(event) => {
            event.preventDefault();
            void m.remove();
          }}
        >
          <div class="dialog-body">
            <p class="removed-name">{removing.name}</p>
            <p class="removed-what">Its settings and saved secrets are removed; sessions that have started keep it until they end.</p>
            {#if removing.error}<p class="refused" role="alert">{removing.error}</p>{/if}
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={removing.busy} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={removing.busy}>Remove</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  /* The built-in server's mark at its header row's right, at the row's weight (D-SET-14). */
  .pinned {
    margin-left: auto;
    font-weight: 400;
    color: var(--ink-2);
  }
  .servers {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  /* One --row row per server: its switch, name, transport, where it runs, scope, then Edit and
     Remove at the right. */
  .servers li {
    display: grid;
    grid-template-columns: max-content max-content max-content minmax(0, 1fr) minmax(0, max-content) max-content max-content;
    align-items: center;
    gap: 8px;
    min-height: var(--row);
  }
  .name {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .transport,
  .scope {
    color: var(--ink-2);
  }
  .where {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--ink-2);
    font: var(--text-small) var(--mono);
  }
  .scope {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  :global(.remove-mcp) .removed-name {
    margin: 0 0 8px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  :global(.remove-mcp) .removed-what {
    margin: 0;
    color: var(--ink-2);
  }
  :global(.remove-mcp) .refused {
    margin: 8px 0 0;
    color: var(--red);
  }
</style>
