<script lang="ts">
  // D-CHAT-13: a Permission card, the agent's options as buttons until it is settled. A request
  // that leaves plan mode (ACP `switch_mode`) is a plan card instead (J-CHAT-PLAN, D-CHAT-22):
  // the plan the agent shows, the session's latest plan steps, an estimate of the Artifacts it
  // touches, and Accept · Revise… · Reject, each answering with one of the agent's own options.
  import type { ChatPermissionOption, ChatPlanStep, ChatToolKind } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import Icon from "../shell/Icon.svelte";
  import { composing } from "../shell/keys";
  import ChatMarkdown from "./ChatMarkdown.svelte";
  import PlanSteps from "./PlanSteps.svelte";
  import ToolContent from "./ToolContent.svelte";
  import { isPlan, mayBeSaved, planChoices, planText, settledLabel, type Permission } from "./plan-card";

  let { permission, sessionId, steps = [] }: {
    permission: Permission;
    /** The session it is answered in; none while the conversation cannot answer it. */
    sessionId: string | null;
    /** The session's latest plan steps when it was asked, for a plan card. */
    steps?: ChatPlanStep[];
  } = $props();

  const KIND_LABELS: Record<ChatToolKind, string> = {
    read: "Read",
    edit: "Edit",
    command: "Command",
    verify: "Verify",
    switchMode: "Switch mode",
    other: "Other",
  };

  const { chat } = getAppState();
  const plan = $derived(isPlan(permission));
  const pending = $derived(permission.status === "pending");
  const busy = $derived(chat.respondingPermission.has(permission.permissionId));
  const markdown = $derived(plan ? planText(permission.content) : "");
  /** What the agent shows of the tool call besides the plan's text. */
  const shown = $derived(plan ? permission.content.filter((item) => item.kind !== "text") : permission.content);
  const choices = $derived(planChoices(permission.options));
  const touches = $derived(plan ? (chat.planTouches.get(permission.permissionId) ?? []) : []);
  const status = $derived(settledLabel(permission.status, permission.selectedOptionId, permission.options, plan));

  function respond(optionId: string) {
    if (sessionId !== null) void chat.respondPermission(sessionId, permission.permissionId, optionId);
  }

  /** Enter accepts only while the card itself has the focus, never from a control inside it;
   * Esc is left alone, so it never rejects. */
  function key(event: KeyboardEvent) {
    if (event.key !== "Enter" || event.target !== event.currentTarget || composing(event)) return;
    if (event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) return;
    if (!pending || busy || sessionId === null || choices.accept === null) return;
    event.preventDefault();
    respond(choices.accept.optionId);
  }
</script>

{#snippet option(optionId: string, name: string, chosen: ChatPermissionOption)}
  <button type="button" class="button small" disabled={busy} onclick={() => respond(optionId)}>
    <span>{name}</span>
    {#if mayBeSaved(chosen)}
      <span class="perm-persist">May be saved in agent settings</span>
    {/if}
  </button>
{/snippet}

{#snippet shownCall()}
  <p class="perm-summary">{KIND_LABELS[permission.toolKind]}{#if permission.summary}&nbsp;· <span class="mono">{permission.summary}</span>{/if}</p>
  {#if permission.detail}<pre class="perm-detail">{permission.detail}</pre>{/if}
  {#if permission.content.length > 0}
    <!-- The tool call the request is about, as the agent shows it (D-CHAT-13). -->
    <div class="perm-content"><ToolContent items={permission.content} /></div>
  {/if}
{/snippet}

{#if plan}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="permission plan-card"
    class:pending
    data-permission={permission.permissionId}
    data-call={permission.callId}
    role="region"
    aria-label="Plan: {permission.title}"
    aria-keyshortcuts={pending && choices.accept ? "Enter" : undefined}
    tabindex={pending && sessionId !== null ? 0 : undefined}
    onkeydown={key}
  >
    <div class="perm-head">
      <span class="perm-title">{permission.title}</span>
      <span class="perm-status" class:waiting={pending}>{status}</span>
    </div>
    {#if markdown}<div class="plan-text"><ChatMarkdown text={markdown} /></div>{/if}
    {#if steps.length > 0}
      <div class="plan-steps" role="group" aria-label="Plan steps"><PlanSteps {steps} /></div>
    {/if}
    {#if shown.length > 0}<div class="perm-content"><ToolContent items={shown} /></div>{/if}
    {#if touches.length > 0}
      <p class="plan-touches">
        <span>May touch, estimated from the plan:</span>
        {#each touches as name (name)}
          <span class="touched"><span class="touched-icon"><Icon name="artifact" /></span><span class="mono">{name}</span></span>
        {/each}
      </p>
    {/if}
    {#if pending && sessionId !== null}
      {@const sid = sessionId}
      <div class="perm-actions">
        {#if choices.accept}
          {@render option(choices.accept.optionId, "Accept", choices.accept)}
        {/if}
        {#if choices.reject}
          {@const reject = choices.reject.optionId}
          <button type="button" class="button small" disabled={busy} onclick={() => void chat.revisePlan(sid, permission.permissionId, reject)}>
            <span>Revise…</span>
          </button>
          {@render option(reject, "Reject", choices.reject)}
        {/if}
        {#each choices.others as other (other.optionId)}
          {@render option(other.optionId, other.name, other)}
        {/each}
      </div>
    {/if}
  </div>
{:else if !pending}
  <!-- A settled card folds to one quiet line, its title and how it was settled; a click
       unfolds what it showed (J-CHAT-SEND, D-CHAT-13). -->
  <div class="permission settled" data-permission={permission.permissionId} data-call={permission.callId} role="region" aria-label="Permission request: {permission.title}">
    <details>
      <summary class="perm-head">
        <span class="fold"><Icon name="fold" /></span><span class="unfold"><Icon name="unfold" /></span>
        <span class="perm-title">{permission.title}</span>
        <span class="perm-status">{status}</span>
      </summary>
      <div class="perm-body">{@render shownCall()}</div>
    </details>
  </div>
{:else}
  <div class="permission" class:pending data-permission={permission.permissionId} data-call={permission.callId} role="region" aria-label="Permission request: {permission.title}">
    <div class="perm-head">
      <span class="perm-title">{permission.title}</span>
      <span class="perm-status" class:waiting={pending}>{status}</span>
    </div>
    {@render shownCall()}
    {#if sessionId !== null}
      <div class="perm-actions">
        {#each permission.options as each (each.optionId)}
          {@render option(each.optionId, each.name, each)}
        {/each}
      </div>
    {/if}
  </div>
{/if}

<style>
  .permission {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    background: var(--surface-panel);
    font-size: var(--text-small);
  }
  .perm-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  /* Settled, the card is one quiet line as a tool's (D-CHAT-4), unfolding what it showed. */
  .permission.settled { padding: 0; border: 0; background: none; }
  .settled summary {
    justify-content: flex-start;
    min-height: var(--row-dense);
    color: var(--ink-2);
    white-space: nowrap;
    list-style: none;
    cursor: pointer;
  }
  .settled summary::-webkit-details-marker { display: none; }
  .settled summary:hover { background: var(--surface-group); }
  .settled summary:focus-visible { outline-offset: -2px; }
  .settled .fold, .settled .unfold { display: inline-flex; flex: none; color: var(--ink-3); }
  .settled details:not([open]) .unfold, .settled details[open] .fold { display: none; }
  .settled .perm-title, .settled .perm-status { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .settled .perm-title { font-weight: 400; color: var(--ink-2); }
  .perm-body { display: flex; flex-direction: column; gap: 6px; margin-left: 22px; padding: 2px 0 4px; }
  .perm-title { font-weight: 600; color: var(--ink); }
  .perm-status { color: var(--ink-2); }
  .perm-status.waiting { color: var(--yellow); }
  .perm-summary { margin: 0; color: var(--ink-2); overflow-wrap: anywhere; }
  .perm-detail {
    margin: 0;
    padding: 6px 8px;
    max-height: 240px;
    overflow: auto;
    background: var(--surface-input);
    border-radius: var(--radius-control);
    font-family: var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .perm-content { max-height: 320px; overflow: auto; color: var(--ink-2); }
  .perm-actions { display: flex; flex-wrap: wrap; gap: 6px; }
  .perm-actions .button { display: inline-flex; flex-direction: column; align-items: flex-start; height: auto; padding: 4px 10px; }
  .perm-persist { font-size: var(--text-label); color: var(--ink-2); font-weight: 400; }
  .plan-text { max-height: 320px; overflow: auto; color: var(--ink); overflow-wrap: anywhere; }
  .plan-steps { padding-top: 6px; border-top: 1px solid var(--line-group); }
  .plan-touches { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; margin: 0; color: var(--ink-2); }
  .touched { display: inline-flex; align-items: center; gap: 4px; color: var(--ink); }
  .touched-icon { display: inline-flex; color: var(--ink-3); }
</style>
