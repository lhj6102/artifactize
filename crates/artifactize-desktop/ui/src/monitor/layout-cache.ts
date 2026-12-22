// Deterministic topology cache for laid-out graphs, shared across Runs and Current scans with
// identical Artifact, part, edge, and minimized-whole structure, and persisted across app
// restarts in localStorage so returning to a project skips cold ELK layout work.
import type { Shape } from "../ipc/client";
import type { Point } from "./graph";
import { copies, folded } from "./parts";

/** Persist only graphs at or above this node count; smaller graphs lay out in a few milliseconds. */
const PERSIST_MIN_NODES = 24;
/** Maximum topology layouts retained in localStorage; covers active projects and minimized states. */
const PERSISTED_LAYOUTS = 12;
/** Storage key versioned by serialized entry format. */
const STORAGE_KEY = "artifactize:graph-layout:v1";

type PersistedEntry = [string, [string, number, number][]];

/** Update two independent 32-bit FNV-1a accumulators with a length-prefixed string. */
function hashString(a: number, b: number, value: string): [number, number] {
  const PRIME_A = 0x01000193;
  const PRIME_B = 0x01000193;
  a = Math.imul(a ^ value.length, PRIME_A) >>> 0;
  b = Math.imul(b ^ (value.length + 0x9e3779b9), PRIME_B) >>> 0;
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    a = Math.imul(a ^ code, PRIME_A) >>> 0;
    b = Math.imul(b ^ ((code << 3) | (code >>> 13)), PRIME_B) >>> 0;
  }
  return [a, b];
}

/** Deterministic key over a graph's layout-affecting structure (node IDs, parts, edges, and
 * minimized wholes), ignoring lights, tallies, notes, and Run/Current source identity. */
export function topologyKey(graph: Shape, minimized: readonly string[]): string {
  let a = 0x811c9dc5;
  let b = 0x811c9dc5 ^ 0x517cc1b7;
  const whole = folded(graph, minimized);
  for (const node of graph.nodes) {
    [a, b] = hashString(a, b, `n:${node.id}`);
    for (const part of node.parts) {
      [a, b] = hashString(a, b, `p:${part}`);
    }
    for (const part of node.hidden) {
      [a, b] = hashString(a, b, `h:${part}`);
    }
  }
  for (const edge of graph.edges) {
    [a, b] = hashString(a, b, `e:${edge.source}>${edge.target}`);
  }
  for (const id of whole) {
    [a, b] = hashString(a, b, `m:${id}`);
  }
  return `${graph.nodes.length}:${graph.edges.length}:${whole.length}:${a.toString(16).padStart(8, "0")}${b.toString(16).padStart(8, "0")}`;
}

/** Keys of leaf copies whose coordinates `layout()` is expected to produce for `(graph, minimized)`. */
export function layoutKeys(graph: Shape, minimized: readonly string[]): string[] {
  return copies(graph, minimized)
    .filter((copy) => copy.parts.length === 0)
    .map((copy) => copy.key);
}

function readEntries(): PersistedEntry[] {
  try {
    const raw = globalThis.localStorage?.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is PersistedEntry =>
        Array.isArray(item) &&
        item.length === 2 &&
        typeof item[0] === "string" &&
        Array.isArray(item[1]),
    );
  } catch {
    return [];
  }
}

function writeEntries(entries: PersistedEntry[]): void {
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify(entries.slice(-PERSISTED_LAYOUTS)));
  } catch {
    // Storage quota or restricted contexts simply fall back to computing the layout.
  }
}

/** Read a persisted layout matching `key` and containing finite coordinates for every key in `expected`. */
export function readPersistedLayout(key: string, expected: readonly string[]): Map<string, Point> | null {
  if (expected.length < PERSIST_MIN_NODES) return null;
  const entries = readEntries();
  const index = entries.findIndex(([entryKey]) => entryKey === key);
  if (index === -1) return null;
  const coords = entries[index][1];
  if (coords.length !== expected.length) return null;
  const map = new Map<string, Point>();
  for (const row of coords) {
    if (
      !Array.isArray(row) ||
      row.length !== 3 ||
      typeof row[0] !== "string" ||
      typeof row[1] !== "number" ||
      typeof row[2] !== "number" ||
      !Number.isFinite(row[1]) ||
      !Number.isFinite(row[2])
    ) {
      return null;
    }
    map.set(row[0], { x: row[1], y: row[2] });
  }
  for (const required of expected) {
    if (!map.has(required)) return null;
  }
  if (index !== entries.length - 1) {
    const [hit] = entries.splice(index, 1);
    entries.push(hit);
    writeEntries(entries);
  }
  return map;
}

/** Persist `positions` under `key` when the graph is large enough to benefit across restarts. */
export function writePersistedLayout(key: string, expectedCount: number, positions: Map<string, Point>): void {
  if (expectedCount < PERSIST_MIN_NODES || positions.size !== expectedCount) return;
  const serialized: [string, number, number][] = [];
  for (const [nodeKey, point] of positions) {
    if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return;
    serialized.push([nodeKey, point.x, point.y]);
  }
  const entries = readEntries().filter(([entryKey]) => entryKey !== key);
  entries.push([key, serialized]);
  writeEntries(entries);
}
