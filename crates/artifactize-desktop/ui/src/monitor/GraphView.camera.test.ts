// The public camera-command seam: the viewport the graph asks Svelte Flow for, read against its
// canvas as a 1440×872 window lays it out. The graph's first view shows it whole; from then on
// only the person moves the camera. The Detail is docked over the canvas and takes no part: Fit View
// fits the whole graph into the whole canvas, a Detail open or not. Opening what the find field
// found is the one exception the person asks for: it brings that Artifact to the middle of the
// graph left of the Detail.
import { renderHosted } from "../test-host";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { tick } from "svelte";
import type { Viewport } from "@xyflow/svelte";
import type { Finding, Graph, Shape } from "../ipc/client";
import SourceGraph from "./SourceGraph.svelte";

/** A layered Run: `publish` is the right-most column, where the Detail docks. */
const PLACED: Record<string, { x: number; y: number }> = {
  docs: { x: 0, y: 0 }, release: { x: 0, y: 84 }, ship: { x: 248, y: 84 },
  site: { x: 496, y: 0 }, notes: { x: 496, y: 168 }, publish: { x: 744, y: 84 },
};
const SIZE = { width: 168, height: 44 };

const camera = vi.hoisted(() => ({ fitView: vi.fn(), setViewport: vi.fn(), setCenter: vi.fn(), getViewport: vi.fn() }));
vi.mock("@xyflow/svelte", async (original) => {
  const flow = await original<typeof import("@xyflow/svelte")>();
  return {
    ...flow,
    useSvelteFlow: () => ({ ...flow.useSvelteFlow(), ...camera }),
  };
});
vi.mock("./layout", () => ({
  NODE: { width: 168, height: 44 },
  layout: async () => new Map(Object.entries(PLACED).map(([name, at]) => [`a:${name}`, at])),
}));

/** A box as getBoundingClientRect gives it. */
const box = (left: number, top: number, width: number, height: number) =>
  ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) }) as DOMRect;
/** At 1440×872: the graph's canvas right of the Pane, under the Run's headline. */
const CANVAS = box(346, 110, 1094, 762);
/** The margin a popped-out Detail keeps from the graph area's top, right and bottom (--editor-gap). */
const GAP = 8;
/** Where the Detail at its default width pops out: GAP in from the graph area's right edge, from
 * under its header to above the bar. */
const DETAIL = box(1440 - GAP - 503, 42 + GAP, 503, 830 - 2 * GAP);

/** The camera Svelte Flow would hold: the last viewport asked for, or one the person set. */
let viewport: Viewport = { x: 0, y: 0, zoom: 1 };
/** Every ResizeObserver the graph made, with what it observes, until it disconnects. */
let observers: { callback: ResizeObserverCallback; observed: Element[]; live: boolean }[] = [];

beforeAll(() => {
  window.matchMedia ??= ((query: string) => ({
    matches: false, media: query, onchange: null,
    addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
  globalThis.DOMMatrixReadOnly ??= class {
    m22 = 1;
  } as unknown as typeof DOMMatrixReadOnly;
});

beforeEach(() => {
  observers = [];
  vi.stubGlobal("ResizeObserver", class {
    readonly entry = { callback: (() => {}) as ResizeObserverCallback, observed: [] as Element[], live: true };
    constructor(callback: ResizeObserverCallback) {
      this.entry.callback = callback;
      observers.push(this.entry);
    }
    observe(target: Element) {
      this.entry.observed.push(target);
    }
    disconnect() {
      this.entry.live = false;
    }
    unobserve() {}
  });
  viewport = { x: 0, y: 0, zoom: 1 };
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
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** Lay out the canvas and report every size change. */
function layOut(canvas: HTMLElement, width: number, height: number, at: DOMRect, notify = true) {
  Object.defineProperty(canvas, "clientWidth", { configurable: true, value: width });
  Object.defineProperty(canvas, "clientHeight", { configurable: true, value: height });
  canvas.getBoundingClientRect = () => at;
  if (notify) for (const observer of observers.filter((each) => each.live)) observer.callback([], {} as ResizeObserver);
}

/** Where the Artifact `name` shows in the window under the camera's viewport. */
function onScreen(name: string) {
  const { x, y } = PLACED[name];
  const left = CANVAS.left + x * viewport.zoom + viewport.x;
  const top = CANVAS.top + y * viewport.zoom + viewport.y;
  return { left, top, right: left + SIZE.width * viewport.zoom, bottom: top + SIZE.height * viewport.zoom };
}
const within = (name: string, right: number) => {
  const at = onScreen(name);
  return at.left >= CANVAS.left && at.right <= right && at.top >= CANVAS.top && at.bottom <= CANVAS.bottom;
};

/** Run A's graph as the backend first serves it: its whole shape. */
const served = (shape: Shape): Graph => ({ source: { kind: "run", run: "run-a" }, shape: 1, update: { kind: "shape", ...shape } });

/** The Run's graph drawn and laid out; `find` answers the find field, given the text. */
async function drawn(find: (text: string) => Finding = () => ({ found: [], more: 0 }), notify = true) {
  const graph = served({
    nodes: Object.keys(PLACED).map((name) => ({ id: `a:${name}`, name, light: "green" as const, tally: null, note: null, parts: [], hidden: [] })),
    edges: [{ source: "a:release", target: "a:ship", light: "green" }],
  });
  mockIPC((command, payload) => {
    if (command === "graph") return graph;
    if (command === "find") return find((payload as { text: string }).text);
    return null;
  });
  const onopen = vi.fn();
  const shown = renderHosted(SourceGraph, { source: { kind: "run", run: "run-a" }, revision: 1, onopen, onclose: vi.fn() });
  await screen.findByLabelText("publish: GREEN");
  const canvas = document.querySelector<HTMLElement>(".canvas")!;
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS, notify);
  await tick();
  return { ...shown, canvas, onopen };
}

/** What `publish` matches: the Artifact itself, then its eval `reads`, and three more. */
const PUBLISH: Finding = {
  found: [
    { node: "a:publish", tab: null, artifact: "publish", eval: null, glyph: "✓", tone: "green" },
    { node: "a:publish", tab: "e:publish/reads", artifact: "publish", eval: "reads", glyph: "✗", tone: "red" },
  ],
  more: 3,
};

/** Open the find field as Ctrl+F does, and type `text` into it. */
async function typeFind(app: ReturnType<typeof renderHosted>["app"], text: string) {
  app.monitor.finding = true;
  const field = await screen.findByRole("combobox", { name: "Find in the graph" });
  expect(document.activeElement).toBe(field);
  await fireEvent.input(field, { target: { value: text } });
  return field;
}

it("shows the whole graph first, then leaves the camera as the Detail opens, changes width and closes", async () => {
  const { rerender, canvas } = await drawn();
  const names = Object.keys(PLACED);
  // Without a Detail the whole graph fills the canvas, publish where the Detail docks.
  expect(names.every((name) => within(name, CANVAS.right))).toBe(true);
  expect(onScreen("publish").right).toBeGreaterThan(DETAIL.left);
  const first = viewport;
  camera.setViewport.mockClear();

  // Opening publish's Detail, a new snapshot and closing it move nothing; the canvas keeps its
  // size under the docked Detail.
  await rerender({ opened: "a:publish" });
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  // The new snapshot relights publish: once it shows, it has been drawn.
  mockIPC((command) => (command === "graph"
    ? served({
      nodes: Object.keys(PLACED).map((name) => ({ id: `a:${name}`, name, light: name === "publish" ? "red" as const : "green" as const, tally: null, note: null, parts: [], hidden: [] })),
      edges: [{ source: "a:release", target: "a:ship", light: "green" }],
    })
    : null));
  await rerender({ revision: 2 });
  await screen.findByLabelText("publish: RED");
  await rerender({ opened: null });
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  expect(camera.setViewport).not.toHaveBeenCalled();
  expect(viewport).toEqual(first);
});

it("keeps a camera the person moved, and fits the whole graph into the whole canvas only on Fit View", async () => {
  const { rerender, canvas } = await drawn();
  const first = viewport;
  // The person zoomed in towards the right: publish lies where the Detail docks.
  viewport = { x: -300, y: 40, zoom: 1.5 };
  const moved = viewport;
  camera.setViewport.mockClear();
  await rerender({ opened: "a:publish" });
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  // A neighbour opened from the Detail, out of view to the left, stays out of view.
  await rerender({ opened: "a:docs" });
  expect(camera.setViewport).not.toHaveBeenCalled();
  expect(viewport).toEqual(moved);
  expect(within("publish", DETAIL.left)).toBe(false);

  // Fit View, the person's own, shows every Artifact in the canvas, the same with the Detail
  // open as without: publish lies under the docked Detail again.
  screen.getByRole("button", { name: "Fit" }).click();
  expect(Object.keys(PLACED).filter((name) => !within(name, CANVAS.right))).toEqual([]);
  expect(viewport).toEqual(first);
  expect(onScreen("publish").right).toBeGreaterThan(DETAIL.left);
});

it("fits a graph drawn in a hidden screen once its canvas first has a size", async () => {
  const graph = served({ nodes: [{ id: "a:docs", name: "docs", light: "green", tally: null, note: null, parts: [], hidden: [] }], edges: [] });
  mockIPC((command) => command === "graph" ? graph : null);
  renderHosted(SourceGraph, { source: { kind: "run", run: "run-a" }, revision: 1, onopen: vi.fn(), onclose: vi.fn() });
  await screen.findByLabelText("docs: GREEN");
  const canvas = document.querySelector<HTMLElement>(".canvas")!;
  // Drawn hidden: the canvas had no size, so nothing was fitted yet.
  layOut(canvas, 0, 0, box(0, 0, 0, 0));
  expect(camera.setViewport).not.toHaveBeenCalled();
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  expect(camera.setViewport).toHaveBeenCalledOnce();
  expect(within("docs", CANVAS.right)).toBe(true);
});

it("finds Artifacts and evals by name and brings the opened one to the middle of the graph left of the Detail", async () => {
  const asked: string[] = [];
  const { app, onopen } = await drawn((text) => (asked.push(text), text === "pub" ? PUBLISH : { found: [], more: 0 }));
  // The Detail of another Artifact is open, docked right.
  const detail = document.createElement("div");
  detail.tabIndex = -1;
  detail.getBoundingClientRect = () => DETAIL;
  fixtureElements.push(detail);
  document.body.append(detail);
  app.monitor.panes.detail = detail;
  // The person zoomed far out: names are too small to read.
  viewport = { x: 20, y: 30, zoom: 0.2 };
  camera.setViewport.mockClear();

  const field = await typeFind(app, "pub");
  const options = await screen.findAllByRole("option");
  expect(asked).toEqual(["pub"]);
  expect(options.map((option) => option.textContent)).toEqual(["publish", "publish / reads"]);
  // Each led by its verdict's icon in its colour, not a font's character.
  expect(options.map((option) => option.querySelector(".glyph svg") !== null)).toEqual([true, true]);
  expect(screen.getByRole("status").textContent?.trim()).toBe("3 more match.");
  // ↓ twice chooses the eval; Enter opens its Artifact's Detail on that eval's tab.
  await fireEvent.keyDown(field, { key: "ArrowDown" });
  await fireEvent.keyDown(field, { key: "ArrowDown" });
  expect(options[1].getAttribute("aria-selected")).toBe("true");
  await fireEvent.keyDown(field, { key: "Enter" });
  expect(onopen).toHaveBeenCalledExactlyOnceWith("a:publish", "e:publish/reads");
  await vi.waitFor(() => expect(camera.setViewport).toHaveBeenCalledOnce());
  expect(app.monitor.finding).toBe(false);
  expect(screen.queryByRole("combobox", { name: "Find in the graph" })).toBeNull();
  // publish now sits in the middle of the graph left of the Detail, zoomed in to read its name.
  expect(viewport.zoom).toBe(0.75);
  const at = onScreen("publish");
  expect((at.left + at.right) / 2).toBeCloseTo((CANVAS.left + DETAIL.left) / 2);
  // Vertically in the middle of the protected view, below the status line's 32px.
  expect((at.top + at.bottom) / 2).toBeCloseTo(CANVAS.top + 32 + (CANVAS.height - 32) / 2);
  expect(document.activeElement).toBe(detail);
  detail.remove();
});

it("keeps a found Artifact in the middle left of the Detail as the Detail settles to its width, until the camera moves", async () => {
  const DOCS: Finding = { found: [{ node: "a:docs", tab: null, artifact: "docs", eval: null, glyph: "✓", tone: "green" }], more: 0 };
  const { app, canvas, rerender, onopen } = await drawn(() => DOCS);
  // The Detail opens narrower first, then takes its width.
  let docked = box(1440 - GAP - 242, 42 + GAP, 242, 830 - 2 * GAP);
  const detail = document.createElement("div");
  detail.tabIndex = -1;
  detail.getBoundingClientRect = () => docked;
  fixtureElements.push(detail);
  document.body.append(detail);
  app.monitor.panes.detail = detail;
  onopen.mockImplementation((id: string) => void rerender({ opened: id }));
  const field = await typeFind(app, "do");
  await screen.findAllByRole("option");
  await fireEvent.keyDown(field, { key: "Enter" });
  expect(onopen).toHaveBeenCalledExactlyOnceWith("a:docs", null);
  await vi.waitFor(() => expect(camera.setViewport).toHaveBeenCalled());
  await tick();
  const middle = (name: string) => (onScreen(name).left + onScreen(name).right) / 2;
  expect(middle("docs")).toBeCloseTo((CANVAS.left + docked.left) / 2);

  // The Detail reaches its width: docs follows the middle of what shows left of it.
  docked = DETAIL;
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  expect(middle("docs")).toBeCloseTo((CANVAS.left + DETAIL.left) / 2);
  expect((onScreen("docs").top + onScreen("docs").bottom) / 2).toBeCloseTo(CANVAS.top + 32 + (CANVAS.height - 32) / 2);

  // Once the person moved the camera, a Detail changing width leaves it where they put it.
  viewport = { x: viewport.x - 120, y: viewport.y, zoom: viewport.zoom };
  const moved = viewport;
  camera.setViewport.mockClear();
  docked = box(1440 - GAP - 340, 42 + GAP, 340, 830 - 2 * GAP);
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  docked = DETAIL;
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  expect(camera.setViewport).not.toHaveBeenCalled();
  expect(viewport).toEqual(moved);
});

it("does not let the first size notification displace a found Artifact", async () => {
  const { app, canvas, rerender, onopen } = await drawn(() => PUBLISH, false);
  const dock = document.createElement("div");
  dock.getBoundingClientRect = () => DETAIL;
  fixtureElements.push(dock);
  document.body.append(dock);
  app.monitor.panes.detail = dock;
  onopen.mockImplementation((id: string) => void rerender({ opened: id }));
  await typeFind(app, "pub");
  const [own] = await screen.findAllByRole("option");
  await fireEvent.click(own);
  expect(onopen).toHaveBeenCalledExactlyOnceWith("a:publish", null);
  // The graph had a box when Find opened the Detail, but its size observer has not reported yet.
  layOut(canvas, CANVAS.width, CANVAS.height, CANVAS);
  const at = onScreen("publish");
  expect((at.left + at.right) / 2).toBeCloseTo((CANVAS.left + DETAIL.left) / 2);
  expect((at.top + at.bottom) / 2).toBeCloseTo(CANVAS.top + 32 + (CANVAS.height - 32) / 2);
});

it("opens a found Artifact on its own tab with a click, keeping a zoom that reads", async () => {
  const { app, onopen } = await drawn(() => PUBLISH);
  viewport = { x: 0, y: 0, zoom: 1.5 };
  camera.setViewport.mockClear();
  await typeFind(app, "pub");
  const [own] = await screen.findAllByRole("option");
  // Pressing keeps the keyboard in the field and opens nothing; the click opens.
  expect(await fireEvent.mouseDown(own)).toBe(false);
  expect(onopen).not.toHaveBeenCalled();
  await fireEvent.click(own);
  expect(onopen).toHaveBeenCalledExactlyOnceWith("a:publish", null);
  await vi.waitFor(() => expect(camera.setViewport).toHaveBeenCalledOnce());
  // No Detail docked: the whole canvas is the graph's middle.
  expect(viewport.zoom).toBe(1.5);
  const at = onScreen("publish");
  expect((at.left + at.right) / 2).toBeCloseTo(CANVAS.left + CANVAS.width / 2);
});

it("lists the branch's favorites with nothing typed, opens one as found, and says how to star one when none is", async () => {
  const branch = { kind: "folder" as const, path: "/work/app" };
  let starred: Finding = { found: [], more: 0 };
  const asked: unknown[] = [];
  const graph = served({ nodes: [{ id: "a:publish", name: "publish", light: "green", tally: null, note: null, parts: [], hidden: [] }], edges: [] });
  mockIPC((command, payload) => {
    if (command === "graph") return graph;
    if (command === "favorites") return (asked.push(payload), starred);
    return null;
  });
  const onopen = vi.fn();
  const { app } = renderHosted(SourceGraph, { source: { kind: "run", run: "run-a" }, branch, revision: 1, onopen, onclose: vi.fn() });
  await screen.findByLabelText("publish: GREEN");
  // The keys are Help's: nothing on the graph teaches them.
  expect(document.querySelector(".graph kbd")).toBeNull();

  // None starred yet: the field says how to star one.
  app.monitor.finding = true;
  let field = await screen.findByRole("combobox", { name: "Find in the graph" });
  expect((await screen.findByRole("status")).textContent?.trim()).toBe("No favorites here yet: star an Artifact with the star beside its Detail's title.");
  expect(asked).toEqual([{ source: { kind: "run", run: "run-a" }, branch }]);
  await fireEvent.keyDown(field, { key: "Escape" });

  // Starred: listed as found, and Enter opens the first as a found Artifact opens.
  starred = { found: [PUBLISH.found[0]], more: 0 };
  app.monitor.finding = true;
  field = await screen.findByRole("combobox", { name: "Find in the graph" });
  const list = await screen.findByRole("listbox", { name: "Favorites" });
  expect([...list.querySelectorAll("[role=option]")].map((option) => option.textContent)).toEqual(["publish"]);
  await fireEvent.keyDown(field, { key: "Enter" });
  expect(onopen).toHaveBeenCalledExactlyOnceWith("a:publish", null);
  expect(app.monitor.finding).toBe(false);
});

it("says when nothing matches, and Esc closes the field leaving the graph and focus as they were", async () => {
  const { app, onopen } = await drawn();
  const before = document.createElement("button");
  fixtureElements.push(before);
  document.body.append(before);
  before.focus();
  const kept = viewport;
  camera.setViewport.mockClear();
  const field = await typeFind(app, "nothing");
  expect((await screen.findByRole("status")).textContent?.trim()).toBe("No Artifact or eval matches.");
  expect(screen.queryAllByRole("option")).toEqual([]);
  await fireEvent.keyDown(field, { key: "Escape" });
  expect(app.monitor.finding).toBe(false);
  expect(screen.queryByRole("combobox", { name: "Find in the graph" })).toBeNull();
  expect(document.activeElement).toBe(before);
  expect(onopen).not.toHaveBeenCalled();
  expect(camera.setViewport).not.toHaveBeenCalled();
  expect(viewport).toEqual(kept);
  before.remove();
});

it("keeps fitted, zoomed and found Artifacts out of the status line's room and a floating chat's band", async () => {
  // Chat's composer and reply card float over the canvas's bottom: 210px with the card unfolded.
  const BAND = 210;
  const [top, bottom] = [CANVAS.top + 32, CANVAS.bottom - BAND];
  const { app, rerender } = await drawn(() => PUBLISH);
  await rerender({ bottom: BAND });
  // Fit View fits every Artifact into the protected view.
  viewport = { x: 0, y: 600, zoom: 1 };
  screen.getByRole("button", { name: "Fit" }).click();
  for (const name of Object.keys(PLACED)) {
    const at = onScreen(name);
    expect(at.top).toBeGreaterThanOrEqual(top - 0.5);
    expect(at.bottom).toBeLessThanOrEqual(bottom + 0.5);
  }
  // Zoom in keeps the point at the protected view's centre where it was.
  const centre = { x: CANVAS.width / 2, y: 32 + (CANVAS.height - 32 - BAND) / 2 };
  const before = viewport;
  const under = { x: (centre.x - before.x) / before.zoom, y: (centre.y - before.y) / before.zoom };
  screen.getByRole("button", { name: "Zoom in" }).click();
  expect(viewport.zoom).toBeGreaterThan(before.zoom);
  expect(under.x * viewport.zoom + viewport.x).toBeCloseTo(centre.x);
  expect(under.y * viewport.zoom + viewport.y).toBeCloseTo(centre.y);
  // A found Artifact comes to the middle of the protected view, never under the band.
  viewport = { x: 0, y: -400, zoom: 0.2 };
  camera.setViewport.mockClear();
  const field = await typeFind(app, "pub");
  await screen.findAllByRole("option");
  await fireEvent.keyDown(field, { key: "ArrowDown" });
  await fireEvent.keyDown(field, { key: "Enter" });
  await vi.waitFor(() => expect(camera.setViewport).toHaveBeenCalledOnce());
  const at = onScreen("publish");
  expect((at.top + at.bottom) / 2).toBeCloseTo((top + bottom) / 2);
  expect(at.bottom).toBeLessThanOrEqual(bottom);
});
