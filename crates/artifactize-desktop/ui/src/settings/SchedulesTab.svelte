<script lang="ts">
  // The Schedules tab (J-SET-SCHEDULE, J-SET-SCHEDULE-RUNS, D-SET-15): `verify --all` on a branch
  // on chosen days at one time, while this app is open. One line says so, since nothing else
  // can; then each schedule with its switch, rule, next time, Run now, Edit and Remove…, and its
  // history under it: a Run with its status, which opens it in Verify, the Chat session an agent
  // was asked to fix it in, a time that was missed, or why a Run did not start. The schedule
  // form opens under the list, as the MCP tab's server form does.
  import { Dialog } from "bits-ui";
  import Icon from "../shell/Icon.svelte";
  import Reference from "../shell/Reference.svelte";
  import { getAppState } from "../shell/app.svelte";
  import { tone, toneColour } from "../shell/tone";
  import { DAYS, branchText, label, type ScheduleDraft } from "./schedules-state.svelte";
  import type { BranchView, ScheduleView } from "../ipc/client";

  const app = getAppState();
  const sc = app.schedules;

  /** The branches a schedule can verify: those Verify lists with a checkout now. */
  const branches = $derived((app.browse.view?.branches ?? []).filter((branch) => !branch.historical));
  const branchName = (branch: BranchView) => label({ project: branch.project, name: branch.name });
  /** A saved schedule's branch that Verify does not list now stays a choice, by its saved name. */
  const choices = $derived.by(() => {
    const listed = branches.map((branch) => ({ text: branchText(branch.key), key: branch.key, name: branchName(branch) }));
    const saved = sc.view?.schedules.find((schedule) => schedule.id === sc.draft?.id);
    if (saved && !listed.some((choice) => choice.text === branchText(saved.branch))) {
      listed.push({ text: branchText(saved.branch), key: saved.branch, name: label(saved) });
    }
    return listed;
  });

  function open(schedule: ScheduleView | null) {
    if (schedule) sc.openEdit(schedule);
    else sc.openAdd(choices[0]?.text ?? "");
  }

  /** A switch the app refused turns back to what is saved. */
  async function turn(box: HTMLInputElement, id: string) {
    const on = box.checked;
    if (!(await sc.turn(id, on))) box.checked = !on;
  }

  function save(event: SubmitEvent, draft: ScheduleDraft) {
    event.preventDefault();
    if (draft === sc.draft) void sc.save(choices.map((choice) => choice.key));
  }
</script>

<p class="muted">Schedules run only while this app is open. A time that passes while it is closed is shown as missed and does not run later.</p>
{#if sc.error}<p class="error" role="alert">{sc.error}</p>{/if}

{#if sc.view}
  {#if sc.view.problem}<p class="error" role="alert">{sc.view.problem}</p>{/if}
  <section aria-labelledby="schedules-title">
    <h2 id="schedules-title">Schedules</h2>
    {#if sc.view.schedules.length === 0}
      <p class="muted">No schedules.</p>
    {:else}
      <ul class="schedules" aria-label="Schedules">
        {#each sc.view.schedules as schedule (schedule.id)}
          <li data-schedule={schedule.id}>
            <div class="head">
              <input
                type="checkbox"
                aria-label="{label(schedule)} · {schedule.rule} on"
                checked={schedule.on}
                disabled={sc.switching.has(schedule.id)}
                onchange={(event) => void turn(event.currentTarget, schedule.id)}
              />
              <span class="name">{label(schedule)}</span>
              <span class="rule">{schedule.rule}</span>
              <span class="next" data-testid="schedule-next">{schedule.next === null ? "Off" : `Next ${schedule.next}`}</span>
              <button class="button" type="button" disabled={sc.starting.has(schedule.id)} onclick={() => void sc.runNow(schedule.id)}
                ><Icon name="play" />Run now</button
              >
              <button class="button" type="button" onclick={() => open(schedule)}>Edit</button>
              <button class="button" type="button" onclick={() => sc.openRemove(schedule)}>Remove…</button>
            </div>
            {#if schedule.fix}<p class="asks">Asks an agent to fix a Run that ends RED or ERROR</p>{/if}
            {#if schedule.history.length > 0}
              <ol class="history" aria-label="History of {label(schedule)}">
                {#each schedule.history as entry, at (at)}
                  {@const happened = entry.happened}
                  <li>
                    <span class="when num">{entry.at}</span>
                    {#if happened.kind === "run"}
                      <span class="dot" style:--dot={toneColour(happened.mark.status)} aria-hidden="true"></span>
                      <span class="status {tone(happened.mark.status)}">{happened.status}</span>
                      <Reference onclick={() => app.showRun(happened.run)}>{happened.run}</Reference>
                      {#if happened.byHand}<span class="quiet">Run now</span>{/if}
                      {#if happened.fix?.kind === "asked"}
                        {@const session = happened.fix.session}
                        <Reference onclick={() => app.showChat(session)}>Chat · {happened.fix.title}</Reference>
                      {:else if happened.fix?.kind === "unasked"}
                        <span class="refused">No agent asked: {happened.fix.reason}</span>
                      {/if}
                    {:else if happened.kind === "missed"}
                      <span class="quiet">Missed</span>
                    {:else}
                      <span class="refused">Not started: {happened.reason}</span>
                    {/if}
                  </li>
                {/each}
              </ol>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if sc.draft === null}
      <div class="row">
        <button class="button" type="button" disabled={sc.view.problem !== null} onclick={() => open(null)}><Icon name="add" />New schedule</button>
      </div>
    {/if}
  </section>

  {#if sc.draft}
    {@const draft = sc.draft}
    <section aria-labelledby="schedule-form-title">
      <h2 id="schedule-form-title">{draft.id === null ? "New schedule" : "Edit schedule"}</h2>
      <form class="fields" aria-label="Schedule" onsubmit={(event) => save(event, draft)}>
        <label for="schedule-branch">Branch</label>
        {#if choices.length === 0}
          <p class="why">Verify lists no branch yet: verify one first.</p>
        {:else}
          <select id="schedule-branch" class="input narrow" bind:value={draft.branch}>
            {#each choices as choice (choice.text)}
              <option value={choice.text}>{choice.name}</option>
            {/each}
          </select>
        {/if}
        <span class="label">Days</span>
        <div class="days" role="group" aria-label="Days">
          {#each DAYS as { day, label: name } (day)}
            <label><input type="checkbox" checked={draft.days.includes(day)} onchange={(event) => sc.toggleDay(day, event.currentTarget.checked)} /> {name}</label>
          {/each}
        </div>
        <label for="schedule-at">Time</label>
        <input id="schedule-at" class="input narrow num" bind:value={draft.at} placeholder="09:00" autocomplete="off" spellcheck="false" />
        <span class="label">What</span>
        <span class="what"><code>verify --all</code></span>
        <span class="label">When it fails</span>
        <label class="fix"><input type="checkbox" bind:checked={draft.fix} /> Ask an agent to fix a Run that ends RED or ERROR, in a new Chat session</label>
        <div class="row">
          <button class="button primary" type="submit" disabled={sc.saving}>Save</button>
          <button class="button" type="button" disabled={sc.saving} onclick={() => sc.closeForm()}>Cancel</button>
        </div>
      </form>
      {#if sc.formError}<p class="error" role="alert">{sc.formError}</p>{/if}
    </section>
  {/if}
{/if}

<!-- Remove schedule: a removal that cannot be undone, said once (J-SET-SCHEDULE). -->
<Dialog.Root
  open={sc.removing !== null}
  onOpenChange={(open) => {
    if (!open && !sc.removing?.busy) sc.removing = null;
  }}
>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog remove-schedule">
      <Dialog.Title class="dialog-title">Remove schedule</Dialog.Title>
      {#if sc.removing}
        {@const removing = sc.removing}
        <form
          class="dialog-layout"
          onsubmit={(event) => {
            event.preventDefault();
            void sc.remove();
          }}
        >
          <div class="dialog-body">
            <p class="removed-name">{removing.label}</p>
            <p class="removed-what">Its history goes with it; the Runs it started stay in Verify.</p>
            {#if removing.error}<p class="refused" role="alert">{removing.error}</p>{/if}
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={removing.busy} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={removing.busy}>Remove</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  .schedules {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .schedules > li + li {
    margin-top: 6px;
  }
  /* One --row row per schedule: its switch, branch, rule and next time, then Run now, Edit and
     Remove… at the right (D-SET-15). */
  .head {
    display: grid;
    grid-template-columns: max-content minmax(0, max-content) minmax(0, 1fr) max-content max-content max-content max-content;
    align-items: center;
    gap: 8px;
    min-height: var(--row);
  }
  .name {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .rule,
  .next,
  .asks,
  .quiet,
  .why {
    color: var(--ink-2);
  }
  .rule {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .asks {
    margin: 0 0 2px 24px;
    font-size: var(--text-small);
  }
  /* Its history under it, one --row-dense line per time, newest first. */
  .history {
    list-style: none;
    margin: 0 0 0 24px;
    padding: 0;
  }
  .history li {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 8px;
    min-height: var(--row-dense);
    font-size: var(--text-small);
  }
  .when {
    min-width: 104px;
    color: var(--ink-2);
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--dot);
  }
  .refused {
    color: var(--red);
    overflow-wrap: anywhere;
  }
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 480px);
    gap: 8px 12px;
    align-items: start;
    margin-top: 8px;
  }
  .fields > label,
  .fields > .label {
    padding-top: 4px;
    color: var(--label);
  }
  .fields > .row {
    grid-column: 2;
  }
  #schedule-at {
    width: 96px;
  }
  .days {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    min-height: var(--control);
    align-items: center;
  }
  .what {
    padding-top: 4px;
  }
  .what code {
    font: var(--text-small) var(--mono);
    color: var(--ink-2);
  }
  label.fix {
    padding-top: 4px;
  }
  .why {
    margin: 4px 0 0;
  }
  :global(.remove-schedule) .removed-name {
    margin: 0 0 8px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  :global(.remove-schedule) .removed-what {
    margin: 0;
    color: var(--ink-2);
  }
  :global(.remove-schedule) .refused {
    margin: 8px 0 0;
    color: var(--red);
  }
</style>
