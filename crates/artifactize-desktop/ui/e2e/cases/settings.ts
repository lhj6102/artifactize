// Settings: the modal and its tabs, the Agents tab's one list (the agents' own CLI sign-ins and
// what each can do, the API providers' keys, custom providers and their models, the Registry),
// opening on Agents for a new person, the MCP servers Chat gives its agents, the scheduled
// verifies, the team store (GitHub sign-in, teams, CI tokens, pushes) and the sign-off grace.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { renameSync } from "node:fs";
import { isDeepStrictEqual } from "node:util";
import { AGY_LINK, AGY_MENTION_ANSWER, AGY_MENTION_PROMPT, AGY_PLAN_ARTIFACTS, AGY_PLAN_PROMPT, AGY_PLAN_REVISE, AGY_PLAN_STEP, AGY_PLAN_TITLE, AGY_SAVED_PROMPT, AGY_SAVED_REPLY, AGY_SAVED_TITLE, AGY_STOP_FINAL, AGY_STOP_PROMPT, AGY_STOP_TOOL } from "../fixtures/agy-protocol.ts";
import { AGY_ANSWER, AGY_COMMAND, AGY_COMMAND_ANSWER, AGY_COMMAND_EXIT, AGY_COMMAND_OUTPUT, AGY_COMMAND_TITLE, AGY_MODELS, AGY_PARTIAL, AGY_PERMISSION_FILES, AGY_PERMISSION_OPTIONS, AGY_PERMISSION_PROMPT, AGY_PERMISSION_TITLE, AGY_PROMPT, AGY_REVIEW_MODEL, agyChose, antigravity, SIGN_IN_CODE, SIGN_IN_URL } from "../fixtures/antigravity.ts";
import { browserHandoffs, standInBrowser } from "../fixtures/browser.ts";
import { claudeCode } from "../fixtures/claude.ts";
import { artifactizeAsync, cliJson, createEmpty, createEvals, createProject, createRelease, declareRelease, environment, newFixture, request, savedRuns, signoffGrace, type Fixture } from "../fixtures/repo.ts";
import { nodeProgram, portablePath, registryPlatform, samePath } from "../platform.ts";
import { appendText, asNativePath, nativePath, readText, readTextIfExists, realNativePath, serveLoopbackHttp, writeText } from "../portable.ts";
import { scenario, type Scenario } from "../scenario.ts";
import { ACP_START_TIMEOUT } from "../views/chat.ts";

/** Settings can run the CLI version command and sign-in status probe in sequence (30 s each). */
const AGENT_SETUP_TIMEOUT = 65_000;

const KEY = "sk-environment-0123456789";
const SAVED = "gm-saved-0123456789";
/** An MCP server's header value: write-only, so Settings never shows it again. */
const MCP_HEADER = "Bearer mcp-e2e-0123456789";
const MCP_URL = "https://mcp.example.invalid/mcp";
/** The team store's session for alice, and the CI token it issues once. */
const SESSION = "azs_e2esession0123456789abcdef";
const CI_TOKEN = "azt_e2ecitoken0123456789abcdef";
/** The code GitHub asks alice to enter. */
const USER_CODE = "WDJB-MJHT";

/** The keys and custom providers this machine has set up, as `provider list --json` prints them. */
async function providers(fixture: Fixture): Promise<{ keys: { provider: string; source: string; saved: boolean }[]; custom: Record<string, unknown> }> {
  // The same environment the app has: no other API key, so a key the CLI lists is the one saved here.
  const listed = await artifactizeAsync(fixture, ["provider", "list", "--json"], settingsEnvironment(fixture));
  assert.equal(listed.status, 0, listed.stderr);
  return JSON.parse(listed.stdout);
}

/** The app's environment for a Settings scenario: an OpenAI key from the environment only. */
function settingsEnvironment(fixture: Fixture): NodeJS.ProcessEnv {
  return { ...environment(fixture), OPENAI_API_KEY: KEY, ANTHROPIC_API_KEY: undefined, GEMINI_API_KEY: undefined };
}

/** The version the Registry stand-in pins. */
const REGISTRY_VERSION = "2.4.1";

/** The built-in agents and API providers, as Settings lists them. */
const AGENTS = ["Claude", "Codex", "Antigravity", "OpenCode", "Copilot", "Cursor", "Goose", "pi"];
const API_PROVIDERS = ["OpenAI", "Anthropic", "Gemini API"];

export const scenarios: Scenario[] = [
  scenario({
    id: "settings-keys",
    title: "Settings opens over the screen on Agents and closes by Close, its button or a click outside, the screen beneath as it was; its one list groups the agents and the API providers, each with its connection and what it can do, and an API provider's key says where it comes from without its value, and is saved and removed",
    journeys: ["J-SETTINGS", "J-SET-AGENTS", "J-SET-KEY"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      return { fixture, args: ["--repo", fixture.repo], env: settingsEnvironment(fixture), data: null };
    },
    run: async (app, { fixture }) => {
      await app.graph.node("a:release");
      const beneath = await app.graph.title();
      await app.settings.open();
      let shown = await app.settings.until((each) => each.entries.some((entry) => entry.name === "OpenAI"), "the agents and API providers listed");
      assert.deepEqual(shown.tabs, [
        { name: "Agents", selected: true },
        { name: "MCP", selected: false },
        { name: "Usage", selected: false },
        { name: "Review", selected: false },
        { name: "Notifications", selected: false },
        { name: "Schedules", selected: false },
        { name: "Team store", selected: false },
      ]);
      const group = (name: string) => shown.entries.filter((entry) => entry.group === name).map((entry) => entry.name);
      assert.deepEqual(group("Agents"), [...AGENTS, "Add from Registry", "Custom agent"]);
      assert.deepEqual(group("API providers"), [...API_PROVIDERS, "Custom provider"]);
      // No agent's CLI is on PATH: none is connected; a Chat-only agent shows no Review.
      shown = await app.settings.until((each) => each.entries.find((entry) => entry.name === "Claude")?.connection === "Not connected", "Claude not connected");
      const row = (name: string) => shown.entries.find((entry) => entry.name === name);
      assert.deepEqual(row("Claude")?.caps, ["(Chat)", "(Review)"]);
      assert.deepEqual(row("Antigravity")?.caps, ["(Chat)", "(Review)"]);
      assert.deepEqual(row("pi")?.caps, ["(Chat)"], "an agent without a reviewer harness shows no Review");
      // OpenAI's key from the environment: connected, for Chat and Review.
      assert.deepEqual([row("OpenAI")?.connection, ...(row("OpenAI")?.caps ?? [])], ["Connected", "Chat", "Review"]);
      shown = await app.settings.tab("Review");
      assert.match(shown.text, /Sign-off idle grace/);
      await app.settings.tab("Agents");
      await app.settings.entry("OpenAI");
      await app.settings.factUntil("key-openai", (text) => text === "set from the environment (OPENAI_API_KEY)", "the OpenAI key is set from its variable");
      assert.equal(await app.settings.fact("provider-state"), "Key set");
      assert.equal(await app.settings.value("provider-key"), "", "the environment key is not prefilled");
      assert.equal(await app.settings.exposes(KEY), false, "the environment key is absent from Settings' text and field values");
      await app.settings.entry("Gemini API");
      await app.settings.factUntil("key-gemini", (text) => text === "not set", "no Gemini key");
      await app.settings.enter("provider-key", SAVED);
      await app.settings.button("Save key");
      await app.settings.factUntil("key-gemini", (text) => text === "saved here", "the Gemini key saved");
      assert.equal(await app.settings.value("provider-key"), "", "the key left the field");
      assert.equal(await app.settings.exposes(SAVED), false, "the saved key is absent from Settings' text and field values");
      assert.ok((await providers(fixture)).keys.some((key) => key.provider === "gemini" && key.source === "saved"), "the CLI uses the saved key");
      await app.settings.until((each) => each.entries.find((entry) => entry.name === "Gemini API")?.connection === "Connected", "Gemini API connected by its saved key");
      await app.settings.button("Remove saved key");
      await app.settings.factUntil("key-gemini", (text) => text === "not set", "the saved key removed");
      const gemini = (await providers(fixture)).keys.find((key) => key.provider === "gemini");
      assert.deepEqual(gemini && { source: gemini.source, saved: gemini.saved }, { source: "absent", saved: false }, "the CLI has no Gemini key any more");
      // Each way of closing leaves the screen beneath as it was.
      await app.settings.close("Close");
      assert.equal(await app.graph.title(), beneath);
      await app.settings.open();
      await app.settings.close("Settings");
      await app.settings.open();
      await app.settings.close("outside");
      assert.equal(await app.graph.title(), beneath);
    },
  }),

  scenario({
    id: "settings-onboard",
    title: "with no agent signed in and no API provider set up, the app opens Settings on Agents when it starts, over the screen beneath, which closing shows as it was",
    journeys: ["J-ONBOARD"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      // An alias with no underlying key must not count as a connected provider.
      cliJson(fixture, ["provider", "add", "work-alias", "--alias", "openai"]);
      const env = { ...environment(fixture), OPENAI_API_KEY: undefined, ANTHROPIC_API_KEY: undefined, GEMINI_API_KEY: undefined };
      return { fixture, args: ["--repo", fixture.repo], env, data: null };
    },
    run: async (app) => {
      const shown = await app.settings.until((each) => each.tabs.some((tab) => tab.name === "Agents" && tab.selected) && each.entries.some((entry) => entry.name === "work-alias"), "Settings opened on Agents by itself with the unconfigured alias");
      assert.ok(shown.entries.every((entry) => entry.connection !== "Connected"), "nothing is connected");
      await app.settings.close("Close");
      await app.graph.node("a:release");
    },
  }),

  scenario({
    id: "settings-custom",
    title: "+ Custom provider adds an endpoint by name, API and base URL, which the CLI lists; its List models lists each model by name with its ID and what it serves, and Remove provider removes it",
    journeys: ["J-SET-CUSTOM", "J-SET-MODELS"],
    prepare: async (own) => {
      const fixture = createEmpty(own);
      const endpoint = await serveLoopbackHttp((request, response) => {
        request.resume();
        const listed = request.url === "/v1/models";
        response.writeHead(listed ? 200 : 404, { "content-type": "application/json" });
        response.end(JSON.stringify(listed ? { object: "list", data: [{ id: "lab-model", object: "model", created: 0, owned_by: "lab" }] } : {}));
      });
      own.defer(() => endpoint.close());
      return { fixture, env: settingsEnvironment(fixture), data: { url: `${endpoint.url}/v1` } };
    },
    run: async (app, { fixture, data: { url } }) => {
      await app.settings.open();
      await app.settings.entry("Custom provider");
      await app.settings.enter("custom-name", "lab");
      await app.settings.choose("custom-kind", "endpoint");
      await app.settings.select("custom-api", "OpenAI Chat Completions");
      await app.settings.enter("custom-url", url);
      await app.settings.button("Save");
      const shown = await app.settings.until((each) => each.entries.some((entry) => entry.name === "lab" && entry.chosen), "lab saved and chosen");
      assert.equal(shown.entries.find((entry) => entry.name === "lab")?.group, "API providers", "listed under the API providers");
      assert.deepEqual((await providers(fixture)).custom, { lab: { kind: "endpoint", api: "openai-chat", url, key: false } });
      await app.settings.button("List models");
      assert.deepEqual(await app.settings.modelsUntil((models) => models.length > 0, "the endpoint's models listed"), ["lab-model · lab-model"]);
      await app.settings.until((each) => /lab-model\s*lab-model\s*Chat · Review/.test(each.text), "the model says it serves Chat and Review");
      await app.settings.button("Remove provider");
      await app.settings.until((each) => !each.entries.some((entry) => entry.name === "lab"), "lab removed");
      assert.deepEqual((await providers(fixture)).custom, {});
    },
  }),

  scenario({
    id: "settings-agent-sign-in",
    title: "Claude signs in through its CLI, then Chat and Review are ready and the CLI's model appears in the Chat picker without installing an adapter; the CLI also signs out and Check again reads a sign-in done elsewhere",
    journeys: ["J-SET-SIGN-IN", "J-SET-CAPABILITIES"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      const env = claudeCode(fixture, standInBrowser(fixture, environment(fixture)));
      return { fixture, args: ["--repo", fixture.repo], env, data: { signedIn: nativePath(own.root, "claude-signed-in") } };
    },
    run: async (app, { data: { signedIn } }) => {
      await app.settings.open();
      await app.settings.entry("Claude");
      await app.settings.factUntil("agent-state", (text) => text === "Not signed in", "Claude Code reports it is not signed in");
      assert.equal(await app.settings.setupFact("Login kept by"), "Claude Code");
      assert.equal(await app.settings.setupFact("Review"), "artifactize harness");
      assert.match((await app.settings.setupFact("CLI")) ?? "", / · 2\.1\.332$/, "the version belongs to the Claude CLI");
      assert.equal(await app.settings.setupFact("Chat"), "ACP · built into artifactize");
      await app.settings.button("Sign in");
      await app.settings.factUntil("agent-state", (text) => text === "Signed in", "signed in through the browser");
      assert.equal(await app.settings.setupFact("Account"), "person@example.com");
      await app.settings.until((each) => {
        const claude = each.entries.find((entry) => entry.name === "Claude");
        return claude?.connection === "Connected" && claude.caps.join(" ") === "Chat Review";
      }, "Claude is connected and ready for Chat and Review");
      assert.equal(await app.settings.setupFact("Chat"), "ACP · built into artifactize");
      await app.settings.close("Close");
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model("Fixture Sonnet");
      assert.match(await app.chat.selected(), /^Claude · Fixture Sonnet(?: · |$)/);
      await app.settings.open();
      await app.settings.entry("Claude");
      await app.settings.factUntil("agent-state", (text) => text === "Signed in", "the same Claude CLI is signed in");
      await app.settings.button("Sign out");
      await app.settings.factUntil("agent-state", (text) => text === "Not signed in", "signed out");
      // Signed in elsewhere, in a terminal: Check again asks Claude Code again.
      writeText(signedIn, "claude.ai");
      await app.settings.button("Check again");
      await app.settings.factUntil("agent-state", (text) => text === "Signed in", "Check again shows it signed in");
    },
  }),

  scenario({
    id: "terminal-chat-and-agent-update",
    title: "Open a terminal session from the project’s Chat Pane, replay and continue it, then queue its agent’s update behind the active turn",
    journeys: ["J-CHAT-AGENT-SESSIONS", "J-SET-AGENT-UPDATE"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      const native = antigravity(fixture, environment(fixture));
      renameSync(native.data.staged, native.data.installed);
      writeText(native.data.version, "1.5.22");
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      return { fixture, args: ["--repo", fixture.repo], ...native, env: { ...native.env, DESKTOP_TEST_AGY_SAVED: "1", DESKTOP_TEST_AGY_LONG_HISTORY: "1" } };
    },
    run: async (app, { data: { version, answer } }) => {
      await app.mode("Chat");
      await app.chat.discoverAgent("Antigravity");
      // Discovery waits for Workspace Trust: nothing of the agent's is listed before it.
      await app.chat.trustWorkspace(async () => {
        assert.equal(await app.chat.listsAgentSession(AGY_SAVED_TITLE), false, "the agent's sessions are not listed before the workspace is trusted");
      });
      await app.chat.openAgentSession(AGY_SAVED_TITLE, "Antigravity");
      await app.chat.says(AGY_SAVED_PROMPT);
      await app.chat.says(AGY_SAVED_REPLY);
      await app.chat.says("Only a bounded portion of the agent’s saved history could be shown.");
      await app.chat.send(AGY_PROMPT, false);
      await app.chat.says(AGY_PARTIAL);
      await app.chat.working();
      await app.settings.open();
      await app.settings.entry("Antigravity");
      await app.until(async () => ((await app.settings.setupFact("CLI")) ?? "").endsWith("1.5.22"), "the installed version is visible", AGENT_SETUP_TIMEOUT);
      await app.settings.button("Update");
      await app.settings.until((shown) => shown.text.includes("Updates after this agent’s running Chat turns finish."), "the update is pending behind the turn");
      assert.equal(readText(version), "1.5.22", "the CLI has not run its updater while Chat is active");
      await app.settings.close("Close");
      writeText(answer, "finish the ACP turn");
      await app.chat.says(AGY_ANSWER);
      await app.chat.finished();
      await app.settings.open();
      await app.settings.entry("Antigravity");
      await app.until(async () => ((await app.settings.setupFact("CLI")) ?? "").endsWith("1.5.23"), "Settings shows the version that the updater installed", AGENT_SETUP_TIMEOUT);
    },
  }),

  scenario({
    id: "settings-antigravity",
    title: "Antigravity's Review is marked experimental; its setup checks its CLI installation and version, cancels and finishes sign-in by hand, keeps Chat ready while Review needs a newer CLI and says which, lists its account's models for Chat and Review, trusts the workspace in Chat, runs a command the agent offers and shows the context it uses and what the session, today and the project cost, which Settings' Usage tab sums per agent, project and day, names a file, an Artifact and a Run with @, revises then accepts a plan, stops a turn, revokes trust, and signs out",
    journeys: ["J-SET-ANTIGRAVITY", "J-SET-SIGN-IN", "J-SET-CAPABILITIES", "J-CHAT-SEND", "J-CHAT-STOP", "J-CHAT-COMMANDS", "J-CHAT-USAGE", "J-CHAT-USAGE-DETAIL", "J-SET-USAGE", "J-CHAT-MENTION", "J-CHAT-PLAN"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      return { fixture, args: ["--repo", fixture.repo], ...antigravity(fixture, standInBrowser(fixture, environment(fixture))) };
    },
    run: async (app, { fixture, data: { staged, installed, version, answer, prompts, starts, consent } }) => {
      const launches = () => (readTextIfExists(starts) ?? "").trim().split("\n").filter(Boolean)
        .map((line) => JSON.parse(line) as { cwd: string; consent: boolean });
      const workspaceLaunches = () => launches().filter(({ cwd }) => samePath(asNativePath(cwd), fixture.repo));
      const notLaunched = () => assert.deepEqual(workspaceLaunches(), [], "the ACP agent did not start in the untrusted checkout");
      const pendingTrust = async () => {
        notLaunched();
        assert.equal(readTextIfExists(prompts), null, "the agent got no prompt while Trust waited");
      };
      const status = (ok: (text: string) => boolean, what: string) => app.settings.factUntil("agent-state", ok, what);
      await app.settings.open();
      await app.settings.entry("Antigravity");
      await status((text) => text === "Not installed", "Antigravity CLI not installed");
      assert.equal(await app.settings.setupFact("Login kept by"), "Antigravity CLI");
      assert.equal(await app.settings.setupFact("Review"), "artifactize harness · experimental");
      assert.match((await app.settings.setupFact("Isolation")) ?? "", /natively/);
      assert.equal(await app.settings.usable("How to install"), true);
      renameSync(staged, installed);
      await app.settings.button("Check again");
      await status((text) => text === "Too old", "the installed CLI is too old");
      assert.match((await app.settings.setupFact("CLI")) ?? "", /1\.5\.0; needs 1\.5\.1$/, "its version and the version it needs");
      writeText(version, "not-a-version");
      await app.settings.button("Check again");
      await status((text) => text.startsWith("Cannot read the Antigravity CLI version"), "the CLI’s probe failure is not an old version");
      writeText(version, "1.5.1");
      await app.settings.button("Check again");
      await status((text) => text === "Not signed in", "Antigravity CLI signed out");
      await app.settings.button("Sign in");
      await status((text) => text === "Signing in", "the sign-in in progress");
      await app.settings.button("Finish by hand");
      assert.equal(await app.settings.shownAddress(), SIGN_IN_URL);
      await app.eventually(() => browserHandoffs(fixture).includes(SIGN_IN_URL), "the fixture browser got the CLI's sign-in URL");
      await app.settings.button("Cancel sign-in");
      await app.settings.until((each) => /sign-in was cancelled/.test(each.text), "the sign-in was cancelled");
      await status((text) => text === "Not signed in", "the CLI stayed signed out after cancellation");
      await app.settings.button("Sign in");
      await app.settings.button("Finish by hand");
      assert.equal(await app.settings.shownAddress(), SIGN_IN_URL);
      await app.settings.enterCode(SIGN_IN_CODE);
      await app.settings.button("Finish sign-in");
      await status((text) => text === "Signed in", "Antigravity CLI signed in with Google");
      const caps = (expected: string[], what: string) => app.settings.until((each) => isDeepStrictEqual(each.entries.find((entry) => entry.name === "Antigravity")?.caps, expected), what);
      await caps(["Chat", "(Review)"], "Chat is ready while the CLI is too old for Review");
      assert.equal(await app.settings.setupFact("Review"), "artifactize harness · experimental; needs 1.6.2");
      await app.settings.button("List models");
      const models = await app.settings.modelsUntil((list) => list.length === AGY_MODELS.length, "the CLI's account models");
      assert.deepEqual(models, AGY_MODELS.map(({ name, value }) => `${name} · ${value}`));
      writeText(version, "1.6.2");
      await app.settings.button("Check again");
      await caps(["Chat", "Review"], "the newer CLI runs Review too");
      assert.equal(await app.settings.setupFact("Review"), "artifactize harness · experimental");
      await app.settings.button("List models");
      await app.settings.modelsUntil((list) => isDeepStrictEqual(list, [...AGY_MODELS, AGY_REVIEW_MODEL].map(({ name, value }) => `${name} · ${value}`)), "Review's model once, after Chat's");
      assert.ok(launches().length > 0, "List models exercised the ACP launch recorder in an isolated directory");
      notLaunched();
      await app.settings.close("Close");
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(AGY_MODELS[1].name);
      await app.chat.enter("/");
      assert.deepEqual(await app.chat.composeState(), { draft: "/", commands: false, trust: false }, "focusing and typing in the untrusted composer offers neither commands nor a Trust prompt");
      notLaunched();
      // A link goes with the message; it waits in the composer through the Trust dialog.
      await app.chat.attachLink(AGY_LINK);
      await app.chat.send(AGY_PROMPT, false);
      await app.chat.trustWorkspace(pendingTrust, "Cancel");
      assert.deepEqual(await app.chat.composeState(), { draft: AGY_PROMPT, commands: false, trust: false }, "declining keeps the draft without starting the agent");
      notLaunched();
      await app.chat.sendTyped();
      const trust = await app.chat.trustWorkspace(async () => {
        await pendingTrust();
        writeText(consent, "about to click Trust and continue");
      });
      assert.match(trust.agent, /Antigravity.*antigravity/, `trust dialog names the agent: ${trust.agent}`);
      assert.ok(trust.scope.includes(portablePath(realNativePath(fixture.repo))), `trust dialog names the repository scope: ${trust.scope}`);
      assert.equal(trust.executable, portablePath(realNativePath(installed)), "trust dialog names the resolved executable");
      // ACP pins the whole launch chain (shim, interpreter, entry): the fingerprint is that
      // chain's digest.
      assert.match(trust.sha256, /^[0-9a-f]{64}$/, "trust dialog shows the launcher's SHA-256 fingerprint");
      await app.chat.says(AGY_PROMPT);
      await app.chat.says(AGY_PARTIAL);
      await app.chat.working();
      const working = workspaceLaunches();
      assert.ok(working.length > 0, "Trust and continue started the ACP agent in this checkout");
      assert.ok(working.every((start) => start.consent), "no ACP startup in the checkout preceded consent");
      assert.ok((readTextIfExists(prompts) ?? "").includes(AGY_PROMPT), "trusted, the agent got the prompt");
      const linkedPrompt = (readTextIfExists(prompts) ?? "").trim().split("\n").at(-1) ?? "[]";
      assert.ok((JSON.parse(linkedPrompt) as { type?: string; uri?: string }[]).some((part) => part.type === "resource_link" && part.uri === AGY_LINK), `the agent got the attached link: ${linkedPrompt}`);
      await app.chat.says(AGY_LINK);
      writeText(answer, "finish the ACP turn");
      await app.chat.says(AGY_ANSWER);
      await app.chat.showsImage("Image (image/png)");
      await app.chat.finished();
      // The agent runs a command, then asks before it edits two files: the card shows the edit
      // with every diff and offers its options, and the one chosen reaches it.
      await app.chat.send(AGY_PERMISSION_PROMPT, false);
      const diffs = AGY_PERMISSION_FILES.map((path) => `Diff for ${path}`);
      const asked = await app.chat.permissionUntil(AGY_PERMISSION_TITLE, (card) => card.status === "Waiting", "the permission card waits for an answer", ACP_START_TIMEOUT);
      assert.deepEqual(asked.options, AGY_PERMISSION_OPTIONS.map(({ name }) => name));
      assert.deepEqual(asked.diffs, diffs, "the card shows the tool call it is about, every diff");
      const command = await app.chat.tool(AGY_COMMAND_TITLE);
      assert.equal(command.output, AGY_COMMAND_OUTPUT.join(""), "the command's output as it was written");
      assert.equal(command.exitCode, String(AGY_COMMAND_EXIT), "the command's exit code");
      assert.equal(command.reason, AGY_COMMAND_OUTPUT[0].trim(), "a failed command says why on its line");
      await app.chat.choosePermission(AGY_PERMISSION_TITLE, "Allow once");
      await app.chat.says(agyChose("allow-once"));
      await app.chat.permissionUntil(AGY_PERMISSION_TITLE, (card) => card.status === "Chosen: Allow once" && card.options.length === 0 && card.folded, "the card records the choice, folded to its one line");
      await app.chat.finished();
      assert.deepEqual((await app.chat.tool(AGY_PERMISSION_TITLE)).diffs, diffs, "the edit shows every diff");
      // A new session in the now-trusted workspace offers its agent's commands before Send.
      const beforeCommand = readTextIfExists(prompts);
      await app.chat.create(AGY_MODELS[1].value);
      assert.equal(await app.chat.command("/rel", AGY_COMMAND.name), `/${AGY_COMMAND.name} `);
      assert.equal(readTextIfExists(prompts), beforeCommand, "the first command was offered without prompting");
      await app.chat.attachLink(AGY_LINK);
      await app.chat.sendTyped();
      await app.chat.says(AGY_COMMAND_ANSWER);
      await app.chat.finished();
      const commandPrompt = (readTextIfExists(prompts) ?? "").trim().split("\n").at(-1) ?? "";
      assert.deepEqual(JSON.parse(commandPrompt), [
        { type: "text", text: `/${AGY_COMMAND.name} ` },
        { type: "resource_link", uri: AGY_LINK, name: AGY_LINK },
      ], "the command reached the agent as typed, with its attachment and no preamble");
      await app.chat.usage("25%", "50k of 200k tokens, $0.42");
      // A click on the gauge opens what the session, today and its project cost, as Chat sums
      // the agent's reports; Usage in Settings shows the same cost per agent, project and day.
      assert.deepEqual(await app.chat.usagePopoverUntil((sums) => sums["This session"] === "$0.42", "the popover sums the reported cost"), {
        Context: "50k of 200k tokens",
        "This session": "$0.42",
        Today: "$0.42",
        "This project": "$0.42",
      });
      await app.chat.usageInSettings();
      await app.settings.until((shown) => shown.tabs.some((tab) => tab.name === "Usage" && tab.selected), "Settings opened on its Usage tab");
      assert.deepEqual(await app.settings.tableUntil("Chat cost by agent", (rows) => rows.length > 0, "Chat's cost per agent"), [["Antigravity", "$0.42"]]);
      const days = await app.settings.tableUntil("Chat cost by day", (rows) => rows.length > 0, "Chat's cost per day");
      assert.deepEqual(days.map((row) => row.slice(1)), [["Antigravity", "repo", "$0.42"]], "the day's agent and project with what they cost");
      await app.settings.close("Close");
      // Leaving plan mode is a plan card: the plan, its steps and the Artifacts it may touch.
      // Revise… answers with the agent's reject option and leaves a follow-up in the composer,
      // unsent; sent, the agent plans again, and Accept answers with its allow option.
      await app.chat.send(AGY_PLAN_PROMPT, false);
      const proposed = await app.chat.planUntil(AGY_PLAN_TITLE, (card) => card.status === "Waiting" && card.touches.length > 0, "the plan card waits with its estimate");
      assert.deepEqual(proposed.actions, ["Accept", "Revise…", "Reject"]);
      assert.deepEqual(proposed.plan, ["Rewrite release/notes.md", "Check the wording"], "the plan reads as Markdown");
      assert.deepEqual(proposed.code, ["release/notes.md"], "the plan's inline code reads as code");
      assert.deepEqual(proposed.steps, [AGY_PLAN_STEP], "the session's latest plan steps");
      assert.deepEqual(proposed.touches, AGY_PLAN_ARTIFACTS, "the Artifact whose folder holds what the plan names");
      const promptsBeforeRevise = readTextIfExists(prompts);
      await app.chat.choosePlan(AGY_PLAN_TITLE, "Revise…");
      await app.chat.says(agyChose("reject-plan"));
      await app.chat.planUntil(AGY_PLAN_TITLE, (card) => card.status === "Rejected" && card.actions.length === 0, "the revised plan's card is settled");
      await app.chat.finished();
      assert.equal((await app.chat.composeState()).draft, AGY_PLAN_REVISE, "Revise… leaves the follow-up in the composer");
      assert.equal(readTextIfExists(prompts), promptsBeforeRevise, "Revise… sends nothing by itself");
      await app.chat.append("keep the old heading");
      await app.chat.sendTyped();
      await app.chat.says(`${AGY_PLAN_REVISE}keep the old heading`);
      await app.chat.planUntil(AGY_PLAN_TITLE, (card) => card.status === "Waiting" && card.actions.length === 3, "the agent asks again with its revised plan");
      await app.chat.choosePlan(AGY_PLAN_TITLE, "Accept");
      await app.chat.says(agyChose("approve-plan"));
      await app.chat.planUntil(AGY_PLAN_TITLE, (card) => card.status === "Accepted" && card.actions.length === 0, "the accepted plan's card is settled");
      await app.chat.finished();
      // `@` names a file of the checkout, an Artifact of its Current and its Run: each waits as
      // a chip, goes to the agent as standard ACP content, and shows under the sent message.
      const [{ id: run }] = savedRuns(fixture);
      await app.chat.write(`${AGY_MENTION_PROMPT} `);
      await app.chat.mention("@notes", "Files", "release/notes.md");
      await app.chat.mention("@sh", "Artifacts", "ship");
      assert.equal(await app.chat.mention("@", "Runs", run), `${AGY_MENTION_PROMPT} @release/notes.md @ship @${run} `);
      assert.deepEqual(await app.chat.attached(), ["release/notes.md", "ship", run], "each named thing waits as a chip");
      await app.chat.sendTyped();
      await app.chat.says(AGY_MENTION_ANSWER);
      await app.chat.finished();
      await app.until(async () => JSON.stringify(await app.chat.sentAttachments()) === JSON.stringify(["release/notes.md", "ship", run]), "the sent message shows what it named");
      const mentionPrompt = JSON.parse((readTextIfExists(prompts) ?? "").trim().split("\n").at(-1) ?? "[]") as { type: string; text?: string; uri?: string; name?: string; resource?: { uri: string; text?: string } }[];
      assert.deepEqual(mentionPrompt.map((part) => part.type), ["text", "resource_link", "resource", "resource"], `the agent got the text and what it named: ${JSON.stringify(mentionPrompt)}`);
      // The message is the prompt's text as typed (after any handoff Chat puts before it).
      assert.ok((mentionPrompt[0].text ?? "").endsWith(`${AGY_MENTION_PROMPT} @release/notes.md @ship @${run} `), `the message reached the agent as typed: ${mentionPrompt[0].text}`);
      assert.equal(mentionPrompt[1].name, "release/notes.md");
      assert.match(mentionPrompt[1].uri ?? "", /^file:\/\/.*\/release\/notes\.md$/, "a file goes as a link to its file URI");
      const [artifact, named] = [mentionPrompt[2].resource, mentionPrompt[3].resource];
      assert.equal(artifact?.uri, "artifactize:artifact/ship");
      assert.match(artifact?.text ?? "", /^Artifactize Artifact ship of this checkout's Current\.\nDefined at \S+\.artf:\d+/, "an Artifact says where it is defined");
      assert.match(artifact?.text ?? "", /\nStatus now: /, "an Artifact says its status now");
      assert.ok((artifact?.text ?? "").includes(`artifactize:run/${run} (WAITING_HUMAN)`), `an Artifact names the checkout's newest Run by its link: ${artifact?.text}`);
      assert.equal(named?.uri, `artifactize:run/${run}`, "a Run goes by the link Artifactize's tools read");
      assert.ok((named?.text ?? "").startsWith(`Artifactize Run ${run}: WAITING_HUMAN.`), `a Run says its verdict: ${named?.text}`);
      assert.match(named?.text ?? "", /Waiting for a person:\n- release\/signoff \(defined at \S+\.artf:\d+\)/, "a Run names the evals that wait for a person, with where they are defined");
      await app.chat.send(AGY_STOP_PROMPT, false);
      await app.chat.permissionUntil(AGY_STOP_TOOL, (card) => card.status === "Waiting", "the agent waits for a permission before Stop", ACP_START_TIMEOUT);
      await app.chat.stop(AGY_STOP_FINAL);
      await app.chat.permissionUntil(AGY_STOP_TOOL, (card) => card.status === "Cancelled" && card.options.length === 0, "Stop keeps the closed card and the final agent update");
      await app.settings.open();
      await app.settings.entry("Antigravity");
      await app.settings.until((each) => each.text.includes(portablePath(realNativePath(fixture.repo))), "the trusted workspace is listed");
      await app.settings.button("Revoke");
      await app.settings.until((each) => /No trusted workspaces\./.test(each.text), "trusted workspace revoked");
      await app.settings.button("Sign out");
      await status((text) => text === "Not signed in", "Antigravity CLI signed out again");
    },
  }),

  scenario({
    id: "settings-mcp",
    title: "The MCP tab pins the built-in Artifactize server first and turns it off for one project, saying its sessions will have no Run references; a server is refused by the library, then added with a write-only header, checked against an agent that does not take its transport, and a Chat session there says it started without it and without Run references; the server is turned off and removed after confirming",
    journeys: ["J-SET-MCP", "J-CHAT-MCP"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      const native = antigravity(fixture, environment(fixture));
      renameSync(native.data.staged, native.data.installed);
      writeText(native.data.version, "1.5.22");
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      return { fixture, args: ["--repo", fixture.repo], env: native.env, data: null };
    },
    run: async (app) => {
      await app.settings.open();
      const shown = await app.settings.tab("MCP");
      let mcp = await app.settings.mcpUntil((each) => each.builtIn !== null, "the MCP settings are read");
      assert.match(shown.text, /^Changes apply from the next session: ACP cannot change the MCP servers of a session that has started\./);
      assert.deepEqual(mcp, { builtIn: { on: true, noRuns: null }, servers: [] }, "the built-in server alone, on");
      // A server the library refuses says why in its words; the refused value leaves the form.
      await app.settings.button("Add server");
      await app.settings.select("mcp-agent", "Claude");
      await app.settings.factUntil("mcp-accepts", (text) => text === "Takes stdio; HTTP and SSE not known yet", "an agent that has not said leaves every transport available");
      await app.settings.enter("mcp-name", "docs search");
      await app.settings.choose("mcp-transport", "http");
      await app.settings.enter("mcp-url", MCP_URL);
      await app.settings.button("Add header");
      await app.settings.enterLabelled("Header", "Authorization");
      await app.settings.enterLabelled("Value of Authorization", MCP_HEADER);
      await app.settings.button("Save");
      await app.settings.until((each) => each.text.includes("MCP server names must be 1–64 ASCII letters, digits, hyphens or underscores."), "the library refuses the name");
      assert.equal(await app.settings.exposes(MCP_HEADER), false, "a submitted value leaves the form, refused or not");
      await app.settings.enter("mcp-name", "docs-search");
      await app.settings.enterLabelled("Value of Authorization", MCP_HEADER);
      await app.settings.button("Save");
      mcp = await app.settings.mcpUntil((each) => each.servers.length === 1, "the saved server is listed");
      assert.deepEqual(mcp.servers, [{ on: true, cells: ["docs-search", "HTTP", MCP_URL, "All projects"] }]);
      assert.equal(await app.settings.exposes(MCP_HEADER), false, "the header's value is never shown");
      // Antigravity, asked, takes stdio servers only: its form says so and keeps HTTP, saved, chosen.
      await app.settings.mcpServer("docs-search", "Edit");
      await app.until(async () => (await app.settings.value("mcp-name")) === "docs-search", "the form holds the saved server");
      await app.settings.select("mcp-agent", "Antigravity");
      await app.settings.button("Ask again");
      await app.settings.factUntil("mcp-accepts", (text) => text === "Takes stdio", "Antigravity said it takes stdio servers only", AGENT_SETUP_TIMEOUT);
      assert.equal(await app.settings.fact("mcp-refused-http"), "Antigravity does not take HTTP servers: sessions with it start without them.");
      assert.equal(await app.settings.radioUsable("mcp-transport", "sse"), false, "a transport the agent does not take cannot be chosen");
      assert.equal(await app.settings.radioUsable("mcp-transport", "http"), true, "the saved transport stays chosen");
      assert.equal(await app.settings.exposes(MCP_HEADER), false, "the saved header shows by its name alone");
      assert.match((await app.settings.read())?.text ?? "", /authorization/, "the saved header's name");
      await app.settings.button("Cancel");
      // Off for this project: its new sessions will have no Run references.
      const [, project] = await app.settings.options("mcp-project");
      await app.settings.select("mcp-project", project);
      assert.equal(await app.settings.toggleBuiltInMcp(), false);
      mcp = await app.settings.mcpUntil((each) => each.builtIn?.noRuns !== null, "the tab says what turning it off means");
      assert.match(mcp.builtIn?.noRuns ?? "", new RegExp(`^New Chat sessions in ${project} will have no Run references`));
      await app.settings.close("Close");
      // A session there starts without the server Antigravity does not take and without Run references.
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(AGY_MODELS[0].name);
      await app.chat.send(`/${AGY_COMMAND.name}`, false);
      await app.chat.trustWorkspace();
      await app.chat.says(AGY_COMMAND_ANSWER);
      await app.chat.finished();
      const notice = await app.chat.mcpNotice((lines) => lines.length === 2, "the session says how it started");
      assert.deepEqual(notice, [
        "No Run references in this session: the Artifactize MCP server was off when it started.",
        "Started without docs-search (the agent does not take HTTP servers).",
      ]);
      await app.chat.openMcpSettings();
      await app.settings.until((each) => each.tabs.some((tab) => tab.name === "MCP" && tab.selected), "MCP settings open from the notice");
      // Turned off, then removed once confirmed; Cancel keeps it.
      assert.equal(await app.settings.toggleMcpServer("docs-search"), false);
      await app.settings.mcpServer("docs-search", "Remove…");
      assert.match(await app.settings.removeMcpAsked(), /docs-search/, "the dialog names the server");
      await app.settings.answerRemoveMcp("Cancel");
      assert.equal((await app.settings.mcp()).servers.length, 1, "Cancel keeps the server");
      await app.settings.mcpServer("docs-search", "Remove…");
      await app.settings.removeMcpAsked();
      await app.settings.answerRemoveMcp("Remove");
      await app.settings.mcpUntil((each) => each.servers.length === 0, "the removed server is gone");
      await app.settings.close("Close");
    },
  }),

  scenario({
    id: "settings-registry",
    title: "+ Add from Registry lists the Registry's agents; choosing one shows its full pinned spec, and nothing is downloaded until its Install's consent, which installs that exact version, listed under Agents and named in its setup",
    journeys: ["J-SET-REGISTRY"],
    prepare: async (own) => {
      const fixture = createEmpty(own);
      const binary = Buffer.from(`fixture agent ${REGISTRY_VERSION}\n`);
      const sha = createHash("sha256").update(binary).digest("hex");
      const downloads = nativePath(own.root, "registry-downloads");
      writeText(downloads, "");
      let source = "";
      const registry = await serveLoopbackHttp((request, response) => {
        request.resume();
        if (request.method === "GET" && request.url === "/registry.json") {
          const agent = {
            id: "fixture-agent", name: "Fixture Agent", version: REGISTRY_VERSION, description: "A Registry stand-in.",
            distribution: { binary: { [registryPlatform()]: { archive: source, sha256: sha } } },
          };
          return response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ agents: [agent] }));
        }
        if (request.method === "GET" && request.url === "/fixture-agent") {
          appendText(downloads, "download\n");
          return response.writeHead(200, { "content-type": "application/octet-stream" }).end(binary);
        }
        return response.writeHead(404).end();
      });
      own.defer(() => registry.close());
      source = `${registry.url}/fixture-agent`;
      const env = { ...environment(fixture), ARTIFACTIZE_ACP_REGISTRY_URL: `${registry.url}/registry.json` };
      return { fixture, env, data: { downloads, sha, source } };
    },
    run: async (app, { data: { downloads, sha, source } }) => {
      await app.settings.open();
      await app.settings.entry("Add from Registry");
      await app.settings.until((shown) => shown.text.includes(`Fixture Agent ${REGISTRY_VERSION}`), "the Registry lists its agent and version");
      const consent = await app.settings.registryInstall("Fixture Agent");
      assert.deepEqual(consent, {
        Agent: "Fixture Agent (fixture-agent)", "Pinned version": REGISTRY_VERSION, Platform: registryPlatform(),
        Distribution: "binary", Source: source, Environment: "None", "SHA-256": sha,
      });
      assert.equal(readText(downloads), "", "nothing is downloaded before consent");
      await app.settings.confirmRegistryInstall();
      assert.equal(readText(downloads), "download\n", "the pinned binary downloaded once, after consent");
      const installed = await app.settings.until((shown) => shown.entries.some((entry) => entry.name === "Fixture Agent" && entry.group === "Agents" && entry.chosen), "the installed agent is listed under Agents and shown");
      assert.ok(installed.text.includes(`Pinned version ${REGISTRY_VERSION} (binary)`), `the agent's setup names its pinned version: ${installed.text}`);
      assert.match((await app.settings.setupFact("Review")) ?? "", /^Chat only\. /, "a Registry agent has no reviewer harness");
    },
  }),

  scenario({
    id: "settings-custom-agent",
    title: "Custom agent saves a machine-local ACP command for Chat, keeps its secret write-only, and removes it from Settings",
    journeys: ["J-SET-REGISTRY"],
    prepare: async (own) => {
      const fixture = await createRelease(own);
      const native = antigravity(fixture, environment(fixture));
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      return { fixture, args: ["--repo", fixture.repo], env: native.env, data: { entry: native.env.DESKTOP_TEST_AGY_PROGRAM } };
    },
    run: async (app, { data: { entry } }) => {
      const name = "Local ACP Fixture";
      const secret = "fixture-only-custom-env-secret";
      const args = `${entry}\nacp`;
      await app.settings.open();
      await app.settings.entry("Custom agent");
      await app.settings.enter("agent-id", "local-acp-fixture");
      await app.settings.enter("agent-name", name);
      await app.settings.enter("agent-command", nodeProgram);
      await app.settings.enter("agent-args", args);
      await app.settings.enter("agent-env", "FIXTURE_SETTING=local");
      await app.settings.enter("agent-secret-key", "FIXTURE_PRIVATE");
      await app.settings.enter("agent-secret-val", secret);
      await app.settings.button("Save");
      await app.settings.until((shown) => shown.entries.some((row) => row.name === name && row.chosen && row.group === "Agents"), "the custom agent's saved setup is selected");
      assert.match((await app.settings.setupFact("Review")) ?? "", /^Chat only\. /);
      await app.settings.button("Edit");
      assert.equal(await app.settings.value("agent-args"), args, "the saved argument vector can be edited");
      assert.equal(await app.settings.value("agent-env"), "FIXTURE_SETTING=local");
      await app.settings.until((shown) => shown.text.includes("Remove FIXTURE_PRIVATE"), "the form lists the saved secret by name alone");
      assert.equal(await app.settings.exposes(secret), false);
      await app.settings.close("Close");
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(AGY_MODELS[1].name);
      await app.chat.send(`/${AGY_COMMAND.name}`, false);
      const trust = await app.chat.trustWorkspace();
      assert.ok(trust.agent.includes(name), "the chosen Chat target is the saved custom agent");
      await app.chat.says(AGY_COMMAND_ANSWER);
      await app.chat.finished();
      await app.settings.open();
      await app.settings.entry(name);
      await app.settings.button("Remove agent");
      await app.settings.until((shown) => !shown.entries.some((row) => row.name === name), "the custom agent was removed");
    },
  }),

  scenario({
    id: "settings-team-store",
    title: "the Team store tab signs in with GitHub, its code shown while the browser opens GitHub's page, then shows the account, the team in use and the share level as facts with its status in one line; it creates a team and uses it, shows an invite code, adds a CI token shown once until dismissed, pushes a result to the team, Check status reads the status again, and Sign out signs out",
    journeys: ["J-SET-REMOTE", "J-SET-REMOTE-STATUS", "J-SET-TEAM", "J-SET-TEAM-TOKENS"],
    prepare: async (own) => {
      const fixture = createEvals(own, ["publish"]);
      const { id, runId, evalId } = request(fixture, "app/publish");
      const saved = cliJson<{ key: string; executionId: string; result: unknown; execution: unknown }>(fixture, ["request", "show", id]);
      assert.match(saved.key, /^[0-9a-f]{64}$/);
      assert.ok(saved.executionId && saved.execution && saved.result, "the fixture has a local reusable result before signing in");
      const expected = { key: saved.key, evalId, runId, requestId: id, executionId: saved.executionId, verdict: "GREEN", result: saved.result, execution: saved.execution };
      const received = nativePath(own.root, "store-received");
      writeText(received, "");
      // The team store as its HTTP contract has it, for one GitHub account: GitHub confirms the
      // sign-in once the browser has opened its device page.
      const ALICE = { id: 42, login: "alice" };
      let confirmed = false;
      const teams: { id: string; name: string; role: "owner" }[] = [];
      const tokens: { name: string; scopes: string[]; createdAt: string; lastUsedAt: null }[] = [];
      const store = await serveLoopbackHttp((request, response) => {
        const answer = (status: number, body?: unknown) => {
          if (body === undefined) return response.writeHead(status).end();
          response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
        };
        let body = "";
        request.setEncoding("utf8").on("data", (chunk: string) => { body += chunk; });
        request.once("end", () => {
          const json = () => (body ? JSON.parse(body) as Record<string, unknown> : {});
          const path = request.url ?? "";
          if (request.method === "GET" && path === "/device") {
            confirmed = true;
            return response.writeHead(200, { "content-type": "text/html" }).end("<p>Device activated</p>");
          }
          if (request.method === "POST" && path === "/v1/auth/device") {
            return answer(200, { deviceCode: "device-1", userCode: USER_CODE, verificationUri: `${store.url}/device`, interval: 1, expiresIn: 900 });
          }
          if (request.method === "POST" && path === "/v1/auth/device/token") {
            if (json().deviceCode !== "device-1") return answer(400, { error: "Unknown device code." });
            return confirmed ? answer(200, { token: SESSION, user: ALICE }) : answer(428, { error: "Waiting for GitHub.", pending: true, interval: 1 });
          }
          if (request.headers.authorization !== `Bearer ${SESSION}`) return answer(401, { error: "Sign in again." });
          const team = teams[0];
          if (request.method === "GET" && path === "/v1/whoami") return answer(200, { kind: "user", user: ALICE, teams });
          if (request.method === "DELETE" && path === "/v1/auth/session") return answer(204);
          if (request.method === "GET" && path === "/v1/teams") return answer(200, teams);
          if (request.method === "POST" && path === "/v1/teams") {
            teams.push({ id: "team-1", name: json().name as string, role: "owner" });
            return answer(201, teams[0]);
          }
          if (!team) return answer(404, { error: "No such team." });
          const base = `/v1/teams/${team.id}`;
          if (request.method === "POST" && path === `${base}/invites`) return answer(201, { code: "INV-SHOP-1", expiresAt: "2026-01-19T12:00:00Z" });
          if (request.method === "GET" && path === `${base}/members`) return answer(200, [{ ...ALICE, role: "owner" }]);
          if (request.method === "GET" && path === `${base}/tokens`) return answer(200, tokens);
          if (request.method === "POST" && path === `${base}/tokens`) {
            const { name, scopes } = json() as { name: string; scopes: string[] };
            tokens.push({ name, scopes, createdAt: "2026-01-12T12:00:00Z", lastUsedAt: null });
            return answer(201, { name, scopes, token: CI_TOKEN });
          }
          if (request.method === "POST" && path === `${base}/lookup`) return answer(200, { records: {} });
          if (request.method === "PUT" && path.startsWith(`${base}/entries/`)) {
            appendText(received, `${JSON.stringify({ path, record: json() })}\n`);
            return answer(201, { publishedAt: "2026-01-12T12:00:00Z", publisher: ALICE.login });
          }
          return answer(404, { error: "Not found." });
        });
      });
      own.defer(() => store.close());
      const env = standInBrowser(fixture, { ...environment(fixture), ARTIFACTIZE_REMOTE: store.url, ARTIFACTIZE_E2E_DATE: String(Date.UTC(2026, 0, 12, 12) / 1000) });
      return { fixture, env, data: { device: `${store.url}/device`, received, route: `/v1/teams/team-1/entries/${saved.key}`, expected } };
    },
    run: async (app, { fixture, data: { device, received, route, expected } }) => {
      await app.settings.open();
      await app.settings.tab("Team store");
      await app.settings.remoteUntil((shown) => shown.Said === "Signed out", "signed out, the button that signs in shown");
      await app.settings.choose("share", "full");
      await app.settings.button("Sign in with GitHub");
      // GitHub's code while it waits; the browser opening GitHub's page confirms it here.
      await app.settings.factUntil("remote-code", (code) => code === USER_CODE, "the code to enter on GitHub");
      const facts = await app.settings.remoteUntil((shown) => shown.Status === "Signed in · alice · no team in use · 0 pushed today", "signed in, its status in one line");
      assert.equal(facts["GitHub account"], "alice");
      assert.equal(facts.Team, "None");
      assert.equal(facts["Share level"], "full");
      assert.ok(browserHandoffs(fixture).includes(device), "the browser was handed GitHub's device page");
      assert.equal(await app.settings.usable("Sign in with GitHub"), false, "without the button that signs in");

      await app.settings.enter("team-name", "shop");
      await app.settings.button("Create team");
      await app.settings.remoteUntil((shown) => shown.Team === "shop", "the new team is in use");
      await app.settings.button("Invite");
      await app.settings.factUntil("invite-code", (code) => code === "INV-SHOP-1", "the invite code shown");

      await app.settings.enter("token-name", "ci");
      await app.settings.button("Add token");
      await app.settings.factUntil("issued-token", (token) => token === CI_TOKEN, "the new CI token shown once");
      await app.settings.button("Dismiss");
      await app.settings.factUntil("issued-token", (token) => token === "", "the CI token gone once dismissed");

      await app.settings.button("Push results");
      await app.settings.remoteUntil((shown) => /^Pushed 1, already in the store 0, skipped 0\./.test(shown.Status ?? ""), "the push's result takes the status line");
      const { path, record } = JSON.parse(readText(received).trim().split("\n").at(-1) ?? "") as { path: string; record: Record<string, unknown> };
      assert.equal(path, route, "the result went to the team in use at its reuse key");
      assert.deepEqual(Object.fromEntries(Object.keys(expected).map((key) => [key, record[key]])), expected, "the store got the exact saved result and its full execution");
      await app.settings.button("Check status");
      await app.settings.remoteUntil((shown) => shown.Status === "Signed in · alice · shop · 1 pushed today", "Check status read the status again, what was pushed today counted");
      await app.settings.button("Sign out");
      await app.settings.remoteUntil((shown) => shown.Said === "Signed out", "signed out");
    },
  }),

  scenario({
    id: "settings-schedules",
    // Its app is started again: the phases run one after the other, alone.
    alone: true,
    title: "the Schedules tab says schedules run only while the app is open, saves a schedule on a branch Verify lists with its next time, Run now verifies the branch as one of its times, the schedule verifies the branch by itself when its time comes, its history shows each Run's status and opens it in Verify, and the schedule is kept for the next launch",
    journeys: ["J-SET-SCHEDULE", "J-SET-SCHEDULE-RUNS"],
    // It waits for the schedule's own time, the next whole minute at least 100 seconds away.
    timeout: 420_000,
    prepare: async (own) => {
      const fixture = createProject(own, [[["app"], "app", "basis = true\n"]]);
      return { fixture, args: ["--repo", fixture.repo], data: { before: savedRuns(fixture).map((run) => run.id) } };
    },
    run: async (app, { fixture, data: { before } }) => {
      await app.settings.open();
      const shown = await app.settings.tab("Schedules");
      assert.match(shown.text, /^Schedules run only while this app is open\. A time that passes while it is closed is shown as missed and does not run later\./);
      await app.settings.until((each) => each.text.includes("No schedules."), "no schedule yet");
      await app.settings.button("New schedule");
      assert.deepEqual(await app.settings.options("schedule-branch"), ["repo / master"], "the branches Verify lists");
      // Its time: the next whole minute at least 100 seconds away, as the system's clock reads it
      // here and in the app.
      const time = new Date(Date.now() + 100_000);
      time.setSeconds(0, 0);
      time.setMinutes(time.getMinutes() + 1);
      const at = `${String(time.getHours()).padStart(2, "0")}:${String(time.getMinutes()).padStart(2, "0")}`;
      const rule = `Every day at ${at}`;
      await app.settings.enter("schedule-at", at);
      await app.settings.button("Save");
      const [saved] = await app.settings.schedulesUntil((each) => each.length === 1, "the schedule listed");
      assert.equal(saved.on, true);
      assert.equal(saved.cells[0], "repo / master");
      assert.equal(saved.cells[1], rule);
      assert.equal(saved.cells[2], `Next ${time.getDate() === new Date().getDate() ? "Today" : "Tomorrow"} ${at}`, "its next time");
      assert.deepEqual(saved.history, [], "nothing ran yet");
      // Run now verifies the branch as at one of its times; the history shows the Run as it ends.
      await app.settings.scheduleButton("Run now");
      const [ran] = await app.settings.schedulesUntil(
        (each) => /^Today \d\d:\d\d GREEN run-\S+ Run now$/.test(each[0]?.history[0] ?? ""),
        "the Run now's Run ended GREEN in the history",
        120_000,
      );
      const run = ran.history[0].split(" ")[3];
      // At its time, the schedule verifies the branch by itself, with no one asking.
      const timed = new RegExp(`^Today ${at} GREEN (run-[^ ]+)$`);
      const [came] = await app.settings.schedulesUntil((each) => timed.test(each[0]?.history[0] ?? ""), `the Run of ${at} ended GREEN in the history`, 300_000);
      const own = timed.exec(came.history[0])?.[1] ?? "";
      assert.equal(came.history[1], ran.history[0], "the Run now's Run under it");
      assert.match(came.cells[2], new RegExp(`^Next Tomorrow ${at}$`), "its next time a day on");
      const listed = cliJson<{ id: string; comment: string | null }[]>(fixture, ["run", "list", "--all"]).filter((each) => !before.includes(each.id));
      assert.deepEqual(
        listed.map((each) => [each.id, each.comment]).sort(),
        [[own, `Scheduled · ${rule}`], [run, `Scheduled · ${rule}`]].sort(),
        "two new Runs, the ones the history names, each saying what started it",
      );
      // The history's Run opens in Verify.
      await app.settings.scheduleReference(own);
      await app.graph.titled(own);
      return { run, own, rule };
    },
    // A later app of this machine's user keeps the schedule and its history.
    restarted: async (app, _input, carried) => {
      const { run, own, rule } = carried as { run: string; own: string; rule: string };
      await app.settings.open();
      await app.settings.tab("Schedules");
      const [kept] = await app.settings.schedulesUntil((each) => each.length === 1 && each[0].history.length > 0, "the schedule kept for the next launch");
      assert.equal(kept.cells[1], rule);
      assert.match(kept.cells[2], /^Next (Today|Tomorrow) \d\d:\d\d$/);
      assert.ok(kept.history.some((line) => line.endsWith(`GREEN ${own}`)), `its timed Run kept in the history: ${kept.history.join(" | ")}`);
      assert.ok(kept.history.some((line) => line.includes(`GREEN ${run} Run now`)), `its Run now's Run kept in the history: ${kept.history.join(" | ")}`);
    },
  }),

  scenario({
    id: "settings-grace",
    title: "Save changes the grace in force, and a new Run ends YELLOW with an unclaimed sign-off after the saved grace",
    journeys: ["J-SET-SIGNOFF-GRACE"],
    prepare: async (own) => {
      const fixture = newFixture(own);
      declareRelease(fixture);
      return { fixture, args: ["--repo", fixture.repo], data: null };
    },
    run: async (app, { fixture }) => {
      await app.settings.open();
      await app.settings.tab("Review");
      assert.equal(await app.settings.value("grace-seconds"), "120", "the grace in force");
      assert.equal(await app.settings.usable("Save"), false, "Save waits for another value");
      const grace = 5;
      await app.settings.enter("grace-seconds", String(grace));
      await app.settings.button("Save");
      await app.eventually(() => signoffGrace(fixture) === grace, "the CLI reads the new grace");
      // Saved, the field holds the grace in force and Save waits for another value again.
      await app.until(async () => !(await app.settings.usable("Save")) && (await app.settings.value("grace-seconds")) === String(grace), "the window shows the grace saved");
      await app.settings.close("Close");
      // Observe the live Run as the command starts, not after its completion. The elapsed
      // window starts with a visible human wait and is bounded by the product's grace.
      if (!(await app.pane.branch("repo  master")).expanded) await app.pane.toggle("repo  master");
      const started = performance.now();
      let settled: number | undefined;
      const verifying = artifactizeAsync(fixture, ["verify", "--all", "--wait", "--json"]).finally(() => { settled = performance.now(); });
      await app.waitingBadge(1);
      await app.until(async () => (await app.pane.branch("repo  master")).entries.some((entry) => /YELLOW/.test(entry.text)),
        "the new Run ends YELLOW within the saved grace", (grace + 5) * 1000);
      const done = await verifying;
      // The grace cannot start before the command does. Use the command boundary, never
      // the delayed observation of its waiting badge, to reject an immediate expiry.
      assert.ok(settled! - started >= grace * 1000, "the Run did not expire before its saved grace could elapse");
      assert.equal(done.status, 5, done.stderr);
      const { id: run } = JSON.parse(done.stdout) as { id: string };
      await app.pane.choose("repo  master", run);
      await app.graph.titled(run);
      await app.graph.openRunDetail();
      assert.match(await app.detail.section("Outcome"), /YELLOW/);
    },
  }),
];
