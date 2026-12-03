// The controls around a graph belong to its workspace, not to the live graph's source.
import { tick } from "svelte";
import { SourceGraphState } from "./source-graph-state.svelte";
import type { Opened } from "./monitor-state.svelte";
import type { Source } from "../ipc/client";

export type Focus = "pane" | "main" | "detail";

export class GraphWorkspace {
  focus = $state<Focus>("pane");
  finding = $state(false);
  opened = $state.raw<Opened | null>(null);
  readonly graph = new SourceGraphState();
  readonly panes: { pane?: HTMLElement; main?: HTMLElement; detail?: HTMLElement; search?: HTMLInputElement } = $state({});
  /** The shown graph's way to bring an Artifact, by tree id, to the middle of the graph left of
   * the Detail, as opening what Find found does; lent by the graph while it is mounted. */
  bring: ((node: string) => void) | null = null;

  /** What an Artifact reference to `name` in the Detail of a source does, the source matched by
   * `same` (D-INS-13): `open` opens its Detail on its own tab, then the graph brings its node to
   * the middle, as Find does; `null` for an Artifact the shown graph does not draw. */
  reference(name: string, same: (source: Source) => boolean, open: (node: string) => void): (() => void) | null {
    const shown = this.graph.shown;
    const node = shown && same(shown.source) ? shown.graph.nodes.find((each) => each.name === name) : undefined;
    if (!node) return null;
    return () => {
      open(node.id);
      void tick().then(() => this.bring?.(node.id));
    };
  }
}
