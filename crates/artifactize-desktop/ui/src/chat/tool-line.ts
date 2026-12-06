// D-CHAT-4 / D-CHAT-13: presentation of the library's activity labels and adjacent routine tools.
import type { ChatBlock, ChatTaskStatus, ChatToolKind } from "../ipc/client";
import type { IconName } from "../shell/icons";

export type Tool = Extract<ChatBlock, { kind: "tool" }>;
/** A Task's state as its quiet line says it. */
export const taskStatus: Record<ChatTaskStatus, string> = {
  working: "working",
  inputRequired: "waiting for input",
  completed: "completed",
  failed: "failed",
  cancelled: "cancelled",
};
type Part = { kind: "block"; at: number; block: ChatBlock } | { kind: "group"; at: number; tools: Tool[] };
type Wording = { icon: IconName; past: string; present: string; noun: string; plural: string };
const words = (icon: IconName, past: string, present: string, noun: string, plural = `${noun}s`): Wording => ({
  icon,
  past,
  present,
  noun,
  plural,
});
const wording = new Map([
  ["read", words("file", "Read", "Reading", "file")],
  ["list", words("folder", "Listed", "Listing", "folder")],
  ["glob", words("folder", "Found", "Finding", "pattern")],
  ["grep", words("folder", "Searched", "Searching", "folder")],
  ["write", words("edit", "Wrote", "Writing", "file")],
  ["edit", words("edit", "Edited", "Editing", "file")],
  ["verify", words("verify", "Started", "Starting", "Run")],
  ["run_show", words("verify", "Checked", "Checking", "Run")],
  ["run_cancel", words("verify", "Cancelled", "Cancelling", "Run")],
  ["run_command", words("command", "Ran", "Running", "command")],
]);

function kindIcon(kind: ChatToolKind): IconName {
  switch (kind) {
    case "read":
      return "file";
    case "edit":
      return "edit";
    case "command":
      return "command";
    case "verify":
      return "verify";
    default:
      return "command";
  }
}

export function toolLine(tool: Tool, busy: boolean): { icon: IconName; verb: string; target: string } {
  const known = wording.get(tool.name);
  const summary = tool.title || tool.summary || tool.name;
  if (!known) return { icon: kindIcon(tool.toolKind), verb: summary, target: "" };
  if (tool.toolKind === "verify") {
    return { icon: known.icon, verb: busy ? known.present : known.past, target: tool.summary };
  }
  const space = summary.indexOf(" ");
  return {
    icon: known.icon,
    verb: busy ? known.present : known.past,
    target: space < 0 ? "" : summary.slice(space + 1),
  };
}

export function activity(all: ChatBlock[]): Part[] {
  // A Task that refers to a Run shows as its Run reference, which follows it (DS-RUN-REFERENCE).
  const blocks = all.filter((block) => block.kind !== "task" || block.task.runs.length === 0);
  const parts: Part[] = [];
  for (let at = 0; at < blocks.length; ) {
    const start = at;
    while (at < blocks.length && routine(blocks[at])) at++;
    if (at - start >= 2) parts.push({ kind: "group", at: start, tools: blocks.slice(start, at).filter(routine) });
    else {
      parts.push({ kind: "block", at: start, block: blocks[start] });
      at = start + 1;
    }
  }
  return parts;
}

function routine(block: ChatBlock): block is Tool {
  return (
    block.kind === "tool" &&
    block.status === "completed" &&
    block.failed !== true &&
    !block.content.some((item) => item.kind === "diff") &&
    block.locations.length === 0
  );
}

export function activityLabel(tools: Tool[]): string {
  const counts = new Map<string, number>();
  for (const tool of tools) counts.set(tool.name, (counts.get(tool.name) ?? 0) + 1);
  return [...counts]
    .map(([name, count], index) => {
      const { past, noun, plural } = wording.get(name) ?? words("command", "Used", "Using", "tool");
      return `${index ? past.toLowerCase() : past} ${count} ${count === 1 ? noun : plural}`;
    })
    .join(" · ");
}
