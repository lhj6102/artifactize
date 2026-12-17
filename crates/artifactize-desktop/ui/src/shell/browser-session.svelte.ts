import { createContext } from "svelte";
import { connect, pair, session } from "./transport";

/** Gate the whole page, including viewer tabs, on the local runtime's session. The pairing
 * code goes straight from the field into one POST; it is not state, history or a URL. */
export class Browser {
  ready = $state(false);
  path = $state<string | null>(null);
  error = $state<string | null>(null);
  busy = $state(false);
  offline = $state(false);
  #disconnect?: () => void;
  #disposed = false;

  async check(code?: string): Promise<void> {
    if (this.busy || this.#disposed) return;
    this.busy = true;
    this.error = null;
    this.#disconnect?.();
    this.ready = false;
    try {
      if (code !== undefined) await pair(code);
      const result = await session();
      if (this.#disposed) return;
      if (!result.paired) {
        this.path = result.codeFile;
        if (code !== undefined) this.error = "Allow cookies for this local page, then try again.";
        return;
      }
      this.path = null;
      this.#disconnect = connect(() => void this.check(), (lost) => (this.offline = lost));
      this.ready = true;
    } catch (error) {
      this.error = error instanceof Error ? error.message : String(error);
    } finally {
      this.busy = false;
    }
  }

  close() {
    this.#disposed = true;
    this.#disconnect?.();
  }
}

export const [getBrowser, setBrowser] = createContext<Browser>();
