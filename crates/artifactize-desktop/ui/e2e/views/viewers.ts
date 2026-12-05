// The app's windows beside the main one, as a person sees them: an Artifact Viewer (its strip,
// File Explorer, Markdown, Artifactize Viewer, a plugin's page) and the pet overlay; and, in the
// main window, what leads to them: Review's list and review, its Points and the bottom bar's
// modes. WebDriver reaches one window at a time: each view switches to its window first.
import { fill } from "../keys.ts";
import { callWindow } from "../portable.ts";
import { drewPage, holds, until } from "./wait.ts";

const MAIN = "main";
const PET = "pet";
const VIEWER = "viewer-";
const REVIEW = `[aria-label="Review's main area"] section[aria-label="Human review"]`;

/** The pet overlay as read: its head row, its Points, its issues, its GREEN and RED tabs as they
 * read in order and how many are Verdict radios, the chosen verdict, Point and why it is off,
 * why Submit waits, and what it says went wrong. */
export type Pet = { head: string; points: string[]; issues: string[]; choices: string[]; radios: number; verdict: string; point: boolean; why: string; waits: string; refusal: string };

export class Windows {
  private readonly browser: WebdriverIO.Browser;

  constructor(browser: WebdriverIO.Browser) {
    this.browser = browser;
  }

  /** The window labels open now. */
  private handles(): Promise<string[]> {
    return this.browser.getWindowHandles();
  }

  /** Reach the window whose label `matches` once it is open; its label. */
  private async reach(matches: (label: string) => boolean, what: string): Promise<string> {
    const label = await until(this.browser, async () => (await this.handles()).find(matches) ?? "", (found) => found !== "", what);
    await this.browser.switchToWindow(label);
    await drewPage(this.browser, `${label} drew its page`);
    return label;
  }

  /** Back to the main window. */
  async main(): Promise<void> {
    await this.browser.switchToWindow(MAIN);
  }

  /** The Artifact Viewer windows open now. */
  async viewers(): Promise<string[]> {
    return (await this.handles()).filter((label) => label.startsWith(VIEWER));
  }

  // -------------------------------------------------------------------------------
  // The main window

  /** Click the bottom bar's mode `name`: its workspace shows. */
  async mode(name: "Chat" | "Verify" | "Review"): Promise<void> {
    await this.main();
    await this.browser.$('nav[aria-label="Modes"]').$(`button*=${name}`).click();
    await holds(this.browser, () => this.browser.execute((shown) => document.querySelector(`main[aria-label="${shown}"]`)?.hasAttribute("hidden") === false, name), `${name} shown`);
  }

  /** Open the review of `evalId` from Review's list, and claim it. */
  async claimReview(evalId: string): Promise<void> {
    await this.main();
    const option = this.browser.$('[role="listbox"][aria-label="Human reviews"]').$(`[role="option"]*=${evalId}`);
    await option.waitForExist({ timeout: 15000, timeoutMsg: `timed out: Review lists ${evalId}` });
    await option.click();
    await holds(this.browser, () => this.browser.execute((expected) => document.querySelector('[aria-label="Human reviews"] [role="option"][aria-selected="true"]')?.textContent?.includes(expected) === true
      && !!document.querySelector(`[aria-label="Review's main area"] [aria-label="Human review"] [aria-label="Instruction"]`), evalId), `the review of ${evalId} opened`);
    await this.browser.$(REVIEW).$("button=Claim to review").click();
    await holds(this.browser, async () => (await this.browser.$(`${REVIEW} [aria-label="Decision"] .stage`).getText()) === "Yours", `the review of ${evalId} claimed`);
  }

  /** Click the shown review's tool `name`: a viewer tool's window opens; its label. */
  async runTool(name: string): Promise<string> {
    await this.main();
    const before = await this.viewers();
    const button = this.browser.$(REVIEW).$('[role="group"][aria-label="Tools"]').$(`button=${name}`);
    await button.waitForEnabled({ timeout: 15000, timeoutMsg: `timed out: the tool ${name} is usable` });
    await button.click();
    return until(this.browser, async () => (await this.viewers()).find((label) => !before.includes(label)) ?? "", (label) => label !== "", `${name} opened an Artifact Viewer`);
  }

  /** Click the link to the Artifact `name` in the shown review's instruction: the Artifact
   * Viewer it opened, by its window's label. */
  async openReference(name: string): Promise<string> {
    await this.main();
    const before = await this.viewers();
    const link = this.browser.$(REVIEW).$(`[aria-label="Instruction"] [role="link"][data-reference="${name}"]`);
    await link.waitForExist({ timeout: 15000, timeoutMsg: `timed out: the review's instruction links ${name}` });
    await link.click();
    return until(this.browser, async () => (await this.viewers()).find((label) => !before.includes(label)) ?? "", (label) => label !== "", `the reference to ${name} opened an Artifact Viewer`);
  }

  /** The shown review's Points as read once `ok` holds. */
  async pointsUntil(ok: (points: string[]) => boolean, what: string): Promise<string[]> {
    await this.main();
    const read = () => this.browser.execute((root) => [...document.querySelectorAll(`${root} [aria-label="Points"] li .text`)].map((point) => point.textContent ?? ""), REVIEW);
    return until(this.browser, read, ok, what);
  }

  async removePoint(text: string): Promise<void> {
    await this.main();
    await this.browser.$(`${REVIEW} [aria-label=${JSON.stringify(`Remove point: ${text}`)}]`).click();
  }

  // -------------------------------------------------------------------------------
  // An Artifact Viewer

  /** Reach the viewer window `label`; its native title. */
  async viewer(label: string): Promise<string> {
    await this.reach((each) => each === label, `the viewer ${label} is open`);
    return String(await callWindow(this.browser, "title"));
  }

  /** The strip's text and controls, left to right, and the one status line it shows for a
   * plugin's page: how the page connects, or the latest status the page reported. */
  strip(): Promise<{ items: string[]; page: string; point: boolean; pointing: boolean }> {
    return this.browser.execute(() => {
      const strip = document.querySelector("header.strip");
      const point = strip?.querySelector("button");
      return {
        items: [...(strip?.children ?? [])].map((item) => item.textContent?.replace(/\s+/g, " ").trim() ?? "").filter(Boolean),
        page: strip?.querySelector('span.page[role="status"]')?.textContent?.replace(/\s+/g, " ").trim() ?? "",
        point: !!point,
        pointing: point?.getAttribute("aria-pressed") === "true",
      };
    });
  }

  /** The strip once `ok` holds for it. */
  stripUntil(ok: (strip: Awaited<ReturnType<Windows["strip"]>>) => boolean, what: string): ReturnType<Windows["strip"]> {
    return until(this.browser, () => this.strip(), ok, what);
  }

  /** Click Point in the strip: it reads as on. */
  async point(): Promise<void> {
    await this.browser.$("header.strip").$("button*=Point").click();
    await this.stripUntil((strip) => strip.pointing, "pointing");
  }

  /** A list's entries as they read (`[aria-label=...]`). */
  entries(list: string): Promise<string[]> {
    return this.browser.execute((query) => [...document.querySelectorAll(`[aria-label="${query}"] button`)].map((item) => item.textContent?.trim() ?? ""), list);
  }

  /** The list `list`'s entries once `ok` holds for them. */
  entriesUntil(list: string, ok: (entries: string[]) => boolean, what: string): Promise<string[]> {
    return until(this.browser, () => this.entries(list), ok, what);
  }

  /** Click the entry `name` of the list `list`. */
  async choose(list: string, name: string): Promise<void> {
    await this.browser.$(`[aria-label="${list}"]`).$(`button=${name}`).click();
  }

  /** The document view's lines (File Explorer) or blocks (Markdown), as they read. */
  document(): Promise<{ head: string; lines: string[]; headings: string[]; items: string[] }> {
    return this.browser.execute(() => {
      const doc = document.querySelector('[aria-label="Document"]');
      return {
        head: doc?.querySelector(".head")?.textContent?.trim() ?? "",
        lines: [...(doc?.querySelectorAll("ol.source li") ?? [])].map((line) => line.textContent ?? ""),
        headings: [...(doc?.querySelectorAll("h1, h2, h3") ?? [])].map((heading) => heading.textContent?.trim() ?? ""),
        items: [...(doc?.querySelectorAll("li") ?? [])].map((item) => item.textContent?.trim() ?? ""),
      };
    });
  }

  documentUntil(ok: (shown: Awaited<ReturnType<Windows["document"]>>) => boolean, what: string): ReturnType<Windows["document"]> {
    return until(this.browser, () => this.document(), ok, what);
  }

  /** Click the document's line `line` (File Explorer): while pointing, its place is appended. */
  async clickLine(line: number): Promise<void> {
    await this.browser.$(`[aria-label="Document"] ol.source li:nth-child(${line})`).click();
    await this.stripUntil((strip) => !strip.pointing, "pointing ended with the click");
  }

  /** The Artifactize Viewer's nodes: each declared Artifact's name and tag. */
  nodes(): Promise<string[]> {
    return this.browser.execute(() => [...document.querySelectorAll(".svelte-flow__node")].map((node) =>
      [...node.querySelectorAll(".name, .tag")].map((part) => part.textContent?.trim() ?? "").join(" ")));
  }

  nodesUntil(ok: (nodes: string[]) => boolean, what: string): Promise<string[]> {
    return until(this.browser, () => this.nodes(), ok, what);
  }

  /** A reference drawn in the graph and identified by its accessible edge label. */
  async edge(source: string, target: string): Promise<void> {
    const label = JSON.stringify(`Edge from ${source} to ${target}`);
    await this.browser.$(`[aria-label="Declared graph"] [aria-roledescription="edge"][aria-label=${label}]`)
      .waitForDisplayed({ timeoutMsg: `the declared graph shows the connection from ${source} to ${target}` });
  }

  /** Click the declared Artifact `name`: its panel opens; its evals, each as its ID, kind,
   * title, criteria and reads in one line. */
  async openNode(name: string): Promise<{ head: string; evals: string[] }> {
    const node = this.browser.$(`.svelte-flow__node[data-id="${name}"]`);
    await node.waitForExist({ timeout: 15000, timeoutMsg: `timed out: the Artifactize Viewer draws ${name}` });
    await node.click();
    const read = () => this.browser.execute((artifact) => {
      const panel = document.querySelector(`section[aria-label="Artifact ${artifact}"]`);
      return {
        head: panel?.querySelector<HTMLElement>("header")?.innerText.replace(/\s+/g, " ").trim() ?? "",
        evals: [...(panel?.querySelectorAll<HTMLElement>("section.eval") ?? [])].map((each) => each.innerText.replace(/\s+/g, " ").trim()),
      };
    }, name);
    return until(this.browser, read, (shown) => shown.head !== "", `${name}'s panel opened`);
  }

  /** Click the link to the Artifact `name` in the criteria of the shown panel's eval `evalId`:
   * `name`'s panel opens, as read by `openNode`. */
  async followReference(evalId: string, name: string): Promise<{ head: string; evals: string[] }> {
    await this.browser.$(`section.eval[aria-label="${evalId}"] [role="link"][data-reference="${name}"]`).click();
    const read = () => this.browser.execute((artifact) => {
      const panel = document.querySelector(`section[aria-label="Artifact ${artifact}"]`);
      return {
        head: panel?.querySelector<HTMLElement>("header")?.innerText.replace(/\s+/g, " ").trim() ?? "",
        evals: [...(panel?.querySelectorAll<HTMLElement>("section.eval") ?? [])].map((each) => each.innerText.replace(/\s+/g, " ").trim()),
      };
    }, name);
    return until(this.browser, read, (shown) => shown.head !== "", `${name}'s panel opened from its reference`);
  }

  /** A plugin's page: what the frame loads, how it is sandboxed, and whether a reader can reach it. */
  frame(): Promise<{ sandbox: string; src: string; title: string; shown: boolean } | null> {
    return this.browser.execute(() => {
      const frame = document.querySelector("iframe");
      if (!frame) return null;
      const box = frame.getBoundingClientRect();
      const shown = box.width > 0 && box.height > 0 && frame.checkVisibility({ opacityProperty: true, visibilityProperty: true })
        && document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2) === frame;
      return { sandbox: frame.getAttribute("sandbox") ?? "", src: frame.src, title: frame.title, shown };
    });
  }

  frameUntil(ok: (frame: Awaited<ReturnType<Windows["frame"]>>) => boolean, what: string): ReturnType<Windows["frame"]> {
    return until(this.browser, () => this.frame(), ok, what);
  }

  /** Close the viewer `label` by its window frame, as a person does: it is gone, the others
   * stay. */
  async closeViewer(label: string): Promise<void> {
    await this.reach((each) => each === label, `the viewer ${label} is open`);
    await this.browser.closeWindow();
    await holds(this.browser, async () => !(await this.handles()).includes(label), `${label} closed`);
    await this.main();
  }

  // -------------------------------------------------------------------------------
  // The pet overlay

  /** Reach the pet overlay once it shows. */
  async pet(): Promise<Pet> {
    await this.reach((label) => label === PET, "the pet overlay is open");
    return this.petUntil((pet) => pet.head !== "", "the pet overlay shows its review");
  }

  /** Click the pet's heading: the main window shows its review's evaluation space. */
  async petOpenReview(evalId: string): Promise<void> {
    await this.browser.$(`.card button[aria-label=${JSON.stringify(`Show ${evalId} in Review`)}]`).click();
    await this.main();
    await holds(this.browser, () => this.browser.execute((name, review) =>
      document.querySelector('main[aria-label="Review"]')?.hasAttribute("hidden") === false
      && (document.querySelector('[aria-label="Human reviews"] [aria-selected="true"]')?.textContent?.includes(name) ?? false)
      && !!document.querySelector(review), evalId, REVIEW), `${evalId}'s evaluation space is shown in Review`);
  }

  /** The native title of the window reached last, as Tauri's window API says it. */
  async title(): Promise<string> {
    return String(await callWindow(this.browser, "title"));
  }

  /** Whether the pet overlay's window shows. */
  async petShown(): Promise<boolean> {
    if (!(await this.handles()).includes(PET)) return false;
    try {
      await this.browser.switchToWindow(PET);
      return Boolean(await callWindow(this.browser, "isVisible"));
    } catch (error) {
      if ((await this.handles()).includes(PET)) throw error;
      return false;
    } finally {
      await this.main();
    }
  }

  readPet(): Promise<Pet> {
    return this.browser.execute(() => {
      const card = document.querySelector(".card");
      const point = [...(card?.querySelectorAll("button") ?? [])].find((button) => button.textContent?.trim() === "Point");
      return {
        head: [...(card?.querySelector(".head")?.children ?? [])].map((part) => part.textContent?.trim() ?? "").filter(Boolean).join(" "),
        points: [...(card?.querySelectorAll('[aria-label="Points"] li .text') ?? [])].map((point) => point.textContent ?? ""),
        issues: [...(card?.querySelectorAll('[aria-label="Issues"] .message') ?? [])].map((issue) => issue.textContent ?? ""),
        choices: [...(card?.querySelectorAll("button") ?? [])].map((button) => button.textContent?.trim() ?? "").filter((text) => text === "GREEN" || text === "RED"),
        radios: card?.querySelectorAll('[role="radiogroup"][aria-label="Verdict"] [role="radio"]').length ?? 0,
        verdict: card?.querySelector('[role="radiogroup"][aria-label="Verdict"] [aria-checked="true"]')?.textContent?.trim() ?? "",
        point: !!point && !point.hasAttribute("disabled"),
        why: card?.querySelector(":scope > .why")?.textContent?.trim() ?? "",
        waits: card?.querySelector(".decision .why:not(.failed)")?.textContent?.trim() ?? "",
        refusal: card?.querySelector(":scope > .error, .decision .why.failed")?.textContent?.trim() ?? "",
      };
    });
  }

  petUntil(ok: (pet: Pet) => boolean, what: string): Promise<Pet> {
    return until(this.browser, () => this.readPet(), ok, what);
  }

  /** Click Point in the pet. Each viewer's strip shows that it took effect. */
  async petPoint(): Promise<void> {
    await this.browser.$(".card").$("button=Point").click();
  }

  /** Click GREEN or RED in the pet: it is the chosen verdict. */
  async petChoose(verdict: "GREEN" | "RED"): Promise<void> {
    await this.browser.$('.card [role="radiogroup"][aria-label="Verdict"]').$(`button*=${verdict}`).click();
    await this.petUntil((pet) => pet.verdict === verdict, `the pet's ${verdict} chosen`);
  }

  /** Type `text` into the pet's issue field, not added yet. */
  async petType(text: string): Promise<void> {
    await fill(this.browser, ".card [data-issues]", text);
  }

  /** Click the pet's Add issue: what its issue field holds is the newest issue. */
  async petAdd(): Promise<void> {
    const before = (await this.readPet()).issues.length;
    await this.browser.$(".card").$('button[aria-label="Add issue (Enter)"]').click();
    await this.petUntil((pet) => pet.issues.length > before, "the pet's issue added");
  }

  /** Type `text` into the pet's issue field and add it. */
  async petAddIssue(text: string): Promise<void> {
    await this.petType(text);
    await this.petAdd();
  }

  /** Click Insert of the pet's first Point: the issue field's text after it. */
  async petInsert(): Promise<string> {
    await this.browser.$('.card [aria-label="Points"]').$('button=Insert').click();
    return this.browser.$(".card [data-issues]").getValue();
  }

  /** The pet card's horizontal bounds, and whether its Submit can be clicked at the right. */
  petLayout(): Promise<{ overflow: string[]; submitAtRight: boolean }> {
    return this.browser.execute(() => {
      const card = document.querySelector<HTMLElement>(".pet-window .card");
      if (!card) throw new Error("the pet card is not displayed");
      const frame = card.getBoundingClientRect();
      const overflow = [...card.querySelectorAll<HTMLElement>("*:not(.pet)")].flatMap((child) => {
        const box = child.getBoundingClientRect();
        return box.width > 0 && (box.left < frame.left - 1 || box.right > frame.right + 1)
          ? [child.tagName] : [];
      });
      const why = card.querySelector<HTMLElement>(":scope > .why");
      if (why && why.scrollWidth > why.clientWidth + 1) overflow.push("Point explanation");
      const submit = [...card.querySelectorAll<HTMLButtonElement>("button")].find((button) => /^Submit (GREEN|RED)$/.test(button.textContent?.trim() ?? ""));
      const box = submit?.getBoundingClientRect();
      const row = card.querySelector<HTMLElement>('[role="group"][aria-label="Decision"]') ?? card;
      const end = row.getBoundingClientRect().right - Number.parseFloat(getComputedStyle(row).paddingRight) - row.clientLeft;
      return {
        overflow,
        submitAtRight: !!submit && !!box && !submit.disabled && Math.abs(end - box.right) < 2
          && box.top >= frame.top && box.bottom <= frame.bottom && box.bottom <= innerHeight
          && submit.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)),
      };
    });
  }

  /** Click Submit in the pet while it is still showing; it may disappear immediately. */
  async petSubmit(): Promise<void> {
    await this.browser.$(".card").$("button*=Submit").click();
  }
}

// The session's browser, as the spec's WDIO adapter gives it.
declare const browser: WebdriverIO.Browser;

/** The app's other windows, reached through the session's browser. */
export const windows = (): Windows => new Windows(browser);
