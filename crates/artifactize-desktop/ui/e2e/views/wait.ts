// Waiting for what the window shows: each read is repeated until it holds, and a timeout says
// what the window showed last.
import { clickOption } from "../input.ts";

const waits: string[] = [];

/** What the scenario waits for now, a wait inside another after it; empty between waits. A run
 * stopped in the middle of a wait names it. */
export function waitingFor(): string {
  return waits.join(", within it: ");
}

/** Read `read` until `ok` holds; the reading that held. */
export async function until<T>(browser: WebdriverIO.Browser, read: () => Promise<T>, ok: (value: T) => boolean, what: string, timeout = 15000): Promise<T> {
  let last: T | undefined;
  let held = false;
  waits.push(what);
  try {
    await browser.waitUntil(async () => {
      last = await read();
      held = ok(last);
      return held;
    }, { timeout, timeoutMsg: `timed out: ${what}` });
  } catch (error) {
    throw new Error(`${what}: the window showed ${JSON.stringify(last)}`, { cause: error });
  } finally {
    waits.pop();
  }
  return last as T;
}

/** Wait until `check` holds. */
export async function holds(browser: WebdriverIO.Browser, check: () => Promise<boolean>, what: string, timeout = 15000): Promise<void> {
  await until(browser, check, (value) => value, what, timeout);
}

/** Wait until the window WebDriver is on has drawn the app's page. A window is listed as soon
 * as it is created, while its webview may still be replacing its first, empty document with the
 * app's page. The driver's execute leaves its answer in the document it ran in and reads it
 * back afterwards, so an execute that lands in the empty document loses its answer when the
 * page replaces it and waits out the whole script timeout. An element lookup answers in the
 * evaluation itself, so it reads whichever document is there; once the page has drawn, later
 * reads run in it. */
export async function drewPage(browser: WebdriverIO.Browser, what: string, timeout = 15000): Promise<void> {
  await holds(browser, () => browser.$("#app > *").isExisting(), what, timeout);
}

/** Choose the option `option` (as it reads) of the choice field `select`, as a click on it does. */
export async function chooseOption(browser: WebdriverIO.Browser, select: string, option: string): Promise<void> {
  const literal = JSON.stringify(option);
  const choice = await browser.$(select).$(`./option[normalize-space(.)=${literal}]`).getElement();
  await choice.waitForExist({ timeoutMsg: `${select} offers ${option}` });
  await clickOption(browser, choice);
  await until(browser, () => browser.execute((field) => {
    const control = document.querySelector<HTMLSelectElement>(field);
    const chosen = control?.options[control.selectedIndex];
    return chosen?.text.trim() ?? null;
  }, select), (chosen) => chosen === option, `${option} chosen in ${select}`);
}
