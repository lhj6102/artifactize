// What the Code view of one Run holds while it is shown: the library's reading of the Run's
// code, lit by the newest snapshot, and what the person did in it.
import { createContext } from "svelte";
import { SvelteSet } from "svelte/reactivity";
import type { RunCode } from "../ipc/client";

export class CodeViewState {
  /** The newest reading; a Run's code never changes, only its lights. */
  code = $state.raw<RunCode | null>(null);
  /** Why the newest reading failed. */
  error = $state<string | null>(null);
  /** The folded folders of the explorer, by path. */
  readonly folded = new SvelteSet<string>();
  /** The macro eval line whose list of Artifacts is raised, by its key. */
  menu = $state<string | null>(null);
  /** Numbers the readings asked: only the newest answer shows. */
  reads = 0;
  /** The declaration last opened by a click on it: it is in view, so it is not scrolled to. */
  clicked: string | null = null;
}

export const [getCodeViewState, setCodeViewState] = createContext<CodeViewState>();
