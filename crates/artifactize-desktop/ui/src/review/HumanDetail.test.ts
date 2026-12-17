// A Human review as a conversation against a mocked command boundary: an explicit claim, the
// issues written one at a time as bubbles, the decision bar's claim, verdict and Submit with why
// Submit waits, each tool run as its own line,
// Points inserted into the issues field, and keys that leave input methods alone.
import { renderHosted } from "../test-host";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/svelte";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";
import HumanDetail from "./HumanDetail.svelte";
import { Jobs } from "../ipc/jobs.svelte";
import { Review } from "./review.svelte";
import { draftLibrary, humanView } from "./fixtures";
import type { DraftChange, ReviewPoint } from "../ipc/client";

type Call = { cmd: string; args: Record<string, unknown> };

globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof ResizeObserver;

/** Answer commands like the backend would for one waiting request, recording every call; its
 * draft is `kept`'s. `submit` answers a submission of the saved draft. */
function backend(stage: "claim" | "review", submit?: (args: Record<string, unknown>) => unknown, kept = draftLibrary(), more?: (cmd: string) => unknown) {
  const calls: Call[] = [];
  let current = stage;
  mockIPC((cmd, args) => {
    calls.push({ cmd, args: args as Record<string, unknown> });
    const drafted = kept.answer(cmd, args);
    if (drafted) return drafted;
    const other = more?.(cmd);
    if (other !== undefined) return other;
    switch (cmd) {
      case "human_open":
        return humanView(current);
      case "human_claim":
        current = "review";
        return { notice: { text: "Claimed.", error: false }, view: humanView("review") };
      case "human_draft_submit":
        return submit?.(args as Record<string, unknown>);
      default:
        return null;
    }
  }, { shouldMockEvents: true });
  return calls;
}

const changes = (calls: Call[]) => calls.filter((call) => call.cmd === "human_draft_edit").map((call) => call.args.change as DraftChange);
const bar = () => screen.getByRole("group", { name: "Decision" });
const submitButton = () => within(bar()).getByRole("button", { name: /^Submit/ }) as HTMLButtonElement;
const why = () => within(bar()).queryByRole("status")?.textContent ?? "";
const issues = () => within(screen.queryByRole("list", { name: "Issues" }) ?? document.createElement("ol")).queryAllByRole("listitem").map((item) => item.querySelector("p")?.textContent);
const field = () => screen.getByRole("textbox", { name: "Issue" }) as HTMLTextAreaElement;
const submitted = { notice: { text: "Submitted", error: false }, view: humanView("completed", { claim: null, completed: [{ kind: "text", key: "verdict", text: "GREEN" }] }), settled: "published" };

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("HumanDetail", () => {
  it("claims only on an explicit c, before which the bar holds Claim to review and one quiet line stands in the issues box's place", async () => {
    const calls = backend("claim");
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    const region = await screen.findByLabelText("Human review");
    await screen.findByRole("button", { name: "Claim to review (c)" });
    expect(screen.getByText("Claim it to write issues and a verdict")).toBeTruthy();
    expect(screen.queryByRole("textbox", { name: "Issue" })).toBeNull();
    expect(within(bar()).getByText("Waiting")).toBeTruthy();
    expect(within(bar()).getAllByRole("radio").every((tab) => (tab as HTMLButtonElement).disabled)).toBe(true);
    expect(submitButton().disabled).toBe(true);

    await fireEvent.keyDown(region, { key: "c", isComposing: true });
    await fireEvent.keyDown(region, { key: "c", keyCode: 229 });
    expect(calls.some((call) => call.cmd === "human_claim")).toBe(false);
    await fireEvent.keyDown(region, { key: "c" });
    await waitFor(() => expect(calls.some((call) => call.cmd === "human_claim")).toBe(true));
    await within(bar()).findByText("Yours");
    expect(within(bar()).getByRole("button", { name: "Release claim (u)" })).toBeTruthy();
    expect(screen.queryByText("Claim it to write issues and a verdict")).toBeNull();
    await screen.findByRole("textbox", { name: "Issue" });
  });

  it("adds issues one at a time as bubbles with Enter or Add issue, edits one in place and removes another", async () => {
    const calls = backend("review");
    const user = userEvent.setup();
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    const add = () => screen.getByRole("button", { name: "Add issue" }) as HTMLButtonElement;
    expect(add().disabled).toBe(true);
    await user.type(field(), "The notes name 0.21{Shift>}{Enter}{/Shift}twice");
    expect(field().value).toBe("The notes name 0.21\ntwice");
    expect(add().disabled).toBe(false);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(issues()).toEqual(["The notes name 0.21\ntwice"]));
    expect(field().value).toBe("");
    await user.type(field(), "Windows steps are missing");
    await user.click(add());
    await waitFor(() => expect(issues()).toEqual(["The notes name 0.21\ntwice", "Windows steps are missing"]));
    // Edit turns the bubble into a field in its place: Esc leaves it as it was, Enter keeps.
    await user.click(screen.getByRole("button", { name: "Edit issue 2" }));
    const editing = screen.getByRole("textbox", { name: "Edit issue 2" }) as HTMLTextAreaElement;
    expect(document.activeElement).toBe(editing);
    await user.type(editing, " on Windows 11");
    await user.keyboard("{Escape}");
    expect(issues()).toEqual(["The notes name 0.21\ntwice", "Windows steps are missing"]);
    await user.click(screen.getByRole("button", { name: "Edit issue 2" }));
    await user.type(screen.getByRole("textbox", { name: "Edit issue 2" }), " for uninstall{Enter}");
    await waitFor(() => expect(issues()).toEqual(["The notes name 0.21\ntwice", "Windows steps are missing for uninstall"]));
    await user.click(screen.getByRole("button", { name: "Remove issue 1" }));
    await waitFor(() => expect(issues()).toEqual(["Windows steps are missing for uninstall"]));
    expect(changes(calls)).toEqual([
      { kind: "addIssue", text: "The notes name 0.21\ntwice" },
      { kind: "addIssue", text: "Windows steps are missing" },
      { kind: "editIssue", index: 1, previous: "Windows steps are missing", text: "Windows steps are missing for uninstall" },
      { kind: "removeIssue", index: 0, previous: "The notes name 0.21\ntwice" },
    ]);
  });

  it("says why Submit waits: no verdict, a typed issue not added, then the library's readiness; switching keeps the issues", async () => {
    const calls = backend("review", () => submitted);
    const user = userEvent.setup();
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    expect(submitButton().textContent).toBe("Submit");
    expect(submitButton().disabled).toBe(true);
    expect(why()).toBe("Choose GREEN or RED");
    await user.click(within(bar()).getByRole("radio", { name: "RED (r)" }));
    await waitFor(() => expect(submitButton().textContent).toBe("Submit RED"));
    expect(why()).toBe("RED needs at least one issue.");
    await user.type(field(), "The notes are wrong");
    expect(why()).toBe("Add the typed issue first");
    expect(submitButton().disabled).toBe(true);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(submitButton().disabled).toBe(false));
    expect(why()).toBe("");
    await user.click(within(bar()).getByRole("radio", { name: "GREEN (g)" }));
    await waitFor(() => expect(submitButton().textContent).toBe("Submit GREEN"));
    expect(issues()).toEqual(["The notes are wrong"]);
    expect(within(bar()).getByRole("radio", { name: "GREEN (g)" }).getAttribute("aria-checked")).toBe("true");
    expect(why()).toBe("GREEN takes no issues: remove them, or submit RED with them.");
    expect(submitButton().disabled).toBe(true);
    await user.click(within(bar()).getByRole("radio", { name: "RED (r)" }));
    await waitFor(() => expect(submitButton().disabled).toBe(false));
    await user.click(submitButton());
    await screen.findByRole("group", { name: "Result" });
    // The draft submitted holds RED: the verdict was its last change.
    expect(changes(calls).at(-1)).toEqual({ kind: "verdict", verdict: "RED" });
    expect(screen.queryByRole("group", { name: "Decision" })).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Issue" })).toBeNull();
    expect(calls.filter((call) => call.cmd === "human_draft_submit")).toHaveLength(1);
  });

  it("says a library's refusal where why stands, the draft kept", async () => {
    backend("review", () => { throw { kind: "invalid", message: "issue: too short" }; });
    const user = userEvent.setup();
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    await user.click(within(bar()).getByRole("radio", { name: "RED (r)" }));
    await user.type(field(), "no{Enter}");
    await waitFor(() => expect(submitButton().disabled).toBe(false));
    await user.click(submitButton());
    await waitFor(() => expect(why()).toBe("issue: too short"));
    expect(within(bar()).getByRole("status").classList.contains("failed")).toBe(true);
    expect(issues()).toEqual(["no"]);
  });

  it("shows a review another reviewer holds with only who holds it in the bar", async () => {
    mockIPC((cmd) => (cmd === "human_open" ? humanView("claim", { claim: { reviewer: "bob", mine: false } }) : null), { shouldMockEvents: true });
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await waitFor(() => expect(bar().textContent).toBe("Taken by bob"));
    expect(within(bar()).queryAllByRole("button")).toEqual([]);
    expect(screen.queryByRole("textbox", { name: "Issue" })).toBeNull();
    expect(screen.queryByText("Claim it to write issues and a verdict")).toBeNull();
  });

  it("says why a submission settled here was not published, under its result bubble", async () => {
    const failure = "Saved locally; publishing to the review store failed: connection refused. Push results from Settings.";
    backend("review", () => ({
      settled: "savedLocally",
      notice: { text: failure, error: true },
      view: humanView("completed", { claim: null, result: '{ "verdict": "GREEN" }', meta: "GREEN · alice" }),
    }));
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    const region = await screen.findByLabelText("Human review");
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    await fireEvent.keyDown(region, { key: "g" });
    await waitFor(() => expect(submitButton().disabled).toBe(false));
    await fireEvent.keyDown(field(), { key: "s", ctrlKey: true });
    await screen.findByRole("group", { name: "Result" });
    await waitFor(() => expect(screen.getByRole("status").textContent).toBe(failure));
  });

  it("leaves composition keys alone: letters in the issues field are text, a composing Enter adds nothing, Ctrl+S submits", async () => {
    const calls = backend("review", () => submitted);
    const user = userEvent.setup();
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    await user.click(field());
    await user.keyboard("gru");
    expect(field().value).toBe("gru");
    expect(changes(calls)).toEqual([]);
    await fireEvent.keyDown(field(), { key: "Enter", isComposing: true });
    await fireEvent.keyDown(field(), { key: "Escape", isComposing: true });
    expect(changes(calls)).toEqual([]);
    expect(document.activeElement).toBe(field());
    await user.clear(field());
    await user.type(field(), "확인{Enter}");
    await waitFor(() => expect(issues()).toEqual(["확인"]));
    await fireEvent.keyDown(screen.getByLabelText("Human review"), { key: "r" });
    await waitFor(() => expect(submitButton().disabled).toBe(false));
    await fireEvent.keyDown(field(), { key: "s", ctrlKey: true });
    await screen.findByRole("group", { name: "Result" });
  });

  it("in Review opens an Artifact its instruction names in that Artifact's viewer once the tools can run, and links nothing without a viewer tool", async () => {
    let stage: "claim" | "review" = "claim";
    let finish!: () => void;
    const shown = () => humanView(stage, {
      instruction: [
        { kind: "text", text: "Read " }, { kind: "artifact", name: "release", path: "release/" },
        { kind: "text", text: " against " }, { kind: "artifact", name: "docs", path: "docs/" }, { kind: "text", text: "." },
      ],
      tools: [
        { name: "notes_release", artifact: "release", operation: "notes", kind: "output", description: "Print the notes.", action: "$ cat notes.md", error: null },
        { name: "files_view_release", artifact: "release", operation: "files.view", kind: "viewer", description: "View the files.", action: "opens the File Explorer", error: null },
        { name: "notes_docs", artifact: "docs", operation: "notes", kind: "output", description: "Print the docs' notes.", action: "$ cat notes.md", error: null },
      ],
    });
    const calls = backend("claim", undefined, draftLibrary(), (cmd) => {
      if (cmd === "human_open") return shown();
      if (cmd === "human_claim") {
        stage = "review";
        return { notice: { text: "Claimed.", error: false }, view: shown() };
      }
      if (cmd === "human_run") return new Promise((resolve) => {
        finish = () => resolve({ text: "■ launched", error: false });
      });
      return undefined;
    });
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await screen.findByRole("button", { name: "Claim to review (c)" });
    // Before a claim no tool runs, so the reference cannot open yet.
    expect(screen.getByRole("region", { name: "Instruction" }).querySelector(".text")?.textContent).toBe("Read release against docs.");
    expect(screen.queryByRole("link", { name: "release" })).toBeNull();
    expect(screen.getByTitle("release/").textContent).toBe("release");
    expect(screen.getByTitle("release/").tabIndex).toBe(-1);
    await fireEvent.click(screen.getByRole("button", { name: "Claim to review (c)" }));
    const link = await screen.findByRole("link", { name: "release" });
    expect(screen.queryByRole("link", { name: "docs" })).toBeNull();
    await fireEvent.click(link);
    await waitFor(() => expect(calls.filter((call) => call.cmd === "human_run").map((call) => call.args.tool)).toEqual(["files_view_release"]));
    expect(screen.queryByRole("link", { name: "release" })).toBeNull();
    expect(screen.getByTitle("release/").tabIndex).toBe(-1);
    finish();
    await screen.findByRole("link", { name: "release" });
  });

  it.each(["taken", "submitted"])("a %s review keeps the Artifact name but not a viewer link or focus stop", async (state) => {
    const view = humanView(state === "taken" ? "claim" : "completed", {
      claim: { reviewer: "another reviewer", mine: false },
      instruction: [{ kind: "artifact", name: "release", path: "release/" }],
      tools: [{ name: "view", artifact: "release", operation: "files.view", kind: "viewer", description: "View the files.", action: "opens the File Explorer", error: null }],
    });
    const calls = backend("claim", undefined, draftLibrary(), (cmd) => cmd === "human_open" ? view : undefined);
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    const reference = await screen.findByTitle("release/");
    expect(reference.textContent).toBe("release");
    expect(reference.tabIndex).toBe(-1);
    expect(screen.queryByRole("link", { name: "release" })).toBeNull();
    await fireEvent.click(reference);
    expect(calls.some(({ cmd }) => cmd === "human_run")).toBe(false);
  });

  it("Esc leaves the issues field first, then cancels running work, then leaves the review", async () => {
    let stop!: () => void;
    const calls = backend("review", undefined, draftLibrary(), (cmd) => {
      if (cmd === "human_run") return new Promise((resolve) => (stop = () => resolve({ text: "■ error: cancelled", error: true })));
      if (cmd === "human_cancel") return null;
      return undefined;
    });
    let left = 0;
    const user = userEvent.setup();
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => left++ });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    await user.click(screen.getByRole("button", { name: "notes" }));
    await within(bar()).findByRole("button", { name: "Release claim (u)" });
    await waitFor(() => expect((within(bar()).getByRole("button", { name: "Release claim (u)" }) as HTMLButtonElement).disabled).toBe(true));
    await user.click(field());
    await user.keyboard("{Escape}");
    expect(document.activeElement).toBe(screen.getByLabelText("Human review"));
    expect(calls.filter(({ cmd }) => cmd === "human_cancel")).toHaveLength(0);
    expect(left).toBe(0);
    await user.keyboard("{Escape}");
    await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "human_cancel")).toHaveLength(1));
    expect(left).toBe(0);
    stop();
    await waitFor(() => expect(left).toBe(1));
    expect((within(bar()).getByRole("button", { name: "Release claim (u)" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("submits while a tool runs, cancelling that tool first", async () => {
    let stop!: () => void;
    const calls = backend("review", () => submitted, draftLibrary(), (cmd) => {
      if (cmd === "human_run") return new Promise((resolve) => (stop = () => resolve({ text: "■ error: cancelled", error: true })));
      if (cmd === "human_cancel") { stop(); return null; }
      return undefined;
    });
    const user = userEvent.setup();
    renderHosted(HumanDetail, { review: new Review("run-a-2", new Jobs()), onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    await user.click(within(bar()).getByRole("radio", { name: "GREEN (g)" }));
    await user.click(screen.getByRole("button", { name: "notes" }));
    await waitFor(() => expect((within(bar()).getByRole("button", { name: "Release claim (u)" }) as HTMLButtonElement).disabled).toBe(true));
    expect(submitButton().disabled).toBe(false);
    await user.click(submitButton());
    await screen.findByRole("group", { name: "Result" });
    expect(calls.map(({ cmd }) => cmd).filter((cmd) => ["human_run", "human_cancel", "human_draft_submit"].includes(cmd))).toEqual([
      "human_run", "human_cancel", "human_draft_submit",
    ]);
  });

  it("draws each tool run as its own line: running with its newest line and Cancel, ended with its stderr and its end, unfolded into its lines", async () => {
    backend("review");
    const user = userEvent.setup();
    const review = new Review("run-a-2", new Jobs());
    renderHosted(HumanDetail, { review, onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    expect(screen.queryByRole("log", { name: "Tool log" })).toBeNull();
    const first = { run: "1", at: 0, operation: "notes", artifact: "release", lines: [{ text: "# Notes", error: false }], end: { text: "■ exit 0", error: false } };
    const second = { run: "2", at: Date.now(), operation: "scan", artifact: "release", lines: [
      { text: "early", error: false }, { text: "warning: missing title", error: true }, { text: "still checking", error: false },
    ] };
    review.logged([first, { ...second, end: null }]);
    const running = await screen.findByRole("button", { name: "Running scan · release" });
    expect(running.textContent).toContain("still checking");
    const ran = screen.getByRole("button", { name: "Ran notes · release" });
    expect(ran.querySelector(".end")?.textContent).toBe("exit 0 · 1 line");
    review.logged([first, { ...second, end: { text: "■ exit 1", error: true } }]);
    const ended = await screen.findByRole("button", { name: "Ran scan · release" });
    expect(ended.querySelector(".stderr")?.textContent).toBe("warning: missing title");
    expect(ended.querySelector(".end")?.textContent).toBe("exit 1 · 3 lines");
    expect(ended.querySelector(".end")?.classList.contains("failed")).toBe(true);
    expect(ended.getAttribute("aria-expanded")).toBe("false");
    await user.click(ended);
    const log = screen.getByRole("log", { name: "Tool log" });
    expect([...log.querySelectorAll("p")].map((row) => row.textContent?.replace(/\d\d:\d\d:\d\d/, "HH:MM:SS"))).toEqual(
      ["▶ HH:MM:SS · scan · release", "early", "warning: missing title", "still checking", "■ exit 1"]);
    await user.click(ended);
    expect(screen.queryByRole("log", { name: "Tool log" })).toBeNull();
  });

  it("shows tool runs and points newest last, as they happened", async () => {
    const early: ReviewPoint = { text: "L2:C9", at: "2026-11-23T00:01:00Z", source: "release · Markdown" };
    const late: ReviewPoint = { text: "#checkout .total", at: "2026-11-23T00:03:00Z", source: "checkout · HTML Viewer" };
    const kept = draftLibrary();
    backend("review", undefined, kept);
    const review = new Review("run-a-2", new Jobs());
    renderHosted(HumanDetail, { review, onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    kept.draft.points = [early, late];
    await review.readDraft();
    const ran = { run: "1", at: Date.parse("2026-11-23T00:02:00Z"), operation: "notes", artifact: "release", lines: [], end: { text: "■ exit 0", error: false } };
    review.logged([ran]);
    await screen.findByRole("button", { name: "Ran notes · release" });
    const said = [...document.querySelectorAll(".column > .run, .column > .points li")].map((row) =>
      row.matches(".run") ? "run" : row.querySelector(".text")?.textContent);
    expect(said).toEqual(["L2:C9", "run", "#checkout .total"]);
  });

  it("lists Points; Insert puts a point into the issues field at its caret, else at its end; remove goes by point identity", async () => {
    const old: ReviewPoint = { text: "L2:C9", at: "2026-11-23T00:01:00Z", source: "release · Markdown" };
    const fresh: ReviewPoint = { text: "#checkout .total", at: "2026-11-23T00:02:00Z", source: "checkout · HTML Viewer" };
    const kept = draftLibrary();
    const calls = backend("review", undefined, kept);
    const user = userEvent.setup();
    const review = new Review("run-a-2", new Jobs());
    renderHosted(HumanDetail, { review, onback: () => {} });
    await within(await screen.findByRole("group", { name: "Decision" })).findByText("Yours");
    expect(screen.queryByRole("list", { name: "Points" })).toBeNull();
    kept.draft.points = [old, fresh];
    await review.readDraft();
    const points = await screen.findByRole("list", { name: "Points" });
    const rows = within(points).getAllByRole("listitem");
    expect(rows.map((row) => row.querySelector(".text")?.textContent)).toEqual(["L2:C9", "#checkout .total"]);
    expect(rows[1].classList.contains("newest")).toBe(true);
    // Never placed, the caret is the field's end.
    await user.type(field(), "See ");
    field().blur();
    await user.click(within(rows[0]).getByRole("button", { name: "Insert" }));
    await waitFor(() => expect(field().value).toBe("See L2:C9"));
    field().setSelectionRange(4, 4);
    await user.click(within(rows[1]).getByRole("button", { name: "Insert" }));
    await waitFor(() => expect(field().value).toBe("See #checkout .totalL2:C9"));
    expect(kept.draft.issues).toEqual([]);
    await user.click(within(points).getByRole("button", { name: "Remove point: L2:C9" }));
    await waitFor(() => expect(within(points).getAllByRole("listitem")).toHaveLength(1));
    expect(calls.find((call) => call.cmd === "human_draft_remove_point")?.args.point).toEqual(old);
  });

  it("gives a review opened with Tools focused the keyboard on its Tools", async () => {
    backend("review");
    const review = new Review("run-a-2", new Jobs());
    review.area = "tools";
    renderHosted(HumanDetail, { review, onback: () => {} });
    const tools = await screen.findByRole("group", { name: "Tools" });
    await waitFor(() => expect(document.activeElement).toBe(tools));
  });
});
