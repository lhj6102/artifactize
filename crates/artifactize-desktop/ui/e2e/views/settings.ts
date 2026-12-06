// Settings as a person reads it: a modal over the screen with its tabs (Agents, MCP, Usage,
// Review, Notifications, Schedules, Remote store), the Agents tab's one list of agents and API
// providers with each one's setup, the MCP servers, what Chat and Agent evals cost, the sign-off
// grace, the scheduled verifies and the shared review store; each action waits for what it shows.
import { clickAt, pointerGapClick, visibleCenter } from "../input.ts";
import { fill } from "../keys.ts";
import { chooseOption, holds, until } from "./wait.ts";

const SETTINGS = '[role="dialog"].settings-dialog';
/** A pinned install's consent, over Settings. */
const CONSENT = '[role="dialog"].registry-consent';
/** The Agents tab's list. */
const LIST = 'nav[aria-label="Agents and API providers"]';

/** One row of the Agents tab's list: its name, whether it is chosen, its connection (as its dot
 * says it) and what it can do, each it cannot do yet in brackets (`["Chat", "(Review)"]`). */
export type Entry = { name: string; chosen: boolean; group: string; connection: string | null; caps: string[] };

/** The MCP tab as read: the built-in server's checkbox and what is said when it is off, then
 * each server's row (its checkbox, then its name, transport, command or URL, and projects). */
export type McpShown = {
  builtIn: { on: boolean; noRuns: string | null } | null;
  servers: { on: boolean; cells: string[] }[];
};

/** One schedule of the Schedules tab as read: whether it is on, its row's words (branch, rule,
 * next time), and its history's lines, newest first. */
export type ScheduleShown = { on: boolean; cells: string[]; history: string[] };

/** Settings as read: its tabs with the shown one, the Agents tab's list with the chosen row,
 * and the text of what the shown tab shows. */
export type Shown = {
  tabs: { name: string; selected: boolean }[];
  entries: Entry[];
  text: string;
};

export class Settings {
  private readonly browser: WebdriverIO.Browser;

  constructor(browser: WebdriverIO.Browser) {
    this.browser = browser;
  }

  /** Settings, or null while it is closed. */
  read(): Promise<Shown | null> {
    return this.browser.execute((selector, list) => {
      const dialog = document.querySelector<HTMLElement>(selector);
      if (!dialog) return null;
      return {
        tabs: [...dialog.querySelectorAll('[role="tablist"][aria-label="Settings"] [role="tab"]')].map((tab) => ({
          name: tab.textContent?.trim() ?? "", selected: tab.getAttribute("aria-selected") === "true",
        })),
        entries: [...dialog.querySelectorAll(`${list} ul`)].flatMap((group) => {
          const label = document.getElementById(group.getAttribute("aria-labelledby") ?? "")?.textContent?.trim() ?? "";
          return [...group.querySelectorAll("button")].map((button) => ({
            name: (button.querySelector(".label") ?? button).textContent?.replace(/\s+/g, " ").trim() ?? "",
            chosen: button.getAttribute("aria-current") === "true",
            group: label,
            connection: button.querySelector(".dot")?.getAttribute("aria-label") ?? null,
            caps: [...button.querySelectorAll(".caps > span")].map((cap) => (cap.classList.contains("off") ? `(${cap.textContent})` : cap.textContent ?? "")),
          }));
        }),
        text: (dialog.querySelector<HTMLElement>('[role="tabpanel"]:not([hidden])')?.innerText ?? "").replace(/\s+/g, " ").trim(),
      };
    }, SETTINGS, LIST);
  }

  /** Whether this value is exposed in Settings' text or a field, including a password field. */
  exposes(value: string): Promise<boolean> {
    return this.browser.execute((selector, secret) => {
      const dialog = document.querySelector<HTMLElement>(selector);
      if (!dialog) throw new Error("Settings is not open");
      return dialog.innerText.includes(secret)
        || [...dialog.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")]
          .some((field) => field.value.includes(secret) || field.placeholder.includes(secret));
    }, SETTINGS, value);
  }

  /** Settings once `ok` holds for it. */
  async until(ok: (shown: Shown) => boolean, what: string, timeout = 15000): Promise<Shown> {
    return (await until(this.browser, () => this.read(), (shown) => !!shown && ok(shown), what, timeout))!;
  }

  /** Click the bar's Settings: Settings opens on its Agents tab. */
  async open(): Promise<Shown> {
    await this.browser.$('footer[aria-label="Bottom bar"] button[aria-label="Settings"]').click();
    return this.until((shown) => shown.tabs.some((tab) => tab.selected), "Settings opened");
  }

  /** Close Settings by its Close, the header's Settings again, or a click outside it. */
  async close(by: "Close" | "Settings" | "outside"): Promise<void> {
    if (by === "Close") await this.browser.$(SETTINGS).$("button=Close").click();
    else if (by === "Settings") await this.browser.$('footer[aria-label="Bottom bar"] button[aria-label="Settings"]').click();
    else {
      // A point of the screen beneath, outside the panel and below the header, which stays above it.
      const point = await this.browser.execute((selector) => {
        const box = document.querySelector(selector)!.getBoundingClientRect();
        const y = Math.round(box.top + box.height / 2);
        return box.left > 24 ? { x: Math.round(box.left / 2), y } : { x: 12, y: Math.round((box.bottom + innerHeight) / 2) };
      }, SETTINGS);
      await pointerGapClick(this.browser, point);
    }
    await holds(this.browser, async () => (await this.read()) === null, `Settings closed by ${by}`);
  }

  async openUpdate(version: string): Promise<void> {
    const notice = this.browser.$(SETTINGS).$(`button=${version} available`);
    await notice.waitForDisplayed();
    await notice.click();
  }

  /** Click the tab `name`: it shows. */
  async tab(name: "Agents" | "MCP" | "Usage" | "Review" | "Notifications" | "Schedules" | "Remote store"): Promise<Shown> {
    await this.browser.$(SETTINGS).$(`[role="tab"]=${name}`).click();
    return this.until((shown) => shown.tabs.some((tab) => tab.name === name && tab.selected), `the ${name} tab shown`);
  }

  /** The rows of the table named `name` on the shown tab, each its cells' text, once `ok`
   * holds them. */
  async tableUntil(name: string, ok: (rows: string[][]) => boolean, what: string): Promise<string[][]> {
    const read = () => this.browser.execute((selector, table) => {
      const shown = document.querySelector(`${selector} table[aria-label="${table}"]`);
      return shown ? [...shown.querySelectorAll("tbody tr")].map((row) => [...row.querySelectorAll("td")].map((cell) => cell.textContent?.trim() ?? "")) : null;
    }, SETTINGS, name);
    return (await until(this.browser, read, (rows) => !!rows && ok(rows), what))!;
  }

  /** The MCP tab, once it shows the library's settings. */
  mcp(): Promise<McpShown> {
    return this.browser.execute((selector) => {
      const panel = document.querySelector(`${selector} #settings-panel-mcp`);
      const builtIn = panel?.querySelector('section[aria-labelledby="mcp-builtin-title"]');
      const box = builtIn?.querySelector<HTMLInputElement>('input[type="checkbox"]');
      return {
        builtIn: box ? { on: box.checked, noRuns: builtIn?.querySelector('[data-testid="mcp-no-runs"]')?.textContent?.replace(/\s+/g, " ").trim() ?? null } : null,
        servers: [...(panel?.querySelectorAll('ul[aria-label="MCP servers"] > li') ?? [])].map((row) => ({
          on: row.querySelector<HTMLInputElement>('input[type="checkbox"]')?.checked ?? false,
          cells: [...row.querySelectorAll(":scope > span")].map((cell) => cell.textContent?.trim() ?? ""),
        })),
      };
    }, SETTINGS);
  }

  /** The MCP tab once `ok` holds for it. */
  async mcpUntil(ok: (shown: McpShown) => boolean, what: string): Promise<McpShown> {
    return until(this.browser, () => this.mcp(), ok, what);
  }

  /** Click the built-in server's checkbox: it turns over. */
  async toggleBuiltInMcp(): Promise<boolean> {
    const before = (await this.mcp()).builtIn?.on;
    await this.browser.$(`${SETTINGS} section[aria-labelledby="mcp-builtin-title"] input[type="checkbox"]`).click();
    const after = await this.mcpUntil((shown) => shown.builtIn !== null && shown.builtIn.on !== before, "the built-in MCP server turned over");
    return after.builtIn!.on;
  }

  /** Click the checkbox of the MCP server `name`: it turns over once the library saved it. */
  async toggleMcpServer(name: string): Promise<boolean> {
    const on = async () => (await this.mcp()).servers.find((server) => server.cells[0] === name)?.on;
    const before = await on();
    await this.browser.$(`${SETTINGS} li[data-server=${JSON.stringify(name)}] input[type="checkbox"]`).click();
    await holds(this.browser, async () => (await on()) === !before, `${name} turned ${before ? "off" : "on"}`);
    return !before;
  }

  /** Click the button `button` (Edit, Remove…) of the MCP server `name`. */
  async mcpServer(name: string, button: "Edit" | "Remove…"): Promise<void> {
    await this.browser.$(`${SETTINGS} li[data-server=${JSON.stringify(name)}]`).$(`button=${button}`).click();
  }

  /** The Remove MCP server dialog's text, once it is open. */
  async removeMcpAsked(): Promise<string> {
    const dialog = this.browser.$('[role="dialog"].remove-mcp');
    await dialog.waitForDisplayed({ timeoutMsg: "Remove MCP server opened" });
    return (await dialog.getText()).replace(/\s+/g, " ").trim();
  }

  /** Click the Remove MCP server dialog's `button`: it closes. */
  async answerRemoveMcp(button: "Remove" | "Cancel"): Promise<void> {
    const dialog = this.browser.$('[role="dialog"].remove-mcp');
    await dialog.$(`button=${button}`).click();
    await dialog.waitForDisplayed({ reverse: true, timeoutMsg: `Remove MCP server closed by ${button}` });
  }

  /** Type `text` into the field named `label` (a header's name or value). */
  async enterLabelled(label: string, text: string): Promise<void> {
    await fill(this.browser, `${SETTINGS} input[aria-label=${JSON.stringify(label)}]`, text);
  }

  /** The options the choice field `id` offers, as their text. */
  options(id: string): Promise<string[]> {
    return this.browser.execute((selector, field) => [...(document.querySelector<HTMLSelectElement>(`${selector} #${field}`)?.options ?? [])].map((option) => option.text.trim()), SETTINGS, id);
  }

  /** Whether the radio `value` of the inputs named `name` can be chosen. */
  radioUsable(name: string, value: string): Promise<boolean> {
    return this.browser.$(`${SETTINGS} input[name="${name}"][value="${value}"]`).isEnabled();
  }

  /** The Schedules tab's schedules, as shown. */
  schedules(): Promise<ScheduleShown[]> {
    return this.browser.execute((selector) => {
      const panel = document.querySelector(`${selector} #settings-panel-schedules`);
      return [...(panel?.querySelectorAll('ul[aria-label="Schedules"] > li') ?? [])].map((row) => ({
        on: row.querySelector<HTMLInputElement>('.head input[type="checkbox"]')?.checked ?? false,
        cells: [...row.querySelectorAll(".head > span")].map((cell) => cell.textContent?.trim() ?? ""),
        history: [...row.querySelectorAll(".history > li")].map((line) => line.textContent?.replace(/\s+/g, " ").trim() ?? ""),
      }));
    }, SETTINGS);
  }

  /** The Schedules tab's schedules once `ok` holds for them. */
  async schedulesUntil(ok: (shown: ScheduleShown[]) => boolean, what: string, timeout = 15000): Promise<ScheduleShown[]> {
    return until(this.browser, () => this.schedules(), ok, what, timeout);
  }

  /** Click the button `button` (Run now, Edit, Remove…) of the schedule shown first. */
  async scheduleButton(button: "Run now" | "Edit" | "Remove…"): Promise<void> {
    await this.browser.$(`${SETTINGS} ul[aria-label="Schedules"] > li .head`).$(`button=${button}`).click();
  }

  /** Click the reference `name` (a Run, or a Chat session) in the first schedule's history. */
  async scheduleReference(name: string): Promise<void> {
    await this.browser.$(`${SETTINGS} ul[aria-label="Schedules"] > li .history`).$(`button*=${name}`).click();
  }

  /** Whether the Notifications tab's one choice is on (J-SET-NOTIFY). */
  async notifies(): Promise<boolean> {
    return this.browser.$(SETTINGS).$('#settings-panel-notifications input[type="checkbox"]').isSelected();
  }

  /** Click the Notifications tab's one choice: it turns over. */
  async toggleNotify(): Promise<boolean> {
    const before = await this.notifies();
    await this.browser.$(SETTINGS).$('#settings-panel-notifications input[type="checkbox"]').click();
    await holds(this.browser, async () => (await this.notifies()) !== before, "the notification choice turned over");
    return !before;
  }

  /** Click the row `name` of the Agents tab's list (an agent, an API provider, or Add from
   * Registry, Custom agent or Custom provider): its setup shows. */
  async entry(name: string): Promise<Shown> {
    // The tabs open before the library has supplied the Agents list.
    await this.until((shown) => shown.entries.some((entry) => entry.name === name), `Settings lists ${name}`);
    const buttons = await this.browser.$$(`${SETTINGS} ${LIST} button`).getElements();
    for (const button of buttons) {
      const label = await button.$(".label");
      const text = (await label.isExisting()) ? await label.getText() : await button.getText();
      if (text.replace(/\s+/g, " ").trim() !== name) continue;
      // A dialog that just closed can keep the page from taking the pointer for a moment.
      await clickAt(this.browser, await visibleCenter(this.browser, button));
      return this.until((shown) => shown.entries.some((each) => each.name === name && each.chosen), `${name}'s setup shown`);
    }
    throw new Error(`Settings lists no ${name}`);
  }

  /** Choose the Registry entry `name` and click its Install: the consent dialog opens, and its
   * facts (Agent, Pinned version, Platform, Distribution, Source, Environment, SHA-256) are read. */
  async registryInstall(name: string): Promise<Record<string, string>> {
    const entry = this.browser.$(SETTINGS).$('ul[aria-label="Registry agents"]').$(`button*=${name}`);
    await entry.waitForDisplayed({ timeoutMsg: `the Registry lists ${name}` });
    await entry.click();
    await this.button("Install");
    return this.consent();
  }

  /** The consent dialog's facts, once it is open. */
  async consent(): Promise<Record<string, string>> {
    await this.browser.$(CONSENT).waitForDisplayed({ timeoutMsg: "the install consent dialog opened" });
    return this.browser.execute((selector) => {
      const facts: Record<string, string> = {};
      for (const term of document.querySelectorAll(`${selector} dl.facts > dt`)) {
        facts[term.textContent?.trim() ?? ""] = term.nextElementSibling?.textContent?.replace(/\s+/g, " ").trim() ?? "";
      }
      return facts;
    }, CONSENT);
  }

  /** Click Install in the consent dialog: it closes once the agent is installed. */
  async confirmRegistryInstall(): Promise<void> {
    const dialog = this.browser.$(CONSENT);
    await dialog.$("button=Install").click();
    await dialog.waitForDisplayed({ reverse: true, timeout: 30000, timeoutMsg: "the consent dialog closed once the agent was installed" });
  }

  /** The chosen setup's fact `term` (`CLI`, `Login kept by`, `Chat`, `Review`, `Key`). */
  setupFact(term: string): Promise<string | null> {
    return this.browser.execute((selector, name) => {
      const terms = [...document.querySelectorAll(`${selector} .setup dl.facts > dt`)];
      const found = terms.find((each) => each.textContent?.trim() === name);
      return found?.nextElementSibling?.textContent?.replace(/\s+/g, " ").trim() ?? null;
    }, SETTINGS, term);
  }

  /** The text of what the test id `id` marks (`key-openai`, `agent-state`, `remote-status`). */
  fact(id: string): Promise<string> {
    return this.browser.execute((selector, testid) => document.querySelector(`${selector} [data-testid="${testid}"]`)?.textContent?.replace(/\s+/g, " ").trim() ?? "", SETTINGS, id);
  }

  /** Wait until the fact `id` satisfies `ok`. */
  async factUntil(id: string, ok: (text: string) => boolean, what: string, timeout = 15000): Promise<string> {
    return until(this.browser, () => this.fact(id), ok, what, timeout);
  }

  /** Type `text` into the field `id`. */
  async enter(id: string, text: string): Promise<void> {
    await fill(this.browser, `${SETTINGS} #${id}`, text);
  }

  async enterCode(text: string): Promise<void> {
    await fill(this.browser, `${SETTINGS} input[aria-label="Sign-in code"]`, text);
  }

  /** Choose `option` of the choice field `id`. */
  async select(id: string, option: string): Promise<void> {
    await chooseOption(this.browser, `${SETTINGS} #${id}`, option);
  }


  /** Whether Settings shows the usable button `name`. */
  async usable(name: string): Promise<boolean> {
    const button = this.browser.$(SETTINGS).$(`button=${name}`);
    return await button.isExisting() && await button.isEnabled();
  }

  /** Click Settings' button `name`, once it is usable. */
  async button(name: string): Promise<void> {
    const button = this.browser.$(SETTINGS).$(`button=${name}`);
    await button.waitForEnabled({ timeout: 15000, timeoutMsg: `${name} is usable` });
    await button.click();
  }

  /** The models listed, each as its name and its ID beside it (`name · id`). */
  models(): Promise<string[]> {
    return this.browser.execute((selector) => [...document.querySelectorAll(`${selector} ul[aria-label="Models"] li`)]
      .map((item) => `${item.firstChild?.textContent?.trim() ?? ""} · ${item.querySelector("code")?.textContent?.trim() ?? ""}`), SETTINGS);
  }

  /** The models listed once `ok` holds for them. */
  async modelsUntil(ok: (models: string[]) => boolean, what: string): Promise<string[]> {
    return until(this.browser, () => this.models(), ok, what);
  }

  /** The sign-in's address Finish by hand shows. */
  async shownAddress(): Promise<string> {
    const shown = this.browser.$(`${SETTINGS} pre.url`);
    await shown.waitForDisplayed({ timeout: 15000, timeoutMsg: "the sign-in's address shown" });
    return (await shown.getText()).trim();
  }

  /** The value the field `id` holds. */
  value(id: string): Promise<string> {
    return this.browser.$(`${SETTINGS} #${id}`).getValue();
  }

  /** Whether Settings shows the field `id`. */
  hasField(id: string): Promise<boolean> {
    return this.browser.$(`${SETTINGS} #${id}`).isExisting();
  }

  /** Click the radio `value` of the inputs named `name` (a custom provider's kind, a store's
   * share level). */
  async choose(name: string, value: string): Promise<void> {
    const input = this.browser.$(`${SETTINGS} input[name="${name}"][value="${value}"]`);
    await input.click();
    await holds(this.browser, () => input.isSelected(), `${name} is ${value}`);
  }

  /** The shared review store's facts by name (Store URL, Share level, Status), or what it says
   * while signed out. */
  remote(): Promise<Record<string, string>> {
    return this.browser.execute((selector) => {
      const section = document.querySelector(`${selector} section[aria-labelledby="remote-title"]`);
      const facts: Record<string, string> = {};
      for (const term of section?.querySelectorAll('dl[aria-label="Remote store"] > dt') ?? []) {
        facts[term.textContent?.trim() ?? ""] = (term.nextElementSibling as HTMLElement | null)?.innerText.replace(/\s+/g, " ").trim() ?? "";
      }
      const said = section?.querySelector<HTMLElement>('p[aria-label="Remote store"]')?.innerText.trim();
      if (said) facts.Said = said;
      return facts;
    }, SETTINGS);
  }

  /** The store's facts once `ok` holds for them. */
  async remoteUntil(ok: (facts: Record<string, string>) => boolean, what: string): Promise<Record<string, string>> {
    return until(this.browser, () => this.remote(), ok, what);
  }
}
