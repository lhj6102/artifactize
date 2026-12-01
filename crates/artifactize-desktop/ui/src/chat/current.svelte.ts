// The shown branch's declaration graph and any status the person asked to compute.
import { call, commands, message, type BranchKey, type Commands, type CurrentView } from "../ipc/client";
import { keyOf } from "../monitor/monitor-state.svelte";

export class Current {
  constructor(readonly ipc: Commands = commands) {}

  view = $state.raw<CurrentView | null>(null);
  #failed = $state<string | null>(null);
  #asking = $state(false);
  #reads = 0;
  #branch: BranchKey | null = null;
  #pendingOpen = Promise.resolve();
  #pendingClose = Promise.resolve();
  readonly scanning = $derived(this.view?.scan.state === "scanning");
  readonly loading = $derived(this.#asking);
  readonly error = $derived(this.#failed ?? (this.view?.scan.state === "failed" ? this.view.scan.reason : null));

  of(branch: BranchKey): boolean {
    return this.view !== null && keyOf(this.view.branch) === keyOf(branch);
  }

  open(branch: BranchKey, refresh = false): Promise<void> {
    const closing = this.#pendingClose;
    const pending = this.#read(branch, async () => {
      await closing;
      return call(this.ipc.currentOpen(branch, refresh));
    });
    this.#pendingOpen = pending;
    return pending;
  }

  /** The attached Graph went away. Clear the view now and release the backend snapshot once
   * any in-flight declaration read has handed it over. A reopen waits for that release. */
  close(branch: BranchKey): void {
    if (!this.#branch || keyOf(this.#branch) !== keyOf(branch)) return;
    this.#reads += 1;
    this.#branch = null;
    this.view = null;
    this.#asking = false;
    this.#failed = null;
    this.#pendingClose = this.#pendingOpen.then(() => this.ipc.currentClose(branch)).catch(() => {});
  }

  scan(branch: BranchKey, node: string | null = null): Promise<void> {
    return this.#read(branch, () => call(this.ipc.currentScan(branch, node)));
  }

  async cancel(branch: BranchKey): Promise<void> {
    try {
      await this.ipc.currentCancel(branch);
    } catch (failure) {
      if (this.of(branch)) this.#failed = message(failure);
    }
  }

  async runFinished(branch: BranchKey, run: string): Promise<void> {
    if (!this.of(branch)) return;
    const generation = this.#reads;
    try {
      const view = await call(this.ipc.currentRun(branch, run));
      if (this.#reads === generation) this.#show(view);
    } catch (failure) {
      if (this.#reads === generation) this.#failed = message(failure);
    }
  }

  async #read(branch: BranchKey, request: () => Promise<CurrentView>): Promise<void> {
    const read = ++this.#reads;
    if (!this.of(branch)) this.view = null;
    this.#branch = branch;
    this.#failed = null;
    this.#asking = true;
    try {
      const view = await request();
      if (read === this.#reads) this.#show(view);
    } catch (failure) {
      if (read === this.#reads) this.#failed = message(failure);
    } finally {
      if (read === this.#reads) this.#asking = false;
    }
  }

  async changed(branch: BranchKey): Promise<void> {
    if (this.#branch === null || keyOf(this.#branch) !== keyOf(branch)) return;
    const read = this.#reads;
    try {
      const view = await call(this.ipc.currentView(branch));
      if (read === this.#reads) this.#show(view);
    } catch {
      // The state was replaced meanwhile; opening the graph again reads it anew.
    }
  }

  #show(view: CurrentView): void {
    if (this.view && this.of(view.branch) && view.revision < this.view.revision) return;
    this.view = view;
  }
}
