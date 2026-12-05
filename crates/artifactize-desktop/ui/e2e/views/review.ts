// A Human review as its reviewer reads it, in the main area or in a Detail: a conversation of its
// instruction, its tools, each tool run's line, its Points, its issues as bubbles, the issues
// box and the decision bar (where the claim stands, GREEN / RED, why Submit waits, Submit) and
// its Debug facts; each action waits for what it shows.
import { clickRowGutter, dispatchInput, nativeInput } from "../input.ts";
import { fill, press, typeText } from "../keys.ts";
import { holds, until } from "./wait.ts";

/** The review as read: where its claim stands (`Waiting`, `Yours`, `Taken`, "" once submitted),
 * who else claimed it, what its conversation holds in order, the chosen verdict, the completed
 * result, why Submit waits, the request's state under Debug once unfolded, and whether work of
 * it runs. */
export type Shown = {
  stage: string;
  claimant: string;
  /** The conversation's parts in order: `Instruction`, `Tools`, `Debug`, `Runs`, `Points`,
   * `Issues`, `Result`, then `Claim line` or `Issues box`, then `Decision`. */
  sections: string[];
  verdict: string;
  completed: string;
  readOnly: boolean;
  running: string;
  /** What went wrong with a claim, a release or another action, in the decision bar. */
  notice: string;
  /** What the library refused of a submission or a field. (A page script's answer may not
   * carry a field named `error`: WebdriverIO reads that as a failed command.) */
  refusal: string;
  /** Why Submit cannot submit yet, as the decision bar says it. */
  why: string;
  submittable: boolean;
  issues: string[];
  state: string;
  tools: { name: string; enabled: boolean; group: string }[];
};

export class Review {
  private readonly root: string;

  /** The review inside `scope`: the main area's or the Detail's. */
  private readonly browser: WebdriverIO.Browser;

  constructor(browser: WebdriverIO.Browser, scope: "main" | "detail" = "main") {
    this.browser = browser;
    this.root = `${scope === "main" ? `section.stage-area[aria-label="Review's main area"]` : 'aside[aria-label="Detail"]'} section[aria-label="Human review"]`;
  }

  /** The boxes of the conversation's column and of its issues box and decision bar. */
  panels(): Promise<{ column: { left: number; right: number; top: number; bottom: number }; bar: { left: number; right: number; top: number; bottom: number } } | null> {
    return this.browser.execute((root) => {
      const review = document.querySelector(root);
      const column = review?.querySelector(".column")?.getBoundingClientRect();
      const bar = review?.querySelector('[role="group"][aria-label="Decision"]')?.getBoundingClientRect();
      if (!bar || !column) return null;
      const box = (rect: DOMRect) => ({ left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom });
      return { column: box(column), bar: box(bar) };
    }, this.root);
  }

  /** The issue controls are between the request and the decision bar, not inside the bar. */
  issuesAboveDecision(): Promise<boolean> {
    return this.browser.execute((root) => {
      const review = document.querySelector(root);
      const request = review?.querySelector('[aria-label="Instruction"]')?.getBoundingClientRect();
      const box = review?.querySelector("[data-issues]")?.closest(".box");
      const issues = box?.getBoundingClientRect();
      const bar = review?.querySelector('[role="group"][aria-label="Decision"]');
      const decision = bar?.getBoundingClientRect();
      return !!(request && issues && decision && issues.height > 0 && decision.height > 0
        && request.bottom <= issues.top && issues.bottom <= decision.top && !bar?.contains(box ?? null));
    }, this.root);
  }

  read(): Promise<Shown | null> {
    return this.browser.execute((root) => {
      const review = document.querySelector<HTMLElement>(root);
      if (!review) return null;
      const state = [...review.querySelectorAll("dt")].find((term) => term.textContent?.trim() === "State");
      const bar = review.querySelector<HTMLElement>('[role="group"][aria-label="Decision"]');
      const taken = /^Taken by (.+)$/.exec(bar?.querySelector(".said")?.textContent?.trim() ?? "");
      const parts: [string, string][] = [
        ["Instruction", '[aria-label="Instruction"] .text'], ["Tools", '[role="group"][aria-label="Tools"]'], ["Debug", ".debug"],
        ["Runs", ".run"], ["Points", '[aria-label="Points"]'], ["Issues", '[aria-label="Issues"]'], ["Result", '[aria-label="Result"]'],
        ["Claim line", ".bottom > .quiet"], ["Issues box", "[data-issues]"], ["Decision", '[aria-label="Decision"]'],
      ];
      const sections = new Set([...review.querySelectorAll(parts.map(([, selector]) => selector).join(", "))]
        .map((element) => parts.find(([, selector]) => element.matches(selector))![0]));
      const submit = bar?.querySelector<HTMLButtonElement>("button.submit");
      const completed = review.querySelector<HTMLElement>('[role="group"][aria-label="Result"]');
      const failed = bar?.querySelector(".why.failed")?.textContent?.trim() ?? "";
      return {
        stage: taken ? "Taken" : bar?.querySelector(".stage")?.textContent?.trim() ?? "",
        claimant: taken?.[1] ?? "",
        sections: [...sections],
        verdict: review.querySelector('[role="radiogroup"][aria-label="Verdict"] [aria-checked="true"]')?.textContent?.trim() ?? "",
        completed: completed?.checkVisibility({ opacityProperty: true, visibilityProperty: true }) ? completed.innerText : "",
        readOnly: taken !== null,
        running: bar?.querySelector('.busy [aria-label]')?.getAttribute("aria-label")
          ?? review.querySelector('.run button.fold:is([aria-label^="Running "], [aria-label^="Opening "])')?.getAttribute("aria-label") ?? "",
        notice: bar?.querySelector(".claim > .failed")?.textContent?.trim() ?? "",
        refusal: failed || (review.querySelector('[role="alert"]')?.textContent?.trim() ?? ""),
        why: failed ? "" : bar?.querySelector(".why")?.textContent?.trim() ?? "",
        submittable: !!submit && !submit.disabled,
        issues: [...review.querySelectorAll('[aria-label="Issues"] .message')].map((issue) => issue.textContent ?? ""),
        state: state?.nextElementSibling?.textContent?.trim() ?? "",
        tools: [...review.querySelectorAll<HTMLButtonElement>('[role="group"][aria-label="Tools"] button')].map((button) => ({
          name: button.textContent?.trim() ?? "", enabled: !button.disabled,
          group: button.closest('[role="group"][aria-label^="Tools of "]')?.getAttribute("aria-label")?.replace(/^Tools of /, "") ?? "",
        })),
      };
    }, this.root);
  }

  /** The review once `ok` holds for it. */
  async until(ok: (shown: Shown) => boolean, what: string, timeout = 15000): Promise<Shown> {
    return (await until(this.browser, () => this.read(), (shown) => !!shown && ok(shown), what, timeout))!;
  }

  /** Wait until Review names `text`: the selected row of the Pane, or a read-only request's head. */
  async titleContains(text: string): Promise<void> {
    // By the Pane's selected row, or, for what the Pane does not list, by the column's head.
    const named = () => this.browser.execute(() => [document.querySelector('[aria-label="Human reviews"] [role="option"][aria-selected="true"]')?.textContent ?? "",
      document.querySelector(`[aria-label="Review's main area"] :is(.record-title, .rtitle)`)?.textContent ?? ""].join(" "));
    await holds(this.browser, async () => (await named()).includes(text), `Review names ${text}`);
  }

  async list(): Promise<{ id: string; name: string }[]> {
    return this.browser.execute(() => [...document.querySelectorAll<HTMLElement>('[aria-label="Human reviews"] [role="option"]')]
      .map((row) => ({ id: row.dataset.key ?? "", name: row.innerText })));
  }

  /** Wait for the next-page button at the end of the Review list. */
  async moreAvailable(): Promise<void> {
    await this.browser.$('section[aria-label="Reviews"]').$("button=More reviews").waitForExist({ timeoutMsg: "the list offers More reviews" });
  }

  /** Click More reviews; the case reads the appended results. */
  async more(): Promise<void> {
    await this.browser.$('section[aria-label="Reviews"]').$("button=More reviews").click();
  }

  /** What Review's list says in place of reviews (`No review matches the filter.`), or "". */
  listEmpty(): Promise<string> {
    return this.browser.execute(() => document.querySelector('[aria-label="Human reviews"] li.empty')?.textContent?.trim() ?? "");
  }

  /** The notice in the header row of Review's main area, or "". */
  notice(): Promise<string> {
    return this.browser.execute(() => document.querySelector(`section.stage-area[aria-label="Review's main area"] .notice[role="status"]`)?.textContent?.trim() ?? "");
  }

  filter(): Promise<string> { return this.browser.$('input[aria-label="Filter the reviews"]').getValue(); }

  async filterFor(query: string): Promise<void> {
    await fill(this.browser, 'input[aria-label="Filter the reviews"]', query);
  }

  async openListed(id: string, gutter = false): Promise<void> {
    const row = this.browser.$(`[aria-label="Human reviews"] [data-key=${JSON.stringify(id)}]`);
    await row.waitForDisplayed();
    if (gutter) await clickRowGutter(this.browser, await row.getElement(), 'section[aria-label="Reviews"]');
    else await row.click();
    await holds(this.browser, async () => (await row.getAttribute("aria-selected")) === "true", `${id} selected in Review`);
  }

  hasOutsideHint(): Promise<boolean> {
    return this.browser.execute((root) => /outside the filter/i.test(document.querySelector(root)?.textContent ?? ""), this.root);
  }

  /** The way back, shown for a review followed from Verify: `Verify · {Run} › {Artifact}`. */
  back(): Promise<void> { return this.browser.$(`section.stage-area[aria-label="Review's main area"] > header`).$("button*=Verify · ").click(); }

  /** The label of the contextual way back to Verify, or "" when absent. */
  backLabel(): Promise<string> {
    return this.browser.execute(() => [...document.querySelectorAll(`section.stage-area[aria-label="Review's main area"] > header button`)]
      .find((button) => button.textContent?.trim().startsWith("Verify · "))?.textContent?.replace(/\s+/g, " ").trim() ?? "");
  }

  /** Whether the stage header leads back to Verify. */
  hasBack(): Promise<boolean> {
    return this.browser.execute(() => [...document.querySelectorAll(`section.stage-area[aria-label="Review's main area"] > header button`)].some((button) => button.textContent?.trim().startsWith("Verify · ")));
  }

  /** Find in the review conversation from the stage header's Find button, typing `text`; what it says. */
  async find(text: string): Promise<string> {
    const header = `section.stage-area[aria-label="Review's main area"] > header`;
    const field = `${header} input[aria-label="Find in the conversation"]`;
    const had = await this.browser.$(field).isExisting();
    const before = had ? await this.browser.execute((h) => document.querySelector(`${h} .find [role="status"]`)?.textContent?.trim() ?? "", header) : "";
    if (!had) {
      await this.browser.$(`${header} button[aria-label="Find in the conversation"]`).click();
      await holds(this.browser, () => this.browser.execute((query) => document.activeElement === document.querySelector(query), field), "the review find field opened focused");
    }
    await fill(this.browser, field, text);
    return (await until(this.browser, () => this.browser.execute((h, selector) => ({
      value: document.querySelector<HTMLInputElement>(selector)?.value ?? "",
      said: document.querySelector(`${h} .find [role="status"]`)?.textContent?.trim() ?? "",
    }), header, field), ({ value, said }) => value === text && said !== "" && said !== before, "the review find field says what it found")).said;
  }

  /** Esc in the review find field: the find tool icon is back. */
  async closeFind(): Promise<void> {
    const field = `section.stage-area[aria-label="Review's main area"] > header input[aria-label="Find in the conversation"]`;
    await press(this.browser, ["Escape"], async () => !(await this.browser.$(field).isExisting()), "the review find field closed");
  }

  /** Open in Verify, always among the stage header's tools. */
  openInVerify(): Promise<void> { return this.browser.$(`section.stage-area[aria-label="Review's main area"] > header`).$("button=Open in Verify").click(); }

  /** The review's instruction. */
  instruction(): Promise<string> {
    return this.browser.$(this.root).$('[aria-label="Instruction"] .text').getText();
  }

  /** Unfold Debug: the request's state, `Request {id} · {status} · …`. */
  async debugState(): Promise<string> {
    const head = this.browser.$(this.root).$('button[aria-label="Debug (t)"]');
    if ((await head.getAttribute("aria-expanded")) === "false") await head.click();
    return (await this.until((shown) => shown.state !== "", "Debug unfolded")).state;
  }

  /** Click Claim to review: the review is this reviewer's. */
  async claim(): Promise<void> {
    await this.browser.$(this.root).$("button=Claim to review").click();
    await this.until((shown) => shown.stage === "Yours" && !shown.running, "the review claimed");
  }

  /** Click Release claim: the review waits for a claim again. */
  async release(): Promise<void> {
    await this.browser.$(this.root).$("button=Release claim").click();
    await this.until((shown) => shown.stage === "Waiting" && !shown.running, "the claim released");
  }

  /** Press `keys` with the review's instruction holding the keyboard. */
  async press(keys: string[], done: () => Promise<boolean>, what: string): Promise<void> {
    await this.browser.$(this.root).$('[aria-label="Instruction"]').click();
    await press(this.browser, keys, done, what);
  }

  /** The lines of the conversation's tool runs, oldest first, as they read folded:
   * `Ran notes · release exit 0 · 2 lines`. */
  runLines(): Promise<string[]> {
    return this.browser.execute((root) => [...document.querySelectorAll<HTMLElement>(`${root} .run button.fold`)]
      .map((line) => (line.innerText ?? "").replace(/\s+/g, " ").trim()), this.root);
  }

  /** The newest run's line as it reads folded, or "" before any run. */
  async logLine(): Promise<string> {
    return (await this.runLines()).at(-1) ?? "";
  }

  /** The newest run line of the tool `name`. */
  private async runButton(name: string): Promise<WebdriverIO.Element> {
    const lines = await this.browser.$$(`${this.root} .run button.fold`).getElements();
    for (const line of [...lines].reverse()) if ((await line.$(".target").getText()) === name) return line;
    throw new Error(`there is no run line for ${name}`);
  }

  /** Click the newest run line to unfold its lines if they are not already shown. */
  async unfold(name: string): Promise<void> {
    const newest = await this.runButton(name);
    if ((await newest.getAttribute("aria-expanded")) === "true") return;
    await newest.click();
    await holds(this.browser, async () => (await newest.getAttribute("aria-expanded")) === "true", `${name}'s run unfolded`);
  }

  /** Click the expanded run line: its output goes away, and its summary stays. */
  async fold(name: string): Promise<void> {
    const newest = await this.runButton(name);
    await newest.click();
    await holds(this.browser, async () => (await newest.getAttribute("aria-expanded")) === "false"
      && (await newest.isDisplayed()) && (await this.run(name)).length === 0, `${name}'s run folded to its summary`);
  }

  /** Click the tool `name`: its run's line joins the conversation. */
  async runTool(name: string): Promise<void> {
    const button = this.browser.$(this.root).$('[role="group"][aria-label="Tools"]').$(`button=${name}`);
    await button.waitForEnabled({ timeout: 15000, timeoutMsg: `the tool ${name} is usable` });
    const count = async () => (await this.browser.execute((root, operation) => [...document.querySelectorAll(`${root} .run .target`)]
      .filter((target) => target.textContent === operation).length, this.root, name));
    const before = await count();
    await button.click();
    await until(this.browser, count, (now) => now > before, `${name}'s run joined the conversation`);
  }

  /** Click Cancel beside the running work: it stops. */
  async cancel(): Promise<void> {
    await this.browser.$(this.root).$("button=Cancel").click();
    await this.until((shown) => !shown.running, "the running work cancelled");
  }

  /** The unfolded runs' lines as they read, a run's time as HH:MM:SS, each with whether it is
   * an error line (stderr, a failed end) as the log marks it. */
  log(): Promise<string[]> {
    return this.browser.execute((root) => [...document.querySelectorAll(`${root} [role="log"][aria-label="Tool log"] p:not(.muted)`)]
      .filter((row) => row.checkVisibility({ opacityProperty: true, visibilityProperty: true }))
      .map((row) => `${(row.textContent ?? "").replace(/^▶ \d\d:\d\d:\d\d /, "▶ HH:MM:SS ")}${row.querySelector(".red") || row.matches(".stderr, .end.failed") ? " [red]" : ""}`), this.root);
  }

  /** The lines of the newest run of the tool `name`, from its start line on. */
  async run(name: string): Promise<string[]> {
    const rows = await this.log();
    const at = rows.findLastIndex((row) => row.startsWith(`▶ HH:MM:SS · ${name} ·`));
    if (at < 0) return [];
    const next = rows.findIndex((row, index) => index > at && row.startsWith("▶ "));
    return rows.slice(at, next < 0 ? rows.length : next);
  }

  /** Wait until the newest run of `name`, unfolded, satisfies `ok`. */
  async runUntil(name: string, ok: (rows: string[]) => boolean, what: string): Promise<string[]> {
    await this.unfold(name);
    return until(this.browser, () => this.run(name), ok, what);
  }

  // -------------------------------------------------------------------------------
  // The issues

  /** Type `text` and click Add issue: the field empties and the issue is listed. */
  async addIssue(text: string): Promise<void> {
    const before = (await this.read())?.issues.length ?? 0;
    await fill(this.browser, this.field, text);
    const add = this.browser.$(this.root).$("button=Add issue");
    await add.waitForEnabled({ timeoutMsg: "Add issue is available after typing" });
    await add.click();
    await this.until((shown) => shown.issues.length === before + 1 && shown.issues.at(-1) === text, `${text} added as the newest issue`);
    await holds(this.browser, async () => (await this.value()) === "" && !(await add.isEnabled()), "Add issue emptied the field and is unavailable again");
  }

  /** Press Enter in the issue field: what it holds is added as the newest issue. */
  async addTyped(): Promise<void> {
    const before = (await this.read())?.issues.length ?? 0;
    await this.browser.$(`${this.root} [data-issues]`).click();
    await press(this.browser, ["Enter"], async () => ((await this.read())?.issues.length ?? 0) > before, "the typed issue added");
  }

  /** Click Edit of issue `at` and replace its text with `text`, Enter keeping it. */
  async editIssue(at: number, text: string): Promise<void> {
    await this.browser.$(this.root).$(`button[aria-label="Edit issue ${at + 1}"]`).click();
    await fill(this.browser, `${this.root} textarea[aria-label="Edit issue ${at + 1}"]`, text);
    await press(this.browser, ["Enter"], async () => (await this.read())?.issues[at] === text, `issue ${at + 1} reads ${text}`);
  }

  /** Click Remove of issue `at`. */
  async removeIssue(at: number): Promise<void> {
    const before = (await this.read())?.issues.length ?? 0;
    await this.browser.$(this.root).$(`button[aria-label="Remove issue ${at + 1}"]`).click();
    await this.until((shown) => shown.issues.length === before - 1, `issue ${at + 1} removed`);
  }

  // -------------------------------------------------------------------------------
  // The decision

  /** Click GREEN or RED in the decision bar: it is the chosen verdict. */
  async choose(verdict: "GREEN" | "RED"): Promise<void> {
    await this.browser.$(this.root).$('[role="radiogroup"][aria-label="Verdict"]').$(`button*=${verdict}`).click();
    await this.until((shown) => shown.verdict === verdict, `${verdict} chosen`);
  }

  /** The issue field's selector. */
  private get field(): string {
    return `${this.root} [data-issues]`;
  }

  /** What the issue field holds. */
  value(): Promise<string> {
    return this.browser.$(this.field).getValue();
  }

  /** Type `text` into the issue field, not added: it shows it. */
  async enter(text: string): Promise<void> {
    await fill(this.browser, this.field, text);
  }

  /** Click into the issue field and type `text` at its end, a key at a time. */
  async typeInto(text: string): Promise<void> {
    const before = await this.value();
    await this.browser.$(this.field).click();
    await typeText(this.browser, text);
    await until(this.browser, () => this.value(), (value) => value === before + text, `${text} typed into the issue field`);
  }

  /** Click Submit once it can submit: the review completes, or says what the library refused.
   * The button names the verdict it submits (`Submit GREEN`, `Submit RED`); only that button is
   * clicked, so a Submit that does not say what it submits fails here. */
  async submit(): Promise<Shown> {
    const ready = await this.until((shown) => shown.submittable, "Submit can submit");
    const button = this.browser.$(this.root).$('[role="group"][aria-label="Decision"]').$(`button=Submit ${ready.verdict}`);
    await button.waitForEnabled({ timeoutMsg: `Submit reads Submit ${ready.verdict}` });
    await button.click();
    return this.until((shown) => !shown.running && (shown.completed !== "" || shown.refusal !== ""), "the submission completed or refused");
  }

  /** Confirm a native composition with Enter: the text changes from preedit to committed,
   * without adding an issue. */
  async compose(composing: string, text: string): Promise<void> {
    const field = this.browser.$(this.field);
    const issues = (await this.read())?.issues.length ?? 0;
    await field.click();
    const before = await this.value();
    await nativeInput(this.browser, { type: "set", text: composing });
    await holds(this.browser, async () => (await this.value()) === before + composing && (await field.isFocused())
      && (await this.browser.$(this.root).$("button=Add issue").isEnabled()), `${composing} being composed in the issue field`);
    // The helper supplies the composing keydown that WebDriver omits. The engine's text-input
    // device supplies its default action: committing the text through the native input method.
    await dispatchInput(this.browser, { kind: "key", key: "Enter", composing: true });
    await nativeInput(this.browser, { type: "commit", text });
    await holds(this.browser, async () => (await this.value()) === before + text
      && (await this.read())?.issues.length === issues, `${text} committed in place of ${composing} without adding an issue`);
  }
}
