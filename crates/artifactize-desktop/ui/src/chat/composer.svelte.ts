// What is typed in one composer, with what waits attached to it: the shown session's, each
// kept with its session, and the side chat's (J-CHAT-SEND, J-CHAT-SIDE).
import { overBound, type Attached } from "./attachments";

export class Composer {
  shown = $state("");
  /** The composer keeps the unfinished link field with its own session. */
  linking = $state(false);
  linkTyped = $state("");
  /** What goes with the next message, in the order it was attached. */
  attached = $state.raw<Attached[]>([]);
  /** Why the last thing attached could not be. */
  problem = $state<string | null>(null);
  #revision = 0;

  type(text: string): void {
    ++this.#revision;
    this.shown = text;
  }

  attach(next: Attached): void {
    this.problem = overBound(this.attached, next);
    if (this.problem === null) {
      ++this.#revision;
      this.attached = [...this.attached, next];
    }
  }

  detach(at: number): void {
    ++this.#revision;
    this.attached = this.attached.filter((_, index) => index !== at);
    this.problem = null;
  }

  get empty(): boolean {
    return this.shown === "" && this.attached.length === 0;
  }

  /** The message leaves the composer; a refusal puts it back only if no new draft took its place. */
  begin(): (accepted: boolean) => void {
    const at = this.#revision;
    const text = this.shown;
    const attachments = this.attached;
    this.shown = "";
    this.attached = [];
    this.problem = null;
    return (accepted) => {
      if (!accepted && at === this.#revision) {
        this.shown = text;
        this.attached = attachments;
      }
    };
  }
}
