import { readAgentCatalogues } from "../chat/model-providers";
import { McpState } from "./mcp-state.svelte";
import { createContext } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import {
  call,
  message,
  type AgentInfo,
  type AgentPrompt,
  type AgentStatus,
  type ChatAgentAvailability,
  type ChatAgentCatalogEntry,
  type ChatAuthMethod,
  type ChatRegistryEntry,
  type ChatRegistryInstallSpec,
  type ChatTrustRecord,
  type ChatTrustScope,
  type Commands,
  type CustomProvider,
  type EndpointApi,
  type KeyInput,
  type ModelsResult,
  type Provider,
  type Providers,
  type Pushed,
  type RemoteStatus,
  type Share,
  type SignoffGrace,
  type Target,
  type UsageReport,
} from "../ipc/client";

/** What the Agents tab shows at its right (J-SET-AGENTS): an agent (built-in, from the
 * Registry or custom), the Registry's entries, a new custom agent, a built-in API provider, a
 * custom provider by name, or a new custom provider. */
export type Choice =
  | { kind: "agent"; id: string }
  | { kind: "registry" }
  | { kind: "newAgent" }
  | { kind: "provider"; provider: Provider }
  | { kind: "custom"; name: string }
  | { kind: "newProvider" };

export const sameChoice = (a: Choice, b: Choice): boolean =>
  a.kind === b.kind &&
  (a.kind !== "agent" || (b.kind === "agent" && a.id === b.id)) &&
  (a.kind !== "provider" || (b.kind === "provider" && a.provider === b.provider)) &&
  (a.kind !== "custom" || (b.kind === "custom" && a.name === b.name));

/** Draft form for a machine-local custom ACP agent; secret values are write-only. */
export type CustomAgentDraft = {
  id: string;
  name: string;
  command: string;
  argsText: string;
  envText: string;
  secretKey: string;
  secretValue: string;
  savedSecretKeys: string[];
  removeSecretKeys: string[];
  mcpStdio: boolean;
  editing: boolean;
};

const blankCustomAgent = (): CustomAgentDraft => ({
  id: "",
  name: "",
  command: "",
  argsText: "",
  envText: "",
  secretKey: "",
  secretValue: "",
  savedSecretKeys: [],
  removeSecretKeys: [],
  mcpStdio: true,
  editing: false,
});

function customAgentDraftOf(entry: ChatAgentCatalogEntry): CustomAgentDraft {
  const envText = Object.entries(entry.env)
    .map(([k, v]) => `${k}=${v ?? ""}`)
    .join("\n");
  return {
    id: entry.id,
    name: entry.name,
    command: entry.command,
    argsText: entry.args.join("\n"),
    envText,
    secretKey: "",
    secretValue: "",
    savedSecretKeys: [...entry.secretEnvKeys],
    removeSecretKeys: [],
    mcpStdio: entry.mcpStdio,
    editing: true,
  };
}

/** A custom provider as its form holds it. The key is only ever typed here, never read back. */
export type Draft = {
  name: string;
  kind: "alias" | "endpoint";
  provider: Provider;
  api: EndpointApi;
  url: string;
  key: string;
  /** The endpoint has a saved key, which an empty key field keeps. */
  saved: boolean;
  /** Save the endpoint without a key, dropping a saved one. */
  noKey: boolean;
};

const blank = (): Draft => ({
  name: "",
  kind: "endpoint",
  provider: "openai",
  api: "openaiChat",
  url: "",
  key: "",
  saved: false,
  noKey: false,
});

function draftOf(custom: CustomProvider): Draft {
  const target = custom.target;
  return target.kind === "alias"
    ? { ...blank(), name: custom.name, kind: "alias", provider: target.provider }
    : { ...blank(), name: custom.name, api: target.api, url: target.url, saved: target.key ?? false };
}

/** The principal the store named, when it was reachable and named one. */
export const principalOf = (status: RemoteStatus | null) =>
  status?.state === "configured" && status.connection.state === "signedIn" ? status.connection.principal : null;

/** An agent's sign-in in progress: the URL its CLI printed once it has, and the code typed to
 * finish it by hand. */
export type SigningIn = { agent: string; attempt: number | null; prompt: AgentPrompt | null; code: string };

/** One model of an agent's or API provider's Models, and what it serves there. */
export type ListedModel = { slug: string; displayName: string; chat: boolean; review: boolean };
export type ModelsListing =
  | { kind: "models"; models: ListedModel[] }
  | { kind: "note"; text: string }
  | { kind: "failed"; error: string };

/** Whether an agent or API provider is connected, and what it can do now (J-SET-AGENTS). */
export type Row = { connected: boolean; signingIn: boolean; error: boolean; chat: boolean | null; review: boolean | null };

const LOADING = { kind: "loading" } as const;

/** What the Settings modal holds: the snapshots it read, what is typed and what is under way,
 * and the library commands that change them. */
export class SettingsState {
  /** Numbers the remote-store calls: only the newest answer is shown. */
  remoteCalls = $state(0);
  /** Outstanding store reads or mutations, for the section's accessible busy state. */
  remotePending = $state(0);
  /** The built-in agents as the agent catalog describes them; read once. */
  agentInfos = $state.raw<AgentInfo[]>([]);
  /** Chat's agents: the built-in ones, the Registry installs and the custom agents. */
  chatAgents = $state.raw<ChatAgentCatalogEntry[]>([]);
  /** Each built-in agent's sign-in, as its CLI last reported it. */
  readonly agentStatuses = new SvelteMap<string, AgentStatus | typeof LOADING>();
  /** Each agent's Chat, as an ACP probe last found it. */
  readonly chatAgentProbes = new SvelteMap<string, ChatAgentAvailability | typeof LOADING>();
  trustRecords = $state.raw<ChatTrustRecord[]>([]);
  providers = $state.raw<Providers | null>(null);
  choice = $state.raw<Choice>({ kind: "agent", id: "claude" });
  /** What the chosen setup's last action said went wrong. */
  error = $state<string | null>(null);
  /** What a terminal-only sign-in asks the person to do. */
  notice = $state<string | null>(null);
  signingIn = $state<SigningIn | null>(null);
  /** What finishes a sign-in by hand is unfolded; every sign-in starts with it folded. */
  byHand = $state(false);
  /** A built-in agent is signing out. */
  agentBusy = $state(false);
  updatingAgent = $state<string | null>(null);
  /** An API provider's key while typed; cleared the moment it is submitted. */
  key = $state("");
  draft = $state<Draft>(blank());
  saving = $state(false);
  registryEntries = $state.raw<ChatRegistryEntry[] | null>(null);
  registryLoading = $state(false);
  /** The pinned Registry install waiting for consent to its full spec. */
  consent = $state.raw<ChatRegistryInstallSpec | null>(null);
  installing = $state(false);
  consentError = $state<string | null>(null);
  customAgentDraft = $state<CustomAgentDraft>(blankCustomAgent());
  #modelReads = 0;
  /** Cancel sign-in was pressed before the CLI's sign-in had an ID to cancel. */
  #cancelling = false;
  models = $state.raw<ModelsListing | null>(null);
  listing = $state(false);
  remote = $state.raw<RemoteStatus | null>(null);
  remoteError = $state<string | null>(null);
  remoteNotice = $state.raw<{ text: string; dryRun: boolean } | null>(null);
  url = $state("");
  share = $state<Share>("summary");
  token = $state("");
  working = $state(false);
  /** The sign-off idle grace in force, as limits.json holds it. */
  grace = $state.raw<SignoffGrace | null>(null);
  /** The seconds typed for it; filled in with the one in force whenever that is read. */
  graceSeconds = $state<number | null>(null);
  graceError = $state<string | null>(null);
  graceSaving = $state(false);
  /** What Chat and Agent evals cost, read whenever the Usage tab is shown; replaced whole. */
  usage = $state.raw<UsageReport | null>(null);
  usageError = $state<string | null>(null);
  usageReading = $state(false);

  /** The MCP tab's servers and the built-in Artifactize server (J-SET-MCP). */
  readonly mcp: McpState;

  readonly #commands: Commands;

  constructor(commands: Commands) {
    this.#commands = commands;
    this.mcp = new McpState(commands);
  }

  /** Read everything again: another process may have signed in, saved a key or changed a
   * custom provider. */
  async load() {
    await Promise.all([this.loadAgents(), this.loadProviders(), this.loadRemote(), this.loadGrace(), this.mcp.load()]);
  }

  /** The chosen built-in agent, from the agent catalog. */
  get info(): AgentInfo | null {
    const choice = this.choice;
    return choice.kind === "agent" ? (this.agentInfos.find((agent) => agent.id === choice.id) ?? null) : null;
  }

  /** The chosen agent as Chat lists it. */
  get chatAgent(): ChatAgentCatalogEntry | null {
    const choice = this.choice;
    return choice.kind === "agent" ? (this.chatAgents.find((agent) => agent.id === choice.id) ?? null) : null;
  }

  /** The Registry installs and the custom agents, after the built-in ones. */
  get otherAgents(): ChatAgentCatalogEntry[] {
    return this.chatAgents.filter((agent) => agent.tier !== "preset");
  }

  async loadAgents() {
    try {
      if (this.agentInfos.length === 0) this.agentInfos = await this.#commands.agentsCatalog();
      const [agents, trust] = await Promise.all([
        call(this.#commands.chatAgentsList()),
        call(this.#commands.chatTrustList()),
      ]);
      this.chatAgents = agents;
      this.trustRecords = trust;
    } catch (failure) {
      this.error = message(failure);
    }
    const selectedId = this.choice.kind === "agent" ? this.choice.id : null;
    const orderedInfos = selectedId
      ? [
          ...this.agentInfos.filter((agent) => agent.id === selectedId),
          ...this.agentInfos.filter((agent) => agent.id !== selectedId),
        ]
      : this.agentInfos;
    await Promise.all([
      ...orderedInfos.map((agent) => this.readStatus(agent.id)),
      ...this.otherAgents.map((agent) => this.probe(agent.id, false)),
    ]);
  }

  /** Ask an agent's CLI again whether it is signed in, keeping any previous status shown meanwhile. */
  async readStatus(id: string, refresh = false) {
    if (this.signingIn?.agent === id) return;
    if (refresh || !this.agentStatuses.has(id)) {
      this.agentStatuses.set(id, LOADING);
    }
    try {
      this.agentStatuses.set(id, await call(this.#commands.agentStatus(id)));
    } catch (failure) {
      this.agentStatuses.set(id, { path: null, version: null, requiredVersion: null, state: "failed", error: message(failure) });
    }
  }

  async probe(id: string, refresh: boolean) {
    if (refresh || !this.chatAgentProbes.has(id)) {
      this.chatAgentProbes.set(id, LOADING);
    }
    try {
      this.chatAgentProbes.set(id, await call(this.#commands.chatAgentProbe(id, refresh)));
    } catch (failure) {
      this.chatAgentProbes.set(id, { kind: "failed", executable: null, version: null, error: message(failure) });
    }
  }

  /** Whether `id`, an agent, is connected and what it can do now. */
  agentRow(id: string): Row {
    const info = this.agentInfos.find((agent) => agent.id === id);
    const probe = this.chatAgentProbes.get(id);
    const ready = probe?.kind === "ready";
    if (!info) return { connected: ready, signingIn: false, error: probe?.kind === "failed", chat: ready, review: null };
    const status = this.agentStatuses.get(id);
    const signedIn = status !== undefined && "state" in status && status.state === "signedIn";
    // The CLI's own error, as the setup's header shows it.
    const failed = status !== undefined && "state" in status && !["signedIn", "signedOut", "missing", "tooOld"].includes(status.state);
    return {
      connected: signedIn,
      signingIn: this.signingIn?.agent === id,
      error: failed,
      chat: signedIn,
      review: info.review.kind === "harness" ? signedIn : null,
    };
  }

  /** Whether an API provider has its key or endpoint, and so runs Chat and Review. */
  providerRow(choice: Extract<Choice, { kind: "provider" | "custom" }>): Row {
    const keyed = (provider: Provider) =>
      this.providers?.keys.some((key) => key.provider === provider && key.source !== "absent") ?? false;
    let connected: boolean;
    if (choice.kind === "provider") {
      connected = keyed(choice.provider);
    } else {
      const custom = this.providers?.custom.find((one) => one.name === choice.name);
      connected = custom ? custom.target.kind === "endpoint" || keyed(custom.target.provider) : false;
    }
    return { connected, signingIn: false, error: false, chat: connected, review: connected };
  }

  /** Show `choice`'s setup. */
  choose(choice: Choice) {
    this.choice = choice;
    this.key = "";
    this.error = null;
    this.notice = null;
    this.#clearModels();
    const custom = choice.kind === "custom" ? this.providers?.custom.find((one) => one.name === choice.name) : undefined;
    this.draft = custom ? draftOf(custom) : blank();
    if (choice.kind === "newAgent") this.customAgentDraft = blankCustomAgent();
    if (choice.kind === "registry" && this.registryEntries === null && !this.registryLoading) void this.loadRegistry();
    if (choice.kind === "agent" && !this.info && !this.chatAgentProbes.has(choice.id)) void this.probe(choice.id, false);
  }

  /** Check again: the CLI's sign-in and the agent's Chat. */
  async checkAgain(id: string) {
    this.error = null;
    this.notice = null;
    await Promise.all([this.agentInfos.some((agent) => agent.id === id) ? this.readStatus(id, true) : null, this.probe(id, true)]);
  }

  /** The library queues the update until idle; show the fresh status when it settles. */
  async updateAgent(info: AgentInfo) {
    if (this.updatingAgent || this.agentBusy || this.signingIn) return;
    this.error = null;
    this.notice = null;
    this.updatingAgent = info.id;
    try {
      const version = await call(this.#commands.agentUpdate(info.id));
      await this.checkAgain(info.id);
      if (this.info?.id === info.id) this.notice = `${info.name} installed version: ${version}.`;
    } catch (failure) {
      await this.readStatus(info.id, true);
      if (this.info?.id === info.id) this.error = message(failure);
    } finally {
      this.updatingAgent = null;
    }
  }

  /** Run the agent CLI's own sign-in; its status shows again when it ends. */
  async signIn(info: AgentInfo) {
    if (info.signIn.kind === "terminal") {
      this.notice = `${info.name} signs in in its own terminal: run ${info.signIn.command} there, then Check again.`;
      return;
    }
    if (this.signingIn) return;
    this.error = null;
    this.notice = null;
    this.byHand = false;
    const signing: SigningIn = { agent: info.id, attempt: null, prompt: null, code: "" };
    this.signingIn = signing;
    this.#cancelling = false;
    try {
      signing.attempt = await call(this.#commands.agentLoginStart(info.id, null));
      this.signingIn = { ...signing };
      if (this.#cancelling) void this.#commands.agentLoginCancel(signing.attempt);
      const started = await call(this.#commands.agentLoginPrompt(info.id, signing.attempt));
      if ("signIn" in started) {
        this.signingIn = { ...signing, prompt: started };
        // A browser that cannot open must not stop Finish by hand or hold up the wait.
        void call(this.#commands.chatOpenLink(started.url)).catch((failure: unknown) => {
          if (this.signingIn?.prompt === started) this.error = message(failure);
        });
        this.agentStatuses.set(info.id, await call(this.#commands.agentLoginWait(info.id, started.signIn)));
      } else {
        this.agentStatuses.set(info.id, started);
      }
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.signingIn = null;
    }
    // When sign-in was stopped, show the freshly checked status before refreshing the
    // separate model catalogue. Neither probe needs to compete with the other for startup.
    if (this.error !== null) await this.readStatus(info.id, true);
    void this.probe(info.id, true);
  }

  /** Ask a Registry or custom agent to sign itself in with a method it offers over ACP; it
   * opens what it needs itself. Its Chat is read again when it ends. */
  async authenticate(entry: ChatAgentCatalogEntry, method: ChatAuthMethod) {
    if (this.signingIn) return;
    this.error = null;
    this.notice = null;
    const signing: SigningIn = { agent: entry.id, attempt: null, prompt: null, code: "" };
    this.signingIn = signing;
    this.#cancelling = false;
    try {
      signing.attempt = await call(this.#commands.agentLoginStart(entry.id, method.id));
      this.signingIn = { ...signing };
      if (this.#cancelling) void this.#commands.agentLoginCancel(signing.attempt);
      const started = await call(this.#commands.agentLoginPrompt(entry.id, signing.attempt));
      if ("signIn" in started) await call(this.#commands.agentLoginWait(entry.id, started.signIn));
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.signingIn = null;
    }
    await this.probe(entry.id, true);
  }

  async paste() {
    const signing = this.signingIn;
    const code = signing?.code.trim();
    if (!signing?.prompt || !code) return;
    this.signingIn = { ...signing, code: "" };
    try {
      await call(this.#commands.agentLoginPaste(signing.prompt.signIn, code));
    } catch (failure) {
      this.error = message(failure);
    }
  }

  cancelSignIn() {
    const attempt = this.signingIn?.attempt;
    if (attempt != null) void this.#commands.agentLoginCancel(attempt);
    else this.#cancelling = true;
  }

  async signOut(info: AgentInfo) {
    if (info.signIn.kind === "terminal") {
      this.notice = `${info.name} signs out in its own terminal; then Check again.`;
      return;
    }
    this.error = null;
    this.agentBusy = true;
    try {
      this.agentStatuses.set(info.id, await call(this.#commands.agentLogout(info.id)));
      void this.probe(info.id, true);
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.agentBusy = false;
    }
  }

  async openLink(url: string) {
    try {
      await call(this.#commands.chatOpenLink(url));
    } catch (failure) {
      this.error = message(failure);
    }
  }

  async revokeTrust(agentId: string, scope: ChatTrustScope) {
    this.error = null;
    try {
      await call(this.#commands.chatTrustRevoke(agentId, scope));
      this.trustRecords = await call(this.#commands.chatTrustList());
    } catch (failure) {
      this.error = message(failure);
    }
  }

  async loadRegistry() {
    this.registryLoading = true;
    this.error = null;
    try {
      this.registryEntries = await call(this.#commands.chatAgentRegistryList());
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.registryLoading = false;
    }
  }

  /** Install what the person consented to; the agent's setup shows it once installed. */
  async install(spec: ChatRegistryInstallSpec) {
    this.installing = true;
    this.consentError = null;
    try {
      const { id } = await call(this.#commands.chatAgentRegistryInstall(spec));
      this.consent = null;
      this.chatAgents = await call(this.#commands.chatAgentsList());
      this.choose({ kind: "agent", id });
      void this.probe(id, true);
    } catch (failure) {
      this.consentError = message(failure);
    } finally {
      this.installing = false;
    }
  }

  editCustomAgent(entry: ChatAgentCatalogEntry) {
    this.choose({ kind: "newAgent" });
    this.customAgentDraft = customAgentDraftOf(entry);
  }

  async saveCustomAgent() {
    const draft = this.customAgentDraft;
    const args = draft.argsText
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
    const env: Record<string, string> = {};
    for (const raw of draft.envText.split("\n")) {
      const line = raw.trim();
      if (!line) continue;
      const eq = line.indexOf("=");
      if (eq <= 0) {
        this.error = `Environment line "${line}" must use KEY=VALUE syntax.`;
        return;
      }
      env[line.slice(0, eq).trim()] = line.slice(eq + 1);
    }
    const setSecrets: Record<string, string> = {};
    const secretKey = draft.secretKey.trim();
    const secretValue = draft.secretValue;
    // Secret value leaves frontend state before the IPC call starts.
    this.customAgentDraft.secretKey = "";
    this.customAgentDraft.secretValue = "";
    if (secretKey) setSecrets[secretKey] = secretValue;
    this.saving = true;
    this.error = null;
    try {
      const saved = await call(
        this.#commands.chatAgentCustomSave({
          id: draft.id.trim(),
          name: draft.name.trim() || draft.id.trim(),
          command: draft.command.trim(),
          args,
          env,
          setSecrets,
          removeSecretKeys: draft.removeSecretKeys,
          mcpStdio: draft.mcpStdio,
        }),
      );
      this.chatAgents = await call(this.#commands.chatAgentsList());
      this.choose({ kind: "agent", id: saved.id });
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.saving = false;
    }
  }

  async removeAgent(id: string) {
    this.saving = true;
    this.error = null;
    try {
      await call(this.#commands.chatAgentCustomRemove(id));
      this.chatAgentProbes.delete(id);
      this.chatAgents = await call(this.#commands.chatAgentsList());
      this.choose({ kind: "agent", id: this.agentInfos[0]?.id ?? "claude" });
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.saving = false;
    }
  }

  /** The grace in force, and the seconds field set to it. */
  #showGrace(grace: SignoffGrace) {
    this.grace = grace;
    this.graceSeconds = grace.seconds;
  }

  async loadGrace() {
    try {
      this.#showGrace(await call(this.#commands.signoffGrace()));
      this.graceError = null;
    } catch (failure) {
      this.graceError = message(failure);
    }
  }

  /** Read what Chat and Agent evals cost; what was read before stays shown meanwhile. */
  async loadUsage() {
    this.usageReading = true;
    try {
      this.usage = await call(this.#commands.usageReport());
      this.usageError = null;
    } catch (failure) {
      this.usageError = message(failure);
    } finally {
      this.usageReading = false;
    }
  }

  async saveGrace() {
    // Whether the number is a grace the library accepts is the library's answer, shown on Save.
    if (this.graceSeconds === null) return;
    this.graceSaving = true;
    this.graceError = null;
    try {
      this.#showGrace(await call(this.#commands.signoffGraceSet(this.graceSeconds)));
    } catch (failure) {
      this.graceError = message(failure);
    } finally {
      this.graceSaving = false;
    }
  }

  async loadProviders() {
    try {
      this.providers = await call(this.#commands.providersList());
    } catch (failure) {
      this.error = message(failure);
    }
  }

  async saveKey(provider: Provider) {
    // The key leaves this state before the library is even asked.
    const typed = this.key;
    this.key = "";
    this.saving = true;
    this.error = null;
    try {
      await call(this.#commands.providerKeySave(provider, typed));
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.saving = false;
      await this.loadProviders();
    }
  }

  async removeKey(provider: Provider) {
    this.saving = true;
    this.error = null;
    try {
      await call(this.#commands.providerKeyRemove(provider));
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.saving = false;
      await this.loadProviders();
    }
  }

  async saveCustom() {
    const draft = this.draft;
    const target: Target =
      draft.kind === "alias"
        ? { kind: "alias", provider: draft.provider }
        : { kind: "endpoint", api: draft.api, url: draft.url.trim() };
    const key: KeyInput =
      draft.kind === "alias" || draft.noKey
        ? { kind: "none" }
        : draft.key
          ? { kind: "set", key: draft.key }
          : draft.saved
            ? { kind: "keep" }
            : { kind: "none" };
    const name = draft.name.trim();
    // The key leaves this state before the library is even asked.
    this.draft.key = "";
    this.saving = true;
    this.error = null;
    try {
      await call(this.#commands.providerCustomSave(name, target, key));
      await this.loadProviders();
      this.choose({ kind: "custom", name });
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.saving = false;
    }
  }

  async removeCustom(name: string) {
    this.saving = true;
    this.error = null;
    try {
      await call(this.#commands.providerCustomRemove(name));
      await this.loadProviders();
      this.choose({ kind: "provider", provider: "openai" });
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.saving = false;
    }
  }

  #clearModels() {
    ++this.#modelReads;
    this.models = null;
    this.listing = false;
  }

  /** List models: an agent's Chat models from its ACP probe and, for one that reviews, its
   * Review models from the library; an API provider's serve both (J-SET-MODELS). */
  async listModels() {
    const choice = this.choice;
    this.#clearModels();
    const read = this.#modelReads;
    this.listing = true;
    if (choice.kind === "agent") {
      void readAgentCatalogues(this.#commands).then((cached) => {
        const probe = cached[choice.id];
        if (read === this.#modelReads && this.listing && probe?.kind === "ready" && probe.models.length > 0) {
          this.models = this.#agentModels(probe, null);
        }
      });
    }
    try {
      const listing = await this.#readModels(choice, read);
      if (read === this.#modelReads) this.models = listing;
    } catch (failure) {
      if (read === this.#modelReads) this.models = { kind: "failed", error: message(failure) };
    } finally {
      if (read === this.#modelReads) this.listing = false;
    }
  }

  async #readModels(choice: Choice, read: number): Promise<ModelsListing> {
    if (choice.kind === "provider" || choice.kind === "custom") {
      const name = choice.kind === "provider" ? choice.provider : choice.name;
      return fromEngine(await call(this.#commands.modelsList(name)), true);
    }
    if (choice.kind !== "agent") return { kind: "note", text: "No models listed." };
    const info = this.info;
    const status = this.agentStatuses.get(choice.id);
    if (info && status && "state" in status && status.state !== "signedIn") {
      return { kind: "note", text: `${info.name} is not signed in.` };
    }
    let probe: ChatAgentAvailability | null = null;
    let review: ModelsResult | null = null;
    const publish = () => {
      if (read !== this.#modelReads || !probe) return;
      const merged = this.#agentModels(probe, review);
      if (merged.kind === "models" && merged.models.length > 0) this.models = merged;
    };
    const [resolvedProbe, resolvedReview] = await Promise.all([
      call(this.#commands.chatAgentProbe(choice.id, false)).then((value) => {
        probe = value;
        this.chatAgentProbes.set(choice.id, value);
        publish();
        return value;
      }),
      info?.review.kind === "harness"
        ? call(this.#commands.modelsList(choice.id)).then((value) => {
            review = value;
            publish();
            return value;
          })
        : Promise.resolve(null),
    ]);
    return this.#agentModels(resolvedProbe, resolvedReview);
  }

  #agentModels(probe: ChatAgentAvailability, review: ModelsResult | null): ModelsListing {
    // Chat's models first, as the agent offers them; Review's after, each listed once.
    const models: ListedModel[] =
      probe.kind === "ready" ? probe.models.map((model) => ({ slug: model.slug, displayName: model.displayName, chat: true, review: false })) : [];
    for (const model of review?.kind === "models" ? review.models : []) {
      const known = models.find((each) => each.slug === model.slug);
      if (known) known.review = true;
      else models.push({ slug: model.slug, displayName: model.displayName, chat: false, review: true });
    }
    if (models.length > 0) return { kind: "models", models };
    if (review && review.kind !== "models") return fromEngine(review, false);
    if (probe.kind === "failed") return { kind: "failed", error: probe.error };
    if (probe.kind === "missing" || probe.kind === "notSetUp" || probe.kind === "tooOld") return { kind: "note", text: probe.reason };
    return { kind: "models", models: [] };
  }

  /** Each remote call is numbered; only the newest one may show what it found, so a slow
   * status check never shows a store signed in after a sign-out. */
  async #remoteCall(run: () => Promise<RemoteStatus>) {
    const mine = ++this.remoteCalls;
    this.remotePending += 1;
    this.remoteError = null;
    try {
      const status = await run();
      if (mine !== this.remoteCalls) return;
      this.remote = status;
    } catch (failure) {
      if (mine === this.remoteCalls) this.remoteError = message(failure);
    } finally {
      this.remotePending -= 1;
    }
  }

  /** Read the store's status again; a push's result gives way to it. */
  async loadRemote() {
    this.remoteNotice = null;
    await this.#remoteCall(() => call(this.#commands.remoteStatus()));
  }

  async remoteLogin() {
    // The token leaves this state before the store is even asked.
    const typed = this.token;
    this.token = "";
    this.remoteNotice = null;
    this.working = true;
    await this.#remoteCall(() => call(this.#commands.remoteLogin(this.url.trim(), this.share, typed)));
    this.working = false;
  }

  async remoteLogout() {
    this.remoteNotice = null;
    this.working = true;
    await this.#remoteCall(() => call(this.#commands.remoteLogout()));
    this.working = false;
  }

  async push(dryRun: boolean) {
    this.remoteError = null;
    this.working = true;
    try {
      const report: Pushed = await call(this.#commands.remotePush(dryRun));
      this.remoteNotice = { dryRun, text: `${dryRun ? "Would push" : "Pushed"} ${report.pushed}, already in the store ${report.existing}, skipped ${report.skipped}.` };
      // What was pushed today counts this push from now on; its result stays the status line.
      if (!dryRun) await this.#remoteCall(() => call(this.#commands.remoteStatus()));
    } catch (failure) {
      this.remoteError = message(failure);
    } finally {
      this.working = false;
    }
  }
}

/** The library's model listing, each model serving Chat and, for an API provider, Review. */
function fromEngine(result: ModelsResult, both: boolean): ModelsListing {
  switch (result.kind) {
    case "models":
      return {
        kind: "models",
        models: result.models.map((model) => ({ slug: model.slug, displayName: model.displayName, chat: both, review: true })),
      };
    case "failed":
      return { kind: "failed", error: result.error };
    case "cliTooOld":
      return { kind: "failed", error: result.error };
    case "notSetUp":
    case "cliMissing":
      return { kind: "note", text: result.reason };
  }
}

export const [getSettingsState, setSettingsState] = createContext<SettingsState>();
