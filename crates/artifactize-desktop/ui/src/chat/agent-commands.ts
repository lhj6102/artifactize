// The slash commands a session's agent offers, as the composer suggests them (J-CHAT-COMMANDS).
import type { ChatAgentCommand } from "../ipc/client";

/** What the composer offers for the text typed so far: the commands whose name starts with the
 * first word while only that word is typed, or the hint of the command named once its
 * argument is being written. */
export type CommandSuggestion =
  | { kind: "commands"; commands: ChatAgentCommand[] }
  | { kind: "hint"; command: ChatAgentCommand }
  | { kind: "none" };

export function suggestCommands(commands: readonly ChatAgentCommand[], typed: string): CommandSuggestion {
  if (commands.length === 0 || !typed.startsWith("/")) return { kind: "none" };
  const space = typed.search(/\s/);
  if (space === -1) {
    const prefix = typed.slice(1).toLowerCase();
    const matching = commands.filter((command) => command.name.toLowerCase().startsWith(prefix));
    return matching.length > 0 ? { kind: "commands", commands: matching } : { kind: "none" };
  }
  const name = typed.slice(1, space);
  const command = commands.find((each) => each.name === name);
  return command?.hint && typed.slice(space).trim() === "" ? { kind: "hint", command } : { kind: "none" };
}

/** The composer's text once a command is chosen: its name, and a space for what it takes. */
export function commandText(command: ChatAgentCommand): string {
  return `/${command.name} `;
}

/** Tokens as people read them: `840`, `84k`, `1.2M`. */
export function tokens(count: number): string {
  if (count < 1000) return `${Math.round(count)}`;
  if (count < 1_000_000) return `${Math.round(count / 1000)}k`;
  return `${(count / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
}

/** A session's cost in the unit its agent names: money with two decimals, credits as counted. */
export function cost(amount: number, currency: string): string {
  if (/^[A-Z]{3}$/.test(currency)) {
    try {
      return new Intl.NumberFormat("en", { style: "currency", currency, maximumFractionDigits: 2 }).format(amount);
    } catch {
      // An unknown code reads as the amount and its code.
    }
  }
  return `${Number(amount.toFixed(2))} ${currency}`;
}
