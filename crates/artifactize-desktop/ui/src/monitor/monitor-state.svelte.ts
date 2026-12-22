// What Verify holds of its own: where focus is, the Pane's selected entry, what the Main area
// shows, the open Detail with its tab and width, whether the notice shows in full, and the
// wholes turned on each branch's graphs. One owner, kept in the AppState; the snapshot it
// shows is the Browse.
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import type { BranchKey, Chip, Source } from "../ipc/client";
import { GraphWorkspace } from "./graph-workspace.svelte";
export type { Focus } from "./graph-workspace.svelte";

/** The Pane's selected entry: a branch, or one entry of an expanded branch's timeline (a Run by
 * its ID). */
export type Entry = { kind: "branch"; branch: BranchKey } | { kind: "chip"; branch: BranchKey; chip: string };

/** What the Main area shows. */
export type Shown = { kind: "none" } | { kind: "run"; branch: BranchKey; run: string } | { kind: "branch"; branch: BranchKey };

/** An open Detail: an Artifact (or the Run itself) of a Run or a Current, its shown tab, an
 * eval of that Artifact or `null` for the Artifact's own, and the Human request whose review
 * that tab shows, once its Detail arrived. */
/** A Run's two views (J-RUN-CODE). */
export type RunViewName = "graph" | "code";

export type Opened ={ source: Source; node: string; tab: string | null; request?: string };

type KeysOf<T> = T extends unknown ? keyof T : never;
/** Every field of a branch and a source, in the one order `keyOf` writes them. */
const FIELDS = Object.keys({ kind: 0, run: 0, branch: 0, common: 0, path: 0 } satisfies Record<KeysOf<BranchKey | Source>, 0>);

/** One text for a branch or a source: they compare by it, whichever order the transport (the
 * desktop's or the browser's) or the view that made one wrote its fields in. */
export const keyOf = (value: BranchKey | Source): string => JSON.stringify(value, FIELDS);

/** A timeline entry's name among its branch's: a Run's ID. */
export const chipKey = (chip: Chip): string => chip.id;

/** One text for an entry: the selection compares by it. */
export function entryKey(entry: Entry | null): string | null {
  if (entry === null) return null;
  return entry.kind === "branch" ? keyOf(entry.branch) : `${keyOf(entry.branch)} ${entry.chip}`;
}

/** The graph source a shown Run reads from. */
export function sourceOf(shown: Shown): Source | null {
  if (shown.kind === "run") return { kind: "run", run: shown.run };
  return null;
}

export class MonitorState extends GraphWorkspace {
  selected = $state.raw<Entry | null>(null);
  /** The branches expanded to their timelines, by key; any number, for this window. */
  readonly expanded = new SvelteSet<string>();
  shown = $state.raw<Shown>({ kind: "none" });
  /** Settings show in the Main area over what it showed before. */
  settings = $state(false);
  runRead = $state.raw<{ id: string; phase: "loading" | "unreadable" } | null>(null);
  /** The notice shows in full rather than cut to one line. */
  noticeOpen = $state(false);
  /** What the launch asked for was opened: only the first snapshot opens it. */
  started = $state(false);
  /** The wholes the person turned on each branch's graphs, its Runs' and its Current, by the
   * branch's key: a graph's call is minimized at first and expanded once turned, any other whole
   * the other way round (parts.ts). Their tree ids, kept while the app runs. */
  readonly turned = new SvelteMap<string, readonly string[]>();
  /** The view each Run was left in, by its ID, while the app runs; Graph until Code is chosen. */
  readonly views = new SvelteMap<string, RunViewName>();

  /** The view Run `run` shows. */
  viewOf(run: string): RunViewName {
    return this.views.get(run) ?? "graph";
  }

  /** The wholes turned on `branch`'s graphs. */
  turnedOn(branch: BranchKey): readonly string[] {
    return this.turned.get(keyOf(branch)) ?? NONE;
  }

  /** Turn the whole `id` on `branch`'s graphs, or leave it as it is at first. */
  turn(branch: BranchKey, id: string, turned: boolean) {
    // A new list, never changed: a graph laid out for the one before keeps it.
    const others = this.turnedOn(branch).filter((each) => each !== id);
    this.turned.set(keyOf(branch), turned ? [...others, id] : others);
  }
}

/** No whole turned. */
const NONE: readonly string[] = [];
