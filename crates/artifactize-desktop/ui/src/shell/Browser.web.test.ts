// The real browser entry and generated bindings against the loopback HTTP/SSE boundary.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { branchKey, browseView } from "../monitor/fixtures";
import { draftLibrary, humanView } from "../review/fixtures";
import type { HumanView, Navigate } from "../ipc/client";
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
  constructor(readonly url: string) {}
  onopen?: () => void;
  onmessage?: (event: { data: string }) => void;
  send(event: string, payload: unknown) { this.onmessage?.({ data: JSON.stringify({ event, payload }) }); }
  close = vi.fn();
}

function page(query: string, view: HumanView = humanView("review"), paired = true) {
  history.replaceState(null, "", `/?${query}`);
  const draft = draftLibrary();
  const fixture = { paired, view, waiting: 0, notice: {} as object, stream: null as Stream | null };
  const calls: { url: string; args: Record<string, unknown>; headers: Headers }[] = [];
  const requests = (command: string) => calls.filter(({ url }) => url === `/api/${command}`);
  vi.stubGlobal("EventSource", class extends Stream {
    constructor(url: string) { super(url); fixture.stream = this; }
  });
  let snapshot = browseView(1);
  function respond(url: string, args: Record<string, unknown>) {
    if (url === "/session") return fixture.paired ? { paired: true } : { paired: false, codeFile: "/local/pair-code" };
    if (url === "/pair") {
      if (args.code !== "123456") return Response.json({ kind: "invalid", message: "Incorrect code" }, { status: 403 });
      fixture.paired = true;
      return { proof: "origin-proof" };
    }
    if (!fixture.paired) return Response.json({ kind: "invalid", message: "Pair again" }, { status: 401 });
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
      case "viewer_entry": return { kind: "web", html: "never inline" };
      case "viewer_context": return { artifact: "notes", title: "Preview", review: null, petMatch: false };
      default: return null;
    }
  }
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const args = JSON.parse(String(init.body ?? "{}"));
    calls.push({ url, args, headers: new Headers(init.headers) });
    const answer = respond(url, args);
    return answer instanceof Response ? answer : Response.json(answer);
  });
  const rendered = render(Browser);
  return { fixture, calls, requests, rendered };
}

it("pairs before reading a Run, sends the origin proof and tab ID, and follows the live count without Chat or Settings", async () => {
  const { calls, requests, fixture, rendered } = page("run=run-a&pet=ignored", undefined, false);
  await screen.findByText("/local/pair-code");
  expect(calls.map(({ url }) => url)).toEqual(["/session"]);
  expect(fixture.stream).toBeNull();
  const field = screen.getByLabelText("Pairing code") as HTMLInputElement;
  field.value = "wrong";
  await fireEvent.submit(field.form!);
  await screen.findByText("Incorrect code");
  expect(field.value).toBe("");
  field.value = "123456";
  await fireEvent.submit(field.form!);
  await screen.findByRole("button", { name: "Run details" });
  expect(requests("browse").some(({ args }) => (args.navigate as Navigate).run.kind === "reference")).toBe(true);
  const tab = calls[0].headers.get("X-Artifactize-Tab");
  expect(tab).toBeTruthy();
  expect(fixture.stream?.url).toBe(`/events?tab=${tab}`);
  for (const { url, headers } of calls) {
    expect(headers.get("X-Artifactize")).toBe("1");
    expect(headers.get("X-Artifactize-Tab")).toBe(tab);
    if (url.startsWith("/api/")) expect(headers.get("X-Artifactize-Proof")).toBe("origin-proof");
  }
  expect(Object.values(localStorage)).not.toContain("123456");
  expect(screen.queryByRole("button", { name: /Chat|Settings/ })).toBeNull();
  expect(calls.some(({ url }) => /chat_|agent|pet_|release_|schedule/.test(url))).toBe(false);
  fixture.waiting = 4;
  fixture.stream?.send("state-changed", { resync: true });
  await screen.findByRole("button", { name: "Review, 4 waiting" });
  rendered.unmount();
  expect(fixture.stream?.close).toHaveBeenCalledOnce();
});

it("treats a review URL as read-only and sends just the admitted name and job after explicit confirmation", async () => {
  const { calls, fixture, requests } = page("request=run-a-2&claim=1&tool=notes_release&submit=GREEN", humanView("claim"));
  const claim = await screen.findByRole("button", { name: /Claim to review/ });
  expect(requests("human_open_reference")[0].args.id).toBe("run-a-2");
  expect(calls.some(({ url }) => /human_(claim|run|.*submit|draft_edit)/.test(url))).toBe(false);
  await fireEvent.click(claim);
  const tool = await screen.findByRole("button", { name: "notes" });
  await waitFor(() => expect((tool as HTMLButtonElement).disabled).toBe(false));
  await fireEvent.click(tool);
  await screen.findByText("$ cat notes.md");
  expect(requests("human_run")).toHaveLength(0);
  await fireEvent.click(screen.getByRole("button", { name: "Run locally" }));
  await waitFor(() => expect(requests("human_run").map(({ args }) => args)).toEqual([{ id: "run-a-2", tool: "notes_release", job: 2 }]));
  fixture.stream?.send("human-tool-log", { logs: [{ key: { kind: "review", request: "run-a-2" }, entries: [{
    run: "job-2", at: null, operation: "notes", artifact: "release", lines: [{ text: "streamed output", error: false }], end: null,
  }] }] });
  await screen.findByText("streamed output");
  expect(requests("human_draft_submit")).toHaveLength(0);
});

it("leaves an unresolved viewer reference as text, without hiding the reason in the tool preview", async () => {
  const view = humanView("review", { instruction: [{ kind: "artifact", name: "release", path: "release/" }] });
  view.tools[0].kind = "viewer";
  view.tools[0].error = "No viewer available";
  const { requests } = page("request=run-a-2", view);
  const reference = await screen.findByTitle("release/");
  expect(reference.tabIndex).toBe(-1);
  expect(screen.queryByRole("link", { name: "release" })).toBeNull();
  await fireEvent.click(reference);
  expect(screen.queryByRole("dialog")).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "notes" }));
  await screen.findByText("No viewer available");
  expect((screen.getByRole("button", { name: "Run locally" }) as HTMLButtonElement).disabled).toBe(true);
  expect(requests("human_run")).toHaveLength(0);
});

it("does not authorize unresolved commands", async () => {
  const view = humanView("review");
  view.tools[0].error = "No program found";
  const { requests } = page("request=run-a-2", view);
  await fireEvent.click(await screen.findByRole("button", { name: "notes" }));
  await screen.findByText("No program found");
  expect((screen.getByRole("button", { name: "Run locally" }) as HTMLButtonElement).disabled).toBe(true);
  expect(requests("human_run")).toHaveLength(0);
});

it("pairs again after a 401 without replaying the interrupted verdict", async () => {
  const { fixture, requests } = page("request=run-a-2");
  await fireEvent.click(await screen.findByRole("radio", { name: /^GREEN/ }));
  const submit = await screen.findByRole("button", { name: /Submit GREEN/ });
  await waitFor(() => expect((submit as HTMLButtonElement).disabled).toBe(false));
  expect(requests("human_draft_submit")).toHaveLength(0);
  fixture.paired = false;
  await fireEvent.click(submit);
  const field = await screen.findByLabelText("Pairing code") as HTMLInputElement;
  field.value = "123456";
  await fireEvent.submit(field.form!);
  await screen.findByRole("button", { name: /Submit GREEN/ });
  expect(requests("human_draft_submit").map(({ args }) => args)).toEqual([{ id: "run-a-2", job: 1 }]);
});

it("opens the Current returned by a graph tool inside the page", async () => {
  const { requests, fixture } = page("request=run-a-2");
  fixture.notice = { text: "Opened graph", error: false, graph: branchKey("main") };
  await fireEvent.click(await screen.findByRole("button", { name: "notes" }));
  await fireEvent.click(await screen.findByRole("button", { name: "Run locally" }));
  await screen.findByText("Workspace not checked");
  expect(requests("current_open")[0].args).toEqual({ branch: branchKey("main"), refresh: false });
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  await waitFor(() => expect(requests("current_close")).toHaveLength(1));
});

it("only opens a viewer tab after the admitted session handoff and falls back to a link when blocked", async () => {
  const view = humanView("review");
  view.tools[0].kind = "viewer";
  const { requests, fixture } = page("request=run-a-2", view);
  fixture.notice = { text: "Viewer ready", error: false, viewer: { session: 17, title: "Notes viewer" } };
  const popup = vi.spyOn(window, "open").mockReturnValue(null);
  await fireEvent.click(await screen.findByRole("button", { name: "notes" }));
  expect(popup).not.toHaveBeenCalled();
  await fireEvent.click(await screen.findByRole("button", { name: "Run locally" }));
  const link = await screen.findByRole("link", { name: "Notes viewer" });
  expect(requests("viewer_window")[0].args).toEqual({ session: 17, title: "Notes viewer" });
  expect(link.getAttribute("href")).toBe("/?viewer=17");
});

it("scopes plugin frames to the viewer session, isolated from the application origin", async () => {
  const { calls, fixture, requests } = page("viewer=17&request=ignored");
  const frame = await screen.findByTitle("notes — Preview");
  expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
  const before = requests("viewer_context").length;
  fixture.stream?.onopen?.();
  await waitFor(() => expect(requests("viewer_context")).toHaveLength(before + 1));
  expect(frame.getAttribute("src")).toBe(`/plugin/17?${fixture.stream?.url.split("?")[1]}`);
  for (const call of calls.filter(({ url }) => url.startsWith("/api/"))) {
    expect(call.headers.get("X-Artifactize-Viewer")).toBe("17");
    expect(call.args).toEqual({ session: 17 });
  }
});
