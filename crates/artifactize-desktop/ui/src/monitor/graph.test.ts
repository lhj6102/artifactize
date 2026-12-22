// A known shape takes new lights by position, keeping its Artifacts and edges.
import { describe, expect, it } from "vitest";
import type { Shape } from "../ipc/client";
import { relight } from "./graph";

//   base ─┬─> app ──> site
//   lib  ─┘
const shape: Shape = {
  nodes: ["base", "lib", "app", "site"].map((name) => ({ id: `a:${name}`, name, light: "waiting", tally: null, note: null, parts: [], hidden: [] })),
  edges: [
    { source: "a:base", target: "a:app", light: "waiting" },
    { source: "a:lib", target: "a:app", light: "waiting" },
    { source: "a:app", target: "a:site", light: "waiting" },
  ],
};

describe("relight", () => {
  it("lights each node and edge with the light at its position, and changes nothing else", () => {
    const lit = relight(shape, { kind: "lights", notes: null, nodes: ["green", "red", "blocked", "waiting"], tallies: [null, null, null, null], edges: ["green", "red", "blocked"] });
    expect(lit.nodes.map((node) => [node.id, node.light])).toEqual([["a:base", "green"], ["a:lib", "red"], ["a:app", "blocked"], ["a:site", "waiting"]]);
    expect(lit.edges.map((edge) => [edge.source, edge.target, edge.light])).toEqual([
      ["a:base", "a:app", "green"],
      ["a:lib", "a:app", "red"],
      ["a:app", "a:site", "blocked"],
    ]);
    expect(shape.nodes.every((node) => node.light === "waiting")).toBe(true);
  });

  it("keeps the shape itself when no light changed", () => {
    expect(relight(shape, { kind: "lights", notes: null, nodes: shape.nodes.map((node) => node.light), tallies: shape.nodes.map(() => null), edges: shape.edges.map((edge) => edge.light) })).toBe(shape);
  });

  it("updates Current notes without replacing the shape", () => {
    const lit = relight(shape, {
      kind: "lights", notes: ["reused", "not checked", "waiting", "not checked"],
      nodes: shape.nodes.map((node) => node.light),
      tallies: shape.nodes.map((node) => node.tally),
      edges: shape.edges.map((edge) => edge.light),
    });
    expect(lit.nodes.map((node) => node.note)).toEqual(["reused", "not checked", "waiting", "not checked"]);
    expect(lit.nodes.map((node) => node.id)).toEqual(shape.nodes.map((node) => node.id));
  });

  it("counts each node's evals anew when only its tally changed", () => {
    const lit = relight(shape, {
      kind: "lights", notes: null,
      nodes: shape.nodes.map((node) => node.light),
      tallies: [null, null, { passed: 1, of: 2 }, null],
      edges: shape.edges.map((edge) => edge.light),
    });
    expect(lit).not.toBe(shape);
    expect(lit.nodes.map((node) => node.tally)).toEqual([null, null, { passed: 1, of: 2 }, null]);
    expect(lit.nodes[0]).toBe(shape.nodes[0]);
    expect(lit.edges).toBe(shape.edges);
  });
});
