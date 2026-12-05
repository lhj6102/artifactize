// Whether the window tells the system when Chat needs the person (J-SET-NOTIFY): off until
// turned on, and kept across launches like the Detail's width. What happened comes from the
// library's Chat signals; the window only says it, while it is not in front.
import type { ChatSignal, ChatSignalKind } from "../ipc/client";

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
}

function load(): boolean {
  try {
    return localStorage.getItem(KEY) === "on";
  } catch {
    return false;
  }
}
