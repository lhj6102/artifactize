<script lang="ts">
  // The composer's context gauge (J-CHAT-USAGE): a ring filled to the share of its context the
  // session uses, as its agent reports it, with what it cost. A click opens its popover
  // (J-CHAT-USAGE-DETAIL): the context in tokens, and what the session, today and the session's
  // project cost, as the Chat daemon sums the agents' reports; Usage in Settings opens the
  // Usage tab. Nothing is estimated: a cost no agent reported reads `—`.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import type { ChatContextUsage } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import { composing } from "../shell/keys";
  import { raisedRoom } from "../shell/raised-room";
  import { cost, tokens } from "./agent-commands";
  import { spent } from "./usage.svelte";

  let { session, usage }: { session: string; usage: ChatContextUsage } = $props();
  const app = getAppState();
  const sums = app.chatUsage;

  const share = $derived(Math.min(1, usage.used / usage.size));
  const percent = $derived(Math.round(share * 100));
  const reported = $derived(usage.cost?.amount != null ? cost(usage.cost.amount, usage.cost.currency) : null);
  const reading = $derived(`${tokens(usage.used)} of ${tokens(usage.size)} tokens${reported ? `, ${reported}` : ""}`);
  const open = $derived(sums.open === session);
  const read = $derived(sums.sessions.get(session) ?? null);
  const failed = $derived(sums.errors.get(session) ?? null);

  let trigger: HTMLButtonElement;

  /** One report as its values: a view that brings the same report again changes nothing. */
  const report = $derived(`${session} ${usage.used} ${usage.size} ${usage.cost?.amount ?? ""}`);
  /** Each report the agent sends may change the sums: read them again, so the popover opens on
   * the current ones. */
  const follow: Attachment = () => {
    if (report) untrack(() => void sums.read(session));
  };

  const room = raisedRoom("above");
  /** A click outside closes the popover, and so does Esc, which then does nothing else. */
  const dismiss: Attachment<HTMLElement> = (popover) => {
    const outside = (event: PointerEvent) => {
      const path = event.composedPath();
      if (!path.includes(popover) && !path.includes(trigger)) sums.close();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || composing(event)) return;
      event.preventDefault();
      event.stopPropagation();
      sums.close();
      trigger.focus({ preventScroll: true });
    };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
    };
  };

  function settings() {
    sums.close();
    app.openSettings("usage");
  }
</script>

<div class="gauge">
  <button
    class="usage"
    class:high={share >= 0.8}
    aria-label={`Usage: ${reading}`}
    aria-haspopup="dialog"
    aria-expanded={open}
    bind:this={trigger}
    onclick={() => sums.toggle(session)}
    {@attach follow}
  >
    <span
      role="meter"
      aria-label="Context used"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent}
      aria-valuetext={reading}
    >
      <svg class="ring" viewBox="0 0 16 16" aria-hidden="true">
        <circle cx="8" cy="8" r="6" pathLength="100" />
        <circle class="used" cx="8" cy="8" r="6" pathLength="100" stroke-dasharray={`${share * 100} 100`} />
      </svg>
      <span>{percent}%</span>
      {#if reported}<span>{reported}</span>{/if}
    </span>
  </button>
  {#if open}
    <div class="popover" role="dialog" aria-label="Usage" {@attach room} {@attach dismiss}>
      <dl class="sums">
        <dt>Context</dt>
        <dd>{tokens(usage.used)} of {tokens(usage.size)} tokens</dd>
        <dt>This session</dt>
        <dd data-usage="session">{read ? spent(read.session.cost) : "…"}</dd>
        <dt>Today</dt>
        <dd data-usage="today">{read ? spent(read.today.cost) : "…"}</dd>
        <dt>This project</dt>
        <dd data-usage="project">{read ? spent(read.projectSpent.cost) : "…"}</dd>
      </dl>
      {#if failed}<p class="failed" role="alert">{failed}</p>{/if}
      <button class="button quiet small" onclick={settings}>Usage in Settings</button>
    </div>
  {/if}
</div>

<style>
  .gauge { position: relative; display: inline-flex; }
  /* The context gauge: a ring filled as the context fills, its share and the cost beside it. */
  .usage {
    display: inline-flex;
    align-items: center;
    height: var(--control);
    padding: 0 4px;
    border: 0;
    border-radius: var(--radius-control);
    background: none;
    color: var(--ink-2);
    font: inherit;
    font-size: var(--text-small);
    font-variant-numeric: tabular-nums;
    cursor: pointer;
  }
  .usage > span { display: inline-flex; align-items: center; gap: 4px; }
  .usage:hover, .usage[aria-expanded="true"] { color: var(--ink); }
  .ring { width: 14px; height: 14px; transform: rotate(-90deg); }
  .ring circle { fill: none; stroke: var(--line-group); stroke-width: 2.5; }
  .ring .used { stroke: var(--ink-2); }
  .usage.high .ring .used { stroke: var(--yellow); }
  /* The popover opens into the space above the gauge, its right edge on the gauge's. */
  .popover {
    position: absolute;
    inset: auto 0 100% auto;
    z-index: 30;
    box-sizing: border-box;
    width: 260px;
    max-height: var(--raised-height, 65vh);
    overflow: auto;
    margin-bottom: 4px;
    padding: 8px;
    background: var(--glass-sheen), var(--surface-raised);
    -webkit-backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    box-shadow: 0 2px 8px var(--scrim), inset 0 1px 0 var(--glass-highlight);
    font-size: var(--text-small);
  }
  .sums {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 4px 16px;
    margin: 0 0 8px;
  }
  .sums dt { color: var(--ink-2); }
  .sums dd { margin: 0; text-align: right; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .failed { margin: 0 0 8px; color: var(--red); overflow-wrap: anywhere; }
</style>
