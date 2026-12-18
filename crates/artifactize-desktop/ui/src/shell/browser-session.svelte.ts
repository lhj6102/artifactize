import { createContext } from "svelte";
import { connect } from "./transport";

/** The page's connection to the local runtime. A link opens its Run or review at once, with
 * nothing to sign in to; only whether the event stream is connected belongs to the page. */
export class Browser {
  offline = $state(false);
  #disconnect?: () => void;

  open() {
    this.#disconnect ??= connect((lost) => (this.offline = lost));
  }

  close() {
    this.#disconnect?.();
    this.#disconnect = undefined;
  }
}

export const [getBrowser, setBrowser] = createContext<Browser>();
