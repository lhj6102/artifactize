import { afterEach, describe, expect, it, vi } from "vitest";
import type { Shape } from "../ipc/client";
import { layoutKeys, readPersistedLayout, topologyKey, writePersistedLayout } from "./layout-cache";
import { SourceGraphState } from "./source-graph-state.svelte";

const layoutMock = vi.hoisted(() => vi.fn());
vi.mock("./layout", () => ({ NODE: { width: 168, height: 44 }, layout: layoutMock }));

function bigShape(count: number, light: "green" | "red" = "green"): Shape {
  const nodes = Array.from({ length: count }, (_, i) => ({
    id: `a:n${i}`,
    name: `n${i}`,
    light,
    tally: null,
    note: null,
    parts: [],
    hidden: [],
  }));
  const edges = Array.from({ length: count - 1 }, (_, i) => ({
    source: `a:n${i}`,
    target: `a:n${i + 1}`,
    light,
  }));
  return { nodes, edges };
}

afterEach(() => {
  localStorage.clear();
  layoutMock.mockReset();
});

describe("layout-cache", () => {
  it("produces the same topologyKey across verdict/light changes and differs when structure changes", () => {
    const a = bigShape(30, "green");
    const b = bigShape(30, "red");
    expect(topologyKey(a, [])).toBe(topologyKey(b, []));

    const c = bigShape(31, "green");
    expect(topologyKey(c, [])).not.toBe(topologyKey(a, []));
  });

  it("shares layout across different Runs/Currents with identical topology and persists large layouts", async () => {
    const shape = bigShape(28, "green");
    layoutMock.mockImplementation(async (g: Shape) => new Map(g.nodes.map((n, i) => [n.id, { x: i * 100, y: 0 }])));

    const state1 = new SourceGraphState();
    await state1.positions({ kind: "run", run: "run-1" }, 1, shape, []);
    await state1.positions({ kind: "run", run: "run-2" }, 2, bigShape(28, "red"), []);
    expect(layoutMock).toHaveBeenCalledTimes(1);

    // A fresh SourceGraphState (simulating app restart) reads the persisted layout without calling ELK.
    const state2 = new SourceGraphState();
    const restored = await state2.positions({ kind: "run", run: "run-3" }, 3, shape, []);
    expect(layoutMock).toHaveBeenCalledTimes(1);
    expect(restored.get("a:n0")).toEqual({ x: 0, y: 0 });
    expect(restored.get("a:n27")).toEqual({ x: 2700, y: 0 });
  });

  it("rejects corrupted or mismatched persisted layouts and evicts LRU beyond cap", () => {
    const shape = bigShape(24);
    const key = topologyKey(shape, []);
    const expected = layoutKeys(shape, []);
    // Mismatched coordinate set
    localStorage.setItem("artifactize:graph-layout:v1", JSON.stringify([[key, [["a:wrong", 1, 2]]]]));
    expect(readPersistedLayout(key, expected)).toBeNull();

    // Write 14 distinct keys; only newest 12 survive
    for (let k = 0; k < 14; k += 1) {
      const s = bigShape(24 + k);
      const tk = topologyKey(s, []);
      const exp = layoutKeys(s, []);
      writePersistedLayout(tk, exp.length, new Map(exp.map((id, idx) => [id, { x: idx, y: k }])));
    }
    const oldest = bigShape(24);
    expect(readPersistedLayout(topologyKey(oldest, []), layoutKeys(oldest, []))).toBeNull();
    const newest = bigShape(37);
    expect(readPersistedLayout(topologyKey(newest, []), layoutKeys(newest, []))).not.toBeNull();
  });
});
