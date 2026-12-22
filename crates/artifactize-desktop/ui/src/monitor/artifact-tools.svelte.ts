// One Artifact's own Human tools in its branch's worktree as it is now, and the Tool log of
// their runs while the app runs. A run needs no review and no claim; the backend runs it and
// sends what it prints keyed by the worktree, its checked-out branch and the Artifact.
import type { Jobs } from "../ipc/jobs.svelte";
import { call, commands, message, type BranchKey, type Commands, type LogEntry, type Notice, type ToolView } from "../ipc/client";

/** The key of an Artifact's tools and log: worktree, branch and name, as the backend names them. */
export const toolsKey = (workspace: string, branch: BranchKey, artifact: string): string => JSON.stringify([workspace, branch, artifact]);

type Busy = { label: string; job: number };

export class ArtifactTools {
  /** What the Artifact declares now, once read. */
  tools = $state.raw<ToolView[] | null>(null);
  error = $state<string | null>(null);
  busy = $state.raw<Busy | null>(null);
  notice = $state.raw<Notice | null>(null);
  /** Every run of its tools, oldest first. */
  log = $state.raw<LogEntry[]>([]);

  constructor(
    readonly artifact: string,
    readonly jobs: Jobs,
    readonly ipc: Commands = commands,
  ) {}

  /** The read still running: another Detail opening the Artifact shares it. */
  #loading: Promise<void> | null = null;

  /** Read what the Artifact declares in the worktree now, on `branch`, unless a read is running. */
  load(branch: BranchKey): Promise<void> {
    this.#loading ??= this.#read(branch).finally(() => (this.#loading = null));
    return this.#loading;
  }

  async #read(branch: BranchKey): Promise<void> {
    try {
      this.tools = await call(this.ipc.artifactTools(branch, this.artifact));
      this.error = null;
    } catch (error) {
      this.error = message(error);
    }
  }

  /** Run `tool` at once and answer what it said; a launch tool answers at once and its program
   * keeps logging. */
  async run(branch: BranchKey, tool: ToolView): Promise<Notice | undefined> {
    if (this.busy) return;
    const job = this.jobs.next();
    this.busy = { label: `Running ${tool.operation}`, job };
    try {
      this.notice = await call(this.ipc.artifactToolRun(branch, this.artifact, tool.name, job));
      // A viewer tool opened a viewer session: its Artifact Viewer window shows it (J-VIEWER).
      if (this.notice.viewer) await call(this.ipc.viewerWindow(this.notice.viewer.session, this.notice.viewer.title));
    } catch (error) {
      this.notice = { text: message(error), error: true };
    } finally {
      if (this.busy?.job === job) this.busy = null;
    }
    // A run that went through found its tool still declared, and the list stands; a failed
    // one may have met changed declarations, so show what they declare now.
    if (this.notice?.error) await this.load(branch);
    return this.notice ?? undefined;
  }

  cancel(): void {
    if (this.busy) void this.ipc.humanCancel(this.busy.job);
  }

  /** The Tool log, whole, as the backend sends it after each change. */
  logged(entries: LogEntry[]): void {
    this.log = entries;
  }
}
