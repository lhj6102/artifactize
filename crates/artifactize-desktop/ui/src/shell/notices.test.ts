// The bar's Chat count and Chat's notifications (J-CHAT-ATTENTION, J-SET-NOTIFY): the count is
// what the library last told, and a turn that ended or began to wait becomes a notification
// only while the setting is on and the window is not in front.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, screen, waitFor } from "@testing-library/svelte";
import { flushSync } from "svelte";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ChatAttention, ChatSignal } from "../ipc/client";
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
