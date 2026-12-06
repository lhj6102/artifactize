// The Schedules tab against a mocked command boundary (J-SET-SCHEDULE, J-SET-SCHEDULE-RUNS): it
// says schedules run only while the app is open, shows each schedule with its next time and
// history as the app answers, and sends what the form and the buttons ask for. When a time is due
// and what it came to are the app's; here the answers are fixed.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ScheduleEdit, ScheduleView, SchedulesView } from "../ipc/client";
import { branch, branchKey, browseView } from "../monitor/fixtures";
import { renderHosted } from "../test-host";
import SchedulesTab from "./SchedulesTab.svelte";

type Calls = { cmd: string; args: Record<string, unknown> }[];

const WEEKDAYS = ["mon", "tue", "wed", "thu", "fri"] as const;

/** The schedule the app answers with once `edit` is saved, as it last ran. */
const saved = (edit: ScheduleEdit): ScheduleView => ({
  id: "1796500000000",
  branch: edit.branch,
  project: "app",
  name: "main",
  days: edit.days,
  at: edit.at,
  rule: `Weekdays at ${edit.at}`,
  on: true,
  fix: edit.fix,
  next: `Tomorrow ${edit.at}`,
  history: [],
});

/** An app with no schedule until one is saved; `refuse` is what it says to a save. */
function backend(refuse: string | null = null) {
  const calls: Calls = [];
  let view: SchedulesView = { schedules: [], problem: null };
  mockIPC((cmd, args) => {
    const payload = (args ?? {}) as Record<string, unknown>;
    calls.push({ cmd, args: payload });
    switch (cmd) {
      case "schedules":
        return view;
      case "schedule_save": {
        if (refuse) throw { kind: "setting", message: refuse };
        const schedule = saved(payload.edit as ScheduleEdit);
        view = { schedules: [schedule], problem: null };
        return view;
      }
      case "schedule_run": {
        const [schedule] = view.schedules;
        view = {
          schedules: [
            {
              ...schedule,
              history: [
                { at: "Today 12:00", happened: { kind: "run", run: "run-now", mark: { status: "RUNNING", glyph: "◐" }, status: "Running", byHand: true, fix: null } },
                {
                  at: "Today 07:30",
                  happened: {
                    kind: "run",
                    run: "run-red",
                    mark: { status: "RED", glyph: "✗" },
                    status: "RED",
                    byHand: false,
                    fix: { kind: "asked", session: "chat-fix", title: "Fix RED Run run-red" },
                  },
                },
                { at: "Yesterday 07:30", happened: { kind: "missed" } },
                { at: "Fri 07:30", happened: { kind: "unstarted", reason: "This worktree no longer exists." } },
              ],
            },
          ],
          problem: null,
        };
        return view;
      }
      case "schedule_turn":
        view = { schedules: view.schedules.map((schedule) => ({ ...schedule, on: payload.on as boolean, next: payload.on ? schedule.next : null })), problem: null };
        return view;
      case "schedule_remove":
        view = { schedules: [], problem: null };
        return view;
      default:
        return null;
    }
  });
  return calls;
}

function hosted() {
  const rendered = renderHosted(SchedulesTab);
  rendered.app.browse.view = browseView(1, { branches: [branch("main", []), branch("release", [])] });
  void rendered.app.schedules.read();
  return rendered;
}

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("the Schedules tab", () => {
  it("says schedules run only while the app is open, and saves a new schedule on a branch Verify lists", async () => {
    const calls = backend();
    hosted();
    expect(screen.getByText(/^Schedules run only while this app is open\. A time that passes while it is closed is shown as missed/)).toBeTruthy();
    await screen.findByText("No schedules.");
    await fireEvent.click(screen.getByRole("button", { name: "New schedule" }));
    const form = screen.getByRole("form", { name: "Schedule" });
    expect(within(form).getByRole<HTMLSelectElement>("combobox", { name: "Branch" }).selectedOptions[0].textContent).toBe("app / main");
    await fireEvent.click(within(form).getByRole("checkbox", { name: "Sat" }));
    await fireEvent.click(within(form).getByRole("checkbox", { name: "Sun" }));
    await fireEvent.input(within(form).getByRole("textbox", { name: "Time" }), { target: { value: "07:30" } });
    await fireEvent.click(within(form).getByRole("checkbox", { name: /^Ask an agent to fix a Run that ends RED or ERROR/ }));
    await fireEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(calls.find((call) => call.cmd === "schedule_save")?.args).toEqual({
        edit: { id: null, branch: branchKey("main"), days: [...WEEKDAYS], at: "07:30", fix: true },
      }),
    );
    const listed = await screen.findByRole("list", { name: "Schedules" });
    const head = within(listed).getByText("app / main").closest(".head") as HTMLElement;
    expect(within(head).getByText("Weekdays at 07:30")).toBeTruthy();
    expect(within(head).getByTestId("schedule-next").textContent).toBe("Next Tomorrow 07:30");
    expect(screen.getByText("Asks an agent to fix a Run that ends RED or ERROR")).toBeTruthy();
    expect(screen.queryByRole("form", { name: "Schedule" })).toBeNull();
  });

  it("shows what the app refuses under the form, and keeps the form", async () => {
    backend("`7:30` is not a time of day: write it as 09:00.");
    hosted();
    await fireEvent.click(await screen.findByRole("button", { name: "New schedule" }));
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findByRole("alert")).textContent).toBe("`7:30` is not a time of day: write it as 09:00.");
    expect(screen.getByRole("form", { name: "Schedule" })).toBeTruthy();
  });

  it("runs a schedule now and shows its history: each Run's status opening it in Verify, the agent asked, a missed time, a Run that did not start", async () => {
    const calls = backend();
    const { app } = hosted();
    await fireEvent.click(await screen.findByRole("button", { name: "New schedule" }));
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await fireEvent.click(await screen.findByRole("button", { name: "Run now" }));
    expect(calls.filter((call) => call.cmd === "schedule_run").map((call) => call.args)).toEqual([{ id: "1796500000000" }]);
    const history = await screen.findByRole("list", { name: "History of app / main" });
    const lines = within(history)
      .getAllByRole("listitem")
      .map((item) => item.textContent?.replace(/\s+/g, " ").trim());
    expect(lines).toEqual([
      "Today 12:00 Running run-now Run now",
      "Today 07:30 RED run-red Chat · Fix RED Run run-red",
      "Yesterday 07:30 Missed",
      "Fri 07:30 Not started: This worktree no longer exists.",
    ]);
    const showRun = vi.spyOn(app, "showRun").mockImplementation(() => {});
    const showChat = vi.spyOn(app, "showChat").mockImplementation(() => {});
    await fireEvent.click(within(history).getByRole("button", { name: "run-red" }));
    expect(showRun).toHaveBeenCalledWith("run-red");
    await fireEvent.click(within(history).getByRole("button", { name: "Chat · Fix RED Run run-red" }));
    expect(showChat).toHaveBeenCalledWith("chat-fix");
  });

  it("turns a schedule off, its next time gone, and removes it only once confirmed", async () => {
    const calls = backend();
    hosted();
    await fireEvent.click(await screen.findByRole("button", { name: "New schedule" }));
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const on = await screen.findByRole<HTMLInputElement>("checkbox", { name: "app / main · Weekdays at 09:00 on" });
    expect(on.checked).toBe(true);
    await fireEvent.click(on);
    await waitFor(() => expect(screen.getByTestId("schedule-next").textContent).toBe("Off"));
    expect(calls.find((call) => call.cmd === "schedule_turn")?.args).toEqual({ id: "1796500000000", on: false });
    await fireEvent.click(screen.getByRole("button", { name: "Remove…" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove schedule" });
    expect(within(dialog).getByText("app / main · Weekdays at 09:00")).toBeTruthy();
    expect(calls.some((call) => call.cmd === "schedule_remove")).toBe(false);
    await fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await screen.findByText("No schedules.");
    expect(calls.find((call) => call.cmd === "schedule_remove")?.args).toEqual({ id: "1796500000000" });
  });
});
