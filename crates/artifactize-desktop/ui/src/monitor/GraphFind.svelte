<script lang="ts">
  // The graph's find field, opened with Ctrl+F: the library lists the Artifacts and evals of the
  // shown Run or Current whose names contain the typed text, in the graph's order, an eval as
  // `{Artifact} / {eval}`; with nothing typed, the starred Artifacts of the graph in its order,
  // or how to star one. ↑/↓ choose one, Enter or a click opens it; Esc gives focus back to
  // where it was and closes the field, as leaving it does. Keys mid-composition belong to the
  // input method.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import { call, message, useIpc, type BranchKey, type Found, type Source } from "../ipc/client";
  import { GraphFindState, setGraphFindState } from "./graph-find-state.svelte";
  import { composing } from "../shell/keys";
  import { tone } from "../shell/tone";
  import Icon from "../shell/Icon.svelte";
  import { markIcon, markLabel } from "../shell/icons";

  let {
    source,
    branch,
    onchoose,
    onclose,
  }: {
    source: Source;
    /** The branch shown: with nothing typed, its project's starred Artifacts are listed. */
    branch: BranchKey | null;
    /** Open what was found. */
    onchoose: (found: Found) => void;
    onclose: () => void;
  } = $props();
  const commands = useIpc();
  const f = new GraphFindState();
  setGraphFindState(f);

  /** The answer for the text as typed now, if it has come. */
  const finding = $derived(f.found !== null && f.found.text === f.text ? f.found.finding : null);
  const found = $derived(finding?.found ?? []);
  /** Nothing typed: the list is of the starred Artifacts. */
  const favorites = $derived(f.text.trim() === "");

  /** The field takes focus as it opens, noting what had it, and lists the starred Artifacts;
   * typing asks again, not this. */
  const take: Attachment<HTMLInputElement> = (input) => {
    f.before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    input.focus();
    untrack(find);
  };

  /** Ask the library for the text as typed, or with nothing typed for the starred Artifacts; a
   * slower answer to an older text never shows. */
  function find() {
    const [text, asked] = [f.text, ++f.asked];
    f.active = -1;
    const listing = text.trim() === "";
    if (listing && branch === null) return void (f.found = null);
    call(listing && branch !== null ? commands.favorites(source, branch) : commands.find(source, text)).then(
      (answer) => {
        if (asked !== f.asked) return;
        f.found = { text, finding: answer };
        f.error = null;
      },
      (failure) => {
        if (asked === f.asked) f.error = message(failure);
      },
    );
  }

  function keydown(event: KeyboardEvent) {
    if (composing(event)) return;
    if (event.key === "ArrowDown" && found.length > 0) f.active = (f.active + 1) % found.length;
    else if (event.key === "ArrowUp" && found.length > 0) f.active = f.active <= 0 ? found.length - 1 : f.active - 1;
    else if (event.key === "Enter" && found.length > 0) onchoose(found[Math.max(f.active, 0)]);
    else if (event.key === "Escape") {
      f.before?.focus();
      onclose();
    } else if (event.key !== "Enter") return;
    event.preventDefault();
    event.stopPropagation();
  }

  /** How an entry reads: an Artifact by its whole name, an eval after its Artifact's. */
  const named = (item: Found) => (item.eval === null ? item.artifact : `${item.artifact} / ${item.eval}`);
  /** How wide the list may drop from the field's left edge: up to the work area's right edge
   * less its padding, followed as the window resizes. */
  const room: Attachment<HTMLElement> = (find) => {
    const area = find.closest(".stage-area") ?? document.documentElement;
    const read = () => {
      const pad = Number.parseFloat(getComputedStyle(find).getPropertyValue("--pad")) || 12;
      find.style.setProperty("--find-room", `${Math.max(0, area.getBoundingClientRect().right - find.getBoundingClientRect().left - pad)}px`);
    };
    const sized = new ResizeObserver(read);
    sized.observe(area);
    read();
    return () => sized.disconnect();
  };
</script>

<div class="find" {@attach room}>
  <span class="field"><Icon name="find" /><input
    class="query bare-field"
    type="search"
    spellcheck="false"
    autocomplete="off"
    placeholder="Find an Artifact or an eval"
    aria-label="Find in the graph"
    role="combobox"
    aria-autocomplete="list"
    aria-expanded={found.length > 0}
    aria-controls="graph-found"
    aria-activedescendant={f.active >= 0 ? `graph-found-${f.active}` : undefined}
    bind:value={f.text}
    {@attach take}
    oninput={find}
    onkeydown={keydown}
    onblur={onclose}
  /></span>
  {#if f.error || finding}<div class="drop">
  {#if f.error}
    <p class="note error">{f.error}</p>
  {:else if finding}
    {#if found.length > 0}
      <ul class="found" id="graph-found" role="listbox" aria-label={favorites ? "Favorites" : "Found"}>
        {#each found as item, at (`${item.node}\n${item.tab}`)}
          {@const icon = markIcon(item.glyph, item.tone)}
          <!-- The keys belong to the field, which names the chosen entry as its active one. -->
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <li
            id="graph-found-{at}"
            role="option"
            aria-selected={at === f.active}
            class:active={at === f.active}
            // The press keeps focus in the field, which leaving would close; the click opens.
            onmousedown={(event) => event.preventDefault()}
            onclick={() => onchoose(item)}
          >
            <span class="glyph {tone(item.tone)}">{#if icon}<Icon name={icon} label={markLabel(icon)} />{:else}{item.glyph}{/if}</span><span class="name">{named(item)}</span>
          </li>
        {/each}
      </ul>
    {/if}
    <p class="note" role="status">
      {#if favorites && found.length === 0}No favorites here yet: star an Artifact with the star beside its Detail's title.{:else if found.length === 0}No Artifact or eval matches.{:else if finding.more > 0}{finding.more} more match.{/if}
    </p>
  {/if}
  </div>{/if}
</div>

<style>
  /* Find, opened: the field in the find icon's place among the stage header's tools; what it
     finds drops under it on its left edge, raised, never past the work area's right edge
     (--find-room, measured) and scrolling inside itself (D-OVL-4). */
  .find {
    position: relative;
    flex: 0 1 240px;
    min-width: 120px;
  }
  .field {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--control);
    padding: 0 8px;
    box-sizing: border-box;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink-2);
  }
  .field:focus-within {
    box-shadow: inset 0 0 0 1px var(--current-mark);
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }
  .query {
    flex: 1;
    min-width: 0;
    height: 100%;
    margin: 0;
    padding: 0;
    border: 0;
    outline: none;
    background: none;
    font: var(--text-small) var(--mono);
    color: var(--ink);
  }
  .query:focus-visible {
    outline: none;
  }
  .drop {
    position: absolute;
    z-index: 40;
    left: 0;
    top: calc(100% + 8px);
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
    min-width: min(240px, var(--find-room, 380px));
    width: max-content;
    max-width: min(380px, var(--find-room, 380px));
    max-height: 60vh;
    padding: 6px;
    background: var(--glass-sheen), var(--surface-raised);
    -webkit-backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    box-shadow: 0 2px 8px var(--scrim), inset 0 1px 0 var(--glass-highlight);
    white-space: normal;
  }
  .found {
    flex: 0 1 auto;
    min-height: 0;
    margin: 4px 0 0;
    padding: 0;
    list-style: none;
    overflow: auto;
  }
  .found li {
    color: var(--ink-2);
    display: flex;
    gap: 6px;
    min-height: var(--row-dense);
    align-items: center;
    padding: 0 8px;
    font: var(--text-small) var(--mono);
    border-radius: var(--radius-control);
    cursor: pointer;
  }
  .found li:not(.active):hover {
    background: var(--surface-group);
  }
  .found .active {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
    background: var(--selection);
    color: var(--ink);
  }
  .glyph {
    display: inline-flex;
    flex: none;
  }
  .name {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .note {
    margin: 4px 8px 0;
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .note:empty {
    display: none;
  }
  .note.error {
    color: var(--red);
  }
  input::placeholder { color: var(--ink-2); }
</style>
