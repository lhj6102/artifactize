<script lang="ts">
  // Chat: Artifactize's own agent on a branch (J-CHAT…). Its Pane's top row is New chat and
  // Search, then the projects, each a folder row over its sessions, newest first. Its main area
  // is the stage (J-STAGE): the view tabs and the shown view's tools in the stage header, then
  // the conversation in a column of the reading measure with the composer under it, or the
  // branch's Current with the composer and the reply card floating over its bottom
  // (J-CHAT-GRAPH). Each verify the agent starts is a Run reference that opens the Run in
  // Verify. Sessions, turns and Run cards are the library's.
  import { Dialog } from "bits-ui";
  import { PaneGroup, Pane as Split, PaneResizer } from "paneforge";
  import { onMount, tick, untrack } from "svelte";
  import { Coalesced } from "../ipc/coalesced";
  import type { Attachment } from "svelte/attachments";
  import {
    message,
    onSessionChanged,
    onStateChanged,
    type BranchKey,
    type ChatAgentCommand,
    type ChatMcpSkippedServer,
    type ChatMention,
    type ChatRun,
    type ChatRunState,
    type ChatSession,
    type ChatStarterKind,
    type ChatToolContent,
    type ChatTurn,
  } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";
  import { keyOf } from "../monitor/monitor-state.svelte";
  import Icon from "../shell/Icon.svelte";
  import { statusIcon } from "../shell/icons";
  import { tone } from "../shell/tone";
  import { mainSplitMinimum, PANE_MIN } from "../monitor/detail-width";
  import Stage from "../shell/Stage.svelte";
  import Reference from "../shell/Reference.svelte";
  import { composing } from "../shell/keys";
  import { targetSummary } from "./model-providers";
  import { commandText, suggestCommands } from "./agent-commands";
  import { IMAGE_TYPES, link, pickable, readFile } from "./attachments";
  import { mentionAt, mentionIcon, mentionName, sameMention, withMention } from "./mentions";
  import { activity, taskStatus } from "./tool-line";
  import { places } from "../shell/find";
  import ChatActivity from "./ChatActivity.svelte";
  import ToolContent from "./ToolContent.svelte";
  import ChatMarkdown from "./ChatMarkdown.svelte";
  import ChatQuestion from "./ChatQuestion.svelte";
  import PermissionCard from "./PermissionCard.svelte";
  import PlanSteps from "./PlanSteps.svelte";
  import { plansBefore } from "./plan-card";
  import ModelPicker from "./ModelPicker.svelte";
  import SessionMenu from "./SessionMenu.svelte";
  import CurrentView from "./CurrentView.svelte";
  import ChangesPanel from "./ChangesPanel.svelte";
  import SideChatPanel from "./SideChatPanel.svelte";
  import GraphStage from "../monitor/GraphStage.svelte";
  import ScanState from "./ScanState.svelte";
  import UsageGauge from "./UsageGauge.svelte";
  import { AUTO_DISCOVER_WORKTREES } from "./chat-state.svelte";

  const app = getAppState();
  const { current, chat: c } = app;
  /** The gap between the floating chat and the graph's bottom. */
  const FLOAT_GAP = 12;

  const branches = $derived(c.branches ?? []);
  /** Keep saved rows and the agent's rows in the same project folder. */
  const projects = $derived.by(() => {
    type Folder = { members: ChatSession[]; worktrees: [string, string][]; branch: BranchKey };
    const byProject: [string, Folder][] = [];
    function folder(name: string, branch: BranchKey): Folder {
      const shown = byProject.find(([key]) => key === name)?.[1];
      if (shown) return shown;
      const created: Folder = { members: [], worktrees: [], branch };
      byProject.push([name, created]);
      return created;
    }
    function addWorktree(parent: Folder, worktree: string, label: string) {
      if (!parent.worktrees.some(([path]) => path === worktree)) parent.worktrees.push([worktree, label]);
    }
    for (const item of c.sessions) {
      const parent = folder(item.project, item.branchKey);
      parent.members.push(item);
      if (!item.unavailable) addWorktree(parent, item.worktree, item.branch ?? "");
    }
    for (const item of c.paneBranches) addWorktree(folder(item.project, item.key), item.workspace, item.name);
    return byProject;
  });
  const searchWords = $derived(c.query.trim().toLowerCase().split(/\s+/));
  const folders = $derived(projects.map(([project, folder]) => ({
    project,
    ...folder,
    agents: [...folder.worktrees].map(([worktree, branch]) => {
      const listing = c.agentSessions.get(worktree);
      const visible = listing && listing !== "loading" && "sessions" in listing
        ? listing.sessions.filter((item) => !c.sessions.some((saved) => saved.id === item.id) &&
          searchWords.every((word) => `${item.title} ${item.agentName} ${project} ${branch}`.toLowerCase().includes(word)))
        : [];
      return { worktree, branch, listing, visible };
    }),
  })).filter((folder) => !c.query.trim() || folder.members.length > 0 || folder.agents.some((agent) => agent.visible.length > 0)));
  const view = $derived(c.view);
  const session = $derived(view?.session ?? null);
  /** Chat knows a project: a folder opened, a launch, a branch with Runs or a session's. */
  const project = $derived(c.paneBranches.length > 0 || c.sessions.length > 0);
  /** The first-run checklist's three steps, while one of them is still to do (J-CHAT-FIRST-RUN);
   * null once all are done, or until the library has said how far this machine is. */
  const firstRun = $derived.by(() => {
    const { connected, verified } = c;
    if (connected === null || verified === null || !c.paneListed || (connected && project && verified)) return null;
    return [
      { name: "Connect an agent", detail: "Sign in to an agent's CLI, or set up an API provider.", done: connected, action: "Open Settings", ready: true, act: () => app.openSettings("agents") },
      { name: "Open a project", detail: "Any folder; one in a Git checkout brings its branches.", done: project, action: "Open folder…", ready: true, act: () => c.openFolder() },
      { name: "Verify for the first time", detail: "Start a chat on a branch and ask its agent to verify it.", done: verified, action: "New chat", ready: project, act: () => app.newChat() },
    ];
  });
  /** What the shown empty session offers to start with, once read for its checkout (J-CHAT-STARTERS). */
  const starters = $derived(session && c.starters?.worktree === session.worktree ? c.starters.list : []);
  const turns = $derived(c.turns.map((turn) => ({ ...turn, activity: activity(turn.blocks) })));
  type Shown = (typeof turns)[number];
  /** The session's latest plan steps as each plan card was asked (J-CHAT-PLAN). */
  const plans = $derived(plansBefore(c.turns));
  /** The side chat's, for its own plan cards (J-CHAT-SIDE). */
  const sidePlans = $derived(plansBefore(c.side.turns));
  /** Why the shown session can open no side chat, or null when it can (J-CHAT-SIDE). */
  const sideOff = $derived.by(() => {
    if (!session) return null;
    if (session.unavailable !== null) return session.unavailable;
    if (session.shelf === "archived") return "Unarchive the chat to open a side chat";
    if (session.target?.engine !== "acp") return "A side chat needs an agent";
    if (turns.length === 0) return "Send a first message to open a side chat";
    return null;
  });
  const graph = $derived(session?.view === "graph");
  const mainMin = $derived(graph ? mainSplitMinimum(app.windowWidth) : 30);
  const live = $derived(graph && session?.unavailable === null);
  const mainNotice = $derived((live ? c.graph?.graph.error : null) ?? c.error);
  const running = $derived((view?.activity ?? "idle") !== "idle");
  const stopping = $derived(session !== null && c.stopping.has(session.id));
  const submitting = $derived(session !== null && (c.sending.has(session.id) || c.choosing.has(session.id)));
  const rejected = $derived(session === null ? undefined : c.rejected.get(session.id));
  const away = $derived(session !== null && c.scroll[session.id]?.following === false);
  const typed = $derived(session ? c.composer(session.id)?.shown ?? "" : "");
  /** What the session's agent reported: the commands it offers and its context usage. */
  const agent = $derived(view?.agent ?? { commands: [], usage: null });
  /** The commands or the hint the composer offers for what is typed (J-CHAT-COMMANDS). */
  const suggestion = $derived(session?.target?.engine === "acp" ? suggestCommands(agent.commands, typed) : { kind: "none" as const });
  /** The command the keyboard is on, and the text the list was closed at with Esc. */
  let commandAt = $state(0);
  let commandsClosedAt = $state<string | null>(null);
  const commandList = $derived(suggestion.kind === "commands" && commandsClosedAt !== typed ? suggestion.commands : []);
  const commandOn = $derived(Math.min(commandAt, Math.max(0, commandList.length - 1)));
  /** Where the caret stands in the composer, which says the `@` word being typed. */
  let caret = $state(0);
  /** The `@` word the caret ends, for an agent (J-CHAT-MENTION); `/` commands come first. */
  const mentionWord = $derived(session?.target?.engine === "acp" && commandList.length === 0 ? mentionAt(typed, caret) : null);
  /** The mention the keyboard is on, and the text the list was closed at with Esc. */
  let mentionAtKey = $state(0);
  let mentionsClosedAt = $state<string | null>(null);
  /** What `@` found for the shown session's checkout, in its three groups. */
  const mentionGroups = $derived.by(() => {
    const shown = c.mentions;
    if (!session || !mentionWord || mentionsClosedAt === typed || shown?.worktree !== session.worktree) return [];
    const { files, artifacts, runs } = shown.found;
    type Item = { mention: ChatMention; detail: string; state: ChatRunState | null | undefined };
    const groups: { label: string; items: Item[] }[] = [
      { label: "Files", items: files.map(({ path, folder }) => ({ mention: { kind: "file", path, folder }, detail: "", state: undefined })) },
      { label: "Artifacts", items: artifacts.map(({ name, definition, line }) => ({ mention: { kind: "artifact", name }, detail: `${definition}:${line}`, state: undefined })) },
      { label: "Runs", items: runs.map(({ id, state, comment }) => ({ mention: { kind: "run", id }, detail: comment ?? "", state })) },
    ];
    return groups.filter((group) => group.items.length > 0);
  });
  const mentionList = $derived(mentionGroups.flatMap((group) => group.items));
  const mentionOn = $derived(Math.min(mentionAtKey, Math.max(0, mentionList.length - 1)));
  /** The shown session's composer, and what its agent reads besides text and links. */
  const drafting = $derived(session ? c.composer(session.id) : undefined);
  const accepts = $derived(session?.target?.engine === "acp" ? (c.accepts.get(session.target.agent) ?? null) : null);
  let picker = $state<HTMLInputElement>();

  /** Attach picked or pasted files in order; the first that cannot be attached says why. */
  async function attachFiles(files: File[]) {
    const into = drafting;
    const reads = accepts;
    if (!into || !reads) return;
    for (const file of files) {
      try {
        into.attach(await readFile(file, reads));
      } catch (failure) {
        into.problem = message(failure);
      }
      if (into.problem !== null) break;
    }
  }

  /** A pasted image is attached; pasted text is typed as usual. */
  function pasted(event: ClipboardEvent) {
    const images = [...(event.clipboardData?.files ?? [])].filter((file) => IMAGE_TYPES.includes(file.type));
    if (images.length === 0 || !accepts?.images) return;
    if (!event.clipboardData?.types.includes("text/plain")) event.preventDefault();
    void attachFiles(images);
  }

  function addLink() {
    if (!drafting) return;
    try {
      drafting.attach(link(drafting.linkTyped));
    } catch (failure) {
      drafting.problem = message(failure);
    }
    if (drafting.problem === null) closeLink();
  }

  function closeLink() {
    if (!drafting) return;
    drafting.linking = false;
    drafting.linkTyped = "";
    c.panes.composer?.focus({ preventScroll: true });
  }

  function linkKey(event: KeyboardEvent) {
    if (composing(event)) return;
    if (event.key === "Enter") {
      event.preventDefault();
      addLink();
    } else if (event.key === "Escape") {
      event.preventDefault();
      closeLink();
    }
  }

  /** What the Attach button says it attaches. */
  function attachLabel(images: boolean, files: boolean): string {
    return files ? (images ? "Attach images or files" : "Attach files") : "Attach images";
  }

  /** A server the session's agent was not given, and why (J-CHAT-MCP). */
  function skippedText({ name, transport, reason }: ChatMcpSkippedServer): string {
    const kind = transport === "stdio" ? "stdio" : transport.toUpperCase();
    return reason === "unsupportedTransport" ? `${name} (the agent does not take ${kind} servers)` : `${name} (a Chat plugin has its name)`;
  }

  /** What a sent attachment is called beside it. */
  function attachmentName(item: ChatToolContent): string {
    switch (item.kind) {
      case "image":
        return `Image (${item.mimeType})`;
      case "resource":
        return item.uri;
      case "link":
        return item.label ?? item.uri;
      case "mention":
        return mentionName(item.mention);
      case "summary":
        return "Summary of this chat";
      default:
        return item.kind;
    }
  }
  /** The target New chat's session starts with, once the library said it for the chosen branch. */
  const answer = $derived(c.starting !== null && c.starting.worktree === c.worktree ? c.starting : null);
  const starting = $derived(answer?.target ?? null);
  const reading = $derived(answer === null || !answer.known);
  /** The shown session's reply card in Graph: the turn sent from Graph, while it is read. */
  const reply = $derived.by(() => {
    const card = session ? c.replies.get(session.id) : undefined;
    const turn = card ? turns[card.at] : undefined;
    return card && turn ? { at: card.at, folded: card.folded, turn } : null;
  });
  /** Which place of the conversation's matches the find field shows. */
  const shownPlace = $derived(c.found === 0 || !c.find ? 0 : ((c.find.at % c.found) + c.found) % c.found);

  /** How long ago `at` (an RFC 3339 time) was, as the Pane says it. */
  function age(at: string, now: number): string {
    const seconds = Math.max(0, (now - Date.parse(at)) / 1000);
    if (seconds < 60) return "now";
    if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
    if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`;
    return `${Math.floor(seconds / 86400)}d`;
  }

  const ages = $derived(new Map(c.sessions.map((item) => [item.id, age(item.updatedAt, app.now)])));

  function sessionState(item: ChatSession) {
    if (item.activity === "waitingPermission") return "waiting";
    if (item.outcome === "running" || item.activity === "running") return "running";
    return item.unseen ? (item.outcome === "completed" ? "finished" : item.outcome) : null;
  }

  /** A Run card's status word and its icon's status. */
  function runStatus(state: ChatRunState | null): { word: string; status: "RUNNING" | "GREEN" | "RED" | "ERROR" | "YELLOW" | "WAITING_HUMAN" | "QUEUED" | "INCOMPLETE" } {
    switch (state) {
      case "green":
        return { word: "GREEN", status: "GREEN" };
      case "red":
        return { word: "RED", status: "RED" };
      case "error":
      case "cancelled":
        return { word: (state ?? "").toUpperCase(), status: "ERROR" };
      case "incomplete":
        return { word: "INCOMPLETE", status: "INCOMPLETE" };
      case "yellow":
        return { word: "YELLOW", status: "YELLOW" };
      case "waiting_human":
        return { word: "Waiting", status: "WAITING_HUMAN" };
      case "preparing":
      case "waiting":
        return { word: "Queued", status: "QUEUED" };
      case "running":
        return { word: "Running", status: "RUNNING" };
      case "cancelling":
        return { word: "Cancelling", status: "RUNNING" };
      default:
        return { word: "Status unavailable", status: "INCOMPLETE" };
    }
  }

  /** A starter's icon: what it asks the agent to do. */
  function starterIcon(kind: ChatStarterKind): { name: "verify" | "artifact" | "red"; tone: string } {
    switch (kind) {
      case "verify":
        return { name: "verify", tone: "" };
      case "declare":
        return { name: "artifact", tone: "" };
      case "fix":
        return { name: "red", tone: "tone-red" };
    }
  }

  /** Read what an empty session's checkout offers each time its starters are shown. */
  const readingStarters = (worktree: string): Attachment => () => {
    untrack(() => void c.readStarters(worktree));
  };

  /** Read how far this machine is on the first-run path each time the main area has no
   * session, and again once Settings closes over it (an agent may have been signed in). */
  const readingFirstRun: Attachment = () => {
    if (app.monitor.settings) return;
    untrack(() => void c.readFirstRun());
  };

  function write(text: string, at = text.length) {
    if (session) c.composer(session.id)?.type(text);
    commandAt = 0;
    moved(text, at);
  }

  /** A line comment from the Changes panel becomes the next message: it is put in the
   * composer after what is already typed there, for the person to send (J-CHAT-CHANGES). */
  function commentInComposer(text: string) {
    const typedNow = typed.trimEnd();
    const next = typedNow === "" ? text : `${typedNow}\n\n${text}`;
    write(next);
    c.panes.composer?.focus({ preventScroll: true });
  }

  /** The caret moved: ask what the `@` word it ends names, or close the list when it ends none. */
  function moved(text: string, at: number) {
    const before = mentionWord;
    caret = at;
    const word = session?.target?.engine === "acp" ? mentionAt(text, at) : null;
    if (word && session) {
      if (before?.start !== word.start || before.query !== word.query) mentionAtKey = 0;
      void c.findMentions(session.worktree, word.query);
    } else {
      c.closeMentions();
    }
  }

  /** Name `mention` in the `@` word's place and attach it, once; the caret follows the name. */
  async function chooseMention(mention: ChatMention) {
    const word = mentionWord;
    if (!session || !drafting || !word) return;
    if (!drafting.attached.some(({ attachment }) => attachment.kind === "mention" && sameMention(attachment.mention, mention))) {
      drafting.attach({ attachment: { kind: "mention", mention }, name: mentionName(mention) });
      if (drafting.problem !== null) return;
    }
    const next = withMention(typed, word, mention);
    write(next.text, next.caret);
    const field = c.panes.composer;
    field?.focus({ preventScroll: true });
    await tick();
    field?.setSelectionRange(next.caret, next.caret);
  }

  /** Put a command in the composer, ready for what it takes. */
  function chooseCommand(command: ChatAgentCommand) {
    write(commandText(command));
    c.panes.composer?.focus({ preventScroll: true });
  }

  /** Enter sends, Shift+Enter breaks the line, Esc stops a running turn; an input method's
   * keys are its own. */
  function composerKey(event: KeyboardEvent) {
    if (composing(event) || event.ctrlKey || event.metaKey || event.altKey) return;
    // While commands are listed, the arrows move along them and Enter or Tab takes one; Enter
    // on a command typed whole sends it.
    if (commandList.length > 0) {
      const whole = commandList.some((command) => `/${command.name}` === typed);
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : commandList.length - 1;
        commandAt = (commandOn + step) % commandList.length;
        return;
      }
      if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey && !whole)) {
        event.preventDefault();
        chooseCommand(commandList[commandOn]);
        return;
      }
      if (event.key === "Escape" && !running) {
        event.preventDefault();
        commandsClosedAt = typed;
        return;
      }
    }
    // While mentions are listed, the arrows move along them, Enter or Tab names one and Esc
    // closes the list.
    if (mentionList.length > 0) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : mentionList.length - 1;
        mentionAtKey = (mentionOn + step) % mentionList.length;
        return;
      }
      if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) {
        event.preventDefault();
        void chooseMention(mentionList[mentionOn].mention);
        return;
      }
      if (event.key === "Escape" && !running) {
        event.preventDefault();
        mentionsClosedAt = typed;
        return;
      }
    }
    // The composer's own keys: Enter is how it sends, as a field with no button would write.
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void c.send();
    } else if (event.key === "Escape" && running) {
      event.preventDefault();
      if (!c.picking) void c.stop();
    }
  }

  async function create(event: SubmitEvent) {
    event.preventDefault();
    if (!c.worktree) return;
    if (await c.create(c.worktree)) {
      c.creating = false;
      await tick();
      c.panes.composer?.focus();
    }
  }

  /** The scroll position this component last placed on the mounted conversation element, so a
   * streaming update arriving before the browser's async scroll event cannot snap a user's
   * scroll back to the end. */
  let placed: { log: HTMLElement; top: number } | null = null;

  /** Read the same place again after a view or session switch; only follow at the end. */
  function remember(log: HTMLElement) {
    const id = session?.id;
    if (!id || app.mode !== "chat") return;
    const top = log.scrollTop;
    placed = { log, top };
    // A programmatic reveal may already be at the bottom; only an actual scroll or the button
    // should end that reading position.
    if (c.scroll[id]?.top === top) return;
    c.scroll[id] = { top, following: log.scrollHeight - log.clientHeight - top <= 2 };
  }

  function scrollToEnd(log: HTMLElement, id: string) {
    log.scrollTop = log.scrollHeight;
    placed = { log, top: log.scrollTop };
    c.scroll[id] = { top: log.scrollTop, following: true };
  }

  /** The floating chat's height, followed as the card folds, unfolds or grows and the composer
   * grows: the graph's camera keeps its Artifacts out of that band. */
  const banding: Attachment<HTMLElement> = (float) => {
    const measure = () => (c.band = Math.ceil(float.getBoundingClientRect().height) + FLOAT_GAP);
    const sized = new ResizeObserver(measure);
    sized.observe(float);
    measure();
    return () => {
      sized.disconnect();
      c.band = 0;
    };
  };

  /** The reply card follows its newest line as the reply streams. */
  const followReply: Attachment<HTMLElement> = (body) => {
    void reply?.turn;
    body.scrollTop = body.scrollHeight;
  };

  /** The place last brought into view, so a streaming turn does not move the reader again. */
  let lastShown = "";
  /** Find in the conversation (J-CHAT-FIND): mark every place the text appears, through the
   * CSS highlights so the conversation's own nodes stay as drawn, and bring the shown one into
   * view when it changes. Re-marks as the conversation streams. */
  const marking: Attachment<HTMLElement> = (log) => {
    const find = c.find;
    void c.turns;
    const highlights = typeof CSS !== "undefined" && "highlights" in CSS ? CSS.highlights : null;
    const text = find && find.text.trim() !== "" ? find.text.toLowerCase() : "";
    if (!find || text === "") {
      c.found = 0;
      lastShown = "";
      return;
    }
    const ranges = places(log, text);
    c.found = ranges.length;
    if (ranges.length === 0) return;
    const at = ((find.at % ranges.length) + ranges.length) % ranges.length;
    if (highlights) {
      highlights.set("chat-find", new Highlight(...ranges));
      highlights.set("chat-find-current", new Highlight(ranges[at]));
    }
    const key = `${text}#${at}`;
    if (key !== lastShown) {
      lastShown = key;
      ranges[at].startContainer.parentElement?.scrollIntoView?.({ block: "center" });
    }
    return () => {
      highlights?.delete("chat-find");
      highlights?.delete("chat-find-current");
    };
  };

  /** Enter shows the next place, Shift+Enter the one before; Esc closes the field. */
  function findKey(event: KeyboardEvent) {
    const find = c.find;
    if (!find || composing(event)) return;
    if (event.key === "Enter") {
      event.preventDefault();
      c.find = { text: find.text, at: find.at + (event.shiftKey ? -1 : 1) };
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      c.find = null;
      c.panes.main?.focus({ preventScroll: true });
    }
  }

  /** Esc in the Pane's search: every session listed again, and the top row back. */
  async function closeSearch() {
    c.search("");
    c.searching = false;
    await tick();
    c.panes.searchTool?.focus();
  }

  const follow: Attachment<HTMLElement> = (log) => {
    const id = session?.id;
    const reveal = c.reveal;
    const turns = view?.turns; // Recheck when a library snapshot brings a new line or Run card.
    if (!id || !turns || app.mode !== "chat") {
      placed = null;
      return;
    }
    let attached = true;
    function place() {
      if (!attached || !id || app.mode !== "chat") return;
      const card = reveal && [...log.querySelectorAll<HTMLElement>("[data-run]")].find((item) => item.dataset.run === reveal);
      if (card && c.reveal === reveal) {
        card.scrollIntoView({ block: "center" });
        placed = { log, top: log.scrollTop };
        c.scroll[id] = { top: log.scrollTop, following: false };
        c.reveal = null;
      } else if (!c.reveal) {
        if (placed !== null && placed.log === log && log.scrollTop !== placed.top) {
          remember(log);
          return;
        }
        const kept = c.scroll[id];
        const following = !kept || kept.following;
        log.scrollTop = following ? log.scrollHeight : kept.top;
        placed = { log, top: log.scrollTop };
        if (following) c.scroll[id] = { top: log.scrollTop, following: true };
      }
    }
    queueMicrotask(place);
    const dimensions = new ResizeObserver(place);
    dimensions.observe(log);
    if (log.firstElementChild) dimensions.observe(log.firstElementChild);
    return () => { attached = false; dimensions.disconnect(); };
  };

  /** The shown session and the list read again as the library changes them, one read of each at
   * a time, also while another mode is shown: Chat's state stays current behind it, so showing
   * Chat again never shows what has already changed (J-MODES). Only drawing waits: the hidden
   * workspace is not laid out until it is shown. */
  const rereading = new Coalesced(() => c.read());
  const sideReading = new Coalesced(() => c.side.read());
  const listing = new Coalesced(() => c.list());
  const following: Attachment = () => {
    if (app.mode !== "chat") return;
    untrack(() => c.acknowledge());
  };
  /** The session the person looks at, for the bar's Chat count (J-CHAT-ATTENTION). */
  const looking: Attachment = () => {
    const id = app.mode === "chat" ? c.selected : null;
    untrack(() => c.look(id));
  };

  onMount(() => {
    void c.list();
    void c.listPaneFolders();
    const unsession = onSessionChanged((id) => {
      if (id === c.selected) rereading.request();
      if (id === c.side.id) sideReading.request();
      listing.request();
    }, () => {
      // Tauri's webview listener registers asynchronously. Read after it is ready as well,
      // so a first chunk written after Send's snapshot cannot be lost in that gap.
      if (c.selected !== null) rereading.request();
      if (c.side.id !== null) sideReading.request();
    });
    // A Run a session started moves on, or a checkout changed: the cards and sessions follow.
    const unstate = onStateChanged(() => {
      rereading.request();
      if (c.side.id !== null) sideReading.request();
      listing.request();
      // A first Run started anywhere ticks the first-run checklist's last step (J-LIVE).
      if (c.verified === false) void c.readVerified();
    });
    return () => {
      unsession();
      unstate();
    };
  });
</script>

{#snippet runCard(card: ChatRun, inSide: boolean)}
  {@const status = runStatus(card.state)}
  {@const attention = [...card.failed, ...card.waiting].join(", ")}
  <div class="run" class:asks={!inSide && !graph && sideOff === null} data-run={card.id}>
    <span class={tone(status.status)}><Icon name={statusIcon(status.status)} /></span>
    <span class="mono">{card.id}</span>
    <b class={tone(status.status)}>{status.word}</b>
    <span class="what">{attention}</span>
    {#if !inSide && !graph && sideOff === null}
      <!-- A side chat about this Run, the Run attached to its message (J-CHAT-SIDE, D-CHAT-38). -->
      <button class="button small quiet" onclick={() => void c.openSide(card.id)}>Ask about this Run</button>
    {/if}
    <Reference onclick={() => app.showRun(card.id)}>Open in Verify</Reference>
  </div>
{/snippet}

<!-- What a person sent, with what was attached to it, in the conversation and the side chat. -->
{#snippet userMessage(turn: ChatTurn)}
  <div class="message">{turn.user}{#if turn.attachments.length > 0}<ul class="sent" aria-label="Attachments">
    {#each turn.attachments as item, index (index)}
      <li>
        {#if item.kind === "image" && item.data !== null}
          <img src="data:{item.mimeType};base64,{item.data}" alt={attachmentName(item)} />
        {:else}
          <Icon name={item.kind === "mention" ? mentionIcon(item.mention) : item.kind === "summary" ? "chat" : item.kind === "link" ? "link" : "file"} /><span>{attachmentName(item)}</span>
        {/if}
      </li>
    {/each}
  </ul>{/if}</div>
{/snippet}

<!-- A side chat's turn, its cards its own (J-CHAT-SIDE). -->
{#snippet sideTurn(turn: ChatTurn, id: string | null)}
  {@render turnBody({ ...turn, activity: activity(turn.blocks) }, { id, plans: sidePlans, side: true })}
{/snippet}

<!-- What the agent reported it changed in an ended turn: one line that opens the Changes panel (J-CHAT-CHANGES, D-CHAT-31). -->
{#snippet changedLine(turn: Shown, at: number)}
  {#if turn.changes && turn.state.kind !== "running" && turn.state.kind !== "waitingPermission" && session}
    {@const { files, added, removed } = turn.changes}
    {@const sid = session.id}
    {@const open = c.changes.shown?.session === sid && c.changes.shown.turn === at}
    <button class="changed" aria-expanded={open} onclick={() => { if (open) c.changes.close(); else { c.side.close(); c.changes.open(sid, at, view); } }}>
      <span class="icon"><Icon name="edit" /></span>
      <span>Changed {files} {files === 1 ? "file" : "files"}</span>
      <span class="counts">+{added} −{removed}</span>
    </button>
  {/if}
{/snippet}

<!-- What the agent did in a turn and how it ended, in the conversation, the reply card and the
     side chat (J-CHAT-SIDE), whose cards answer for the side chat's own session. -->
{#snippet turnBody(turn: Shown, owner: { id: string | null; plans: ReturnType<typeof plansBefore>; side: boolean })}
  {@const turnActive = turn.state.kind === "running" || turn.state.kind === "waitingPermission"}
  {#each turn.activity as part (part.at)}
    {#if part.kind === "group"}
      <ChatActivity tools={part.tools} grouped running={turnActive} />
    {:else if part.block.kind === "text"}
      <ChatMarkdown text={part.block.text} />
    {:else if part.block.kind === "thought"}
      <details class="thought">
        <summary><Icon name="fold" />Thought</summary>
        <div class="thought-body"><ChatMarkdown text={part.block.text} /></div>
      </details>
    {:else if part.block.kind === "tool"}
      <ChatActivity tools={[part.block]} running={turnActive} />
    {:else if part.block.kind === "plan"}
      <div class="plan" role="region" aria-label="Agent plan">
        <p class="plan-label">Plan</p>
        <PlanSteps steps={part.block.steps} />
      </div>
    {:else if part.block.kind === "question"}
      {@const question = part.block}
      {#if owner.id !== null}
        {@const sid = owner.id}
        {#key question.questionId}
          <ChatQuestion {question} sessionId={sid} />
        {/key}
      {/if}
    {:else if part.block.kind === "permission"}
      <PermissionCard permission={part.block} sessionId={owner.id} steps={owner.plans.get(part.block.permissionId)} />
    {:else if part.block.kind === "notice"}
      <p class="notice-block" role="status">{part.block.text}</p>
    {:else if part.block.kind === "task"}
      <!-- A Task with no Run: one quiet line, as a notice (D-CHAT-13). -->
      <p class="notice-block" role="status">{part.block.task.message ?? `${part.block.task.tool}: ${taskStatus[part.block.task.status]}`}</p>
    {:else if part.block.kind === "handoff"}
      <!-- One quiet line, as a notice (D-CHAT-13). -->
      <p class="notice-block" role="status">Continued from {part.block.from} to {part.block.to}</p>
    {:else if part.block.kind === "content"}
      <!-- An image, resource or link the agent's message carried, in its place (D-CHAT-13). -->
      <div class="content-block"><ToolContent items={[part.block.content]} /></div>
    {:else}
      {@render runCard(part.block.card, owner.side)}
    {/if}
  {/each}
  {#if turn.state.kind === "stopped"}
    <p class="end">Stopped</p>
  {:else if turn.state.kind === "interrupted"}
    <p class="end">Interrupted · The app or agent process exited before the turn finished.</p>
  {:else if turn.state.kind === "failed"}
    <p class="end failed">{turn.state.message}</p>
  {/if}
{/snippet}

<!-- The composer: one field, the target picker at its bottom left and Send at its bottom right. -->
{#snippet composer(current: ChatSession)}
  {@const canSendTarget = current.target !== null && current.target.engine !== "legacyClaudeAgent"}
  {@const switchedFrom = c.view?.session.id === current.id ? c.view.handoffFrom : null}
  {@const archived = current.shelf === "archived"}
  <!-- An archived session, or one whose branch cannot be worked on now, sends nothing. -->
  {@const off = current.unavailable !== null || archived}
  <div class="composer">
    {#if !graph && current.unavailable}
      <!-- The session's branch cannot be worked on now: it says why, and sends nothing. -->
      <p class="unavailable" role="status">{current.unavailable}</p>
    {:else if archived && current.unavailable === null}
      <!-- An archived session is read until it is unarchived (J-CHAT-ARCHIVE). -->
      <p class="unavailable" role="status">
        <span>This chat is archived.</span>
        <button class="button small quiet" disabled={c.shelving.has(current.id)} onclick={() => void c.shelve(current.id, "listed")}>Unarchive</button>
      </p>
    {/if}
    {#if current.legacyMigrationNotice}
      <div class="legacy-banner" role="status">
        {#if current.target?.engine === "legacyClaudeAgent"}
          <span>Legacy Claude Agent Chat has been retired. Choose <strong>Claude</strong> or an API provider below to continue this conversation with an automatic handoff.</span>
        {:else}
          <span>Migrated from legacy Antigravity Chat to the unified ACP engine; sending continues with a deterministic handoff.</span>
        {/if}
      </div>
    {:else if switchedFrom}
      <!-- Switching engine or agent is said above the composer before the next message (D-CHAT-13). -->
      <div class="legacy-banner" role="status">
        <span>Switched from {switchedFrom}; the next message continues with a handoff.</span>
      </div>
    {/if}
    {#if !graph && turns.length === 0 && !off}
      {@const ready = canSendTarget && !running && !submitting}
      <!-- An empty session's starters, by its checkout's state; each sends one prompt (J-CHAT-STARTERS). -->
      <div class="starters" role="group" aria-label="Start with" {@attach readingStarters(current.worktree)}>
        {#each starters as starter (starter.kind)}
          {@const icon = starterIcon(starter.kind)}
          <button class="starter" disabled={!ready} title={ready ? undefined : "Choose a model to send"} aria-labelledby="starter-{starter.kind}" aria-describedby="starter-{starter.kind}-detail" onclick={() => void c.start(starter.prompt)}>
            <span class="step-icon {icon.tone}"><Icon name={icon.name} /></span>
            <span class="step-text"><span class="step-name" id="starter-{starter.kind}">{starter.title}</span><span class="step-detail" id="starter-{starter.kind}-detail">{starter.detail}</span></span>
          </button>
        {/each}
      </div>
    {/if}
    {#if rejected}
      <div class="rejected">
        <span class="failed" role="status">{rejected.reason}</span>
        <button class="button small quiet" onclick={() => void c.copy(rejected.text)}>Copy</button>
        <button class="button small quiet" disabled={!drafting?.empty} onclick={() => { c.restore(current.id); c.panes.composer?.focus({ preventScroll: true }); }}>Restore</button>
      </div>
    {/if}
    {#if commandList.length > 0}
      <div class="commands" id="chat-commands" role="listbox" aria-label="Commands">
        {#each commandList as command, index (command.name)}
          <button
            type="button"
            class="command"
            class:on={index === commandOn}
            id={`chat-command-${index}`}
            role="option"
            aria-selected={index === commandOn}
            tabindex="-1"
            onpointerdown={(event) => event.preventDefault()}
            onclick={() => chooseCommand(command)}
          >
            <span class="command-name">/{command.name}</span>
            {#if command.hint}<span class="command-hint">{command.hint}</span>{/if}
            <span class="command-description">{command.description}</span>
          </button>
        {/each}
      </div>
    {:else if suggestion.kind === "hint"}
      <p class="command-line"><span class="command-name">/{suggestion.command.name}</span> <span class="command-hint">{suggestion.command.hint}</span></p>
    {:else if mentionList.length > 0}
      <!-- What `@` names, in the `/` list's look: the checkout's files and folders, its Artifacts and its Runs (J-CHAT-MENTION). -->
      <div class="commands" id="chat-mentions" role="listbox" aria-label="Mentions">
        {#each mentionGroups as group (group.label)}
          <div class="mention-group" role="group" aria-label={group.label}>
            <p class="mention-label" aria-hidden="true">{group.label}</p>
            {#each group.items as item (mentionName(item.mention))}
              {@const index = mentionList.indexOf(item)}
              <button
                type="button"
                class="command"
                class:on={index === mentionOn}
                id={`chat-mention-${index}`}
                role="option"
                aria-selected={index === mentionOn}
                tabindex="-1"
                onpointerdown={(event) => event.preventDefault()}
                onclick={() => void chooseMention(item.mention)}
              >
                {#if item.state !== undefined}
                  {@const status = runStatus(item.state)}
                  <span class="mention-icon {tone(status.status)}"><Icon name={statusIcon(status.status)} /></span>
                  <span class="command-name">{mentionName(item.mention)}</span>
                  <b class="mention-verdict {tone(status.status)}">{status.word}</b>
                {:else}
                  <span class="mention-icon quiet"><Icon name={mentionIcon(item.mention)} /></span>
                  <span class="command-name">{mentionName(item.mention)}</span>
                {/if}
                {#if item.detail}<span class="command-description">{item.detail}</span>{/if}
              </button>
            {/each}
          </div>
        {/each}
      </div>
    {/if}
    <div class="box" class:off class:pointer-edit={c.composerPointer}>
      {#if drafting && (drafting.attached.length > 0 || (drafting.linking && current.target?.engine === "acp"))}
        <div class="attached">
          {#if drafting.attached.length > 0}
            <ul class="chips" aria-label="Attachments">
              {#each drafting.attached as item, at (at)}
                <li class="chip">
                  {#if item.attachment.kind === "image"}
                    <img src="data:{item.attachment.mimeType};base64,{item.attachment.data}" alt="" />
                  {:else if item.attachment.kind === "mention"}
                    <Icon name={mentionIcon(item.attachment.mention)} />
                  {:else}
                    <Icon name={item.attachment.kind === "link" ? "link" : "file"} />
                  {/if}
                  <span class="chip-name">{item.name}</span>
                  <button class="button icon-button quiet chip-remove" title="Remove {item.name}" aria-label="Remove {item.name}" onclick={() => drafting.detach(at)}><Icon name="remove" /></button>
                </li>
              {/each}
            </ul>
          {/if}
          {#if drafting.linking && current.target?.engine === "acp"}
            <div class="link-field">
              <!-- svelte-ignore a11y_autofocus -->
              <input class="bare-field" aria-label="Link to attach" placeholder="https://…" autofocus bind:value={drafting.linkTyped} onkeydown={linkKey} />
              <button class="button small" disabled={drafting.linkTyped.trim() === ""} onclick={addLink}>Attach link</button>
            </div>
          {/if}
        </div>
      {/if}
      {#if drafting?.problem}<p class="failed attach-problem" role="status">{drafting.problem}</p>{/if}
      <textarea
        class="bare-field"
        rows="2"
        aria-label="Message"
        disabled={off}
        placeholder="Ask the agent to work on this branch…"
        bind:this={c.panes.composer}
        value={typed}
        onpointerdown={() => (c.composerPointer = true)}
        onfocus={() => c.prespawn()}
        onblur={() => (c.composerPointer = false)}
        oninput={(event) => write(event.currentTarget.value, event.currentTarget.selectionStart)}
        onkeydown={composerKey}
        onkeyup={(event) => { if (["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) moved(event.currentTarget.value, event.currentTarget.selectionStart); }}
        onclick={(event) => moved(event.currentTarget.value, event.currentTarget.selectionStart)}
        aria-controls={commandList.length > 0 ? "chat-commands" : mentionList.length > 0 ? "chat-mentions" : undefined}
        aria-activedescendant={commandList.length > 0 ? `chat-command-${commandOn}` : mentionList.length > 0 ? `chat-mention-${mentionOn}` : undefined}
        onpaste={pasted}
      ></textarea>
      <div class="row">
        <ModelPicker session={current} />
        {#if current.target?.engine === "acp"}
          {@const reads = c.accepts.get(current.target.agent)}
          {#if reads && pickable(reads) !== null}
            {@const label = attachLabel(reads.images, reads.files)}
            <button class="button icon-button quiet" title={label} aria-label={label} disabled={off} onclick={() => picker?.click()}><Icon name="attach" /></button>
            <input
              class="picker"
              type="file"
              multiple
              tabindex="-1"
              aria-label={label}
              accept={pickable(reads)}
              bind:this={picker}
              onchange={(event) => {
                const files = [...(event.currentTarget.files ?? [])];
                event.currentTarget.value = "";
                void attachFiles(files);
              }}
            />
          {/if}
          <button class="button icon-button quiet" title="Attach a link" aria-label="Attach a link" aria-expanded={drafting?.linking ?? false} disabled={off} onclick={() => { if (drafting) drafting.linking = !drafting.linking; }}><Icon name="link" /></button>
        {/if}
        <span class="spacer"></span>
        {#if agent.usage && current.target?.engine === "acp"}
          <UsageGauge session={current.id} usage={agent.usage} />
        {/if}
        {#if stopping}
          <span class="stopping" role="status"><span class="tone-running"><Icon name="running" /></span>Stopping…</span>
        {:else if running}
          <button class="button icon-button" disabled={current.unavailable !== null} title="Stop (Esc)" aria-label="Stop (Esc)" aria-keyshortcuts="Escape" onclick={() => void c.stop()}><Icon name="stop" /></button>
        {:else}
          {#if !canSendTarget}<span class="need-model" id="chat-need-model">{current.legacyMigrationNotice ? "Switch target to send" : "Choose a model to send"}</span>{/if}
          <button class="button icon-button primary" title="Send (Enter)" aria-label="Send (Enter)" aria-describedby={canSendTarget ? undefined : "chat-need-model"} aria-keyshortcuts="Enter" disabled={!canSendTarget || typed.trim() === "" || off || submitting} onclick={() => void c.send()}><Icon name="send" /></button>
        {/if}
      </div>
    </div>
  </div>
{/snippet}

<!-- The chat floating over the graph's bottom: the reply card, then the composer (D-CUR-10). -->
{#snippet floatingChat(current: ChatSession)}
  <div class="float" role="group" aria-label="Chat" {@attach banding}>
    {#if reply}
      {@const card = reply}
      <section class="reply" aria-label="Reply">
        <button class="reply-head" aria-expanded={!card.folded} onclick={() => c.replies.set(current.id, { at: card.at, folded: !card.folded })}>
          <Icon name={card.folded ? "fold" : "unfold"} />
          <span class="said">{card.turn.user}</span>
          {#if card.turn.state.kind === "running"}<span class="tone-running" aria-label="Running"><Icon name="running" /></span>{/if}
        </button>
        {#if !card.folded}
          <div class="reply-body" {@attach followReply}>{@render turnBody(card.turn, { id: current.id, plans, side: false })}</div>
        {/if}
      </section>
    {/if}
    {@render composer(current)}
  </div>
{/snippet}

<!-- The scan state of the Current shown, in the stage's status line. -->
{#snippet scan()}
  {#if session}<ScanState branch={session.branchKey} />{/if}
{/snippet}

<div class="mode" {@attach following} {@attach looking}>
  <PaneGroup direction="horizontal" autoSaveId="chat-layout" class="columns">
    {#if app.paneShown}
      <Split id="chat-pane" order={1} defaultSize={20} minSize={PANE_MIN}>
        <section class="pane shell-container" aria-label="Chats" bind:this={c.panes.pane}>
          <div class="top">
            {#if c.searching || c.query !== ""}
              <label class="search">
                <Icon name="find" />
                <!-- svelte-ignore a11y_autofocus -->
                <input
                  type="search"
                  value={c.query}
                  bind:this={c.panes.search}
                  aria-label="Search chats"
                  placeholder="Search: text, is:pinned, is:archived"
                  autofocus
                  oninput={(event) => c.search(event.currentTarget.value)}
                  onblur={(event) => { if (event.currentTarget.value === "") c.searching = false; }}
                  onkeydown={(event) => {
                    if (event.key === "Escape" && !composing(event)) {
                      event.preventDefault();
                      void closeSearch();
                    }
                  }}
                />
              </label>
            {:else}
              <button class="row-button pill-row new" onclick={() => app.newChat()}><span class="lead"><Icon name="new-chat" /></span>New chat</button>
              <button class="row-button tool" aria-label="Search chats" title="Search chats" bind:this={c.panes.searchTool} onclick={() => (c.searching = true)}><Icon name="find" /></button>
            {/if}
          </div>
          <div class="sessions">
            {#if c.listProblem && c.query.trim()}<p class="empty refused" role="status">{c.listProblem}</p>
            {:else if c.listed && c.query.trim() && folders.length === 0}<p class="empty">No chat matches.</p>{/if}
            {#if folders.length > 0}<p class="group">Projects</p>{/if}
            {#each folders as { project, members, agents, branch } (project)}
              {@const open = c.query.trim() !== "" || !c.folded.has(project)}
              <div class="project-row">
                <button class="row-button pill-row project" aria-expanded={open} onclick={() => (c.folded.has(project) ? c.folded.delete(project) : c.folded.add(project))}>
                  <span class="lead"><Icon name={open ? "folder-open" : "folder-closed"} /></span><span class="name">{project}</span>
                </button>
                <button class="row-button new-here" aria-label="New chat in {project}" title="New chat in {project}" onclick={() => void c.newChat(branch, true, project)}><Icon name="new-chat" /></button>
              </div>
              {#if open}
                <ul aria-label="Sessions of {project}">
                  {#each members as item (item.id)}
                    {@const state = sessionState(item)}
                    <li class="session-row">
                      <button class="row-button pill-row session" class:selected={c.selected === item.id} class:pill-chosen={c.selected === item.id} aria-current={c.selected === item.id ? "true" : undefined} onclick={() => void c.open(item.id)}>
                        <span class="title">{item.title || "New chat"}</span>
                        {#if item.branch}<span class="branch">{item.branch}</span>{/if}
                        <span class="spacer"></span>
                        {#if item.shelf === "pinned"}<span class="pinned"><Icon name="pin" label="Pinned" /></span>{/if}
                        <span class="age" class:state class:running={state === "running"} class:waiting={state === "waiting"} class:failed={state === "failed"} class:finished={state === "finished"}>{state ?? ages.get(item.id)}</span>
                      </button>
                      <SessionMenu session={item} place="row" />
                    </li>
                  {/each}
                  {#each agents as { worktree, branch, listing, visible }, worktreeIndex (worktree)}
                    {@const autoDiscover = worktreeIndex < AUTO_DISCOVER_WORKTREES || session?.worktree === worktree}
                    {#each visible as item (item.id)}
                      <li>
                        <button class="row-button pill-row session" disabled={c.openingAgentSessions.has(item.id)} onclick={() => void c.openAgentSession(worktree, item)}>
                          <span class="title">{item.title}</span>
                          <span class="branch">{item.agentName}{#if agents.length > 1 && branch} · {branch}{/if}</span>
                          <span class="spacer"></span>
                          {#if c.openingAgentSessions.has(item.id)}<span class="age" role="status">Opening…</span>
                          {:else if item.updatedAt}<span class="age">{age(item.updatedAt, app.now)}</span>{/if}
                        </button>
                      </li>
                    {/each}
                    {#if !c.query.trim()}
                      <li {@attach () => untrack(() => { if (autoDiscover) void c.listAgentSessions(worktree); })}>
                        {#if listing === "loading"}
                          <p class="empty" role="status">Finding agent chats…</p>
                        {:else if listing && "sessions" in listing}
                          {#each listing.trustRequired as requirement (requirement.agentId)}
                            <button class="row-button pill-row agent-discover" onclick={() => c.discoverWith(worktree, requirement)}>Find {requirement.agentName} chats{#if agents.length > 1 && branch} · {branch}{/if}</button>
                          {/each}
                        {:else if listing}
                          <p class="empty" role="status">{listing.error}</p>
                        {/if}
                        {#if listing && listing !== "loading"}
                          <button class="row-button pill-row agent-discover" disabled={c.refreshingAgentSessions.has(worktree)} onclick={() => void c.listAgentSessions(worktree, true)}>{c.refreshingAgentSessions.has(worktree) ? "Refreshing agent chats…" : "Refresh agent chats"}{#if agents.length > 1 && branch} · {branch}{/if}</button>
                        {:else if !autoDiscover && listing === undefined}
                          <button class="row-button pill-row agent-discover" onclick={() => void c.listAgentSessions(worktree, true)}>Find agent chats{#if agents.length > 1 && branch} · {branch}{/if}</button>
                        {/if}
                      </li>
                    {/if}
                  {/each}
                </ul>
              {/if}
            {/each}
            {#if !c.query.trim()}
              <!-- Any folder becomes a project, before its first Run (J-PROJECT-OPEN). -->
              <button class="row-button pill-row open-folder" onclick={() => c.openFolder()}><span class="lead"><Icon name="folder" /></span>Open folder…</button>
            {/if}
          </div>
        </section>
      </Split>
      <PaneResizer class="resizer" />
    {/if}
    <Split id="chat-main" class="shell-container" order={2} defaultSize={app.paneShown ? 80 : 100} minSize={mainMin}>
      <Stage label="Chat's main area" notice={mainNotice} bind:noticeOpen={c.noticeOpen} bind:element={c.panes.main} status={live ? scan : undefined}>
        {#snippet tabs()}
          {#if session}
            <div class="views" role="tablist" aria-label="Session view">
              <button type="button" role="tab" aria-selected={!graph} onclick={() => void c.setView("conversation")}>Conversation</button>
              <button type="button" role="tab" aria-selected={graph} onclick={() => void c.setView("graph")}>Graph</button>
            </div>
          {/if}
        {/snippet}
        {#snippet tools()}
          {#if session && !graph}
            {#if c.find}
              {@const find = c.find}
              <label class="find">
                <Icon name="find" />
                <!-- svelte-ignore a11y_autofocus -->
                <input
                  class="bare-field"
                  aria-label="Find in the conversation"
                  value={find.text}
                  autofocus
                  oninput={(event) => (c.find = { text: event.currentTarget.value, at: 0 })}
                  onblur={(event) => { if (event.currentTarget.value === "") c.find = null; }}
                  onkeydown={findKey}
                />
                {#if find.text.trim() !== ""}<span class="count" role="status">{c.found === 0 ? "No match" : `${shownPlace + 1} of ${c.found}`}</span>{/if}
              </label>
            {:else}
              <button class="tool" aria-label="Find (Ctrl+F)" title="Find" aria-keyshortcuts="Control+F" onclick={() => (c.find = { text: "", at: 0 })}><Icon name="find" /></button>
            {/if}
            {@const sideShown = c.side.main === session.id}
            <!-- A side chat beside the conversation, also while a turn runs (J-CHAT-SIDE, D-CHAT-36). -->
            <button class="tool" aria-label="Side chat" title={sideOff ?? "Side chat"} aria-expanded={sideShown} disabled={sideOff !== null && !sideShown} onclick={() => (sideShown ? c.side.close() : void c.openSide())}><Icon name="chat" /></button>
          {/if}
          {#if session && live}
            <!-- The Current's own tools, after the graph's Fit and a separator (D-CUR-3). -->
            <span class="tool-sep"></span>
            <button class="tool" aria-label="Refresh (Ctrl+R)" title="Reload graph declarations" aria-keyshortcuts="Control+R F5" onclick={() => void current.open(session.branchKey, true)}>Refresh</button>
            {#if current.scanning}
              <button class="tool" onclick={() => void current.cancel(session.branchKey)}>Cancel check</button>
            {:else}
              <button class="tool" disabled={!current.of(session.branchKey) || current.loading} onclick={() => void current.scan(session.branchKey)}>Check all</button>
            {/if}
          {/if}
          {#if session}
            {@const label = running ? "Stop the running turn to move the chat" : "Move to another checkout"}
            <span class="tool-sep"></span>
            <SessionMenu session={session} place="stage" />
            <button class="tool" aria-label="Move to another checkout" title={label} aria-expanded={c.moving !== null} disabled={running} onclick={() => void c.openMove()}><Icon name="move" /></button>
          {/if}
        {/snippet}
        {#if !session}
          <div class="start" {@attach readingFirstRun}>
            {#if firstRun}
              <!-- The first-run checklist, while a step is still to do (J-CHAT-FIRST-RUN). -->
              <section class="plan first-run" aria-labelledby="first-run-title">
                <p class="plan-label" id="first-run-title">Get started</p>
                <ol>
                  {#each firstRun as step, at (step.name)}
                    <li class:done={step.done}>
                      <span class="step-icon"><Icon name={step.done ? "green" : "queued"} label={step.done ? "Done" : "To do"} /></span>
                      <span class="step-text"><span class="step-name">{at + 1}. {step.name}</span><span class="step-detail">{step.detail}</span></span>
                      {#if !step.done}<button class="button small" disabled={!step.ready} onclick={step.act}>{step.action}</button>{/if}
                    </li>
                  {/each}
                </ol>
              </section>
            {:else}
              <p class="empty">{c.listed && !c.query.trim() && c.sessions.length === 0 ? "Start a session with New chat." : "Choose a session in the Pane, or start one with New chat."}</p>
            {/if}
          </div>
        {:else if graph}
          {#if session.unavailable !== null}
            <div class="graph-off">
              <p class="empty" role="status">{session.unavailable}</p>
              {@render floatingChat(session)}
            </div>
          {:else if c.graph}
            {@const shownSession = session}
            <!-- A moved session shows its new branch's Current. -->
            {#key `${session.id} ${keyOf(session.branchKey)}`}
              <CurrentView branch={session.branchKey} worktree={session.worktree} workspace={c.graph} bottom={c.band}>
                {#snippet floating()}{@render floatingChat(shownSession)}{/snippet}
              </CurrentView>
            {/key}
          {/if}
        {:else}
          {@const shownSession = session}
          {#snippet changesPanel()}
            <ChangesPanel session={shownSession} oncomment={commentInComposer} />
          {/snippet}
          {#snippet sidePanel()}
            <SideChatPanel message={userMessage} body={sideTurn} />
          {/snippet}
          <!-- The Changes panel docks over the conversation's right as the Detail docks over a
               graph, from the stage header down; the conversation and composer keep the rest. -->
          <div class="conversation-stage">
            <GraphStage detail={c.changes.shown?.session === session.id ? changesPanel : c.side.main === session.id ? sidePanel : undefined}>
          <div class="chat">
            {#key session.id}
              <div class="reading">
                <div class="convo" role="log" aria-label="Conversation" {@attach follow} {@attach marking} onscroll={(event) => remember(event.currentTarget)}>
                  <div class="column">
                    {#if session.mcp && (session.mcp.skipped.length > 0 || !session.mcp.runReferencesAvailable)}
                      <!-- The MCP servers this session started with, where they differ from Settings: quiet lines, as notices (J-CHAT-MCP, D-CHAT-30). -->
                      <div class="mcp-notice" role="group" aria-label="MCP servers">
                        {#if !session.mcp.runReferencesAvailable}
                          <p class="notice-block" role="status">No Run references in this session: the Artifactize MCP server was off when it started.</p>
                        {/if}
                        {#if session.mcp.skipped.length > 0}
                          <p class="notice-block" role="status">Started without {session.mcp.skipped.map(skippedText).join(", ")}.</p>
                        {/if}
                        <button class="button small quiet" onclick={() => app.openSettings("mcp")}>MCP settings</button>
                      </div>
                    {/if}
                    {#each turns as turn, at (at)}
                      {@render userMessage(turn)}
                      <div class="turn">{@render turnBody(turn, { id: session.id, plans, side: false })}{@render changedLine(turn, at)}</div>
                    {/each}
                  </div>
                </div>
                {#if away}
                  <button class="button scroll-end" onclick={(event) => {
                    const log = event.currentTarget.previousElementSibling;
                    if (log instanceof HTMLElement) scrollToEnd(log, session.id);
                  }}><Icon name="unfold" />Scroll to end</button>
                {/if}
              </div>
            {/key}
            {@render composer(session)}
          </div>
            </GraphStage>
          </div>
        {/if}
      </Stage>
    </Split>
  </PaneGroup>
</div>

<!-- Move chat: another checkout for the shown session (J-CHAT-MOVE). -->
<Dialog.Root open={c.moving !== null} onOpenChange={(open) => { if (!open) c.moving = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog move-chat">
      <Dialog.Title class="dialog-title">Move chat</Dialog.Title>
      {#if c.moving}
        {@const moving = c.moving}
        {@const own = session?.worktree ?? null}
        <form class="dialog-layout" onsubmit={(event) => { event.preventDefault(); void c.move(); }}>
          <div class="dialog-body">
            <label class="field">
              <span class="field-name">Checkout</span>
              <select value={moving.worktree} disabled={!moving.branches?.length} onchange={(event) => (c.moving = { ...moving, worktree: event.currentTarget.value, error: null })}>
                {#each moving.branches ?? [] as branch (branch.workspace)}
                  <option value={branch.workspace}>{branch.name ? `${branch.project} / ${branch.name}` : branch.project}</option>
                {/each}
              </select>
            </label>
            {#if moving.error}<p class="refused" role="alert">{moving.error}</p>{/if}
            <p class="starting quiet">The conversation stays; from its next turn the agent works in the chosen checkout, and Graph shows its Current.</p>
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={moving.busy || moving.worktree === own || moving.branches === null}>Move</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- Open folder: any folder becomes a project of Chat's, before its first Run (J-PROJECT-OPEN). -->
<Dialog.Root open={c.openingFolder !== null} onOpenChange={(open) => { if (!open && !c.openingFolder?.busy) c.openingFolder = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog open-folder">
      <Dialog.Title class="dialog-title">Open folder</Dialog.Title>
      {#if c.openingFolder}
        {@const opening = c.openingFolder}
        <form class="dialog-layout" onsubmit={(event) => { event.preventDefault(); void c.openProject(); }}>
          <div class="dialog-body">
            <label class="field">
              <span class="field-name">Folder</span>
              <!-- svelte-ignore a11y_autofocus -->
              <input
                class="field-input text"
                aria-label="Folder"
                placeholder="The folder's full path"
                spellcheck="false"
                autocomplete="off"
                autofocus
                value={opening.typed}
                oninput={(event) => (c.openingFolder = { ...opening, typed: event.currentTarget.value, error: null })}
              />
            </label>
            {#if opening.error}<p class="refused" role="alert">{opening.error}</p>{/if}
            <p class="starting quiet">It stays among Chat's projects, so a chat can work in it before its first Run; a folder in a Git checkout opens that checkout and its branches.</p>
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={opening.busy} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={opening.busy || opening.typed.trim() === ""}>Open</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- Rename chat: the name a session is shown by (J-CHAT-SESSIONS). -->
<Dialog.Root open={c.renaming !== null} onOpenChange={(open) => { if (!open && !c.renaming?.busy) c.renaming = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog rename-chat">
      <Dialog.Title class="dialog-title">Rename chat</Dialog.Title>
      {#if c.renaming}
        {@const renaming = c.renaming}
        <form class="dialog-layout" onsubmit={(event) => { event.preventDefault(); void c.rename(); }}>
          <div class="dialog-body">
            <label class="field">
              <span class="field-name">Name</span>
              <!-- svelte-ignore a11y_autofocus -->
              <input
                class="field-input text"
                aria-label="Name"
                placeholder="The chat's own title"
                autofocus
                value={renaming.typed}
                oninput={(event) => (c.renaming = { ...renaming, typed: event.currentTarget.value, error: null })}
                onfocus={(event) => event.currentTarget.select()}
              />
            </label>
            {#if renaming.error}<p class="refused" role="alert">{renaming.error}</p>{/if}
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={renaming.busy} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={renaming.busy}>Rename</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- Remove chat: a decision that cannot be undone, said once (J-CHAT-SESSIONS). -->
<Dialog.Root open={c.removing !== null} onOpenChange={(open) => { if (!open && !c.removing?.busy) c.removing = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog remove-chat">
      <Dialog.Title class="dialog-title">Remove chat</Dialog.Title>
      {#if c.removing}
        {@const removing = c.removing}
        <form class="dialog-layout" onsubmit={(event) => { event.preventDefault(); void c.remove(); }}>
          <div class="dialog-body">
            <p class="removed-name">{removing.title || "New chat"}</p>
            <p class="starting quiet">Its conversation is removed from Artifactize for good; the agent keeps its own record, which ACP cannot delete.</p>
            {#if removing.error}<p class="refused" role="alert">{removing.error}</p>{/if}
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={removing.busy} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={removing.busy}>Remove</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- Commit with evidence: the agent commits, or opens a pull request, citing the branch's
     latest Run; Git stays the agent's, under its own permission cards (J-CHAT-COMMIT, D-CHAT-34). -->
<Dialog.Root open={c.committing !== null} onOpenChange={(open) => { if (!open) c.committing = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog commit-chat">
      <Dialog.Title class="dialog-title">Commit with evidence</Dialog.Title>
      {#if c.committing}
        {@const offer = c.committing.offer}
        {@const anyway = offer.warning === null ? "" : " anyway"}
        <form class="dialog-layout" onsubmit={(event) => { event.preventDefault(); void c.commit("commit"); }}>
          <div class="dialog-body">
            {#if offer.run}
              {@const run = offer.run}
              {@const status = runStatus(run.state)}
              <dl class="trust-facts evidence" aria-label="Evidence">
                <dt>Run</dt>
                <dd><span class={tone(status.status)}><Icon name={statusIcon(status.status)} /></span> <span class="mono">{run.id}</span> <span class={tone(status.status)}>{status.word}</span></dd>
                <dt>Reused</dt>
                <dd class="count">{run.reused} of {run.evals} evals</dd>
                {#if run.signedOff.length > 0}
                  <dt>Signed off</dt>
                  <dd>{#each run.signedOff as signoff (signoff.eval)}<span class="evidence-item"><span class="mono">{signoff.eval}</span>{signoff.reviewer === null ? "" : ` by ${signoff.reviewer}`} <span class={tone(signoff.verdict === "green" ? "GREEN" : "RED")}>{signoff.verdict === "green" ? "GREEN" : "RED"}</span></span>{/each}</dd>
                {/if}
                {#if run.waiting.length > 0}
                  <dt>Waiting</dt>
                  <dd>{#each run.waiting as waiting (waiting)}<span class="evidence-item mono">{waiting}</span>{/each}</dd>
                {/if}
              </dl>
            {/if}
            {#if offer.warning}<p class="commit-warning" role="alert">{offer.warning}</p>{/if}
            <p class="starting quiet">The agent runs Git with its own tools and permission cards, and writes this evidence into its message.</p>
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            {#if offer.pullRequest !== null}
              <button class="button" type="button" disabled={submitting || running || stopping} onclick={() => void c.commit("pullRequest")}>Open pull request{anyway}</button>
            {/if}
            <button class="button primary" type="submit" disabled={submitting || running || stopping} aria-keyshortcuts="Enter">Commit{anyway}</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- New chat: the branch the session works on. -->
<Dialog.Root bind:open={c.creating}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog new-chat">
      <Dialog.Title class="dialog-title">New chat</Dialog.Title>
      <form class="dialog-layout" onsubmit={create}>
        <div class="dialog-body">
          <label class="field">
            <span class="field-name">Branch</span>
            <select bind:value={c.worktree} disabled={!branches.length} onchange={() => c.worktree && void c.readStarting(c.worktree, branches.find((branch) => branch.workspace === c.worktree)?.key ?? null)}>
              {#if c.worktree === null}<option value={null} disabled>Choose a branch</option>{/if}
              {#each branches as branch (branch.workspace)}
                <option value={branch.workspace}>{branch.name ? `${branch.project} / ${branch.name}` : branch.project}</option>
              {/each}
            </select>
          </label>
          <div class="field">
            <span class="field-name" id="new-chat-model">Agent or model</span>
            <p class="starting" class:quiet={!starting} role="status" aria-labelledby="new-chat-model">
              {#if c.branchError}
                {c.branchError}
              {:else if c.branches === null}
                Reading branches…
              {:else if branches.length === 0}
                No checked-out branch.
              {:else if c.worktree === null}
                Choose a branch.
              {:else if starting}
                {targetSummary(starting, c.agents.map((item) => item.entry))}
              {:else if reading}
                Looking for an agent or model…
              {:else}
                No target is available. The session starts without one; set up an agent or an API provider in Settings to send.
              {/if}
            </p>
          </div>
        </div>
        <div class="dialog-actions">
          <Dialog.Close class="button" aria-keyshortcuts="Escape">Cancel</Dialog.Close>
          <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={!c.worktree || c.creatingSession}>Create</button>
        </div>
      </form>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- Trust workspace: explicit consent before spawning an ACP agent in a worktree (D-OVL-8). -->
<Dialog.Root open={c.trustPrompt !== null} onOpenChange={(open) => { if (!open && !c.trustPrompt?.busy) c.trustPrompt = null; }}>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog trust-workspace">
      <Dialog.Title class="dialog-title">Trust workspace</Dialog.Title>
      {#if c.trustPrompt}
        {@const prompt = c.trustPrompt}
        {@const req = prompt.requirement}
        <form
          class="dialog-layout"
          onsubmit={(event) => {
            event.preventDefault();
            void c.confirmTrust();
          }}
        >
          <div class="dialog-body">
            <p class="starting quiet">{req.reason}</p>
            <dl class="trust-facts">
              <dt>Agent</dt>
              <dd>{req.agentName} (<span class="mono">{req.agentId}</span>)</dd>
              <dt>Scope</dt>
              <dd class="mono">{req.scopeLabel}</dd>
              <dt>Executable</dt>
              <dd class="mono">{req.fingerprint.resolvedExecutable}</dd>
              <dt>SHA-256</dt>
              <dd class="mono">{req.fingerprint.executableSha256}</dd>
            </dl>
            <p class="starting quiet">{req.disclosure}</p>
            {#if prompt.error}<p class="refused" role="alert">{prompt.error}</p>{/if}
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={prompt.busy} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={prompt.busy}>
              {prompt.busy ? "Trusting…" : "Trust and continue"}
            </button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  .mode {
    height: 100%;
    min-height: 0;
    min-width: 0;
  }
  .mono {
    font-family: var(--mono);
  }
  /* The sidebar (D-CHAT-1): the top row (New chat and Search), then each project a folder row
   * over its sessions, every row --row-pane high and chosen across the Pane's width. The
   * new-chat icon and the folders stand on one x, the sessions' titles on the next. The Pane
   * is a floating pane of glass (D-SYS-2), each row a pill inset from its sides (D-SYS-13). */
  .pane {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .top {
    flex: none;
    display: flex;
    align-items: center;
    height: var(--row-pane);
    box-sizing: border-box;
  }
  /* The projects' quiet group label, straight under the top row (D-SYS-5). */
  .group {
    margin: 0;
    padding: 6px var(--pad) 4px;
    font-size: var(--text-label);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--ink-2);
  }
  /* A project's row: the folder row, and New chat in its last 36px cell while the pointer or
   * the keyboard is on the row. */
  .project-row {
    position: relative;
  }
  /* Two classes, so the Pane row's own width and padding below never widen it over the row. */
  .row-button.new-here {
    position: absolute;
    top: 0;
    right: 0;
    width: var(--row-pane);
    padding: 0;
    justify-content: center;
    opacity: 0;
  }
  .project-row:hover .new-here,
  .project-row:focus-within .new-here {
    opacity: 1;
  }
  /* The cell lies on its project's pill, which the pointer lights; it steps its ink alone. */
  .row-button.new-here:hover {
    background: none;
    color: var(--ink);
  }
  .project-row:hover .project {
    --pill: var(--surface-group);
  }
  .refused {
    margin: 0;
    color: var(--red);
    font-size: var(--text-small);
  }
  /* A row of the Pane: chosen by a click anywhere on it, lit whole by the pointer, the
   * keyboard's ring inside it. */
  .row-button {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: var(--row-pane);
    min-width: 0;
    margin: 0;
    padding: 0 var(--pad);
    box-sizing: border-box;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--ink-2);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .agent-discover {
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .row-button:not(.selected):hover {
    --pill: var(--surface-group);
  }
  .row-button:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
  .lead {
    display: inline-flex;
    flex: none;
    color: var(--ink-2);
  }
  .top .new {
    flex: 1;
    color: var(--ink);
  }
  /* Search: the find icon alone in the row's last 36px cell. */
  .top .tool {
    flex: none;
    justify-content: center;
    width: var(--row-pane);
    padding: 0;
  }
  /* A stage tool (D-MAIN-1): the pointer steps its ink alone. */
  .top .tool:hover {
    background: none;
    color: var(--ink);
  }
  .search {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    height: var(--control);
    margin: 0 8px 0 4px;
    padding: 0 7px;
    box-sizing: border-box;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink-2);
  }
  .search:focus-within {
    outline: 1px solid var(--current-mark);
    outline-offset: -2px;
  }
  .search input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: 0;
    outline: none;
    background: none;
    color: var(--ink);
    font: inherit;
  }
  .search input::placeholder { color: var(--ink-2); }
  .sessions {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding-bottom: 4px;
  }
  .sessions ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .project {
    color: var(--label);
  }
  .project .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* A session: its title on the second x, its branch quieter after it, its age or state at the
   * right. The branch gives way first, down to its first ten characters; then the title. */
  .session {
    padding-left: calc(var(--pad) + var(--icon) + 8px);
  }
  .session .title {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .session.selected .title {
    color: var(--ink);
  }
  .session .branch {
    flex: 0 1000 auto;
    min-width: 10ch;
    max-width: 50%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--ink-2);
    font: var(--text-label) var(--mono);
  }
  .session .spacer {
    flex: 1;
    min-width: 0;
  }
  .age {
    flex: none;
    color: var(--ink-2);
    font-size: var(--text-small);
    font-variant-numeric: tabular-nums;
  }
  .age.running { color: var(--running); }
  .age.failed { color: var(--red); }
  .age.finished { color: var(--ink); }
  /* A session's row (D-CHAT-19): lit whole under the pointer, its actions' more icon in the
   * age's place while the pointer or the keyboard is on it or its menu is open; a pinned
   * session's pin before its age. */
  .session-row {
    position: relative;
  }
  .session-row:hover .session:not(.selected) {
    --pill: var(--surface-group);
  }
  .session-row:hover .age,
  .session-row:focus-within .age,
  .session-row:has(:global(.more.open)) .age {
    visibility: hidden;
  }
  .pinned {
    display: inline-flex;
    flex: none;
    color: var(--ink-2);
  }
  /* The view tabs (D-CHAT-10): two words, the shown one bright over the current mark. */
  .views {
    display: flex;
    gap: 16px;
    height: 100%;
  }
  .views button {
    height: 100%;
    margin: 0;
    padding: 0;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--ink-off);
    font: inherit;
    font-weight: 400;
    cursor: pointer;
  }
  .views button:hover {
    color: var(--ink);
  }
  .views button[aria-selected="true"] {
    color: var(--ink-bright);
    box-shadow: inset 0 -2px 0 var(--current-mark);
  }
  .views button:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
  .views button[aria-selected="true"]:focus-visible {
    outline: none;
    box-shadow: inset 0 -2px 0 var(--current-mark), inset 0 0 0 2px var(--focus);
  }
  /* Find in the conversation: the find tool's field in its place (D-CHAT-11). */
  .find {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 240px;
    max-width: 100%;
    height: var(--control);
    padding: 0 7px;
    box-sizing: border-box;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink-2);
  }
  /* Being typed in, the whole field carries the 1px editing mark inside its edge, the keyboard's
     ring outside it (D-SYS-13); the field takes the stage header's face, as its figure does. */
  .find:focus-within {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
    box-shadow: inset 0 0 0 1px var(--current-mark);
  }
  .find input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: 0;
    outline: none;
    background: none;
    color: var(--ink);
    font: inherit;
  }
  .find .count {
    flex: none;
    color: var(--ink-2);
    font-variant-numeric: tabular-nums;
  }
  .empty {
    margin: 0;
    padding: 6px var(--pad);
    color: var(--ink-2);
  }
  /* A search the library refuses says why in the list's place, in red (D-CHAT-1). */
  .empty.refused {
    color: var(--red);
    font-size: var(--text-small);
  }
  /* The Changes panel docks from the stage header's bottom: the conversation has no strip of
     graph tools above it (D-CHAT-31). */
  .conversation-stage {
    --graph-top: 0px;
    height: 100%;
    min-height: 0;
  }
  /* The conversation on the working surface, a column of the reading measure (D-CHAT-2),
     centred in what the Changes panel leaves of the area. */
  .chat {
    display: grid;
    grid-template-rows: minmax(0, 1fr) auto;
    height: 100%;
    min-height: 0;
    box-sizing: border-box;
    padding-right: var(--detail-cover, 0px);
    background: var(--surface-app);
  }
  .reading { position: relative; display: grid; grid-template-rows: minmax(0, 1fr); min-height: 0; }
  .convo { min-height: 0; overflow: auto; overflow-anchor: none; }
  .scroll-end {
    position: absolute;
    justify-self: center;
    bottom: 8px;
    font-size: var(--text-small);
    gap: 4px;
    background: var(--surface-raised);
    border-color: var(--line-panel);
    box-shadow: 0 2px 8px var(--scrim);
  }
  .column {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: var(--measure);
    min-height: 100%;
    box-sizing: border-box;
    justify-content: end;
    margin: 0 auto;
    padding: 16px var(--pad) 12px;
  }
  .message {
    align-self: flex-end;
    max-width: 80%;
    padding: 6px 10px;
    border-radius: var(--radius-chip);
    background: var(--surface-group);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  /* What a person attached, under their words: images small, files and links as quiet lines. */
  .sent {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 6px 0 0;
    padding: 0;
    list-style: none;
    white-space: normal;
  }
  .sent li {
    display: flex;
    align-items: center;
    gap: 6px;
    font-family: var(--mono);
    color: var(--ink-2);
  }
  .sent img {
    display: block;
    max-width: 100%;
    max-height: 160px;
    border-radius: var(--radius-control);
  }
  .content-block { margin: 2px 0; }
  /* The composer's attachments, above the text: one chip each, removable. */
  .attached {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 6px 6px 0;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .chip {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    min-width: 0;
    height: var(--control);
    padding: 0 2px 0 8px;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-chip);
    font-family: var(--mono);
    color: var(--ink-2);
  }
  .chip img {
    height: calc(var(--control) - 8px);
    border-radius: 3px;
  }
  .chip-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .link-field {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .link-field input {
    flex: 1;
    min-width: 0;
  }
  .attach-problem { margin: 6px 8px 0; }
  .picker { display: none; }
  .turn {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .failed { color: var(--red); }
  /* What an ended turn changed: one quiet line as a tool's (D-CHAT-4), opening the Changes
     panel (D-CHAT-31). */
  .changed {
    display: flex;
    align-items: center;
    gap: 8px;
    align-self: flex-start;
    min-height: var(--row-dense);
    margin: 0;
    padding: 0 4px 0 0;
    border: 0;
    background: none;
    color: var(--ink-2);
    font: inherit;
    font-size: var(--text-small);
    cursor: pointer;
  }
  .changed:hover, .changed[aria-expanded="true"] { background: var(--surface-group); }
  .changed:focus-visible { outline: 2px solid var(--focus); outline-offset: -2px; }
  .changed .icon { display: inline-flex; color: var(--ink-3); }
  .changed .counts { font-variant-numeric: tabular-nums; }
  .end {
    margin: 2px 0;
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .end.failed {
    color: var(--red);
    white-space: pre-wrap;
  }
  /* A Run reference (D-CHAT-5). */
  .run {
    display: grid;
    grid-template-columns: var(--icon) max-content max-content minmax(0, 1fr) max-content;
    align-items: center;
    gap: 8px;
    min-height: 32px;
    padding: 0 10px;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-control);
    background: var(--surface-panel);
    font-size: var(--text-small);
  }
  .run.asks { grid-template-columns: var(--icon) max-content max-content minmax(0, 1fr) max-content max-content; }
  .run b { font-weight: inherit; }
  .run > span:first-child {
    display: inline-flex;
  }
  .what {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--ink-2);
  }
  /* The composer: one field, the model at its bottom left and Send at its bottom right
     (D-CHAT-6). */
  .composer {
    width: 100%;
    max-width: var(--measure);
    margin: 0 auto 12px;
    padding: 0 var(--pad);
    box-sizing: border-box;
  }
  .box {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-chip);
    background: var(--surface-input);
  }
  /* A session that cannot send reads as off; why stands above its composer. */
  .box.off {
    opacity: 0.6;
  }
  .unavailable {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 6px;
    color: var(--ink-2);
    font-size: var(--text-small);
    overflow-wrap: anywhere;
  }
  .box:has(textarea:focus) {
    outline: 1px solid var(--current-mark);
    outline-offset: -2px;
  }
  .box:not(.pointer-edit):has(textarea:focus-visible) {
    box-shadow: 0 0 0 2px var(--surface-app), 0 0 0 4px var(--focus);
  }
  textarea {
    min-height: 36px;
    max-height: 12em;
    padding: 0;
    border: 0;
    outline: none;
    resize: none;
    field-sizing: content;
    background: none;
    color: var(--ink);
    font: inherit;
  }
  textarea::placeholder {
    color: var(--ink-2);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .spacer {
    flex: 1;
  }
  /* The commands the agent offers, listed above the field while a command's name is typed. */
  .commands {
    display: flex;
    flex-direction: column;
    max-height: 40vh;
    margin: 0 0 6px;
    padding: 4px;
    overflow: auto;
    overscroll-behavior: contain;
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    background: var(--glass-sheen), var(--surface-raised);
    -webkit-backdrop-filter: blur(var(--glass-blur));
    backdrop-filter: blur(var(--glass-blur));
    box-shadow: inset 0 1px 0 var(--glass-highlight);
  }
  .command {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-height: var(--row);
    padding: 0 8px;
    border: 0;
    border-radius: var(--radius-control);
    background: none;
    color: var(--ink-2);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .command.on, .command:hover { background: var(--surface-group); color: var(--ink); }
  .command-name { color: var(--ink); font-family: var(--mono); white-space: nowrap; }
  .command-hint { color: var(--ink-2); font-size: var(--text-small); white-space: nowrap; }
  .command-description { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--text-small); }
  .command-line { margin: 0 0 6px; padding: 0 8px; font-size: var(--text-small); overflow-wrap: anywhere; }
  /* The `@` list's groups, labelled as the target menu's are (D-CHAT-18). */
  .mention-group { display: flex; flex-direction: column; }
  .mention-label { margin: 0; padding: 8px 8px 4px; color: var(--ink-2); font-size: var(--text-label); font-weight: 600; letter-spacing: 0.06em; text-transform: uppercase; }
  .mention-group:first-child .mention-label { padding-top: 4px; }
  .mention-icon { display: inline-flex; align-self: center; }
  .mention-icon.quiet { color: var(--ink-3); }
  /* A Run's verdict word, in its colour as its reference has it (D-CHAT-5). */
  .mention-verdict { font-size: var(--text-small); font-weight: inherit; white-space: nowrap; }
  .rejected, .stopping { display: flex; align-items: center; gap: 8px; font-size: var(--text-small); }
  .rejected { margin: 0 0 6px; }
  .rejected .failed { flex: 1; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .stopping { color: var(--ink-2); min-height: var(--control); }
  .need-model { min-width: 0; color: var(--ink-2); font-size: var(--text-small); }
  .stopping .tone-running { display: inline-flex; }
  .icon-button {
    display: inline-grid;
    place-items: center;
    width: var(--control);
    padding: 0;
  }
  /* The chat over the graph (D-CUR-10): the reply card and the composer at the canvas's bottom,
   * centred in the canvas left of the Detail, the conversation column's width; a dark face
   * inside a thin edge, no shadow. */
  .float {
    position: absolute;
    z-index: 15;
    left: 0;
    right: var(--detail-cover, 0px);
    bottom: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-width: var(--measure);
    margin: 0 auto;
    padding: 0 var(--pad);
    box-sizing: border-box;
  }
  .float .composer {
    max-width: none;
    margin: 0;
    padding: 0;
  }
  .reply {
    border: 1px solid var(--line-group);
    border-radius: var(--radius-chip);
    background: var(--surface-input);
  }
  /* Floating over the graph, the reply card and the composer blur what lies under them, so
   * they read on any content, and keep a field's dark face, without a shadow (D-SYS-2). */
  .float .reply,
  .float .box {
    -webkit-backdrop-filter: blur(var(--glass-blur));
    backdrop-filter: blur(var(--glass-blur));
  }
  .reply-head {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: var(--row-head);
    margin: 0;
    padding: 0 8px;
    box-sizing: border-box;
    border: 0;
    border-radius: var(--radius-chip);
    background: none;
    color: var(--ink-2);
    font: inherit;
    font-size: var(--text-small);
    text-align: left;
    cursor: pointer;
  }
  .reply-head:focus-visible {
    outline: none;
    box-shadow: inset 0 0 0 2px var(--focus);
  }
  .reply-head .said {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .reply-head .tone-running {
    display: inline-flex;
  }
  .reply-body {
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-height: 120px;
    overflow: auto;
    padding: 0 12px 8px 28px;
    color: var(--ink);
  }
  /* A session that cannot be worked on in Graph: one quiet line in the graph's place. */
  .graph-off {
    position: relative;
    height: 100%;
    background: var(--surface-app);
  }
  .graph-off .empty {
    padding-top: 8px;
  }
  :global(.dialog.new-chat),
  :global(.dialog.open-folder),
  :global(.dialog.move-chat),
  :global(.dialog.rename-chat),
  :global(.dialog.remove-chat),
  :global(.dialog.commit-chat) {
    width: min(420px, 92vw);
  }
  /* Remove chat names the session it removes, as it is shown in the Pane. */
  .removed-name {
    margin: 0 0 4px;
    overflow-wrap: anywhere;
  }
  .field {
    display: grid;
    gap: 4px;
  }
  .field-name {
    font-size: var(--text-small);
    color: var(--label);
  }
  .starting {
    margin: 0;
    min-height: var(--control);
    display: flex;
    align-items: center;
    font: var(--text-small) var(--mono);
  }
  .starting.quiet {
    color: var(--ink-2);
    font-family: inherit;
  }
  select {
    height: var(--control);
    padding: 0 6px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink);
    font: var(--text-small) var(--mono);
  }
  .age.waiting { color: var(--yellow); }
  .thought {
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .thought > summary {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
    list-style: none;
    min-height: var(--row-dense);
  }
  .thought > summary::-webkit-details-marker { display: none; }
  .thought-body {
    margin: 4px 0 0 18px;
    padding: 6px 8px;
    border-left: 2px solid var(--line-group);
    color: var(--ink-2);
  }
  .plan {
    padding: 6px 10px;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-control);
    background: var(--surface-panel);
    font-size: var(--text-small);
  }
  .plan-label {
    margin: 0 0 4px;
    font-size: var(--text-label);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--ink-2);
  }
  .plan ol {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .plan li { display: flex; align-items: center; gap: 6px; }
  .plan li.done { color: var(--ink-2); }
  .step-icon { display: inline-flex; flex: none; color: var(--ink-3); }
  /* The first-run checklist where the main area says how to start (D-CHAT-24): the plan's
   * look, each step's name over its quiet line, its one action at its right until it is done. */
  .first-run { max-width: var(--measure); margin: 6px var(--pad); padding: 8px 10px; }
  .first-run ol { gap: 8px; }
  .first-run li .button { margin-left: auto; flex: none; }
  .step-text { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .step-name { color: var(--ink); }
  .first-run li.done .step-name { color: var(--ink-2); }
  .step-detail { color: var(--ink-2); font-size: var(--text-small); }
  /* An empty session's starters (D-CHAT-25): a row of quiet cards above the composer, each its
   * icon, name and line, the whole card its button. */
  .starters { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 8px; margin: 0 0 8px; }
  .starters:empty { display: none; }
  .starter {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    background: var(--surface-panel);
    color: var(--ink);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  /* As a button: hover steps its edge up to a field's line; unavailable, its words step down. */
  .starter:hover:not(:disabled) { border-color: var(--line-input); }
  .starter:disabled { cursor: default; }
  .starter:disabled .step-name { color: var(--ink-3); }
  .starter .step-icon { padding-top: 1px; }
  /* Open folder closes the Pane's projects, a row as theirs, its folder in their icon column (D-CHAT-23). */
  .open-folder { color: var(--ink-2); }
  .notice-block { margin: 0; color: var(--ink-2); font-size: var(--text-small); }
  /* The session's MCP notice: its quiet lines, then MCP settings, as quiet as they are. */
  .mcp-notice { display: flex; flex-direction: column; align-items: flex-start; gap: 2px; }
  .legacy-banner {
    padding: 6px 10px;
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    background: var(--surface-panel);
    color: var(--ink);
    font-size: var(--text-small);
  }
  :global(.dialog.trust-workspace) { width: min(480px, 92vw); }
  .trust-facts {
    display: grid;
    grid-template-columns: 92px minmax(0, 1fr);
    gap: 4px 10px;
    margin: 8px 0;
    font-size: var(--text-small);
  }
  .trust-facts dt { color: var(--ink-2); }
  .trust-facts dd { margin: 0; overflow-wrap: anywhere; }
  /* Commit with evidence (D-CHAT-34): the Run's facts as Trust workspace lists its own, each
   * sign-off on a line of its own; the warning in --ink, above the quiet line. */
  .evidence-item { display: block; }
  .evidence .count { font-variant-numeric: tabular-nums; }
  .commit-warning { margin: 0 0 8px; color: var(--ink); font-size: var(--text-small); }
</style>
