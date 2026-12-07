// Chat against a mocked command boundary: the sessions grouped by project, a sent message and
// the turn the library streams (text, tool lines, a Run reference that opens the Run in Verify),
// Stop while a turn runs, and the model menu opening upward with the providers' models.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { tick } from "svelte";
import { commands, events } from "../ipc/client";
import type {
  ChatAgentAvailability,
  ChatAgentCatalogEntry,
  ChatAgentSessions,
  ChatBlock,
  ChatBranch,
  ChatCommitOffer,
  ChatMentions,
  ChatSendResult,
  ChatSession,
  ChatSessionView,
  ChatShelf,
  ChatTarget,
  ChatTurn,
  ChatView,
} from "../ipc/client";
import { renderHosted } from "../test-host";
import ChatMode from "./ChatMode.svelte";
import { ChatModeState } from "./chat-state.svelte";
import { branch, branchKey, browseView, runChip } from "../monitor/fixtures";

vi.mock("../monitor/layout", () => ({
  NODE: { width: 168, height: 44 },
  layout: async () => new Map(),
}));

beforeAll(() => {
  Element.prototype.scrollIntoView ??= () => {};
  window.matchMedia ??= ((query: string) => ({
    matches: false, media: query, onchange: null,
    addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
  globalThis.ResizeObserver ??= class {
    observe() {}
    disconnect() {}
    unobserve() {}
  } as unknown as typeof ResizeObserver;
});

afterEach(() => {
  extraAnswers = null;
  cleanup();
  clearMocks();
  vi.restoreAllMocks();
});

const DEFAULT_TARGET: ChatTarget = {
  engine: "direct",
  backend: { kind: "builtin", provider: "openai" },
  model: "gpt-5-codex",
  effort: null,
};

const session: ChatSession = {
  id: "chat-1",
  title: "Fix checkout rounding",
  name: null,
  shelf: "listed",
  worktree: "/work/app",
  project: "app",
  branch: "fix/rounding",
  branchKey: branchKey("fix/rounding"),
  view: "conversation",
  unavailable: null,
  target: DEFAULT_TARGET,
  createdAt: "2026-11-21T00:00:00Z",
  updatedAt: "2026-11-21T00:00:00Z",
  activity: "idle",
  legacyMigrationNotice: false,
  outcome: null,
  unseen: false,
};

const AGY_ENTRY: ChatAgentCatalogEntry = {
  id: "antigravity",
  name: "Antigravity",
  tier: "preset",
  command: "agy",
  args: ["acp"],
  env: {},
  secretEnvKeys: [],
  mcpStdio: true,
  canDisableProjectConfig: true,
  nativeSandboxNote: "Runs natively in the worktree.",
  loginAction: "artifactize login antigravity",
  installHint: "Install agy.",
  registry: null,
};

function chatViewOf(s: ChatSession, running: boolean, turns: ChatTurn[], handoffFrom: string | null = null): ChatView {
  return {
    session: s,
    activity: !running ? "idle" : s.activity === "waitingPermission" ? "waitingPermission" : "running",
    turns,
    liveConfigOptions: [],
    agent: { commands: [], usage: null },
    handoffFrom,
  };
}

/** The library of one session: `turns` is what it holds, `running` whether a turn runs. */
/** Answers a test adds before the backend's own; undefined falls through to them. */
let extraAnswers: ((cmd: string, args: Record<string, unknown>) => unknown) | null = null;

function backendWith(answer: (cmd: string, args: Record<string, unknown>) => unknown) {
  extraAnswers = answer;
  return backend();
}

function backend() {
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  const state = {
    turns: [] as ChatTurn[],
    running: false,
    session,
    other: null as ChatSession | null,
    send: null as ((text: string) => Promise<ChatSendResult | void>) | null,
    stop: null as (() => Promise<boolean>) | null,
    antigravitySignedIn: false,
    handoffFrom: null as string | null,
  };
  mockIPC(
    (cmd, args) => {
      calls.push({ cmd, args: args as Record<string, unknown> });
      const extra = extraAnswers?.(cmd, args as Record<string, unknown>);
      if (extra !== undefined) return extra;
      switch (cmd) {
        case "chat_list":
          return (args as { query: string | null }).query === "no such chat"
            ? []
            : [state.session, ...(state.other ? [state.other] : [])];
        case "chat_open":
          if (state.other && (args as { id: string }).id === state.other.id) {
            return chatViewOf(state.other, false, []);
          }
          return chatViewOf(state.session, state.running, state.turns, state.handoffFrom);
        case "chat_mark_seen":
          state.session = { ...state.session, unseen: false };
          return null;
        case "chat_set_target": {
          const chosen = (args as { selection: ChatTarget }).selection;
          if (chosen.engine === "direct") {
            state.session = {
              ...state.session,
              legacyMigrationNotice: false,
              target: { ...chosen, effort: chosen.effort ?? "high" },
            };
          } else {
            state.session = {
              ...state.session,
              legacyMigrationNotice: chosen.engine === "legacyClaudeAgent",
              target: chosen,
            };
          }
          return state.session;
        }
        case "chat_set_view":
          state.session = { ...state.session, view: (args as { view: ChatSessionView }).view };
          return state.session;
        case "current_open":
          return {
            branch: session.branchKey,
            scannedAt: null,
            declarations: 1,
            revision: 1,
            scan: { state: "scanned" },
            checking: null,
            artifacts: 0,
          };
        case "graph":
          return {
            source: (args as { source: unknown }).source,
            shape: 1,
            update: { kind: "shape", nodes: [], edges: [] },
          };
        case "chat_send":
          if (state.send) {
            return state.send((args as { text: string }).text).then((res) => res ?? ({ kind: "accepted" } satisfies ChatSendResult));
          }
          state.running = true;
          state.turns = [
            ...state.turns,
            { attachments: [], user: (args as { text: string }).text, blocks: [], state: { kind: "running" } },
          ];
          return { kind: "accepted" } satisfies ChatSendResult;
        case "chat_permission_respond":
        case "chat_question_respond":
          return true;
        case "chat_trust_grant":
          return {
            agentId: (args as { agent: string }).agent,
            scope: { kind: "directory", canonicalPath: (args as { worktree: string }).worktree },
            scopeLabel: (args as { worktree: string }).worktree,
            fingerprint: { resolvedExecutable: "/usr/bin/agy", executableSha256: "abc123", argsHash: "def456" },
            trustedAt: "2026-11-21T00:00:00Z",
          };
        case "chat_stop":
          if (state.stop) return state.stop();
          state.running = false;
          state.turns = state.turns.map((turn) => ({ ...turn, state: { kind: "stopped" } }));
          return true;
        case "browse":
          return browseView(2, {
            run: {
              kind: "read",
              id: "run-9",
              origin: null,
              headline: null,
              node: "r:run-9",
              mark: { status: "RED", glyph: "✗" },
              needs: [],
              branch: branchKey("fix/rounding"),
              chatBranch: branchKey("fix/rounding"),
            },
          });
        case "chat_agents_list":
          return [AGY_ENTRY];
        case "chat_agent_probe": {
          if (!state.antigravitySignedIn) {
            return {
              kind: "notSetUp",
              executable: "/usr/bin/agy",
              version: "1.5.14",
              reason: "Not signed in.",
              loginAction: "artifactize login antigravity",
              authMethods: [],
            } satisfies ChatAgentAvailability;
          }
          return {
            kind: "ready",
            executable: "/usr/bin/agy",
            version: "1.5.14",
            models: [{ slug: "gemini-demo", displayName: "Gemini Demo", efforts: [], defaultEffort: null }],
            configOptions: [
              {
                id: "model",
                name: "Model",
                description: null,
                category: "model",
                kind: "select",
                currentValue: "gemini-demo",
                choices: [{ value: "gemini-demo", name: "Gemini Demo", description: null, bypassWarning: false, group: null }],
              },
              {
                id: "thinking",
                name: "Thinking",
                description: null,
                category: "thought_level",
                kind: "select",
                currentValue: "low",
                choices: [
                  { value: "low", name: "low", description: null, bypassWarning: false, group: null },
                  { value: "high", name: "high", description: null, bypassWarning: false, group: null },
                ],
              },
              {
                id: "mode",
                name: "Mode",
                description: null,
                category: "mode",
                kind: "select",
                currentValue: "default",
                choices: [
                  { value: "default", name: "default", description: null, bypassWarning: false, group: null },
                  { value: "yolo", name: "yolo", description: null, bypassWarning: true, group: null },
                ],
              },
            ],
            accepts: { images: true, files: true },
          } satisfies ChatAgentAvailability;
        }
        case "providers_list":
          return {
            builtin: ["openai", "gemini", "anthropic"],
            aliasTargets: ["openai", "anthropic", "gemini"],
            keys: [
              { provider: "gemini", variable: "GEMINI_API_KEY", source: "absent", saved: false },
              { provider: "anthropic", variable: "ANTHROPIC_API_KEY", source: "saved", saved: true },
            ],
            custom: [],
          };
        case "models_list": {
          const { provider } = args as { provider: string };
          if (provider === "gemini") return { kind: "notSetUp", reason: "No key is set." };
          if (provider === "anthropic") return { kind: "failed", error: "Model listing timed out." };
          return {
            kind: "models",
            models: [
              { slug: "gpt-5-codex", displayName: "GPT-5 Codex", efforts: ["high", "low", "xhigh"], defaultEffort: "high" },
              { slug: "gpt-5-mini", displayName: "GPT-5 Mini", efforts: ["high", "low"], defaultEffort: "high" },
              { slug: "quiet-id", displayName: "Quiet", efforts: [], defaultEffort: null },
            ],
          };
        }
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
  return { calls, state };
}

/** Render Chat with the live branch `app / fix/rounding` working in the session's worktree. */
function show() {
  const hosted = renderHosted(ChatMode);
  const main = { ...branch("fix/rounding", [runChip("run-9", "GREEN")]), workspace: "/work/app" };
  hosted.app.browse.view = browseView(1, { branches: [main] });
  // Chat is on screen: it follows the library's changes.
  hosted.app.mode = "chat";
  return hosted;
}

it("reads the first reply written after Send’s snapshot but before the window is listening", async () => {
  let listening!: (stop: () => void) => void;
  const register = vi.spyOn(events.sessionChanged, "listen").mockReturnValueOnce(new Promise((resolve) => { listening = resolve; }));
  const { calls, state } = backend();
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");
  await fireEvent.input(composer, { target: { value: "Keep working." } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_open")).toHaveLength(2));
  await screen.findByRole("button", { name: "Stop (Esc)" });
  expect(register).toHaveBeenCalledOnce();

  // The agent is held after its first chunk. There is no later update to make the view catch up.
  state.turns = [{ attachments: [], user: "Keep working.", blocks: [{ kind: "text", text: "First reply before listening." }], state: { kind: "running" } }];
  listening(() => {});
  await within(screen.getByRole("log", { name: "Conversation" })).findByText("First reply before listening.");
  expect(screen.getByRole("button", { name: "Stop (Esc)" })).toBeTruthy();
});

it("lists sessions by project, sends a message and shows the turn as the library streams it", async () => {
  const { calls, state } = backend();
  const { app } = show();
  // Grouped by project: an open folder row over its sessions, each with its branch after it.
  const project = await screen.findByRole("button", { name: "app" });
  expect(project.getAttribute("aria-expanded")).toBe("true");
  const row = await screen.findByRole("button", { name: /Fix checkout rounding/ });
  expect(within(row).getByText("fix/rounding")).toBeTruthy();
  await fireEvent.click(row);
  const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");
  await fireEvent.input(composer, { target: { value: "Fix it and verify." } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  await waitFor(() => expect(calls.find((call) => call.cmd === "chat_send")?.args).toMatchObject({ id: "chat-1", text: "Fix it and verify.", selection: null }));
  // The turn runs: Send is Stop.
  await screen.findByRole("button", { name: "Stop (Esc)" });
  expect(composer.value).toBe("");
  state.turns = [{
    attachments: [], user: "Fix it and verify.",
    blocks: [
      { kind: "text", text: "Looking at the total." },
      tool({ name: "edit", arguments: JSON.stringify({ path: "checkout/total.ts", old_text: "a", new_text: "b\nc" }), output: "ok", failed: false, toolKind: "edit", summary: "edit checkout/total.ts +2 −1" }),
      { kind: "task", task: { id: "task-1", tool: "artifactize__verify", status: "working", message: "Verifying", result: null, links: [{ uri: "artifactize:run/run-9", label: null }], runs: ["run-9"] } },
      { kind: "run", card: { id: "run-9", state: "red", failed: ["checkout/unit"], waiting: [] } },
      { kind: "task", task: { id: "task-2", tool: "other__work", status: "inputRequired", message: null, result: null, links: [], runs: [] } },
    ],
    state: { kind: "completed" },
  }];
  state.running = false;
  await emit("session-changed", { session: "chat-1" });
  const log = await screen.findByRole("log", { name: "Conversation" });
  await within(log).findByText("Looking at the total.");
  expect(within(log).getByText("Edited").parentElement?.textContent).toContain("checkout/total.ts +2 −1");
  const card = log.querySelector<HTMLElement>('[data-run="run-9"]')!;
  expect(card.textContent).toContain("RED");
  expect(card.textContent).toContain("checkout/unit");
  // A Task that refers to a Run shows as its Run reference; another Task is a quiet line.
  expect(within(log).queryByText("Verifying")).toBeNull();
  expect(within(log).getByText("other__work: waiting for input").tagName).toBe("P");
  // Open in Verify shows that Run in Verify.
  await fireEvent.click(within(card).getByRole("button", { name: /Open in Verify/ }));
  expect(app.mode).toBe("verify");
  await waitFor(() => expect(app.monitor.shown).toMatchObject({ kind: "run", run: "run-9" }));
});

it("stops a running turn, which ends marked as stopped", async () => {
  const { state } = backend();
  state.running = true;
  state.turns = [{ attachments: [], user: "Go", blocks: [tool({ name: "read", arguments: '{"path":"a.ts"}', output: null, failed: null, status: "running", toolKind: "read", summary: "read a.ts" })], state: { kind: "running" } }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  // A tool still running reads in the present tense.
  await screen.findByText("Reading");
  await fireEvent.click(screen.getByRole("button", { name: "Stop (Esc)" }));
  await screen.findByText("Stopped");
  expect(screen.getByRole("button", { name: "Send (Enter)" })).toBeTruthy();
});

it("filters the upward target menu and saves a model and effort immediately, even while streaming", async () => {
  const { calls, state } = backend();
  state.running = true;
  state.session = {
    ...session,
    target: { engine: "direct", backend: { kind: "builtin", provider: "openai" }, model: "gpt-5-codex", effort: "high" },
  };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const trigger = await screen.findByRole("button", { name: /gpt-5-codex.*high/ });
  await fireEvent.click(trigger);
  const menu = await screen.findByRole("menu", { name: "Targets" });
  const filter = within(menu).getByRole("searchbox", { name: "Filter targets" });
  expect(document.activeElement).toBe(filter);
  await within(menu).findByText("GPT-5 Mini");
  await within(menu).findByText("Model listing timed out.");
  // Agents and API providers not set up yet, named together on one line.
  await within(menu).findByText("Not set up: Antigravity, Gemini API");
  expect(within(menu).getAllByRole("group").map((group) => group.getAttribute("aria-label"))).toEqual(["OpenAI", "Anthropic"]);
  expect(within(menu).getByRole("menuitemradio", { name: "GPT-5 Codex · high" }).getAttribute("aria-checked")).toBe("true");
  await fireEvent.input(filter, { target: { value: "missing" } });
  expect(within(menu).getByText("No target matches.")).toBeTruthy();
  await fireEvent.input(filter, { target: { value: "quiet-id" } });
  expect(within(menu).getByRole("menuitemradio", { name: "Quiet" })).toBeTruthy();
  expect(within(menu).queryByRole("menuitemradio", { name: "GPT-5 Mini" })).toBeNull();
  await fireEvent.input(filter, { target: { value: "oPeNaI" } });
  await fireEvent.click(within(menu).getByRole("menuitemradio", { name: "GPT-5 Mini · low" }));
  await screen.findByRole("button", { name: /gpt-5-mini.*low/ });
  expect(screen.queryByRole("menu")).toBeNull();
  expect(calls.find((call) => call.cmd === "chat_set_target")?.args).toEqual({
    id: session.id,
    selection: { engine: "direct", backend: { kind: "builtin", provider: "openai" }, model: "gpt-5-mini", effort: "low" },
  });
  await fireEvent.click(trigger);
  const reopened = await screen.findByRole("menu");
  await fireEvent.keyDown(within(reopened).getByRole("searchbox"), { key: "Escape" });
  expect(screen.queryByRole("menu")).toBeNull();
  expect(document.activeElement).toBe(trigger);
  expect(calls.some(({ cmd }) => cmd === "chat_stop" || cmd === "chat_send")).toBe(false);
  await fireEvent.click(trigger);
  // A model's name sets it with the session's effort when it has it.
  await fireEvent.click(await screen.findByRole("menuitemradio", { name: "GPT-5 Codex" }));
  expect(calls.filter(({ cmd }) => cmd === "chat_set_target").at(-1)?.args).toEqual({
    id: session.id,
    selection: { engine: "direct", backend: { kind: "builtin", provider: "openai" }, model: "gpt-5-codex", effort: "low" },
  });
  await screen.findByRole("button", { name: /gpt-5-codex.*low/ });
  await fireEvent.click(trigger);
  await fireEvent.pointerDown(screen.getByRole("textbox", { name: "Message" }));
  expect(screen.queryByRole("menu")).toBeNull();
});

it("lists cached ACP models while the live agent and HTTP provider are unanswered", async () => {
  let live!: (availability: ChatAgentAvailability) => void;
  const blockAgent = new Promise<ChatAgentAvailability>((resolve) => { live = resolve; });
  const cache: ChatAgentAvailability = {
    kind: "ready", executable: "/usr/bin/agy", version: null,
    models: [], accepts: { images: false, files: false },
    configOptions: [{ id: "model", name: "Model", category: "model", kind: "select", description: null,
      currentValue: "saved", choices: [{ value: "saved", name: "Cached model", description: null, group: null, bypassWarning: false }] }],
  };
  const { state } = backendWith((cmd) => {
    if (cmd === "chat_agent_catalogues") return { antigravity: cache };
    if (cmd === "chat_agent_probe") return blockAgent;
    if (cmd === "providers_list") return new Promise(() => {});
  });
  state.session = { ...session, target: null };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  await fireEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
  const menu = screen.getByRole("menu", { name: "Targets" });
  await within(menu).findByRole("menuitemradio", { name: "Cached model" });
  live({ ...cache, configOptions: [{ ...cache.configOptions[0], choices: [{ ...cache.configOptions[0].choices[0], name: "Refreshed model" }] }] });
  await within(menu).findByRole("menuitemradio", { name: "Refreshed model" });
});

it("lists a signed-in agent as its own group: models, thought levels as efforts and its mode", async () => {
  const { calls, state } = backend();
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const trigger = await screen.findByRole("button", { name: /gpt-5-codex/ });
  await fireEvent.click(trigger);
  const menu = screen.getByRole("menu", { name: "Targets" });
  await within(menu).findByText("Not set up: Antigravity, Gemini API");
  expect(calls.some(({ cmd, args }) => cmd === "chat_agent_probe" && args.agent === "antigravity")).toBe(true);
  await fireEvent.keyDown(within(menu).getByRole("searchbox"), { key: "Escape" });
  state.antigravitySignedIn = true;

  await fireEvent.click(trigger);
  const reopened = screen.getByRole("menu", { name: "Targets" });
  const group = await within(reopened).findByRole("group", { name: "Antigravity" });
  // The agent comes first, before the API providers, and is not named as not set up.
  expect(within(reopened).getAllByRole("group")[0]).toBe(group);
  await within(reopened).findByText("Not set up: Gemini API");
  await within(group).findByRole("menuitemradio", { name: "Gemini Demo" });
  const yolo = within(group).getByRole("menuitemradio", { name: "Antigravity Mode · yolo" });
  expect(yolo.getAttribute("title")).toBe("This mode may approve the agent's actions without asking");
  await fireEvent.click(within(group).getByRole("menuitemradio", { name: "Gemini Demo · high" }));
  expect(calls.find(({ cmd }) => cmd === "chat_set_target")?.args).toEqual({
    id: session.id,
    selection: {
      engine: "acp",
      agent: "antigravity",
      config: [
        { id: "model", value: "gemini-demo", category: "model" },
        { id: "thinking", value: "high", category: "thought_level" },
      ],
    },
  });
});

it("offers the agent's commands and usage in the composer, and its grouped and on/off options in the menu", async () => {
  const acpSession: ChatSession = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  const options: ChatView["liveConfigOptions"] = [
    {
      id: "model", name: "Model", description: null, category: "model", kind: "select", currentValue: "gemini-demo",
      choices: [{ value: "gemini-demo", name: "Gemini Demo", description: null, bypassWarning: false, group: null }],
    },
    {
      id: "style", name: "Style", description: "How the agent writes", category: "other", kind: "select", currentValue: "terse",
      choices: [
        { value: "terse", name: "Terse", description: null, bypassWarning: true, group: "Short" },
        { value: "full", name: "Full", description: null, bypassWarning: true, group: "Long" },
      ],
    },
    {
      id: "fast", name: "Fast mode", description: null, category: "other", kind: "boolean", currentValue: "false",
      choices: [
        { value: "false", name: "Off", description: null, bypassWarning: true, group: null },
        { value: "true", name: "On", description: null, bypassWarning: true, group: null },
      ],
    },
  ];
  const { calls, state } = backendWith((cmd) =>
    cmd === "chat_open"
      ? {
          ...chatViewOf(acpSession, false, []),
          liveConfigOptions: options,
          agent: {
            commands: [
              { name: "compact", description: "Compact the conversation", hint: "[instructions]" },
              { name: "review", description: "Review the changes", hint: null },
            ],
            usage: { used: 84_000, size: 200_000, cost: { amount: 0.5, currency: "USD" } },
          },
        }
      : cmd === "chat_list"
        ? [acpSession]
        : undefined,
  );
  state.antigravitySignedIn = true;
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");

  // The gauge: the share of the context in use and what the session cost.
  const gauge = await screen.findByRole("meter", { name: "Context used" });
  expect(gauge.getAttribute("aria-valuenow")).toBe("42");
  expect(gauge.getAttribute("aria-valuetext")).toBe("84k of 200k tokens, $0.50");
  expect(gauge.textContent).toContain("42%");

  // Typing a command's start lists the matching commands; choosing one leaves room for its input.
  await fireEvent.input(composer, { target: { value: "/" } });
  const list = await screen.findByRole("listbox", { name: "Commands" });
  expect(within(list).getAllByRole("option").map((option) => option.textContent)).toEqual([
    expect.stringContaining("/compact"),
    expect.stringContaining("/review"),
  ]);
  await fireEvent.input(composer, { target: { value: "/co" } });
  await waitFor(() => expect(within(list).getAllByRole("option")).toHaveLength(1));
  await fireEvent.keyDown(composer, { key: "Enter" });
  expect(composer.value).toBe("/compact ");
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
  expect(screen.queryByRole("listbox", { name: "Commands" })).toBeNull();
  await screen.findByText("[instructions]");

  // The menu shows the agent's other options: a grouped one by its groups, an on/off one as a switch.
  await fireEvent.click(screen.getByRole("button", { name: /antigravity/i }));
  const menu = screen.getByRole("menu", { name: "Targets" });
  const agent = await within(menu).findByRole("group", { name: "Antigravity" });
  await within(agent).findByRole("group", { name: "Antigravity Style · Short" });
  within(agent).getByRole("group", { name: "Antigravity Style · Long" });
  within(agent).getByText("How the agent writes");
  const fast = within(agent).getByRole("menuitemcheckbox", { name: "Antigravity Fast mode" });
  expect(fast.getAttribute("aria-checked")).toBe("false");
  await fireEvent.click(fast);
  await waitFor(() =>
    expect(calls.find(({ cmd }) => cmd === "chat_set_target")?.args).toEqual({
      id: session.id,
      selection: {
        engine: "acp",
        agent: "antigravity",
        config: [
          { id: "model", value: "gemini-demo", category: "model" },
          { id: "style", value: "terse", category: "other" },
          { id: "fast", value: "true", category: "other" },
        ],
      },
    }),
  );
});

it("names files, Artifacts and Runs with @ from the library's list, as chips that go with the message (J-CHAT-MENTION)", async () => {
  const acpSession: ChatSession = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  const found: ChatMentions = {
    files: [{ path: "release/notes.md", folder: false }, { path: "release", folder: true }],
    artifacts: [{ name: "release", definition: ".artifactize/release.artf", line: 3 }],
    runs: [{ id: "run-7", state: "red", createdAt: 0, comment: "ship it" }],
  };
  const sent: ChatTurn = {
    user: "Look at @release/notes.md and @run-7 @release/notes.md ",
    attachments: [
      { kind: "mention", mention: { kind: "file", path: "release/notes.md", folder: false } },
    ],
    blocks: [{ kind: "text", text: "Mentions resolved" }],
    state: { kind: "completed" },
  };
  let turns: ChatTurn[] = [];
  let finishSend!: () => void;
  const { calls, state } = backendWith((cmd, args) => {
    switch (cmd) {
      case "chat_open":
        return chatViewOf(acpSession, false, turns);
      case "chat_list":
        return [acpSession];
      case "chat_mentions":
        // The library lists what matches the typed text; nothing matches `zz`.
        return (args as { query: string }).query === "zz" ? { files: [], artifacts: [], runs: [] } : found;
      case "chat_send":
        return new Promise<ChatSendResult>((resolve) => {
          finishSend = () => {
            turns = [sent];
            resolve({ kind: "accepted" });
          };
        });
      default:
        return undefined;
    }
  });
  state.antigravitySignedIn = true;
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");
  // The checkout's index is read ahead, before any `@`.
  await waitFor(() => expect(calls.some(({ cmd, args }) => cmd === "chat_mentions" && args.query === "")).toBe(true));

  // `@` lists the three groups; the keyboard moves along them and Enter names one.
  composer.value = "Look at @";
  await fireEvent.input(composer, { target: { value: "Look at @", selectionStart: 9 } });
  const list = await screen.findByRole("listbox", { name: "Mentions" });
  expect(within(list).getAllByRole("group").map((group) => group.getAttribute("aria-label"))).toEqual(["Files", "Artifacts", "Runs"]);
  const options = within(list).getAllByRole("option");
  expect(options.map((option) => option.textContent?.replace(/\s+/g, " ").trim())).toEqual([
    "release/notes.md",
    "release/",
    "release .artifactize/release.artf:3",
    "run-7 RED ship it",
  ]);
  expect(calls.find(({ cmd, args }) => cmd === "chat_mentions" && args.query === "")?.args.worktree).toBe(session.worktree);
  // While an input method composes, the list's keys are its own.
  await fireEvent.keyDown(composer, { key: "ArrowDown", isComposing: true });
  expect(options[0].getAttribute("aria-selected")).toBe("true");
  await fireEvent.keyDown(composer, { key: "Enter", isComposing: true });
  expect(composer.value).toBe("Look at @");
  await fireEvent.keyDown(composer, { key: "ArrowUp" });
  await waitFor(() => expect(options[3].getAttribute("aria-selected")).toBe("true"));
  await fireEvent.keyDown(composer, { key: "ArrowDown" });
  await waitFor(() => expect(options[0].getAttribute("aria-selected")).toBe("true"));
  await fireEvent.keyDown(composer, { key: "Enter" });
  await waitFor(() => expect(composer.value).toBe("Look at @release/notes.md "));
  expect(screen.queryByRole("listbox", { name: "Mentions" })).toBeNull();
  const chips = screen.getByRole("list", { name: "Attachments" });
  expect(within(chips).getByText("release/notes.md")).toBeTruthy();
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);

  // Text that names nothing lists nothing; Esc closes the list and Tab then stays the field's.
  await fireEvent.input(composer, { target: { value: "Look at @release/notes.md @zz", selectionStart: 29 } });
  await waitFor(() => expect(calls.some(({ cmd, args }) => cmd === "chat_mentions" && args.query === "zz")).toBe(true));
  await waitFor(() => expect(screen.queryByRole("listbox", { name: "Mentions" })).toBeNull());
  await fireEvent.input(composer, { target: { value: "Look at @release/notes.md and @", selectionStart: 31 } });
  await screen.findByRole("listbox", { name: "Mentions" });
  await fireEvent.keyDown(composer, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("listbox", { name: "Mentions" })).toBeNull());
  await fireEvent.input(composer, { target: { value: "Look at @release/notes.md and @r", selectionStart: 32 } });
  const reopened = await screen.findByRole("listbox", { name: "Mentions" });
  // A click names a Run; naming the same file again attaches it once.
  await fireEvent.click(within(reopened).getByRole("option", { name: /run-7/ }));
  await waitFor(() => expect(composer.value).toBe("Look at @release/notes.md and @run-7 "));
  expect(within(chips).getAllByRole("listitem").map((chip) => chip.textContent?.trim())).toEqual(["release/notes.md", "run-7"]);
  await fireEvent.input(composer, { target: { value: "Look at @release/notes.md and @run-7 @", selectionStart: 38 } });
  await fireEvent.click(within(await screen.findByRole("listbox", { name: "Mentions" })).getByRole("option", { name: "release/notes.md" }));
  await waitFor(() => expect(composer.value).toBe("Look at @release/notes.md and @run-7 @release/notes.md "));
  expect(within(chips).getAllByRole("listitem")).toHaveLength(2);

  // Removing a chip leaves the text; what is attached goes with the message as mentions.
  await fireEvent.click(within(chips).getByRole("button", { name: "Remove run-7" }));
  expect(within(chips).getAllByRole("listitem")).toHaveLength(1);
  await fireEvent.keyDown(composer, { key: "Enter" });
  await waitFor(() => expect(calls.find(({ cmd }) => cmd === "chat_send")?.args.attachments).toEqual([
    { kind: "mention", mention: { kind: "file", path: "release/notes.md", folder: false } },
  ]));

  // A mention appears before the library answers, just like the typed message.
  const log = screen.getByRole("log", { name: "Conversation" });
  const named = within(log).getByRole("list", { name: "Attachments" });
  expect(within(named).getAllByRole("listitem").map((item) => item.textContent?.trim())).toEqual(["release/notes.md"]);
  finishSend();
  await within(log).findByText("Mentions resolved");
  expect(within(log).getAllByText("release/notes.md")).toHaveLength(1);
});

/** A library with no session yet with a cached (or unset) default. Hold discovery until `answer`. */
function unlisted(models: { slug: string; displayName: string }[]) {
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  let answer: () => void = () => {};
  const answered = new Promise<void>((done) => (answer = done));
  const starting: ChatTarget | null = models[0]
    ? { engine: "direct", backend: { kind: "custom", name: "lab" }, model: models[0].slug, effort: "medium" }
    : null;
  let created: ChatSession | null = null;
  mockIPC(
    async (cmd, args) => {
      calls.push({ cmd, args: args as Record<string, unknown> });
      switch (cmd) {
        case "chat_list":
          return created ? [created] : [];
        case "chat_branches":
          return [{ key: session.branchKey, project: session.project, name: session.branch, workspace: session.worktree }];
        case "chat_default_target":
          await answered;
          return starting;
        case "chat_create": {
          const { worktree } = args as { worktree: string };
          created = { ...session, id: "chat-2", title: "New chat", worktree, target: starting };
          return created;
        }
        case "chat_open":
          return chatViewOf(created!, false, []);
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
  return { calls, answer };
}

it("creates with the daemon's saved target while model discovery is still pending", async () => {
  const { calls, answer } = unlisted([{ slug: "lab-large", displayName: "Lab large" }]);
  show();
  await fireEvent.click(await screen.findByRole("button", { name: "New chat" }));
  const dialog = await screen.findByRole("dialog", { name: "New chat" });
  await within(dialog).findByText("Looking for an agent or model…");
  const create = within(dialog).getByRole<HTMLButtonElement>("button", { name: "Create" });
  expect(create.disabled).toBe(false);
  await fireEvent.click(create);
  const composer = await screen.findByRole("textbox", { name: "Message" });
  await waitFor(() => expect(document.activeElement).toBe(composer));
  expect(calls.find((call) => call.cmd === "chat_create")?.args).toEqual({
    worktree: session.worktree, branch: session.branchKey, selection: null,
  });
  expect(screen.queryByRole("dialog", { name: "New chat" })).toBeNull();
  expect(screen.getByRole("button", { name: /lab-large · medium/ })).toBeTruthy();
  expect(screen.getByRole("log", { name: "Conversation" }).textContent?.trim()).toBe("");
  answer();
});

it("creates a usable empty Chat after every agent and provider answers with none ready", async () => {
  const { calls, answer } = unlisted([]);
  show();
  await fireEvent.click(await screen.findByRole("button", { name: "New chat" }));
  const dialog = await screen.findByRole("dialog", { name: "New chat" });
  answer();
  await waitFor(() =>
    expect(within(dialog).getByRole("status").textContent?.trim()).toBe(
      "No target is available. The session starts without one; set up an agent or an API provider in Settings to send.",
    ),
  );
  const create = within(dialog).getByRole("button", { name: "Create" });
  expect(create.hasAttribute("disabled")).toBe(false);
  await fireEvent.click(create);
  await screen.findByRole("button", { name: "Choose a model" });
  expect(calls.find((call) => call.cmd === "chat_create")?.args).toEqual({
    worktree: session.worktree,
    branch: session.branchKey,
    selection: null,
  });
  expect(screen.queryByRole("dialog", { name: "New chat" })).toBeNull();
  expect(screen.getByRole("log", { name: "Conversation" }).textContent?.trim()).toBe("");
  expect(screen.getByRole("tab", { name: "Graph" }).hasAttribute("disabled")).toBe(false);
});

it("keeps the typed draft and enables the first Send only after a target is picked", async () => {
  const { calls, state } = backend();
  state.session = { ...session, target: null };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  const send = screen.getByRole<HTMLButtonElement>("button", { name: "Send (Enter)" });
  await fireEvent.input(composer, { target: { value: "My first draft" } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  expect(send.disabled).toBe(true);
  expect(screen.getByText("Choose a model to send")).toBeTruthy();
  expect(composer.value).toBe("My first draft");
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
  await fireEvent.click(screen.getByRole("button", { name: "Choose a model" }));
  const model = await screen.findByRole("menuitemradio", { name: "GPT-5 Mini" });
  expect(screen.queryAllByRole("menuitemradio", { checked: true })).toHaveLength(0);
  await fireEvent.click(model);
  await waitFor(() => expect(send.disabled).toBe(false));
  expect(screen.queryByText("Choose a model to send")).toBeNull();
  state.send = async () => {
    expect(state.session.target).toMatchObject({ engine: "direct", model: "gpt-5-mini" });
    return { kind: "accepted" };
  };
  await fireEvent.click(send);
  await waitFor(() =>
    expect(calls.find(({ cmd }) => cmd === "chat_send")?.args).toEqual({
      id: session.id,
      text: "My first draft",
      attachments: [],
      selection: null,
    }),
  );
});

it("shows the library's no-model refusal if a Send slips past the displayed state", async () => {
  const { state } = backend();
  state.send = () => Promise.reject({ kind: "noModel", message: "Choose a model before sending." });
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await fireEvent.input(composer, { target: { value: "Keep this draft" } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  await screen.findByText("Choose a model before sending.");
  expect(composer.value).toBe("Keep this draft");
  expect(screen.getByRole("log", { name: "Conversation" }).textContent?.trim()).toBe("");
});

it("switches a session to its library-owned Graph with the same composer, and keeps it through mode switches", async () => {
  const { calls } = backend();
  const { app } = show();
  // The branch need not exist in Verify's current snapshot.
  app.browse.view = browseView(1);
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  await screen.findByRole("log", { name: "Conversation" });
  const composer = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await fireEvent.input(composer, { target: { value: "Trace the graph" } });
  await fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
  const graph = await screen.findByRole("region", { name: "Current" });
  await within(graph).findByText("This worktree defines no Artifacts.");
  expect(screen.queryByRole("log", { name: "Conversation" })).toBeNull();
  // The composer floats over the graph with the draft as it was typed.
  const floating = within(graph).getByRole("group", { name: "Chat" });
  expect(within(floating).getByRole<HTMLTextAreaElement>("textbox", { name: "Message" }).value).toBe("Trace the graph");
  expect(calls.find(({ cmd }) => cmd === "chat_set_view")?.args).toEqual({ id: session.id, view: "graph" });
  expect(calls.find(({ cmd }) => cmd === "current_open")?.args).toEqual({ branch: session.branchKey, refresh: false });
  expect(calls.some(({ cmd }) => cmd === "current_scan")).toBe(false);
  app.mode = "verify";
  await tick();
  app.mode = "chat";
  expect((await screen.findByRole("tab", { name: "Graph" })).getAttribute("aria-selected")).toBe("true");
  await fireEvent.click(screen.getByRole("tab", { name: "Conversation" }));
  await screen.findByRole("log", { name: "Conversation" });
  expect(calls.filter(({ cmd }) => cmd === "chat_set_view").map(({ args }) => args)).toEqual([
    { id: session.id, view: "graph" }, { id: session.id, view: "conversation" },
  ]);
});

it("opens a Run origin in Conversation even when the session was saved in Graph", async () => {
  const { calls, state } = backend();
  state.session = { ...session, view: "graph" };
  state.turns = [{
    attachments: [], user: "Verify it", state: { kind: "completed" },
    blocks: [{ kind: "run", card: { id: "run-9", state: "green", failed: [], waiting: [] } }],
  }];
  const { app } = show();
  const revealed = vi.spyOn(Element.prototype, "scrollIntoView");
  try {
    app.showChat(session.id, "run-9");
    const conversation = await screen.findByRole("log", { name: "Conversation" });
    const card = conversation.querySelector('[data-run="run-9"]');
    await waitFor(() => expect(revealed.mock.contexts).toContain(card));
    expect(calls.find(({ cmd }) => cmd === "chat_set_view")?.args).toEqual({ id: session.id, view: "conversation" });
    expect(calls.some(({ cmd }) => cmd === "current_scan")).toBe(false);
    expect(screen.getByRole("button", { name: "Scroll to end" })).toBeTruthy();
  } finally {
    revealed.mockRestore();
  }
});

it("says why a session whose branch cannot be worked on now sends nothing, its composer off", async () => {
  const calls: string[] = [];
  const gone: ChatSession = { ...session, view: "graph", unavailable: "The branch fix/rounding is no longer checked out." };
  mockIPC((cmd) => {
    calls.push(cmd);
    if (cmd === "chat_list") return [gone];
    if (cmd === "chat_open") return chatViewOf(gone, false, []);
    return null;
  }, { shouldMockEvents: true });
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  expect((await screen.findByRole("status")).textContent).toBe("The branch fix/rounding is no longer checked out.");
  const composer = screen.getByLabelText<HTMLTextAreaElement>("Message");
  expect(composer.disabled).toBe(true);
  expect(screen.getByRole("button", { name: "Send (Enter)" }).hasAttribute("disabled")).toBe(true);
  await fireEvent.keyDown(composer, { key: "Enter" });
  expect(calls).not.toContain("chat_send");
  expect(calls).not.toContain("current_scan");
  expect(screen.queryByRole("region", { name: "Current" })).toBeNull();
  expect(screen.queryByRole("button", { name: /^Refresh/ })).toBeNull();
});


it("delegates search to the library, clears it with Esc, and acknowledges an unseen outcome only when shown", async () => {
  const { calls, state } = backend();
  state.session = { ...session, outcome: "completed", unseen: true };
  state.other = { ...session, id: "chat-2", title: "Another chat", outcome: "running", activity: "running" };
  show();
  await screen.findByRole("button", { name: "Fix checkout rounding fix/rounding finished" });
  expect(screen.getByRole("button", { name: "Another chat fix/rounding running" })).toBeTruthy();
  expect(calls.some(({ cmd }) => cmd === "chat_mark_seen")).toBe(false);
  // Search turns the top row into the field, focused.
  await fireEvent.click(screen.getByRole("button", { name: "Search chats" }));
  const search = await screen.findByRole("searchbox", { name: "Search chats" });
  expect(document.activeElement).toBe(search);
  expect(screen.queryByRole("button", { name: "New chat" })).toBeNull();
  await fireEvent.input(search, { target: { value: "no such chat" } });
  await screen.findByText("No chat matches.");
  expect(calls.filter(({ cmd }) => cmd === "chat_list").at(-1)?.args).toEqual({ worktree: null, query: "no such chat" });
  // Esc lists every session again and gives the top row back.
  await fireEvent.keyDown(search, { key: "Escape" });
  const saved = await screen.findByRole("button", { name: "Fix checkout rounding fix/rounding finished" });
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Search chats" })));
  expect(screen.getByRole("button", { name: "New chat" })).toBeTruthy();
  expect(calls.filter(({ cmd }) => cmd === "chat_list").at(-1)?.args).toEqual({ worktree: null, query: null });
  await fireEvent.click(saved);
  await waitFor(() => expect(saved.textContent).not.toContain("finished"));
  expect(calls.find(({ cmd }) => cmd === "chat_mark_seen")?.args).toEqual({ id: session.id });
});

const tool = (overrides: Partial<Extract<ChatBlock, { kind: "tool" }>> = {}): ChatBlock => ({
  kind: "tool",
  callId: null,
  title: null,
  name: "read",
  arguments: '{"path":"one.ts"}',
  summary: "read one.ts",
  output: "ok",
  failed: false,
  toolKind: "read",
  status: "completed",
  exitCode: null,
  omittedLines: 0,
  outputTruncated: false,
  locations: [],
  content: [],
  ...overrides,
});

it("folds consecutive routine successes, leaves pending and failed tools and Runs visible, and opens kept details", async () => {
  const { state } = backend();
  state.running = true;
  state.turns = [{ attachments: [], user: "Go", state: { kind: "running" }, blocks: [
    tool(), tool({ summary: "read two.ts" }),
    tool({ name: "run_command", toolKind: "command", summary: "ran cargo test", exitCode: 0, output: "first\n…\nlast", omittedLines: 38, outputTruncated: true }),
    tool({ summary: "read now.ts", output: null, failed: null, status: "running" }),
    { kind: "run", card: { id: "run-9", state: "green", failed: [], waiting: [] } },
    tool({ name: "run_command", toolKind: "command", summary: "ran cargo fmt", exitCode: 1, output: "No such file", failed: true }),
  ] }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const log = within(await screen.findByRole("log"));
  const group = log.getByText("Read 2 files · ran 1 command");
  const row = (name: string) => log.getByText(name, { selector: "summary span" }).closest("summary")!;
  expect(group.closest("details")?.open).toBe(false);
  expect(row("now.ts").closest("details")?.parentElement?.closest("details")).toBeNull();
  expect(row("No such file").closest("details")?.parentElement?.closest("details")).toBeNull();
  expect(log.getByRole("button", { name: "Open in Verify" })).toBeTruthy();
  await fireEvent.click(group.closest("summary")!);
  expect(group.closest("details")?.open).toBe(true);
  await fireEvent.click(row("cargo test"));
  const disclosed = row("cargo test").closest("details")!;
  expect(disclosed.open).toBe(true);
  expect(disclosed.textContent).toContain("Asked with");
  expect(within(disclosed).getByText("0")).toBeTruthy();
  expect(disclosed.querySelector("pre")?.textContent).toBe("… 38 earlier lines\nfirst\n…\nlast");
  await fireEvent.click(row("cargo test"));
  expect(disclosed.open).toBe(false);
});

it("shows what an agent reported about a tool in its order: every diff, live output, its exit code, media and links", async () => {
  const { state } = backend();
  state.running = true;
  const diff = (path: string, newText: string) => ({ kind: "diff" as const, diff: { path, oldText: "old", newText, truncated: false } });
  state.turns = [{ attachments: [], user: "Go", state: { kind: "running" }, blocks: [
    tool({ name: "Edit two files", title: "Edit two files", toolKind: "edit", summary: "Edit two files", output: null, content: [
      { kind: "text", text: "Planning the edit", truncated: false },
      diff("a.rs", "first change"),
      diff("b.rs", "second change"),
      { kind: "image", mimeType: "image/png", data: "aW1n" },
      { kind: "image", mimeType: "image/svg+xml", data: null },
      { kind: "link", uri: "file:///notes.md", label: "notes" },
    ] }),
    tool({ name: "cargo test", title: "cargo test", toolKind: "command", summary: "cargo test", output: null, status: "running",
      content: [{ kind: "terminal", output: "running 3 tests\n", truncated: true }] }),
    tool({ name: "cargo fmt", title: "cargo fmt", toolKind: "command", summary: "cargo fmt", output: null, status: "failed", failed: true, exitCode: 2,
      content: [{ kind: "text", text: "\nformat failed\nmore", truncated: false }] }),
  ] }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const log = within(await screen.findByRole("log"));
  const row = (name: string) => log.getByText(name, { selector: "summary span" }).closest("summary")!;
  await fireEvent.click(row("Edit two files"));
  const edit = row("Edit two files").closest("details")!;
  const shown = [...edit.querySelectorAll(".details > pre, .diff, img, .label:not(.diff .label)")].map((node) =>
    node.matches(".diff") ? node.getAttribute("aria-label") : node.matches("img") ? node.getAttribute("alt") : node.textContent);
  expect(shown).toEqual(["Planning the edit", "Diff for a.rs", "Diff for b.rs", "Image (image/png)", "Image (image/svg+xml)", "notes · file:///notes.md"]);
  expect(edit.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,aW1n");
  await fireEvent.click(row("cargo test"));
  expect(row("cargo test").closest("details")!.querySelector("pre.terminal")?.textContent).toBe("… Earlier output left out\nrunning 3 tests\n");
  // A failed tool says why on its line, from what the agent reported, and its exit code in its details.
  expect(log.getByText("format failed")).toBeTruthy();
  await fireEvent.click(row("cargo fmt"));
  expect(within(row("cargo fmt").closest("details")!).getByText("2")).toBeTruthy();
});

function clipboard() {
  const writeText = vi.fn(async (_text: string) => {});
  const prior = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  return { writeText, restore: () => prior ? Object.defineProperty(navigator, "clipboard", prior) : Reflect.deleteProperty(navigator, "clipboard") };
}

it("renders only the supported Markdown, opens its link through IPC and copies code verbatim", async () => {
  const clip = clipboard();
  try {
    const { calls, state } = backend();
    const literal = "  ## User content [not a link](https://example.org)\n";
    state.turns = [{ attachments: [], user: literal, state: { kind: "completed" }, blocks: [{ kind: "text", text: [
      "A paragraph with `some_code` and [Reference](https://example.org/docs).", "", "- One", "- Two", "", "2. Ordered", "3. Items", "",
      "```ts", "  item()", "    other()", "```", "", "<img src=x onerror=alert(1)>", "", "# Literal heading", "", "[Unsafe](javascript:alert(1))",
    ].join("\n") }] }];
    show();
    await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
    const log = await screen.findByRole("log");
    const contents = within(log);
    expect(log.querySelector(".message")?.textContent).toBe(literal);
    expect(contents.getAllByRole("listitem")).toHaveLength(4);
    expect(log.querySelector("p code")?.textContent).toBe("some_code");
    expect(contents.getByText("<img src=x onerror=alert(1)>")).toBeTruthy();
    expect(log.querySelector("img")).toBeNull();
    expect(contents.getByText("# Literal heading")).toBeTruthy();
    expect(contents.getAllByRole("link")).toHaveLength(1);
    await fireEvent.click(contents.getByRole("link", { name: "Reference" }));
    expect(calls.find(({ cmd }) => cmd === "chat_open_link")?.args).toEqual({ url: "https://example.org/docs" });
    await fireEvent.click(contents.getByRole("button", { name: "Copy" }));
    expect(clip.writeText).toHaveBeenCalledWith("  item()\n    other()");
  } finally {
    clip.restore();
  }
});

it("echoes once before Send resolves and replaces the preview with the saved turn", async () => {
  const { state } = backend();
  let accept!: (result: ChatSendResult) => void;
  state.send = () => new Promise((resolve) => { accept = resolve; });
  state.turns = [];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByLabelText("Message");
  const log = screen.getByRole("log", { name: "Conversation" });
  await fireEvent.input(composer, { target: { value: "Echo this now." } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  expect(within(log).getAllByText("Echo this now.")).toHaveLength(1);
  state.turns = [{ user: "Echo this now.", attachments: [], blocks: [{ kind: "text", text: "Saved reply" }], state: { kind: "completed" } }];
  accept({ kind: "accepted" });
  await within(log).findByText("Saved reply");
  expect(within(log).getAllByText("Echo this now.")).toHaveLength(1);
});

it("asks the daemon to prepare an unsent ACP session on composer focus", async () => {
  const { calls, state } = backend();
  state.session = { ...session, target: { engine: "acp", agent: "antigravity" } };
  state.turns = [];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  await fireEvent.focus(await screen.findByLabelText("Message"));
  expect(calls.find(({ cmd }) => cmd === "chat_prespawn")?.args).toEqual({ id: session.id });
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
});

it("keeps a rejected send out of the log, copies it and restores only into an empty composer", async () => {
  const clip = clipboard();
  try {
    const { state, calls } = backend();
    let reject!: (error: unknown) => void;
    state.send = () => new Promise((_answer, fail) => { reject = fail; });
    state.session = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
    show();
    await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
    const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");
    const draft = "  Try again.\n";
    const attach = async (uri: string) => {
      await fireEvent.click(screen.getByRole("button", { name: "Attach a link" }));
      await fireEvent.input(screen.getByLabelText("Link to attach"), { target: { value: uri } });
      await fireEvent.click(screen.getByRole("button", { name: "Attach link" }));
    };
    const original = "https://example.com/original";
    const newer = "https://example.com/newer";
    await attach(original);
    await fireEvent.input(composer, { target: { value: draft } });
    await fireEvent.keyDown(composer, { key: "Enter" });
    expect(within(screen.getByRole("log")).getByText(/Try again/)).toBeTruthy();
    expect(within(screen.getByRole("log")).getByText(original)).toBeTruthy();
    await fireEvent.input(composer, { target: { value: "New draft" } });
    await attach(newer);
    await fireEvent.keyDown(composer, { key: "Enter" });
    expect(calls.filter(({ cmd }) => cmd === "chat_send").map(({ args }) => args.text)).toEqual([draft]);
    reject({ kind: "action", message: "Turn could not start." });
    await screen.findByText("Turn could not start.");
    expect(screen.getByRole("log").textContent).not.toContain("Try again.");
    const restore = screen.getByRole<HTMLButtonElement>("button", { name: "Restore" });
    expect(restore.disabled).toBe(true);
    expect(composer.value).toBe("New draft");
    await fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(clip.writeText).toHaveBeenCalledWith(draft);
    await fireEvent.input(composer, { target: { value: "" } });
    expect(restore.disabled).toBe(true);
    const chips = screen.getByRole("list", { name: "Attachments" });
    expect(within(chips).queryByText(original)).toBeNull();
    await fireEvent.click(within(chips).getByRole("button", { name: `Remove ${newer}` }));
    expect(restore.disabled).toBe(false);
    await fireEvent.click(restore);
    expect(composer.value).toBe(draft);
    expect(within(screen.getByRole("list", { name: "Attachments" })).getByText(original)).toBeTruthy();
    expect(calls.filter(({ cmd }) => cmd === "chat_send")).toHaveLength(1);
  } finally {
    clip.restore();
  }
});

it("shows Stopping until the turn settles, including after the stop request has been acknowledged", async () => {
  const { calls, state } = backend();
  state.running = true;
  let stop!: (value: boolean) => void;
  state.stop = () => new Promise((resolve) => { stop = resolve; });
  state.turns = [{ attachments: [], user: "Go", blocks: [], state: { kind: "running" } }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");
  await fireEvent.keyDown(composer, { key: "Escape" });
  await screen.findByText("Stopping…");
  await fireEvent.keyDown(composer, { key: "Escape" });
  expect(calls.filter(({ cmd }) => cmd === "chat_stop")).toHaveLength(1);
  state.turns = [{ ...state.turns[0], blocks: [{ kind: "text", text: "Still winding down." }] }];
  stop(true);
  await screen.findByText("Still winding down.");
  expect(screen.getByText("Stopping…")).toBeTruthy();
  state.running = false;
  state.turns = [{ ...state.turns[0], state: { kind: "stopped" } }];
  await emit("session-changed", { session: session.id });
  await screen.findByText("Stopped");
  expect(screen.queryByText("Stopping…")).toBeNull();
});

it("keeps reading the shown session while another mode is shown, so Chat is current the moment it shows again", async () => {
  const { calls, state } = backend();
  state.running = true;
  state.turns = [{ attachments: [], user: "Go", blocks: [{ kind: "text", text: "Working on it." }], state: { kind: "running" } }];
  const { app } = show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  await screen.findByRole("button", { name: "Stop (Esc)" });
  // The person looks at the session; elsewhere, no session is looked at.
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_look").at(-1)?.args).toEqual({ id: session.id }));
  app.mode = "review";
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_look").at(-1)?.args).toEqual({ id: null }));
  const reads = calls.filter(({ cmd }) => cmd === "chat_open").length;
  state.running = false;
  state.turns = [{ ...state.turns[0], blocks: [{ kind: "text", text: "Done while you reviewed." }], state: { kind: "completed" } }];
  await emit("session-changed", { session: session.id });
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_open").length).toBeGreaterThan(reads));
  await screen.findByText("Done while you reviewed.");
  // Shown again, the first frame already holds the ended turn: nothing stale to replace.
  app.mode = "chat";
  await tick();
  expect(screen.getByText("Done while you reviewed.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Stop (Esc)" })).toBeNull();
});

it("shows a stop failure and an interrupted turn without resending it", async () => {
  const { state, calls } = backend();
  state.running = true;
  state.stop = async () => { throw { kind: "action", message: "Unable to request a stop." }; };
  state.turns = [{ attachments: [], user: "Go", blocks: [{ kind: "text", text: "Partial answer" }], state: { kind: "running" } }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  await fireEvent.click(await screen.findByRole("button", { name: "Stop (Esc)" }));
  await screen.findByText("Unable to request a stop.");
  expect(screen.queryByText("Stopping…")).toBeNull();
  state.running = false;
  state.turns = [{ ...state.turns[0], state: { kind: "interrupted" } }];
  await emit("session-changed", { session: session.id });
  await screen.findByText(/Interrupted ·/);
  expect(screen.getByText("Partial answer")).toBeTruthy();
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
});

it("keeps where a session is read across streaming, sessions and views, and follows again from Scroll to end", async () => {
  const { state } = backend();
  state.other = { ...session, id: "chat-2", title: "Another chat" };
  const { app } = show();
  let height = 800;
  vi.spyOn(Element.prototype, "scrollHeight", "get").mockImplementation(() => height);
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(() => 200);
  const original = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop")?.set;
  vi.spyOn(Element.prototype, "scrollTop", "set").mockImplementation(function (this: Element, top: number) {
    original?.call(this, Math.min(top, height - 200));
  });
  const first = await screen.findByRole("button", { name: /Fix checkout rounding/ });
  await fireEvent.click(first);
  let log = await screen.findByRole("log");
  await waitFor(() => expect(log.scrollTop).toBe(600));
  log.scrollTop = 125;
  await fireEvent.scroll(log);
  await screen.findByRole("button", { name: "Scroll to end" });
  height = 1000;
  state.turns = [{ attachments: [], user: "Go", blocks: [{ kind: "text", text: "A new answer" }], state: { kind: "running" } }];
  await emit("session-changed", { session: session.id });
  await screen.findByText("A new answer");
  expect(log.scrollTop).toBe(125);
  await fireEvent.click(screen.getByRole("button", { name: /Another chat/ }));
  await waitFor(() => expect(screen.getByRole("log").scrollTop).toBe(800));
  await fireEvent.click(first);
  log = await screen.findByRole("log");
  await waitFor(() => expect(log.scrollTop).toBe(125));
  app.mode = "verify";
  await fireEvent.scroll(log, { target: { scrollTop: 0 } });
  app.mode = "chat";
  await waitFor(() => expect(log.scrollTop).toBe(125));
  await fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
  await screen.findByRole("region", { name: "Current" });
  await fireEvent.click(screen.getByRole("tab", { name: "Conversation" }));
  log = await screen.findByRole("log");
  await waitFor(() => expect(log.scrollTop).toBe(125));
  await fireEvent.click(screen.getByRole("button", { name: "Scroll to end" }));
  expect(log.scrollTop).toBe(800);
  expect(screen.queryByRole("button", { name: "Scroll to end" })).toBeNull();
  height = 1200;
  await emit("session-changed", { session: session.id });
  await waitFor(() => expect(log.scrollTop).toBe(1000));
  // Scrolling up before the browser dispatches its async scroll event must not be snapped back
  // to the end when a streaming chunk arrives in the same frame.
  log.scrollTop = 250;
  height = 1400;
  state.turns = [{ attachments: [], user: "Go", blocks: [{ kind: "text", text: "Streamed while scrolling up" }], state: { kind: "running" } }];
  await emit("session-changed", { session: session.id });
  await screen.findByText("Streamed while scrolling up");
  await screen.findByRole("button", { name: "Scroll to end" });
  expect(log.scrollTop).toBe(250);
});

it("folds and unfolds a project from its folder row, and names nothing of the session in the stage header", async () => {
  const { state } = backend();
  state.other = { ...session, id: "chat-2", title: "Another chat", project: "site", branch: "main" };
  show();
  const app = await screen.findByRole("button", { name: "app" });
  const site = screen.getByRole("button", { name: "site" });
  expect(app.querySelector("svg")?.getAttribute("data-icon")).toBe("folder-open");
  // A click anywhere on a project folds it: its sessions leave the Pane, its folder closes.
  await fireEvent.click(app);
  expect(app.getAttribute("aria-expanded")).toBe("false");
  expect(app.querySelector("svg")?.getAttribute("data-icon")).toBe("folder-closed");
  expect(screen.queryByRole("list", { name: "Sessions of app" })).toBeNull();
  expect(screen.getByRole("list", { name: "Sessions of site" })).toBeTruthy();
  await fireEvent.click(app);
  expect(screen.getByRole("list", { name: "Sessions of app" })).toBeTruthy();
  expect(site.getAttribute("aria-expanded")).toBe("true");
  // New chat leads the Pane with its own icon; Search is the find icon alone.
  expect(screen.getByRole("button", { name: "New chat" }).querySelector("svg")?.getAttribute("data-icon")).toBe("new-chat");
  expect(screen.getByRole("button", { name: "Search chats" }).textContent?.trim()).toBe("");
  // A shown session: the header holds the view tabs and the tools, never its title or branch.
  await fireEvent.click(screen.getByRole("button", { name: /^Another chat/ }));
  const main = screen.getByLabelText("Chat's main area");
  await within(main).findByRole("log", { name: "Conversation" });
  const header = main.querySelector("header")!;
  expect(within(header).getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Conversation", "Graph"]);
  expect(header.textContent).not.toMatch(/Another chat|main|site/);
});

it("shows a message sent from Graph and its reply in a card above the composer, gone once Conversation is shown", async () => {
  const { state } = backend();
  state.session = {
    ...session,
    view: "graph",
    target: { engine: "direct", backend: { kind: "builtin", provider: "openai" }, model: "gpt-5-codex", effort: "high" },
  };
  state.turns = [{ attachments: [], user: "Earlier work", blocks: [{ kind: "text", text: "Done before." }], state: { kind: "completed" } }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const graph = await screen.findByRole("region", { name: "Current" });
  const floating = within(graph).getByRole("group", { name: "Chat" });
  // Nothing sent from Graph yet: no card, only the composer.
  expect(within(floating).queryByRole("region", { name: "Reply" })).toBeNull();
  const composer = within(floating).getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await fireEvent.input(composer, { target: { value: "Rename the total" } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  const card = await within(floating).findByRole("region", { name: "Reply" });
  const head = within(card).getByRole("button", { name: /Rename the total/ });
  expect(head.getAttribute("aria-expanded")).toBe("true");
  expect(within(head).getByLabelText("Running")).toBeTruthy();
  // The reply streams into the card, the newest message's alone.
  state.turns = [state.turns[0], { attachments: [], user: "Rename the total", blocks: [{ kind: "text", text: "Renamed it." }], state: { kind: "completed" } }];
  state.running = false;
  await emit("session-changed", { session: session.id });
  await within(card).findByText("Renamed it.");
  expect(within(card).queryByText("Done before.")).toBeNull();
  expect(within(head).queryByLabelText("Running")).toBeNull();
  // A click on its head folds it to the head, and another unfolds it.
  await fireEvent.click(head);
  expect(head.getAttribute("aria-expanded")).toBe("false");
  expect(within(card).queryByText("Renamed it.")).toBeNull();
  await fireEvent.click(head);
  await within(card).findByText("Renamed it.");
  // Conversation holds the whole turn; back in Graph the card is gone.
  await fireEvent.click(screen.getByRole("tab", { name: "Conversation" }));
  const log = await screen.findByRole("log", { name: "Conversation" });
  expect(within(log).getByText("Renamed it.")).toBeTruthy();
  await fireEvent.click(screen.getByRole("tab", { name: "Graph" }));
  const again = await screen.findByRole("region", { name: "Current" });
  expect(within(again).queryByRole("region", { name: "Reply" })).toBeNull();
});

it("opens a side chat beside a running turn, answers there apart from the conversation and quotes an answer into the composer unsent", async () => {
  const main: ChatSession = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  const side: ChatSession = { ...main, id: "chat-side", title: "What did it check?", sideOf: main.id };
  let sideTurns: ChatTurn[] = [];
  const sent: { id: string; text: string; attachments: unknown[] }[] = [];
  const { state } = backendWith((cmd, args) => {
    switch (cmd) {
      case "chat_side_chats":
        return sideTurns.length > 0 ? [side] : [];
      case "chat_side_create":
        return side;
      case "chat_side_open":
        return args.id === null ? null : chatViewOf(side, false, sideTurns);
      case "chat_send":
        if (args.id !== side.id) return undefined;
        sent.push({ id: args.id as string, text: args.text as string, attachments: args.attachments as unknown[] });
        sideTurns = [{
          attachments: [{ kind: "summary", session: main.id }],
          user: args.text as string,
          blocks: [{ kind: "text", text: "It checked the rounding.\nThen the totals." }],
          state: { kind: "completed" },
        }];
        return { kind: "accepted" };
      default:
        return undefined;
    }
  });
  state.session = main;
  state.running = true;
  state.turns = [
    { attachments: [], user: "Verify the branch", blocks: [{ kind: "run", card: { id: "run-9", state: "red", failed: ["checkout/unit"], waiting: [] } }], state: { kind: "running" } },
  ];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const area = screen.getByLabelText("Chat's main area");
  const log = await within(area).findByRole("log", { name: "Conversation" });
  // While the turn runs, the stage header's Side chat opens the panel beside the conversation.
  const tool = within(area).getByRole("button", { name: "Side chat" });
  expect((tool as HTMLButtonElement).disabled).toBe(false);
  await fireEvent.click(tool);
  const panel = await within(area).findByRole("region", { name: "Side chat" });
  expect(tool.getAttribute("aria-expanded")).toBe("true");
  expect(within(panel).getByText(/the answers stay out of it until you quote one/)).toBeTruthy();
  const field = within(panel).getByRole<HTMLTextAreaElement>("textbox", { name: "Side chat message" });
  await waitFor(() => expect(document.activeElement).toBe(field));
  await fireEvent.input(field, { target: { value: "What did it check?" } });
  await fireEvent.keyDown(field, { key: "Enter" });
  // The answer is the side chat's: its first message names the summary it started from, and the
  // conversation holds nothing of it.
  await within(panel).findByText(/It checked the rounding/);
  expect(sent).toEqual([{ id: side.id, text: "What did it check?", attachments: [] }]);
  expect(within(panel).getByText("Summary of this chat")).toBeTruthy();
  expect(within(log).queryByText(/It checked the rounding/)).toBeNull();
  // Quote in chat puts the answer into the conversation's composer, quoted, and sends nothing.
  await fireEvent.click(within(panel).getByRole("button", { name: "Quote in chat" }));
  const composer = within(area).getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await waitFor(() => expect(composer.value).toBe("From the side chat:\n> It checked the rounding.\n> Then the totals."));
  expect(sent).toHaveLength(1);
  // A Run reference asks about its Run in a new side chat, the Run attached and nothing sent.
  await fireEvent.click(within(log).getByRole("button", { name: "Ask about this Run" }));
  await waitFor(() => expect(within(panel).getByRole("list", { name: "Attachments" }).textContent).toContain("run-9"));
  expect(within(panel).queryByText(/It checked the rounding/)).toBeNull();
  expect(sent).toHaveLength(1);
  // Close takes the panel away; the conversation stays as it was.
  await fireEvent.click(within(panel).getByRole("button", { name: "Close (Esc)" }));
  await waitFor(() => expect(within(area).queryByRole("region", { name: "Side chat" })).toBeNull());
});

it("finds text in the conversation from the stage header, steps through its places and closes with Esc", async () => {
  const { state } = backend();
  state.turns = [
    { attachments: [], user: "Apply the discount", blocks: [{ kind: "text", text: "The DISCOUNT is applied twice." }], state: { kind: "completed" } },
    { attachments: [], user: "Thanks", blocks: [{ kind: "text", text: "No other discount remains." }], state: { kind: "completed" } },
  ];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  await within(main).findByRole("log", { name: "Conversation" });
  const tools = within(main).getByRole("toolbar", { name: "Tools" });
  // Find is the Conversation's own tool, the find icon alone, then its Side chat, the session's
  // actions and its Move, last.
  expect(within(tools).getAllByRole("button").map((tool) => tool.getAttribute("aria-label"))).toEqual(["Find (Ctrl+F)", "Side chat", "Chat actions", "Move to another checkout"]);
  await fireEvent.click(within(tools).getByRole("button", { name: "Find (Ctrl+F)" }));
  const field = within(tools).getByRole<HTMLInputElement>("textbox", { name: "Find in the conversation" });
  expect(document.activeElement).toBe(field);
  // Every place, ignoring case: the first is shown, Enter the next, Shift+Enter the one before.
  await fireEvent.input(field, { target: { value: "discount" } });
  await waitFor(() => expect(within(tools).getByRole("status").textContent).toBe("1 of 3"));
  await fireEvent.keyDown(field, { key: "Enter" });
  await waitFor(() => expect(within(tools).getByRole("status").textContent).toBe("2 of 3"));
  await fireEvent.keyDown(field, { key: "Enter", shiftKey: true });
  await fireEvent.keyDown(field, { key: "Enter", shiftKey: true });
  await waitFor(() => expect(within(tools).getByRole("status").textContent).toBe("3 of 3"));
  await fireEvent.input(field, { target: { value: "coupon" } });
  await waitFor(() => expect(within(tools).getByRole("status").textContent).toBe("No match"));
  // Esc gives the find icon back.
  await fireEvent.keyDown(field, { key: "Escape" });
  expect(within(tools).queryByRole("textbox")).toBeNull();
  expect(within(tools).getByRole("button", { name: "Find (Ctrl+F)" })).toBeTruthy();
});

it("moves a session to another checkout from its Move tool, refusing while a turn runs and saying why the library refused", async () => {
  const { calls, state } = backendWith((cmd, args) => extra(cmd, args));
  const other = { key: branchKey("fix/after-discount"), project: "app", name: "fix/after-discount", workspace: "/work/app-after" };
  const own = { key: session.branchKey, project: "app", name: "fix/rounding", workspace: session.worktree };
  let refuse = true;
  function extra(cmd: string, _args: Record<string, unknown>): unknown {
    if (cmd === "chat_branches") return [other, own];
    if (cmd === "chat_set_worktree") {
      if (refuse) throw { kind: "busy", message: "Stop the running turn first" };
      state.session = { ...state.session, worktree: other.workspace, branch: other.name, branchKey: other.key };
      return state.session;
    }
    return undefined;
  }
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  const move = await within(main).findByRole("button", { name: "Move to another checkout" });
  await fireEvent.click(move);
  const dialog = await screen.findByRole("dialog", { name: "Move chat" });
  // The session's own checkout first, and Move waits for another one.
  const choice = within(dialog).getByRole<HTMLSelectElement>("combobox", { name: "Checkout" });
  await waitFor(() => expect([...choice.options].map((option) => option.value)).toEqual([own.workspace, other.workspace]));
  const submit = within(dialog).getByRole<HTMLButtonElement>("button", { name: "Move" });
  expect(submit.disabled).toBe(true);
  await fireEvent.change(choice, { target: { value: other.workspace } });
  expect(submit.disabled).toBe(false);
  // Refused: why, in the dialog, which stays open.
  await fireEvent.click(submit);
  expect((await within(dialog).findByRole("alert")).textContent).toBe("Stop the running turn first");
  refuse = false;
  await fireEvent.click(submit);
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Move chat" })).toBeNull());
  expect(calls.filter(({ cmd }) => cmd === "chat_set_worktree").at(-1)?.args).toEqual({ id: session.id, worktree: other.workspace });
  await waitFor(() => expect(within(screen.getByRole("button", { name: /Fix checkout rounding/ })).getByText("fix/after-discount")).toBeTruthy());
  // While a turn runs, Move is unavailable and says why.
  state.running = true;
  await emit("session-changed", { session: session.id });
  await waitFor(() => expect((within(main).getByRole("button", { name: "Move to another checkout" }) as HTMLButtonElement).disabled).toBe(true));
  expect(within(main).getByRole("button", { name: "Move to another checkout" }).getAttribute("title")).toBe("Stop the running turn to move the chat");
});

it("renames, pins, archives and removes a session from its row's actions and its stage tools, an archived one read-only (J-CHAT-SESSIONS, J-CHAT-ARCHIVE)", async () => {
  const { calls, state } = backendWith((cmd, args) => extra(cmd, args));
  const own = "Fix checkout rounding";
  let removed = false;
  function extra(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "chat_list": {
        const query = (args as { query: string | null }).query ?? "";
        if (query.includes("is:gone")) throw { kind: "read", message: "Unknown `is:gone`; use is:pinned or is:archived." };
        const archived = query.includes("is:archived");
        return removed ? [] : [state.session].filter((item) => (item.shelf === "archived") === archived);
      }
      case "chat_rename": {
        const name = (args as { name: string | null }).name;
        state.session = { ...state.session, name, title: name ?? own };
        return state.session;
      }
      case "chat_shelve":
        state.session = { ...state.session, shelf: (args as { shelf: ChatShelf }).shelf };
        return state.session;
      case "chat_remove":
        removed = true;
        return true;
    }
    return undefined;
  }
  const pane = () => screen.getByRole("region", { name: "Chats" });
  const row = (name: RegExp) => within(pane()).getByRole("button", { name }).closest("li")!;
  async function choose(trigger: HTMLElement, item: string) {
    await fireEvent.click(trigger);
    await fireEvent.click(await screen.findByRole("menuitem", { name: item }));
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  }
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  await within(main).findByRole("log", { name: "Conversation" });

  // Rename from the row: the field holds the name it is shown by; a name wins, emptied it goes back.
  await choose(within(row(/Fix checkout rounding/)).getByRole("button", { name: "Chat actions" }), "Rename…");
  let dialog = await screen.findByRole("dialog", { name: "Rename chat" });
  const field = within(dialog).getByRole<HTMLInputElement>("textbox", { name: "Name" });
  expect(field.value).toBe(own);
  await fireEvent.input(field, { target: { value: "Rounding fix" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Rename" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Rename chat" })).toBeNull());
  expect(calls.filter(({ cmd }) => cmd === "chat_rename").at(-1)?.args).toEqual({ id: session.id, name: "Rounding fix" });
  await within(pane()).findByRole("button", { name: /Rounding fix/ });
  await choose(within(main).getByRole("button", { name: "Chat actions" }), "Rename…");
  dialog = await screen.findByRole("dialog", { name: "Rename chat" });
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "  " } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Rename" }));
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_rename").at(-1)?.args).toEqual({ id: session.id, name: null }));
  await within(pane()).findByRole("button", { name: /Fix checkout rounding/ });

  // Pin: the row is marked, and Pin becomes Unpin.
  await choose(within(row(/Fix checkout rounding/)).getByRole("button", { name: "Chat actions" }), "Pin");
  await waitFor(() => expect(within(row(/Fix checkout rounding/)).getByRole("img", { name: "Pinned" })).toBeTruthy());
  await fireEvent.click(within(row(/Fix checkout rounding/)).getByRole("button", { name: "Chat actions" }));
  expect(await screen.findByRole("menuitem", { name: "Unpin" })).toBeTruthy();
  await fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());

  // Archive from the stage: gone from the Pane, still shown, its composer off with Unarchive.
  await choose(within(main).getByRole("button", { name: "Chat actions" }), "Archive");
  expect(calls.filter(({ cmd }) => cmd === "chat_shelve").at(-1)?.args).toEqual({ id: session.id, shelf: "archived" });
  await waitFor(() => expect(within(pane()).queryByRole("button", { name: /Fix checkout rounding/ })).toBeNull());
  expect((await within(main).findByText("This chat is archived.")).textContent).toBe("This chat is archived.");
  expect(within(main).getByRole<HTMLTextAreaElement>("textbox", { name: "Message" }).disabled).toBe(true);
  // The Pane's search lists it under is:archived, and says why it refuses an unknown term.
  await fireEvent.click(within(pane()).getByRole("button", { name: "Search chats" }));
  const search = within(pane()).getByRole("searchbox", { name: "Search chats" });
  await fireEvent.input(search, { target: { value: "is:gone" } });
  expect((await within(pane()).findByRole("status")).textContent).toBe("Unknown `is:gone`; use is:pinned or is:archived.");
  await fireEvent.input(search, { target: { value: "is:archived" } });
  await within(pane()).findByRole("button", { name: /Fix checkout rounding/ });
  await fireEvent.click(within(main).getByRole("button", { name: "Unarchive" }));
  await waitFor(() => expect(within(main).queryByText("This chat is archived.")).toBeNull());
  expect(calls.filter(({ cmd }) => cmd === "chat_shelve").at(-1)?.args).toEqual({ id: session.id, shelf: "listed" });
  expect(within(main).getByRole<HTMLTextAreaElement>("textbox", { name: "Message" }).disabled).toBe(false);

  // Remove asks once, naming it and saying the agent keeps its own record; removed, it is gone.
  await choose(within(main).getByRole("button", { name: "Chat actions" }), "Remove…");
  dialog = await screen.findByRole("dialog", { name: "Remove chat" });
  expect(within(dialog).getByText(own)).toBeTruthy();
  expect(within(dialog).getByText(/the agent keeps its own record, which ACP cannot delete/)).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Remove chat" })).toBeNull());
  expect(calls.filter(({ cmd }) => cmd === "chat_remove").at(-1)?.args).toEqual({ id: session.id });
  await waitFor(() => expect(within(main).queryByRole("log", { name: "Conversation" })).toBeNull());
});

it("refuses archiving and removing a session while its turn runs, saying why", async () => {
  const { state } = backend();
  state.running = true;
  state.session = { ...state.session, activity: "running" };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  await within(main).findByRole("button", { name: "Stop (Esc)" });
  await fireEvent.click(within(main).getByRole("button", { name: "Chat actions" }));
  for (const name of ["Archive", "Remove…"]) {
    const item = await screen.findByRole("menuitem", { name });
    expect(item.getAttribute("aria-disabled")).toBe("true");
    expect(item.getAttribute("title")).toBe("Stop the running turn first");
  }
  expect(screen.getByRole("menuitem", { name: "Rename…" }).getAttribute("aria-disabled")).not.toBe("true");
});

it("starts New chat from a project's row on that project's branch", async () => {
  const { calls } = backendWith((cmd) => (cmd === "chat_branches" ? [
    { key: branchKey("main"), project: "site", name: "main", workspace: "/work/site" },
    { key: session.branchKey, project: "app", name: "fix/rounding", workspace: session.worktree },
  ] : undefined));
  show();
  const projects = await screen.findByText("Projects");
  expect(projects).toBeTruthy();
  await fireEvent.click(await screen.findByRole("button", { name: "New chat in app" }));
  const dialog = await screen.findByRole("dialog", { name: "New chat" });
  await waitFor(() => expect(within(dialog).getByRole<HTMLSelectElement>("combobox", { name: "Branch" }).value).toBe(session.worktree));
  expect(calls.some(({ cmd }) => cmd === "chat_branches")).toBe(true);
});

it("asks for Workspace Trust on trustRequired and retries send automatically after confirmation", async () => {
  const { calls, state } = backend();
  state.session = {
    ...session,
    target: { engine: "acp", agent: "antigravity", config: [] },
  };
  let trusted = false;
  state.send = async () => {
    if (!trusted) {
      return {
        kind: "trustRequired",
        requirement: {
          agentId: "antigravity",
          agentName: "Antigravity",
          scope: { kind: "gitRepo", commonDir: "/work/app/.git" },
          scopeLabel: "/work/app/.git",
          fingerprint: { resolvedExecutable: "/usr/bin/agy", executableSha256: "deadbeef1234", argsHash: "abcd" },
          disclosure: "Trusting this Git repository applies to all worktrees sharing this .git directory.",
          reason: "Antigravity has not been trusted for this repository yet.",
          coversAllWorktrees: true,
        },
      };
    }
    state.running = true;
    state.turns = [{ attachments: [], user: "Run ACP", blocks: [], state: { kind: "running" } }];
    return { kind: "accepted" };
  };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await fireEvent.input(composer, { target: { value: "Run ACP" } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  const dialog = await screen.findByRole("dialog", { name: "Trust workspace" });
  expect(within(dialog).getByText(/deadbeef1234/)).toBeTruthy();
  expect(composer.value).toBe("Run ACP");
  trusted = true;
  await fireEvent.click(within(dialog).getByRole("button", { name: "Trust and continue" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Trust workspace" })).toBeNull());
  // Trust is asked for the launcher the dialog showed.
  expect(calls.some(({ cmd, args }) => cmd === "chat_trust_grant" && args.agent === "antigravity"
    && (args.fingerprint as { executableSha256?: string } | undefined)?.executableSha256 === "deadbeef1234")).toBe(true);
  expect(calls.filter(({ cmd }) => cmd === "chat_send")).toHaveLength(2);
});

it("sends the trusted message even when a read during the refused send still says a turn runs", async () => {
  const { calls, state } = backend();
  state.session = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  let trusted = false;
  state.send = async (text) => {
    if (!trusted) {
      // The library holds the session while it checks the launcher: a read then says a turn
      // runs. It lets go before it answers, and no change says so before the person trusts.
      state.running = true;
      await emit("session-changed", { session: session.id });
      await screen.findByRole("button", { name: "Stop (Esc)" });
      state.running = false;
      return {
        kind: "trustRequired",
        requirement: {
          agentId: "antigravity",
          agentName: "Antigravity",
          scope: { kind: "gitRepo", commonDir: "/work/app/.git" },
          scopeLabel: "/work/app/.git",
          fingerprint: { resolvedExecutable: "/usr/bin/agy", executableSha256: "deadbeef1234", argsHash: "abcd" },
          disclosure: "Trusting this Git repository applies to all worktrees sharing this .git directory.",
          reason: "Antigravity has not been trusted for this repository yet.",
          coversAllWorktrees: true,
        },
      };
    }
    state.running = true;
    state.turns = [{ attachments: [], user: text, blocks: [], state: { kind: "running" } }];
    return { kind: "accepted" };
  };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const composer = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await fireEvent.input(composer, { target: { value: "Run ACP" } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  const dialog = await screen.findByRole("dialog", { name: "Trust workspace" });
  trusted = true;
  await fireEvent.click(within(dialog).getByRole("button", { name: "Trust and continue" }));
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_send")).toHaveLength(2));
  await waitFor(() => expect(composer.value).toBe(""));
  expect(await screen.findByText("Run ACP")).toBeTruthy();
});

it("renders rich ACP blocks, discloses persistence for any selected option, and shows the legacy migration banner", async () => {
  const { calls, state } = backend();
  state.running = true;
  state.session = {
    ...session,
    activity: "waitingPermission",
    target: { engine: "acp", agent: "antigravity", config: [] },
  };
  state.turns = [
    {
      attachments: [], user: "Check and patch",
      state: { kind: "waitingPermission" },
      blocks: [
        { kind: "handoff", from: "Direct (codex)", to: "ACP (antigravity)", summary: "Prior context" },
        { kind: "thought", text: "Checking tests first." },
        {
          kind: "plan",
          steps: [
            { content: "Read failing test", status: "completed", priority: "high" },
            { content: "Run cargo test", status: "in_progress", priority: null },
          ],
        },
        {
          kind: "permission",
          permissionId: "perm-1",
          title: "Run cargo test",
          toolKind: "command",
          summary: "cargo test -p app",
          detail: null,
          status: "pending",
          selectedOptionId: null,
          callId: "patch-1",
          content: [{ kind: "diff", diff: { path: "src/app.rs", oldText: "old line", newText: "new line", truncated: false } }],
          options: [
            { optionId: "once", name: "Allow once", kind: "allow_once", persistsInAgentSettings: true },
            { optionId: "always", name: "Always allow", kind: "allow_always", persistsInAgentSettings: true },
          ],
        },
        { kind: "notice", text: "Saved model fell back to default." },
      ],
    },
  ];
  state.handoffFrom = "Direct (codex)";
  show();
  const row = await screen.findByRole("button", { name: /Fix checkout rounding.*waiting/ });
  await fireEvent.click(row);
  const log = within(await screen.findByRole("log", { name: "Conversation" }));
  // A handoff is one quiet line; the switch is said above the composer (D-CHAT-13).
  expect(log.getByText("Continued from Direct (codex) to ACP (antigravity)").tagName).toBe("P");
  expect(await screen.findByText("Switched from Direct (codex); the next message continues with a handoff.")).toBeTruthy();
  expect(log.getByText("Thought")).toBeTruthy();
  expect(log.getByText("Read failing test")).toBeTruthy();
  expect(log.getByText("Saved model fell back to default.")).toBeTruthy();
  // The card shows the tool call's kind and summary, along with its diff.
  const card = log.getByRole("region", { name: "Permission request: Run cargo test" });
  expect(within(card).getByText("Command ·", { exact: true })).toBeTruthy();
  expect(within(card).getByText("cargo test -p app")).toBeTruthy();
  expect(within(card).getByLabelText("Diff for src/app.rs").textContent).toContain("new line");
  // Only the always option may be saved in the agent's settings, even when an older daemon
  // flags the once option too.
  const once = log.getByRole("button", { name: "Allow once" });
  expect(log.getByRole("button", { name: "Always allow May be saved in agent settings" })).toBeTruthy();
  await fireEvent.click(once);
  expect(calls.find(({ cmd }) => cmd === "chat_permission_respond")?.args).toEqual({
    id: session.id,
    permissionId: "perm-1",
    optionId: "once",
  });

  // Legacy claude-agent session shows migration notice and disables Send until switched.
  state.running = false;
  state.session = {
    ...session,
    activity: "idle",
    legacyMigrationNotice: true,
    target: { engine: "legacyClaudeAgent", model: "sonnet", effort: null },
  };
  await emit("session-changed", { session: session.id });
  await screen.findByText(/Legacy Claude Agent Chat has been retired/);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Send (Enter)" }).disabled).toBe(true);
});

function planTurn(status: "pending" | "delivered", selectedOptionId: string | null = null): ChatTurn {
  return {
    attachments: [], user: "Plan the rounding fix",
    state: { kind: status === "pending" ? "waitingPermission" : "completed" },
    blocks: [
      { kind: "plan", steps: [{ content: "Round in checkout/total.ts", status: "pending", priority: null }] },
      {
        kind: "permission", permissionId: "leave-plan", title: "Leave plan mode", toolKind: "switchMode",
        summary: "Leave plan mode", detail: null, status, selectedOptionId, callId: "leave-plan",
        content: [{ kind: "text", text: "1. Fix rounding in `checkout/total.ts`", truncated: false }],
        options: [
          { optionId: "approve-plan", name: "Approve plan", kind: "allow_once", persistsInAgentSettings: false },
          { optionId: "reject-plan", name: "Reject plan", kind: "reject_once", persistsInAgentSettings: false },
        ],
      },
    ],
  };
}

it("shows leaving plan mode as a plan card: the plan, its steps, an estimate, and the agent's own options", async () => {
  const { calls, state } = backendWith((cmd) => (cmd === "chat_plan_artifacts" ? ["checkout"] : undefined));
  state.running = true;
  state.session = { ...session, activity: "waitingPermission", target: { engine: "acp", agent: "antigravity", config: [] } };
  state.turns = [planTurn("pending")];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding.*waiting/ }));
  const card = within(await screen.findByRole("region", { name: "Plan: Leave plan mode" }));
  expect(screen.queryByRole("region", { name: "Permission request: Leave plan mode" })).toBeNull();
  // The plan reads as Markdown.
  expect(card.getByText("checkout/total.ts").tagName).toBe("CODE");
  expect(within(card.getByRole("group", { name: "Plan steps" })).getByText("Round in checkout/total.ts")).toBeTruthy();
  await card.findByText("May touch, estimated from the plan:");
  expect(card.getByText("checkout")).toBeTruthy();
  expect(calls.find(({ cmd }) => cmd === "chat_plan_artifacts")?.args).toEqual({
    worktree: session.worktree,
    text: "1. Fix rounding in `checkout/total.ts`\nRound in checkout/total.ts",
  });
  expect(card.getAllByRole("button").map((button) => button.textContent?.trim())).toEqual(["Accept", "Revise…", "Reject"]);
  // Esc on the card does nothing; Enter accepts only while the card itself has the focus.
  const region = screen.getByRole("region", { name: "Plan: Leave plan mode" });
  await fireEvent.keyDown(card.getByRole("button", { name: "Reject" }), { key: "Enter" });
  await fireEvent.keyDown(region, { key: "Escape" });
  expect(calls.some(({ cmd }) => cmd === "chat_permission_respond")).toBe(false);
  region.focus();
  await fireEvent.keyDown(region, { key: "Enter" });
  await waitFor(() => expect(calls.find(({ cmd }) => cmd === "chat_permission_respond")?.args).toEqual({
    id: session.id, permissionId: "leave-plan", optionId: "approve-plan",
  }));
  state.running = false;
  state.turns = [planTurn("delivered", "approve-plan")];
  await emit("session-changed", { session: session.id });
  await card.findByText("Accepted");
  expect(card.queryAllByRole("button")).toEqual([]);
});

it("Revise… rejects the plan with the agent's option and leaves a follow-up in the composer, unsent", async () => {
  const { calls, state } = backend();
  state.running = true;
  state.session = { ...session, activity: "waitingPermission", target: { engine: "acp", agent: "antigravity", config: [] } };
  state.turns = [planTurn("pending")];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding.*waiting/ }));
  const card = within(await screen.findByRole("region", { name: "Plan: Leave plan mode" }));
  await fireEvent.click(card.getByRole("button", { name: "Revise…" }));
  await waitFor(() => expect(calls.find(({ cmd }) => cmd === "chat_permission_respond")?.args).toEqual({
    id: session.id, permissionId: "leave-plan", optionId: "reject-plan",
  }));
  const composer = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await waitFor(() => expect(composer.value).toBe("Revise the plan: "));
  expect(document.activeElement).toBe(composer);
  expect(composer.selectionStart).toBe("Revise the plan: ".length);
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
});


it("sends a question's options and private text as an answer, not as a Chat message", async () => {
  const { calls, state } = backend();
  state.running = true;
  state.session = { ...session, activity: "waitingPermission" };
  state.turns = [{ user: "Help me choose", attachments: [], state: { kind: "waitingPermission" }, blocks: [{
    kind: "question", questionId: "question-1", status: "pending", fields: [
      { header: "Project", question: "Which inputs?", options: [
        { label: "Docs", description: "Written material" }, { label: "Code", description: "The implementation" },
      ], multiple: true, allowsText: false, secret: false },
      { header: "Confirmation", question: "What is your phrase?", options: [], multiple: false, allowsText: true, secret: true },
    ],
  }] }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding.*waiting/ }));
  const card = within(await screen.findByRole("region", { name: "Agent question" }));
  const answer = card.getByRole<HTMLButtonElement>("button", { name: "Answer" });
  expect(answer.disabled).toBe(true);
  await fireEvent.click(card.getByRole("checkbox", { name: /Docs/ }));
  await fireEvent.click(card.getByRole("checkbox", { name: /Code/ }));
  const phrase = card.getByLabelText<HTMLInputElement>("Your answer");
  expect(phrase.type).toBe("password");
  await fireEvent.input(phrase, { target: { value: "confirmed" } });
  expect(answer.disabled).toBe(false);
  await fireEvent.submit(answer.form!);
  await waitFor(() => expect(calls.find(({ cmd }) => cmd === "chat_question_respond")?.args).toEqual({
    id: session.id, questionId: "question-1", answers: [{ choices: [0, 1], text: "" }, { choices: [], text: "confirmed" }],
  }));
  expect(calls.some(({ cmd }) => cmd === "chat_send" || cmd === "chat_permission_respond")).toBe(false);
  state.turns = [{ ...state.turns[0], blocks: [{ ...state.turns[0].blocks[0], status: "answered" } as ChatBlock] }];
  await emit("session-changed", { session: session.id });
  await card.findByText("Answered");
  expect(card.queryByLabelText("Your answer")).toBeNull();
});

it("attaches the images, files and links an agent reads and sends them with the message (J-CHAT-SEND)", async () => {
  const { calls, state } = backend();
  state.antigravitySignedIn = true;
  state.session = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const attach = await screen.findByRole("button", { name: "Attach images or files" });
  expect(attach).toBeTruthy();
  const picker = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  const png = new File([new Uint8Array([137, 80, 78, 71])], "shot.png", { type: "image/png" });
  const notes = new File(["one\ntwo"], "notes.txt", { type: "text/plain" });
  await fireEvent.change(picker, { target: { files: [png, notes] } });
  const chips = await screen.findByRole("list", { name: "Attachments" });
  await within(chips).findByText("notes.txt");
  expect(within(chips).getByText("shot.png")).toBeTruthy();

  // A file that is neither text nor an image it reads says why and is not attached.
  const binary = new File([new Uint8Array([0xff, 0xfe, 0x00, 0x81])], "data.bin");
  await fireEvent.change(picker, { target: { files: [binary] } });
  expect(await screen.findByText("data.bin is not a text file or a PNG, JPEG, GIF or WebP image.")).toBeTruthy();

  // A link is typed in its own field; one that is not a web link says why.
  await fireEvent.click(screen.getByRole("button", { name: "Attach a link" }));
  const field = await screen.findByLabelText<HTMLInputElement>("Link to attach");
  await fireEvent.input(field, { target: { value: "ftp://example.com/spec" } });
  await fireEvent.keyDown(field, { key: "Enter" });
  expect(await screen.findByText("A link starts with http:// or https://.")).toBeTruthy();
  await fireEvent.input(field, { target: { value: "https://example.com/spec" } });
  await fireEvent.keyDown(field, { key: "Enter" });
  await within(chips).findByText("https://example.com/spec");

  // A pasted image is attached; a chip is removed by its own button.
  const composer = await screen.findByLabelText<HTMLTextAreaElement>("Message");
  const pasted = new File([new Uint8Array([71, 73, 70])], "image.gif", { type: "image/gif" });
  await fireEvent.paste(composer, { clipboardData: { files: [pasted], types: ["Files"] } });
  await within(chips).findByText("image.gif");
  await fireEvent.click(within(chips).getByRole("button", { name: "Remove notes.txt" }));
  await waitFor(() => expect(within(chips).queryByText("notes.txt")).toBeNull());

  await fireEvent.input(composer, { target: { value: "Compare these" } });
  await fireEvent.keyDown(composer, { key: "Enter" });
  await waitFor(() =>
    expect(calls.find(({ cmd }) => cmd === "chat_send")?.args).toEqual({
      id: session.id,
      text: "Compare these",
      attachments: [
        { kind: "image", mimeType: "image/png", data: "iVBORw==" },
        { kind: "link", uri: "https://example.com/spec" },
        { kind: "image", mimeType: "image/gif", data: "R0lG" },
      ],
      selection: null,
    }),
  );
  // Sent, they leave the composer with its text.
  await waitFor(() => expect(screen.queryByRole("list", { name: "Attachments" })).toBeNull());
});

it("offers an agent that reads no images or files only a link, and an API model nothing", async () => {
  const { state } = backendWith((cmd) =>
    cmd === "chat_agent_probe"
      ? ({
          kind: "ready",
          executable: "/usr/bin/agy",
          version: "1.5.14",
          models: [],
          configOptions: [],
          accepts: { images: false, files: false },
        } satisfies ChatAgentAvailability)
      : undefined,
  );
  state.session = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  await screen.findByRole("button", { name: "Attach a link" });
  await waitFor(() => expect(document.querySelector('input[type="file"]')).toBeNull());
  expect(screen.queryByRole("button", { name: /Attach images|Attach files/ })).toBeNull();
  state.session = { ...session };
  await emit("session-changed", { session: session.id });
  await waitFor(() => expect(screen.queryByRole("button", { name: "Attach a link" })).toBeNull());
  extraAnswers = null;
});

it("shows what a message carried under it and an agent's images, files and links in its reply, never opening them", async () => {
  const { calls, state } = backend();
  state.turns = [
    {
      user: "Compare these",
      attachments: [
        { kind: "image", mimeType: "image/png", data: "aW1n" },
        { kind: "resource", uri: "notes.txt", mimeType: "text/plain", text: "one", truncated: false },
        { kind: "link", uri: "https://example.com/spec", label: null },
      ],
      blocks: [
        { kind: "text", text: "Here is the chart." },
        { kind: "content", content: { kind: "image", mimeType: "image/webp", data: "b3V0" } },
        { kind: "content", content: { kind: "link", uri: "https://example.com/guide", label: "guide" } },
      ],
      state: { kind: "completed" },
    },
  ];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const log = await screen.findByRole("log", { name: "Conversation" });
  const sent = await within(log).findByRole("list", { name: "Attachments" });
  expect(within(sent).getByRole<HTMLImageElement>("img", { name: "Image (image/png)" }).src).toBe("data:image/png;base64,aW1n");
  expect(within(sent).getByText("notes.txt")).toBeTruthy();
  expect(within(sent).getByText("https://example.com/spec")).toBeTruthy();
  const reply = within(log).getByRole<HTMLImageElement>("img", { name: "Image (image/webp)" });
  expect(reply.src).toBe("data:image/webp;base64,b3V0");
  expect(within(log).getByText("guide · https://example.com/guide")).toBeTruthy();
  // Links an agent or a person attached are text: nothing in them opens a page.
  expect(log.querySelectorAll("a")).toHaveLength(0);
  expect(calls.some(({ cmd }) => cmd === "chat_open_link")).toBe(false);
});

it("walks a new machine through Get started: an agent set up, a folder opened as a project, then a first verify (J-CHAT-FIRST-RUN, J-PROJECT-OPEN)", async () => {
  const opened = { key: branchKey("main"), project: "notes", name: "main", workspace: "/work/notes" };
  let projects: typeof opened[] = [];
  const { calls } = backendWith((cmd, args) => {
    switch (cmd) {
      case "chat_list":
        return [];
      case "chat_branches":
        return projects;
      case "agents_set_up":
        return true;
      case "chat_first_run":
        return { verified: false };
      case "chat_open_project":
        if ((args as { folder: string }).folder !== opened.workspace) return Promise.reject({ kind: "action", message: "/work/missing is not a folder this computer can open." });
        projects = [opened];
        return opened;
      default:
        return undefined;
    }
  });
  const { app } = show();
  const checklist = await screen.findByRole("region", { name: "Get started" });
  const steps = within(checklist).getAllByRole("listitem");
  expect(steps.map((step) => step.textContent?.replace(/\s+/g, " ").trim())).toEqual([
    expect.stringMatching(/^1\. Connect an agent/),
    expect.stringMatching(/^2\. Open a project.*Open folder…$/),
    expect.stringMatching(/^3\. Verify for the first time.*New chat$/),
  ]);
  // The agent is set up: its step is done and offers nothing; the first verify waits for a project.
  expect(within(steps[0]).queryByRole("button")).toBeNull();
  expect(within(steps[0]).getByLabelText("Done")).toBeTruthy();
  expect(within(steps[2]).getByRole<HTMLButtonElement>("button", { name: "New chat" }).disabled).toBe(true);

  await fireEvent.click(within(steps[1]).getByRole("button", { name: "Open folder…" }));
  const dialog = await screen.findByRole("dialog", { name: "Open folder" });
  const field = within(dialog).getByRole<HTMLInputElement>("textbox", { name: "Folder" });
  const open = within(dialog).getByRole<HTMLButtonElement>("button", { name: "Open" });
  expect(open.disabled).toBe(true);
  // A folder the library refuses says why, and the dialog stays.
  await fireEvent.input(field, { target: { value: "/work/missing" } });
  await fireEvent.click(open);
  expect((await within(dialog).findByRole("alert")).textContent).toBe("/work/missing is not a folder this computer can open.");
  await fireEvent.input(field, { target: { value: opened.workspace } });
  await fireEvent.submit(field.form!);
  // Opened: the project is in the Pane and New chat opens on its branch.
  const created = await screen.findByRole("dialog", { name: "New chat" });
  await waitFor(() => expect(within(created).getByRole<HTMLSelectElement>("combobox", { name: "Branch" }).value).toBe(opened.workspace));
  expect(screen.queryByRole("dialog", { name: "Open folder" })).toBeNull();
  expect(await screen.findByRole("button", { name: "notes" })).toBeTruthy();
  expect(calls.filter(({ cmd }) => cmd === "chat_open_project").map(({ args }) => args.folder)).toEqual(["/work/missing", opened.workspace]);
  app.chat.creating = false;
  await waitFor(() => {
    const now = within(screen.getByRole("region", { name: "Get started" })).getAllByRole("listitem");
    expect(within(now[1]).queryByRole("button")).toBeNull();
    expect(within(now[2]).getByRole<HTMLButtonElement>("button", { name: "New chat" }).disabled).toBe(false);
  });
});

it("shows no checklist once an agent is set up, a project is known and a Run was started (J-CHAT-FIRST-RUN)", async () => {
  backendWith((cmd) => (cmd === "agents_set_up" ? true : cmd === "chat_first_run" ? { verified: true } : undefined));
  show();
  await screen.findByText("Choose a session in the Pane, or start one with New chat.");
  await waitFor(() => expect(screen.queryByRole("region", { name: "Get started" })).toBeNull());
});

it("offers an empty session the starters of its checkout, each sending its one prompt and leaving the draft (J-CHAT-STARTERS)", async () => {
  const fix = "Run run-9 of this branch ended RED. Read it (artifactize:run/run-9), fix what it found, and verify again.";
  const { calls, state } = backendWith((cmd) => (cmd === "chat_starters" ? [
    { kind: "fix", title: "Fix the latest failing Run", detail: "run-9 ended RED.", prompt: fix, run: "run-9" },
    { kind: "verify", title: "Verify this branch", detail: "Run its evals and say what fails or waits for a person.", prompt: "Verify this branch.", run: null },
  ] : undefined));
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const starters = await screen.findByRole("group", { name: "Start with" });
  const cards = await within(starters).findAllByRole("button");
  // Each card is named by its name, and described by its line.
  expect(cards.map((card) => [card.getAttribute("aria-labelledby"), card.getAttribute("aria-describedby")].map((id) => document.getElementById(id!)?.textContent))).toEqual([
    ["Fix the latest failing Run", "run-9 ended RED."],
    ["Verify this branch", "Run its evals and say what fails or waits for a person."],
  ]);
  expect(within(starters).getByRole("button", { name: "Verify this branch" })).toBe(cards[1]);
  expect(calls.find(({ cmd }) => cmd === "chat_starters")?.args.worktree).toBe(session.worktree);
  const composer = screen.getByLabelText<HTMLTextAreaElement>("Message");
  await fireEvent.input(composer, { target: { value: "and the tax line" } });
  await fireEvent.click(cards[0]);
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_send").map(({ args }) => args.text)).toEqual([fix]));
  // The prompt is the session's first message; the starters are gone and the draft stays.
  expect(state.turns.map((turn) => turn.user)).toEqual([fix]);
  await waitFor(() => expect(screen.queryByRole("group", { name: "Start with" })).toBeNull());
  expect(screen.getByLabelText<HTMLTextAreaElement>("Message").value).toBe("and the tax line");
});

it("makes the starters unavailable while the session has no target", async () => {
  const { state } = backendWith((cmd) => (cmd === "chat_starters" ? [
    { kind: "declare", title: "Draft Artifact declarations", detail: "This project has no .artifactize/ folder yet.", prompt: "Draft them.", run: null },
  ] : undefined));
  state.session = { ...session, target: null };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const card = await within(await screen.findByRole("group", { name: "Start with" })).findByRole<HTMLButtonElement>("button", { name: "Draft Artifact declarations" });
  expect(card.disabled).toBe(true);
  expect(card.title).toBe("Choose a model to send");
});

it("says in the conversation which MCP servers a session started without and that it has no Run references, and opens MCP settings", async () => {
  const { state } = backend();
  state.session = {
    ...session,
    mcp: {
      runReferencesAvailable: false,
      skipped: [
        { name: "docs-search", transport: "http", reason: "unsupportedTransport" },
        { name: "github", transport: "stdio", reason: "configuredPluginName" },
      ],
    },
  };
  const { app } = show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const log = within(await screen.findByRole("log", { name: "Conversation" }));
  const notice = await log.findByRole("group", { name: "MCP servers" });
  expect(within(notice).getAllByRole("status").map((line) => line.textContent)).toEqual([
    "No Run references in this session: the Artifactize MCP server was off when it started.",
    "Started without docs-search (the agent does not take HTTP servers), github (a Chat plugin has its name).",
  ]);
  await fireEvent.click(within(notice).getByRole("button", { name: "MCP settings" }));
  expect(app.settingsTab).toBe("mcp");
  expect(app.monitor.settings).toBe(true);
});

it("shows no MCP notice for a session that started with every server and its Run references", async () => {
  const { state } = backend();
  state.session = { ...session, mcp: { runReferencesAvailable: true, skipped: [] } };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const log = within(await screen.findByRole("log", { name: "Conversation" }));
  expect(log.queryByRole("group", { name: "MCP servers" })).toBeNull();
});

it("an ended turn that changed files says so in one line, which opens its changes with what would run, and a line comment goes to the composer", async () => {
  const changes = {
    summary: { files: 1, added: 1, removed: 1 },
    files: [{
      path: "checkout/total.ts", added: 1, removed: 1, truncated: false,
      hunks: [{ lines: [
        { kind: "kept", text: "export function total() {" },
        { kind: "removed", text: "  return sum;" },
        { kind: "added", text: "  return round(sum);" },
      ] }],
    }],
  };
  const sessionWide = { summary: { files: 2, added: 3, removed: 1 }, files: [...changes.files, { path: "README.md", added: 2, removed: 0, truncated: false, hunks: [{ lines: [{ kind: "added", text: "Rounded." }, { kind: "added", text: "Done." }] }] }] };
  const scanned = {
    branch: session.branchKey, scannedAt: Date.UTC(2026, 10, 21), declarations: 1, revision: 2, scan: { state: "scanned" }, checking: null, artifacts: 1,
    wouldRun: [{ node: "e:checkout/unit", artifact: "checkout", name: "unit", title: "The unit tests pass", profile: "runtime", reason: "Its inputs changed." }],
  };
  const { calls, state } = backendWith((cmd, args) => {
    if (cmd === "chat_changes") return (args.scope as { kind: string }).kind === "turn" ? changes : sessionWide;
    if (cmd === "current_scan") return scanned;
    return undefined;
  });
  state.turns = [
    { attachments: [], user: "Round the total.", blocks: [{ kind: "text", text: "Rounded." }], state: { kind: "completed" }, changes: changes.summary },
    { attachments: [], user: "Keep going.", blocks: [], state: { kind: "running" }, changes: { files: 1, added: 2, removed: 0 } },
  ];
  state.running = true;
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const log = await screen.findByRole("log", { name: "Conversation" });
  // Only the ended turn has its line; the running one says nothing yet.
  const line = await within(log).findByRole("button", { name: "Changed 1 file +1 −1" });
  expect(within(log).queryAllByRole("button", { name: /^Changed / })).toHaveLength(1);
  await fireEvent.click(line);
  const panel = await screen.findByRole("region", { name: "Changes" });
  await waitFor(() => expect(calls.find(({ cmd }) => cmd === "chat_changes")?.args).toMatchObject({ id: "chat-1", scope: { kind: "turn", at: 0 } }));
  await within(panel).findByText("checkout/total.ts");
  expect(panel.textContent).toContain("1 file +1 −1");
  expect(panel.textContent).toContain("Only the edits the agent reported are shown here");
  // What would run is the branch's Current, checked as Check all checks it.
  await waitFor(() => expect(calls.some(({ cmd }) => cmd === "current_scan")).toBe(true));
  const wouldRun = await within(panel).findByRole("list", { name: "Would run" });
  expect(wouldRun.textContent).toContain("checkout/unit");
  // The whole session's changes.
  await fireEvent.click(within(panel).getByRole("tab", { name: "This session" }));
  await within(panel).findByText("README.md");
  expect(panel.textContent).toContain("2 files +3 −1");
  // A comment on a line becomes the next message, in the composer, not sent.
  await fireEvent.click(within(panel).getByRole("button", { name: /^Comment on added line: +return round\(sum\);$/ }));
  const field = await within(panel).findByLabelText<HTMLTextAreaElement>("Comment on this line");
  await fireEvent.input(field, { target: { value: "Round half up." } });
  await fireEvent.click(within(panel).getByRole("button", { name: "Add to message" }));
  const composer = screen.getByLabelText<HTMLTextAreaElement>("Message");
  expect(composer.value).toBe("In checkout/total.ts, about this added line:\n>   return round(sum);\nRound half up.");
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
  await fireEvent.click(within(panel).getByRole("button", { name: "Close (Esc)" }));
  await waitFor(() => expect(screen.queryByRole("region", { name: "Changes" })).toBeNull());
});

it("a settled permission card folds to one line, its title and how it was settled, which a click unfolds", async () => {
  const { state } = backend();
  state.turns = [{
    attachments: [], user: "Patch it", state: { kind: "completed" },
    blocks: [{
      kind: "permission", permissionId: "perm-9", title: "Edit src/app.rs", toolKind: "edit", summary: "edit src/app.rs", detail: null,
      status: "delivered", selectedOptionId: "once", callId: "edit-9",
      content: [{ kind: "diff", diff: { path: "src/app.rs", oldText: "old line", newText: "new line", truncated: false } }],
      options: [{ optionId: "once", name: "Allow once", kind: "allow_once", persistsInAgentSettings: false }],
    }],
  }];
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const card = await screen.findByRole("region", { name: "Permission request: Edit src/app.rs" });
  const line = card.querySelector("summary")!;
  expect(line.textContent?.replace(/\s+/g, " ").trim()).toBe("Edit src/app.rs Chosen: Allow once");
  expect(within(card).queryAllByRole("button", { name: /Allow once/ })).toHaveLength(0);
  const details = card.querySelector("details")!;
  expect(details.open).toBe(false);
  await fireEvent.click(line);
  expect(details.open).toBe(true);
  expect(within(card).getByText("Edit ·", { exact: true })).toBeTruthy();
  expect(within(card).getByText("edit src/app.rs", { exact: true })).toBeTruthy();
  expect(within(card).getByLabelText("Diff for src/app.rs").textContent).toContain("new line");
});

it("asks an agent to commit with the branch's latest Run as evidence, warning while it is not GREEN, and to open a pull request only with a remote (J-CHAT-COMMIT)", async () => {
  const commit = "Commit the changes in this checkout with Git, citing the attached Artifactize Run run-9 as its evidence.";
  const pullRequest = "Open a pull request for this branch, citing the attached Artifactize Run run-9 as its evidence.";
  let offer: ChatCommitOffer = {
    run: { id: "run-9", state: "red", evals: 4, reused: 1, signedOff: [{ eval: "release/notes", reviewer: "bob", verdict: "green" }], waiting: ["release/signoff"] },
    warning: "The branch's latest Run ended RED.",
    commit,
    pullRequest: null,
  };
  const { calls, state } = backendWith((cmd) => (cmd === "chat_commit_offer" ? offer : undefined));
  state.session = { ...session, target: { engine: "acp", agent: "antigravity", config: [] } };
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  const composer = await within(main).findByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
  await fireEvent.input(composer, { target: { value: "and the tax line" } });
  async function ask() {
    await fireEvent.click(within(main).getByRole("button", { name: "Chat actions" }));
    await fireEvent.click(await screen.findByRole("menuitem", { name: "Commit with evidence…" }));
    return screen.findByRole("dialog", { name: "Commit with evidence" });
  }

  // A RED Run: its facts, a warning, and a button that says it goes ahead anyway; no remote, no pull request.
  let dialog = await ask();
  expect(calls.filter(({ cmd }) => cmd === "chat_commit_offer").at(-1)?.args).toEqual({ worktree: session.worktree });
  const facts = dialog.querySelector<HTMLElement>("dl[aria-label='Evidence']")!;
  expect([...facts.querySelectorAll("dt")].map((term) => term.textContent)).toEqual(["Run", "Reused", "Signed off", "Waiting"]);
  expect([...facts.querySelectorAll("dd")].map((value) => value.textContent?.replace(/\s+/g, " ").trim())).toEqual([
    "run-9 RED", "1 of 4 evals", "release/notes by bob GREEN", "release/signoff",
  ]);
  expect(within(dialog).getByRole("alert").textContent).toBe("The branch's latest Run ended RED.");
  expect(within(dialog).queryByRole("button", { name: /Open pull request/ })).toBeNull();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Commit anyway" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Commit with evidence" })).toBeNull());
  // The library's message goes with the Run attached as @ attaches one; the draft stays.
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_send").map(({ args }) => [args.text, args.attachments])).toEqual([
    [commit, [{ kind: "mention", mention: { kind: "run", id: "run-9" } }]],
  ]));
  expect(composer.value).toBe("and the tax line");

  // A GREEN Run in a checkout with a remote: no warning, and Open pull request beside Commit.
  state.running = false;
  state.turns = state.turns.map((turn) => ({ ...turn, state: { kind: "completed" } }));
  offer = { ...offer, run: { ...offer.run!, state: "green", waiting: [] }, warning: null, pullRequest };
  await emit("session-changed", { session: session.id });
  await waitFor(() => expect(within(main).queryByRole("button", { name: "Stop (Esc)" })).toBeNull());
  dialog = await ask();
  expect(within(dialog).queryByRole("alert")).toBeNull();
  expect(within(dialog).getByRole("button", { name: "Commit" })).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Open pull request" }));
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_send").at(-1)?.args.text).toBe(pullRequest));
});

it("keeps Commit with evidence open while the chosen target is being saved", async () => {
  const target: ChatTarget = { engine: "acp", agent: "antigravity", config: [] };
  const offer: ChatCommitOffer = { run: null, warning: null, commit: "Commit the changes.", pullRequest: null };
  let save!: (value: ChatSession) => void;
  const { calls, state } = backendWith((cmd) => {
    if (cmd === "chat_commit_offer") return offer;
    if (cmd === "chat_set_target") return new Promise<ChatSession>((resolve) => { save = resolve; });
  });
  state.session = { ...session, target };
  const { app } = show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  await fireEvent.click(await within(main).findByRole("button", { name: "Chat actions" }));
  await fireEvent.click(await screen.findByRole("menuitem", { name: "Commit with evidence…" }));
  const dialog = await screen.findByRole("dialog", { name: "Commit with evidence" });
  const selection = app.chat.setTarget(session.id, target);
  await waitFor(() => expect(save).toBeTypeOf("function"));
  const button = within(dialog).getByRole<HTMLButtonElement>("button", { name: "Commit" });
  await waitFor(() => expect(button.disabled).toBe(true));
  await fireEvent.submit(button.form!);
  expect(screen.getByRole("dialog", { name: "Commit with evidence" })).toBe(dialog);
  expect(calls.some(({ cmd }) => cmd === "chat_send")).toBe(false);
  save(state.session);
  await selection;
  await waitFor(() => expect(button.disabled).toBe(false));
  await fireEvent.click(button);
  await waitFor(() => expect(calls.filter(({ cmd }) => cmd === "chat_send").map(({ args }) => args.text)).toEqual([offer.commit]));
});

it("offers Commit with evidence only for an agent's session, and not while its turn runs", async () => {
  const { state } = backend();
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const main = screen.getByLabelText("Chat's main area");
  await within(main).findByRole("log", { name: "Conversation" });
  await fireEvent.click(within(main).getByRole("button", { name: "Chat actions" }));
  await screen.findByRole("menuitem", { name: "Rename…" });
  expect(screen.queryByRole("menuitem", { name: "Commit with evidence…" })).toBeNull();
  await fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  cleanup();
  state.session = { ...session, target: { engine: "acp", agent: "antigravity", config: [] }, activity: "running" };
  state.running = true;
  show();
  await fireEvent.click(await screen.findByRole("button", { name: /Fix checkout rounding/ }));
  const running = screen.getByLabelText("Chat's main area");
  await within(running).findByRole("button", { name: "Stop (Esc)" });
  await fireEvent.click(within(running).getByRole("button", { name: "Chat actions" }));
  const item = await screen.findByRole("menuitem", { name: "Commit with evidence…" });
  expect(item.getAttribute("aria-disabled")).toBe("true");
  expect(item.getAttribute("title")).toBe("Stop the running turn first");
});

it("updates the sidebar row from chat_open immediately when a turn ends and removes opened external agent chats without re-listing", async () => {
  const deferred: { list?: (sessions: ChatSession[]) => void } = {};
  let listCount = 0;
  const external: ChatAgentSessions = {
    sessions: [
      { agent: "claude", agentName: "Claude", id: "ext-1", title: "External thread", updatedAt: "2026-11-21T01:00:00Z" },
    ],
    trustRequired: [],
  };
  const runningSession: ChatSession = { ...session, activity: "running" };
  const completedSession: ChatSession = { ...session, activity: "idle", outcome: "completed" };
  let openedExternal = false;
  const { calls, state } = backendWith((cmd) => {
    if (cmd === "chat_list") {
      listCount += 1;
      if (listCount >= 2 && deferred.list === undefined) {
        return new Promise<ChatSession[]>((resolve) => {
          deferred.list = resolve;
        });
      }
      return [openedExternal ? completedSession : state.session];
    }
    if (cmd === "chat_branches") {
      return [{
        key: session.branchKey,
        name: "main",
        workspace: session.worktree,
        project: session.project,
      } satisfies ChatBranch];
    }
    if (cmd === "chat_agent_sessions") return external;
    if (cmd === "chat_open_agent_session") {
      openedExternal = true;
      return { kind: "opened", data: session.id };
    }
    return undefined;
  });
  state.session = runningSession;
  state.running = true;
  show();

  const pane = screen.getByLabelText("Chats");
  const row = await within(pane).findByRole("button", { name: /Fix checkout rounding/ });
  expect(row.getAttribute("aria-label") ?? row.textContent).toBeTruthy();
  await within(pane).findByText("External thread");
  await fireEvent.click(row);
  await screen.findByRole("button", { name: "Stop (Esc)" });

  // Turn completes and emits session-changed; chat_open returns idle while chat_list is still held.
  state.session = completedSession;
  state.running = false;
  await emit("session-changed", { session: session.id });
  await waitFor(() => expect(screen.queryByRole("button", { name: "Stop (Esc)" })).toBeNull());
  const updatedRow = within(pane).getByRole("button", { name: /Fix checkout rounding/ });
  expect(within(updatedRow).queryByText("Running")).toBeNull();
  deferred.list?.([completedSession]);

  // Opening an external agent chat removes its row without calling chat_agent_sessions again.
  const beforeAgentCalls = calls.filter(({ cmd }) => cmd === "chat_agent_sessions").length;
  await fireEvent.click(within(pane).getByRole("button", { name: /External thread/ }));
  await waitFor(() => expect(within(pane).queryByText("External thread")).toBeNull());
  expect(calls.filter(({ cmd }) => cmd === "chat_agent_sessions").length).toBe(beforeAgentCalls);
});

it.each([false, true])("moves an imported agent session out of the saved list without a redundant probe (concurrent refresh: %s)", async (refreshing) => {
  const imported = { id: session.id, agent: "antigravity", title: "Terminal release plan", agentName: "Antigravity", updatedAt: null };
  const another = { ...imported, id: "agent-other", title: "Another external conversation" };
  const listing: ChatAgentSessions = { sessions: [imported, another], trustRequired: [] };
  let opened: (reply: { kind: "opened"; data: string }) => void = () => {};
  const opening = new Promise<{ kind: "opened"; data: string }>((done) => (opened = done));
  let read: (listing: ChatAgentSessions) => void = () => {};
  const refreshReply = new Promise<ChatAgentSessions>((done) => (read = done));
  let listings = 0;
  backendWith((command) => {
    if (command === "chat_open_agent_session") return opening;
    if (command === "chat_agent_sessions") return ++listings > 1 && refreshing ? refreshReply : listing;
    return undefined;
  });
  const chat = new ChatModeState(commands, () => true);
  await chat.listAgentSessions(session.worktree);
  const importing = chat.openAgentSession(session.worktree, imported);
  const reloading = refreshing ? chat.listAgentSessions(session.worktree, true) : Promise.resolve();
  opened({ kind: "opened", data: imported.id });
  await importing;
  read(listing); // The explicit refresh, if any, read its inputs before the import settled.
  await reloading;
  expect(chat.selected).toBe(imported.id);
  expect(listings).toBe(refreshing ? 2 : 1);
  expect(chat.agentSessions.get(session.worktree)).toEqual({ ...listing, sessions: [another] });
});
