<script lang="ts">
  // The Agents tab (J-SET-AGENTS, D-SET-3): one list at the left in two groups, Agents (the
  // built-in ones, the Registry installs, the custom agents, then Add from Registry and Custom
  // agent) and API providers (the built-in ones, the custom providers, then Custom provider),
  // each row with its connection dot and what it can do; the chosen one's setup at the right.
  import Icon from "../shell/Icon.svelte";
  import AgentSetup from "./AgentSetup.svelte";
  import CustomAgentForm from "./CustomAgentForm.svelte";
  import InstallConsent from "./InstallConsent.svelte";
  import ModelsSection from "./ModelsSection.svelte";
  import ProviderSetup from "./ProviderSetup.svelte";
  import RegistrySetup from "./RegistrySetup.svelte";
  import { PROVIDER_NAMES } from "./provider-names";
  import { getSettingsState, sameChoice, type Choice, type Row } from "./settings-state.svelte";

  const s = getSettingsState();
</script>

{#snippet row(choice: Choice, label: string, state: Row)}
  <li>
    <button class="choice" aria-current={sameChoice(s.choice, choice) ? "true" : undefined} onclick={() => s.choose(choice)}>
      <span
        class="dot"
        class:on={state.connected}
        class:signing={state.signingIn}
        class:error={!state.signingIn && state.error}
        aria-label={state.signingIn ? "Signing in" : state.error ? "Error" : state.connected ? "Connected" : "Not connected"}
      ></span>
      <span class="label">{label}</span>
      <span class="caps">
        {#if state.chat !== null}<span class:off={!state.chat}>Chat</span>{/if}
        {#if state.review !== null}<span class:off={!state.review}>Review</span>{/if}
      </span>
    </button>
  </li>
{/snippet}

{#snippet add(choice: Choice, label: string)}
  <li>
    <button class="choice add" aria-current={sameChoice(s.choice, choice) ? "true" : undefined} onclick={() => s.choose(choice)}
      ><Icon name="add" />{label}</button
    >
  </li>
{/snippet}

<div class="agents">
  <nav aria-label="Agents and API providers">
    <h3 id="agents-group">Agents</h3>
    <ul aria-labelledby="agents-group">
      {#each s.agentInfos as agent (agent.id)}
        {@render row({ kind: "agent", id: agent.id }, agent.name, s.agentRow(agent.id))}
      {/each}
      {#each s.otherAgents as agent (agent.id)}
        {@render row({ kind: "agent", id: agent.id }, agent.name, s.agentRow(agent.id))}
      {/each}
      {@render add({ kind: "registry" }, "Add from Registry")}
      {@render add({ kind: "newAgent" }, "Custom agent")}
    </ul>
    <h3 id="providers-group">API providers</h3>
    <ul aria-labelledby="providers-group">
      {#each s.providers?.builtin ?? [] as provider (provider)}
        {@const choice = { kind: "provider", provider } as const}
        {@render row(choice, PROVIDER_NAMES[provider], s.providerRow(choice))}
      {/each}
      {#each s.providers?.custom ?? [] as one (one.name)}
        {@const choice = { kind: "custom", name: one.name } as const}
        {@render row(choice, one.name, s.providerRow(choice))}
      {/each}
      {@render add({ kind: "newProvider" }, "Custom provider")}
    </ul>
  </nav>

  <div class="setup">
    {#if s.choice.kind === "agent"}
      <AgentSetup />
    {:else if s.choice.kind === "registry"}
      <RegistrySetup />
    {:else if s.choice.kind === "newAgent"}
      <CustomAgentForm />
    {:else}
      <ProviderSetup />
    {/if}
    {#if s.choice.kind === "agent" || s.choice.kind === "provider" || s.choice.kind === "custom"}
      <ModelsSection />
    {/if}
    {#if s.choice.kind === "agent"}
      {@const id = s.choice.id}
      {@const trusted = s.trustRecords.filter((record) => record.agentId === id)}
      <section aria-labelledby="trust-title">
        <h2 id="trust-title">Workspace trust</h2>
        {#if trusted.length === 0}
          <p class="muted">No trusted workspaces.</p>
        {:else}
          <ul class="list" aria-label="Trusted workspaces">
            {#each trusted as record (record.scopeLabel)}
              <li>
                <span class="path">{record.scopeLabel}</span>
                <span class="muted">{record.scope.kind === "gitRepo" ? "Git repository" : "Folder"}</span>
                <button class="button" type="button" onclick={() => void s.revokeTrust(record.agentId, record.scope)}>Revoke</button>
              </li>
            {/each}
          </ul>
        {/if}
      </section>
    {/if}
  </div>
</div>

<InstallConsent />

<style>
  /* D-SET-3: the list at the left, the chosen setup at the right; the list scrolls with the tab. */
  .agents {
    display: grid;
    grid-template-columns: 240px minmax(0, 1fr);
    gap: 16px;
    min-height: 0;
  }
  nav h3 {
    margin: 8px 0 2px;
    padding: 0 8px;
    font-size: var(--text-label);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--ink-2);
  }
  nav h3:first-child { margin-top: 0; }
  nav ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .choice {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    text-align: left;
    font: inherit;
    color: var(--ink-2);
    background: none;
    border: 0;
    border-radius: var(--radius-control);
    min-height: var(--row);
    padding: 2px 8px;
    cursor: pointer;
  }
  .choice:not([aria-current="true"]):hover { background: var(--surface-group); }
  .choice[aria-current="true"] { background: var(--selection); color: var(--ink); }
  .label { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* The connection dot (D-SET-3): filled when connected, a hollow ring when not, yellow while
     signing in. */
  .dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--surface-panel);
    box-shadow: inset 0 0 0 1.5px var(--ink-2);
  }
  .dot.on { background: var(--ink); box-shadow: none; }
  .dot.signing { background: var(--yellow); box-shadow: none; }
  .dot.error { background: var(--red); box-shadow: none; }
  /* What it can do: shown, never switched; one it cannot use yet in --ink-3. */
  .caps { display: flex; gap: 8px; flex: none; font-size: var(--text-small); color: var(--ink-2); }
  .caps .off { color: var(--ink-3); }
  .setup { min-width: 0; }
  .list { list-style: none; margin: 0; padding: 0; }
  .list li { display: flex; align-items: center; gap: 8px; min-height: var(--row); }
  .path { flex: 1; min-width: 0; overflow-wrap: anywhere; }
</style>
