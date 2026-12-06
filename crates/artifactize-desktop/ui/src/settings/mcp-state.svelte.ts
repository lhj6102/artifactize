// The MCP tab's facts (J-SET-MCP): the library's MCP settings (the built-in Artifactize server
// pinned first, then the person's servers), the server form while it is open, the server whose
// removal waits for confirmation, and what each agent said it accepts. Every change is a library
// command; the settings are read again after it.
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import {
  call,
  message,
  type ChatBranch,
  type ChatMcpCapabilities,
  type ChatMcpEdit,
  type ChatMcpServer,
  type ChatMcpSettings,
  type ChatMcpTransport,
  type ChatMcpTransportKind,
  type Commands,
} from "../ipc/client";

/** A transport as the tab names it. */
export const TRANSPORT_NAMES: Record<ChatMcpTransportKind, string> = { stdio: "stdio", http: "HTTP", sse: "SSE" };

/** A project Chat knows, by its name, and a folder of it the library resolves to its root. */
export type McpProject = { name: string; root: string };

/** One environment variable or header of the form. Its value is write-only: a saved one shows
 * its name alone, and a value typed for it replaces the saved one. */
export type SecretRow = { key: string; value: string; saved: boolean; removed: boolean };

/** The server form: a new server (`original` null) or a saved one by its saved name. */
export type McpDraft = {
  original: string | null;
  enabled: boolean;
  name: string;
  transport: ChatMcpTransportKind;
  /** The transport the server was saved with: its saved secrets go when it changes. */
  savedTransport: ChatMcpTransportKind | null;
  command: string;
  argsText: string;
  url: string;
  scope: "allProjects" | "projects";
  roots: string[];
  secrets: SecretRow[];
};

/** What an agent said it accepts: its answer, `null` while it has not said, a failure, or still
 * being asked. */
export type Accepts = { kind: "known"; capabilities: ChatMcpCapabilities | null } | { kind: "failed"; error: string } | { kind: "loading" };

const blankDraft = (): McpDraft => ({
  original: null,
  enabled: true,
  name: "",
  transport: "stdio",
  savedTransport: null,
  command: "",
  argsText: "",
  url: "",
  scope: "allProjects",
  roots: [],
  secrets: [],
});

function draftOf(server: ChatMcpServer): McpDraft {
  const transport = server.transport;
  return {
    ...blankDraft(),
    original: server.name,
    enabled: server.enabled,
    name: server.name,
    transport: transport.kind,
    savedTransport: transport.kind,
    command: transport.kind === "stdio" ? transport.command : "",
    argsText: transport.kind === "stdio" ? transport.args.join("\n") : "",
    url: transport.kind === "stdio" ? "" : transport.url,
    scope: server.scope.kind,
    roots: server.scope.kind === "projects" ? [...server.scope.roots] : [],
    secrets: server.secretKeys.map((key) => ({ key, value: "", saved: true, removed: false })),
  };
}

/** The edit the library takes for `draft`: saved secrets are kept unless removed or replaced,
 * and only while the transport is the one they were saved with. */
export function editOf(draft: McpDraft): ChatMcpEdit {
  const transport: ChatMcpTransport =
    draft.transport === "stdio"
      ? { kind: "stdio", command: draft.command.trim(), args: draft.argsText.split("\n").filter((arg) => arg.trim() !== "") }
      : { kind: draft.transport, url: draft.url.trim() };
  const keep = draft.transport === draft.savedTransport;
  const secrets: Record<string, string | null> = {};
  for (const row of draft.secrets) {
    if (row.saved) {
      if (!keep) continue;
      if (row.removed) secrets[row.key] = null;
      else if (row.value !== "") secrets[row.key] = row.value;
    } else if (row.key.trim() !== "" || row.value !== "") {
      secrets[row.key.trim()] = row.value;
    }
  }
  return {
    name: draft.name.trim(),
    enabled: draft.enabled,
    scope: draft.scope === "allProjects" ? { kind: "allProjects" } : { kind: "projects", roots: draft.roots },
    transport,
    secrets,
  };
}

/** The projects Chat knows, one each, from the branches it lists: the shortest folder of each,
 * its main checkout where it has one. */
function projectsOf(branches: ChatBranch[]): McpProject[] {
  const projects: Record<string, string> = {};
  for (const branch of branches) {
    const known = projects[branch.project];
    if (known === undefined || branch.workspace.length < known.length) projects[branch.project] = branch.workspace;
  }
  return Object.entries(projects)
    .map(([name, root]) => ({ name, root }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

export class McpState {
  /** The library's MCP settings, the built-in server's state for `project`. */
  settings = $state.raw<ChatMcpSettings | null>(null);
  /** Why reading or changing the settings failed. */
  error = $state<string | null>(null);
  /** The projects Chat knows, for the built-in server's switch and a server's scope. */
  projects = $state.raw<McpProject[]>([]);
  /** The project the built-in server's switch is for, by a folder of it; `null` for the
   * default every project without its own choice takes. */
  project = $state<string | null>(null);
  /** The server form while it is open. */
  draft = $state<McpDraft | null>(null);
  formError = $state<string | null>(null);
  saving = $state(false);
  /** The server whose removal waits for confirmation, and what the library said about it. */
  removing = $state<{ name: string; busy: boolean; error: string | null } | null>(null);
  /** The servers whose switch is being turned over. */
  readonly switching = new SvelteSet<string>();
  builtInBusy = $state(false);
  /** The agent whose transports the form checks the server against, once one is chosen. */
  agent = $state<string | null>(null);
  /** What each agent said it accepts, by its ID. */
  readonly accepts = new SvelteMap<string, Accepts>();

  readonly #commands: Commands;
  /** Numbers the reads: only the newest answer is shown. */
  #reads = 0;

  constructor(commands: Commands) {
    this.#commands = commands;
  }

  async load() {
    await Promise.all([this.read(), this.#readProjects()]);
  }

  /** Read the settings again, the built-in server's state for the chosen project. */
  async read() {
    const read = ++this.#reads;
    try {
      const settings = await call(this.#commands.chatMcpList(this.project));
      if (read === this.#reads) {
        this.settings = settings;
        this.error = null;
      }
    } catch (failure) {
      if (read === this.#reads) this.error = message(failure);
    }
  }

  async #readProjects() {
    try {
      this.projects = projectsOf(await call(this.#commands.chatBranches()));
    } catch {
      // Without Chat's branches, the switch is for every project and a scope lists only the
      // roots a server already has.
      this.projects = [];
    }
  }

  /** The name a root is shown by: its project's, or the folder itself. */
  rootName(root: string): string {
    return this.projects.find((project) => project.root === root)?.name ?? root;
  }

  /** Show the built-in server's switch for `project` (`null`: the default). */
  async chooseProject(project: string | null) {
    this.project = project;
    await this.read();
  }

  /** Turn the built-in server on or off for the chosen project, or by default; `null` gives
   * the project back the default. */
  async setBuiltIn(enabled: boolean | null): Promise<boolean> {
    this.builtInBusy = true;
    try {
      await call(this.#commands.chatMcpSetBuiltinEnabled(this.project, enabled));
      await this.read();
      return true;
    } catch (failure) {
      this.error = message(failure);
      return false;
    } finally {
      this.builtInBusy = false;
    }
  }

  /** Turn a server on or off for the sessions started from now on. */
  async setEnabled(name: string, enabled: boolean): Promise<boolean> {
    this.switching.add(name);
    try {
      await call(this.#commands.chatMcpSetEnabled(name, enabled));
      await this.read();
      return true;
    } catch (failure) {
      this.error = message(failure);
      return false;
    } finally {
      this.switching.delete(name);
    }
  }

  openAdd() {
    this.draft = blankDraft();
    this.formError = null;
  }

  openEdit(server: ChatMcpServer) {
    this.draft = draftOf(server);
    this.formError = null;
  }

  closeForm() {
    this.draft = null;
    this.formError = null;
  }

  addSecret() {
    this.draft?.secrets.push({ key: "", value: "", saved: false, removed: false });
  }

  /** Take a typed row away, or mark a saved one to be removed (again to keep it). */
  removeSecret(at: number) {
    const draft = this.draft;
    const row = draft?.secrets[at];
    if (!draft || !row) return;
    if (row.saved) row.removed = !row.removed;
    else draft.secrets.splice(at, 1);
  }

  /** Save the form: the library validates it and says what it refuses. */
  async save() {
    const draft = this.draft;
    if (!draft || this.saving) return;
    this.saving = true;
    this.formError = null;
    const edit = editOf(draft);
    try {
      await call(draft.original === null ? this.#commands.chatMcpAdd(edit) : this.#commands.chatMcpEdit(draft.original, edit));
      this.draft = null;
      await this.read();
    } catch (failure) {
      this.formError = message(failure);
    } finally {
      this.saving = false;
      // A typed value leaves the state once it was submitted, saved or refused.
      for (const row of this.draft?.secrets ?? []) row.value = "";
    }
  }

  openRemove(name: string) {
    this.removing = { name, busy: false, error: null };
  }

  async remove() {
    const removing = this.removing;
    if (!removing || removing.busy) return;
    this.removing = { ...removing, busy: true, error: null };
    try {
      await call(this.#commands.chatMcpRemove(removing.name));
      this.removing = null;
      if (this.draft?.original === removing.name) this.closeForm();
      await this.read();
    } catch (failure) {
      this.removing = { ...removing, busy: false, error: message(failure) };
    }
  }

  /** Ask what `agent` accepts: as last recorded, or from the agent itself (`refresh`). */
  async readAccepts(agent: string, refresh: boolean) {
    if (!refresh && this.accepts.has(agent)) return;
    this.accepts.set(agent, { kind: "loading" });
    try {
      this.accepts.set(agent, { kind: "known", capabilities: await call(this.#commands.chatMcpCapabilities(agent, refresh)) });
    } catch (failure) {
      this.accepts.set(agent, { kind: "failed", error: message(failure) });
    }
  }
}
