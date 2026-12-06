<script lang="ts">
  // D-CHAT-13: what an agent reported about a tool call, in its order, in a tool's details and on
  // a permission card.
  import type { ChatToolContent } from "../ipc/client";
  import { mentionName } from "./mentions";

  let { items }: { items: ChatToolContent[] } = $props();

  const typed = (what: string, mime: string | null) => (mime ? `${what} (${mime})` : what);
</script>

{#each items as item, index (index)}
  {#if item.kind === "text"}
    <pre>{item.text}{item.truncated ? "\n… Output truncated" : ""}</pre>
  {:else if item.kind === "terminal"}
    <pre class="terminal">{item.truncated ? "… Earlier output left out\n" : ""}{item.output}</pre>
  {:else if item.kind === "diff"}
    <div class="diff" aria-label="Diff for {item.diff.path}">
      <p class="label">{item.diff.path}{item.diff.truncated ? " (truncated)" : ""}</p>
      {#if item.diff.oldText !== null}
        <pre class="diff-old">{item.diff.oldText}</pre>
      {/if}
      <pre class="diff-new">{item.diff.newText}</pre>
    </div>
  {:else if item.kind === "image"}
    {#if item.data !== null}
      <img src="data:{item.mimeType};base64,{item.data}" alt={typed("Image", item.mimeType)} />
    {:else}
      <p class="label">{typed("Image", item.mimeType)}</p>
    {/if}
  {:else if item.kind === "audio"}
    <p class="label">{typed("Audio", item.mimeType)}</p>
  {:else if item.kind === "resource"}
    <p class="label">{typed(item.uri || "Resource", item.mimeType)}</p>
    {#if item.text !== null}<pre>{item.text}{item.truncated ? "\n… Output truncated" : ""}</pre>{/if}
  {:else if item.kind === "link"}
    <p class="label">{item.label ? `${item.label} · ${item.uri}` : item.uri}</p>
  {:else if item.kind === "mention"}
    <p class="label">@{mentionName(item.mention)}</p>
  {:else}
    <p class="label">Summary of this chat</p>
  {/if}
{/each}

<style>
  pre, .label { font-family: var(--mono); }
  pre {
    margin: 4px 0 0;
    padding: 6px 8px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    background: var(--surface-input);
    border-radius: var(--radius-control);
    color: var(--ink);
  }
  .label { margin: 6px 0 2px; color: var(--ink-2); overflow-wrap: anywhere; }
  .diff { margin-top: 6px; }
  .diff .label { margin-top: 0; }
  .diff-old, .diff-new { border-left: 2px solid var(--line-group); }
  img {
    display: block;
    max-width: 100%;
    max-height: 320px;
    margin-top: 6px;
    border-radius: var(--radius-control);
  }
</style>
