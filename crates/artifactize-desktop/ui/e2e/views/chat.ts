// Chat through the same visible controls a person uses.
import { clickRowGutter, scrollViewport } from "../input.ts";
import { fill, press } from "../keys.ts";
import { chooseOption, holds, until } from "./wait.ts";

const MAIN = `main[aria-label="Chat"]:not([hidden]) section[aria-label="Chat's main area"]`;
const SESSION_TABS = `${MAIN} > header [role="tablist"][aria-label="Session view"]`;
const DIALOG = '[role="dialog"].new-chat';
const LOG = '[role="log"][aria-label="Conversation"]';
/** What waits above the composer's text, apart from what sent messages show in the log. */
const COMPOSER_CHIPS = `${MAIN} .composer ul[aria-label="Attachments"]`;
/** A first question or permission can follow ACP initialize (15 s) plus session/open (30 s),
 * including the admitted executable rechecks before those requests reach the agent. */
export const ACP_START_TIMEOUT = 60_000;
/** Import first re-lists the saved session and then initializes a separate agent to replay it. */
const ACP_IMPORT_TIMEOUT = 2 * ACP_START_TIMEOUT;
/** A permission card: its status, its option buttons, the diffs it shows, and whether it is
 * folded to its one line, as a settled card is. */
type PermissionCard = { status: string; options: string[]; diffs: string[]; folded: boolean };
/** The Changes panel: whose edits it shows, their count, what would run (null until checked),
 * each file with its count, and the sentence on what it leaves out. */
type ChangesShown = { scope: string; total: string; wouldRun: string[] | null; files: string[]; note: string };
const CHANGES = `${MAIN} section.panel[aria-label="Changes"]`;
/** The side chat (J-CHAT-SIDE): its log, what waits attached in its composer, and whether its
 * turn runs. */
type SideShown = { log: string; attached: string[]; running: boolean };
const SIDE = `${MAIN} section.panel[aria-label="Side chat"]`;
/** Commit with evidence (J-CHAT-COMMIT): the Run's facts by term, the warning and the buttons. */
type CommitShown = { facts: [string, string][]; warning: string | null; buttons: string[] };
const COMMIT = '[role="dialog"].commit-chat';
/** A plan card (J-CHAT-PLAN): its status, the plan's list items and inline code as read, its
 * steps, the Artifacts it may touch and its actions. */
type PlanCard = { status: string; plan: string[]; code: string[]; steps: string[]; touches: string[]; actions: string[] };

/** In the page: the branch shown selected in Chat's New chat dialog, if it is open. */
export function newChatBranch(): string | null {
  if (!document.querySelector('main[aria-label="Chat"]:not([hidden])')) return null;
  const dialog = document.querySelector('[role="dialog"].new-chat');
  if (!dialog?.getBoundingClientRect().height) return null;
  const label = document.getElementById(dialog.getAttribute("aria-labelledby") ?? "");
  if (label?.textContent?.trim() !== "New chat") return null;
  return dialog.querySelector("select")?.selectedOptions[0]?.label.trim() ?? null;
}

export class Chat {
  private readonly browser: WebdriverIO.Browser;

  constructor(browser: WebdriverIO.Browser) { this.browser = browser; }

  /** Click New chat, then Create. When specified, observe a particular model status first. */
  async create(startingWith?: string): Promise<string> {
    await this.browser.$('[aria-label="Chats"]').$("button=New chat").click();
    return this.createFromDialog(undefined, startingWith);
  }

  /** Finish a New chat dialog already open, for example from a branch reference or launch. */
  async createFromDialog(branch?: string, startingWith?: string): Promise<string> {
    if (branch !== undefined) await this.newChatOn(branch);
    const dialog = this.browser.$(DIALOG);
    await dialog.waitForDisplayed();
    const sessionCount = () => this.browser.execute(() => document.querySelectorAll('[aria-label="Chats"] button.session').length);
    const before = await sessionCount();
    const create = dialog.$("button=Create");
    await create.waitForEnabled({ timeoutMsg: "timed out: Create is enabled for the selected branch" });
    const summary = dialog.$('[role="status"][aria-labelledby="new-chat-model"]');
    if (startingWith !== undefined) {
      await holds(this.browser, async () => (await summary.getText()).includes(startingWith), `New chat shows ${startingWith}`);
    }
    const starting = (await summary.getText()).trim();
    await create.click();
    await dialog.waitForDisplayed({ reverse: true });
    await holds(this.browser, async () => await sessionCount() === before + 1, "Create added another session to the Chat Pane");
    await holds(this.browser, () => this.browser.execute((main, log) => {
      const selected = document.querySelector('[aria-label="Chats"] button.session[aria-current="true"] .title');
      return selected?.textContent?.trim() === "New chat" && document.querySelector(main)?.querySelector(log)?.textContent?.trim() === "";
    }, MAIN, LOG), "the new session is selected with an empty conversation");
    return starting;
  }

  /** Select a view through the stage header's view tabs. */
  async show(view: "Conversation" | "Graph"): Promise<void> {
    const tab = this.viewTab(view);
    await tab.waitForDisplayed();
    if (await tab.getAttribute("aria-selected") !== "true") await tab.click();
    await this.viewShown(view);
  }

  /** Observe only: the app or an in-app reference opened a session in this view. */
  async viewShown(view: "Conversation" | "Graph"): Promise<void> {
    const tab = this.viewTab(view);
    await holds(this.browser, async () => await tab.isDisplayed() && await tab.getAttribute("aria-selected") === "true", `the session shows its ${view} view`);
  }

  private viewTab(view: "Conversation" | "Graph") {
    return this.browser.$(SESSION_TABS).$(`[role="tab"]=${view}`);
  }

  /** Move the shown session through its Move tool to the checkout `checkout` (as the dialog
   * lists it, `project / branch`), and wait until its row names the new branch. */
  async move(checkout: string, branch: string): Promise<void> {
    const tool = this.browser.$(`${MAIN} > header button[aria-label="Move to another checkout"]`);
    await tool.waitForEnabled({ timeoutMsg: "timed out: Move is usable" });
    await tool.click();
    const dialog = '[role="dialog"].move-chat';
    await holds(this.browser, () => this.browser.execute((query) => !!document.querySelector(query)
      && (document.querySelector<HTMLSelectElement>(`${query} select`)?.options.length ?? 0) > 1, dialog), "Move chat lists the live checkouts");
    await chooseOption(this.browser, `${dialog} select`, checkout);
    await this.browser.$(dialog).$("button=Move").click();
    await this.browser.$(dialog).waitForDisplayed({ reverse: true, timeoutMsg: "Move chat closed once the session moved" });
    await holds(this.browser, async () => await this.shownBranch() === branch, `the session's row names ${branch}`);
  }

  /** Choose `action` from the Chat actions of the session titled `title` in the Pane, or of the
   * shown session in the stage header when `title` is null, and wait until its menu closed. */
  private async act(title: string | null, action: string): Promise<void> {
    const trigger = title === null
      ? this.browser.$(`${MAIN} > header button[aria-label="Chat actions"]`)
      : this.browser.$(`//section[@aria-label="Chats"]//li[button[contains(concat(" ", normalize-space(@class), " "), " session ")][.//span[contains(concat(" ", normalize-space(@class), " "), " title ") and normalize-space(.)=${JSON.stringify(title)}]]]/button[@aria-label="Chat actions"]`);
    await trigger.waitForExist({ timeoutMsg: `${title ?? "the shown session"} has its Chat actions` });
    await trigger.click();
    const item = this.browser.$('[role="menu"][aria-label="Chat actions"]').$(`[role="menuitem"]=${action}`);
    await item.waitForDisplayed({ timeoutMsg: `the Chat actions menu offers ${action}` });
    await item.click();
    await this.browser.$('[role="menu"][aria-label="Chat actions"]').waitForExist({ reverse: true, timeoutMsg: `the Chat actions menu closed once ${action} was chosen` });
  }

  /** The sessions' titles as the Pane lists them, in its order. */
  order(): Promise<string[]> {
    return this.browser.execute(() => [...document.querySelectorAll<HTMLElement>('[aria-label="Chats"] button.session .title')].map((title) => title.innerText.trim()));
  }

  /** Rename the session titled `title` from its row's actions to `name`; the row then reads it. */
  async rename(title: string, name: string): Promise<void> {
    await this.act(title, "Rename…");
    const dialog = '[role="dialog"].rename-chat';
    await this.browser.$(dialog).waitForDisplayed({ timeoutMsg: "Rename chat opened" });
    await holds(this.browser, async () => await this.browser.$(`${dialog} input[aria-label="Name"]`).getValue() === title, `Rename chat holds the name ${title}`);
    await fill(this.browser, `${dialog} input[aria-label="Name"]`, name);
    await this.browser.$(dialog).$("button=Rename").click();
    await this.browser.$(dialog).waitForDisplayed({ reverse: true, timeoutMsg: "Rename chat closed once the session was renamed" });
    await holds(this.browser, async () => (await this.order()).includes(name), `the Pane lists the session as ${name}`);
  }

  /** Pin the session titled `title` from its row's actions; its row then shows the pin. */
  async pin(title: string): Promise<void> {
    await this.act(title, "Pin");
    await holds(this.browser, () => this.browser.execute((name) => [...document.querySelectorAll('[aria-label="Chats"] button.session')]
      .some((row) => row.querySelector(".title")?.textContent?.trim() === name && !!row.querySelector('[role="img"][aria-label="Pinned"]')), title), `${title}'s row shows it pinned`);
  }

  /** Archive the shown session from the stage header's actions: its composer then says so. */
  async archive(): Promise<void> {
    await this.act(null, "Archive");
    await holds(this.browser, () => this.archivedShown(), "the shown session says it is archived, its composer off");
  }

  /** Whether the shown session says it is archived, above a composer that takes no text. */
  archivedShown(): Promise<boolean> {
    return this.browser.execute((main) => {
      const line = [...document.querySelectorAll(`${main} .composer [role="status"]`)].find((each) => each.textContent?.includes("This chat is archived."));
      return !!line && document.querySelector<HTMLTextAreaElement>(`${main} textarea[aria-label="Message"]`)?.disabled === true;
    }, MAIN);
  }

  /** Unarchive the shown session from its composer's line. */
  async unarchive(): Promise<void> {
    await this.browser.$(`${MAIN} .composer`).$("button=Unarchive").click();
    await holds(this.browser, async () => !(await this.archivedShown()), "the shown session takes messages again");
  }

  /** Commit with evidence from the shown session's actions (J-CHAT-COMMIT): what its dialog
   * shows once the library read the branch's latest Run, each fact by its term, the warning
   * if there is one, and its buttons. */
  async openCommit(): Promise<CommitShown> {
    await this.act(null, "Commit with evidence…");
    await this.browser.$(COMMIT).waitForDisplayed({ timeoutMsg: "Commit with evidence opened" });
    return this.browser.execute((dialog) => {
      const shown = document.querySelector<HTMLElement>(dialog)!;
      const terms = [...shown.querySelectorAll<HTMLElement>('dl[aria-label="Evidence"] dt')];
      return {
        facts: terms.map((term): [string, string] => [term.innerText.trim(), (term.nextElementSibling as HTMLElement | null)?.innerText.replace(/\s+/g, " ").trim() ?? ""]),
        warning: shown.querySelector<HTMLElement>('[role="alert"]')?.innerText.trim() ?? null,
        buttons: [...shown.querySelectorAll<HTMLElement>(".dialog-actions button")].map((button) => button.innerText.trim()),
      };
    }, COMMIT);
  }

  /** Click `button` of the open Commit with evidence; the dialog closes as the message goes. */
  async commitWith(button: string): Promise<void> {
    const chosen = this.browser.$(COMMIT).$(".dialog-actions").$(`button=${button}`);
    await chosen.waitForEnabled({ timeoutMsg: `${button} can send with the session's chosen model` });
    await chosen.click();
    await this.browser.$(COMMIT).waitForDisplayed({ reverse: true, timeoutMsg: `Commit with evidence closed once ${button} was chosen` });
  }

  /** Remove the session titled `title` from its row's actions; what Remove chat says. */
  async remove(title: string): Promise<string> {
    await this.act(title, "Remove…");
    const dialog = this.browser.$('[role="dialog"].remove-chat');
    await dialog.waitForDisplayed({ timeoutMsg: "Remove chat opened" });
    const said = (await dialog.getText()).replace(/\s+/g, " ").trim();
    await dialog.$("button=Remove").click();
    await dialog.waitForDisplayed({ reverse: true, timeoutMsg: "Remove chat closed once the session was removed" });
    await holds(this.browser, async () => !(await this.order()).includes(title), `the Pane no longer lists ${title}`);
    return said;
  }

  /** New chat from a project's row: its New chat cell, shown under the pointer or the keyboard. */
  async newChatIn(project: string): Promise<void> {
    const cell = this.browser.$(`[aria-label="Chats"] button[aria-label="New chat in ${project}"]`);
    await cell.waitForExist({ timeoutMsg: `the ${project} row offers New chat` });
    await cell.click();
    await this.browser.$('[role="dialog"].new-chat').waitForDisplayed({ timeoutMsg: "New chat opened" });
  }

  /** Ask an installed agent to list the project's sessions, opening Workspace Trust. */
  async discoverAgent(agent: string): Promise<void> {
    const find = this.browser.$('[aria-label="Chats"]').$(`button=Find ${agent} chats`);
    await find.waitForDisplayed();
    await find.click();
  }

  /** Whether the Pane lists a native conversation with this visible title. */
  listsAgentSession(title: string): Promise<boolean> {
    return this.browser.execute((text) => [...document.querySelectorAll('[aria-label="Chats"] button')].some((row) => row.textContent?.includes(text)), title);
  }

  /** Open a listed native conversation by its visible title and agent. */
  async openAgentSession(title: string, agent: string): Promise<void> {
    const row = this.browser.$('[aria-label="Chats"]').$(`button*=${title}`);
    await row.waitForEnabled({ timeoutMsg: `the agent's saved session ${title} was listed` });
    if (!(await row.getText()).includes(agent)) throw new Error(`The ${title} row does not name ${agent}`);
    await row.click();
    await holds(this.browser, () => this.browser.execute((name, tabs) => {
      const selected = document.querySelector('[aria-label="Chats"] button.session[aria-current="true"] .title');
      const matches = [...document.querySelectorAll('[aria-label="Chats"] button.session .title')]
        .filter((row) => row.textContent?.trim() === name);
      const tab = document.querySelector<HTMLElement>(`${tabs} [role="tab"][aria-selected="true"]`);
      return matches.length === 1 && selected?.textContent?.trim() === name && tab?.textContent?.trim() === "Conversation"
        && tab.checkVisibility({ opacityProperty: true, visibilityProperty: true });
    }, title, SESSION_TABS), `the saved session ${title} appears once, is selected, and shows its Conversation`, ACP_IMPORT_TIMEOUT);
  }

  /** The branch New chat's dialog shows chosen, if it is open. */
  newChatBranch(): Promise<string | null> {
    return this.browser.execute(newChatBranch);
  }

  /** New chat has opened and selected the named project or branch. */
  private async newChatOn(branch: string): Promise<void> {
    await until(this.browser, () => this.newChatBranch(), (shown) => shown === branch, `New chat is open on ${branch}`);
  }

  /** The branch the Pane's selected session row names after its title. */
  shownBranch(): Promise<string> {
    return this.browser.execute(() => document.querySelector('[aria-label="Chats"] button.session[aria-current="true"] .branch')?.textContent?.trim() ?? "");
  }

  /** The model the shown session's selector names. */
  selected(): Promise<string> {
    return this.browser.$(`${MAIN} .composer button[aria-haspopup="menu"]`).getText();
  }

  async model(name: string, exclude?: string): Promise<void> {
    await this.browser.$(`${MAIN} .composer button[aria-haspopup="menu"]`).click();
    const menu = '[role="menu"][aria-label="Targets"]';
    if (exclude) {
      const other = this.browser.$(menu).$(`[role="menuitemradio"]=${exclude}`);
      await other.waitForDisplayed({ timeoutMsg: `the unfiltered menu shows ${exclude}` });
      await fill(this.browser, `${menu} input[aria-label="Filter targets"]`, name);
      await holds(this.browser, async () => !(await other.isDisplayed()), `filtering for ${name} excludes ${exclude}`);
    }
    const option = this.browser.$(menu).$(`[role="menuitemradio"]=${name}`);
    await option.waitForDisplayed();
    await option.click();
    await holds(this.browser, async () => !(await this.browser.$(menu).isDisplayed()) && (await this.selected()).includes(name), `${name} selected and its model menu closed`);
  }

  /** The permission card titled `title` in the conversation: its status, its option buttons and
   * the diffs it shows of the tool call it is about. */
  async permission(title: string): Promise<PermissionCard | null> {
    return this.browser.execute((name) => {
      const card = [...document.querySelectorAll<HTMLElement>('main[aria-label="Chat"] .permission')]
        .find((each) => each.getAttribute("aria-label") === `Permission request: ${name}`);
      if (!card) return null;
      return {
        status: card.querySelector(".perm-status")?.textContent?.trim() ?? "",
        options: [...card.querySelectorAll(".perm-actions button > span:first-child")].map((each) => each.textContent?.trim() ?? ""),
        diffs: [...card.querySelectorAll(".diff")].map((each) => each.getAttribute("aria-label") ?? ""),
        folded: card.querySelector("details:not([open])") !== null,
      };
    }, title);
  }

  /** Wait until the permission card titled `title` satisfies `holds`. */
  async permissionUntil(title: string, holds: (card: PermissionCard) => boolean, what: string, timeout?: number): Promise<PermissionCard> {
    return until(this.browser, () => this.permission(title), (card): card is PermissionCard => card !== null && holds(card), what, timeout) as Promise<PermissionCard>;
  }

  /** Unfold the line of the tool `title` and read its details: the diffs, the command output and
   * the exit code it shows, and the reason on its line when it failed. */
  async tool(title: string): Promise<{ diffs: string[]; output: string; exitCode: string | null; reason: string | null }> {
    // The line's words are in its spans; the verb span names the tool.
    const tool = this.browser.$(`//*[@role="log"]//details[summary[.//span[contains(concat(" ", normalize-space(@class), " "), " verb ") and normalize-space(.)=${JSON.stringify(title)}]]]`);
    const line = tool.$("summary");
    await line.waitForDisplayed({ timeoutMsg: `the tool ${title} has its line` });
    if ((await tool.getAttribute("open")) === null) await line.click();
    return this.browser.execute((name) => {
      const summary = [...document.querySelectorAll('[role="log"][aria-label="Conversation"] summary')]
        .find((each) => each.querySelector(".verb")?.textContent === name);
      const details = summary?.parentElement;
      const exit = [...(details?.querySelectorAll("dt") ?? [])].find((each) => each.textContent === "Exit code");
      return {
        diffs: [...(details?.querySelectorAll(".diff") ?? [])].map((each) => each.getAttribute("aria-label") ?? ""),
        output: details?.querySelector("pre.terminal")?.textContent ?? "",
        exitCode: exit?.nextElementSibling?.textContent ?? null,
        reason: summary?.querySelector(".failed")?.textContent ?? null,
      };
    }, title);
  }

  /** Click the option `name` on the permission card titled `title`. */
  async choosePermission(title: string, name: string): Promise<void> {
    const card = this.browser.$(`main[aria-label="Chat"] .permission[aria-label="Permission request: ${title}"]`);
    const option = card.$(".perm-actions").$(`button*=${name}`);
    await option.waitForEnabled({ timeoutMsg: `${name} on ${title} is enabled` });
    await option.click();
  }

  /** The newest plan card titled `title` in the conversation, if there is one. */
  async plan(title: string): Promise<PlanCard | null> {
    return this.browser.execute((name) => {
      const card = [...document.querySelectorAll<HTMLElement>('main[aria-label="Chat"] .plan-card')]
        .filter((each) => each.getAttribute("aria-label") === `Plan: ${name}`).at(-1);
      if (!card) return null;
      const texts = (selector: string) => [...card.querySelectorAll(selector)].map((each) => each.textContent?.trim() ?? "");
      return {
        status: card.querySelector(".perm-status")?.textContent?.trim() ?? "",
        plan: texts(".plan-text li"),
        code: texts(".plan-text code"),
        steps: texts('[role="group"][aria-label="Plan steps"] li'),
        touches: texts(".plan-touches .touched"),
        actions: texts(".perm-actions button > span:first-child"),
      };
    }, title);
  }

  /** Wait until the newest plan card titled `title` satisfies `holds`. */
  async planUntil(title: string, holds: (card: PlanCard) => boolean, what: string): Promise<PlanCard> {
    return until(this.browser, () => this.plan(title), (card): card is PlanCard => card !== null && holds(card), what) as Promise<PlanCard>;
  }

  /** Click `action` (Accept, Revise… or Reject) on the newest plan card titled `title`. */
  async choosePlan(title: string, action: "Accept" | "Revise…" | "Reject"): Promise<void> {
    const card = `(//main[@aria-label="Chat"]//*[contains(concat(" ", normalize-space(@class), " "), " plan-card ") and @aria-label=${JSON.stringify(`Plan: ${title}`)}])[last()]`;
    // A button's first words are the action; an option the agent may keep says so under them.
    const button = this.browser.$(`${card}//button[span[1][normalize-space(.)=${JSON.stringify(action)}]]`);
    await button.waitForEnabled({ timeoutMsg: `${action} on the plan card ${title} is enabled` });
    await button.click();
  }

  /** Type `text` after what the composer holds, at its end. */
  async append(text: string): Promise<void> {
    const composer = this.browser.$(`${MAIN} textarea[aria-label="Message"]`);
    const before = await composer.getValue();
    await composer.addValue(text);
    await holds(this.browser, async () => (await composer.getValue()) === before + text, `the composer shows ${text} typed after ${before}`);
  }

  /** Read the Trust workspace modal's agent, scope, executable and SHA-256 facts, run `meanwhile`
   * while it still stands unanswered, then answer it. */
  async trustWorkspace(meanwhile: () => Promise<void> = async () => {}, answer: "Trust and continue" | "Cancel" = "Trust and continue"):
    Promise<{ agent: string; scope: string; executable: string; sha256: string; text: string }> {
    const selector = '[role="dialog"].trust-workspace';
    const dialog = this.browser.$(selector);
    await dialog.waitForDisplayed({ timeoutMsg: "Trust workspace dialog opened" });
    const facts = await this.browser.execute((query) => {
      const root = document.querySelector<HTMLElement>(query);
      const map: Record<string, string> = {};
      for (const term of root?.querySelectorAll("dl.trust-facts > dt") ?? []) {
        map[term.textContent?.trim() ?? ""] = (term.nextElementSibling as HTMLElement | null)?.textContent?.replace(/\s+/g, " ").trim() ?? "";
      }
      return {
        agent: map.Agent ?? "",
        scope: map.Scope ?? "",
        executable: map.Executable ?? "",
        sha256: map["SHA-256"] ?? "",
        text: root?.innerText.replace(/\s+/g, " ").trim() ?? "",
      };
    }, selector);
    await meanwhile();
    const button = dialog.$(`button=${answer}`);
    await button.waitForEnabled({ timeoutMsg: `${answer} is enabled` });
    await button.click();
    await dialog.waitForDisplayed({ reverse: true, timeoutMsg: "Trust workspace dialog closed" });
    return facts;
  }

  async question(text: string, state: "Waiting for your answer" | "Answered" | "Cancelled"): Promise<void> {
    await holds(this.browser, () => this.browser.execute((log, question, status) => {
      const card = [...document.querySelectorAll(`${log} [aria-label="Agent question"]`)].at(-1);
      return !!card?.textContent?.includes(question) && card.querySelector('[role="status"]')?.textContent?.trim() === status;
    }, LOG, text, state), `the latest agent question about ${text} is ${state}`,
    state === "Waiting for your answer" ? ACP_START_TIMEOUT : undefined);
  }

  async answerQuestion(option: string): Promise<void> {
    const form = this.browser.$(`${LOG} [aria-label="Agent question"] form`);
    await form.$(`label*=${option}`).click();
    const answer = form.$("button=Answer");
    await answer.waitForEnabled();
    await answer.click();
  }

  async cancelQuestion(): Promise<void> {
    await this.browser.$(`${LOG} [aria-label="Agent question"] form`).$("button=Cancel question").click();
  }

  /** Search the sessions: Search in the Pane's top row turns into its field, then the text. */
  async filter(text: string): Promise<void> {
    const field = '[aria-label="Chats"] input[aria-label="Search chats"]';
    if (!(await this.browser.$(field).isExisting())) {
      await this.browser.$('[aria-label="Chats"] button[aria-label="Search chats"]').click();
      await holds(this.browser, () => this.browser.execute((query) => document.activeElement === document.querySelector(query), field), "the search field took the top row, focused");
    }
    await fill(this.browser, field, text);
  }

  /** Esc in the emptied search field: the top row is New chat and Search again. */
  async closeFilter(): Promise<void> {
    const field = '[aria-label="Chats"] input[aria-label="Search chats"]';
    await fill(this.browser, field, "");
    await press(this.browser, ["Escape"], async () => !(await this.browser.$(field).isExisting())
      && await this.browser.$('[aria-label="Chats"]').$("button=New chat").isDisplayed(), "the top row is New chat and Search again");
  }

  /** The first-run checklist where the main area says how to start (J-CHAT-FIRST-RUN), each
   * step's name, whether it is marked done and its action, if it shows one; null without it. */
  firstRun(): Promise<{ name: string; done: boolean; action: string | null; usable: boolean }[] | null> {
    return this.browser.execute((main) => {
      const list = document.querySelector(`${main} section[aria-labelledby="first-run-title"]`);
      if (!list) return null;
      return [...list.querySelectorAll("li")].map((step) => {
        const action = step.querySelector("button");
        return {
          name: step.querySelector(".step-name")?.textContent?.trim() ?? "",
          done: step.querySelector('[role="img"]')?.getAttribute("aria-label") === "Done",
          action: action?.textContent?.trim() ?? null,
          usable: !!action && !action.disabled,
        };
      });
    }, MAIN);
  }

  /** Wait until the checklist marks done exactly the steps `done` names, in its order, each
   * other step showing its action; returns the steps. */
  async firstRunUntil(done: string[], what: string): Promise<{ name: string; done: boolean; action: string | null; usable: boolean }[]> {
    const steps = await until(this.browser, () => this.firstRun(), (shown) => !!shown && shown.length === 3
      && shown.every((step) => step.done === done.includes(step.name.replace(/^\d+\. /, "")) && (step.done ? step.action === null : step.action !== null)), what);
    return steps!;
  }

  /** What the main area says with no session shown, once no checklist stands there. */
  async startLine(): Promise<string> {
    const line = await until(this.browser, () => this.browser.execute((main) => document.querySelector(`${main} section[aria-labelledby="first-run-title"]`)
      ? null : document.querySelector(`${main} .start .empty`)?.textContent?.trim() ?? null, MAIN), (said) => !!said, "the main area says how to start, without the checklist");
    return line!;
  }

  /** Open `folder` as a project from Open folder…, in the first-run checklist or after the
   * Pane's projects, and wait until New chat opens on it (J-PROJECT-OPEN). */
  async openFolder(folder: string, from: "checklist" | "pane", branch: string): Promise<void> {
    const opener = from === "checklist"
      ? this.browser.$(`${MAIN} section[aria-labelledby="first-run-title"]`).$("button=Open folder…")
      : this.browser.$('[aria-label="Chats"]').$("button=Open folder…");
    await opener.waitForClickable({ timeoutMsg: `timed out: the ${from} offers Open folder…` });
    await opener.click();
    const dialog = '[role="dialog"].open-folder';
    await this.browser.$(dialog).waitForDisplayed({ timeoutMsg: "timed out: Open folder opened" });
    await fill(this.browser, `${dialog} input[aria-label="Folder"]`, folder);
    await this.browser.$(dialog).$("button=Open").click();
    await this.browser.$(dialog).waitForDisplayed({ reverse: true, timeoutMsg: "timed out: Open folder closed once the folder was opened" });
    await this.newChatOn(branch);
  }

  /** Close New chat without creating a session. */
  async cancelNewChat(): Promise<void> {
    await this.browser.$(DIALOG).$("button=Cancel").click();
    await this.browser.$(DIALOG).waitForDisplayed({ reverse: true, timeoutMsg: "timed out: New chat closed" });
  }

  /** The starters the shown empty session offers (J-CHAT-STARTERS), by name, with whether each
   * can be used now. */
  starters(): Promise<{ name: string; usable: boolean }[]> {
    return this.browser.execute((main) => [...document.querySelectorAll<HTMLButtonElement>(`${main} [role="group"][aria-label="Start with"] button`)]
      .map((card) => ({ name: document.getElementById(card.getAttribute("aria-labelledby") ?? "")?.textContent?.trim() ?? "", usable: !card.disabled })), MAIN);
  }

  /** Click the starter `name`, once it can be used, and wait until the conversation shows the
   * message it sent and the starters are gone. */
  async start(name: string, says: string): Promise<void> {
    await until(this.browser, () => this.starters(), (shown) => shown.some((card) => card.name === name && card.usable), `the starter ${name} can be used`);
    await this.browser.$(`${MAIN} [role="group"][aria-label="Start with"]`).$(`button*=${name}`).click();
    await this.says(says);
    await holds(this.browser, async () => (await this.starters()).length === 0, "the starters are gone once a message was sent");
  }

  /** The projects in the Pane, in order, each with whether it is open. */
  projects(): Promise<{ name: string; open: boolean }[]> {
    return this.browser.execute(() => [...document.querySelectorAll<HTMLElement>('[aria-label="Chats"] button.project')]
      .map((row) => ({ name: row.innerText.trim(), open: row.getAttribute("aria-expanded") === "true" })));
  }

  /** Click a project's row: it folds, or unfolds. */
  async toggleProject(name: string): Promise<void> {
    const row = this.browser.$('[aria-label="Chats"]').$(`button.project=${name}`);
    const was = await row.getAttribute("aria-expanded");
    await row.click();
    await holds(this.browser, async () => await row.getAttribute("aria-expanded") !== was, `${name} ${was === "true" ? "folded" : "unfolded"}`);
  }

  /** Find in the conversation from the stage header's Find, typing `text`; what the field says. */
  async find(text: string): Promise<string> {
    const field = `${MAIN} > header input[aria-label="Find in the conversation"]`;
    const had = await this.browser.$(field).isExisting();
    const before = had ? await this.browser.execute((main) => document.querySelector(`${main} > header .find [role="status"]`)?.textContent?.trim() ?? "", MAIN) : "";
    if (!had) {
      await this.browser.$(`${MAIN} > header button[aria-label^="Find ("]`).click();
      await holds(this.browser, () => this.browser.execute((query) => document.activeElement === document.querySelector(query), field), "the find field took Find's place, focused");
    }
    await fill(this.browser, field, text);
    return (await until(this.browser, () => this.browser.execute((main, selector) => ({
      value: document.querySelector<HTMLInputElement>(selector)?.value ?? "",
      said: document.querySelector(`${main} > header .find [role="status"]`)?.textContent?.trim() ?? "",
    }), MAIN, field), ({ value, said }) => value === text && said !== "" && said !== before, "the find field says what it found")).said;
  }

  /** What the find field says: which place of how many, or that none matches. */
  findCount(): Promise<string> {
    return until(this.browser, () => this.browser.execute((main) => document.querySelector(`${main} > header .find [role="status"]`)?.textContent?.trim() ?? "", MAIN),
      (said) => said !== "", "the find field says what it found");
  }

  /** Enter (or Shift+Enter) in the find field: the next (or previous) place is shown. */
  async findStep(back = false): Promise<string> {
    const before = await this.findCount();
    await press(this.browser, back ? ["Shift", "Enter"] : ["Enter"], async () => (await this.findCount()) !== before || before === "1 of 1", "another place is shown");
    return this.findCount();
  }

  /** Read the WebView's painted text ranges, not the Find counter: all marks in the conversation,
   * which one is current, and which are inside the reading viewport. */
  async findMarks(expected: { text: string; current: boolean; inView: boolean }[]): Promise<void> {
    await until(this.browser, () => this.browser.execute((selector) => {
      const log = document.querySelector(selector);
      if (!log) return null;
      const frame = log.getBoundingClientRect();
      const marks = CSS.highlights.get("chat-find");
      const current = CSS.highlights.get("chat-find-current");
      return [...(marks ?? [])].filter((range) => log.contains(range.startContainer)).map((range) => ({
        text: range.startContainer.textContent?.slice(range.startOffset, range.endOffset) ?? "",
        current: current?.has(range) ?? false,
        inView: range instanceof Range && [...range.getClientRects()].some((rect) =>
          rect.width > 0 && rect.height > 0 && rect.top >= frame.top && rect.bottom <= frame.bottom && rect.left >= frame.left && rect.right <= frame.right),
      }));
    }, `${MAIN} ${LOG}`), (shown) => shown?.length === expected.length && shown.every((mark, at) =>
      mark.text === expected[at].text && mark.current === expected[at].current && mark.inView === expected[at].inView), `conversation marks read ${JSON.stringify(expected)}`);
  }

  /** Esc in the find field: Find's icon is back. */
  async closeFind(): Promise<void> {
    await press(this.browser, ["Escape"], async () => !(await this.browser.$(`${MAIN} > header input[aria-label="Find in the conversation"]`).isExisting()), "the find field closed");
  }

  /** The reply card over the graph: its head (the message sent from Graph), whether it is open,
   * and its reply's text; null while there is none. */
  reply(): Promise<{ said: string; open: boolean; text: string } | null> {
    return this.browser.execute((main) => {
      const card = document.querySelector<HTMLElement>(`${main} [role="group"][aria-label="Chat"] section[aria-label="Reply"]`);
      if (!card?.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return null;
      const head = card.querySelector<HTMLElement>(".reply-head");
      const body = card.querySelector<HTMLElement>(".reply-body");
      return {
        said: head?.querySelector(".said")?.textContent?.trim() ?? "",
        open: head?.getAttribute("aria-expanded") === "true",
        text: body?.checkVisibility({ opacityProperty: true, visibilityProperty: true }) ? body.innerText.trim() : "",
      };
    }, MAIN);
  }

  /** Click the reply card's head: it folds to the head, or unfolds. */
  async toggleReply(): Promise<void> {
    const before = await this.reply();
    await this.browser.$(`${MAIN} section[aria-label="Reply"] .reply-head`).click();
    await holds(this.browser, async () => (await this.reply())?.open === !before?.open, "the reply card folded or unfolded");
  }

  /** In Graph: the floating chat's box and the canvas's, to check it floats over the canvas's
   * bottom, centred left of the Detail. */
  floating(): Promise<{ chat: { left: number; right: number; bottom: number }; canvas: { left: number; right: number; bottom: number }; detail: number | null } | null> {
    return this.browser.execute((main) => {
      const chat = document.querySelector(`${main} [role="group"][aria-label="Chat"]`)?.getBoundingClientRect();
      const canvas = document.querySelector(`${main} [data-graph-area]`)?.getBoundingClientRect();
      const detail = document.querySelector(`${main} aside[aria-label="Detail"]`)?.getBoundingClientRect();
      if (!chat || !canvas) return null;
      return { chat: { left: chat.left, right: chat.right, bottom: chat.bottom }, canvas: { left: canvas.left, right: canvas.right, bottom: canvas.bottom }, detail: detail ? detail.left : null };
    }, MAIN);
  }

  /** The selected session's title in the Chat Pane. */
  shownTitle(): Promise<string> {
    return this.browser.execute(() => document.querySelector<HTMLElement>('[aria-label="Chats"] button.session[aria-current="true"] .title')?.innerText.trim() ?? "");
  }

  async sessionsUntil(titles: string[]): Promise<void> {
    const read = () => this.browser.execute(() => [...document.querySelectorAll<HTMLElement>('[aria-label="Chats"] button.session .title')]
      .map((title) => title.innerText.trim()).sort());
    await until(this.browser, read, (found) => JSON.stringify(found) === JSON.stringify(titles.toSorted()), `Chat lists ${titles.join(", ")}`);
  }

  async openSaved(title: string, gutter = false): Promise<void> {
    const saved = this.browser.$('[aria-label="Chats"]').$(`button.session*=${title}`);
    await saved.waitForDisplayed();
    if (gutter) await clickRowGutter(this.browser, await saved.getElement(), 'section[aria-label="Chats"]');
    else await saved.click();
    await holds(this.browser, async () => (await saved.getAttribute("aria-current")) === "true", `the saved session ${title} is selected`);
  }

  /** Type in the focused composer without sending. */
  async enter(text: string): Promise<void> {
    await fill(this.browser, `${MAIN} textarea[aria-label="Message"]`, text);
  }

  /** What the composer holds, whether it offers commands, and whether Trust was requested. */
  composeState(): Promise<{ draft: string; commands: boolean; trust: boolean }> {
    return this.browser.execute((main) => ({
      draft: document.querySelector<HTMLTextAreaElement>(`${main} textarea[aria-label="Message"]`)?.value ?? "",
      commands: !!document.querySelector(`${main} [role="listbox"][aria-label="Commands"]`),
      trust: !!document.querySelector('[role="dialog"].trust-workspace'),
    }), MAIN);
  }

  async send(text: string, conversation = true): Promise<void> {
    await this.enter(text);
    await this.sendTyped();
    if (conversation) await this.says(text);
  }

  /** Type `typed` in the composer and choose the command `name` from the list it opens;
   * returns what the composer then holds. */
  async command(typed: string, name: string): Promise<string> {
    const composer = this.browser.$(`${MAIN} textarea[aria-label="Message"]`);
    await fill(this.browser, `${MAIN} textarea[aria-label="Message"]`, typed);
    const option = this.browser.$(`${MAIN} [role="listbox"][aria-label="Commands"]`).$(`button[role="option"]*=/${name}`);
    await option.waitForDisplayed({ timeoutMsg: `the composer lists /${name}` });
    await option.click();
    await holds(this.browser, async () => (await composer.getValue()).startsWith(`/${name}`), `the composer holds /${name}`);
    return composer.getValue();
  }

  /** Write `text` in the composer in place of what it held, without sending it. */
  async write(text: string): Promise<void> {
    await fill(this.browser, `${MAIN} textarea[aria-label="Message"]`, text);
  }

  /** Type `typed` at the composer's caret and name `name` from the `@` list's `group`
   * (J-CHAT-MENTION); returns what the composer then holds. */
  async mention(typed: string, group: "Files" | "Artifacts" | "Runs", name: string): Promise<string> {
    const composer = this.browser.$(`${MAIN} textarea[aria-label="Message"]`);
    const before = await composer.getValue();
    await composer.addValue(typed);
    await holds(this.browser, async () => (await composer.getValue()) === before + typed, `the composer shows ${typed} typed`);
    const option = this.browser.$(`${MAIN} [role="listbox"][aria-label="Mentions"] [role="group"][aria-label="${group}"]`).$(`button[role="option"]*=${name}`);
    await option.waitForDisplayed({ timeoutMsg: `the @ list offers ${name} under ${group}` });
    await option.click();
    await holds(this.browser, async () => (await composer.getValue()).endsWith(`@${name} `), `the composer names @${name}`);
    return composer.getValue();
  }

  /** The names of what waits above the composer's text, in order. */
  async attached(): Promise<string[]> {
    const chips = this.browser.$(COMPOSER_CHIPS);
    if (!(await chips.isExisting())) return [];
    return chips.$$("li").map(async (chip) => (await chip.getText()).trim());
  }

  /** The names of what the conversation's last message with attachments shows under it. */
  async sentAttachments(): Promise<string[]> {
    const lists = await this.browser.$$(`${LOG} ul[aria-label="Attachments"]`).getElements();
    const last = lists.at(-1);
    return last ? last.$$("li").map(async (item) => (await item.getText()).trim()) : [];
  }

  /** Send what the composer holds. */
  async sendTyped(): Promise<void> {
    const send = this.browser.$(`${MAIN} button[aria-label="Send (Enter)"]`);
    await send.waitForEnabled({ timeoutMsg: "Send is enabled for the typed message" });
    await send.click();
  }

  /** The composer's context gauge, its visible percentage and its spoken token count. */
  async usage(share: string, tokens: string): Promise<void> {
    const meter = this.browser.$(`${MAIN} [role="meter"][aria-label="Context used"]`);
    await holds(this.browser, async () => (await meter.isDisplayed()) && (await meter.getText()).split(/\s+/).includes(share)
      && (await meter.getAttribute("aria-valuetext")) === tokens, `the context gauge shows ${share} and reads ${tokens}`);
  }

  /** Click the composer's context gauge, opening its usage popover if it is not open, and
   * read the popover's sums by their names once `ok` holds them. */
  async usagePopoverUntil(ok: (sums: Record<string, string>) => boolean, what: string): Promise<Record<string, string>> {
    const gauge = this.browser.$(`${MAIN} button[aria-haspopup="dialog"][aria-label^="Usage: "]`);
    if ((await gauge.getAttribute("aria-expanded")) !== "true") await gauge.click();
    const read = () => this.browser.execute((main) => {
      const popover = document.querySelector(`${main} [role="dialog"][aria-label="Usage"]`);
      if (!popover) return null;
      return Object.fromEntries([...popover.querySelectorAll("dt")].map((term) =>
        [term.textContent?.trim() ?? "", term.nextElementSibling?.textContent?.trim() ?? ""]));
    }, MAIN);
    return (await until(this.browser, read, (sums) => !!sums && ok(sums), what))!;
  }

  /** Click Usage in Settings in the open usage popover: the popover closes and Settings opens. */
  async usageInSettings(): Promise<void> {
    await this.browser.$(MAIN).$('[role="dialog"][aria-label="Usage"]').$("button=Usage in Settings").click();
    await holds(this.browser, async () => !(await this.browser.$(`${MAIN} [role="dialog"][aria-label="Usage"]`).isExisting()), "the usage popover closed");
  }

  /** Attach a link to the next message through the composer's link field. */
  async attachLink(uri: string): Promise<void> {
    await this.browser.$(`${MAIN} button[aria-label="Attach a link"]`).click();
    await fill(this.browser, `${MAIN} input[aria-label="Link to attach"]`, uri);
    await this.browser.$(MAIN).$("button=Attach link").click();
    await holds(this.browser, async () => {
      const chips = this.browser.$(COMPOSER_CHIPS);
      return (await chips.isExisting()) && (await chips.getText()).includes(uri);
    }, `the composer holds the link ${uri}`);
  }

  /** Wait until the conversation shows an image named `name`. */
  async showsImage(name: string): Promise<void> {
    await holds(this.browser, () => this.browser.$(`${LOG} img[alt="${name}"]`).isDisplayed(), `Chat shows ${name}`);
  }

  /** The conversation's text as shown. */
  conversation(): Promise<string> {
    return this.browser.$(LOG).getText();
  }

  async says(text: string): Promise<void> {
    await holds(this.browser, async () => (await this.browser.$(LOG).getText()).includes(text), `Chat shows ${text}`);
  }

  reading(run: string): Promise<{ top: number; atEnd: boolean; reference: boolean }> {
    return this.browser.execute((selector, id) => {
      const log = document.querySelector<HTMLElement>(selector);
      if (!log) return { top: -1, atEnd: false, reference: false };
      const frame = log.getBoundingClientRect();
      const card = log.querySelector(`[data-run=${JSON.stringify(id)}]`)?.getBoundingClientRect();
      return { top: log.scrollTop, atEnd: log.scrollHeight - log.clientHeight - log.scrollTop <= 2,
        reference: !!card && frame.height > 0 && card.top >= frame.top && card.bottom <= frame.bottom };
    }, `${MAIN} ${LOG}`, run);
  }

  async scrollUp(run: string): Promise<void> {
    const before = await this.reading(run);
    await scrollViewport(this.browser, await this.browser.$(`${MAIN} ${LOG}`).getElement(), -10000);
    await holds(this.browser, async () => (await this.reading(run)).top < before.top && !(await this.reading(run)).atEnd
      && await this.browser.$(MAIN).$("button=Scroll to end").isDisplayed(), "the conversation is scrolled up and Scroll to end is shown");
  }

  async scrollToEnd(run: string): Promise<void> {
    const button = this.browser.$(MAIN).$("button=Scroll to end");
    await button.waitForDisplayed({ timeoutMsg: "Scroll to end shows while reading an earlier part of the conversation" });
    await button.click();
    await holds(this.browser, async () => (await this.reading(run)).atEnd && !(await button.isDisplayed()), "the conversation is back at its end and follows again");
  }

  async runCard(): Promise<string> {
    return (await until(this.browser, () => this.browser.execute((log) => document.querySelector(`${log} [data-run]`)?.getAttribute("data-run") ?? "", LOG),
      (run) => /^run-/.test(run), "Chat shows a Run card"));
  }

  /** The Runs the conversation refers to, in order, once it shows `count` of them. */
  /** The lines the shown session's MCP notice says, once `ok` holds for them (J-CHAT-MCP). */
  async mcpNotice(ok: (lines: string[]) => boolean, what: string): Promise<string[]> {
    return until(this.browser, () => this.browser.execute((log) => [...document.querySelectorAll(`${log} [role="group"][aria-label="MCP servers"] [role="status"]`)]
      .map((line) => line.textContent?.replace(/\s+/g, " ").trim() ?? ""), LOG), ok, what);
  }

  /** Click the MCP notice's MCP settings. */
  async openMcpSettings(): Promise<void> {
    await this.browser.$(`${LOG} [role="group"][aria-label="MCP servers"]`).$("button=MCP settings").click();
  }

  async runCards(count: number): Promise<string[]> {
    return until(this.browser, () => this.browser.execute((log) => [...document.querySelectorAll(`${log} [data-run]`)].map((card) => card.getAttribute("data-run") ?? ""), LOG),
      (runs) => runs.length === count && runs.every((run) => /^run-/.test(run)), `Chat shows ${count} Run cards`);
  }

  async runStatus(run: string, status: string): Promise<void> {
    const verdict = this.browser.$(`${LOG} [data-run=${JSON.stringify(run)}] b`);
    await holds(this.browser, async () => await verdict.getText() === status, `${run}'s Chat card shows ${status}`);
  }

  async emptySession(): Promise<void> {
    await holds(this.browser, async () => (await this.browser.$(LOG).getText()).trim() === "", "the other Chat conversation is empty");
  }

  async openRun(run: string): Promise<void> {
    await this.browser.$(`${LOG} [data-run=${JSON.stringify(run)}]`).$("button=Open in Verify").click();
  }

  /** Wait until the shown session's turn runs: Send reads Stop. */
  /** What the shown conversation holds and whether its turn still runs, as the window shows them
   * now, without waiting for either to change. */
  now(): Promise<{ text: string; running: boolean }> {
    return this.browser.execute((main, log) => {
      const shown = document.querySelector<HTMLElement>(main);
      return {
        text: shown?.querySelector<HTMLElement>(log)?.innerText ?? "",
        running: !!shown?.querySelector('button[aria-label="Stop (Esc)"]'),
      };
    }, MAIN, LOG);
  }

  async working(): Promise<void> {
    await this.browser.$(`${MAIN} button[aria-label="Stop (Esc)"]`).waitForDisplayed({ timeoutMsg: "timed out: the turn runs and Send reads Stop" });
  }

  async finished(): Promise<void> {
    await this.browser.$(`${MAIN} button[aria-label="Send (Enter)"]`).waitForDisplayed({ timeoutMsg: "the turn ended and the composer shows Send again" });
  }

  async stop(kept: string): Promise<void> {
    await this.browser.$(`${MAIN} button[aria-label="Stop (Esc)"]`).click();
    await holds(this.browser, () => this.browser.execute((selector, partial) =>
      [...document.querySelectorAll<HTMLElement>(`${selector} .turn`)].some((turn) =>
        turn.querySelector("p.end")?.textContent?.trim() === "Stopped" && turn.innerText.includes(partial)),
    `${MAIN} ${LOG}`, kept), "the stopped turn keeps its partial response in the conversation");
  }

  /** The conversation's Changed lines, once there are `count` of them, in its order. */
  changedLines(count: number): Promise<string[]> {
    return until(this.browser, () => this.browser.execute((log) => [...document.querySelectorAll<HTMLElement>(`${log} button.changed`)]
      .map((line) => line.textContent?.replace(/\s+/g, " ").trim() ?? ""), `${MAIN} ${LOG}`), (lines) => lines.length === count, `the conversation has ${count} Changed lines`);
  }

  /** Click the conversation's `at`th Changed line and wait until Changes shows. */
  async openChanges(at: number): Promise<void> {
    const line = this.browser.$$(`${MAIN} ${LOG} button.changed`)[at];
    await line.click();
    await this.browser.$(CHANGES).waitForDisplayed({ timeoutMsg: "the Changed line opened Changes" });
  }

  /** What Changes shows, or null while it is closed. */
  changes(): Promise<ChangesShown | null> {
    return this.browser.execute((query) => {
      const panel = document.querySelector<HTMLElement>(query);
      if (!panel) return null;
      const text = (element: Element | null) => element?.textContent?.replace(/\s+/g, " ").trim() ?? "";
      const list = panel.querySelector('ul[aria-label="Would run"]');
      const none = [...panel.querySelectorAll('section[aria-label="Would run"] p')].some((line) => text(line) === "Nothing would run again.");
      return {
        scope: text(panel.querySelector('[role="tab"][aria-selected="true"]')),
        total: text(panel.querySelector(".total")),
        wouldRun: list ? [...list.querySelectorAll("li .mono")].map(text) : none ? [] : null,
        files: [...panel.querySelectorAll('[role="group"][aria-label^="Changes to "]')].map((file) => `${text(file.querySelector(".path"))} ${text(file.querySelector(".counts"))}`),
        note: text(panel.querySelector(".note")),
      };
    }, CHANGES);
  }

  async changesUntil(ok: (shown: ChangesShown) => boolean, what: string): Promise<ChangesShown> {
    return until(this.browser, () => this.changes(), (shown): shown is ChangesShown => shown !== null && ok(shown), what, ACP_START_TIMEOUT) as Promise<ChangesShown>;
  }

  /** Choose whose edits Changes shows by its plain text choice. */
  async changesScope(scope: "This turn" | "This session"): Promise<void> {
    await this.browser.$(CHANGES).$(`[role="tab"]=${scope}`).click();
    await holds(this.browser, async () => (await this.changes())?.scope === scope, `Changes shows ${scope}`);
  }

  /** Comment `comment` on the line reading `line` of `path` in Changes and add it to the
   * message; wait until the composer holds it. */
  async commentOnLine(path: string, line: string, comment: string): Promise<void> {
    const file = this.browser.$(CHANGES).$(`[role="group"][aria-label=${JSON.stringify(`Changes to ${path}`)}]`);
    const row = file.$(`.//button[contains(concat(" ", normalize-space(@class), " "), " line ") and .//span[contains(concat(" ", normalize-space(@class), " "), " text ") and .=${JSON.stringify(line)}]]`);
    await row.click();
    const field = `${CHANGES} textarea[aria-label="Comment on this line"]`;
    await this.browser.$(field).waitForDisplayed({ timeoutMsg: `a comment field opened under ${line}` });
    await fill(this.browser, field, comment);
    await this.browser.$(CHANGES).$("button=Add to message").click();
    await holds(this.browser, async () => (await this.composeState()).draft.endsWith(comment), "the comment stands in the composer");
  }

  async closeChanges(): Promise<void> {
    await this.browser.$(CHANGES).$('button[aria-label="Close (Esc)"]').click();
    await this.browser.$(CHANGES).waitForExist({ reverse: true, timeoutMsg: "Changes closed" });
  }

  /** Open the side chat from the stage header's Side chat and wait until it shows. */
  async openSide(): Promise<void> {
    await this.browser.$(`${MAIN} [role="toolbar"] button[aria-label="Side chat"]`).click();
    await this.browser.$(SIDE).waitForDisplayed({ timeoutMsg: "Side chat opened beside the conversation" });
  }

  /** Ask about Run `run` from its reference in the conversation: a side chat opens with the Run
   * attached. */
  async askAboutRun(run: string): Promise<void> {
    await this.browser.$(`${MAIN} ${LOG} [data-run=${JSON.stringify(run)}]`).$("button=Ask about this Run").click();
    await this.sideUntil((shown) => shown.attached.includes(run), `the side chat holds ${run} attached`);
  }

  /** What the side chat shows, or null while it is closed. */
  side(): Promise<SideShown | null> {
    return this.browser.execute((query) => {
      const panel = document.querySelector<HTMLElement>(query);
      if (!panel) return null;
      return {
        log: panel.querySelector<HTMLElement>('[role="log"][aria-label="Side chat"]')?.innerText ?? "",
        attached: [...panel.querySelectorAll('ul[aria-label="Attachments"] .chip-name')].map((chip) => chip.textContent?.trim() ?? ""),
        running: panel.querySelector('button[aria-label="Stop (Esc)"]') !== null,
      };
    }, SIDE);
  }

  async sideUntil(ok: (shown: SideShown) => boolean, what: string): Promise<SideShown> {
    return until(this.browser, () => this.side(), (shown): shown is SideShown => shown !== null && ok(shown), what, ACP_START_TIMEOUT) as Promise<SideShown>;
  }

  /** Type `text` in the side chat's composer and send it with its Send. */
  async sideSend(text: string): Promise<void> {
    const field = `${SIDE} textarea[aria-label="Side chat message"]`;
    await fill(this.browser, field, text);
    await this.browser.$(SIDE).$('button[aria-label="Send (Enter)"]').click();
    await this.sideUntil((shown) => shown.log.includes(text), "the side chat shows the message sent");
  }

  /** Quote the side chat's newest answer into the conversation's composer, and wait until the
   * composer holds it. */
  async quoteSide(): Promise<void> {
    // The answer streams before its turn ends. Quote appears only on the ended answer.
    const quote = this.browser.$(SIDE).$('(.//button[normalize-space(.)="Quote in chat"])[last()]');
    await quote.waitForClickable({ timeoutMsg: "Quote in chat is ready beneath the ended side turn" });
    await quote.click();
    await holds(this.browser, async () => (await this.composeState()).draft.includes("From the side chat:"), "the quoted answer stands in the composer");
  }

  async closeSide(): Promise<void> {
    await this.browser.$(SIDE).$('button[aria-label="Close (Esc)"]').click();
    await this.browser.$(SIDE).waitForExist({ reverse: true, timeoutMsg: "the side chat closed" });
  }

  /** The end-of-turn status lines (`Stopped`, `Interrupted · …`, error text) shown in the conversation. */
  turnEnds(): Promise<string[]> {
    return this.browser.execute((selector) => [...document.querySelectorAll<HTMLElement>(`${selector} .turn p.end`)]
      .map((line) => line.textContent?.replace(/\s+/g, " ").trim() ?? ""), `${MAIN} ${LOG}`);
  }
}
