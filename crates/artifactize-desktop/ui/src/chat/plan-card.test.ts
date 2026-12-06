import { expect, it } from "vitest";
import type { ChatPermissionOption, ChatTurn } from "../ipc/client";
import { estimateText, planChoices, planText, plansBefore, settledLabel, type Permission } from "./plan-card";

const option = (optionId: string, kind: ChatPermissionOption["kind"]): ChatPermissionOption =>
  ({ optionId, name: optionId, kind, persistsInAgentSettings: false });

const leave = (permissionId: string, text: string | null): Permission => ({
  kind: "permission", permissionId, title: "Leave plan mode", toolKind: "switchMode", summary: "Leave plan mode",
  detail: null, status: "pending", selectedOptionId: null, callId: permissionId,
  options: [option("approve", "allow_once"), option("reject", "reject_once")],
  content: text === null ? [] : [{ kind: "text", text, truncated: false }],
});

const turn = (blocks: ChatTurn["blocks"]): ChatTurn => ({ user: "Plan it", attachments: [], blocks, state: { kind: "completed" } });

it("reads the plan's Markdown from the text the agent shows, and nothing else", () => {
  expect(planText([
    { kind: "text", text: "1. Edit `a.rs`", truncated: false },
    { kind: "link", uri: "https://example.com", label: null },
    { kind: "text", text: "  ", truncated: false },
    { kind: "text", text: "2. Test", truncated: false },
  ])).toBe("1. Edit `a.rs`\n\n2. Test");
  expect(planText([])).toBe("");
});

it("gives each plan card the last plan steps before it, across turns", () => {
  const first = [{ content: "Read", status: "completed" as const, priority: null }];
  const second = [{ content: "Edit", status: "pending" as const, priority: null }];
  const plans = plansBefore([
    turn([leave("before-any", null), { kind: "plan", steps: first }]),
    turn([{ kind: "plan", steps: second }, { kind: "text", text: "Here it is" }, leave("after-second", "Plan")]),
  ]);
  expect(plans.get("before-any")).toEqual([]);
  expect(plans.get("after-second")).toEqual(second);
});

it("picks the agent's own options, a one-time one first, and keeps the rest", () => {
  const always = option("always", "allow_always");
  const once = option("once", "allow_once");
  const never = option("never", "reject_always");
  expect(planChoices([always, once, never])).toEqual({ accept: once, reject: never, others: [always] });
  expect(planChoices([never])).toEqual({ accept: null, reject: never, others: [] });
});

it("says whether a plan was accepted or rejected, and another card's choice by its name", () => {
  const options = [option("approve", "allow_once"), option("reject", "reject_once")];
  expect(settledLabel("pending", null, options, true)).toBe("Waiting");
  expect(settledLabel("delivered", "approve", options, true)).toBe("Accepted");
  expect(settledLabel("selected", "reject", options, true)).toBe("Rejected");
  expect(settledLabel("delivered", "approve", options, false)).toBe("Chosen: approve");
  expect(settledLabel("delivering", "gone", options, true)).toBe("Submitted");
  expect(settledLabel("cancelled", null, options, true)).toBe("Cancelled");
  expect(settledLabel("expired", null, options, false)).toBe("Expired");
});

it("estimates from the plan's text and its steps", () => {
  expect(estimateText(leave("p", "Edit `src/a.rs`"), [{ content: "Update docs/guide.md", status: "pending", priority: null }]))
    .toBe("Edit `src/a.rs`\nUpdate docs/guide.md");
  expect(estimateText(leave("p", null), [])).toBe("");
});
