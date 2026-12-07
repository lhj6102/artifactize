// Chat mode's own facts: the sessions the library lists, the session shown with its transcript,
// the target (ACP agent + configOptions, or direct HTTP model + effort) chosen for its next turn,
// Workspace Trust prompts, interactive permission responses, the Run reference to bring into view,
// the picker's agents/providers, and what is typed in each composer. One owner, kept in AppState.
import { tick } from "svelte";
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import { GraphWorkspace } from "../monitor/graph-workspace.svelte";
import {
  call,
  message,
  type BranchKey,
  type ChatAgentAccepts,
  type ChatAttention,
  type ChatBranch,
  type ChatCommitOffer,
  type ChatMentions,
  type ChatAgentSession,
  type ChatAgentSessions,
  type ChatQuestionAnswer,
  type ChatSession,
  type ChatSessionView,
  type ChatShelf,
  type ChatStarter,
  type ChatTarget,
  type ChatTrustRequirement,
  type ChatTurn,
  type ChatView,
  type Commands,
} from "../ipc/client";
import { keyOf } from "../monitor/monitor-state.svelte";
import { providerEntries, readAgent, readAgentCatalogues, readProvider, type MenuAgent, type MenuProvider } from "./model-providers";
import { preview, type Attached } from "./attachments";
import { Composer } from "./composer.svelte";
import { ChangesPanel } from "./changes-state.svelte";
import { quote, SideChat } from "./side-state.svelte";
import { estimateText, isPlan, plansBefore, REVISE_PROMPT } from "./plan-card";

/** Limit automatic agent-session discovery on mount per project to its primary/active worktrees
 * so multi-worktree repositories do not spawn dozens of ACP subprocesses at once. */
export const AUTO_DISCOVER_WORKTREES = 2;
/** Cap concurrent worktree agent-session discovery calls so switching into Chat stays snappy. */
const MAX_DISCOVERY_WORKTREES = 2;

class QuestionDraft {
  answers = $state<Record<number, ChatQuestionAnswer>>({});
  busy = $state(false);
  error = $state<string | null>(null);

  choice(index: number, choice: number, checked: boolean, multiple: boolean): void {
    const previous = this.answers[index] ?? { choices: [], text: "" };
    const choices = multiple
      ? checked ? [...previous.choices, choice] : previous.choices.filter((value) => value !== choice)
      : [choice];
    this.answers[index] = { ...previous, choices };
  }

  text(index: number, value: string): void {
    this.answers[index] = { choices: this.answers[index]?.choices ?? [], text: value };
  }
}

export class ChatModeState {
  composerPointer = $state(false);
  /** The library's sessions, newest activity first. */
  sessions = $state.raw<ChatSession[]>([]);
  query = $state("");
  /** The library has answered the current list query. */
  listed = $state(false);
  /** Why the library refused the Pane's search (an unknown `is:` term), in place of its rows. */
  listProblem = $state<string | null>(null);
  /** The session shown, by its ID. */
  selected = $state<string | null>(null);
  /** The shown session as the library last read it. */
  view = $state.raw<ChatView | null>(null);
  /** Only the selected transcript can be overridden. A library turn at that position always
   * wins, including when its invalidation arrives before the Send acknowledgement. */
  #echo = $derived<{ id: string; pending: { at: number; turn: ChatTurn } | null } | null>(
    this.selected === null ? null : { id: this.selected, pending: null },
  );
  readonly turns = $derived.by(() => {
    const view = this.view;
    const echo = this.#echo;
    const saved = view?.turns ?? [];
    return echo?.pending && echo.id === view?.session.id && echo.pending.at === saved.length
      ? [...saved, echo.pending.turn]
      : saved;
  });
  /** A session's inspection controls and where its conversation is read, kept independently. */
  readonly #graphs = new SvelteMap<string, GraphWorkspace>();
  readonly graph = $derived(this.selected === null ? null : (this.#graphs.get(this.selected) ?? null));
  readonly scroll: Record<string, { top: number; following: boolean }> = $state({});
  /** A Run reference to bring into view once the shown session is read (J-RUN-ORIGIN). */
  reveal = $state<string | null>(null);
  /** What is typed in each session's composer, by session: kept while another is shown. */
  readonly #composers: Record<string, Composer> = Object.create(null);
  composer(id: string): Composer | undefined {
    return this.#composers[id];
  }
  /** Work tied to a session, even if the person switches away while the command runs. */
  readonly sending = new SvelteMap<string, boolean>();
  readonly stopping = new SvelteMap<string, boolean>();
  readonly choosing = new SvelteMap<string, boolean>();
  readonly rejected = new SvelteMap<string, { text: string; attached: Attached[]; reason: string }>();
  /** What each agent said it reads in a message besides text and links, by agent ID. */
  readonly accepts = new SvelteMap<string, ChatAgentAccepts>();
  readonly #learning = new SvelteSet<string>();
  readonly respondingPermission = new SvelteSet<string>();
  /** The Artifacts each plan card's plan may touch, as the library estimated them, by
   * permission (J-CHAT-PLAN); asked once per card while the session is shown. */
  readonly planTouches = new SvelteMap<string, string[]>();
  readonly #estimating = new SvelteSet<string>();
  /** What `@` last found in a checkout for the text after it (J-CHAT-MENTION). */
  mentions = $state.raw<{ worktree: string; query: string; found: ChatMentions } | null>(null);
  #mentionAsks = 0;
  #asked: string | null = null;
  /** Checkouts whose `@` index the library was asked to read ahead. */
  readonly #warmed = new SvelteSet<string>();
  readonly #questionDrafts = new SvelteMap<string, QuestionDraft>();

  questionDraft(id: string): QuestionDraft | undefined { return this.#questionDrafts.get(id); }

  #editQuestion(id: string): QuestionDraft {
    let draft = this.questionDraft(id);
    if (!draft) {
      draft = new QuestionDraft();
      this.#questionDrafts.set(id, draft);
    }
    return draft;
  }

  chooseQuestion(id: string, index: number, choice: number, checked: boolean, multiple: boolean): void {
    this.#editQuestion(id).choice(index, choice, checked, multiple);
  }

  typeQuestion(id: string, index: number, text: string): void {
    this.#editQuestion(id).text(index, text);
  }
  readonly #marking = new SvelteSet<string>();
  /** The agents and API providers for the picker menu. */
  agents = $state.raw<MenuAgent[]>([]);
  providers = $state.raw<MenuProvider[]>([]);
  providerError = $state<string | null>(null);
  modelQuery = $state("");
  paneBranches = $state.raw<ChatBranch[]>([]);
  /** The library has answered the Pane's first listing of the projects' checkouts. */
  paneListed = $state(false);
  /** Open folder (J-PROJECT-OPEN): the folder's path as typed, what the library refused and
   * whether it is being opened; null while closed. */
  openingFolder = $state.raw<{ typed: string; error: string | null; busy: boolean } | null>(null);
  /** How far this machine is on the first-run path (J-CHAT-FIRST-RUN), as the library last
   * said: an agent or API provider set up, and a Run started; null until read. */
  connected = $state<boolean | null>(null);
  verified = $state<boolean | null>(null);
  /** What an empty session offers to start with, for the checkout it was read for
   * (J-CHAT-STARTERS). */
  starters = $state.raw<{ worktree: string; list: ChatStarter[] } | null>(null);
  readonly agentSessions = new SvelteMap<string, ChatAgentSessions | "loading" | { error: string }>();
  readonly refreshingAgentSessions = new SvelteSet<string>();
  readonly openingAgentSessions = new SvelteSet<string>();
  #discovering = 0;
  readonly #discoveryQueue: (() => void)[] = [];
  /** One consent path for sending, discovery, or opening after an executable changed. */
  trustPrompt = $state.raw<{
    action: { kind: "send"; id: string; prompt?: string; attached?: Attached[] } | { kind: "side" } | { kind: "discover" } | { kind: "open"; session: ChatAgentSession };
    worktree: string;
    requirement: ChatTrustRequirement;
    busy: boolean;
    error: string | null;
  } | null>(null);
  /** The target a new session on a worktree starts with, as the library says. */
  starting = $state.raw<{ worktree: string; branch: BranchKey | null; known: boolean; target: ChatTarget | null } | null>(null);
  /** What went wrong, for the main area's notice. */
  error = $state<string | null>(null);
  noticeOpen = $state(false);
  /** The New chat dialog is open, and the worktree it would start the session in. */
  creating = $state(false);
  branches = $state.raw<ChatBranch[] | null>(null);
  branchError = $state<string | null>(null);
  creatingSession = $state(false);
  worktree = $state<string | null>(null);
  /** Move chat: the session it moves, the checkout chosen, the live checkouts once read, what
   * the library refused, and whether the move is under way; null while closed. */
  moving = $state.raw<{ id: string; worktree: string; branches: ChatBranch[] | null; error: string | null; busy: boolean } | null>(null);
  /** Rename chat: the session it names, what is typed, what the library refused and whether
   * the rename is under way; null while closed. */
  renaming = $state.raw<{ id: string; typed: string; error: string | null; busy: boolean } | null>(null);
  /** Remove chat: the session it removes, by the name it is shown by; null while closed. */
  removing = $state.raw<{ id: string; title: string; error: string | null; busy: boolean } | null>(null);
  /** Commit with evidence (J-CHAT-COMMIT): the session whose agent it asks, in its checkout,
   * and what the library offers for that checkout; null while closed. */
  committing = $state.raw<{ id: string; worktree: string; offer: ChatCommitOffer } | null>(null);
  /** The sessions a pin, an archive or an unarchive is under way for. */
  readonly shelving = new SvelteSet<string>();
  /** The target/model menu is open. */
  picking = $state(false);
  /** The Pane's top row is the search field (J-CHAT). */
  searching = $state(false);
  /** The projects folded in the Pane, by name. */
  readonly folded = new SvelteSet<string>();
  /** Each session's reply card in its Graph view (J-CHAT-GRAPH). */
  readonly replies = new SvelteMap<string, { at: number; folded: boolean }>();
  /** The shown session's Changes panel (J-CHAT-CHANGES). */
  readonly changes: ChangesPanel;
  /** The shown session's side chat, in the same dock as Changes (J-CHAT-SIDE). */
  readonly side: SideChat;
  /** Find in the conversation (J-CHAT-FIND). */
  find = $state<{ text: string; at: number } | null>(null);
  /** How many places in the shown conversation hold the find field's text, as drawn. */
  found = $state(0);
  /** How far the floating chat reaches over the graph, its 12px gap included (D-CUR-10). */
  band = $state(0);
  /** The parts focus moves into. */
  readonly panes: {
    pane?: HTMLElement;
    search?: HTMLInputElement;
    searchTool?: HTMLButtonElement;
    main?: HTMLElement;
    composer?: HTMLTextAreaElement;
  } = $state({});

  /** Counts reads of the shown session: only the newest answer is shown. */
  #reads = 0;
  #reading = Promise.resolve();
  #opening = 0;
  #views = 0;
  #lists = 0;
  /** Imports that settled after a manual agent listing began, keyed by its worktree. */
  #importsDuringListing = new SvelteMap<string, SvelteSet<string>>();
  #providerReads = 0;
  #defaults = 0;
  #starterReads = 0;

  constructor(
    readonly ipc: Commands,
    readonly shown: () => boolean,
    /** Where what the library tells of the bar's Chat count goes. */
    readonly told: (attention: ChatAttention) => void = () => {},
  ) {
    this.changes = new ChangesPanel(ipc);
    this.side = new SideChat(ipc);
  }

  search(query: string): void {
    if (query === this.query) return;
    this.query = query;
    this.listed = false;
    void this.list();
  }

  /** Read the library's match list; a late reply to an older search cannot replace it. */
  async list(): Promise<void> {
    const mine = ++this.#lists;
    try {
      const sessions = await call(this.ipc.chatList(null, this.query.trim() === "" ? null : this.query));
      if (mine !== this.#lists) return;
      this.sessions = sessions;
      this.listed = true;
      this.listProblem = null;
    } catch (failure) {
      if (mine !== this.#lists) return;
      // A search the library refuses says why in the Pane; anything else is the main notice's.
      if (this.query.trim() === "") this.error = message(failure);
      else {
        this.sessions = [];
        this.listed = true;
        this.listProblem = message(failure);
      }
    }
  }

  /** Show session `id`, optionally selecting a library-owned view before reading it. */
  /** Include the launch folder even when there has never been an Artifactize chat there. */
  async listPaneFolders(): Promise<void> {
    try {
      this.paneBranches = (await call(this.ipc.chatBranches())) ?? [];
    } catch {
      // Saved Chat rows are still available when their live checkout cannot be enumerated.
    }
    this.paneListed = true;
  }

  /** Read again how far this machine is on the first-run path: whether an agent or an API
   * provider is set up (J-ONBOARD's question) and whether a Run was started. */
  async readFirstRun(): Promise<void> {
    await Promise.all([
      call(this.ipc.agentsSetUp()).then((connected) => (this.connected = connected), () => {}),
      this.readVerified(),
    ]);
  }

  /** Read again whether this machine has started a Run. Unread, the last answer stays. */
  async readVerified(): Promise<void> {
    try {
      this.verified = (await call(this.ipc.chatFirstRun())).verified;
    } catch {
      // The checklist keeps what it last read; it is a guide, not a gate.
    }
  }

  /** Open the Open folder dialog, its field empty. */
  openFolder(): void {
    this.openingFolder = { typed: "", error: null, busy: false };
  }

  /** Open the typed folder as a project: it joins the Pane's projects and New chat opens on it.
   * A refusal stays in the dialog. */
  async openProject(): Promise<boolean> {
    const opening = this.openingFolder;
    if (!opening || opening.busy || opening.typed.trim() === "") return false;
    this.openingFolder = { ...opening, busy: true, error: null };
    try {
      const branch = await call(this.ipc.chatOpenProject(opening.typed.trim()));
      this.openingFolder = null;
      await this.listPaneFolders();
      await this.newChat(branch.key, true);
      return true;
    } catch (failure) {
      if (this.openingFolder) this.openingFolder = { ...this.openingFolder, busy: false, error: message(failure) };
      return false;
    }
  }

  /** Read what an empty session in `worktree` offers to start with; a later read wins. */
  async readStarters(worktree: string): Promise<void> {
    const mine = ++this.#starterReads;
    try {
      const list = await call(this.ipc.chatStarters(worktree));
      if (mine === this.#starterReads) this.starters = { worktree, list: list ?? [] };
    } catch {
      if (mine === this.#starterReads) this.starters = { worktree, list: [] };
    }
  }

  /** Send a starter's one prompt as the shown session's message, as Send would; what the
   * composer holds stays in it. */
  async start(prompt: string): Promise<void> {
    const view = this.view;
    if (
      !view ||
      view.activity !== "idle" ||
      view.turns.length > 0 ||
      view.session.unavailable !== null ||
      view.session.shelf === "archived" ||
      view.session.target === null ||
      view.session.target.engine === "legacyClaudeAgent"
    ) {
      return;
    }
    await this.#submit(view.session.id, view.session.worktree, prompt);
  }

  async #withDiscoverySlot<T>(run: () => Promise<T>): Promise<T> {
    if (this.#discovering >= MAX_DISCOVERY_WORKTREES) {
      await new Promise<void>((resolve) => this.#discoveryQueue.push(resolve));
    }
    this.#discovering += 1;
    try {
      return await run();
    } finally {
      this.#discovering -= 1;
      this.#discoveryQueue.shift()?.();
    }
  }

  async listAgentSessions(worktree: string, refresh = false): Promise<void> {
    const previous = this.agentSessions.get(worktree);
    if (previous === "loading" || this.refreshingAgentSessions.has(worktree) || (previous !== undefined && !refresh)) return;
    const imported = new SvelteSet<string>();
    this.#importsDuringListing.set(worktree, imported);
    if (previous && "sessions" in previous) {
      this.refreshingAgentSessions.add(worktree);
    } else {
      this.agentSessions.set(worktree, "loading");
    }
    try {
      const listing = await this.#withDiscoverySlot(() => call(this.ipc.chatAgentSessions(worktree)));
      this.agentSessions.set(
        worktree,
        listing ? { ...listing, sessions: listing.sessions.filter((item) => !imported.has(item.id)) } : listing,
      );
    } catch (failure) {
      this.agentSessions.set(worktree, { error: message(failure) });
    } finally {
      this.#importsDuringListing.delete(worktree);
      this.refreshingAgentSessions.delete(worktree);
    }
  }

  discoverWith(worktree: string, requirement: ChatTrustRequirement): void {
    this.trustPrompt = { action: { kind: "discover" }, worktree, requirement, busy: false, error: null };
  }

  async openAgentSession(worktree: string, session: ChatAgentSession): Promise<void> {
    if (this.openingAgentSessions.has(session.id)) return;
    this.openingAgentSessions.add(session.id);
    this.error = null;
    try {
      const opened = await call(this.ipc.chatOpenAgentSession(worktree, session.agent, session.id));
      if (opened.kind === "trustRequired") {
        this.trustPrompt = { action: { kind: "open", session }, worktree, requirement: opened.data, busy: false, error: null };
      } else {
        // The library just saved this entry as a Chat. Remove only that old Pane row;
        // no agent probe is needed, even if a manual refresh is already reading the list.
        this.#importsDuringListing.get(worktree)?.add(session.id);
        const listing = this.agentSessions.get(worktree);
        if (listing && listing !== "loading" && "sessions" in listing) {
          this.agentSessions.set(worktree, { ...listing, sessions: listing.sessions.filter((item) => item.id !== session.id) });
        }
        await Promise.all([this.open(opened.data), this.list()]);
      }
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.openingAgentSessions.delete(session.id);
    }
  }

  async open(id: string, kind?: ChatSessionView, reveal: string | null = null): Promise<void> {
    const opening = ++this.#opening;
    if (kind) {
      try {
        await call(this.ipc.chatSetView(id, kind));
      } catch (failure) {
        if (opening === this.#opening) this.error = message(failure);
        return;
      }
    }
    if (opening !== this.#opening) return;
    ++this.#views;
    if (this.selected !== id) {
      this.#questionDrafts.clear();
      this.view = null;
      this.picking = false;
      this.find = null;
      this.changes.close();
      this.side.close();
    }
    this.reveal = reveal;
    this.#composers[id] ??= new Composer();
    this.selected = id;
    this.error = null;
    this.creating = false;
    if (!this.#graphs.has(id)) this.#graphs.set(id, new GraphWorkspace());
    await this.read();
  }

  /** A branch reference chooses the latest session in the library, not the visible list. */
  async openBranchGraph(branch: BranchKey, withoutSession: () => void): Promise<void> {
    const opening = ++this.#opening;
    try {
      const session = await call(this.ipc.chatLatestForBranch(branch));
      if (opening !== this.#opening) return;
      if (session) await this.open(session.id, "graph");
      else withoutSession();
    } catch (failure) {
      if (opening === this.#opening) this.error = message(failure);
    }
  }

  /** Change the shown session's view. The command's answer is the saved session. */
  async setView(kind: ChatSessionView): Promise<void> {
    const id = this.selected;
    if (!id || !this.view || this.view.session.view === kind) return;
    const changing = ++this.#views;
    try {
      const session = await call(this.ipc.chatSetView(id, kind));
      if (kind === "conversation") this.replies.delete(id);
      else {
        this.find = null;
        // The Changes panel is the conversation's (J-CHAT-CHANGES).
        if (this.changes.shown?.session === id) this.changes.close();
        this.side.close();
      }
      if (changing !== this.#views || this.view?.session.id !== id) return;
      this.view = { ...this.view, session };
      this.error = null;
      await this.read();
    } catch (failure) {
      if (changing === this.#views) this.error = message(failure);
    }
  }

  /** Open New chat on a branch from the library's full list, not Verify's search result. */
  async newChat(branch: BranchKey | null, exact: boolean, project: string | null = null): Promise<void> {
    const opening = ++this.#opening;
    this.branches = null;
    this.branchError = null;
    this.worktree = null;
    this.starting = null;
    this.creating = true;
    try {
      const branches = await call(this.ipc.chatBranches());
      if (!this.creating || opening !== this.#opening) return;
      this.branches = branches;
      const selected =
        (branch ? branches.find((item) => keyOf(item.key) === keyOf(branch)) : undefined) ??
        (project !== null ? branches.find((item) => item.project === project) : undefined) ??
        (exact ? undefined : branches[0]);
      if (selected) {
        this.worktree = selected.workspace;
        void this.readStarting(selected.workspace, selected.key);
      }
    } catch (error) {
      if (this.creating && opening === this.#opening) this.branchError = message(error);
    }
  }

  /** Open Move chat for the shown session: the live checkouts, its own first (J-CHAT-MOVE). */
  async openMove(): Promise<void> {
    const view = this.view;
    if (!view || view.activity !== "idle") return;
    const id = view.session.id;
    this.moving = { id, worktree: view.session.worktree, branches: null, error: null, busy: false };
    try {
      const branches = await call(this.ipc.chatBranches());
      if (this.moving?.id !== id) return;
      const own = branches.filter((item) => item.workspace === view.session.worktree);
      this.moving = {
        ...this.moving,
        branches: [...own, ...branches.filter((item) => item.workspace !== view.session.worktree)],
      };
    } catch (failure) {
      if (this.moving?.id === id) this.moving = { ...this.moving, branches: [], error: message(failure) };
    }
  }

  /** Move the session to the checkout chosen in Move chat; a refusal stays in the dialog. */
  async move(): Promise<boolean> {
    const moving = this.moving;
    if (!moving || moving.busy) return false;
    this.moving = { ...moving, busy: true, error: null };
    try {
      const session = await call(this.ipc.chatSetWorktree(moving.id, moving.worktree));
      if (this.moving?.id !== moving.id) return false;
      this.moving = null;
      if (this.view?.session.id === session.id) this.view = { ...this.view, session };
      void this.read();
      void this.list();
      return true;
    } catch (failure) {
      if (this.moving?.id === moving.id) this.moving = { ...this.moving, busy: false, error: message(failure) };
      return false;
    }
  }

  /** The library's answer about session `session` replaces the shown one's, if it is shown. */
  #saved(session: ChatSession): void {
    if (this.view?.session.id === session.id) this.view = { ...this.view, session };
  }

  /** Open Rename chat for `session`, its field holding the name it is shown by. */
  openRename(session: ChatSession): void {
    this.renaming = { id: session.id, typed: session.name ?? session.title, error: null, busy: false };
  }

  /** Name the session as typed; with the field emptied it gets back the title its agent or its
   * first message gave it. A refusal stays in the dialog. */
  async rename(): Promise<boolean> {
    const renaming = this.renaming;
    if (!renaming || renaming.busy) return false;
    this.renaming = { ...renaming, busy: true, error: null };
    try {
      const typed = renaming.typed.trim();
      const session = await call(this.ipc.chatRename(renaming.id, typed === "" ? null : typed));
      if (this.renaming?.id === renaming.id) this.renaming = null;
      this.#saved(session);
      void this.list();
      return true;
    } catch (failure) {
      if (this.renaming?.id === renaming.id) this.renaming = { ...this.renaming, busy: false, error: message(failure) };
      return false;
    }
  }

  /** Pin, unpin, archive or unarchive session `id`. An archived session leaves the list and,
   * if shown, stays shown read-only until it is unarchived. */
  async shelve(id: string, shelf: ChatShelf): Promise<void> {
    if (this.shelving.has(id)) return;
    this.shelving.add(id);
    try {
      this.#saved(await call(this.ipc.chatShelve(id, shelf)));
      await this.list();
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.shelving.delete(id);
    }
  }

  /** Open Commit with evidence on `session`, shown first, once the library has read what its
   * checkout's latest Run gives as evidence and whether it has a remote. */
  async openCommit(session: ChatSession): Promise<void> {
    if (this.selected !== session.id) await this.open(session.id);
    try {
      const offer = await call(this.ipc.chatCommitOffer(session.worktree));
      if (this.selected === session.id) this.committing = { id: session.id, worktree: session.worktree, offer };
    } catch (failure) {
      this.error = message(failure);
    }
  }

  /** Ask the agent to commit, or to open a pull request, with the message the library wrote and
   * the Run attached as `@` attaches one; it goes as Send sends it, Workspace Trust included,
   * and what is typed in the composer stays there. */
  async commit(kind: "commit" | "pullRequest"): Promise<void> {
    const committing = this.committing;
    if (!committing) return;
    const { id, worktree, offer } = committing;
    const prompt = kind === "commit" ? offer.commit : offer.pullRequest;
    const view = this.view;
    if (prompt === null || view?.session.id !== id || view.activity !== "idle" || this.sending.has(id) || this.choosing.has(id) || this.stopping.has(id)) return;
    this.committing = null;
    const attached: Attached[] = offer.run
      ? [{ attachment: { kind: "mention", mention: { kind: "run", id: offer.run.id } }, name: offer.run.id }]
      : [];
    await this.#submit(id, worktree, prompt, attached);
  }

  /** Ask whether to remove `session`, naming it. */
  openRemove(session: ChatSession): void {
    this.removing = { id: session.id, title: session.title, error: null, busy: false };
  }

  /** Remove the session the dialog names from Artifactize; shown, the main area empties. */
  async remove(): Promise<boolean> {
    const removing = this.removing;
    if (!removing || removing.busy) return false;
    this.removing = { ...removing, busy: true, error: null };
    try {
      await call(this.ipc.chatRemove(removing.id));
      if (this.removing?.id === removing.id) this.removing = null;
      if (this.selected === removing.id) {
        ++this.#opening;
        ++this.#reads;
        this.selected = null;
        this.view = null;
        this.find = null;
      }
      this.#graphs.delete(removing.id);
      this.replies.delete(removing.id);
      this.rejected.delete(removing.id);
      delete this.#composers[removing.id];
      delete this.scroll[removing.id];
      await this.list();
      return true;
    } catch (failure) {
      if (this.removing?.id === removing.id) this.removing = { ...this.removing, busy: false, error: message(failure) };
      return false;
    }
  }

  /** Read the shown session again: its turns stream, permissions update, and Run cards change. */
  read(acknowledge = true): Promise<void> {
    return (this.#reading = this.#read(acknowledge));
  }

  /** A signal waits for the Chat read it asked for, or the newer read that replaced it. */
  async readForAttention(): Promise<void> {
    await this.read();
    let reading: Promise<void>;
    do {
      reading = this.#reading;
      await reading;
    } while (reading !== this.#reading);
  }

  async #read(acknowledge: boolean): Promise<void> {
    const id = this.selected;
    if (id === null) return;
    const mine = ++this.#reads;
    try {
      const view = await call(this.ipc.chatOpen(id));
      if (mine !== this.#reads || this.selected !== id) return;
      // A side chat is shown beside its session, never on its own (J-CHAT-SIDE): a reference to
      // it, such as a Run's origin, shows its session with the side chat open.
      const main = view.session.sideOf;
      if (main) {
        await this.open(main, "conversation");
        if (this.selected === main) await this.side.open(main, { side: id });
        return;
      }
      this.view = view;
      const current = this.sessions;
      const index = current.findIndex((item) => item.id === view.session.id);
      if (index !== -1) {
        const prior = current[index];
        const next = view.session;
        if (
          prior.activity !== next.activity ||
          prior.outcome !== next.outcome ||
          prior.unseen !== next.unseen ||
          prior.title !== next.title ||
          prior.name !== next.name ||
          prior.updatedAt !== next.updatedAt ||
          prior.shelf !== next.shelf ||
          prior.worktree !== next.worktree
        ) {
          this.sessions = current.map((item, i) => (i === index ? next : item));
        }
      }
      this.changes.follow(view);
      const echo = this.#echo?.pending;
      if (this.#echo?.id === id && echo && view.turns.length > echo.at) this.#echo = { id, pending: null };
      for (const questionId of this.#questionDrafts.keys()) {
        const pending = view.turns.some(({ blocks }) => blocks.some((block) =>
          block.kind === "question" && block.status === "pending" && block.questionId === questionId));
        if (!pending) this.#questionDrafts.delete(questionId);
      }
      if (view.activity === "idle") this.stopping.delete(id);
      if (view.session.target?.engine === "acp") {
        void this.#learnAccepts(view.session.target.agent);
        this.#warmMentions(view.session.worktree);
      }
      this.#estimatePlans(view);
      if (acknowledge) this.acknowledge();
    } catch (failure) {
      if (mine === this.#reads && this.selected === id) this.error = message(failure);
    }
  }

  /** Ask the library what `@` followed by `query` names in `worktree`; a later ask wins, and
   * the same ask is not repeated while the list stays open. A failed ask lists nothing. */
  async findMentions(worktree: string, query: string): Promise<void> {
    const asked = `${worktree}\n${query}`;
    if (this.#asked === asked) return;
    this.#asked = asked;
    const mine = ++this.#mentionAsks;
    try {
      const found = await call(this.ipc.chatMentions(worktree, query));
      if (mine === this.#mentionAsks) this.mentions = { worktree, query, found };
    } catch {
      if (mine === this.#mentionAsks) this.mentions = null;
    }
  }

  /** The `@` list closed: the next `@` asks the library again. */
  closeMentions(): void {
    if (this.#asked === null && this.mentions === null) return;
    this.#asked = null;
    ++this.#mentionAsks;
    this.mentions = null;
  }

  /** Have the library read a checkout's `@` index once, before the first `@` is typed, so the
   * list shows from it at once. */
  #warmMentions(worktree: string): void {
    if (this.#warmed.has(worktree)) return;
    this.#warmed.add(worktree);
    void call(this.ipc.chatMentions(worktree, "")).catch(() => this.#warmed.delete(worktree));
  }

  /** Learn once what `agent` reads in a message, from its listing (the library keeps it warm). */
  async #learnAccepts(agent: string): Promise<void> {
    if (this.accepts.has(agent) || this.#learning.has(agent)) return;
    this.#learning.add(agent);
    try {
      const cached = (await readAgentCatalogues(this.ipc))[agent];
      const availability = cached?.kind === "ready" ? cached : await readAgent(this.ipc, agent);
      if (availability.kind === "ready") this.accepts.set(agent, availability.accepts);
    } finally {
      this.#learning.delete(agent);
    }
  }

  /** Tell the library which session the person looks at: Chat shown with it open, else none.
   * That one leaves the bar's Chat count (J-CHAT-ATTENTION). */
  look(id: string | null): void {
    // Outside Tauri (component tests) nothing answers and nothing counts.
    this.ipc.chatLook(id).then(
      (told: ChatAttention | null) => told && this.told(told),
      () => {},
    );
  }

  acknowledge(): void {
    if (this.view?.session.unseen && this.view.activity === "idle" && this.shown()) void this.#markSeen(this.view.session.id);
  }

  async #markSeen(id: string): Promise<void> {
    if (this.#marking.has(id)) return;
    this.#marking.add(id);
    try {
      await call(this.ipc.chatMarkSeen(id));
      if (this.selected === id) await this.read(false);
      await this.list();
    } catch (failure) {
      if (this.selected === id) this.error = message(failure);
    } finally {
      this.#marking.delete(id);
    }
  }

  /** Focus speculatively prepares an ACP session. The daemon checks trust and owns its lifetime;
   * an archived session's agent stays closed (J-CHAT-ARCHIVE). */
  prespawn(): void {
    const view = this.view;
    if (view?.session.target?.engine === "acp" && view.session.unavailable === null && view.session.shelf !== "archived" && view.turns.length === 0) {
      // Preparation is best-effort. A later Send reports any launch or trust problem normally.
      void call(this.ipc.chatPrespawn(view.session.id)).catch(() => {});
    }
  }

  /** Echo the message immediately. A refusal rolls back the echo, leaving the draft and
   * Workspace Trust / Restore behavior intact. */
  async send(): Promise<void> {
    const view = this.view;
    if (
      !view ||
      view.activity !== "idle" ||
      view.session.unavailable !== null ||
      view.session.target === null ||
      view.session.target.engine === "legacyClaudeAgent"
    ) {
      return;
    }
    await this.#submit(view.session.id, view.session.worktree);
  }

  /** Send what session `id`'s composer holds; the library decides whether the session takes it.
   * Trust's retry comes here past `send`'s checks of the shown session: the library held the
   * session while it checked the launcher, so a read from then may still say a turn runs. */
  async #submit(id: string, worktree: string, prompt?: string, attachments: Attached[] = []): Promise<void> {
    const composer = this.composer(id);
    if (!composer) return;
    // A starter's or a commit's prompt goes on its own, with what it attaches; the composer's
    // draft stays where it is.
    const text = prompt ?? composer.shown;
    const attached = prompt === undefined ? composer.attached : attachments;
    if (text.trim() === "" || this.sending.has(id) || this.choosing.has(id) || this.stopping.has(id)) return;
    const view = this.view?.session.id === id ? this.view : null;
    this.sending.set(id, true);
    this.rejected.delete(id);
    const finish = prompt === undefined ? composer.begin() : () => {};
    const at = view?.turns.length;
    const priorReply = this.replies.get(id);
    if (at !== undefined) {
      this.#echo = { id, pending: { at, turn: { user: text, attachments: attached.map(preview), blocks: [], state: { kind: "running" } } } };
      if (view?.session.view === "graph") this.replies.set(id, { at, folded: false });
    }
    const rollback = () => {
      finish(false);
      if (this.#echo?.id === id) this.#echo = { id, pending: null };
      if (this.replies.get(id)?.at === at) {
        if (priorReply) this.replies.set(id, priorReply);
        else this.replies.delete(id);
      }
    };
    try {
      const outcome = await call(
        this.ipc.chatSend(
          id,
          text,
          attached.map(({ attachment }) => attachment),
          null,
        ),
      );
      if (outcome.kind === "trustRequired") {
        rollback();
        this.trustPrompt = {
          action: { kind: "send", id, prompt, attached: prompt === undefined ? undefined : attached },
          worktree,
          requirement: outcome.requirement,
          busy: false,
          error: null,
        };
        return;
      }
      finish(true);
      if (this.selected === id) {
        this.error = null;
        await this.read();
      }
      void this.list();
    } catch (failure) {
      rollback();
      this.rejected.set(id, { text, attached, reason: message(failure) });
    } finally {
      this.sending.delete(id);
    }
  }

  /** Open the shown session's side chat (J-CHAT-SIDE), with Run `run` attached to a new one; the
   * Changes panel gives it the dock. */
  async openSide(run: string | null = null): Promise<void> {
    const view = this.view;
    if (!view || view.session.view !== "conversation") return;
    this.changes.close();
    await this.side.open(view.session.id, { run });
    await tick();
    this.side.field?.focus({ preventScroll: true });
  }

  /** Send the side chat's message; one that needs Workspace Trust first asks for it. */
  async sendSide(): Promise<void> {
    const view = this.view;
    if (!view) return;
    const requirement = await this.side.send();
    if (requirement) this.trustPrompt = { action: { kind: "side" }, worktree: view.session.worktree, requirement, busy: false, error: null };
  }

  /** Put a side chat's answer into the shown session's composer, quoted, after what is typed
   * there, for the person to send (J-CHAT-SIDE); nothing is sent. */
  async quoteSide(text: string): Promise<void> {
    const id = this.selected;
    const composer = id === null ? undefined : this.composer(id);
    if (!composer) return;
    const typed = composer.shown.trimEnd();
    composer.type(typed === "" ? quote(text) : `${typed}\n\n${quote(text)}`);
    await tick();
    const field = this.panes.composer;
    field?.focus({ preventScroll: true });
    field?.setSelectionRange(composer.shown.length, composer.shown.length);
  }

  /** Record explicit Workspace Trust and retry the waiting send seamlessly. */
  async confirmTrust(): Promise<void> {
    const prompt = this.trustPrompt;
    if (!prompt || prompt.busy) return;
    this.trustPrompt = { ...prompt, busy: true, error: null };
    try {
      await call(
        this.ipc.chatTrustGrant(
          prompt.worktree,
          prompt.requirement.agentId,
          prompt.requirement.scope,
          prompt.requirement.fingerprint,
        ),
      );
      this.trustPrompt = null;
      switch (prompt.action.kind) {
        case "discover":
          await this.listAgentSessions(prompt.worktree, true);
          break;
        case "open":
          await this.openAgentSession(prompt.worktree, prompt.action.session);
          break;
        case "send":
          if (this.selected === prompt.action.id) await this.#submit(prompt.action.id, prompt.worktree, prompt.action.prompt, prompt.action.attached);
          break;
        case "side":
          await this.sendSide();
          break;
      }
    } catch (failure) {
      if (this.trustPrompt?.action === prompt.action) {
        this.trustPrompt = { ...prompt, busy: false, error: message(failure) };
      }
    }
  }

  /** Submit a user's choice for a pending ACP permission card (`PENDING -> SELECTED`); whether
   * the library took it. */
  async respondPermission(sessionId: string, permissionId: string, optionId: string): Promise<boolean> {
    if (this.respondingPermission.has(permissionId)) return false;
    this.respondingPermission.add(permissionId);
    try {
      await call(this.ipc.chatPermissionRespond(sessionId, permissionId, optionId));
      if (this.selected === sessionId) await this.read();
      void this.list();
      return true;
    } catch (failure) {
      if (this.selected === sessionId) this.error = message(failure);
      return false;
    } finally {
      this.respondingPermission.delete(permissionId);
    }
  }

  /** Revise… on a plan card (J-CHAT-PLAN): answer with the agent's own reject option, then put
   * a follow-up in the composer, unless it holds a draft already, for the person to say what to
   * change and send. Nothing is sent for them. */
  async revisePlan(sessionId: string, permissionId: string, rejectOptionId: string): Promise<void> {
    if (!(await this.respondPermission(sessionId, permissionId, rejectOptionId))) return;
    const composer = this.composer(sessionId);
    if (!composer || this.selected !== sessionId) return;
    if (composer.empty) composer.type(REVISE_PROMPT);
    // The field shows the follow-up once it is drawn; the caret then waits at its end.
    await tick();
    const field = this.panes.composer;
    field?.focus();
    field?.setSelectionRange(composer.shown.length, composer.shown.length);
  }

  /** Ask the library, once per plan card, which Artifacts its plan may touch. */
  #estimatePlans(view: ChatView): void {
    const plans = plansBefore(view.turns);
    for (const block of view.turns.flatMap((turn) => turn.blocks)) {
      if (block.kind !== "permission" || !isPlan(block)) continue;
      const id = block.permissionId;
      if (this.planTouches.has(id) || this.#estimating.has(id)) continue;
      const text = estimateText(block, plans.get(id) ?? []);
      if (text === "") continue;
      this.#estimating.add(id);
      void call(this.ipc.chatPlanArtifacts(view.session.worktree, text))
        .then((touched) => this.planTouches.set(id, touched))
        // An estimate that cannot be made shows nothing.
        .catch(() => this.planTouches.set(id, []))
        .finally(() => this.#estimating.delete(id));
    }
  }

  async respondQuestion(sessionId: string, questionId: string, answers: ChatQuestionAnswer[] | null): Promise<void> {
    const draft = this.#editQuestion(questionId);
    if (draft.busy) return;
    draft.busy = true;
    draft.error = null;
    try {
      const accepted = await call(this.ipc.chatQuestionRespond(sessionId, questionId, answers));
      draft.busy = accepted;
      if (accepted) draft.answers = {};
      if (this.selected === sessionId) await this.read();
      void this.list();
    } catch (failure) {
      draft.busy = false;
      draft.error = message(failure);
    }
  }

  restore(id: string): void {
    const rejected = this.rejected.get(id);
    const composer = this.composer(id);
    if (!rejected || !composer?.empty) return;
    composer.type(rejected.text);
    composer.attached = rejected.attached;
    this.rejected.delete(id);
  }

  async stop(): Promise<void> {
    const view = this.view;
    if (!view || view.activity === "idle" || this.stopping.has(view.session.id)) return;
    const id = view.session.id;
    this.stopping.set(id, true);
    this.error = null;
    try {
      const requested = await call(this.ipc.chatStop(id));
      if (this.selected === id) await this.read();
      if (!requested) this.stopping.delete(id);
    } catch (failure) {
      this.stopping.delete(id);
      if (this.selected === id) this.error = message(failure);
    }
  }

  async openLink(url: string): Promise<void> {
    try {
      await call(this.ipc.chatOpenLink(url));
    } catch (failure) {
      this.error = message(failure);
    }
  }

  async copy(text: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      this.error = "Clipboard is unavailable.";
    }
  }

  /** Save the selected ChatTarget (ACP agent + configOptions, or direct HTTP model + effort). */
  async setTarget(id: string, selection: ChatTarget): Promise<void> {
    this.picking = false;
    if (this.choosing.has(id)) return;
    this.choosing.set(id, true);
    try {
      const saved = await call(this.ipc.chatSetTarget(id, selection));
      if (this.view?.session.id === id) {
        ++this.#reads;
        this.view = { ...this.view, session: saved };
        this.error = null;
        await this.read();
      }
    } catch (failure) {
      if (this.selected === id) this.error = message(failure);
    } finally {
      this.choosing.delete(id);
    }
  }

  /** Open immediately with the last known groups; a slow group never holds back another. */
  async openPicker(): Promise<void> {
    this.picking = true;
    this.modelQuery = "";
    const mine = ++this.#providerReads;
    this.providerError = null;
    const failed = (failure: unknown) => {
      if (mine === this.#providerReads) this.providerError = message(failure);
    };
    await Promise.all([
      this.#listAgents(mine).catch(failed),
      this.#listProviders(mine).catch(failed),
    ]);
  }

  async #listAgents(mine: number): Promise<void> {
    const [listed, cached] = await Promise.all([call(this.ipc.chatAgentsList()), readAgentCatalogues(this.ipc)]);
    if (mine !== this.#providerReads) return;
    this.agents = listed.map((entry) => ({
      entry,
      availability: cached[entry.id] ?? this.agents.find((item) => item.entry.id === entry.id)?.availability ?? { kind: "loading" },
    }));
    await Promise.all(listed.map(async (entry) => {
      const availability = await readAgent(this.ipc, entry.id);
      if (mine !== this.#providerReads) return;
      if (availability.kind === "ready") this.accepts.set(entry.id, availability.accepts);
      this.agents = this.agents.map((item) => item.entry.id === entry.id ? { entry, availability } : item);
    }));
  }

  async #listProviders(mine: number): Promise<void> {
    const listed = await call(this.ipc.providersList());
    if (mine !== this.#providerReads) return;
    const entries = providerEntries(listed);
    this.providers = entries.map(({ provider, directBackend }) => ({
      provider,
      directBackend,
      listing: this.providers.find((item) => item.provider === provider)?.listing ?? { kind: "loading" },
    }));
    await Promise.all(entries.map(async ({ provider, directBackend }) => {
      const listing = await readProvider(this.ipc, provider);
      if (mine !== this.#providerReads) return;
      this.providers = this.providers.map((item) => item.provider === provider ? { provider, directBackend, listing } : item);
    }));
  }

  /** Ask the library which target a new session on `worktree` starts with. */
  async readStarting(worktree: string, branch: BranchKey | null): Promise<void> {
    const mine = ++this.#defaults;
    this.starting = { worktree, branch, known: false, target: null };
    try {
      const target = await call(this.ipc.chatDefaultTarget(worktree, branch));
      if (mine === this.#defaults) this.starting = { worktree, branch, known: true, target };
    } catch (failure) {
      if (mine !== this.#defaults || !this.creating) return;
      this.starting = { worktree, branch, known: true, target: null };
      this.error = message(failure);
    }
  }

  /** The daemon applies the cached default at Create, even while discovery is pending. */
  async create(worktree: string): Promise<boolean> {
    const branch = this.branches?.find((item) => item.workspace === worktree);
    if (!branch || this.creatingSession) return false;
    this.creatingSession = true;
    try {
      const session = await call(this.ipc.chatCreate(worktree, branch.key, null));
      await this.list();
      await this.open(session.id);
      return true;
    } catch (failure) {
      this.error = message(failure);
      return false;
    } finally {
      this.creatingSession = false;
    }
  }
}
