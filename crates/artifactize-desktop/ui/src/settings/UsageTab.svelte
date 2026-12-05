<script lang="ts">
  // The Usage tab (J-SET-USAGE): over the last days on this machine, what Chat's agents reported
  // they cost, per agent, per project and per day, as the Chat daemon sums their reports; apart
  // from it, the tokens Agent evals spent, per project and per day, as the Verify library sums
  // the Runs' own summaries. Nothing is estimated: a cost no agent reported reads `—`. Read each
  // time the tab is shown.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import type { EvalSpentView } from "../ipc/client";
  import { spent } from "../chat/usage.svelte";
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();
  const read: Attachment = () => {
    untrack(() => void s.loadUsage());
  };

  const report = $derived(s.usage);
  const chat = $derived(report?.chat.kind === "read" ? report.chat.usage : null);
  const chatFailed = $derived(report?.chat.kind === "failed" ? report.chat.message : null);
  const evals = $derived(report?.evals ?? null);

  const count = new Intl.NumberFormat("en");
  /** Tokens counted in full, or `—` when the Runs reported none. */
  const tokens = (each: EvalSpentView) => (each.tokens === null ? "—" : count.format(each.tokens));

  /** A day as people read it: Today, or the weekday with the date. */
  function dayName(day: string, today: string | null): string {
    if (day === today) return "Today";
    const [year, month, date] = day.split("-").map(Number);
    return new Date(year, month - 1, date).toLocaleDateString("en", { weekday: "short", month: "short", day: "numeric" });
  }
</script>

<div class="usage" {@attach read} aria-busy={s.usageReading}>
  <p class="muted">
    The last {report?.days ?? 30} days on this machine. A cost is what an agent reported; — where it reported none.
  </p>
  {#if s.usageError}<p class="error" role="alert">{s.usageError}</p>{/if}

  <section aria-labelledby="usage-chat">
    <h2 id="usage-chat">Chat</h2>
    {#if chatFailed}
      <p class="error" role="alert">{chatFailed}</p>
    {:else if chat === null}
      {#if !s.usageError}<p class="muted">Reading…</p>{/if}
    {:else if chat.days.length === 0}
      <p class="muted">No agent has reported usage to Chat in these days.</p>
    {:else}
      <div class="totals">
        <table aria-label="Chat cost by agent">
          <thead><tr><th>Agent</th><th class="num">Cost</th></tr></thead>
          <tbody>
            {#each chat.agents as total (total.name)}
              <tr><td>{total.name}</td><td class="num">{spent(total.spent.cost)}</td></tr>
            {/each}
          </tbody>
        </table>
        <table aria-label="Chat cost by project">
          <thead><tr><th>Project</th><th class="num">Cost</th></tr></thead>
          <tbody>
            {#each chat.projects as total, index (index)}
              <tr><td>{total.name}</td><td class="num">{spent(total.spent.cost)}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
      <table aria-label="Chat cost by day">
        <thead><tr><th>Day</th><th>Agent</th><th>Project</th><th class="num">Cost</th></tr></thead>
        {#each chat.days as day (day.day)}
          <tbody>
            {#each day.entries as entry, index (index)}
              <tr>
                <td>{index === 0 ? dayName(day.day, report?.today ?? null) : ""}</td>
                <td>{entry.agent}</td>
                <td>{entry.project}</td>
                <td class="num">{spent(entry.spent.cost)}</td>
              </tr>
            {/each}
          </tbody>
        {/each}
      </table>
    {/if}
  </section>

  <section aria-labelledby="usage-evals">
    <h2 id="usage-evals">Agent evals</h2>
    {#if evals === null}
      {#if !s.usageError}<p class="muted">Reading…</p>{/if}
    {:else if evals.days.length === 0}
      <p class="muted">No Agent eval ran on this machine in these days.</p>
    {:else}
      <p class="muted">Agent evals record the tokens they spent, not a cost.</p>
      <table aria-label="Agent eval tokens by project">
        <thead><tr><th>Project</th><th class="num">Runs</th><th class="num">Tokens</th></tr></thead>
        <tbody>
          {#each evals.projects as project, index (index)}
            <tr><td>{project.project}</td><td class="num">{project.spent.runs}</td><td class="num">{tokens(project.spent)}</td></tr>
          {/each}
        </tbody>
      </table>
      <table aria-label="Agent eval tokens by day">
        <thead><tr><th>Day</th><th>Project</th><th class="num">Runs</th><th class="num">Tokens</th></tr></thead>
        {#each evals.days as day (day.day)}
          <tbody>
            {#each day.projects as project, index (index)}
              <tr>
                <td>{index === 0 ? dayName(day.day, report?.today ?? null) : ""}</td>
                <td>{project.project}</td>
                <td class="num">{project.spent.runs}</td>
                <td class="num">{tokens(project.spent)}</td>
              </tr>
            {/each}
          </tbody>
        {/each}
      </table>
    {/if}
  </section>
</div>

<style>
  .totals {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 16px;
  }
  table {
    width: 100%;
    margin: 0 0 12px;
    border-collapse: collapse;
    font-size: var(--text-small);
  }
  th {
    color: var(--ink-2);
    font-weight: normal;
    text-align: left;
  }
  th, td {
    height: var(--row-dense);
    padding: 0 12px 0 0;
    overflow-wrap: anywhere;
  }
  /* Each day's rows apart from the next day's by the faintest line. */
  tbody + tbody tr:first-child td {
    border-top: 1px solid var(--line-section);
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
</style>
