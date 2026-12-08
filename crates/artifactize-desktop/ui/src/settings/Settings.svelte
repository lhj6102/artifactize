<script lang="ts">
  // Settings (J-SETTINGS): Agents holds every agent's CLI sign-in, the API providers' keys, the
  // custom agents and providers and the models each lists; MCP holds the MCP servers Chat gives
  // an ACP agent when a session starts (J-SET-MCP); Usage what Chat and Agent evals cost
  // (J-SET-USAGE); Review holds the sign-off idle grace; Notifications holds whether Chat's turns
  // and failed scheduled verifies reach the system's notifications (J-SET-NOTIFY); Schedules holds
  // the scheduled verifies (J-SET-SCHEDULE); Team store holds the team store, its teams and CI tokens. Secrets are never shown, except a new CI token once until dismissed; a typed key or token
  // leaves the state as soon as it is submitted.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import { useIpc } from "../ipc/client";
  import { useCommands } from "../shell/commands.svelte";
  import AgentsTab from "./AgentsTab.svelte";
  import McpTab from "./McpTab.svelte";
  import NotificationsTab from "./NotificationsTab.svelte";
  import TeamStore from "./TeamStore.svelte";
  import ReviewTab from "./ReviewTab.svelte";
  import SchedulesTab from "./SchedulesTab.svelte";
  import UsageTab from "./UsageTab.svelte";
  import { SettingsState, setSettingsState } from "./settings-state.svelte";
  import { getAppState } from "../shell/app.svelte";

  let { active, onclose }: { active: boolean; onclose?: () => void } = $props();
  const s = new SettingsState(useIpc());
  /** The window's reviewer and a newer release: Settings' header holds them (D-SET-1). */
  const app = getAppState();
  const { launch, release } = app;
  setSettingsState(s);

  const TABS = [
    { id: "agents", label: "Agents" },
    { id: "mcp", label: "MCP" },
    { id: "usage", label: "Usage" },
    { id: "review", label: "Review" },
    { id: "notifications", label: "Notifications" },
    { id: "schedules", label: "Schedules" },
    { id: "remote", label: "Team store" },
  ] as const;

  /** Read every time Settings opens: another process may have signed in or out, or saved a
   * key. A sign-in in progress keeps what it shows. */
  const reload: Attachment = () => {
    if (active) untrack(() => {
      void app.schedules.read();
      if (!s.signingIn) void s.load();
    });
  };

  /** ← and → move between the tabs, as a tab list does. */
  function tabKey(event: KeyboardEvent) {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const at = TABS.findIndex((tab) => tab.id === app.settingsTab);
    app.settingsTab = TABS[(at + (event.key === "ArrowRight" ? 1 : TABS.length - 1)) % TABS.length].id;
    document.getElementById(`settings-tab-${app.settingsTab}`)?.focus();
  }

  useCommands(() =>
    active ? [{ id: "settings.refresh", group: "Settings", label: "Refresh settings", run: () => void s.load() }] : [],
  );
</script>

<div class="settings" {@attach reload}>
  <header>
    <h1 id="settings-title">Settings</h1>
    <div class="tabs" role="tablist" aria-label="Settings">
      {#each TABS as tab (tab.id)}
        <button
          id="settings-tab-{tab.id}"
          role="tab"
          class="tab"
          aria-selected={app.settingsTab === tab.id}
          aria-controls="settings-panel-{tab.id}"
          tabindex={app.settingsTab === tab.id ? 0 : -1}
          onclick={() => (app.settingsTab = tab.id)}
          onkeydown={tabKey}>{tab.label}</button
        >
      {/each}
    </div>
    <div class="spacer"></div>
    {#if launch}<span class="reviewer">Reviewer {launch.reviewer}</span>{/if}
    {#if release.notice}
      <button class="button" onclick={() => (release.open = true)}>{release.notice.latest} available</button>
    {/if}
    {#if onclose}<button class="button" aria-keyshortcuts="Escape" onclick={onclose}>Close</button>{/if}
  </header>
  {#if app.settingsTab === "agents"}
    <div class="dialog-body" id="settings-panel-agents" role="tabpanel" aria-labelledby="settings-tab-agents">
      <AgentsTab />
    </div>
  {:else if app.settingsTab === "mcp"}
    <div class="dialog-body" id="settings-panel-mcp" role="tabpanel" aria-labelledby="settings-tab-mcp">
      <McpTab />
    </div>
  {:else if app.settingsTab === "usage"}
    <div class="dialog-body" id="settings-panel-usage" role="tabpanel" aria-labelledby="settings-tab-usage">
      <UsageTab />
    </div>
  {:else if app.settingsTab === "notifications"}
    <div class="dialog-body" id="settings-panel-notifications" role="tabpanel" aria-labelledby="settings-tab-notifications">
      <NotificationsTab />
    </div>
  {:else if app.settingsTab === "schedules"}
    <div class="dialog-body" id="settings-panel-schedules" role="tabpanel" aria-labelledby="settings-tab-schedules">
      <SchedulesTab />
    </div>
  {:else if app.settingsTab === "remote"}
    <div class="dialog-body" id="settings-panel-remote" role="tabpanel" aria-labelledby="settings-tab-remote">
      <TeamStore />
    </div>
  {:else}
    <div class="dialog-body" id="settings-panel-review" role="tabpanel" aria-labelledby="settings-tab-review">
      <ReviewTab />
    </div>
  {/if}
</div>

<style>
  /* The dialog around it keeps one size, 900 × 640px, on every tab and in every state (D-SET-1):
     App.svelte opens it as `.dialog.settings-dialog`, which app.css sizes; this fills it. */
  .settings {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
  }
  header {
    display: flex;
    flex: none;
    align-items: center;
    gap: 16px;
    flex-wrap: nowrap;
    margin-bottom: 12px;
  }
  .spacer {
    flex: 1;
  }
  /* The name the app claims reviews as, cut inside the header when long. */
  .reviewer {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--ink-2);
  }
  header > :global(button), .tabs { flex: none; }
  h1 {
    margin: 0;
    font-size: var(--text-title);
    font-weight: 600;
  }
  .tabs {
    display: flex;
    gap: 2px;
  }
  /* Text tabs: the active one in ink with the current mark beneath it. */
  .tab {
    font: inherit;
    border: 0;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    height: var(--control);
    padding: 0 10px;
    background: none;
    color: var(--ink-2);
    cursor: pointer;
  }
  .tab:not([aria-selected="true"]):hover {
    color: var(--ink);
  }
  .tab[aria-selected="true"] {
    color: var(--ink);
    border-bottom-color: var(--current-mark);
  }
  .settings :global(.muted) {
    color: var(--ink-2);
    margin: 0 0 8px;
  }
  /* Sections under the inspector's header rows, without the fold icon: opened above by a group
     line, the name at 12px semibold in ink; a long name wraps inside its column. */
  .settings :global(section) {
    border-top: 1px solid var(--line-group);
    padding: 0 0 12px;
  }
  .settings :global(section > h2) {
    display: flex;
    align-items: center;
    min-height: var(--row);
    margin: 0 0 4px;
    font-size: var(--text-small);
    font-weight: 600;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .settings :global(.facts) {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 4px 16px;
    margin: 0 0 8px;
  }
  .settings :global(label) {
    color: var(--label);
  }
  .settings :global(dt) {
    color: var(--ink-2);
  }
  .settings :global(dd) {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .settings :global(.row) {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
    margin: 6px 0;
  }
  /* Fields sit one step below the panel, outlined by the faintest line. */
  .settings :global(.input) {
    font: inherit;
    height: var(--control);
    padding: 0 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink);
    min-width: 0;
    flex: 1;
  }
  .settings :global(.narrow) {
    flex: 0 0 auto;
  }
  .settings :global(.login) {
    display: grid;
    grid-template-columns: max-content minmax(0, 420px);
    gap: 8px 12px;
    align-items: center;
    margin-top: 12px;
  }
  .settings :global(.login .row) {
    grid-column: 2;
  }
  /* The URL a sign-in printed: wrapping, selectable text one step below the panel. */
  .settings :global(pre.url) {
    margin: 0 0 6px;
    padding: 6px 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    font: var(--text-small) / 1.5 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }
  /* One row per model (D-SET-11): its name in ink, its ID beside it. */
  .settings :global(.models) {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .settings :global(.models li) {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-height: var(--row);
    overflow-wrap: anywhere;
  }
  .settings :global(.models code) {
    color: var(--ink-2);
    font: var(--text-small) var(--mono);
  }
  .settings :global(.warn) {
    color: var(--yellow);
  }
  .settings :global(.notice) {
    color: var(--green);
  }
  .settings :global(.error) {
    color: var(--red);
  }
</style>
