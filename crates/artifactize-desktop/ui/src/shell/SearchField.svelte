<script lang="ts">
  // A search: the query as text, with completion of its last term in a dropdown. ↑/↓ choose a
  // suggestion, Tab or Enter take it, Esc closes the dropdown, then puts the starting query
  // back, then leaves for the list. Keys mid-composition belong to the input method.
  import { raisedRoom } from "./raised-room";
  import type { Completion } from "../ipc/client";
  import { SearchFieldState, setSearchFieldState } from "./search-field-state.svelte";
  import { composing } from "./keys";

  let {
    value = $bindable(),
    input = $bindable(),
    label,
    placeholder,
    reset = "",
    complete,
    onleave,
  }: {
    value: string;
    input?: HTMLInputElement;
    /** The field's accessible name. */
    label: string;
    placeholder: string;
    /** The starting query Esc puts back. */
    reset?: string;
    /** Candidates for the last term of a query. */
    complete: (query: string) => Promise<Completion>;
    /** Leave the field for the list. */
    onleave: () => void;
  } = $props();
  const q = new SearchFieldState();
  setSearchFieldState(q);

  /** Each request supersedes the ones before it, so a slow answer never reopens the dropdown. */

  const room = raisedRoom("below");
  const open = $derived(q.completion !== null && q.completion.candidates.length > 0);

  /**
   * Ask for candidates of the last term. An empty term, as after a space, offers every key
   * only when `always` (↓, or a key just taken).
   */
  async function suggest(always = false) {
    const ask = ++q.asked;
    const answer = await complete(value);
    if (ask !== q.asked || document.activeElement !== input) return;
    q.completion = always || answer.keep !== value ? answer : null;
    q.active = -1;
  }

  function close() {
    q.asked++;
    q.completion = null;
    q.active = -1;
  }

  /** Put `candidate` in place of the last term; a key keeps the dropdown open for its values. */
  function accept(candidate: string) {
    if (!q.completion) return;
    const key = candidate.endsWith(":");
    value = q.completion.keep + candidate + (key ? "" : " ");
    close();
    if (key) void suggest(true);
  }

  function keydown(event: KeyboardEvent) {
    if (composing(event)) return;
    const candidates = q.completion?.candidates ?? [];
    if (event.key === "ArrowDown") {
      if (open) q.active = (q.active + 1) % candidates.length;
      else void suggest(true);
    } else if (event.key === "ArrowUp" && open) {
      q.active = q.active <= 0 ? candidates.length - 1 : q.active - 1;
    } else if ((event.key === "Tab" || event.key === "Enter") && open && !event.shiftKey) {
      accept(candidates[Math.max(q.active, 0)]);
    } else if (event.key === "Enter") {
      onleave();
    } else if (event.key === "Escape") {
      if (open) close();
      else if (value !== reset) value = reset;
      else onleave();
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }
</script>

<div class="search">
  <input
    class="query"
    type="search"
    spellcheck="false"
    autocomplete="off"
    {placeholder}
    aria-label={label}
    role="combobox"
    aria-autocomplete="list"
    aria-expanded={open}
    aria-controls="search-suggestions"
    aria-activedescendant={open && q.active >= 0 ? `search-suggestion-${q.active}` : undefined}
    bind:value
    bind:this={input}
    // Whether a term is still being typed (a space inside a quoted value does not end it) is
    // the library's answer: its completion keeps the whole query when none is.
    oninput={() => (value === "" ? close() : void suggest())}
    onkeydown={keydown}
    onblur={close}
  />
  {#if open && q.completion}
    <ul class="suggestions" {@attach room} id="search-suggestions" role="listbox" aria-label="Suggestions">
      {#each q.completion.candidates as candidate, at (candidate)}
        <li
          id="search-suggestion-{at}"
          role="option"
          aria-selected={at === q.active}
          class:active={at === q.active}
          onmousedown={(event) => {
            // Keep focus in the field; the click takes the suggestion.
            event.preventDefault();
            accept(candidate);
          }}
        >
          {candidate}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .search {
    position: relative;
    padding: 8px var(--pad);
    border-bottom: 1px solid var(--line-group);
  }
  /* A field one step below the Pane, outlined by the faintest line. */
  .query {
    width: 100%;
    height: var(--control);
    font: var(--text-small) var(--mono);
    padding: 0 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink);
  }
  .suggestions {
    position: absolute;
    z-index: 10;
    left: var(--pad);
    right: var(--pad);
    margin: 2px 0 0;
    padding: 4px 0;
    list-style: none;
    max-height: min(240px, var(--raised-height, 240px));
    overflow: auto;
    background: var(--glass-sheen), var(--surface-raised);
    -webkit-backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    box-shadow: 0 2px 8px var(--scrim), inset 0 1px 0 var(--glass-highlight);
  }
  /* A long name is cut with an ellipsis inside its row. */
  .suggestions li {
    color: var(--ink-2);
    min-height: var(--row-dense);
    padding: 2px 8px;
    font: var(--text-small) var(--mono);
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .suggestions li:not(.active):hover {
    background: var(--surface-group);
  }
  .suggestions .active {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
    background: var(--selection);
    color: var(--ink);
  }
</style>
