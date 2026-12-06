// What a session's usage popover shows besides its context (J-CHAT-USAGE-DETAIL): what the
// session, today and its project cost, as the Chat daemon sums them. Each session's last sums
// are kept and read again whenever its agent reports usage, so the popover opens on them at once.
import { SvelteMap } from "svelte/reactivity";
import { call, message, type ChatSessionUsage, type Commands, type UsageCost } from "../ipc/client";
import { cost } from "./agent-commands";

export class ChatUsage {
  readonly #commands: Commands;
  /** Each session's sums, replaced whole when read again. */
  readonly sessions = new SvelteMap<string, ChatSessionUsage>();
  /** Why a session's sums could not be read, by session. */
  readonly errors = new SvelteMap<string, string>();
  /** The session whose popover is open. */
  open = $state<string | null>(null);

  constructor(commands: Commands) {
    this.#commands = commands;
  }

  /** Read the session's sums again; what was read before stays shown meanwhile. */
  async read(session: string): Promise<void> {
    try {
      this.sessions.set(session, await call(this.#commands.chatSessionUsage(session)));
      this.errors.delete(session);
    } catch (failure) {
      this.errors.set(session, message(failure));
    }
  }

  /** Open the session's popover, reading its sums again behind it, or close it. */
  toggle(session: string): void {
    this.open = this.open === session ? null : session;
    if (this.open !== null) void this.read(session);
  }

  close(): void {
    this.open = null;
  }
}

/** What an agent reported a sum cost: each currency's amount, or `—` when none was reported.
 * Nothing is estimated. */
export function spent(costs: readonly UsageCost[]): string {
  const known = costs.flatMap((each) => (each.amount === null ? [] : [cost(each.amount, each.currency)]));
  return known.length === 0 ? "—" : known.join(" + ");
}
