// The shown session's Changes panel (J-CHAT-CHANGES): the turns it shows, the files the library
// says the agent reported changing there, and the line a comment is being written on. One owner,
// kept in Chat's state.
import { call, message, type ChatChanges, type ChatLineKind, type ChatView, type Commands } from "../ipc/client";

/** The turns the panel shows: the one its line was clicked in, or all of the session's. */
export type ChangeScope = "turn" | "session";

/** A line of one file's change, by the file and its place among that file's hunks. */
export type ChangedLine = { path: string; hunk: number; line: number };

/** The message a line comment becomes: where the line is, the line itself, and the comment. */
export function lineComment(path: string, kind: ChatLineKind, line: string, comment: string): string {
  const which = kind === "added" ? "added" : kind === "removed" ? "removed" : "unchanged";
  return `In ${path}, about this ${which} line:\n> ${line}\n${comment.trim()}`;
}

export class ChangesPanel {
  constructor(readonly ipc: Commands) {}

  /** The session whose panel is open, the turn it was opened from and the turns it shows. */
  shown = $state.raw<{ session: string; turn: number; scope: ChangeScope } | null>(null);
  /** What the library last said the shown turns changed. */
  changes = $state.raw<ChatChanges | null>(null);
  error = $state<string | null>(null);
  /** The line a comment is written on, and what is written so far. */
  commenting = $state<(ChangedLine & { text: string }) | null>(null);
  /** Only the newest read is shown. */
  #reads = 0;
  /** What the shown session's turns changed when it was last read, to tell a new change. */
  #seen = "";

  /** Open the panel on what turn `turn` of session `session` changed. */
  open(session: string, turn: number, view: ChatView | null): void {
    this.shown = { session, turn, scope: "turn" };
    this.#seen = view?.session.id === session ? changed(view) : "";
    this.commenting = null;
    void this.read();
  }

  close(): void {
    ++this.#reads;
    this.shown = null;
    this.changes = null;
    this.error = null;
    this.commenting = null;
  }

  choose(scope: ChangeScope): void {
    if (!this.shown || this.shown.scope === scope) return;
    this.shown = { ...this.shown, scope };
    this.commenting = null;
    void this.read();
  }

  /** The conversation was read again: the panel follows what its turns changed since. */
  follow(view: ChatView): void {
    if (this.shown?.session !== view.session.id) return;
    const now = changed(view);
    if (now === this.#seen) return;
    this.#seen = now;
    void this.read();
  }

  async read(): Promise<void> {
    const shown = this.shown;
    if (!shown) return;
    const mine = ++this.#reads;
    try {
      const scope = shown.scope === "turn" ? { kind: "turn" as const, at: shown.turn } : { kind: "session" as const };
      const changes = await call(this.ipc.chatChanges(shown.session, scope));
      if (mine !== this.#reads) return;
      this.changes = changes;
      this.error = null;
    } catch (failure) {
      if (mine === this.#reads) this.error = message(failure);
    }
  }
}

/** What each turn of `view` changed, as one comparable text. */
function changed(view: ChatView): string {
  return JSON.stringify(view.turns.map((turn) => turn.changes));
}
