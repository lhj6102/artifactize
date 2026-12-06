// The Schedules tab's facts (J-SET-SCHEDULE, J-SET-SCHEDULE-RUNS): the schedules as the library
// side of the app keeps them, with each one's next time and history; the schedule form while it
// is open; the schedule whose removal waits for confirmation; and the schedules being turned or
// run now. Every change is a command that answers with the schedules as they are then; when, and
// what a time came to, are the app's decisions, never this window's.
import { SvelteSet } from "svelte/reactivity";
import { call, message, type BranchKey, type Commands, type Day, type ScheduleView, type SchedulesChanged, type SchedulesView } from "../ipc/client";

/** The days of the week, Monday first, as the form lists them. */
export const DAYS: { day: Day; label: string }[] = [
  { day: "mon", label: "Mon" },
  { day: "tue", label: "Tue" },
  { day: "wed", label: "Wed" },
  { day: "thu", label: "Thu" },
  { day: "fri", label: "Fri" },
  { day: "sat", label: "Sat" },
  { day: "sun", label: "Sun" },
];

/** The schedule form: a new schedule (`id` null) or a saved one. The branch is Verify's, by its
 * key's text, empty until one is chosen. */
export type ScheduleDraft = { id: string | null; branch: string; days: Day[]; at: string; fix: boolean };

/** One text for a branch, as the form's choice holds it. */
export const branchText = (branch: BranchKey): string => JSON.stringify(branch);

const blankDraft = (branch: string): ScheduleDraft => ({ id: null, branch, days: DAYS.map(({ day }) => day), at: "09:00", fix: false });

export class ScheduleState {
  /** The schedules as last read, replaced whole. */
  view = $state.raw<SchedulesView | null>(null);
  /** Why reading or changing the schedules failed. */
  error = $state<string | null>(null);
  draft = $state<ScheduleDraft | null>(null);
  formError = $state<string | null>(null);
  saving = $state(false);
  /** The schedule whose removal waits for confirmation, and what the app said about it. */
  removing = $state<{ id: string; label: string; busy: boolean; error: string | null } | null>(null);
  /** The schedules being turned on or off, and those whose Run now is starting. */
  readonly switching = new SvelteSet<string>();
  readonly starting = new SvelteSet<string>();

  readonly #commands: Commands;
  /** Numbers the reads: only the newest answer is shown. */
  #reads = 0;
  /** The newest telling taken in. */
  #told = 0;

  constructor(commands: Commands) {
    this.#commands = commands;
  }

  async read() {
    await this.#take(() => this.#commands.schedules());
  }

  /** The app told of a change: a later telling than any taken in reads the schedules again
   * once they have been read. Says whether the telling was newer. */
  changed(told: SchedulesChanged): boolean {
    if (told.sequence <= this.#told) return false;
    this.#told = told.sequence;
    if (this.view !== null) void this.read();
    return true;
  }

  /** Show what a command answered, or why it failed; `true` when it answered. */
  async #take(command: () => ReturnType<Commands["schedules"]>): Promise<boolean> {
    const read = ++this.#reads;
    try {
      const view = await call(command());
      if (read === this.#reads) {
        this.view = view;
        this.error = null;
      }
      return true;
    } catch (failure) {
      if (read === this.#reads) this.error = message(failure);
      return false;
    }
  }

  openAdd(branch: string) {
    this.draft = blankDraft(branch);
    this.formError = null;
  }

  openEdit(schedule: ScheduleView) {
    this.draft = { id: schedule.id, branch: branchText(schedule.branch), days: [...schedule.days], at: schedule.at, fix: schedule.fix };
    this.formError = null;
  }

  closeForm() {
    this.draft = null;
    this.formError = null;
  }

  toggleDay(day: Day, on: boolean) {
    const draft = this.draft;
    if (!draft) return;
    const days = on ? [...draft.days, day] : draft.days.filter((each) => each !== day);
    draft.days = DAYS.map(({ day }) => day).filter((each) => days.includes(each));
  }

  /** Save the form on the branch `branches` names by its text: the app checks it and says what
   * it refuses. */
  async save(branches: BranchKey[]) {
    const draft = this.draft;
    if (!draft || this.saving) return;
    const branch = branches.find((each) => branchText(each) === draft.branch);
    if (!branch) {
      this.formError = "Choose a branch.";
      return;
    }
    this.saving = true;
    this.formError = null;
    try {
      this.view = await call(this.#commands.scheduleSave({ id: draft.id, branch, days: draft.days, at: draft.at.trim(), fix: draft.fix }));
      this.error = null;
      this.draft = null;
    } catch (failure) {
      this.formError = message(failure);
    } finally {
      this.saving = false;
    }
  }

  /** Turn a schedule on or off; `false` when the app refused. */
  async turn(id: string, on: boolean): Promise<boolean> {
    this.switching.add(id);
    try {
      return await this.#take(() => this.#commands.scheduleTurn(id, on));
    } finally {
      this.switching.delete(id);
    }
  }

  /** Run a schedule now: its history shows the Run, or why it did not start. */
  async runNow(id: string) {
    this.starting.add(id);
    try {
      await this.#take(() => this.#commands.scheduleRun(id));
    } finally {
      this.starting.delete(id);
    }
  }

  openRemove(schedule: ScheduleView) {
    this.removing = { id: schedule.id, label: `${label(schedule)} · ${schedule.rule}`, busy: false, error: null };
  }

  async remove() {
    const removing = this.removing;
    if (!removing || removing.busy) return;
    this.removing = { ...removing, busy: true, error: null };
    try {
      this.view = await call(this.#commands.scheduleRemove(removing.id));
      this.error = null;
      this.removing = null;
      if (this.draft?.id === removing.id) this.closeForm();
    } catch (failure) {
      this.removing = { ...removing, busy: false, error: message(failure) };
    }
  }
}

/** A schedule's branch as Verify names it: `project / branch`, or the project alone. */
export function label(schedule: { project: string; name: string }): string {
  return schedule.name ? `${schedule.project} / ${schedule.name}` : schedule.project;
}
