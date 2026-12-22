// Settings against a mocked command boundary: the Agents tab (the agents' CLI sign-ins, their
// Chat readiness, Registry consent and models, the API providers' key sources without values, saved keys and
// custom providers), the Team store tab (the GitHub sign-in's code, the account's teams, the
// team in use's members and its CI tokens, a new token shown once), the MCP tab (the built-in server per project, the person's servers with
// write-only secrets), the Review tab (the sign-off idle grace the next Runs take) and the Usage
// tab (what Chat and Agent evals cost, as the library sums them).
import { renderHosted } from "../test-host";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Settings from "./Settings.svelte";
import { AppState } from "../shell/app.svelte";
import type {
  AgentInfo,
  AgentStatus,
  ChatAgentCatalogEntry,
  ChatRegistryInstallSpec,
  CustomProvider,
  KeySource,
  NativeStart,
  AgentPrompt,
  ChatMcpEdit,
  ChatMcpServer,
  Provider,
  RemoteCiToken,
  RemoteMember,
  RemoteStatus,
  RemoteTeam,
  Share,
  UsageReport,
} from "../ipc/client";

const STORE = "https://api.artifactize.dev";
const CI_TOKEN = "azt_ci-secret-token";
const KEY = "sk-secret-provider-key";
const LOGIN_URL = "https://claude.example/oauth/authorize?code=true";
const DEVICE = "https://github.com/login/device";

/** The tests' clock: local noon of a fixed day, so a midnight never falls inside a test. */
const NOON = new Date(2026, 10, 14, 12).getTime();

const ALICE: RemoteMember = { id: "42", login: "alice", role: "owner" };
const BOB: RemoteMember = { id: "7", login: "bob", role: "member" };
const SHOP: RemoteTeam = { id: "t1", name: "shop", role: "owner" };

/** The store's status as the library reports it, signed in as alice or signed out. */
function storeStatus(signedIn: boolean, teams: RemoteTeam[], selected: RemoteTeam | null, share: Share = "summary", pushedToday = 5): RemoteStatus {
  return {
    state: "configured",
    url: STORE,
    share,
    tokenSource: signedIn ? "file" : "none",
    connection: signedIn
      ? {
        state: "signedIn", principal: "alice", scopes: ["read", "publish"],
        identity: { kind: "user", user: { id: ALICE.id, login: ALICE.login }, teams },
        selectedTeam: selected ? { id: selected.id, name: selected.name } : null,
      }
      : { state: "signedOut" },
    // The library reports the tally independently of the visible ledger window.
    pushedToday,
    pushes: [
      { at: NOON - 2 * 86400000, count: 9 },
      { at: NOON - 3600000, count: 2 },
      { at: NOON, count: 3 },
    ],
  };
}
const signedOut = storeStatus(false, [], null);
const signedIn = storeStatus(true, [SHOP], SHOP);

/** The built-in agents as the agent catalog lists them, a few of them. */
const AGENTS: AgentInfo[] = [
  {
    id: "claude",
    name: "Claude",
    program: "claude",
    keptBy: "Claude Code",
    supportsUpdate: true,
    installUrl: "https://docs.anthropic.com/en/docs/claude-code/setup",
    signIn: { kind: "commands" },
    chat: { kind: "bundled" },
    review: { kind: "harness", experimental: false },
  },
  {
    id: "codex",
    name: "Codex",
    program: "codex",
    keptBy: "Codex CLI",
    supportsUpdate: true,
    installUrl: "https://developers.openai.com/codex/cli",
    signIn: { kind: "commands" },
    chat: { kind: "bundled" },
    review: { kind: "harness", experimental: false },
  },
  {
    id: "antigravity",
    name: "Antigravity",
    program: "agy",
    keptBy: "Antigravity CLI",
    supportsUpdate: true,
    installUrl: "https://antigravity.google/",
    signIn: { kind: "acp" },
    chat: { kind: "native", command: "agy acp" },
    review: { kind: "harness", experimental: true },
  },
  {
    id: "opencode",
    name: "OpenCode",
    program: "opencode",
    keptBy: "OpenCode",
    supportsUpdate: true,
    installUrl: "https://opencode.ai/docs/",
    signIn: { kind: "terminal", command: "opencode auth login" },
    chat: { kind: "native", command: "opencode acp" },
    review: { kind: "chatOnly", reason: "artifactize has no reviewer harness for OpenCode." },
  },
];

const entry = (id: string, name: string, command: string): ChatAgentCatalogEntry => ({
  id,
  name,
  tier: "preset",
  command,
  args: [],
  env: {},
  secretEnvKeys: [],
  mcpStdio: true,
  canDisableProjectConfig: true,
  nativeSandboxNote: `Runs natively in the worktree via ${command}.`,
  loginAction: "",
  installHint: "",
  registry: null,
});

const REGISTRY_SPEC: ChatRegistryInstallSpec = {
  registryId: "fixture-acp",
  displayName: "Fixture ACP",
  exactVersion: "0.9.1",
  platform: "linux-x86_64",
  distributionKind: "npx",
  packageOrUrl: "@example/fixture-acp@0.9.1",
  args: [],
  envPairs: {},
  artifactSha256: "a".repeat(64),
  buildScriptsAllowed: false,
};

const CLI = (program: string) => ({ path: `/fixture/bin/${program}`, version: "2.1.0", requiredVersion: null, reviewNeeds: null });

type Calls = { cmd: string; args: Record<string, unknown> }[];

const usd = (amount: number) => ({ cost: [{ amount, currency: "USD" }] });
/** What the library sums for the Usage tab: Claude named a cost, pi none. */
const USAGE: UsageReport = {
  days: 30,
  today: "2026-11-14",
  chat: {
    kind: "read",
    usage: {
      today: "2026-11-14",
      agents: [{ name: "Claude", spent: usd(0.75) }, { name: "pi", spent: { cost: [] } }],
      projects: [{ name: "shop", spent: usd(0.75) }, { name: "docs", spent: { cost: [] } }],
      days: [
        {
          day: "2026-11-14",
          spent: usd(0.25),
          entries: [
            { agent: "Claude", project: "shop", spent: usd(0.25) },
            { agent: "pi", project: "docs", spent: { cost: [] } },
          ],
        },
        { day: "2026-11-13", spent: usd(0.5), entries: [{ agent: "Claude", project: "shop", spent: usd(0.5) }] },
      ],
    },
  },
  evals: {
    projects: [
      { project: "shop", spent: { runs: 2, tokens: 1234567 } },
      { project: "docs", spent: { runs: 1, tokens: null } },
    ],
    days: [
      {
        day: "2026-11-14",
        spent: { runs: 3, tokens: 1234567 },
        projects: [
          { project: "shop", spent: { runs: 2, tokens: 1234567 } },
          { project: "docs", spent: { runs: 1, tokens: null } },
        ],
      },
    ],
  },
};

function backend(
  options: {
    statuses?: Record<string, AgentStatus>;
    readStatus?: (id: string, stored: AgentStatus) => AgentStatus | Promise<AgentStatus>;
    prompt?: () => Promise<NativeStart<AgentPrompt, AgentStatus>>;
    wait?: () => Promise<AgentStatus>;
    /** Signed in to the team store from the start, in these teams with these members. */
    store?: { teams: RemoteTeam[]; members: Record<string, RemoteMember[]> };
    /** GitHub confirms a sign-in when this settles. */
    confirm?: () => Promise<void>;
    /** The Registry agent signs itself in over ACP, and is not signed in until it does. */
    acpSignIn?: boolean;
    usage?: UsageReport;
  } = {},
) {
  const calls: Calls = [];
  const statuses: Record<string, AgentStatus> = {
    claude: { ...CLI("claude"), state: "signedOut" },
    codex: { ...CLI("codex"), state: "signedIn", account: "a@example.com" },
    antigravity: { path: null, version: null, requiredVersion: null, reviewNeeds: null, state: "missing" },
    opencode: { path: null, version: null, requiredVersion: null, reviewNeeds: null, state: "missing" },
    ...options.statuses,
  };
  let installed: ChatAgentCatalogEntry | null = null;
  let acpSignedIn = false;
  // The team store as the library keeps it for alice: her teams, the one in use, each team's
  // members, the team in use's CI tokens and what was pushed today.
  let storeSignedIn = !!options.store;
  let teams: RemoteTeam[] = options.store?.teams ?? [];
  let selected: string | null = teams[0]?.id ?? null;
  const members: Record<string, RemoteMember[]> = { ...options.store?.members };
  let tokens: RemoteCiToken[] = [];
  let share: Share = "summary";
  let pushedToday = 5;
  const store = () => storeStatus(storeSignedIn, teams, teams.find((team) => team.id === selected) ?? null, share, pushedToday);
  const refuse = (text: string) => {
    throw { kind: "account", message: text };
  };
  let grace = 120;
  const environment = new Set(["openai"]);
  const saved = new Set<string>();
  const source = (provider: string): KeySource => (environment.has(provider) ? "environment" : saved.has(provider) ? "saved" : "absent");
  let custom: CustomProvider[] = [];
  // The MCP settings as the library keeps them: the built-in server's default and per-project
  // choices, and each server with its secrets, whose values never leave the library.
  let builtInDefault = true;
  const builtInProjects = new Map<string, boolean>();
  const mcpServers = new Map<string, { server: ChatMcpServer; secrets: Record<string, string> }>();
  const mcpSave = (old: string | null, edit: ChatMcpEdit): ChatMcpServer => {
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(edit.name)) {
      throw { kind: "invalid", message: "MCP server names must be 1–64 ASCII letters, digits, hyphens or underscores." };
    }
    if (old !== edit.name && mcpServers.has(edit.name)) throw { kind: "setting", message: "An MCP server already has that name." };
    const previous = old === null ? undefined : mcpServers.get(old);
    if (old !== null) mcpServers.delete(old);
    const secrets = previous && previous.server.transport.kind === edit.transport.kind ? { ...previous.secrets } : {};
    for (const [key, value] of Object.entries(edit.secrets ?? {})) {
      const name = edit.transport.kind === "stdio" ? key : key.toLowerCase();
      delete secrets[name];
      if (value !== null) secrets[name] = value;
    }
    const server: ChatMcpServer = { name: edit.name, enabled: edit.enabled, scope: edit.scope, transport: edit.transport, secretKeys: Object.keys(secrets).sort() };
    mcpServers.set(edit.name, { server, secrets });
    return server;
  };
  const VARIABLES: Record<string, string> = { openai: "OPENAI_API_KEY", anthropic: "ANTHROPIC_API_KEY", gemini: "GEMINI_API_KEY" };
  mockIPC((cmd, args) => {
    const payload = (args ?? {}) as Record<string, unknown>;
    calls.push({ cmd, args: payload });
    switch (cmd) {
      case "agents_catalog":
        return AGENTS;
      case "agent_status": {
        const id = payload.agent as string;
        return options.readStatus?.(id, statuses[id]) ?? statuses[id];
      }
      case "agent_login_start":
        if (payload.method === "browser") acpSignedIn = true;
        return 9;
      case "agent_login_prompt":
        return options.prompt?.() ?? { url: LOGIN_URL, byHand: true, signIn: 9 };
      case "agent_login_wait":
        return (options.wait?.() ?? Promise.resolve<AgentStatus>({ ...CLI("claude"), state: "signedIn", account: "me@example.com" })).then(
          (status) => (statuses[payload.agent as string] = status),
        );
      case "agent_logout":
        return (statuses[payload.agent as string] = { ...CLI(payload.agent as string), state: "signedOut" });
      case "chat_agent_registry_list":
        return [{ id: REGISTRY_SPEC.registryId, name: REGISTRY_SPEC.displayName, version: REGISTRY_SPEC.exactVersion, description: "", spec: REGISTRY_SPEC }];
      case "chat_agent_registry_install":
        installed = { ...entry(REGISTRY_SPEC.registryId, REGISTRY_SPEC.displayName, "fixture-acp"), tier: "registry", registry: REGISTRY_SPEC };
        return installed;
      case "providers_list":
        return {
          builtin: ["openai", "anthropic", "gemini"],
          aliasTargets: ["openai", "anthropic", "gemini"],
          keys: Object.keys(VARIABLES).map((provider) => ({
            provider: provider as Provider,
            variable: VARIABLES[provider],
            source: source(provider),
            saved: saved.has(provider),
          })),
          custom,
        };
      case "chat_agents_list":
        return [
          entry("claude", "Claude", "claude"),
          entry("codex", "Codex", "codex"),
          entry("antigravity", "Antigravity", "agy"),
          entry("opencode", "OpenCode", "opencode"),
          ...(installed ? [installed] : []),
        ];
      case "chat_trust_list":
        return [];
      case "chat_agent_probe": {
        const agent = payload.agent as string;
        if (agent === "opencode" || (agent === "antigravity" && statuses[agent].state === "missing")) return { kind: "missing", reason: `${agent} is not installed.` };
        if (agent === installed?.id && options.acpSignIn && !acpSignedIn) {
          return {
            kind: "notSetUp", executable: "/fixture/bin/fixture-acp", version: "0.9.1", reason: "Sign in to Fixture ACP.", loginAction: "",
            authMethods: [{ id: "browser", name: "Browser", description: "Opens the sign-in page" }],
          };
        }
        if (statuses[agent]?.state !== "signedIn" && agent !== installed?.id) {
          return { kind: "notSetUp", executable: null, version: null, reason: "Not signed in.", loginAction: "", authMethods: [] };
        }
        return {
          kind: "ready",
          executable: `/fixture/bin/${agent}`,
          version: "1.0.0",
          models: [
            { slug: "opus", displayName: "Opus", efforts: [], defaultEffort: null },
            { slug: "haiku", displayName: "Haiku", efforts: [], defaultEffort: null },
          ],
          configOptions: [],
        };
      }
      case "provider_key_save":
        saved.add(payload.provider as string);
        return null;
      case "provider_key_remove":
        saved.delete(payload.provider as string);
        return null;
      case "provider_custom_save": {
        const name = payload.name as string;
        // As the library refuses it: a provider needs a name.
        if (name === "") throw { kind: "invalid", message: "A custom provider needs a name." };
        const target = payload.target as CustomProvider["target"];
        const key = payload.key as { kind: string };
        const kept = custom.find((one) => one.name === name)?.target;
        const hasKey = key.kind === "set" || (key.kind === "keep" && kept?.kind === "endpoint" && !!kept.key);
        custom = [...custom.filter((one) => one.name !== name), { name, target: target.kind === "endpoint" ? { ...target, key: hasKey } : target }];
        return null;
      }
      case "provider_custom_remove":
        custom = custom.filter((one) => one.name !== payload.name);
        return null;
      case "chat_open_link":
      case "agent_login_paste":
      case "agent_login_cancel":
        return null;
      case "models_list":
        if (payload.provider === "claude") {
          return { kind: "models", models: [{ slug: "opus", displayName: "Opus", efforts: [], defaultEffort: null }, { slug: "sonnet", displayName: "Sonnet", efforts: [], defaultEffort: null }] };
        }
        if (payload.provider === "anthropic") return { kind: "failed", error: "The provider refused to list models." };
        return { kind: "models", models: [{ slug: "gpt-fake", displayName: "GPT Fake", efforts: [], defaultEffort: null }] };
      case "remote_status":
        return store();
      case "remote_login_start":
        share = payload.share as Share;
        return { signIn: 1, userCode: "WDJB-MJHT", verificationUri: DEVICE, interval: 5, expiresIn: 900 };
      case "remote_login_open":
      case "remote_login_cancel":
        return null;
      case "remote_login_poll":
        return (options.confirm?.() ?? Promise.resolve()).then(() => {
          storeSignedIn = true;
          return { kind: "signedIn", status: store() };
        });
      case "remote_logout":
        storeSignedIn = false;
        return store();
      case "remote_push":
        if (!payload.dryRun) pushedToday += 2;
        return { dryRun: payload.dryRun, pushed: 2, existing: 1, skipped: 0 };
      case "remote_team_create": {
        const team: RemoteTeam = { id: `t${teams.length + 2}`, name: payload.name as string, role: "owner" };
        teams = [...teams, team];
        members[team.id] = [ALICE];
        selected = team.id;
        return team;
      }
      case "remote_team_list":
        return teams;
      case "remote_team_use": {
        const team = teams.find((one) => one.id === payload.nameOrId || one.name === payload.nameOrId) ?? refuse("No such team.");
        selected = team.id;
        return team;
      }
      case "remote_team_delete":
        teams = teams.filter((team) => team.id !== payload.nameOrId);
        selected = teams.length === 1 ? teams[0].id : null;
        return null;
      case "remote_team_invite":
        return { code: "INV-SHOP-1", expiresAt: NOON + 7 * 86400000 };
      case "remote_team_join": {
        if (payload.code !== "INV-BLOG") refuse("This invite was already used or has expired.");
        const team: RemoteTeam = { id: "t9", name: "blog", role: "member" };
        teams = [...teams, team];
        members[team.id] = [{ ...BOB, role: "owner" }, { ...ALICE, role: "member" }];
        selected = team.id;
        return team;
      }
      case "remote_team_members":
        return members[selected ?? ""] ?? [];
      case "remote_team_role": {
        const list = members[selected ?? ""];
        members[selected ?? ""] = list.map((member) => (member.login === payload.login ? { ...member, role: payload.role as RemoteMember["role"] } : member));
        return members[selected ?? ""].find((member) => member.login === payload.login);
      }
      case "remote_team_remove":
        members[selected ?? ""] = members[selected ?? ""].filter((member) => member.login !== payload.login);
        return null;
      case "remote_team_leave":
        teams = teams.filter((team) => team.id !== selected);
        selected = null;
        return null;
      case "remote_token_add": {
        const scopes = payload.scopes as RemoteCiToken["scopes"];
        tokens = [...tokens, { name: payload.name as string, scopes, createdAt: NOON, lastUsedAt: null }];
        return { name: payload.name, scopes, token: CI_TOKEN };
      }
      case "remote_token_list":
        return tokens;
      case "remote_token_revoke":
        tokens = tokens.filter((token) => token.name !== payload.name);
        return null;
      case "usage_report":
        return options.usage ?? USAGE;
      case "chat_branches":
        return [
          { key: { kind: "branch", common: "/work/shop", branch: "main" }, project: "shop", name: "main", workspace: "/work/shop" },
          { key: { kind: "branch", common: "/work/shop", branch: "fix" }, project: "shop", name: "fix", workspace: "/work/shop/.worktrees/fix" },
          { key: { kind: "branch", common: "/work/blog", branch: "main" }, project: "blog", name: "main", workspace: "/work/blog" },
        ];
      case "chat_mcp_list": {
        const project = payload.project as string | null;
        const enabled = (project !== null ? builtInProjects.get(project) : undefined) ?? builtInDefault;
        return {
          builtIn: {
            name: "artifactize",
            enabled,
            enabledByDefault: builtInDefault,
            projectOverrides: [...builtInProjects].map(([root, on]) => ({ root, enabled: on })),
            runReferencesAvailable: enabled,
          },
          servers: [...mcpServers.values()].map(({ server }) => server),
        };
      }
      case "chat_mcp_set_builtin_enabled": {
        const project = payload.project as string | null;
        const enabled = payload.enabled as boolean | null;
        if (project === null) builtInDefault = enabled ?? builtInDefault;
        else if (enabled === null) builtInProjects.delete(project);
        else builtInProjects.set(project, enabled);
        return null;
      }
      case "chat_mcp_add":
        return mcpSave(null, payload.server as ChatMcpEdit);
      case "chat_mcp_edit":
        return mcpSave(payload.name as string, payload.server as ChatMcpEdit);
      case "chat_mcp_set_enabled": {
        const saved = mcpServers.get(payload.name as string);
        if (!saved) throw { kind: "invalid", message: "That MCP server no longer exists." };
        saved.server = { ...saved.server, enabled: payload.enabled as boolean };
        return saved.server;
      }
      case "chat_mcp_remove":
        return mcpServers.delete(payload.name as string);
      case "chat_mcp_capabilities":
        // Codex said it takes stdio and SSE servers; Claude has not said yet.
        return payload.agent === "codex" ? { stdio: true, http: false, sse: true } : null;
      case "signoff_grace":
        return { seconds: grace, maxSeconds: 86400 };
      case "signoff_grace_set": {
        // The library's own refusal, as the IPC returns it.
        const seconds = payload.seconds as number;
        if (!Number.isInteger(seconds) || seconds < 0 || seconds > 86400) {
          throw { kind: "setting", message: "The sign-off idle grace must be whole seconds, at most 86400." };
        }
        grace = seconds;
        return { seconds: grace, maxSeconds: 86400 };
      }
      default:
        return null;
    }
  });
  return calls;
}

/** The list at the Agents tab's left. */
const list = () => screen.getByRole("navigation", { name: "Agents and API providers" });
/** A list row's text: its name and what it can do, each off one bracketed. */
function rowText(name: string): string {
  const row = within(list())
    .getAllByRole("button")
    .find((button) => button.querySelector(".label")?.textContent === name);
  if (!row) throw new Error(`No row ${name}`);
  const caps = [...row.querySelectorAll(".caps > span")].map((cap) => (cap.classList.contains("off") ? `(${cap.textContent})` : cap.textContent));
  return [row.querySelector(".dot")?.getAttribute("aria-label"), name, ...caps].join(" ");
}
/** The chosen setup's fact named `term`. */
function fact(term: string): string | null | undefined {
  const terms = [...document.querySelectorAll(".setup dl.facts dt")];
  return terms.find((dt) => dt.textContent === term)?.nextElementSibling?.textContent;
}
const choose = async (name: string) =>
  fireEvent.click(
    await waitFor(() => {
      const row = within(list())
        .getAllByRole("button")
        .find((button) => (button.querySelector(".label")?.textContent ?? button.textContent) === name);
      if (!row) throw new Error(`No row ${name}`);
      return row;
    }),
  );

beforeEach(() => {
  // Only the date is frozen: the timers the tests wait with keep running.
  vi.useFakeTimers({ toFake: ["Date"], now: NOON });
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  clearMocks();
});

describe("Settings", () => {
  it("opens on Agents: one list of agents and API providers, each with its connection and what it can do", async () => {
    backend();
    renderHosted(Settings, { active: true });
    expect(screen.getByRole("tab", { name: "Agents" }).getAttribute("aria-selected")).toBe("true");
    expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual(["Agents", "MCP", "Usage", "Review", "Notifications", "Schedules", "Team store"]);
    // Codex already signed in: Chat and Review are both ready.
    await waitFor(() => expect(rowText("Codex")).toBe("Connected Codex Chat Review"));
    expect(rowText("Claude")).toBe("Not connected Claude (Chat) (Review)");
    // A Chat-only agent shows no Review at all.
    expect(rowText("OpenCode")).toBe("Not connected OpenCode (Chat)");
    expect(rowText("OpenAI")).toBe("Connected OpenAI Chat Review");
    expect(rowText("Gemini API")).toBe("Not connected Gemini API (Chat) (Review)");
    const groups = within(list()).getAllByRole("list");
    expect(groups.map((group) => group.getAttribute("aria-labelledby"))).toEqual(["agents-group", "providers-group"]);
    expect(within(groups[0]).getAllByRole("button").at(-2)?.textContent).toBe("Add from Registry");
    expect(within(groups[0]).getAllByRole("button").at(-1)?.textContent).toBe("Custom agent");
    expect(within(groups[1]).getAllByRole("button").at(-1)?.textContent).toBe("Custom provider");
    // Signed out of the team store: the button that signs in, and nothing said about the normal state.
    await fireEvent.click(screen.getByRole("tab", { name: "Team store" }));
    await screen.findByRole("button", { name: "Sign in with GitHub" });
    expect(screen.queryByTestId("remote-status")).toBeNull();
  });

  it("shows an agent's CLI sign-in and setup facts, and signs it in by hand, then out", async () => {
    let finish: (status: AgentStatus) => void = () => {};
    const calls = backend({ wait: () => new Promise((done) => (finish = done)) });
    renderHosted(Settings, { active: true });
    await choose("Claude");
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Not signed in"));
    expect([...document.querySelectorAll(".setup dl.facts dt")].map((term) => term.textContent)).toEqual([
      "CLI",
      "Login kept by",
      "Chat",
      "Review",
      "Isolation",
    ]);
    expect(fact("CLI")).toBe("/fixture/bin/claude · 2.1.0");
    expect(fact("Login kept by")).toBe("Claude Code");
    expect(fact("Chat")).toBe("ACP · built into artifactize");
    expect(fact("Review")).toBe("artifactize harness");
    expect(screen.queryByLabelText("API key")).toBeNull();

    await fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Signing in"));
    expect(rowText("Claude")).toMatch(/^Signing in Claude/);
    expect(screen.getByRole("button", { name: "Cancel sign-in" })).toBeTruthy();
    // The browser opens on the URL the CLI printed; finishing by hand is folded.
    await waitFor(() => expect(calls.find((call) => call.cmd === "chat_open_link")?.args).toEqual({ url: LOGIN_URL }));
    expect(screen.queryByText(LOGIN_URL)).toBeNull();
    await fireEvent.click(screen.getByRole("button", { name: "Finish by hand" }));
    await screen.findByText(LOGIN_URL);
    await fireEvent.input(screen.getByLabelText("Sign-in code"), { target: { value: " code-123 " } });
    await fireEvent.click(screen.getByRole("button", { name: "Finish sign-in" }));
    expect(calls.find((call) => call.cmd === "agent_login_paste")?.args).toEqual({ signIn: 9, code: "code-123" });
    finish({ ...CLI("claude"), state: "signedIn", account: "me@example.com" });
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Signed in"));
    expect(fact("Account")).toBe("me@example.com");
    await waitFor(() => expect(rowText("Claude")).toBe("Connected Claude Chat Review"));
    expect(screen.queryByRole("button", { name: "Install" })).toBeNull();

    await fireEvent.click(screen.getByRole("button", { name: "Sign out" }));
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Not signed in"));
    expect(calls.find((call) => call.cmd === "agent_logout")?.args).toEqual({ agent: "claude" });
  });

  it("reports a cancelled sign-in and waits for the CLI before offering to sign in again", async () => {
    let fail: (error: unknown) => void = () => {};
    let held: Promise<AgentStatus> | undefined;
    const calls = backend({
      wait: () => new Promise((_, reject) => (fail = reject)),
      readStatus: (id, stored) => id === "claude" && held ? held : stored,
    });
    renderHosted(Settings, { active: true });
    await choose("Claude");
    await fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(calls.some((call) => call.cmd === "agent_login_wait")).toBe(true));
    await fireEvent.click(await screen.findByRole("button", { name: "Cancel sign-in" }));
    expect(calls.find((call) => call.cmd === "agent_login_cancel")?.args).toEqual({ signIn: 9 });
    let checked: (status: AgentStatus) => void = () => {};
    held = new Promise((done) => (checked = done));
    fail({ kind: "account", message: "Claude sign-in was cancelled." });
    expect((await screen.findByText("Claude sign-in was cancelled.")).classList.contains("error")).toBe(true);
    expect(screen.getByTestId("agent-state").textContent).toBe("Checking sign-in…");
    expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();
    checked({ ...CLI("claude"), state: "signedOut" });
    await waitFor(() => expect(screen.getByRole("button", { name: "Sign in" }).hasAttribute("disabled")).toBe(false));
    expect(screen.getByTestId("agent-state").textContent).toBe("Not signed in");
  });

  it("marks an experimental Review, and keeps Chat ready while the CLI is too old for Review alone", async () => {
    const signedIn = (version: string, reviewNeeds: string | null): AgentStatus => ({ ...CLI("agy"), version, reviewNeeds, state: "signedIn", account: null });
    let status = signedIn("1.5.14", "1.6.2");
    backend({ readStatus: (id, stored) => (id === "antigravity" ? status : stored) });
    renderHosted(Settings, { active: true });
    await choose("Antigravity");
    await waitFor(() => expect(rowText("Antigravity")).toBe("Connected Antigravity Chat (Review)"));
    expect(screen.getByTestId("agent-state").textContent).toBe("Signed in");
    expect(fact("Review")).toBe("artifactize harness · experimental; needs 1.6.2");
    status = signedIn("1.6.2", null);
    await fireEvent.click(screen.getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(rowText("Antigravity")).toBe("Connected Antigravity Chat Review"));
    expect(fact("Review")).toBe("artifactize harness · experimental");
  });

  it("points a missing CLI to its install page and a terminal-only sign-in to its command", async () => {
    const calls = backend({ statuses: { opencode: { ...CLI("opencode"), state: "signedOut" } } });
    renderHosted(Settings, { active: true });
    await choose("OpenCode");
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Not signed in"));
    expect(fact("Chat")).toBe("ACP · opencode acp");
    expect(fact("Review")).toBe("Chat only. artifactize has no reviewer harness for OpenCode.");
    await fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await screen.findByText("OpenCode signs in in its own terminal: run opencode auth login there, then Check again.");
    expect(calls.some((call) => call.cmd === "agent_login_start")).toBe(false);

    cleanup();
    const missing = backend();
    renderHosted(Settings, { active: true });
    await choose("OpenCode");
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Not installed"));
    expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();
    await fireEvent.click(screen.getByRole("button", { name: "How to install" }));
    expect(missing.find((call) => call.cmd === "chat_open_link")?.args).toEqual({ url: "https://opencode.ai/docs/" });
  });

  it("still installs a Registry agent only after consent to the pinned spec", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await choose("Add from Registry");
    await fireEvent.click(await screen.findByRole("button", { name: /Fixture ACP/ }));
    await fireEvent.click(screen.getByRole("button", { name: "Install" }));
    const dialog = await screen.findByRole("dialog", { name: "Install the agent from the Registry" });
    expect(within(dialog).getByText("a".repeat(64))).toBeTruthy();
    expect(calls.some((call) => call.cmd === "chat_agent_registry_install")).toBe(false);
    const scripts = within(dialog).getByRole<HTMLInputElement>("checkbox", { name: /Allow package build scripts/ });
    expect(scripts.checked).toBe(false);
    await fireEvent.click(scripts);
    await fireEvent.click(within(dialog).getByRole("button", { name: "Install" }));
    await waitFor(() => expect(calls.find((call) => call.cmd === "chat_agent_registry_install")?.args).toEqual({
      spec: { ...REGISTRY_SPEC, buildScriptsAllowed: true },
    }));
    await waitFor(() => expect(rowText("Fixture ACP")).toBe("Connected Fixture ACP Chat"));
  });

  it("signs a Registry agent in with the way it offers over ACP, then reads its Chat again", async () => {
    const calls = backend({ acpSignIn: true, prompt: async () => ({ path: null, version: null, requiredVersion: null, reviewNeeds: null, state: "signedIn", account: null }) });
    renderHosted(Settings, { active: true });
    await choose("Add from Registry");
    await fireEvent.click(await screen.findByRole("button", { name: /Fixture ACP/ }));
    await fireEvent.click(screen.getByRole("button", { name: "Install" }));
    const dialog = await screen.findByRole("dialog", { name: "Install the agent from the Registry" });
    await fireEvent.click(within(dialog).getByRole("button", { name: "Install" }));
    await choose("Fixture ACP");
    await waitFor(() => expect(fact("Chat")).toBe("Sign in to Fixture ACP."));
    await fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(calls.find((call) => call.cmd === "agent_login_start")?.args).toEqual({ agent: "fixture-acp", method: "browser" }));
    await waitFor(() => expect(rowText("Fixture ACP")).toBe("Connected Fixture ACP Chat"));
    expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();
  });

  it("lists an agent's models with what each serves: Chat from its ACP probe, Review from the library", async () => {
    const calls = backend({ statuses: { claude: { ...CLI("claude"), state: "signedIn", account: null } } });
    renderHosted(Settings, { active: true });
    await choose("Claude");
    await fireEvent.click(await screen.findByRole("button", { name: "List models" }));
    const models = await screen.findByRole("list", { name: "Models" });
    expect([...models.querySelectorAll("li")].map((row) => row.textContent)).toEqual([
      "OpusopusChat · Review",
      "HaikuhaikuChat",
      "SonnetsonnetReview",
    ]);
    expect(calls.filter((call) => call.cmd === "models_list").at(-1)?.args).toEqual({ provider: "claude" });

    // Not signed in, the list says so and asks nothing.
    await choose("OpenCode");
    expect(screen.queryByRole("list", { name: "Models" })).toBeNull();
    await fireEvent.click(screen.getByRole("button", { name: "List models" }));
    await screen.findByText("OpenCode is not signed in.");
  });

  it("shows where each API key comes from, never a value, and saves a pasted key without keeping it", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await choose("OpenAI");
    await waitFor(() => expect(screen.getByTestId("key-openai").textContent?.trim()).toBe("set from the environment (OPENAI_API_KEY)"));
    expect(screen.getByTestId("provider-state").textContent).toBe("Key set");
    expect(fact("Chat")).toBe("direct · artifactize tools");
    expect(fact("Review")).toBe("artifactize harness");
    await choose("Gemini API");
    expect(screen.getByTestId("provider-state").textContent).toBe("No key");
    const field = screen.getByLabelText<HTMLInputElement>("API key");
    expect(field.type).toBe("password");
    await fireEvent.input(field, { target: { value: KEY } });
    await fireEvent.click(screen.getByRole("button", { name: "Save key" }));
    expect(field.value).toBe("");
    await waitFor(() => expect(screen.getByTestId("key-gemini").textContent?.trim()).toBe("saved here"));
    expect(calls.find((call) => call.cmd === "provider_key_save")?.args).toEqual({ provider: "gemini", key: KEY });
    expect(document.body.innerHTML).not.toContain(KEY);
    await fireEvent.click(screen.getByRole("button", { name: "Remove saved key" }));
    await waitFor(() => expect(screen.getByTestId("key-gemini").textContent?.trim()).toBe("not set"));
  });

  it("keeps a set variable first, still showing and removing a key saved beside it", async () => {
    backend();
    renderHosted(Settings, { active: true });
    await choose("OpenAI");
    await waitFor(() => expect(screen.getByTestId("key-openai").textContent?.trim()).toBe("set from the environment (OPENAI_API_KEY)"));
    expect(screen.queryByRole("button", { name: "Remove saved key" })).toBeNull();
    await fireEvent.input(screen.getByLabelText<HTMLInputElement>("API key"), { target: { value: KEY } });
    await fireEvent.click(screen.getByRole("button", { name: "Save key" }));
    await waitFor(() =>
      expect(screen.getByTestId("key-openai").textContent?.trim()).toBe("set from the environment (OPENAI_API_KEY); a key is also saved here"),
    );
    await fireEvent.click(screen.getByRole("button", { name: "Remove saved key" }));
    await waitFor(() => expect(screen.getByTestId("key-openai").textContent?.trim()).toBe("set from the environment (OPENAI_API_KEY)"));
  });

  it("adds custom providers by name, keeps a saved endpoint key, lists their models and removes them", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await choose("Custom provider");
    await fireEvent.input(screen.getByLabelText("Name"), { target: { value: "local" } });
    await fireEvent.input(screen.getByLabelText("Base URL"), { target: { value: "http://localhost:11434/v1" } });
    const key = screen.getByLabelText<HTMLInputElement>("Key");
    await fireEvent.input(key, { target: { value: KEY } });
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    // Saved, it is listed by its name and its form shows what was saved.
    await waitFor(() => expect(rowText("local")).toBe("Connected local Chat Review"));
    expect(key.value).toBe("");
    expect(calls.find((call) => call.cmd === "provider_custom_save")?.args).toEqual({
      name: "local",
      target: { kind: "endpoint", api: "openaiChat", url: "http://localhost:11434/v1" },
      key: { kind: "set", key: KEY },
    });
    expect(document.body.innerHTML).not.toContain(KEY);
    // Saved again with an empty key field, the saved key is kept.
    await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>("Key").placeholder).toBe("Saved; type to replace"));
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(calls.filter((call) => call.cmd === "provider_custom_save")).toHaveLength(2));
    expect(calls.filter((call) => call.cmd === "provider_custom_save")[1].args.key).toEqual({ kind: "keep" });
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false));

    await choose("Custom provider");
    await fireEvent.input(screen.getByLabelText("Name"), { target: { value: "work" } });
    await fireEvent.click(screen.getByLabelText("alias of an API provider"));
    // Only API providers can be aliased: an agent runs through its own CLI.
    expect([...screen.getByLabelText<HTMLSelectElement>("Provider").options].map((option) => option.textContent)).toEqual(["OpenAI", "Anthropic", "Gemini API"]);
    await fireEvent.change(screen.getByLabelText("Provider"), { target: { value: "openai" } });
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(rowText("work")).toBe("Connected work Chat Review"));
    expect(calls.filter((call) => call.cmd === "provider_custom_save").at(-1)?.args).toEqual({
      name: "work",
      target: { kind: "alias", provider: "openai" },
      key: { kind: "none" },
    });

    await fireEvent.click(await screen.findByRole("button", { name: "List models" }));
    const models = await screen.findByRole("list", { name: "Models" });
    expect(models.textContent).toBe("GPT Fakegpt-fakeChat · Review");
    expect(calls.filter((call) => call.cmd === "models_list").at(-1)?.args).toEqual({ provider: "work" });

    await choose("local");
    await fireEvent.click(screen.getByRole("button", { name: "Remove provider" }));
    await waitFor(() => expect(list().textContent).not.toContain("local"));
  });

  it("asks the library to save a custom provider without a name, and shows its refusal", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await choose("Custom provider");
    await fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByText("A custom provider needs a name.");
    expect(calls.filter((call) => call.cmd === "provider_custom_save").map((call) => call.args.name)).toEqual([""]);
  });

  it("lists models and shows the library's error for a provider that refuses", async () => {
    backend();
    renderHosted(Settings, { active: true });
    await choose("OpenAI");
    await fireEvent.click(screen.getByRole("button", { name: "List models" }));
    await screen.findByText("GPT Fake");
    await choose("Anthropic");
    expect(screen.queryByText("GPT Fake")).toBeNull();
    await fireEvent.click(screen.getByRole("button", { name: "List models" }));
    await screen.findByText("The provider refused to list models.");
  });

  it("pins the built-in MCP server first, on or off per project, and says a project without it has no Run references", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await fireEvent.click(screen.getByRole("tab", { name: "MCP" }));
    expect(screen.getByText(/^Changes apply from the next session/)).toBeTruthy();
    const builtIn = await screen.findByRole("region", { name: /^Artifactize/ });
    const sections = [...document.querySelectorAll("#settings-panel-mcp section > h2")].map((heading) => heading.textContent);
    expect(sections).toEqual(["Artifactize Built in", "Servers"]);
    const on = within(builtIn).getByRole<HTMLInputElement>("checkbox", { name: "Give Chat's agents the Artifactize MCP server" });
    expect(on.checked).toBe(true);
    expect(screen.getByText("No MCP servers.")).toBeTruthy();
    // Each project Chat knows once, by its main checkout.
    const project = within(builtIn).getByLabelText<HTMLSelectElement>("For");
    expect([...project.options].map((option) => option.text)).toEqual(["Every project", "blog", "shop"]);
    await fireEvent.change(project, { target: { value: "/work/shop" } });
    await waitFor(() => expect(calls.filter((call) => call.cmd === "chat_mcp_list").at(-1)?.args).toEqual({ project: "/work/shop" }));
    await fireEvent.click(on);
    await waitFor(() => expect(calls.filter((call) => call.cmd === "chat_mcp_set_builtin_enabled").at(-1)?.args).toEqual({ project: "/work/shop", enabled: false }));
    expect((await screen.findByTestId("mcp-no-runs")).textContent).toMatch(/^New Chat sessions in shop will have no Run references/);
    expect(on.checked).toBe(false);
    // Off for shop alone: the default stays on, and shop can take it back.
    await fireEvent.click(within(builtIn).getByRole("button", { name: "Use the default (on)" }));
    await waitFor(() => expect(calls.filter((call) => call.cmd === "chat_mcp_set_builtin_enabled").at(-1)?.args).toEqual({ project: "/work/shop", enabled: null }));
    await waitFor(() => expect(screen.queryByTestId("mcp-no-runs")).toBeNull());
    expect(on.checked).toBe(true);
  });

  it("adds, edits, turns off and removes an MCP server, its secrets write-only, saying what the library refuses and what the agent does not take", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await fireEvent.click(screen.getByRole("tab", { name: "MCP" }));
    await fireEvent.click(await screen.findByRole("button", { name: "Add server" }));
    const form = screen.getByRole("form", { name: "MCP server" });
    // Codex is the first agent ready for Chat: it said it takes no HTTP servers.
    await waitFor(() => expect(within(form).getByLabelText<HTMLSelectElement>("Agent").value).toBe("codex"));
    await waitFor(() => expect(screen.getByTestId("mcp-accepts").textContent).toBe("Takes stdio, SSE"));
    expect(within(form).getByRole<HTMLInputElement>("radio", { name: "HTTP" }).disabled).toBe(true);
    expect(screen.getByTestId("mcp-refused-http").textContent).toBe("Codex does not take HTTP servers: sessions with it start without them.");
    // Claude has not said: every transport stays available.
    await fireEvent.change(within(form).getByLabelText("Agent"), { target: { value: "claude" } });
    await waitFor(() => expect(screen.getByTestId("mcp-accepts").textContent).toBe("Takes stdio; HTTP and SSE not known yet"));
    expect(within(form).getByRole<HTMLInputElement>("radio", { name: "HTTP" }).disabled).toBe(false);
    // The library's own refusal, in its words.
    await fireEvent.input(within(form).getByLabelText("Name"), { target: { value: "docs search" } });
    await fireEvent.click(within(form).getByRole("radio", { name: "HTTP" }));
    await fireEvent.input(within(form).getByLabelText("URL"), { target: { value: "https://mcp.example.com/mcp" } });
    await fireEvent.click(within(form).getByRole("button", { name: "Add header" }));
    await fireEvent.input(within(form).getByLabelText("Header"), { target: { value: "Authorization" } });
    await fireEvent.input(within(form).getByLabelText("Value of Authorization"), { target: { value: "Bearer secret-mcp-token" } });
    await fireEvent.click(within(form).getByRole("button", { name: "Save" }));
    expect((await screen.findByRole("alert")).textContent).toBe("MCP server names must be 1–64 ASCII letters, digits, hyphens or underscores.");
    // A submitted value leaves the form, refused or not.
    expect(within(form).getByLabelText<HTMLInputElement>("Value of Authorization").value).toBe("");
    await fireEvent.input(within(form).getByLabelText("Name"), { target: { value: "docs-search" } });
    await fireEvent.input(within(form).getByLabelText("Value of Authorization"), { target: { value: "Bearer secret-mcp-token" } });
    await fireEvent.click(within(form).getByRole("radio", { name: "Chosen projects" }));
    await fireEvent.click(within(form).getByRole("checkbox", { name: "shop" }));
    await fireEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(calls.filter((call) => call.cmd === "chat_mcp_add").at(-1)?.args).toEqual({
        server: {
          name: "docs-search",
          enabled: true,
          scope: { kind: "projects", roots: ["/work/shop"] },
          transport: { kind: "http", url: "https://mcp.example.com/mcp" },
          secrets: { Authorization: "Bearer secret-mcp-token" },
        },
      }),
    );
    const listed = await screen.findByRole("list", { name: "MCP servers" });
    const row = within(listed).getByRole("listitem");
    expect([...row.querySelectorAll("span")].map((span) => span.textContent)).toEqual(["docs-search", "HTTP", "https://mcp.example.com/mcp", "shop"]);
    expect(screen.queryByRole("form", { name: "MCP server" })).toBeNull();
    expect(document.body.innerHTML).not.toContain("secret-mcp-token");
    // Edit: the saved header by its name alone; removing it sends the removal only.
    await fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
    const editing = screen.getByRole("form", { name: "MCP server" });
    const agent = within(editing).getByLabelText<HTMLSelectElement>("Agent");
    expect(agent.value).toBe("claude");
    await fireEvent.change(agent, { target: { value: "codex" } });
    await waitFor(() => expect(screen.getByTestId("mcp-accepts").textContent).toBe("Takes stdio, SSE"));
    expect(agent.value).toBe("codex");
    expect(within(editing).getByLabelText<HTMLInputElement>("Name").value).toBe("docs-search");
    expect(within(editing).getByText("authorization")).toBeTruthy();
    expect(within(editing).getByLabelText<HTMLInputElement>("Value of authorization").placeholder).toBe("Saved; type to replace");
    await fireEvent.click(within(editing).getByRole("button", { name: "Remove" }));
    await fireEvent.click(within(editing).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(calls.filter((call) => call.cmd === "chat_mcp_edit").at(-1)?.args).toMatchObject({ name: "docs-search", server: { secrets: { authorization: null } } }),
    );
    // Its switch turns it off for the sessions started from now on.
    const off = await screen.findByRole<HTMLInputElement>("checkbox", { name: "docs-search on" });
    expect(off.checked).toBe(true);
    await fireEvent.click(off);
    await waitFor(() => expect(calls.filter((call) => call.cmd === "chat_mcp_set_enabled").at(-1)?.args).toEqual({ name: "docs-search", enabled: false }));
    await waitFor(() => expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "docs-search on" }).checked).toBe(false));
    // Remove asks first; Cancel keeps it.
    await fireEvent.click(screen.getByRole("button", { name: "Remove…" }));
    let dialog = await screen.findByRole("dialog", { name: "Remove MCP server" });
    expect(within(dialog).getByText("docs-search")).toBeTruthy();
    await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Remove MCP server" })).toBeNull());
    expect(calls.some((call) => call.cmd === "chat_mcp_remove")).toBe(false);
    await fireEvent.click(screen.getByRole("button", { name: "Remove…" }));
    dialog = await screen.findByRole("dialog", { name: "Remove MCP server" });
    await fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(calls.filter((call) => call.cmd === "chat_mcp_remove").at(-1)?.args).toEqual({ name: "docs-search" }));
    await screen.findByText("No MCP servers.");
  });

  it("shows the sign-off idle grace in force in its seconds field and saves a new one for later Runs", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await fireEvent.click(screen.getByRole("tab", { name: "Review" }));
    const seconds = await screen.findByLabelText<HTMLInputElement>("Seconds");
    await waitFor(() => expect(seconds.value).toBe("120"));
    const save = screen.getByRole("button", { name: "Save" });
    // Unchanged, nothing can be saved; past the library's bound, the field keeps it from Save.
    expect(save.hasAttribute("disabled")).toBe(true);
    await fireEvent.input(seconds, { target: { value: "90000" } });
    await fireEvent.click(save);
    expect(calls.some((call) => call.cmd === "signoff_grace_set")).toBe(false);
    await fireEvent.input(seconds, { target: { value: "300" } });
    await fireEvent.click(save);
    await waitFor(() => expect(calls.filter((call) => call.cmd === "signoff_grace_set").at(-1)?.args).toEqual({ seconds: 300 }));
    // Saved: the field holds the new grace, and nothing is said about it.
    const graceSection = screen.getByRole("region", { name: "Sign-off idle grace" });
    await waitFor(() => expect(graceSection.getAttribute("aria-busy")).toBe("false"));
    expect(save.hasAttribute("disabled")).toBe(true);
    expect(seconds.value).toBe("300");
    expect(screen.queryByRole("status")).toBeNull();
    await fireEvent.input(seconds, { target: { value: "0" } });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    await fireEvent.click(save);
    await waitFor(() => expect(calls.filter((call) => call.cmd === "signoff_grace_set").at(-1)?.args).toEqual({ seconds: 0 }));
  });

  it("shows what Chat cost per agent, project and day apart from the tokens Agent evals spent, — where no cost was reported", async () => {
    const calls = backend();
    renderHosted(Settings, { active: true });
    await fireEvent.click(screen.getByRole("tab", { name: "Usage" }));
    const rows = async (name: string) =>
      [...(await screen.findByRole("table", { name })).querySelectorAll("tbody tr")].map((row) =>
        [...row.querySelectorAll("td")].map((cell) => cell.textContent),
      );
    expect(await rows("Chat cost by agent")).toEqual([["Claude", "$0.75"], ["pi", "—"]]);
    expect(await rows("Chat cost by project")).toEqual([["shop", "$0.75"], ["docs", "—"]]);
    expect(await rows("Chat cost by day")).toEqual([
      ["Today", "Claude", "shop", "$0.25"],
      ["", "pi", "docs", "—"],
      ["Fri, Nov 13", "Claude", "shop", "$0.50"],
    ]);
    expect(await rows("Agent eval tokens by project")).toEqual([["shop", "2", "1,234,567"], ["docs", "1", "—"]]);
    expect(await rows("Agent eval tokens by day")).toEqual([
      ["Today", "shop", "2", "1,234,567"],
      ["", "docs", "1", "—"],
    ]);
    expect(calls.filter((call) => call.cmd === "usage_report")).toHaveLength(1);
  });

  it("says why Chat's usage could not be read and still shows the Agent evals'", async () => {
    backend({ usage: { ...USAGE, chat: { kind: "failed", message: "Update the Chat daemon on the host to show what Chat cost." } } });
    renderHosted(Settings, { active: true });
    await fireEvent.click(screen.getByRole("tab", { name: "Usage" }));
    expect((await screen.findByRole("alert")).textContent).toBe("Update the Chat daemon on the host to show what Chat cost.");
    expect(screen.queryByRole("table", { name: "Chat cost by agent" })).toBeNull();
    await screen.findByRole("table", { name: "Agent eval tokens by project" });
  });

  it("keeps Chat's notifications off until turned on, and on for the next launch", async () => {
    backend();
    localStorage.clear();
    renderHosted(Settings, { active: true });
    await fireEvent.click(screen.getByRole("tab", { name: "Notifications" }));
    const notify = screen.getByRole<HTMLInputElement>("checkbox", { name: /^Notify when an agent finishes or waits for you/ });
    expect(notify.checked).toBe(false);
    await fireEvent.click(notify);
    expect(notify.checked).toBe(true);
    expect(new AppState().notices.on).toBe(true);
    await fireEvent.click(notify);
    expect(new AppState().notices.on).toBe(false);
  });

  it("signs in with GitHub: the code and GitHub's page while it waits, then the account, team and share as facts, pushes and signs out", async () => {
    let confirm = () => {};
    const calls = backend({ confirm: () => new Promise<void>((done) => (confirm = done)), store: undefined });
    renderHosted(Settings, { active: true });
    await fireEvent.click(await screen.findByRole("tab", { name: "Team store" }));
    await fireEvent.click(await screen.findByLabelText("full"));
    await fireEvent.click(screen.getByRole("button", { name: "Sign in with GitHub" }));
    expect((await screen.findByTestId("remote-code")).textContent).toBe("WDJB-MJHT");
    expect(screen.getByTestId("remote-link").textContent).toBe(DEVICE);
    expect(screen.getByText("Waiting for GitHub…")).toBeTruthy();
    expect(calls.find((call) => call.cmd === "remote_login_start")?.args).toEqual({ share: "full" });
    await waitFor(() => expect(calls.some((call) => call.cmd === "remote_login_open")).toBe(true));
    confirm();
    // Signed in: the account, the team in use and the share level as facts, without the sign-in.
    expect((await screen.findByTestId("remote-principal")).textContent).toBe("alice");
    expect(screen.getByTestId("remote-team").textContent).toBe("None");
    expect(screen.getByTestId("remote-pushed").textContent).toBe("5 pushed today");
    expect(screen.queryByRole("button", { name: "Sign in with GitHub" })).toBeNull();
    // No team in use yet: nothing to push to.
    expect((screen.getByRole("button", { name: "Push results" }) as HTMLButtonElement).disabled).toBe(true);
    await fireEvent.input(screen.getByLabelText("Team name"), { target: { value: "shop" } });
    await fireEvent.click(screen.getByRole("button", { name: "Create team" }));
    await waitFor(() => expect(screen.getByTestId("remote-team").textContent).toBe("shop"));

    await fireEvent.click(screen.getByRole("button", { name: "Push (dry run)" }));
    await screen.findByText(/Would push 2/);
    expect(screen.queryByTestId("remote-pushed")).toBeNull();
    await fireEvent.click(screen.getByRole("button", { name: "Push results" }));
    const report = await screen.findByText(/Pushed 2, already in the store 1/);
    await waitFor(() => expect(within(report).getByTestId("remote-pushed").textContent).toBe("7 pushed today"));
    await fireEvent.click(screen.getByRole("button", { name: "Check status" }));
    await screen.findByTestId("remote-principal");
    expect(screen.getByTestId("remote-pushed").textContent).toBe("7 pushed today");

    await fireEvent.click(screen.getByRole("button", { name: "Sign out" }));
    // Signed out: the button that signs in comes back, the teams go.
    await screen.findByRole("button", { name: "Sign in with GitHub" });
    expect(screen.queryByTestId("remote-principal")).toBeNull();
    expect(screen.queryByRole("region", { name: "Teams" })).toBeNull();
  });

  it("cancels a sign-in GitHub has not confirmed, back to the button that signs in", async () => {
    const calls = backend({ confirm: () => new Promise<void>(() => {}) });
    renderHosted(Settings, { active: true });
    await fireEvent.click(await screen.findByRole("tab", { name: "Team store" }));
    await fireEvent.click(await screen.findByRole("button", { name: "Sign in with GitHub" }));
    await screen.findByTestId("remote-code");
    await fireEvent.click(screen.getByRole("button", { name: "Cancel sign-in" }));
    await screen.findByRole("button", { name: "Sign in with GitHub" });
    expect(calls.find((call) => call.cmd === "remote_login_cancel")?.args).toEqual({ signIn: 1 });
    expect(screen.queryByTestId("remote-code")).toBeNull();
  });

  it("lists the account's teams, joins one by invite, and lets its owner invite, change roles, remove and delete", async () => {
    const calls = backend({ store: { teams: [SHOP], members: { t1: [ALICE, BOB] } } });
    renderHosted(Settings, { active: true });
    await fireEvent.click(await screen.findByRole("tab", { name: "Team store" }));
    const teams = await screen.findByRole("list", { name: "Teams" });
    expect(within(teams).getByText("shop")).toBeTruthy();
    expect(within(teams).getByText("In use")).toBeTruthy();
    const members = await screen.findByRole("list", { name: "Members" });
    await waitFor(() => expect(within(members).getAllByRole("listitem").map((row) => row.getAttribute("data-member"))).toEqual(["alice", "bob"]));
    // alice is shop's only owner: she can neither leave nor stop being one.
    expect(screen.getByTestId("last-owner")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Leave" }) as HTMLButtonElement).disabled).toBe(true);

    await fireEvent.click(screen.getByRole("button", { name: "Invite" }));
    expect((await screen.findByTestId("invite-code")).textContent).toBe("INV-SHOP-1");

    await fireEvent.click(screen.getByRole("button", { name: "Make owner" }));
    await waitFor(() => expect(screen.queryByTestId("last-owner")).toBeNull());
    expect(calls.find((call) => call.cmd === "remote_team_role")?.args).toEqual({ login: "bob", role: "owner" });

    await fireEvent.click(screen.getByRole("button", { name: "Remove…" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove member" });
    await fireEvent.click(within(dialog).getByLabelText(/Also delete the results they published/));
    await fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(within(screen.getByRole("list", { name: "Members" })).getAllByRole("listitem")).toHaveLength(1));
    expect(calls.find((call) => call.cmd === "remote_team_remove")?.args).toEqual({ login: "bob", purge: true });

    // A refused code says why; an accepted one joins and uses that team, as a member.
    await fireEvent.input(screen.getByLabelText("Invite code"), { target: { value: "INV-OLD" } });
    await fireEvent.click(screen.getByRole("button", { name: "Join team" }));
    await screen.findByText("This invite was already used or has expired.");
    await fireEvent.input(screen.getByLabelText("Invite code"), { target: { value: "INV-BLOG" } });
    await fireEvent.click(screen.getByRole("button", { name: "Join team" }));
    await waitFor(() => expect(screen.getByTestId("remote-team").textContent).toBe("blog"));
    await screen.findByRole("heading", { name: "Members of blog" });
    expect(screen.queryByRole("button", { name: "Invite" })).toBeNull();
    expect(screen.queryByRole("region", { name: "CI tokens" })).toBeNull();
    expect((screen.getByRole("button", { name: "Leave" }) as HTMLButtonElement).disabled).toBe(false);

    await fireEvent.click(within(screen.getByRole("list", { name: "Teams" })).getByRole("button", { name: "Use" }));
    await waitFor(() => expect(screen.getByTestId("remote-team").textContent).toBe("shop"));
    await fireEvent.click(await screen.findByRole("button", { name: "Delete team…" }));
    const confirm = await screen.findByRole("dialog", { name: "Delete team" });
    expect(within(confirm).getByText("shop")).toBeTruthy();
    await fireEvent.click(within(confirm).getByRole("button", { name: "Delete team" }));
    await waitFor(() => expect(calls.find((call) => call.cmd === "remote_team_delete")?.args).toEqual({ nameOrId: "t1" }));
    // blog is the only team left: used without choosing.
    await waitFor(() => expect(screen.getByTestId("remote-team").textContent).toBe("blog"));
  });

  it("lets the team's owner add a CI token, shown once until dismissed, and revoke it", async () => {
    const calls = backend({ store: { teams: [SHOP], members: { t1: [ALICE] } } });
    renderHosted(Settings, { active: true });
    await fireEvent.click(await screen.findByRole("tab", { name: "Team store" }));
    await screen.findByText("No CI tokens.");
    await fireEvent.input(screen.getByLabelText("Token name"), { target: { value: "ci" } });
    await fireEvent.click(screen.getByLabelText(/may publish/));
    await fireEvent.click(screen.getByRole("button", { name: "Add token" }));
    expect((await screen.findByTestId("issued-token")).textContent).toBe(CI_TOKEN);
    expect(calls.find((call) => call.cmd === "remote_token_add")?.args).toEqual({ name: "ci", scopes: ["read", "publish"] });
    const tokens = await screen.findByRole("list", { name: "CI tokens" });
    expect(within(tokens).getByText("look up and publish")).toBeTruthy();
    await fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(document.body.innerHTML).not.toContain(CI_TOKEN);

    await fireEvent.click(within(tokens).getByRole("button", { name: "Revoke…" }));
    const dialog = await screen.findByRole("dialog", { name: "Revoke CI token" });
    await fireEvent.click(within(dialog).getByRole("button", { name: "Revoke" }));
    await screen.findByText("No CI tokens.");
    expect(calls.find((call) => call.cmd === "remote_token_revoke")?.args).toEqual({ name: "ci", purge: false });
  });

  it("never lets a slower status check show the store signed in after signing out", async () => {
    let answer: (status: RemoteStatus) => void = () => {};
    let slow = false;
    mockIPC((cmd) => {
      switch (cmd) {
        case "providers_list":
          return { builtin: [], aliasTargets: [], keys: [], custom: [] };
        case "agents_catalog":
        case "chat_agents_list":
        case "chat_trust_list":
          return [];
        case "remote_status":
          return slow ? new Promise((done) => (answer = done)) : signedIn;
        case "remote_logout":
          return signedOut;
        default:
          return null;
      }
    });
    renderHosted(Settings, { active: true });
    await fireEvent.click(await screen.findByRole("tab", { name: "Team store" }));
    await screen.findByTestId("remote-principal");
    slow = true;
    const store = screen.getByRole("region", { name: "Team store" });
    await waitFor(() => expect(store.getAttribute("aria-busy")).toBe("false"));
    await fireEvent.click(screen.getByRole("button", { name: "Check status" }));
    await waitFor(() => expect(store.getAttribute("aria-busy")).toBe("true"));
    await fireEvent.click(screen.getByRole("button", { name: "Sign out" }));
    await screen.findByRole("button", { name: "Sign in with GitHub" });
    // Signing out finished, but the older check still owns an outstanding UI operation.
    expect(store.getAttribute("aria-busy")).toBe("true");
    answer(signedIn);
    // The normal remoteCall finally clears the rendered busy state only after it has
    // accepted or discarded the answer. Observe that boundary without replacing call().
    await waitFor(() => expect(store.getAttribute("aria-busy")).toBe("false"));
    expect(screen.queryByTestId("remote-principal")).toBeNull();
    expect(screen.getByRole("button", { name: "Sign in with GitHub" })).toBeTruthy();
  });

  it("keeps a team read's failure from replacing Signed out after sign-out starts", async () => {
    const pending: { failMembers?: (error: unknown) => void; finishLogout?: (status: RemoteStatus) => void } = {};
    mockIPC((cmd) => {
      switch (cmd) {
        case "providers_list":
          return { builtin: [], aliasTargets: [], keys: [], custom: [] };
        case "agents_catalog":
        case "chat_agents_list":
        case "chat_trust_list":
        case "remote_token_list":
          return [];
        case "remote_status":
          return signedIn;
        case "remote_team_members":
          return new Promise((_, reject) => (pending.failMembers = reject));
        case "remote_logout":
          return new Promise((resolve) => (pending.finishLogout = resolve));
        default:
          return null;
      }
    });
    renderHosted(Settings, { active: true });
    await fireEvent.click(await screen.findByRole("tab", { name: "Team store" }));
    await waitFor(() => expect(pending.failMembers).toBeDefined());
    await fireEvent.click(screen.getByRole("button", { name: "Sign out" }));
    await waitFor(() => expect(pending.finishLogout).toBeDefined());
    pending.failMembers?.({ kind: "account", message: "No remote session." });
    pending.finishLogout?.(signedOut);
    const store = screen.getByRole("region", { name: "Team store" });
    await waitFor(() => expect(store.getAttribute("aria-busy")).toBe("false"));
    expect(within(store).getByText("Signed out")).toBeTruthy();
    expect(within(store).queryByRole("alert")).toBeNull();
  });

  it("keeps cached agent status and probe visible (SWR) when Settings reopens", async () => {
    const deferred: { status?: (value: unknown) => void; probe?: (value: unknown) => void } = {};
    let statusCalls = 0;
    let probeCalls = 0;
    const readyStatus = { ...CLI("claude"), state: "signedIn", account: "alice@example.com" };
    const readyProbe = {
      kind: "ready",
      executable: "/fixture/bin/claude",
      version: "1.0.0",
      models: [{ slug: "opus", displayName: "Opus", efforts: [], defaultEffort: null }],
      configOptions: [],
    };
    mockIPC((cmd, args) => {
      const payload = (args ?? {}) as Record<string, unknown>;
      switch (cmd) {
        case "agents_catalog":
          return [AGENTS[0]];
        case "agent_status":
          if (payload.agent === "claude") {
            statusCalls += 1;
            if (statusCalls >= 2) {
              return new Promise((resolve) => {
                deferred.status = resolve;
              });
            }
          }
          return readyStatus;
        case "providers_list":
          return { builtin: [], aliasTargets: [], keys: [], custom: [] };
        case "chat_agents_list":
          return [entry("claude", "Claude", "claude")];
        case "chat_trust_list":
          return [];
        case "chat_agent_probe":
          if (payload.agent === "claude") {
            probeCalls += 1;
            if (probeCalls >= 2) {
              return new Promise((resolve) => {
                deferred.probe = resolve;
              });
            }
          }
          return readyProbe;
        default:
          return null;
      }
    });
    const view = renderHosted(Settings, { active: true });
    await choose("Claude");
    await waitFor(() => expect(screen.getByTestId("agent-state").textContent).toBe("Signed in"));
    expect(fact("Account")).toBe("alice@example.com");

    // Close and reopen Settings: cached status and probe stay visible while background refresh is in flight.
    await view.rerender({ active: false });
    await view.rerender({ active: true });
    expect(screen.getByTestId("agent-state").textContent).toBe("Signed in");
    expect(fact("Account")).toBe("alice@example.com");
    expect(rowText("Claude")).toContain("Connected");
    expect(rowText("Claude")).not.toContain("Checking");
    deferred.status?.(readyStatus);
    deferred.probe?.(readyProbe);
  });
});
