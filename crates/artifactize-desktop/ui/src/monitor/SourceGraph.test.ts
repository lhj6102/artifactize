import { renderHosted as render } from "../test-host";
// A Run's or a Current's graph against a mocked command boundary and layout: nodes take their lights, a click
// (or Enter on a focused node) on an Artifact asks for its Detail and one on the background
// closes it, a new snapshot recolours in place, and a new shape replaces the graph once laid out.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Graph, Shape, Source } from "../ipc/client";
import SourceGraph from "./SourceGraph.svelte";

const layout = vi.hoisted(() => vi.fn());
vi.mock("./layout", () => ({ NODE: { width: 168, height: 44 }, layout }));

beforeAll(() => {
  // jsdom lays nothing out; the canvas only observes sizes and reads transforms.
  globalThis.ResizeObserver ??= class {
    observe() {}
    disconnect() {}
    unobserve() {}
  } as unknown as typeof ResizeObserver;
  window.matchMedia ??= ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
  globalThis.DOMMatrixReadOnly ??= class {
    m22 = 1;
    constructor() {}
  } as unknown as typeof DOMMatrixReadOnly;
});

afterEach(() => {
  cleanup();
  clearMocks();
  layout.mockReset();
  vi.useRealTimers();
});

const source = (run: string): Source => ({ kind: "run", run });

/** The Run a `graph` call asks for and the shape it holds. */
function runOf(args: unknown): { run: string; known: number | null } {
  const { source, known } = args as { source: Source; known: number | null };
  return { run: source.kind === "run" ? source.run : "", known };
}

function graph(release: Shape["nodes"][number]["light"], ship = "waiting" as const): Shape {
  return {
    nodes: [
      { id: "a:release", name: "release", light: release, tally: null, note: null, parts: [], hidden: [] },
      { id: "a:ship", name: "ship", light: ship, tally: null, note: null, parts: [], hidden: [] },
    ],
    edges: [{ source: "a:release", target: "a:ship", light: release }],
  };
}

/** The backend's answer for Run `run` now serving `shape`: its lights alone when the caller
 * holds that shape, else the shape. A shape is named by its Artifacts and edges. */
function answer(run: string, shape: Shape, known: number | null): Graph {
  const source: Source = { kind: "run", run };
  const named = [shape.nodes.map((node) => node.id), shape.edges.map((edge) => `${edge.source}>${edge.target}`)].join("|");
  const key = names.get(named) ?? names.set(named, names.size + 1).get(named)!;
  return {
    source,
    shape: key,
    update: known === key
      ? { kind: "lights", notes: null, nodes: shape.nodes.map((node) => node.light), tallies: shape.nodes.map((node) => node.tally), edges: shape.edges.map((edge) => edge.light) }
      : { kind: "shape", ...shape },
  };
}
const names = new Map<string, number>();

/** Every `graph` call's Run and the shape it held, in order. */
let asked: { run: string; known: number | null }[] = [];

function serve(served: (run: string) => Shape) {
  asked = [];
  mockIPC((cmd, args) => {
    if (cmd !== "graph") return null;
    const { run, known } = runOf(args);
    asked.push({ run, known });
    return answer(run, served(run), known);
  });
}

function setup(served: () => Shape) {
  serve(served);
  layout.mockImplementation(async (laid: Shape) => new Map(laid.nodes.map((node, index) => [node.id, { x: index * 240, y: 0 }])));
  const onopen = vi.fn();
  const onclose = vi.fn();
  const view = render(SourceGraph, { source: source("run-a"), revision: 1, onopen, onclose });
  return { ...view, onopen, onclose };
}

const node = (id: string) => document.querySelector<HTMLElement>(`.svelte-flow__node[data-id="${id}"]`);

describe("SourceGraph", () => {
  it("lights nodes and edges, and asks for an Artifact's Detail on a click or Enter and closes it on the background", async () => {
    const { onopen, onclose, rerender } = setup(() => graph("active"));
    await waitFor(() => expect(node("a:release")).not.toBeNull());
    expect(node("a:release")?.dataset.light).toBe("active");
    expect(node("a:ship")?.dataset.light).toBe("waiting");
    expect(node("a:release")?.getAttribute("aria-label")).toBe("release: in progress");
    // Edges draw between measured handles, which jsdom never lays out; the e2e sees them.

    await fireEvent.click(node("a:release")!);
    expect(onopen).toHaveBeenLastCalledWith("a:release");
    // The opened Artifact is marked in the graph.
    await rerender({ opened: "a:release" });
    expect(node("a:release")?.querySelector(".open")).not.toBeNull();
    expect(node("a:ship")?.querySelector(".open")).toBeNull();
    // A focused node takes Enter as a click; no other key opens anything.
    node("a:ship")!.focus();
    await fireEvent.keyDown(node("a:ship")!, { key: "ArrowLeft" });
    await fireEvent.keyDown(node("a:ship")!, { key: "o" });
    expect(onopen).toHaveBeenCalledTimes(1);
    await fireEvent.keyDown(node("a:ship")!, { key: "Enter" });
    expect(onopen).toHaveBeenLastCalledWith("a:ship");
    expect(document.activeElement).toBe(node("a:ship"));
    await fireEvent.click(document.querySelector<HTMLElement>(".svelte-flow__pane")!);
    expect(onclose).toHaveBeenCalledOnce();
  });

  it("draws a whole as a box around its parts, each opening its own Detail, and a shared part in each whole", async () => {
    // kit is a part of app and of site; app uses kit, and lone uses site.
    const parts: Shape = {
      nodes: [
        { id: "a:app", name: "app", light: "red", tally: null, note: null, parts: ["a:kit"], hidden: [] },
        { id: "a:site", name: "site", light: "green", tally: null, note: null, parts: ["a:kit"], hidden: [] },
        { id: "a:kit", name: "kit", light: "green", tally: null, note: null, parts: [], hidden: [] },
        { id: "a:lone", name: "lone", light: "waiting", tally: null, note: null, parts: [], hidden: [] },
      ],
      edges: [{ source: "a:site", target: "a:lone", light: "green" }],
    };
    serve(() => parts);
    // The layout places only the copies that are no wholes.
    layout.mockImplementation(async () => new Map([["a:app/a:kit", { x: 0, y: 0 }], ["a:site/a:kit", { x: 0, y: 200 }], ["a:lone", { x: 400, y: 200 }]]));
    const onopen = vi.fn();
    const { rerender } = render(SourceGraph, { source: source("run-a"), revision: 1, onopen, onclose: vi.fn() });
    await waitFor(() => expect(node("a:app")).not.toBeNull());
    // Each whole is a box around its own copy of kit, its name and light at its top.
    const app = node("a:app")!;
    expect(app.classList.contains("svelte-flow__node-whole")).toBe(true);
    expect(app.dataset.light).toBe("red");
    expect(app.getAttribute("aria-label")).toBe("app: RED");
    expect(app.textContent?.trim()).toBe("app");
    expect([app.style.width, app.style.height]).toEqual(["200px", "92px"]);
    for (const key of ["a:app/a:kit", "a:site/a:kit"]) {
      expect(node(key)?.dataset.artifact).toBe("a:kit");
      expect(node(key)?.getAttribute("aria-label")).toBe("kit: GREEN");
    }
    expect(node("a:kit")).toBeNull();
    // Tab reaches a whole before its parts.
    const order = [...document.querySelectorAll<HTMLElement>(".svelte-flow__node")].map((each) => each.dataset.id);
    expect(order).toEqual(["a:app", "a:app/a:kit", "a:site", "a:site/a:kit", "a:lone"]);
    // The whole and each part open their own Detail, by click and by Enter.
    await fireEvent.click(app);
    expect(onopen).toHaveBeenLastCalledWith("a:app");
    await fireEvent.click(node("a:site/a:kit")!);
    expect(onopen).toHaveBeenLastCalledWith("a:kit");
    node("a:app/a:kit")!.focus();
    await fireEvent.keyDown(node("a:app/a:kit")!, { key: "Enter" });
    expect(onopen).toHaveBeenLastCalledWith("a:kit");
    // Every copy of the opened part shows it, and its wholes do not.
    await rerender({ opened: "a:kit" });
    expect(node("a:app/a:kit")?.querySelector(".open")).not.toBeNull();
    expect(node("a:site/a:kit")?.querySelector(".open")).not.toBeNull();
    expect(node("a:app")?.querySelector(".open")).toBeNull();
  });

  it("asks only for the lights of the shape it holds, recolours them in place, and lays out only a new shape", async () => {
    let served = graph("active");
    const { rerender } = setup(() => served);
    await waitFor(() => expect(node("a:release")?.dataset.light).toBe("active"));
    const original = node("a:release");
    const shown = asked[0];
    expect(shown.known).toBeNull();

    served = graph("green");
    await rerender({ revision: 2 });
    await waitFor(() => expect(node("a:release")?.dataset.light).toBe("green"));
    // Only the new snapshot read again: showing a read does not read once more. The second read
    // named the shape the first one gave, and only relit it.
    expect(asked).toHaveLength(2);
    expect(asked[1].known).not.toBeNull();
    expect(node("a:release")).toBe(original);

    served = { ...graph("green"), nodes: [...graph("green").nodes, { id: "a:docs", name: "docs", light: "waiting", tally: null, note: null, parts: [], hidden: [] }] };
    await rerender({ revision: 3 });
    await waitFor(() => expect(node("a:docs")).not.toBeNull());
  });

  it("keeps the graph shown while a new shape lays out, and lays out each shape once whatever snapshots arrive", async () => {
    const docs = { id: "a:docs", name: "docs", light: "waiting" as const, tally: null, note: null, parts: [], hidden: [] };
    const grown = (release: Shape["nodes"][number]["light"]): Shape => ({ ...graph(release), nodes: [...graph(release).nodes, docs] });
    let served = graph("active");
    const { rerender } = setup(() => served);
    await waitFor(() => expect(node("a:release")?.dataset.light).toBe("active"));
    // The grown shape's layout finishes only when the test says so.
    let finish!: () => void;
    const finished = new Promise<void>((done) => (finish = done));
    layout.mockImplementation(async (laid: Shape) => {
      await finished;
      return new Map(laid.nodes.map((each, index) => [each.id, { x: index * 240, y: 0 }]));
    });

    served = grown("green");
    await rerender({ revision: 2 });
    // Another snapshot of the grown shape arrives while it lays out.
    served = grown("red");
    await rerender({ revision: 3 });
    await waitFor(() => expect(asked).toHaveLength(3));
    // Nothing shown can change before the layout finishes: the graph before stays, lit as it was.
    expect(screen.queryByText("Laying out…")).toBeNull();
    expect(node("a:release")?.dataset.light).toBe("active");
    expect(node("a:docs")).toBeNull();

    finish();
    await waitFor(() => expect(node("a:docs")).not.toBeNull());
    expect(node("a:release")?.dataset.light).toBe("red");
    // Later lights of the grown shape relight it without laying it out again.
    served = grown("green");
    await rerender({ revision: 4 });
    await waitFor(() => expect(node("a:release")?.dataset.light).toBe("green"));
  });

  it("never lets an older read of another Run replace the Run shown now", async () => {
    // Run A answers at once; Run B's answer waits until the test releases it.
    let release!: () => void;
    const held = new Promise<void>((done) => (release = done));
    let asking!: () => void;
    const askedB = new Promise<void>((done) => (asking = done));
    let lightA = graph("active");
    mockIPC(async (cmd, args) => {
      if (cmd !== "graph") return null;
      const { run, known } = runOf(args);
      if (run === "run-b") {
        asking();
        await held;
        return answer("run-b", { nodes: [{ id: "a:other", name: "other", light: "red", tally: null, note: null, parts: [], hidden: [] }], edges: [] }, known);
      }
      return answer(run, lightA, known);
    });
    layout.mockImplementation(async (laid: Shape) => new Map(laid.nodes.map((node, index) => [node.id, { x: index * 240, y: 0 }])));
    const { rerender } = render(SourceGraph, { source: source("run-a"), revision: 1, onopen: vi.fn(), onclose: vi.fn() });
    await waitFor(() => expect(node("a:release")).not.toBeNull());
    await rerender({ source: source("run-b"), revision: 2 });
    await askedB;
    lightA = graph("green");
    await rerender({ source: source("run-a"), revision: 3 });
    await waitFor(() => expect(node("a:release")?.dataset.light).toBe("green"));
    // Settle the late B reply without issuing another A request that could hide a bad render.
    await act(async () => { release(); await held; });
    expect(node("a:release")?.dataset.light).toBe("green");
    expect(node("a:other")).toBeNull();
  });

  it("shows nothing of the Run left, its graph or its failure, while the Run chosen lays out", async () => {
    // Run A answers at once (or fails, once the test says so); Run B's answer waits until the
    // test releases it.
    let release!: () => void;
    const held = new Promise<void>((done) => (release = done));
    let failA = false;
    mockIPC(async (cmd, args) => {
      if (cmd !== "graph") return null;
      const { run, known } = runOf(args);
      if (run === "run-b") {
        await held;
        return answer("run-b", { nodes: [{ id: "a:other", name: "other", light: "red", tally: null, note: null, parts: [], hidden: [] }], edges: [] }, known);
      }
      if (failA) throw { kind: "read", message: "The Run's records cannot be read." };
      return answer(run, graph("active"), known);
    });
    layout.mockImplementation(async (laid: Shape) => new Map(laid.nodes.map((node, index) => [node.id, { x: index * 240, y: 0 }])));
    const { app, rerender } = render(SourceGraph, { source: source("run-a"), revision: 1, onopen: vi.fn(), onclose: vi.fn() });
    await waitFor(() => expect(node("a:release")).not.toBeNull());

    await rerender({ source: source("run-b"), revision: 2 });
    expect(node("a:release")).toBeNull();
    expect(screen.getByText("Laying out…")).toBeTruthy();
    await act(async () => { release(); await held; });
    await waitFor(() => expect(node("a:other")).not.toBeNull());
    expect(node("a:release")).toBeNull();

    // A Run that could not be read leaves no failure behind for the next one.
    failA = true;
    await rerender({ source: source("run-a"), revision: 3 });
    await screen.findByText("The graph could not be read.");
    await rerender({ source: source("run-b"), revision: 4 });
    expect(screen.queryByText("The graph could not be read.")).toBeNull();
    expect(app.monitor.graph.error).toBeNull();
    await waitFor(() => expect(node("a:other")).not.toBeNull());
  });

  it("explains a Run without Artifacts", async () => {
    setup(() => ({ nodes: [], edges: [] }));
    await screen.findByText("This Run has no Artifacts.");
  });

  it("shows ERROR apart from RED by its icon and strip, and no legend", async () => {
    setup(() => ({
      nodes: [
        { id: "a:release", name: "release", light: "red", tally: null, note: null, parts: [], hidden: [] },
        { id: "a:ship", name: "ship", light: "error", tally: null, note: null, parts: [], hidden: [] },
        { id: "a:docs", name: "docs", light: "blocked", tally: null, note: null, parts: [], hidden: [] },
      ],
      edges: [{ source: "a:ship", target: "a:docs", light: "error" }],
    }));
    await waitFor(() => expect(node("a:ship")).not.toBeNull());
    expect(node("a:release")?.getAttribute("aria-label")).toBe("release: RED");
    expect(node("a:ship")?.getAttribute("aria-label")).toBe("ship: ERROR");
    expect(node("a:ship")?.querySelector(".light-error")).not.toBeNull();
    expect(node("a:docs")?.getAttribute("aria-label")).toBe("docs: blocked by upstream");
    expect(node("a:ship")?.querySelector(".light svg")).not.toBeNull();
    // What the marks mean is Help's, not the graph's.
    expect(screen.queryByRole("list", { name: "Legend" })).toBeNull();
  });
  it("marks a Current's Artifacts by what verify would do, with how many of their evals would be reused", async () => {
    const current: Source = { kind: "current", branch: { kind: "branch", common: "/work/app/.git", branch: "main" } };
    mockIPC((cmd, args) =>
      cmd === "graph"
        ? {
            source: (args as { source: Source }).source,
            shape: 1,
            update: {
              kind: "shape",
              nodes: [
                { id: "a:app", name: "app", light: "reused", tally: { passed: 1, of: 1 }, note: "reused", parts: [], hidden: [] },
                { id: "a:graph", name: "graph", light: "run", tally: { passed: 1, of: 3 }, note: "would run (2 evals)", parts: [], hidden: [] },
              ],
              edges: [{ source: "a:app", target: "a:graph", light: "reused" }],
            },
          }
        : null,
    );
    layout.mockImplementation(async (laid: Shape) => new Map(laid.nodes.map((item, index) => [item.id, { x: index * 240, y: 0 }])));
    render(SourceGraph, { source: current, revision: 1, onopen: vi.fn(), onclose: vi.fn() });
    await waitFor(() => expect(node("a:graph")).not.toBeNull());
    expect(node("a:graph")?.getAttribute("aria-label")).toBe("graph: would run (2 evals)");
    // Drawn as a Run's Artifacts are: its icon, its name and its tally.
    expect(node("a:graph")?.textContent?.replace(/\s+/g, " ").trim()).toBe("graph 1/3");
    expect(node("a:graph")?.querySelector(".light svg")).not.toBeNull();
    expect(node("a:app")?.dataset.light).toBe("reused");
  });

  it("lights a Current again by each scan's whole shape, its layout kept", async () => {
    const current: Source = { kind: "current", branch: { kind: "branch", common: "/work/app/.git", branch: "main" } };
    let light: "checking" | "run" = "checking";
    mockIPC((cmd, args) =>
      cmd === "graph"
        ? {
            source: (args as { source: Source }).source,
            shape: 1,
            update: { kind: "shape", nodes: [{ id: "a:app", name: "app", light, tally: null, note: light, parts: [], hidden: [] }], edges: [] },
          }
        : null,
    );
    layout.mockImplementation(async (laid: Shape) => new Map(laid.nodes.map((item, index) => [item.id, { x: index * 240, y: 0 }])));
    const { rerender } = render(SourceGraph, { source: current, revision: 1, onopen: vi.fn(), onclose: vi.fn() });
    await waitFor(() => expect(node("a:app")?.dataset.light).toBe("checking"));
    light = "run";
    await rerender({ revision: 2 });
    await waitFor(() => expect(node("a:app")?.dataset.light).toBe("run"));
  });
});

it("leaves one quiet line in a graph's place when it cannot be read, its reason going to the header's notice", async () => {
  mockIPC((cmd) => {
    if (cmd === "graph") throw { kind: "read", message: "The Run's records cannot be read." };
    return null;
  });
  const { app } = render(SourceGraph, { source: source("run-a"), revision: 1, onopen: vi.fn(), onclose: vi.fn() });
  await screen.findByText("The graph could not be read.");
  expect(screen.queryByText("The Run's records cannot be read.")).toBeNull();
  expect(app.monitor.graph.error).toBe("The Run's records cannot be read.");
});
