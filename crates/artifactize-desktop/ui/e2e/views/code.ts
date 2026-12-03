// A Run's Code view as a person reads it (J-RUN-CODE): the stage header's Graph and Code tabs,
// the explorer of the files the Run read, the chosen file's lines with the verdicts above its
// declarations, and Find among Code's tools. Each action waits for what it shows.
import { holds, until } from "./wait.ts";

const VERIFY_MAIN = 'main[aria-label="Verify"]:not([hidden]) section.stage-area[aria-label="Main area"]';
const TABS = `${VERIFY_MAIN} > header [role="tablist"][aria-label="Run view"]`;
const EXPLORER = `${VERIFY_MAIN} nav[aria-label="The Run's code"]`;
const CODE = `${VERIFY_MAIN} section[aria-label="Code"]`;
const TOOLS = `${VERIFY_MAIN} > header [aria-label="Code tools"]`;
const DETAIL = 'main:not([hidden]) aside[aria-label="Detail"]';

/** An explorer row: its words (name and tally) and whether it is the chosen file. */
export type Entry = { text: string; chosen: boolean };

/** A numbered line: its text, and for a declaration its lens and whether it is opened. */
export type Line = { number: number; text: string; lens: string | null; opened: boolean };

export class Code {
  private readonly browser: WebdriverIO.Browser;

  constructor(browser: WebdriverIO.Browser) {
    this.browser = browser;
  }

  /** Click the stage header's view tab `view`: it is the one selected. */
  async show(view: "Graph" | "Code"): Promise<void> {
    const tab = this.browser.$(TABS).$(`button=${view}`);
    await tab.click();
    await holds(this.browser, async () => (await tab.getAttribute("aria-selected")) === "true", `${view} selected among the Run's views`);
  }

  /** The explorer's rows, top to bottom; none until the code is read. */
  entries(): Promise<Entry[]> {
    return this.browser.execute((explorer) => [...document.querySelectorAll(`${explorer} [role="treeitem"]`)].map((row) => ({
      text: (row.textContent ?? "").replace(/\s+/g, " ").trim(),
      chosen: row.getAttribute("aria-selected") === "true",
    })), EXPLORER);
  }

  /** Wait until the explorer's rows are as `ok` wants. */
  async explorer(ok: (entries: Entry[]) => boolean, what: string): Promise<Entry[]> {
    return until(this.browser, () => this.entries(), ok, what);
  }

  /** Click the explorer's row named `name`: a file's code shows, a folder folds or unfolds. */
  async choose(name: string): Promise<void> {
    await this.browser.$(EXPLORER).$(`button*=${name}`).click();
  }

  /** The chosen file's path, over its code. */
  path(): Promise<string> {
    return this.browser.execute((code) => document.querySelector(`${code} header .path`)?.textContent?.trim() ?? "", CODE);
  }

  /** The chosen file's numbered lines. */
  lines(): Promise<Line[]> {
    return this.browser.execute((code) => [...document.querySelectorAll(`${code} .lines .line`)].flatMap((line) => {
      const number = Number(line.querySelector(".no")?.textContent ?? "");
      if (!number) return [];
      const pair = line.closest('[role="button"]');
      const lens = pair?.querySelector(".lens")?.textContent?.replace(/\s+/g, " ").trim() ?? null;
      return [{ number, text: line.querySelector(".src")?.textContent ?? "", lens, opened: pair?.getAttribute("aria-current") === "true" }];
    }), CODE);
  }

  /** Wait until the chosen file is `path` and its lines are as `ok` wants. */
  async file(path: string, ok: (lines: Line[]) => boolean, what: string): Promise<Line[]> {
    return until(this.browser, async () => (await this.path()) === path ? this.lines() : null, (lines) => !!lines && ok(lines), what) as Promise<Line[]>;
  }

  /** The numbered line whose code starts with `start`, once shown. */
  async line(start: string): Promise<Line> {
    const lines = await until(this.browser, () => this.lines(), (shown) => shown.some((line) => line.text.trim().startsWith(start)), `a line starting ${start}`);
    return lines.find((line) => line.text.trim().startsWith(start))!;
  }

  /** Click the code of the line numbered `number`. */
  private async click(number: number): Promise<void> {
    for (const line of await this.browser.$(CODE).$$(".lines .line").getElements()) {
      if ((await line.$(".no").getText()).trim() !== String(number)) continue;
      await line.$(".src").click();
      return;
    }
    throw new Error(`no line ${number} in the code shown`);
  }

  /** Click the declaration whose code starts with `start`: its Detail opens, titled `title`. */
  async open(start: string, title: string): Promise<void> {
    await this.click((await this.line(start)).number);
    await until(this.browser, () => this.browser.execute((detail) => document.querySelector(`${detail} h2`)?.textContent?.trim() ?? "", DETAIL),
      (shown) => shown === title, `${start} opened its Detail`);
  }

  /** Click the line whose code starts with `start`, one that declares nothing. */
  async clickPlain(start: string): Promise<void> {
    await this.click((await this.line(start)).number);
  }

  /** Click Find among Code's tools: its field opens, focused. */
  async openFind(): Promise<void> {
    await this.browser.$(TOOLS).$('button[aria-label^="Find"]').click();
    await holds(this.browser, async () => await this.browser.$(`${VERIFY_MAIN} input[aria-label="Find in the graph"]`).isFocused(), "the find field opened among Code's tools");
  }
}
