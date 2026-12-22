// The real browser entry and generated bindings against the loopback HTTP/SSE boundary.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import DetailPane from "../monitor/DetailPane.svelte";
import { branch, branchKey, browseView } from "../monitor/fixtures";
import { draftLibrary, humanView } from "../review/fixtures";
import type { HumanView, Navigate, TreeNode, ViewerEntry } from "../ipc/client";
import { renderHosted } from "../test-host";
import Browser from "./Browser.svelte";

vi.mock("../monitor/layout", () => ({ NODE: { width: 168, height: 44 }, layout: async () => new Map() }));

beforeAll(() => {
  Element.prototype.scrollIntoView ??= () => {};
  globalThis.ResizeObserver ??= class {
    observe() {}
    disconnect() {}
    unobserve() {}
  } as unknown as typeof ResizeObserver;
  window.matchMedia ??= ((query: string) => ({
    matches: false, media: query, onchange: null,
    addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
  globalThis.DOMMatrixReadOnly ??= class { m22 = 1; } as unknown as typeof DOMMatrixReadOnly;
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
  history.replaceState(null, "", "/");
});

class Stream {
  static readonly CLOSED = 2;
  constructor(readonly url: string) {}
  readyState = 0;
  onopen?: () => void;
  onerror?: () => void;
  onmessage?: (event: { data: string }) => void;
  send(event: string, payload: unknown) { this.onmessage?.({ data: JSON.stringify({ event, payload }) }); }
  close = vi.fn();
}

/** The Artifact `release` as the backend's tree has it. */
const releaseRow: TreeNode = {
  id: "a:release", kind: "artifact", name: "release", glyph: "✓", tone: "green", weight: "normal", marks: "", text: [],
  right: "", changed: false, done: false, attention: false, urgent: false, upstream: [], children: [],
};

/** `value` as the local runtime writes it: every object's fields in alphabetical order. */
const written = (value: unknown): unknown =>
  Array.isArray(value) ? value.map(written)
  : value !== null && typeof value === "object" ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)).map(([key, each]) => [key, written(each)]))
  : value;

const REPLACED = "This page's state directory was replaced. Ask your agent for a fresh link.";

/** The local runtime behind the page at `query`: its commands and its event stream. */
function serve(query: string, view: HumanView = humanView("review")) {
  history.replaceState(null, "", `/?${query}`);
  const draft = draftLibrary();
  const fixture = { gone: false, view, waiting: 0, notice: {} as object, entry: { kind: "web", html: "never inline" } as ViewerEntry, pointsTo: null as string | null, stream: null as Stream | null, streams: 0 };
  const calls: { url: string; args: Record<string, unknown>; headers: Headers }[] = [];
  const requests = (command: string) => calls.filter(({ url }) => url === `/api/${command}`);
  vi.stubGlobal("EventSource", class extends Stream {
    constructor(url: string) { super(url); fixture.stream = this; fixture.streams += 1; }
  });
  let snapshot = browseView(1);
  function respond(url: string, args: Record<string, unknown>) {
    if (fixture.gone) return Response.json({ kind: "invalid", message: REPLACED }, { status: 410 });
    const command = url.slice("/api/".length);
    const saved = draft.answer(command, args);
    if (saved) return saved;
    switch (command) {
      case "launch": return { mode: "monitor", state: "/local", reviewer: "alice", request: null, graphBranch: null };
      case "browse": {
        const { run } = args.navigate as Navigate;
        if (run.kind === "reference") snapshot = browseView(2, { run: {
          kind: "read", id: run.id, origin: null, headline: null, node: `r:${run.id}`, mark: { status: "GREEN", glyph: "✓" },
          needs: [], branch: null, chatBranch: branchKey("main"),
        } });
        return snapshot;
      }
      case "redraw": return snapshot;
      case "request_detail": return { profile: "human", request: args.id };
      case "human_open_reference": return { view: fixture.view, outsideFilter: false, outsideReason: null };
      case "human_waiting_count": return fixture.waiting;
      case "human_search": return { reviews: [], next: null };
      case "human_open": return fixture.view;
      case "human_claim": {
        fixture.view = humanView("review");
        return { notice: { text: "Claimed.", error: false }, view: fixture.view };
      }
      case "human_run": return fixture.notice;
      case "current_open": return { branch: args.branch, scannedAt: null, declarations: 1, revision: 1, scan: { state: "scanned" }, checking: 0, artifacts: 0, wouldRun: [] };
      case "graph": return { source: args.source, shape: 1, update: { kind: "shape", nodes: [], edges: [] } };
      case "viewer_entry": return fixture.entry;
      case "viewer_context": return { artifact: "notes", title: "Preview", targetKind: "file", review: fixture.pointsTo, petMatch: false };
      case "viewer_read_text": return "See [the docs](https://example.test/docs).";
      case "artifact_tools": return fixture.view.tools;
      case "artifact_tool_run": return fixture.notice;
      case "detail_row": return releaseRow;
      case "starred_artifacts": return [];
      case "detail": return {
        source: args.source, plan: null, node: args.node, target: "artifact", title: "Artifact release", summary: "", request: null, profile: null,
        mark: null, sections: [], evidence: null, running: false, card: null, outcome: null,
      };
      default: return null;
    }
  }
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const args = JSON.parse(String(init.body ?? "{}"));
    calls.push({ url, args, headers: new Headers(init.headers) });
    const answer = respond(url, args);
    return answer instanceof Response ? answer : Response.json(written(answer));
  });
  return { fixture, calls, requests };
}

function page(query: string, view?: HumanView) {
  const served = serve(query, view);
  return { ...served, rendered: render(Browser) };
}

it("opens a linked Run in a fresh browser with no sign-in, sends the tab ID, and follows the live count without Chat or Settings", async () => {
  const { calls, requests, fixture, rendered } = page("run=run-a&pet=ignored");
  await screen.findByRole("button", { name: "Run details" });
  expect(requests("browse").some(({ args }) => (args.navigate as Navigate).run.kind === "reference")).toBe(true);
  expect(calls.every(({ url }) => url.startsWith("/api/"))).toBe(true);
  const tab = calls[0].headers.get("X-Artifactize-Tab");
  expect(tab).toBeTruthy();
  expect(fixture.stream?.url).toBe(`/events?tab=${tab}`);
  for (const { headers } of calls) {
    expect(headers.get("X-Artifactize")).toBe("1");
    expect(headers.get("X-Artifactize-Tab")).toBe(tab);
    expect(headers.get("Content-Type")).toBe("application/json");
  }
  expect(localStorage).toHaveLength(0);
  expect(screen.queryByRole("button", { name: /Chat|Settings/ })).toBeNull();
  expect(calls.some(({ url }) => /chat_|agent|pet_|release_|schedule/.test(url))).toBe(false);
  fixture.waiting = 4;
  fixture.stream?.send("state-changed", { resync: true });
  await screen.findByRole("button", { name: "Review, 4 waiting" });
  rendered.unmount();
  expect(fixture.stream?.close).toHaveBeenCalledOnce();
});

it("treats a review URL as read-only, then runs a claimed review's tool on one click, sending just its name and job", async () => {
  const { calls, fixture, requests } = page("request=run-a-2&claim=1&tool=notes_release&submit=GREEN", humanView("claim"));
  const claim = await screen.findByRole("button", { name: /Claim to review/ });
  expect(requests("human_open_reference")[0].args.id).toBe("run-a-2");
  expect(calls.some(({ url }) => /human_(claim|run|.*submit|draft_edit)/.test(url))).toBe(false);
  await fireEvent.click(claim);
  const tool = await screen.findByRole("button", { name: "notes" });
  await waitFor(() => expect((tool as HTMLButtonElement).disabled).toBe(false));
  await fireEvent.click(tool);
  await waitFor(() => expect(requests("human_run").map(({ args }) => args)).toEqual([{ id: "run-a-2", tool: "notes_release", job: 2 }]));
  expect(screen.queryByRole("dialog")).toBeNull();
  fixture.stream?.send("human-tool-log", { logs: [{ key: { kind: "review", request: "run-a-2" }, entries: [{
    run: "job-2", at: null, operation: "notes", artifact: "release", lines: [{ text: "streamed output", error: false }], end: null,
  }] }] });
  await screen.findByText("streamed output");
  expect(requests("human_draft_submit")).toHaveLength(0);
});

it("runs a viewer tool that cannot open without leaving an empty tab", async () => {
  const view = humanView("review");
  view.tools[0].kind = "viewer";
  view.tools[0].error = "No viewer available";
  const { fixture, requests } = page("request=run-a-2", view);
  fixture.notice = { text: "No viewer available", error: true };
  const popup = vi.spyOn(window, "open").mockReturnValue(null);
  await fireEvent.click(await screen.findByRole("button", { name: "notes" }));
  await waitFor(() => expect(requests("human_run")).toHaveLength(1));
  expect(popup).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("reopens a refused event stream without replaying the refused verdict", async () => {
  const { fixture, requests } = page("request=run-a-2");
  await fireEvent.click(await screen.findByRole("radio", { name: /^GREEN/ }));
  const submit = await screen.findByRole("button", { name: /Submit GREEN/ });
  await waitFor(() => expect((submit as HTMLButtonElement).disabled).toBe(false));
  expect(requests("human_draft_submit")).toHaveLength(0);
  fixture.gone = true;
  await fireEvent.click(submit);
  await screen.findByText(REPLACED);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    fixture.stream!.readyState = Stream.CLOSED;
    fixture.stream!.onerror?.();
    await screen.findByText("Disconnected from Artifactize. Waiting to reconnect…");
    expect(fixture.streams).toBe(1);
    await vi.advanceTimersByTimeAsync(3000);
  } finally {
    vi.useRealTimers();
  }
  expect(fixture.streams).toBe(2);
  fixture.gone = false;
  fixture.stream!.onopen?.();
  await waitFor(() => expect(screen.queryByText("Disconnected from Artifactize. Waiting to reconnect…")).toBeNull());
  await screen.findByRole("button", { name: /Submit GREEN/ });
  expect(requests("human_draft_submit").map(({ args }) => args)).toEqual([{ id: "run-a-2", job: 1 }]);
});

it("opens the Current returned by a graph tool inside the page", async () => {
  const { requests, fixture } = page("request=run-a-2");
  fixture.notice = { text: "Opened graph", error: false, graph: branchKey("main") };
  await fireEvent.click(await screen.findByRole("button", { name: "notes" }));
  await screen.findByText("Workspace not checked");
  // The graph read is the shown branch's, and it is drawn.
  await screen.findByText("This worktree defines no Artifacts.");
  expect(requests("current_open")[0].args).toEqual({ branch: branchKey("main"), refresh: false });
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  await waitFor(() => expect(requests("current_close")).toHaveLength(1));
});

/** A browser tab as `window.open` hands it over: empty until the page sends it somewhere. */
function openedTab() {
  const at = { href: "about:blank", replace: vi.fn((url: string) => (at.href = url)) };
  return { opener: window as Window | null, closed: false, location: at, close: vi.fn() };
}

it("opens a viewer in one tab of its own, used again by the next run", async () => {
  const view = humanView("review");
  view.tools[0].kind = "viewer";
  const { requests, fixture } = page("request=run-a-2", view);
  const tab = openedTab();
  const popup = vi.spyOn(window, "open").mockReturnValue(tab as unknown as Window);
  const tool = await screen.findByRole("button", { name: "notes" });
  for (const session of [17, 18]) {
    fixture.notice = { text: "Viewer ready", error: false, viewer: { session, title: "Notes viewer" } };
    await waitFor(() => expect((tool as HTMLButtonElement).disabled).toBe(false));
    await fireEvent.click(tool);
    await waitFor(() => expect(tab.location.href).toBe(`${location.origin}/?viewer=${session}`));
  }
  expect(requests("viewer_window").map(({ args }) => args.session)).toEqual([17, 18]);
  // The same name finds the same tab; the viewer page gets no hold on this one.
  expect(popup.mock.calls[1]).toEqual(popup.mock.calls[0]);
  expect(popup.mock.calls[0][1]).toContain("/work/release");
  expect(tab.opener).toBeNull();
  const run = async (href: string, notice: object) => {
    tab.location.href = href;
    fixture.notice = notice;
    await waitFor(() => expect((tool as HTMLButtonElement).disabled).toBe(false));
    await fireEvent.click(tool);
  };
  // A run that fails closes a tab it opened for nothing, and leaves an open viewer as it is.
  const failed = { text: "Viewer failed", error: true };
  await run("about:blank", failed);
  await waitFor(() => expect(tab.close).toHaveBeenCalledOnce());
  await run(`${location.origin}/?viewer=18`, failed);
  await waitFor(() => expect(requests("human_run")).toHaveLength(4));
  await run(tab.location.href, { text: "Viewer ready", error: false, viewer: { session: 19, title: "Notes viewer" } });
  await waitFor(() => expect(tab.location.href).toBe(`${location.origin}/?viewer=19`));
  expect(tab.close).toHaveBeenCalledOnce();
});

it("falls back to a link when the viewer's tab is blocked", async () => {
  const view = humanView("review");
  view.tools[0].kind = "viewer";
  const { requests, fixture } = page("request=run-a-2", view);
  fixture.notice = { text: "Viewer ready", error: false, viewer: { session: 17, title: "Notes viewer" } };
  vi.spyOn(window, "open").mockReturnValue(null);
  await fireEvent.click(await screen.findByRole("button", { name: "notes" }));
  const link = await screen.findByRole("link", { name: "Notes viewer" });
  expect(requests("viewer_window")[0].args).toEqual({ session: 17, title: "Notes viewer" });
  expect(link.getAttribute("href")).toBe("/?viewer=17");
});

it("runs an Artifact's own tool from its Detail on one click, with no review", async () => {
  const { requests, fixture } = serve("");
  fixture.notice = { text: "Finished notes.", error: false };
  const { app } = renderHosted(DetailPane, {
    source: { kind: "run", run: "run-a" }, revision: 1, run: null, node: "a:release", tab: null, focused: false, active: true,
    branch: branch("main", []), review: () => undefined, openReview: () => {},
    onfocus: () => {}, ontab: () => {}, onopen: () => {}, onback: () => {}, ongone: () => {},
  });
  const tools = await screen.findByRole("region", { name: "Tools of release" });
  await fireEvent.click(within(tools).getByRole("button", { name: "notes" }));
  await waitFor(() => expect(requests("artifact_tool_run").map(({ args }) => args)).toEqual([
    { branch: branchKey("main"), artifact: "release", tool: "notes_release", job: expect.any(Number) },
  ]));
  app.logged([{ key: { kind: "artifact", workspace: "/work/main", branch: branchKey("main"), artifact: "release" }, entries: [{
    run: "job-1", at: null, operation: "notes", artifact: "release", lines: [{ text: "its own output", error: false }], end: null,
  }] }]);
  expect((await screen.findByRole("log", { name: "Tool log" })).textContent).toContain("its own output");
  expect(requests("human_run")).toHaveLength(0);
});

it("lets the browser open a Markdown document's web link in a tab, and points at it when armed", async () => {
  const { fixture, requests } = serve("viewer=17");
  fixture.entry = { kind: "builtin", viewer: "markdown" };
  fixture.pointsTo = "run-a-2";
  render(Browser);
  const link = await screen.findByRole("link", { name: "the docs" });
  expect(link.getAttribute("href")).toBe("https://example.test/docs");
  expect(link.getAttribute("target")).toBe("_blank");
  expect(link.getAttribute("rel")).toBe("noopener noreferrer");
  // Not prevented: the browser follows the link itself.
  expect(await fireEvent.click(link)).toBe(true);
  await fireEvent.click(await screen.findByRole("button", { name: "Point" }));
  expect(await fireEvent.click(link)).toBe(false);
  await waitFor(() => expect(requests("viewer_point")).toHaveLength(1));
});

it("scopes plugin frames to the viewer session, isolated from the application origin", async () => {
  const { calls, fixture, requests } = page("viewer=17&request=ignored");
  const frame = await screen.findByTitle("notes — Preview");
  expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
  const before = requests("viewer_context").length;
  fixture.stream?.onopen?.();
  await waitFor(() => expect(requests("viewer_context")).toHaveLength(before + 1));
  expect(frame.getAttribute("src")).toBe("/plugin/17");
  for (const call of calls.filter(({ url }) => url.startsWith("/api/"))) {
    expect(call.headers.get("X-Artifactize-Viewer")).toBe("17");
    expect(call.args).toEqual({ session: 17 });
  }
});
