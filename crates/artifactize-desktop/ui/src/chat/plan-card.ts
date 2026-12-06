// J-CHAT-PLAN / D-CHAT-22: what a plan card reads of a permission request that leaves plan mode
// (ACP `switch_mode`): the plan the agent shows with it, the session's latest plan steps, the
// agent's own options behind Accept and Reject, and how the request was settled. The options
// and the request are the agent's; this only picks among them.
import type { ChatBlock, ChatPermissionOption, ChatPermissionStatus, ChatPlanStep, ChatToolContent, ChatTurn } from "../ipc/client";

export type Permission = Extract<ChatBlock, { kind: "permission" }>;

/** What the composer holds after Revise…, for the person to finish and send. */
export const REVISE_PROMPT = "Revise the plan: ";

/** A permission that leaves a mode, as leaving plan mode is, shows as a plan card. */
export function isPlan(permission: Permission): boolean {
  return permission.toolKind === "switchMode";
}

/** The plan's Markdown: the text the agent shows with the request, in its order. */
export function planText(content: ChatToolContent[]): string {
  return content
    .flatMap((item) => (item.kind === "text" && item.text.trim() !== "" ? [item.text] : []))
    .join("\n\n");
}

/** The session's latest plan steps as each plan card was asked, by permission: the steps of the
 * last plan before it in the conversation; none when no plan came before it. */
export function plansBefore(turns: ChatTurn[]): Map<string, ChatPlanStep[]> {
  const plans = new Map<string, ChatPlanStep[]>();
  let latest: ChatPlanStep[] = [];
  for (const block of turns.flatMap((turn) => turn.blocks)) {
    if (block.kind === "plan") latest = block.steps;
    else if (block.kind === "permission" && isPlan(block)) plans.set(block.permissionId, latest);
  }
  return plans;
}

/** The agent's options behind Accept and Reject, a one-time one before one it may keep, and the
 * options left over, which the card offers by their own names. */
export function planChoices(options: ChatPermissionOption[]): {
  accept: ChatPermissionOption | null;
  reject: ChatPermissionOption | null;
  others: ChatPermissionOption[];
} {
  const first = (...kinds: ChatPermissionOption["kind"][]) =>
    kinds.map((kind) => options.find((option) => option.kind === kind)).find((option) => option !== undefined) ?? null;
  const accept = first("allow_once", "allow_always");
  const reject = first("reject_once", "reject_always");
  return { accept, reject, others: options.filter((option) => option !== accept && option !== reject) };
}

/** What a card says of its request: waiting, or how it was settled. A plan card says whether the
 * plan was accepted or rejected; another card names the option chosen. */
export function settledLabel(
  status: ChatPermissionStatus,
  selectedOptionId: string | null,
  options: ChatPermissionOption[],
  plan: boolean,
): string {
  if (status === "cancelled") return "Cancelled";
  if (status === "expired") return "Expired";
  if (status === "pending") return "Waiting";
  const picked = options.find((option) => option.optionId === selectedOptionId);
  if (!picked) return "Submitted";
  if (!plan) return `Chosen: ${picked.name}`;
  return picked.kind.startsWith("allow") ? "Accepted" : "Rejected";
}

/** What the estimate of the Artifacts a plan touches reads: its text and its steps. */
export function estimateText(permission: Permission, steps: ChatPlanStep[]): string {
  return [planText(permission.content), ...steps.map((step) => step.content)].filter((text) => text !== "").join("\n");
}

/** Whether a card says an option may be saved in the agent's own settings: only an always
 * option the library flags, so a once option never says it, whatever a daemon sends (Q-4). */
export function mayBeSaved(option: ChatPermissionOption): boolean {
  return option.persistsInAgentSettings && (option.kind === "allow_always" || option.kind === "reject_always");
}
