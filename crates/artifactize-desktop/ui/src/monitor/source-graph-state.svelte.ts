import { createContext } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { Shape, ShapeKey, Source } from "../ipc/client";
import type { Point } from "./graph";
import { layout } from "./layout";
import { layoutKeys, readPersistedLayout, topologyKey, writePersistedLayout } from "./layout-cache";

/** How many graphs' layouts are kept in memory. */
const KEPT = 8;

/** The graph shown: its source, the shape the backend named, its lit Artifacts and edges, the
 * wholes minimized on it, and where its layout put them. A new snapshot of the same shape only
 * relights it. */
export type Shown = { source: Source; shape: ShapeKey; graph: Shape; minimized: readonly string[]; positions: Map<string, Point> };

export class SourceGraphState {
  shown = $state.raw<Shown | null>(null);
  error = $state<string | null>(null);
  /** The snapshot's or scan's revision the graph shown was read at; -1 before one shows. */
  drawn = $state(-1);
  /** The key of the source read last: what is shown, its error and its revision drawn are of
   * that source alone. */
  source = $state<string | null>(null);
  /** Each read of the graph; only the newest one may show what it read. */
  reads = 0;
  /** Layouts keyed by structural topology and minimized wholes, shared across Runs and Current
   * scans with identical shapes; returning to any matching topology reuses its positions. */
  readonly #layouts = new SvelteMap<string, Promise<Map<string, Point>>>();

  positions(_source: Source, _shape: ShapeKey, graph: Shape, minimized: readonly string[]): Promise<Map<string, Point>> {
    const id = topologyKey(graph, minimized);
    let laid = this.#layouts.get(id);
    if (!laid) {
      const expected = layoutKeys(graph, minimized);
      const persisted = readPersistedLayout(id, expected);
      if (persisted) {
        laid = Promise.resolve(persisted);
      } else {
        laid = layout(graph, minimized).then((positions) => {
          writePersistedLayout(id, expected.length, positions);
          return positions;
        });
        laid.catch(() => this.#layouts.delete(id));
      }
      this.#layouts.set(id, laid);
      // Forget the oldest beyond a few graphs.
      for (const old of [...this.#layouts.keys()].slice(0, Math.max(this.#layouts.size - KEPT, 0))) {
        this.#layouts.delete(old);
      }
    }
    return laid;
  }
}

export const [getSourceGraphState, setSourceGraphState] = createContext<SourceGraphState>();
