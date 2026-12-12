<script lang="ts">
  // A Run on its code (J-RUN-CODE, D-CODE-2..6): the explorer of the files the Run read at the
  // left, the chosen file's code at the right, read-only, its `artf` and `eval` lines carrying
  // the Run's verdicts on a lens row right above each. The library reads the code the Run kept
  // and lights it from the newest snapshot; a new snapshot reads it again and only the lights
  // change. A click on a declaration opens the same Detail a click on its node opens; the
  // Detail docks over the code's right part, the code keeping its width.
  import { tick, untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import { call, message, useIpc, type BranchKey, type CodeDeclares, type CodeEntry, type CodeMark, type Found, type Tally } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import { useCommands } from "../shell/commands.svelte";
  import { label, plain } from "../shell/keys";
  import { WORDS } from "./graph";
  import { stageSlot, stageTools } from "../shell/stage-state.svelte";
  import Icon from "../shell/Icon.svelte";
  import GraphFind from "./GraphFind.svelte";
  import { CodeViewState, setCodeViewState } from "./code-view-state.svelte";
  import { comment, isOpened, keyOf, lightLook, marks, opening, rows, visible, where, wordLook, type Look, type Opening } from "./code";

  let {
    run,
    branch,
    revision,
    opened = null,
    onopen,
    onclose,
  }: {
    run: string;
    branch: BranchKey;
    /** The browse revision: a new snapshot lights the code again. */
    revision: number;
    /** What the Detail shows, if it is open. */
    opened?: Opening | null;
    onopen: (id: string, tab?: string | null) => void;
    onclose: () => void;
  } = $props();
  const commands = useIpc();
  const app = getAppState();
  const m = app.monitor;
  const s = new CodeViewState();
  setCodeViewState(s);
  const slot = stageSlot();

  /** Read the code again for every new snapshot; only the newest reading shows. */
  const reread: Attachment<HTMLElement> = () => {
    const [id, at] = [run, revision];
    void at;
    const read = untrack(() => ++s.reads);
    call(commands.runCode(id)).then(
      (code) => {
        if (read !== s.reads) return;
        s.code = code;
        s.error = null;
      },
      (failure) => {
        if (read === s.reads) s.error = message(failure);
      },
    );
  };

  /** The files' paths: a Run's code never changes, so this changes only when it is first read. */
  const paths = $derived(s.code?.files.map((file) => file.path).join("\n") ?? "");
  const openedKey = $derived(opened === null ? "" : `${opened.node}\n${opened.tab ?? ""}`);
  /** The file shown: the opened Artifact's or eval's whenever another is opened, else the one
   * a click on the explorer chose. */
  let chosen = $derived.by(() => {
    void paths;
    void openedKey;
    return untrack(() => (s.code ? opening(s.code, opened) : null));
  });
  const file = $derived(s.code?.files.find((each) => each.path === chosen) ?? null);
  const entry = $derived(s.code?.entries.find((each) => each.path === chosen) ?? null);
  const lines = $derived(file ? rows(file) : []);
  const shown = $derived(s.code ? visible(s.code.entries, s.folded) : []);
  /** Where the opened Artifact or eval stands, as a key, so a new snapshot does not move it. */
  const target = $derived.by(() => {
    void paths;
    void openedKey;
    return untrack(() => {
      const at = s.code ? where(s.code, opened) : null;
      return at ? keyOf(at.path, at.number) : null;
    });
  });

  /** Bring the opened declaration's line into the code's upper third, unless a click on it
   * opened it: then it is where the person is looking. */
  const reveal: Attachment<HTMLElement> = (scroller) => {
    const at = target;
    if (at === null || at === s.clicked) return;
    void tick().then(() => {
      const line = scroller.querySelector<HTMLElement>(`[data-decl="${CSS.escape(at)}"]`);
      if (line) scroller.scrollTop = Math.max(0, line.offsetTop - scroller.clientHeight / 3);
    });
  };

  /** A click on a folder folds or unfolds it; on a file it shows its code. */
  function pick(row: CodeEntry) {
    if (!row.folder) chosen = row.path;
    else if (s.folded.has(row.path)) s.folded.delete(row.path);
    else s.folded.add(row.path);
  }

  /** Whether text is selected: a click that ends a selection opens nothing. */
  const selecting = () => !(window.getSelection()?.isCollapsed ?? true);

  /** Open what a declaration declares; a macro's eval line raises its list instead. */
  function act(declares: CodeDeclares, key: string) {
    if (selecting()) return;
    s.menu = null;
    if (declares.kind === "shared") {
      s.menu = key;
      return;
    }
    if (declares.kind === "eval" && declares.mark.verdict === null) return;
    s.clicked = key;
    if (declares.kind === "artifact") onopen(declares.node);
    else onopen(declares.mark.node, declares.mark.tab);
  }

  /** Open one eval: a call's made line or a row of a macro line's list. */
  function openMark(mark: CodeMark, key: string) {
    if (selecting() || mark.verdict === null) return;
    s.menu = null;
    s.clicked = key;
    onopen(mark.node, mark.tab);
  }

  /** A click on the code that is not on a declaration closes the Detail, as the graph's
   * background does. */
  function background(event: MouseEvent) {
    const target = event.target as HTMLElement | null;
    if (target?.closest("[data-decl], .menu") || selecting()) return;
    s.menu = null;
    onclose();
  }

  /** Enter or Space on a focused declaration does what a click does. */
  function keyOn(event: KeyboardEvent, act: () => void) {
    if (!plain(event, "Enter") && !plain(event, " ")) return;
    event.preventDefault();
    act();
  }

  /** Esc or a click outside closes a macro line's list, and does nothing else. */
  function windowKey(event: KeyboardEvent) {
    if (s.menu === null || !plain(event, "Escape")) return;
    s.menu = null;
    event.stopPropagation();
    event.preventDefault();
  }
  function windowPointer(event: PointerEvent) {
    if (s.menu === null) return;
    const target = event.target as HTMLElement | null;
    if (!target?.closest(".menu, [data-decl]")) s.menu = null;
  }

  /** Open what Find found, close the field and give the keyboard to the Detail; the code shows
   * its file and brings its line into view. */
  async function choose(found: Found) {
    s.clicked = null;
    onopen(found.node, found.tab);
    m.finding = false;
    await tick();
    m.panes.detail?.focus();
  }

  useCommands(() => [{ id: "code.find", group: "Code", label: "Find", keys: "Ctrl+F", run: () => (m.finding = true) }]);

  const tally = (value: Tally | null) => (value === null ? "" : `${value.passed}/${value.of}`);
  /** The eval's own name in a call's made line. */
  const evalName = (mark: CodeMark) => mark.name.split(" / ").at(-1) ?? mark.name;
  /** A light's look on a declaration's mark and lens, or an eval's verdict's. */
  function look(declares: CodeDeclares): Look {
    return declares.kind === "eval" ? wordLook(declares.mark) : lightLook(declares.light);
  }
</script>

<svelte:window onkeydowncapture={windowKey} onpointerdowncapture={windowPointer} />

{#snippet finder()}
  <GraphFind source={{ kind: "run", run }} {branch} onchoose={(found) => void choose(found)} onclose={() => (m.finding = false)} />
{/snippet}

{#snippet light(look: Look, name: string)}
  <span class="light" style:--light="var({look.colour})"><Icon name={look.icon} label={name} /></span>
{/snippet}

<!-- Code's tools among the stage header's: Find (D-CODE-1); the zoom and Fit are the graph's. -->
<div class="code-tools" role="group" aria-label="Code tools" {@attach stageTools(slot)}>
  {#if m.finding}
    {@render finder()}
  {:else}
    <button class="tool" aria-label="Find ({label('Ctrl+F')})" title="Find" aria-keyshortcuts="Control+F" disabled={!s.code} onclick={() => (m.finding = true)}><Icon name="find" /></button>
  {/if}
</div>

<div class="code" class:covered={opened !== null} data-graph-area data-read={revision} {@attach reread}>
  {#if !s.code}
    <p class="note">{s.error ?? "Reading the Run's code…"}</p>
  {:else}
    <nav class="explorer" aria-label="The Run's code">
      <ul role="tree">
        {#each shown as row (row.path)}
          <li role="treeitem" aria-selected={row.path === chosen} aria-expanded={row.folder ? !s.folded.has(row.path) : undefined}>
            <button class="row" class:chosen={row.path === chosen} style:--depth={row.depth} onclick={() => pick(row)}>
              {#if row.folder}
                <Icon name={s.folded.has(row.path) ? "fold" : "unfold"} />
                <Icon name={s.folded.has(row.path) ? "folder-closed" : "folder-open"} />
              {:else}
                <span class="twisty"></span>
                <Icon name="file" />
              {/if}
              <span class="name">{row.name}</span>
              {#if row.light}
                <span class="roll">{@render light(lightLook(row.light), WORDS[row.light])}<span class="tally">{tally(row.tally)}</span></span>
              {/if}
            </button>
          </li>
        {/each}
      </ul>
    </nav>
    <section class="view" aria-label="Code">
      {#if file}
        <header class="file">
          <span class="path">{file.path}</span>
          {#if entry?.light}
            <span class="roll">{@render light(lightLook(entry.light), WORDS[entry.light])}<span class="tally">{tally(entry.tally)}</span></span>
          {/if}
        </header>
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="scroller" {@attach reveal} onclick={background}>
          <div class="lines">
            {#each lines as line (line.number)}
              {@const [code, note] = comment(line.text)}
              {#if line.declares}
                {@const declares = line.declares}
                {@const key = keyOf(file.path, line.number)}
                {@const seen = look(declares)}
                {@const indent = line.text.length - line.text.trimStart().length}
                {@const notRun = declares.kind === "eval" && declares.mark.verdict === null}
                <div class="decl" class:opened={isOpened(declares, opened)} class:inert={notRun} data-decl={key} style:--light="var({seen.colour})">
                  <div
                    class="pair"
                    role="button"
                    tabindex={notRun ? -1 : 0}
                    aria-disabled={notRun}
                    aria-current={isOpened(declares, opened) ? "true" : undefined}
                    aria-haspopup={declares.kind === "shared" ? "listbox" : undefined}
                    aria-expanded={declares.kind === "shared" ? s.menu === key : undefined}
                    onclick={() => act(declares, key)}
                    onkeydown={(event) => keyOn(event, () => act(declares, key))}
                  >
                    <div class="lensrow">
                      <span class="mark"></span><span class="no"></span>
                      <span class="lens">
                        {#if indent > 0}<span class="indent">{" ".repeat(indent)}</span>{/if}
                        <span class="light"><Icon name={seen.icon} /></span>
                        {#if declares.kind === "eval"}
                          <span class="word">{seen.word}</span>
                          {#if declares.mark.verdict?.detail}<span>{declares.mark.verdict.detail}</span>{/if}
                        {:else if declares.light === null}
                          <span>{seen.word}</span>
                        {:else}
                          <span class="tally">{tally(declares.tally)}</span>
                        {/if}
                      </span>
                    </div>
                    <div class="line">
                      <span class="mark"><span class="light"><Icon name={seen.icon} label={declares.kind === "eval" ? seen.word : declares.light === null ? seen.word : WORDS[declares.light]} /></span></span>
                      <span class="no">{line.number}</span>
                      <span class="src">{code}{#if note}<span class="comment">{note}</span>{/if}</span>
                    </div>
                  </div>
                  {#if declares.kind === "shared" && s.menu === key}
                    <div class="menu" role="listbox" aria-label="The Artifacts the macro made">
                      {#each declares.evals as mark (mark.tab)}
                        {@const each = wordLook(mark)}
                        <button
                          role="option"
                          aria-selected={opened?.tab === mark.tab}
                          class:active={opened?.tab === mark.tab}
                          style:--light="var({each.colour})"
                          disabled={mark.verdict === null}
                          onclick={() => openMark(mark, key)}
                        >
                          <span class="light"><Icon name={each.icon} /></span>
                          <span class="mono">{mark.name}</span>
                          <span class="word">{each.word}</span>
                        </button>
                      {/each}
                    </div>
                  {/if}
                </div>
                {#if declares.kind === "artifact"}
                  {#each marks(declares) as mark (mark.tab)}
                    {@const each = wordLook(mark)}
                    <!-- A call's evals, each a line of its own without a number (D-CODE-6). -->
                    <div
                      class="line made"
                      class:opened={opened?.tab === mark.tab}
                      class:inert={mark.verdict === null}
                      data-decl={`${key}:${mark.tab}`}
                      style:--light="var({each.colour})"
                      role="button"
                      tabindex={mark.verdict === null ? -1 : 0}
                      aria-disabled={mark.verdict === null}
                      aria-current={opened?.tab === mark.tab ? "true" : undefined}
                      onclick={() => openMark(mark, key)}
                      onkeydown={(event) => keyOn(event, () => openMark(mark, key))}
                    >
                      <span class="mark"><span class="light"><Icon name={each.icon} label={each.word} /></span></span>
                      <span class="no"></span>
                      <span class="src"><span class="guide"></span>{evalName(mark)}</span>
                      <span class="lens">
                        <span class="word">{each.word}</span>
                        {#if mark.verdict?.detail}<span>{mark.verdict.detail}</span>{/if}
                      </span>
                    </div>
                  {/each}
                {/if}
              {:else}
                <div class="line">
                  <span class="mark"></span>
                  <span class="no">{line.number}</span>
                  <span class="src">{code}{#if note}<span class="comment">{note}</span>{/if}</span>
                </div>
              {/if}
            {/each}
          </div>
        </div>
      {:else}
        <p class="note">This Run read no code.</p>
      {/if}
    </section>
  {/if}
</div>

<style>
  .code-tools {
    display: flex;
    align-items: center;
    gap: 2px;
    min-width: 0;
    font-size: var(--text-small);
    white-space: nowrap;
  }
  /* Two columns under the stage header (D-CODE-2): the explorer and the chosen file's code. The
   * Detail pops out over the code's right part, --editor-gap in from its edge; the lenses end at
   * its left edge (--cover). */
  .code {
    container-type: inline-size;
    --cover: 0px;
    display: grid;
    grid-template-columns: 240px minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
    min-height: 0;
    height: 100%;
    background: var(--surface-app);
  }
  /* The width the stage's dock takes (GraphStage), in this area's width. */
  .code.covered {
    --cover: calc(min(clamp(var(--detail-min), var(--detail-width, min(46cqw, 680px)), 100cqw), max(0px, calc(100cqw - var(--graph-keep) - var(--editor-gap)))) + var(--editor-gap));
  }
  .note {
    grid-column: 1 / -1;
    margin: 0;
    padding: 6px var(--pad);
    color: var(--ink-2);
  }
  .explorer {
    min-height: 0;
    overflow: auto;
    padding: 4px 0;
    border-right: 1px solid var(--line-panel);
    background: var(--surface-panel);
    font-size: var(--text-small);
  }
  .explorer ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    height: var(--row-dense);
    padding: 0 var(--pad) 0 calc(8px + var(--depth, 0) * 12px);
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--ink);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .row:hover {
    background: var(--surface-group);
  }
  .row:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
  .row.chosen {
    background: var(--selection);
    box-shadow: inset 2px 0 0 var(--current-mark);
  }
  .row.chosen .name {
    color: var(--ink-bright);
  }
  .twisty {
    flex: none;
    width: var(--icon);
  }
  .name {
    min-width: 0;
    margin-left: 2px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .roll {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 6px;
    margin-left: auto;
  }
  .light {
    display: inline-flex;
    color: var(--light);
  }
  .tally {
    color: var(--ink-2);
    font-size: var(--text-label);
    font-variant-numeric: tabular-nums;
  }
  .view {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
  }
  .file {
    display: flex;
    align-items: center;
    gap: 8px;
    height: var(--row-head);
    padding: 0 var(--pad);
    border-bottom: 1px solid var(--line-section);
    background: var(--surface-panel);
    font-size: var(--text-small);
    color: var(--ink);
  }
  .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
  }
  .scroller {
    min-height: 0;
    overflow: auto;
  }
  /* Lines never wrap: a long one runs past the edge and the code scrolls sideways (D-CODE-3). */
  .lines {
    width: max-content;
    min-width: 100%;
    padding: 4px 0 8px;
    font: var(--text-small) / 20px var(--mono);
    color: var(--ink);
  }
  .line,
  .lensrow {
    display: grid;
    grid-template-columns: 20px 36px max-content;
    align-items: center;
    height: 20px;
    white-space: pre;
  }
  .mark {
    display: grid;
    place-items: center;
    height: 20px;
  }
  .no {
    padding-right: 12px;
    color: var(--ink-3);
    text-align: right;
    font-variant-numeric: tabular-nums;
    user-select: none;
  }
  .comment {
    color: var(--ink-2);
  }
  /* The lens: on its own row right above the declaration, at the line's indent, cut at the
   * code's or the Detail's edge (D-CODE-4). */
  .lensrow {
    height: 18px;
    user-select: none;
  }
  .lens {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    max-width: calc(100cqw - 240px - 56px - var(--cover) - var(--pad));
    overflow: hidden;
    font: var(--text-label) / 18px var(--font);
    color: var(--ink-2);
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .lens > :last-child {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .indent {
    flex: none;
    margin-right: -6px;
    font: var(--text-small) var(--mono);
    white-space: pre;
  }
  .word {
    flex: none;
    color: var(--light);
  }
  /* A declaration, its lens row and its line, takes the pointer as one (D-CODE-5). */
  .decl {
    position: relative;
  }
  .pair,
  .made {
    cursor: pointer;
  }
  .inert .pair,
  .made.inert {
    cursor: text;
  }
  .decl:not(.inert) .pair:hover,
  .made:not(.inert):hover {
    background: var(--surface-group);
  }
  .pair:focus-visible,
  .made:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
  .decl.opened .pair,
  .made.opened {
    background: var(--selection);
    box-shadow: inset 2px 0 0 var(--current-mark);
  }
  .decl.opened .src {
    color: var(--ink-bright);
  }
  /* The evals a call expands to: lines of their own without a number (D-CODE-6). */
  .made {
    grid-template-columns: 20px 36px max-content max-content;
  }
  .made .src {
    color: var(--ink-2);
    font-family: var(--font);
  }
  .guide {
    display: inline-block;
    width: 1px;
    height: 20px;
    margin: 0 10px 0 2px;
    vertical-align: top;
    background: var(--line-group);
  }
  .made .lens {
    margin-left: 12px;
    font-size: var(--text-small);
  }
  /* A macro eval line's list: the Artifacts the macro made it for, under the line (D-SYS-2). */
  .menu {
    position: absolute;
    z-index: 3;
    top: 100%;
    left: 56px;
    width: 320px;
    padding: 4px 0;
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    background: var(--glass-sheen), var(--surface-raised);
    -webkit-backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    box-shadow: 0 2px 8px var(--scrim), inset 0 1px 0 var(--glass-highlight);
    font: var(--text-small) / 16px var(--font);
  }
  .menu button {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: var(--row-dense);
    padding: 0 10px;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--ink);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .menu button:hover:not(:disabled) {
    background: var(--surface-group);
  }
  .menu button:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
  .menu button.active {
    background: var(--selection);
  }
  .menu .mono {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
  }
  .menu .word {
    margin-left: auto;
  }
</style>
