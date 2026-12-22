// A whole minimized and expanded on a Run's graph, against a mocked command boundary, layout
// and camera: its button draws it as a node that says how many parts it has, or as its box
// again, opening nothing; the camera keeps the whole's top left corner where it was on the
// screen; a minimized whole shows an Artifact it hides as opened; and the wholes minimized on a
// branch stay so on its other graphs.
import { renderHosted } from "../test-host";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, waitFor } from "@testing-library/svelte";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { Viewport } from "@xyflow/svelte";
import { PRECEDENCE, type BranchKey, type Graph, type Shape, type Source } from "../ipc/client";
import SourceGraph from "./SourceGraph.svelte";
import { copies, copyEdges } from "./parts";

const camera = vi.hoisted(() => ({ fitView: vi.fn(), setViewport: vi.fn(), setCenter: vi.fn(), getViewport: vi.fn() }));
vi.mock("@xyflow/svelte", async (original) => {
  const flow = await original<typeof import("@xyflow/svelte")>();
  return { ...flow, useSvelteFlow: () => ({ ...flow.useSvelteFlow(), ...camera }) };
});
/** Place each copy in a fixed row so only the resulting drawing is under test. */
vi.mock("./layout", async () => {
  const { copies } = await import("./parts");
  return {
    NODE: { width: 168, height: 44 },
    layout: async (graph: Shape, minimized: readonly string[] = []) => {
      const nodes = copies(graph, minimized).filter((copy) => copy.parts.length === 0);
      return new Map(nodes.map((copy, at) => [copy.key, { x: at * 240, y: 0 }]));
    },
  };
});

let viewport: Viewport = { x: 0, y: 0, zoom: 1 };

beforeAll(() => {
  window.matchMedia ??= ((query: string) => ({
    matches: false, media: query, onchange: null,
    addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
  globalThis.DOMMatrixReadOnly ??= class {
    m22 = 1;
  } as unknown as typeof DOMMatrixReadOnly;
  globalThis.ResizeObserver ??= class {
    observe() {}
    disconnect() {}
    unobserve() {}
  } as unknown as typeof ResizeObserver;
});

beforeEach(() => {
  viewport = { x: 30, y: 20, zoom: 0.5 };
  camera.getViewport.mockImplementation(() => viewport);
  camera.setViewport.mockImplementation(async (next: Viewport) => {
    viewport = next;
    return true;
  });
});

const fixtureElements: HTMLElement[] = [];
afterEach(() => {
  for (const element of fixtureElements.splice(0)) element.remove();
  cleanup();
  clearMocks();
  vi.resetAllMocks();
});

const BRANCH: BranchKey = { kind: "branch", common: "/work/app/.git", branch: "main" };

//   lib ──> app ──> site; suite ⊃ { app, site }
const SHAPE: Shape = {
  nodes: [
    { id: "a:lib", name: "lib", light: "green", tally: null, note: null, parts: [], hidden: [] },
    { id: "a:suite", name: "suite", light: "red", tally: null, note: null, parts: ["a:app", "a:site"], hidden: [] },
    { id: "a:app", name: "app", light: "red", tally: null, note: null, parts: [], hidden: [] },
    { id: "a:site", name: "site", light: "green", tally: null, note: null, parts: [], hidden: [] },
  ],
  edges: [
    { source: "a:lib", target: "a:app", light: "green" },
    { source: "a:app", target: "a:site", light: "red" },
  ],
};

/** Every Run serves the same shape. */
function serve(served: Shape) {
  mockIPC((command, payload) => {
    if (command !== "graph") return null;
    const { source } = payload as { source: Source };
    return { source, shape: 1, update: { kind: "shape", ...served } } satisfies Graph;
  });
}

const node = (id: string) => document.querySelector<HTMLElement>(`.svelte-flow__node[data-id="${id}"]`);
/** A whole's Minimize or Expand button, by its name without the key the name carries. */
const button = (name: string) => document.querySelector<HTMLButtonElement>(`button[aria-label="${name} (m)"]`);

async function drawn(served = SHAPE, part = "a:suite/a:app") {
  serve(served);
  const onopen = vi.fn();
  const view = renderHosted(SourceGraph, { source: { kind: "run", run: "run-a" }, branch: BRANCH, revision: 1, onopen, onclose: vi.fn() });
  await waitFor(() => expect(node(part)).not.toBeNull());
  return { ...view, onopen };
}

it("minimizes a whole to a node that says how many parts it has and expands it again, opening nothing and keeping its corner on the screen", async () => {
  const { onopen } = await drawn();
  expect(node("a:suite")?.classList.contains("svelte-flow__node-whole")).toBe(true);
  // The box is around its parts: its corner is its first part's, less its room.
  const corner = (id: string) => {
    const at = node(id)!.style.transform.match(/translate\(([-\d.]+)px, ?([-\d.]+)px\)/)!;
    return { x: Number(at[1]) * viewport.zoom + viewport.x, y: Number(at[2]) * viewport.zoom + viewport.y };
  };
  const before = corner("a:suite");

  await fireEvent.click(button("Minimize suite")!);
  await waitFor(() => expect(node("a:suite")?.classList.contains("svelte-flow__node-minimized")).toBe(true));
  expect(onopen).not.toHaveBeenCalled();
  expect(node("a:suite/a:app")).toBeNull();
  expect(node("a:suite")?.textContent).toContain("2 parts");
  expect(node("a:suite")?.getAttribute("aria-label")).toBe("suite: RED, minimized, 2 parts");
  await waitFor(() => expect(corner("a:suite")).toEqual(before));

  // A click on the minimized whole opens its Detail; Enter on its button only acts as the button.
  await fireEvent.click(node("a:suite")!);
  expect(onopen).toHaveBeenLastCalledWith("a:suite");
  button("Expand suite")!.focus();
  await fireEvent.keyDown(button("Expand suite")!, { key: "Enter" });
  expect(onopen).toHaveBeenCalledOnce();

  await fireEvent.click(button("Expand suite")!);
  await waitFor(() => expect(node("a:suite/a:app")).not.toBeNull());
  expect(node("a:suite")?.classList.contains("svelte-flow__node-whole")).toBe(true);
  expect(onopen).toHaveBeenCalledOnce();
  await waitFor(() => expect(corner("a:suite")).toEqual(before));
});

it("shows an Artifact a minimized whole hides as opened on that whole", async () => {
  const { rerender } = await drawn();
  await fireEvent.click(button("Minimize suite")!);
  await waitFor(() => expect(node("a:suite/a:app")).toBeNull());
  await rerender({ opened: "a:app" });
  expect(node("a:suite")?.querySelector(".open")).not.toBeNull();
  expect(node("a:lib")?.querySelector(".open")).toBeNull();
});

it("keeps a whole minimized on every graph of its branch, and only there", async () => {
  const { app, rerender } = await drawn();
  await fireEvent.click(button("Minimize suite")!);
  await waitFor(() => expect(node("a:suite/a:app")).toBeNull());
  expect(app.monitor.turnedOn(BRANCH)).toEqual(["a:suite"]);

  // Another Run of the branch, and its Current, draw suite minimized.
  const prior = node("a:suite");
  await rerender({ source: { kind: "run", run: "run-b" }, revision: 2 });
  await waitFor(() => expect(node("a:suite")).not.toBe(prior));
  await waitFor(() => expect(node("a:suite")?.classList.contains("svelte-flow__node-minimized")).toBe(true));
  const fromRun = node("a:suite");
  await rerender({ source: { kind: "current", branch: BRANCH }, revision: 3 });
  await waitFor(() => expect(node("a:suite")).not.toBe(fromRun));
  await waitFor(() => expect(node("a:suite")?.classList.contains("svelte-flow__node-minimized")).toBe(true));

  // Another branch's graph draws its box.
  const other: BranchKey = { kind: "branch", common: "/work/app/.git", branch: "feature" };
  await rerender({ source: { kind: "current", branch: other }, branch: other, revision: 4 });
  await waitFor(() => expect(node("a:suite/a:app")).not.toBeNull());
});

it("minimizes and expands with m the whole focused on the graph, focus staying on it, as its button does", async () => {
  const { app, onopen } = await drawn();
  app.monitor.focus = "main";
  node("a:suite")!.focus();
  await fireEvent.keyDown(node("a:suite")!, { key: "m" });
  await waitFor(() => expect(node("a:suite")?.classList.contains("svelte-flow__node-minimized")).toBe(true));
  expect(app.monitor.turnedOn(BRANCH)).toEqual(["a:suite"]);
  await waitFor(() => expect(document.activeElement).toBe(node("a:suite")));

  // On its Expand button, m expands it and focus stays on the button.
  button("Expand suite")!.focus();
  await fireEvent.keyDown(button("Expand suite")!, { key: "m" });
  await waitFor(() => expect(node("a:suite/a:app")).not.toBeNull());
  await waitFor(() => expect(document.activeElement).toBe(button("Minimize suite")));
  expect(onopen).not.toHaveBeenCalled();
});

it("minimizes and expands with m the whole whose Detail is open, and only a whole", async () => {
  const { app, rerender } = await drawn();
  app.monitor.focus = "detail";
  // A part's Detail: m does nothing.
  await rerender({ opened: "a:app" });
  await fireEvent.keyDown(document.body, { key: "m" });
  expect(app.monitor.turnedOn(BRANCH)).toEqual([]);

  await rerender({ opened: "a:suite" });
  await fireEvent.keyDown(document.body, { key: "m" });
  await waitFor(() => expect(node("a:suite")?.classList.contains("svelte-flow__node-minimized")).toBe(true));
  await fireEvent.keyDown(document.body, { key: "m" });
  await waitFor(() => expect(node("a:suite")?.classList.contains("svelte-flow__node-whole")).toBe(true));
  expect(app.monitor.turnedOn(BRANCH)).toEqual([]);
});

it("ignores m typed in a field, during a composition, with a modifier or with focus in the Pane", async () => {
  const { app, rerender } = await drawn();
  await rerender({ opened: "a:suite" });
  // Focus in the Pane.
  await fireEvent.keyDown(document.body, { key: "m" });
  app.monitor.focus = "detail";
  const field = document.createElement("input");
  fixtureElements.push(field);
  document.body.append(field);
  await fireEvent.keyDown(field, { key: "m" });
  // The real Detail's non-editable focus cannot host native preedit; exercise
  // both event representations at the graph shortcut's page-level seam.
  await fireEvent.keyDown(document.body, { key: "m", isComposing: true });
  await fireEvent.keyDown(document.body, { key: "m", keyCode: 229 });
  await fireEvent.keyDown(document.body, { key: "m", ctrlKey: true });
  field.remove();
  expect(app.monitor.turnedOn(BRANCH)).toEqual([]);
});

it("names the whole action in the tooltip, without a visible shortcut", async () => {
  await drawn();
  expect(button("Minimize suite")?.title).toBe("Minimize");
  expect(button("Minimize suite")?.getAttribute("aria-keyshortcuts")).toBe("m");
  expect(document.querySelector(".svelte-flow")?.closest(".graph")?.querySelector("kbd")).toBeNull();
});

it("shows a port only on the side edges reach or leave, on a minimized whole those of the Artifacts it hides", async () => {
  await drawn();
  const ports = (id: string) => {
    const face = node(id)?.querySelector(".ported");
    return face ? { inward: face.classList.contains("inward"), outward: face.classList.contains("outward") } : null;
  };
  expect(ports("a:lib")).toEqual({ inward: false, outward: true });
  expect(ports("a:suite/a:app")).toEqual({ inward: true, outward: true });
  expect(ports("a:suite/a:site")).toEqual({ inward: true, outward: false });
  // No edge meets the box itself while its parts are drawn.
  expect(ports("a:suite")).toEqual({ inward: false, outward: false });

  await fireEvent.click(button("Minimize suite")!);
  await waitFor(() => expect(node("a:suite/a:app")).toBeNull());
  // lib's edge meets the minimized whole; the edge between the parts it hides is not drawn.
  await waitFor(() => expect(ports("a:suite")).toEqual({ inward: true, outward: false }));
  expect(ports("a:lib")).toEqual({ inward: false, outward: true });
});

//   lib ──> hero-sheet; hero ⊃ { hero-sheet ──> hero-mesh ──> hero-rig }, hero-mesh hidden
const CALL: Shape = {
  nodes: [
    { id: "a:lib", name: "lib", light: "green", tally: null, note: null, parts: [], hidden: [] },
    { id: "a:hero", name: "hero", light: "red", tally: null, note: null, parts: ["a:hero-mesh", "a:hero-rig", "a:hero-sheet"], hidden: ["a:hero-mesh"] },
    { id: "a:hero-sheet", name: "hero-sheet", light: "green", tally: null, note: null, parts: [], hidden: [] },
    { id: "a:hero-mesh", name: "hero-mesh", light: "red", tally: null, note: null, parts: [], hidden: [] },
    { id: "a:hero-rig", name: "hero-rig", light: "blocked", tally: null, note: null, parts: [], hidden: [] },
  ],
  edges: [
    { source: "a:lib", target: "a:hero-sheet", light: "green" },
    { source: "a:hero-sheet", target: "a:hero-mesh", light: "green" },
    { source: "a:hero-mesh", target: "a:hero-rig", light: "red" },
  ],
};

it("draws a call as a box of its inputs and outputs until it is expanded, and keeps it expanded on its branch", async () => {
  const { app } = await drawn(CALL, "a:hero/a:hero-rig");
  expect(node("a:hero")?.classList.contains("svelte-flow__node-whole")).toBe(true);
  expect(node("a:hero/a:hero-sheet")).not.toBeNull();
  expect(node("a:hero/a:hero-mesh")).toBeNull();
  expect(node("a:hero")?.getAttribute("aria-label")).toBe("hero: RED, minimized, 1 more part");
  // The sheet reaches the rig through the mesh the box hides, held by the mesh.
  const call = copies(CALL, ["a:hero"]);
  expect(copyEdges(CALL, call, PRECEDENCE.run).map(({ source, target, edge }) => [source, target, edge.light])).toEqual([
    ["a:lib", "a:hero/a:hero-sheet", "green"],
    ["a:hero/a:hero-sheet", "a:hero/a:hero-rig", "red"],
  ]);

  await fireEvent.click(button("Expand hero")!);
  await waitFor(() => expect(node("a:hero/a:hero-mesh")).not.toBeNull());
  expect(app.monitor.turnedOn(BRANCH)).toEqual(["a:hero"]);
  await fireEvent.click(button("Minimize hero")!);
  await waitFor(() => expect(node("a:hero/a:hero-mesh")).toBeNull());
  expect(app.monitor.turnedOn(BRANCH)).toEqual([]);
});
