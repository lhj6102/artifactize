// The shown session's side chat (J-CHAT-SIDE): the panel beside its conversation, the side chat
// it shows (none until its first message starts one), that side chat as the library last read it,
// and its composer. One owner, kept in Chat's state. The side chat is a session of its own: its
// turns never reach the shown session's conversation, and only what a person quotes goes there,
// into the composer, unsent.
import {
  call,
  message,
  type ChatBlock,
  type ChatSession,
  type ChatTrustRequirement,
  type ChatTurn,
  type ChatView,
  type Commands,
} from "../ipc/client";
import { preview } from "./attachments";
import { Composer } from "./composer.svelte";

/** The words of a side chat's answer: what its agent wrote in a turn, in order. */
export function answer(blocks: ChatBlock[]): string {
  return blocks
    .flatMap((block) => (block.kind === "text" ? [block.text.trim()] : []))
    .filter((text) => text !== "")
    .join("\n\n");
}

/** What a quoted answer becomes in the shown session's composer: the answer, quoted. */
export function quote(text: string): string {
  return `From the side chat:\n${text.split("\n").map((line) => (line === "" ? ">" : `> ${line}`)).join("\n")}`;
}

export class SideChat {
  constructor(readonly ipc: Commands) {}

  /** The session whose side chat the panel shows; null while the panel is closed. */
  main = $state<string | null>(null);
  /** That session's side chats, newest first, as last read. */
  sides = $state.raw<ChatSession[]>([]);
  /** The side chat shown; null for a new one, which its first message starts. */
  id = $state<string | null>(null);
  /** The side chat shown, as the library last read it. */
  view = $state.raw<ChatView | null>(null);
  /** What is typed for the side chat shown. */
  readonly composer = new Composer();
  /** The message sent and not yet read back, shown at once (J-CHAT-SEND): an override of the
   * side chat shown, which showing another resets. A library turn at its position wins. */
  #echo = $derived<{ id: string | null; pending: { at: number; turn: ChatTurn } | null }>({ id: this.id, pending: null });
  readonly turns = $derived.by(() => {
    const saved = this.view?.session.id === this.id ? (this.view?.turns ?? []) : [];
    const echo = this.#echo;
    return echo.pending && echo.id === this.id && echo.pending.at === saved.length ? [...saved, echo.pending.turn] : saved;
  });
  sending = $state(false);
  stopping = $state(false);
  /** What went wrong last, said in the panel. */
  error = $state<string | null>(null);
  /** The panel's composer, which focus moves into. */
  field = $state<HTMLTextAreaElement>();
  /** Only the newest read is shown. */
  #reads = 0;

  /** Open the panel for session `main`: on side chat `side`, else on a new one with Run `run`
   * attached, else on its newest side chat or a new one. */
  async open(main: string, { side = null, run = null }: { side?: string | null; run?: string | null } = {}): Promise<void> {
    const again = this.main === main;
    this.main = main;
    this.error = null;
    if (run !== null) this.fresh(run);
    else if (side !== null) this.id = side;
    else if (!again) this.id = null;
    const sides = await this.list();
    if (this.main !== main) return;
    if (run === null && side === null && !again) this.id = sides[0]?.id ?? null;
    await this.read();
  }

  /** A new side chat, not started until its first message; `run` waits attached to it. */
  fresh(run: string | null = null): void {
    this.id = null;
    this.view = null;
    this.#echo = { id: null, pending: null };
    this.composer.type("");
    this.composer.attached = run === null ? [] : [{ attachment: { kind: "mention", mention: { kind: "run", id: run } }, name: run }];
    this.composer.problem = null;
    void this.ipc.chatSideOpen(null).catch(() => {});
  }

  /** Show side chat `id` of the shown session. */
  async show(id: string): Promise<void> {
    if (this.id === id) return;
    this.id = id;
    this.error = null;
    await this.read();
  }

  close(): void {
    if (this.main === null) return;
    ++this.#reads;
    this.main = null;
    this.id = null;
    this.view = null;
    this.#echo = { id: null, pending: null };
    this.error = null;
    void this.ipc.chatSideOpen(null).catch(() => {});
  }

  async list(): Promise<ChatSession[]> {
    const main = this.main;
    if (main === null) return [];
    try {
      const sides = await call(this.ipc.chatSideChats(main));
      if (this.main === main) this.sides = sides;
      return sides;
    } catch (failure) {
      if (this.main === main) this.error = message(failure);
      return [];
    }
  }

  /** Read the side chat shown again: its turn streams and its cards change. */
  async read(): Promise<void> {
    const id = this.id;
    const mine = ++this.#reads;
    if (id === null) {
      this.view = null;
      return;
    }
    try {
      const view = await call(this.ipc.chatSideOpen(id));
      if (mine !== this.#reads || this.id !== id) return;
      this.view = view;
      const echo = this.#echo;
      if (view && echo.id === id && echo.pending && view.turns.length > echo.pending.at) this.#echo = { id, pending: null };
      if (view?.activity === "idle") this.stopping = false;
    } catch (failure) {
      if (mine === this.#reads) this.error = message(failure);
    }
  }

  /** Send what the composer holds, starting the side chat with it when there is none yet. The
   * message shows at once; a refusal puts it back. A workspace to trust first is returned. */
  async send(): Promise<ChatTrustRequirement | null> {
    const main = this.main;
    const text = this.composer.shown;
    if (main === null || text.trim() === "" || this.sending || (this.view?.activity ?? "idle") !== "idle") return null;
    const attached = this.composer.attached;
    this.sending = true;
    this.error = null;
    const finish = this.composer.begin();
    const shownId = this.id;
    const pending = { at: this.view?.session.id === shownId ? (this.view?.turns.length ?? 0) : 0, turn: { user: text, attachments: attached.map(preview), blocks: [], state: { kind: "running" } } as ChatTurn };
    this.#echo = { id: shownId, pending };
    try {
      let id = shownId;
      if (id === null) {
        const side = await call(this.ipc.chatSideCreate(main));
        if (this.main !== main) return null;
        id = side.id;
        this.id = id;
        this.#echo = { id, pending };
        this.sides = [side, ...this.sides];
      }
      const outcome = await call(this.ipc.chatSend(id, text, attached.map(({ attachment }) => attachment), null));
      if (outcome.kind === "trustRequired") {
        finish(false);
        this.#echo = { id: this.id, pending: null };
        return outcome.requirement;
      }
      finish(true);
      await this.read();
      return null;
    } catch (failure) {
      finish(false);
      this.#echo = { id: this.id, pending: null };
      this.error = message(failure);
      return null;
    } finally {
      this.sending = false;
    }
  }

  async stop(): Promise<void> {
    const id = this.id;
    if (id === null || this.stopping || (this.view?.activity ?? "idle") === "idle") return;
    this.stopping = true;
    try {
      if (!(await call(this.ipc.chatStop(id)))) this.stopping = false;
      await this.read();
    } catch (failure) {
      this.stopping = false;
      this.error = message(failure);
    }
  }
}
