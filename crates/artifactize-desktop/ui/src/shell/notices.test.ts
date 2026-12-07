// The bar's Chat count and the notifications (J-CHAT-ATTENTION, J-SET-NOTIFY): the count is what
// the library last told, and a turn that ended or began to wait, or a scheduled Run that ended
// RED or ERROR, becomes a notification only while the setting is on and the window is not in
// front.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, screen, waitFor } from "@testing-library/svelte";
import { flushSync } from "svelte";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ChatAttention, ChatSignal, ScheduleSignal, SchedulesChanged } from "../ipc/client";
import { renderHosted } from "../test-host";
import BottomBar from "./BottomBar.svelte";

const finished: ChatSignal = { session: "chat-1", title: "Fix the totals", project: "shop", branch: "main", kind: "completed" };
const waiting: ChatSignal = { ...finished, session: "chat-2", title: "Rename the cart", kind: "waiting" };
const told = (sequence: number, count: number, signals: ChatSignal[] = []): ChatAttention => ({ sequence, count, signals });

let shown: { title: string; body: string }[];

beforeEach(() => {
  localStorage.clear();
  shown = [];
  mockIPC((cmd, args) => {
    if (cmd === "notify") shown.push(args as { title: string; body: string });
    return null;
  });
});

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("the bar's Chat count", () => {
  it("shows the sessions that need a look as Review shows its waiting reviews, and ignores an older telling", async () => {
    const { app } = renderHosted(BottomBar, { onsettings: () => {} });
    expect(screen.getByRole("button", { name: "Chat" })).toBeTruthy();
    app.chatAttention(told(2, 3));
    const chat = await screen.findByRole("button", { name: "Chat, 3 waiting" });
    expect(chat.querySelector(".count")?.textContent).toBe("3");
    app.chatAttention(told(1, 5));
    await Promise.resolve();
    flushSync();
    expect(screen.getByRole("button", { name: "Chat, 3 waiting" })).toBeTruthy();
    app.chatAttention(told(3, 120));
    expect((await screen.findByRole("button", { name: "Chat, 120 waiting" })).querySelector(".count")?.textContent).toBe("99+");
    app.chatAttention(told(4, 0));
    expect((await screen.findByRole("button", { name: "Chat" })).querySelector(".count")).toBeNull();
  });

  it("counts a turn of the session Chat holds only once Chat has read it", async () => {
    let answer!: () => void;
    mockIPC((cmd) => (cmd === "chat_open" ? new Promise((resolve) => { answer = () => resolve(null); }) : null));
    const { app } = renderHosted(BottomBar, { onsettings: () => {} });
    app.chat.selected = finished.session;
    app.chatAttention(told(1, 1, [finished]));
    await waitFor(() => expect(answer).toBeTypeOf("function"));
    flushSync();
    expect(screen.getByRole("button", { name: "Chat" })).toBeTruthy();
    answer();
    await screen.findByRole("button", { name: "Chat, 1 waiting" });
  });

  it("keeps a newer tally behind the conversation when it overtakes the event’s read", async () => {
    const answers: (() => void)[] = [];
    mockIPC((cmd) => cmd === "chat_open" ? new Promise((resolve) => { answers.push(() => resolve(null)); }) : null);
    const { app } = renderHosted(BottomBar, { onsettings: () => {} });
    app.chat.selected = finished.session;
    app.chatAttention(told(1, 1, [finished]));
    await waitFor(() => expect(answers).toHaveLength(1));
    app.chatAttention(told(2, 1));
    await waitFor(() => expect(answers).toHaveLength(2));
    answers[0]();
    await Promise.resolve();
    flushSync();
    expect(screen.queryByRole("button", { name: "Chat, 1 waiting" })).toBeNull();
    answers[1]();
    await screen.findByRole("button", { name: "Chat, 1 waiting" });
  });
});

describe("Chat's notifications", () => {
  it("say what happened and where, only while on and the window is behind", async () => {
    const { app } = renderHosted(BottomBar, { onsettings: () => {} });
    app.focused = false;
    app.chatAttention(told(1, 1, [finished]));
    expect(shown).toEqual([]);
    app.notices.set(true);
    app.focused = true;
    app.chatAttention(told(2, 2, [waiting]));
    expect(shown).toEqual([]);
    app.focused = false;
    app.chatAttention(told(3, 2, [finished, waiting]));
    await waitFor(() =>
      expect(shown).toEqual([
        { title: "Agent finished · Fix the totals", body: "shop · main" },
        { title: "Agent waiting · Rename the cart", body: "shop · main" },
      ]),
    );
  });
});

describe("scheduled verifies' notifications", () => {
  const red: ScheduleSignal = { run: "run-7", project: "shop", branch: "main", verdict: "RED" };
  const error: ScheduleSignal = { run: "run-8", project: "notes", branch: "", verdict: "ERROR" };
  const changed = (sequence: number, signals: ScheduleSignal[]): SchedulesChanged => ({ sequence, signals });

  it("say the verdict, the Run and the branch by the same setting, and a late telling says nothing again", async () => {
    const { app } = renderHosted(BottomBar, { onsettings: () => {} });
    app.focused = false;
    app.schedulesChanged(changed(1, [red]));
    expect(shown).toEqual([]);
    app.notices.set(true);
    app.focused = true;
    app.schedulesChanged(changed(2, [red]));
    expect(shown).toEqual([]);
    app.focused = false;
    app.schedulesChanged(changed(3, [red, error]));
    app.schedulesChanged(changed(3, [red, error]));
    await waitFor(() =>
      expect(shown).toEqual([
        { title: "Scheduled verify RED · run-7", body: "shop · main" },
        { title: "Scheduled verify ERROR · run-8", body: "notes" },
      ]),
    );
  });
});
