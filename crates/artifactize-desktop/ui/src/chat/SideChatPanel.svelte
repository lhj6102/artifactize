<script lang="ts">
  // The side chat (J-CHAT-SIDE, D-CHAT-36): docked at the conversation's right as Changes is, a
  // session of its own on the shown session's checkout with its agent, started from a summary of
  // the shown conversation. Its answers stay here; Quote in chat puts one into the shown
  // session's composer, unsent (D-CHAT-37). It works while the shown session's turn runs.
  import type { Snippet } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import type { ChatTurn } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import { composing, plain } from "../shell/keys";
  import Icon from "../shell/Icon.svelte";
  import Panel from "../shell/Panel.svelte";
  import { mentionIcon } from "./mentions";
  import { answer } from "./side-state.svelte";

  let { message, body }: {
    /** A person's message, as the conversation shows one. */
    message: Snippet<[ChatTurn]>;
    /** What the agent did in a turn and how it ended, as the conversation shows it. */
    body: Snippet<[ChatTurn, string | null]>;
  } = $props();
  const app = getAppState();
  const { chat } = app;
  const side = chat.side;
  const turns = $derived(side.turns);
  const running = $derived((side.view?.activity ?? "idle") !== "idle");
  const typed = $derived(side.composer.shown);
  /** The side chats of the shown session other than the one shown, newest first. */
  const earlier = $derived(side.sides.filter((item) => item.id !== side.id));

  /** How long ago `at` (an RFC 3339 time) was, as the Pane says it. */
  function age(at: string, now: number): string {
    const seconds = Math.max(0, (now - Date.parse(at)) / 1000);
    if (seconds < 60) return "now";
    if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
    if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`;
    return `${Math.floor(seconds / 86400)}d`;
  }

  /** The side chat follows its newest line as it streams. */
  const following: Attachment<HTMLElement> = (log) => {
    void turns;
    log.scrollTop = log.scrollHeight;
  };

  function composerKey(event: KeyboardEvent) {
    if (composing(event) || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void chat.sendSide();
    } else if (event.key === "Escape" && running) {
      event.preventDefault();
      event.stopPropagation();
      void side.stop();
    }
  }

  function keydown(event: KeyboardEvent) {
    if (event.defaultPrevented || !plain(event, "Escape")) return;
    event.preventDefault();
    side.close();
  }
</script>

<Panel title="Side chat" focused={false} onkeydown={keydown}>
  {#snippet actions()}
    {#if side.id !== null}
      <button class="button small quiet" onclick={() => { side.fresh(); side.field?.focus({ preventScroll: true }); }}>New side chat</button>
    {/if}
    <button class="button small" aria-label="Close (Esc)" aria-keyshortcuts="Escape" onclick={() => side.close()}>Close</button>
  {/snippet}
  <div class="side">
    <div class="log" role="log" aria-label="Side chat" {@attach following}>
      {#if turns.length === 0}
        <!-- A side chat with no message yet: the one sentence its empty place says, then the
             earlier side chats of this session, any of which it can show again. -->
        <p class="quiet">Ask about this chat here; the answers stay out of it until you quote one.</p>
        {#if earlier.length > 0}
          <ul class="earlier" aria-label="Earlier side chats">
            {#each earlier as item (item.id)}
              <li>
                <button class="earlier-row" onclick={() => void side.show(item.id)}>
                  <span class="title">{item.title}</span>
                  <span class="age">{age(item.updatedAt, app.now)}</span>
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      {/if}
      {#each turns as turn, at (at)}
        {@render message(turn)}
        <div class="turn">
          {@render body(turn, side.id)}
          {#if turn.state.kind !== "running" && turn.state.kind !== "waitingPermission" && answer(turn.blocks) !== ""}
            {@const said = answer(turn.blocks)}
            <button class="button small quiet quote" onclick={() => void chat.quoteSide(said)}>Quote in chat</button>
          {/if}
        </div>
      {/each}
    </div>
    <div class="composer">
      {#if side.error}<p class="error" role="status">{side.error}</p>{/if}
      <div class="box">
        {#if side.composer.attached.length > 0}
          <ul class="chips" aria-label="Attachments">
            {#each side.composer.attached as item, at (at)}
              <li class="chip">
                {#if item.attachment.kind === "mention"}<Icon name={mentionIcon(item.attachment.mention)} />{:else}<Icon name="file" />{/if}
                <span class="chip-name">{item.name}</span>
                <button class="button icon-button quiet chip-remove" title="Remove {item.name}" aria-label="Remove {item.name}" onclick={() => side.composer.detach(at)}><Icon name="remove" /></button>
              </li>
            {/each}
          </ul>
        {/if}
        <textarea
          class="bare-field"
          rows="2"
          aria-label="Side chat message"
          placeholder="Ask about this chat…"
          bind:this={side.field}
          value={typed}
          oninput={(event) => side.composer.type(event.currentTarget.value)}
          onkeydown={composerKey}
        ></textarea>
        <div class="row">
          <span class="spacer"></span>
          {#if side.stopping}
            <span class="stopping" role="status"><span class="tone-running"><Icon name="running" /></span>Stopping…</span>
          {:else if running}
            <button class="button icon-button" title="Stop (Esc)" aria-label="Stop (Esc)" aria-keyshortcuts="Escape" onclick={() => void side.stop()}><Icon name="stop" /></button>
          {:else}
            <button class="button icon-button primary" title="Send (Enter)" aria-label="Send (Enter)" aria-keyshortcuts="Enter" disabled={typed.trim() === "" || side.sending} onclick={() => void chat.sendSide()}><Icon name="send" /></button>
          {/if}
        </div>
      </div>
    </div>
  </div>
</Panel>

<style>
  /* The side chat's turns over its composer, the panel's whole height. */
  .side {
    display: grid;
    grid-template-rows: minmax(0, 1fr) auto;
    height: 100%;
    min-height: 0;
  }
  .log {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-height: 0;
    overflow: auto;
    padding: 4px var(--pad) 12px;
  }
  .quiet {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .error {
    margin: 0 0 6px;
    color: var(--red);
    font-size: var(--text-small);
    overflow-wrap: anywhere;
  }
  /* The earlier side chats, rows as the Pane's sessions are (D-CHAT-1). */
  .earlier {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .earlier-row {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: var(--row-pane);
    padding: 0 8px;
    border: 0;
    border-radius: var(--radius-control);
    background: none;
    color: var(--ink-2);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .earlier-row:hover { background: var(--surface-group); }
  .earlier-row:focus-visible { outline: 2px solid var(--focus); outline-offset: -2px; }
  .earlier-row .title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .earlier-row .age {
    color: var(--ink-2);
    font-variant-numeric: tabular-nums;
  }
  .turn {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  /* Quote in chat: a small quiet button under the answer it quotes (D-CHAT-37). */
  .quote { align-self: flex-start; }
  /* The side chat's composer, the conversation's composer in the panel's width (D-CHAT-6). */
  .composer {
    padding: 0 var(--pad) 12px;
  }
  .box {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-chip);
    background: var(--surface-input);
  }
  .box:has(textarea:focus) {
    outline: 1px solid var(--current-mark);
    outline-offset: -2px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .chip {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    min-width: 0;
    height: var(--control);
    padding: 0 2px 0 8px;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-chip);
    font-family: var(--mono);
    color: var(--ink-2);
  }
  .chip-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  textarea {
    min-height: 36px;
    max-height: 12em;
    padding: 0;
    border: 0;
    outline: none;
    resize: none;
    field-sizing: content;
    background: none;
    color: var(--ink);
    font: inherit;
  }
  textarea::placeholder { color: var(--ink-2); }
  .row {
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .spacer { flex: 1; }
  .stopping {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--ink-2);
    font-size: var(--text-small);
  }
</style>
