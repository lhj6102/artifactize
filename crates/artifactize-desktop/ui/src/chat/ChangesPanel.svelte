<script lang="ts">
  // The Changes panel (J-CHAT-CHANGES, D-CHAT-31): docked at the conversation's right as the
  // Detail is, what the agent reported changing in one turn or in the whole session, file by
  // file, as the library reads its `diff` reports. At its top, the evals verify would run again
  // on the branch as it is now, read from the branch's Current checked as Check all checks it,
  // which also catches what a command changed. A click on a line writes a comment on it, which
  // becomes the next message in the composer (D-CHAT-32).
  import { tick, untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import type { ChatChangeSummary, ChatDiffLine, ChatSession } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import { composing, plain } from "../shell/keys";
  import { keyOf } from "../monitor/monitor-state.svelte";
  import Icon from "../shell/Icon.svelte";
  import Panel from "../shell/Panel.svelte";
  import Section from "../shell/Section.svelte";
  import ScanState from "./ScanState.svelte";
  import { lineComment, type ChangedLine } from "./changes-state.svelte";

  let { session, oncomment }: { session: ChatSession; oncomment: (text: string) => void } = $props();
  const app = getAppState();
  const { current, chat } = app;
  const panel = chat.changes;
  const scope = $derived(panel.shown?.scope ?? "turn");
  const changes = $derived(panel.changes);
  const view = $derived(current.of(session.branchKey) ? current.view : null);
  /** The check's last word: what would run, once a check of the whole checkout ended. */
  const checked = $derived(view && view.scannedAt !== null && view.scan.state !== "scanning" ? view.wouldRun : null);
  let field = $state<HTMLTextAreaElement>();

  const key = $derived(keyOf(session.branchKey));
  const unavailable = $derived(session.unavailable !== null);

  /** While the panel shows in Chat, the session's branch is checked as Check all checks it,
   * once per opening: not again as the conversation streams. */
  const checking: Attachment = () => {
    void key;
    if (app.mode !== "chat" || unavailable) return;
    const branch = untrack(() => session.branchKey);
    untrack(() => void current.open(branch).then(() => {
      if (current.of(branch)) void current.scan(branch);
    }));
    return () => current.close(branch);
  };

  function counted({ added, removed }: { added: number; removed: number }): string {
    return `+${added} −${removed}`;
  }

  function total(summary: ChatChangeSummary): string {
    return `${summary.files} ${summary.files === 1 ? "file" : "files"} ${counted(summary)}`;
  }

  function marker(line: ChatDiffLine): string {
    return line.kind === "added" ? "+" : line.kind === "removed" ? "−" : " ";
  }

  async function comment(at: ChangedLine) {
    panel.commenting = { ...at, text: "" };
    await tick();
    field?.focus();
  }

  function add(line: ChatDiffLine) {
    const writing = panel.commenting;
    if (!writing || writing.text.trim() === "") return;
    oncomment(lineComment(writing.path, line.kind, line.text, writing.text));
    panel.commenting = null;
  }

  function commentKey(event: KeyboardEvent) {
    if (composing(event) || !plain(event, "Escape")) return;
    event.preventDefault();
    event.stopPropagation();
    panel.commenting = null;
  }

  function keydown(event: KeyboardEvent) {
    if (event.defaultPrevented || composing(event) || !plain(event, "Escape")) return;
    event.preventDefault();
    panel.close();
  }
</script>

<Panel title="Changes" focused={false} onkeydown={keydown} attach={checking}>
  {#snippet actions()}
    <button class="button small" aria-label="Close (Esc)" aria-keyshortcuts="Escape" onclick={() => panel.close()}>Close</button>
  {/snippet}
  <div class="changes">
    <div class="views">
      <div role="tablist" aria-label="Changes of">
        <button class="view" role="tab" aria-selected={scope === "turn"} onclick={() => panel.choose("turn")}>This turn</button>
        <span class="bar" aria-hidden="true">|</span>
        <button class="view" role="tab" aria-selected={scope === "session"} onclick={() => panel.choose("session")}>This session</button>
      </div>
      {#if changes}<span class="total" role="status">{total(changes.summary)}</span>{/if}
    </div>
    <Section name="Would run" folds={false}>
      {#if session.unavailable !== null}
        <p class="quiet">{session.unavailable}</p>
      {:else}
        <div class="check">
          <ScanState branch={session.branchKey} />
          <button class="button small quiet" disabled={current.scanning || current.loading || !view} onclick={() => void current.scan(session.branchKey)}>Check again</button>
        </div>
        {#if checked && checked.length === 0}
          <p class="quiet">Nothing would run again.</p>
        {:else if checked}
          <ul class="evals" aria-label="Would run">
            {#each checked as item (item.node)}
              <li>
                <span class="tone-running"><Icon name="run" label="Would run" /></span>
                <span class="mono">{item.artifact}/{item.name}</span>
                <span class="quiet">{item.title}</span>
              </li>
            {/each}
          </ul>
        {/if}
      {/if}
    </Section>
    <Section name="Files" folds={false}>
      <p class="quiet note">Only the edits the agent reported are shown here; what a command changed shows only in what would run.</p>
      {#if panel.error}
        <p class="error">{panel.error}</p>
      {:else if !changes}
        <p class="quiet">Loading…</p>
      {:else if changes.files.length === 0}
        <p class="quiet">The agent reported no edits here.</p>
      {/if}
      {#each changes?.files ?? [] as file (file.path)}
        <div class="file" role="group" aria-label="Changes to {file.path}">
          <p class="file-head">
            <span class="mono path">{file.path}</span>
            <span class="counts">{counted(file)}{file.truncated ? " (truncated)" : ""}</span>
          </p>
          {#each file.hunks as hunk, at (at)}
            <div class="hunk">
              {#each hunk.lines as line, number (number)}
                {@const here = panel.commenting?.path === file.path && panel.commenting.hunk === at && panel.commenting.line === number}
                <button class="line {line.kind}" class:commenting={here} aria-label="Comment on {line.kind} line: {line.text}" onclick={() => void comment({ path: file.path, hunk: at, line: number })}>
                  <span class="marker" aria-hidden="true">{marker(line)}</span><span class="text">{line.text}</span>
                </button>
                {#if here && panel.commenting}
                  {@const writing = panel.commenting}
                  <div class="comment">
                    <textarea
                      bind:this={field}
                      rows="2"
                      aria-label="Comment on this line"
                      placeholder="Comment on this line"
                      value={writing.text}
                      oninput={(event) => (panel.commenting = { ...writing, text: event.currentTarget.value })}
                      onkeydown={commentKey}
                    ></textarea>
                    <div class="comment-actions">
                      <button class="button small" onclick={() => (panel.commenting = null)}>Cancel</button>
                      <button class="button small primary" disabled={writing.text.trim() === ""} onclick={() => add(line)}>Add to message</button>
                    </div>
                  </div>
                {/if}
              {/each}
            </div>
          {/each}
        </div>
      {/each}
    </Section>
  </div>
</Panel>

<style>
  .changes {
    min-width: 0;
    padding-bottom: 12px;
  }
  /* The turns shown, a plain text choice as the Detail's Summary and log are (index.md). */
  .views {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    padding: 0 var(--pad) 8px;
  }
  .views [role="tablist"] {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .view {
    margin: 0 -4px;
    padding: 0 4px 2px;
    border: 0;
    background: none;
    font: inherit;
    color: var(--ink-2);
    cursor: pointer;
  }
  .view:not([aria-selected="true"]):hover {
    color: var(--ink);
    background: var(--surface-group);
  }
  .view[aria-selected="true"] {
    color: var(--ink);
    box-shadow: inset 0 -2px 0 var(--current-mark);
  }
  .view:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
  }
  .bar { color: var(--ink-3); }
  .total, .counts {
    color: var(--ink-2);
    font-size: var(--text-small);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .quiet {
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  p { margin: 0 0 6px; }
  .error {
    color: var(--red);
    font-size: var(--text-small);
  }
  .mono { font-family: var(--mono); }
  .check {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: var(--row-dense);
    font-size: var(--text-small);
  }
  .evals {
    margin: 4px 0 0;
    padding: 0;
    list-style: none;
  }
  .evals li {
    display: grid;
    grid-template-columns: var(--icon) max-content minmax(0, 1fr);
    align-items: center;
    gap: 8px;
    min-height: var(--row-dense);
    font-size: var(--text-small);
  }
  .evals li > span {
    display: inline-flex;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .file { margin-top: 10px; }
  .file-head {
    display: flex;
    align-items: baseline;
    gap: 8px;
    margin-bottom: 4px;
  }
  .path {
    min-width: 0;
    color: var(--ink);
    font-size: var(--text-small);
    overflow-wrap: anywhere;
  }
  /* An edit's lines, drawn as a tool's diff is (D-CHAT-13), one line a click target. */
  .hunk {
    margin-top: 4px;
    padding: 4px 0;
    border-left: 2px solid var(--line-group);
    border-radius: var(--radius-control);
    background: var(--surface-input);
  }
  .line {
    display: flex;
    width: 100%;
    margin: 0;
    padding: 0 8px;
    border: 0;
    background: none;
    color: var(--ink);
    font-family: var(--mono);
    font-size: var(--text-small);
    text-align: left;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  .line:hover, .line.commenting { background: var(--surface-group); }
  .line:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
  }
  .line.removed .text, .line.kept .text { color: var(--ink-2); }
  .marker {
    flex: none;
    width: 1.5ch;
    color: var(--ink-3);
  }
  .line.added .marker { color: var(--green); }
  .line.removed .marker { color: var(--red); }
  .text { min-width: 0; }
  .comment {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 4px 8px 6px;
  }
  textarea {
    box-sizing: border-box;
    width: 100%;
    padding: 6px 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink);
    font: inherit;
    font-size: var(--text-small);
    resize: vertical;
  }
  textarea:focus {
    outline: 1px solid var(--current-mark);
    outline-offset: -2px;
  }
  .comment-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
</style>
