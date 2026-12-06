// Whether the window tells the system when Chat needs the person or a scheduled verify fails
// (J-SET-NOTIFY): off until turned on, and kept across launches like the Detail's width. What
// happened comes from the library's Chat signals and the app's schedules; the window only says
// it, while it is not in front.
import type { ChatSignal, ChatSignalKind, ScheduleSignal } from "../ipc/client";

const KEY = "chat-notifications";

const SAID: Record<ChatSignalKind, string> = {
  waiting: "Agent waiting",
  completed: "Agent finished",
  failed: "Agent failed",
  stopped: "Agent stopped",
  interrupted: "Agent interrupted",
};

/** One notification for a signal: what happened in which session, and where it works. */
export function notice(signal: ChatSignal): { title: string; body: string } {
  return { title: `${SAID[signal.kind]} · ${signal.title}`, body: `${signal.project} · ${signal.branch}` };
}

/** One notification for a scheduled Run that ended RED or ERROR: its verdict and Run, and its
 * branch. */
export function scheduleNotice(signal: ScheduleSignal): { title: string; body: string } {
  return { title: `Scheduled verify ${signal.verdict} · ${signal.run}`, body: signal.branch ? `${signal.project} · ${signal.branch}` : signal.project };
}

export class Notices {
  on = $state(load());

  set(on: boolean): void {
    this.on = on;
    try {
      localStorage.setItem(KEY, on ? "on" : "off");
    } catch {
      // Nothing to keep it in: it lasts this window only.
    }
  }

  /** The notifications to show for `signals`: none while off or while the window is in front. */
  due(signals: ChatSignal[], inFront: boolean): { title: string; body: string }[] {
    return this.on && !inFront ? signals.map(notice) : [];
  }

  /** The notifications to show for scheduled Runs that failed: by the same rule. */
  dueScheduled(signals: ScheduleSignal[], inFront: boolean): { title: string; body: string }[] {
    return this.on && !inFront ? signals.map(scheduleNotice) : [];
  }
}

function load(): boolean {
  try {
    return localStorage.getItem(KEY) === "on";
  } catch {
    return false;
  }
}
