// The window's own facts, each with one owner: the launch the backend reported, a failure to
// start, the mode shown above the bottom bar, each mode's state, the Panes and the dialogs.
// Shared with createContext.
import { createContext } from "svelte";
import { SvelteSet } from "svelte/reactivity";
import { call, commands as bindings, message, type BranchKey, type ChatAttention, type KeyedLog, type LaunchView, type Notice, type SchedulesChanged, type ToolView } from "../ipc/client";
import { ArtifactStarState } from "../monitor/artifact-star-state.svelte";
import { Activity, observeCommands } from "../ipc/activity.svelte";
import { Browse } from "../monitor/browse.svelte";
import { Current } from "../chat/current.svelte";
import { loadWidth } from "../monitor/detail-width";
import { Definitions } from "../monitor/definitions.svelte";
import { MonitorState, keyOf } from "../monitor/monitor-state.svelte";
import { ArtifactTools, toolsKey } from "../monitor/artifact-tools.svelte";
import { Registry } from "./commands.svelte";
import { Jobs } from "../ipc/jobs.svelte";
import { Review } from "../review/review.svelte";
import { ReviewModeState } from "../review/review-mode-state.svelte";
import { ChatModeState } from "../chat/chat-state.svelte";
import { ChatUsage } from "../chat/usage.svelte";
import { LocalTools } from "./local-tools.svelte";
import { Leaving } from "./leaving.svelte";
import { Notices } from "./notices.svelte";
import { Release } from "./release.svelte";
import { Sections } from "./sections.svelte";
import { ScheduleState } from "../settings/schedules-state.svelte";

/** The three modes the bottom bar switches between, each a workspace of its own. */
export type WindowMode = "chat" | "verify" | "review";

export const web = import.meta.env.MODE === "web";

export const MODES: { mode: WindowMode; label: string; keys: string }[] = [
  ...(web ? [] : [{ mode: "chat" as const, label: "Chat", keys: "Ctrl+1" }]),
  { mode: "verify", label: "Verify", keys: "Ctrl+2" },
  { mode: "review", label: "Review", keys: "Ctrl+3" },
];

export class AppState {
  constructor(readonly linkedRun: string | null = null) {}

  readonly local = web ? new LocalTools() : null;

  /** Run a claimed review's tool at once. */
  runTool(review: Review, index: number): void {
    const { view } = review;
    const tool = view?.tools[index];
    if (view && tool) this.#run(tool, view.workspace ?? view.owner, () => review.run(index));
  }

  /** Run one of an Artifact's own tools at once, in `branch`'s worktree `workspace`. */
  runArtifactTool(tools: ArtifactTools, workspace: string, branch: BranchKey, tool: ToolView): void {
    this.#run(tool, workspace, () => tools.run(branch, tool));
  }

  #run(tool: ToolView, workspace: string, work: () => Promise<Notice | undefined>): void {
    void (this.local ? this.local.run(tool, workspace, work) : work());
  }

  readonly activity = new Activity();
  readonly ipc = observeCommands(bindings, this.activity);
  readonly artifactStars = new ArtifactStarState(this.ipc);
  /** The backend's launch, replaced whole. */
  launch = $state.raw<LaunchView | null>(null);
  failure = $state<string | null>(null);
  /** The live branches, the waiting reviews and the shown Run. */
  readonly browse = new Browse(this.ipc);
  /** The Current of the branch shown in Chat's Graph. */
  readonly current = new Current(this.ipc);
  readonly definitions = new Definitions(this.ipc);
  /** The dragged Detail width, shared by the graph workspaces and Review. */
  detailWidth = $state<number | null>(loadWidth());
  /** The mode shown above the bottom bar; the others keep their place while hidden. */
  mode = $state<WindowMode>("verify");
  /** Every mode's Pane is shown; the bar's Pane switch and Ctrl+B hide them and show them again. */
  paneShown = $state(true);
  /** Verify's Pane selection, what its Main area shows and its open Detail. */
  readonly monitor = new MonitorState();
  /** Review's chosen review and what its main area shows. */
  readonly reviewMode = new ReviewModeState();
  /** Chat's sessions and the one shown. */
  readonly #chat: ChatModeState | null = web ? null : new ChatModeState(this.ipc, () => this.mode === "chat", (told) => this.chatAttention(told));
  /** What each Chat session, today and the session's project cost, for the usage popover. */
  readonly #chatUsage = web ? null : new ChatUsage(this.ipc);
  get chat(): ChatModeState {
    if (!this.#chat) throw new Error("Chat needs a desktop window.");
    return this.#chat;
  }
  get chatUsage(): ChatUsage {
    if (!this.#chatUsage) throw new Error("Chat needs a desktop window.");
    return this.#chatUsage;
  }
  settingsTab = $state<SettingsTab>("agents");

  openSettings(tab?: SettingsTab) {
    if (tab) this.settingsTab = tab;
    else if (!this.monitor.settings) this.settingsTab = "agents";
    this.monitor.settings = true;
  }

  /** J-ONBOARD: while nothing can run Chat or Review yet, no agent signed in and no API
   * provider set up, the person is taken as new and Settings opens on Agents. */
  async onboard() {
    try {
      if ((await call(this.ipc.agentsSetUp())) === false) this.openSettings("agents");
    } catch {
      // Unread, nothing is opened: Settings stays one click away.
    }
  }

  /** Quitting asks first while claims are held or a Chat turn runs in any session, as the
   * library lists them. */
  readonly leaving = Object.assign(new Leaving(this.ipc), {
    turns: async () => {
      try {
        const sessions = await call(this.ipc.chatList(null, null));
        return sessions.filter((session) => session.activity !== "idle").map((session) => session.title || "New chat");
      } catch {
        // Unread, no turn is named; the claims are still asked about.
        return [];
      }
    },
  });
  /** A newer release and its dialog. */
  readonly release = new Release(this.ipc);
  /** The numbers of this window's cancellable Human jobs. */
  readonly jobs = new Jobs();
  /** Which inspector sections are folded, by name, kept across launches. */
  readonly sections = new Sections();
  /** What the command palette lists: each part of the window registers its commands here. */
  readonly commands = new Registry();
  /** Human reviews by request: leaving and reopening a request keeps its drafts. */
  readonly reviews = $state<Record<string, Review>>({});
  /** Each Artifact's own tools and Tool log, by worktree and Artifact, while the app runs. */
  readonly tools = $state<Record<string, ArtifactTools>>({});
  palette = $state(false);
  help = $state(false);
  /** The Human reviews waiting for a person, whatever Review's filter shows: the bar's count. */
  waiting = $state(0);
  /** The Chat sessions that need a look, as the library counts them: the bar's Chat count. */
  chatCount = $state(0);
  /** The newest telling of the Chat count taken in. */
  #told = 0;
  #chatAttentionRead = Promise.resolve();
  /** Whether Chat's signals and failed scheduled verifies reach the system's notifications
   * while the window is behind. */
  readonly notices = new Notices();
  /** The scheduled verifies, as Settings' Schedules tab shows them. */
  readonly schedules = new ScheduleState(this.ipc);
  /** The Open by ID dialog. */
  asking = $state(false);
  wanted = $state("");
  windowWidth = $state(typeof window === "undefined" ? 0 : window.innerWidth);
  now = $state(Date.now());
  /** The active review: the claimed review last shown in Review, which viewers' Point and the
   * pet overlay act on; the library holds it and clears it when the review settles. */
  active = $state<string | null>(null);
  /** This window is in front. */
  focused = $state(true);
  /** The review the pet overlay was last asked to show, or `null` when it was hidden. */
  #pet: string | null = null;

  /** Register the last opened review, even unclaimed. Only the backend event arms Point. */
  async registerReview(id: string): Promise<void> {
    if (this.#registered === id) return;
    this.#registered = id;
    try {
      await call(this.ipc.activeReviewSet(id));
    } catch {
      if (this.#registered === id) this.#registered = null;
    }
  }
  #registered: string | null = null;

  /** Show the pet overlay for review `id`, or hide it for `null`. */
  async pet(id: string | null): Promise<void> {
    if (this.#pet === id) return;
    this.#pet = id;
    await this.ipc.petShow(id).catch(() => {});
  }

  /** One canonical Review, with requested IDs as aliases once IPC resolves them. */
  review(id: string): Review {
    return this.reviews[id] ?? (this.reviews[id] = new Review(id, this.jobs, (canonical, review) => this.#intern(canonical, review), this.ipc));
  }

  #intern(id: string, incoming: Review): Review {
    const aliases = Object.entries(this.reviews).filter(([, review]) => review === incoming);
    // A replaced state forgot this handle; a late read cannot repopulate that pool.
    if (aliases.length === 0) return incoming;
    const canonical = this.reviews[id] ?? incoming;
    for (const [alias] of aliases) this.reviews[alias] = canonical;
    this.reviews[id] = canonical;
    return canonical;
  }

  /** The tools of Artifact `artifact` in the worktree `workspace` of `branch`. */
  /** The tools of the Artifact `artifact` in `workspace` if a Detail asked for them; a lookup
   * that registers nothing. */
  knownTools(workspace: string, branch: BranchKey, artifact: string): ArtifactTools | undefined {
    return this.tools[toolsKey(workspace, branch, artifact)];
  }

  artifactTools(workspace: string, branch: BranchKey, artifact: string): ArtifactTools {
    const key = toolsKey(workspace, branch, artifact);
    return this.tools[key] ?? (this.tools[key] = new ArtifactTools(artifact, this.jobs, this.ipc));
  }

  /** Each Tool log goes to its review or Artifact; one nobody opened drops it. */
  logged(logs: KeyedLog[]): void {
    for (const { key, entries } of logs) {
      if (key.kind === "review") {
        for (const review of this.#reviewsOwnedBy(key.request)) review.logged(entries);
      } else this.knownTools(key.workspace, key.branch, key.artifact)?.logged(entries);
    }
  }

  /** Draft and Tool log events address the original request, including for shared followers. */
  #reviewsOwnedBy(owner: string): Review[] {
    return [...new SvelteSet(Object.values(this.reviews))].filter((review) => review.view?.owner === owner);
  }

  draftChanged(owner: string): void {
    for (const review of this.#reviewsOwnedBy(owner)) void review.readDraft();
  }

  /** A replaced state: the reviews and drafts of the old one no longer apply. */
  forgetReviews(): void {
    for (const id of Object.keys(this.reviews)) delete this.reviews[id];
    this.#registered = null;
  }

  /** The library told the Chat count, and what just ended or began to wait: the bar shows the
   * count, and each signal becomes a notification while the setting is on and the window is
   * not in front (J-CHAT-ATTENTION, J-SET-NOTIFY). A signal about the session Chat holds is
   * read into Chat first, shown or not, so the bar never tells of a turn Chat does not show
   * yet (J-MODES). */
  chatAttention(told: ChatAttention): void {
    // A telling that arrives after a newer one changes nothing.
    if (told.sequence <= this.#told) return;
    this.#told = told.sequence;
    const selected = this.chat.selected;
    // A tally may overtake the event that carried its signal. It still cannot put a new
    // badge ahead of the held conversation, or skip a read already waiting on that turn.
    if (selected !== null && (told.count > this.chatCount || told.signals.some((signal) => signal.session === selected))) {
      this.#chatAttentionRead = this.chat.readForAttention();
    }
    void this.#chatAttentionRead.then(() => {
      if (this.#told === told.sequence) this.chatCount = told.count;
    });
    for (const { title, body } of this.notices.due(told.signals, this.focused)) {
      // A system that cannot show it leaves nothing to say in the window.
      void call(this.ipc.notify(title, body)).catch(() => {});
    }
  }

  /** The app told of changed schedules, and of scheduled Runs that ended RED or ERROR: the
   * Schedules tab reads them again, and each failure becomes a notification while the setting
   * is on and the window is not in front (J-SET-SCHEDULE-RUNS, J-SET-NOTIFY). */
  schedulesChanged(told: SchedulesChanged): void {
    if (!this.schedules.changed(told)) return;
    for (const { title, body } of this.notices.dueScheduled(told.signals, this.focused)) {
      // A system that cannot show it leaves nothing to say in the window.
      void call(this.ipc.notify(title, body)).catch(() => {});
    }
  }

  /** Read the count of Human reviews waiting for a person again. */
  async countWaiting(): Promise<void> {
    try {
      this.waiting = await call(this.ipc.humanWaitingCount());
    } catch {
      // The count stays as it was; the next state change reads it again.
    }
  }

  /** Show Review with the Human review `id` open, as a reference opens it: its exact request,
   * without changing Review's filter or list (J-REVIEW-REF). `back`: it was followed from
   * Verify, so its stage header leads back there (J-REVIEW-BACK). */
  async showReview(id: string, back = false): Promise<void> {
    const r = this.reviewMode;
    this.mode = "review";
    r.back = back;
    try {
      const opened = await call(this.ipc.humanOpenReference(id, r.query));
      const review = this.review(id);
      review.adopt(opened.view);
      r.shown = { kind: "review", id: opened.view.id };
      r.selected = id;
      r.error = null;
    } catch (failure) {
      r.error = message(failure);
    }
  }

  /** Open the saved request `id` in Review: Human reviews open as references do, including
   * taken and submitted ones; other profiles open in the read-only Request view (J-OPEN-ID). */
  async openRequest(id: string): Promise<void> {
    const r = this.reviewMode;
    this.mode = "review";
    try {
      const detail = await call(this.ipc.requestDetail(id));
      if (detail.profile === "human") return await this.showReview(id);
      r.folds = { log: false };
      r.shown = { kind: "request", detail };
      r.selected = null;
      r.error = null;
    } catch (failure) {
      r.error = message(failure);
    }
  }

  /** The persisted Graph view of the shown, usable session, while Chat is in front. */
  readonly liveGraph = $derived(web ? this.local?.graph ?? null : this.mode === "chat" && this.chat.view?.session.view === "graph" && this.chat.view.session.unavailable === null ? this.chat.view.session : null);

  /** The window's title (J-PANE-TOGGLE): while the Pane is hidden it names what Chat or Verify
   * shows, which the Pane's selected row named; else, and in Review, the app's name. */
  readonly windowTitle = $derived.by(() => {
    const app = "Artifactize";
    if (this.paneShown) return app;
    if (this.mode === "chat") {
      const session = this.chat.view?.session;
      return session ? `${session.title || "New chat"} · ${session.branch || session.project} — ${app}` : app;
    }
    const shown = this.monitor.shown;
    if (this.mode !== "verify" || shown.kind !== "run") return app;
    const branch = this.browse.view?.branches.find((item) => keyOf(item.key) === keyOf(shown.branch));
    if (!branch) return `${shown.run} — ${app}`;
    return `${shown.run} · ${branch.name ? `${branch.project} / ${branch.name}` : branch.project} — ${app}`;
  });

  /** Only a visible graph consumes a finished Run's saved evidence. */
  runFinished(branch: BranchKey, run: string): void {
    if (this.liveGraph && !this.monitor.settings && keyOf(this.liveGraph.branchKey) === keyOf(branch)) {
      void this.current.runFinished(branch, run);
    }
  }

  /** New chat on the indicated branch or, without one, where Verify is left. */
  newChat(branch?: BranchKey): void {
    const shown = this.monitor.shown;
    void this.chat.newChat(branch ?? (shown.kind === "none" ? null : shown.branch), branch !== undefined);
  }

  /** Show a branch's Current in its most recent Chat session, or start New chat there. The
   * launch's own graph (`launched`) leaves Settings as it is: onboarding may already have opened
   * it over the mode, and stays over the graph beneath (J-ONBOARD). */
  async showBranchGraph(branch: BranchKey, launched = false): Promise<void> {
    if (!launched) this.monitor.settings = false;
    this.mode = "chat";
    await this.chat.openBranchGraph(branch, () => {
      if (this.mode === "chat") this.newChat(branch);
    });
  }

  /** Show Chat with session `id`, brought to Run `run`'s reference when one is named. */
  showChat(id: string, run: string | null = null): void {
    this.monitor.settings = false;
    void this.chat.open(id, run ? "conversation" : undefined, run);
    this.mode = "chat";
  }

  /** Show Verify with Run `run` on its branch and node `node`'s Detail open on `tab`. */
  showRun(run: string, node: string | null = null, tab: string | null = null): void {
    const m = this.monitor;
    m.settings = false;
    m.finding = false;
    this.mode = "verify";
    void this.#showRun(run, node, tab);
  }

  /** The library reads Run `run` by its ID, whatever the Pane lists, and says its live branch. */
  async #showRun(run: string, node: string | null, tab: string | null): Promise<void> {
    await this.browse.navigate({ run: { kind: "reference", id: run } });
    // A live refresh may have delivered this Run at a newer revision than the reference reply.
    const shown = this.browse.view?.run;
    if (shown?.kind !== "read" || shown.id !== run) return;
    const branch = shown.branch ?? shown.chatBranch;
    const m = this.monitor;
    if (shown.branch) {
      m.expanded.add(keyOf(shown.branch));
      m.selected = { kind: "chip", branch: shown.branch, chip: run };
    } else {
      m.selected = null;
    }
    m.runRead = null;
    m.shown = { kind: "run", branch, run };
    if (node !== null) m.opened = { source: { kind: "run", run }, node, tab };
    else if (m.opened?.source.kind !== "run" || m.opened.source.run !== run) m.opened = null;
  }

  /** The backend's launch arrived: remember it; the first snapshot opens what it asks for. */
  start(launch: LaunchView): void {
    this.launch = launch;
  }
}

export const [getAppState, setAppState] = createContext<AppState>();

/** Settings' tabs (J-SETTINGS). */
export type SettingsTab = "agents" | "mcp" | "usage" | "review" | "notifications" | "schedules" | "remote";
