<script lang="ts">
  // A session's actions (J-CHAT-SESSIONS): for an agent's session Commit with evidence…
  // (J-CHAT-COMMIT), then Rename…, Pin or Unpin, Archive or Unarchive, and Remove…, from the
  // more icon on its row in the Pane or among its stage tools. A menu of the
  // app's own (the raised menu surface and rows of app.css), opened by a click or the keyboard,
  // its rows chosen with the arrows and Enter, closed with Esc or a click outside it. What each
  // action does is the library's; the dialogs it opens are Chat's.
  import { DropdownMenu } from "bits-ui";
  import type { ChatSession } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import Icon from "../shell/Icon.svelte";

  let { session, place }: { session: ChatSession; place: "row" | "stage" } = $props();

  const c = getAppState().chat;
  let open = $state(false);
  const running = $derived(session.activity !== "idle" || session.outcome === "running");
  const archived = $derived(session.shelf === "archived");
  const busy = $derived(c.shelving.has(session.id));
  /** One name in both places: on a row, the row it stands on says which chat. */
  const label = "Chat actions";
  /** Why archiving or removing waits: the agent's session would end under the running turn. */
  const stopFirst = $derived(running ? "Stop the running turn first" : undefined);
  /** Commit with evidence asks the session's ACP agent, whose own permission cards guard Git. */
  const agent = $derived(session.target?.engine === "acp" && !archived);
  const cannotCommit = $derived(stopFirst ?? session.unavailable ?? undefined);
</script>

<DropdownMenu.Root bind:open>
  <DropdownMenu.Trigger>
    {#snippet child({ props })}
      <button {...props} class={place === "row" ? "more" : "tool"} class:open aria-label={label} title={label}><Icon name="more" /></button>
    {/snippet}
  </DropdownMenu.Trigger>
  <DropdownMenu.Portal>
    <DropdownMenu.Content class="menu session-menu" align="end" sideOffset={4} aria-label={label}>
      {#if agent}
        <DropdownMenu.Item class="menu-item" disabled={cannotCommit !== undefined} title={cannotCommit} onSelect={() => void c.openCommit(session)}>Commit with evidence…</DropdownMenu.Item>
        <DropdownMenu.Separator class="menu-separator" />
      {/if}
      <DropdownMenu.Item class="menu-item" onSelect={() => c.openRename(session)}>Rename…</DropdownMenu.Item>
      {#if !archived}
        <DropdownMenu.Item class="menu-item" disabled={busy} onSelect={() => void c.shelve(session.id, session.shelf === "pinned" ? "listed" : "pinned")}>
          {session.shelf === "pinned" ? "Unpin" : "Pin"}
        </DropdownMenu.Item>
      {/if}
      <DropdownMenu.Item class="menu-item" disabled={busy || (running && !archived)} title={archived ? undefined : stopFirst} onSelect={() => void c.shelve(session.id, archived ? "listed" : "archived")}>
        {archived ? "Unarchive" : "Archive"}
      </DropdownMenu.Item>
      <DropdownMenu.Separator class="menu-separator" />
      <DropdownMenu.Item class="menu-item" disabled={running} title={stopFirst} onSelect={() => c.openRemove(session)}>Remove…</DropdownMenu.Item>
    </DropdownMenu.Content>
  </DropdownMenu.Portal>
</DropdownMenu.Root>

<style>
  /* On a session's row (D-CHAT-19): the more icon alone in the row's last 36px cell, the cell's
   * whole height its button, drawn while the pointer or the keyboard is on the row or its menu
   * is open, in the age's place. */
  .more {
    position: absolute;
    top: 0;
    right: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    width: var(--row-pane);
    height: var(--row-pane);
    margin: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--ink-2);
    cursor: pointer;
    opacity: 0;
  }
  .more:hover,
  .more.open {
    color: var(--ink);
  }
  .more.open,
  .more:focus-visible,
  :global(.session-row:hover) .more,
  :global(.session-row:focus-within) .more {
    opacity: 1;
  }
  .more:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
</style>
