// Definition and Source of the visible Artifact, requested independently. A request for
// the same place, name and declaration generation shares its pending response.
import { SvelteMap } from "svelte/reactivity";
import { call, commands, message, type BranchKey, type Commands, type DefinitionNode, type DefinitionSource } from "../ipc/client";
import { keyOf } from "./monitor-state.svelte";

type Answer<T> = T | { error: string };
/** Keep recent Details while bounding the Source text retained on a long browsing session. */
const RECENT = 32;

export class Definitions {
  constructor(readonly ipc: Commands = commands) {}

  readonly nodes = new SvelteMap<string, Answer<DefinitionNode>>();
  readonly sources = new SvelteMap<string, Answer<DefinitionSource>>();
  readonly #pending = new SvelteMap<string, Promise<void>>();

  key(branch: BranchKey, name: string, generation: number | null): string {
    return JSON.stringify([keyOf(branch), name, generation]);
  }

  node(branch: BranchKey, name: string, key: string): Promise<void> {
    return this.#read(`node:${key}`, key, this.nodes, () => call(this.ipc.definition(branch, name)));
  }

  source(branch: BranchKey, name: string, key: string): Promise<void> {
    return this.#read(`source:${key}`, key, this.sources, () => call(this.ipc.definitionSource(branch, name)));
  }

  #read<T>(pending: string, key: string, cache: SvelteMap<string, Answer<T>>, load: () => Promise<T>): Promise<void> {
    if (cache.has(key)) return Promise.resolve();
    const existing = this.#pending.get(pending);
    if (existing) return existing;
    const read = load().catch((failure: unknown) => ({ error: message(failure) })).then((answer) => {
      cache.set(key, answer);
      if (cache.size > RECENT) {
        const first = cache.keys().next().value;
        if (first !== undefined) cache.delete(first);
      }
    }).finally(() => this.#pending.delete(pending));
    this.#pending.set(pending, read);
    return read;
  }
}
