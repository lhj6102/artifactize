<script lang="ts">
  // D-CHAT-13: an agent plan's steps, each with its status, in a Plan block and on a plan card.
  import type { ChatPlanStep } from "../ipc/client";
  import Icon from "../shell/Icon.svelte";

  let { steps }: { steps: ChatPlanStep[] } = $props();

  function icon(status: ChatPlanStep["status"]) {
    switch (status) {
      case "completed":
        return "green";
      case "in_progress":
        return "running";
      case "failed":
        return "red";
      default:
        return "queued";
    }
  }
</script>

<ol>
  {#each steps as step, stepIndex (stepIndex)}
    <li class:done={step.status === "completed"} class:failed={step.status === "failed"}>
      <span class="step-icon" class:tone-running={step.status === "in_progress"}>
        <Icon name={icon(step.status)} />
      </span>
      <span>{step.content}</span>
    </li>
  {/each}
</ol>

<style>
  ol {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  li { display: flex; align-items: center; gap: 6px; }
  li.done { color: var(--ink-2); }
  li.failed { color: var(--red); }
  .step-icon { display: inline-flex; flex: none; color: var(--ink-3); }
</style>
