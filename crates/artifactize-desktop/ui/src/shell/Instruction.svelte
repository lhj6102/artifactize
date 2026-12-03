<script lang="ts">
  // An instruction as written, inline in the text around it, each Artifact it names an Artifact
  // reference (D-INS-13): the Artifact mark in --ink-2, then the name in --accent, over one
  // straight 1px --ink-3 line under both that continues on every line the name wraps onto; the
  // mark stays with the name's first letter. Under the pointer the line gives way to a square
  // --accent-soft face; its title is the Artifact's path. A reference is a link, focusable with
  // the --focus ring, that a click or Enter opens as the place showing it says; one that cannot
  // open there now is the mark and the name alone, with no line and no face.
  import type { InstructionPart } from "../ipc/client";
  import Icon from "./Icon.svelte";
  import { plain } from "./keys";

  let {
    parts,
    opener = () => null,
  }: {
    parts: InstructionPart[];
    /** What opening the Artifact `name` does here now, or `null` when it cannot open here. */
    opener?: (name: string) => (() => void) | null;
  } = $props();

  /** A click opens the reference alone: what holds the instruction takes no click of its own. */
  function click(event: MouseEvent, open: () => void) {
    event.stopPropagation();
    open();
  }

  function keydown(event: KeyboardEvent, open: () => void) {
    if (!plain(event, "Enter")) return;
    event.preventDefault();
    event.stopPropagation();
    open();
  }
</script>

{#snippet named(name: string)}<span class="lead"><Icon name="artifact" />{name.slice(0, 1)}</span>{name.slice(1)}{/snippet}

<!-- Inline, with no whitespace of its own between the parts: the text keeps its own. -->
{#each parts as part, at (at)}{#if part.kind === "text"}{part.text}{:else}{@const open = opener(part.name)}{#if open}<span class="ref link" role="link" tabindex="0" title={part.path ?? part.name} data-reference={part.name} onclick={(event) => click(event, open)} onkeydown={(event) => keydown(event, open)}>{@render named(part.name)}</span>{:else}<span class="ref" title={part.path ?? part.name} data-reference={part.name}>{@render named(part.name)}</span>{/if}{/if}{/each}

<style>
  /* The mark keeps the name's first letter, so it never ends a line alone. */
  .lead {
    white-space: nowrap;
  }
  .lead :global(.icon) {
    margin-right: 3px;
    color: var(--ink-2);
  }
  /* One straight line under the mark and the name together, drawn again on every line the name
     wraps onto; no box, border, fill or rounded corner. */
  .link {
    padding-bottom: 1px;
    color: var(--accent);
    background-image: linear-gradient(var(--ink-3), var(--ink-3));
    background-position: 0 100%;
    background-size: 100% 1px;
    background-repeat: no-repeat;
    -webkit-box-decoration-break: clone;
    box-decoration-break: clone;
    cursor: pointer;
  }
  /* Under the pointer the square face alone, in place of the line. */
  .link:hover {
    background-color: var(--accent-soft);
    background-image: none;
  }
  .link:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }
</style>
