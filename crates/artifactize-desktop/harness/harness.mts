// The desktop app as an Agent tool session (declared in ../index.artf).
// start wraps the whole harness in the platform's standard headless environment;
// serve delegates app provisioning, launch and shutdown to @wdio/tauri-service.
// Tools communicate over loopback TCP, using the private session directory's token.
// start builds its own candidate while preparing, or snapshots an explicit
// DESKTOP_TEST_CANDIDATE once; it never finds or shares another build.
import { createConnection, createServer, type Socket } from "node:net";
import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { installChatProvider } from "../ui/e2e/fixtures/chat.ts";
import { own, type Owned } from "../ui/e2e/fixtures/owned.ts";
import { cancelRuns, createRelease, environment, savedRuns, type Fixture } from "../ui/e2e/fixtures/repo.ts";
import { assertHeadless, displayEnvironment, runnerCommand, type Environment } from "../ui/e2e/platform.ts";
import { asNativePath, embeddedPorts, nativePath, newDirectory, runProgramOk, type NativePath } from "../ui/e2e/portable.ts";
import { page, press, recordKeys, typeText } from "../ui/e2e/keys.ts";
import { adopt, cargoGate, cleanup, prepare, snapshotCandidate, type Candidate } from "../ui/e2e/build.ts";
import { newChatBranch } from "../ui/e2e/views/chat.ts";
import { checkpoint, commandsRendered, type Checkpoint } from "./commands.mts";

// Resolve the public package entry from the frontend which declares this dependency.
const service = createRequire(new URL("../ui/package.json", import.meta.url))("@wdio/tauri-service") as
  typeof import("../ui/node_modules/@wdio/tauri-service");
const { startWdioSession, createTauriCapabilities, cleanupWdioSession } = service;
const LAUNCH_TIMEOUT = 60000;
const REQUEST_TIMEOUT = 45 * 60000; // Includes the standalone API's bounded startup retries.
const ENDPOINT = "control.json";
type Session = { browser: WebdriverIO.Browser; stop: () => Promise<void> };

/** Register a fixture app's recovery before asking the service to start it. */
export function superviseSession(recover: () => void, releasePort: () => Promise<void>) {
  let stopped = false;
  return {
    get stopped() { return stopped; },
    async stop(cleanup?: () => Promise<void>): Promise<void> {
      if (stopped) return;
      let serviceFailure: { cause: unknown } | undefined;
      try { await cleanup?.(); } catch (cause) { serviceFailure = { cause }; }
      try {
        if (!cleanup || serviceFailure !== undefined) recover();
      } catch (error) {
        if (serviceFailure !== undefined) throw new AggregateError([serviceFailure.cause, error], "service shutdown and app recovery failed");
        throw error;
      }
      await releasePort();
      stopped = true;
      if (serviceFailure !== undefined) throw serviceFailure.cause;
    },
  };
}

type AppOwner = { readonly stopped: boolean; stop: () => Promise<void> };

/** Keep the teardown owner alive until it confirms native exit. The retry delay avoids
 * spinning on an OS that has not yet finished a requested exit. */
const OWNER_RETRY_MS = 1000;

export async function releaseFixture(
  owner: AppOwner | undefined,
  scope: Owned | undefined,
  candidateRoot: NativePath | undefined,
  retry: () => Promise<unknown> = () => delay(OWNER_RETRY_MS),
): Promise<void> {
  let stopFailure: { cause: unknown } | undefined;
  while (owner && !owner.stopped) {
    try { await owner.stop(); }
    catch (cause) { stopFailure ??= { cause }; }
    if (!owner.stopped) await retry();
  }
  // Confirm app exit before ending its Runs, and settle those Runs before deleting inputs.
  const failures: unknown[] = [];
  for (let attempt = 0; attempt < 3; attempt++) {
    try {
      if (scope && existsSync(scope.root)) await scope.close();
      if (candidateRoot && existsSync(candidateRoot)) cleanup(candidateRoot);
      break;
    } catch (error) {
      failures.push(error);
      if (attempt < 2) await retry();
      else {
        const left = [scope?.root, candidateRoot].filter((path) => path !== undefined && existsSync(path));
        throw new AggregateError(stopFailure ? [stopFailure.cause, ...failures] : failures, `desktop cleanup failed after 3 attempts; inputs kept: ${left.join(", ")}`);
      }
    }
  }
  if (stopFailure) throw stopFailure.cause;
}

/** Retire the control endpoint only when nothing remains to be torn down. */
export async function releaseOwnedSession(
  directory: string, owner: AppOwner | undefined, scope: Owned | undefined, candidate: NativePath | undefined,
  retry?: () => Promise<unknown>,
): Promise<void> {
  const control = join(directory, ENDPOINT);
  const receipt = join(directory, "cleanup-pending.json");
  const paths = () => [scope?.root, candidate].filter((path) => path !== undefined && existsSync(path));
  try { await releaseFixture(owner, scope, candidate, retry); }
  catch (failure) {
    // Startup can fail before the endpoint exists. Record only the inputs that remain.
    const left = paths();
    if (left.length) {
      try { writeFileSync(receipt, JSON.stringify({ paths: left }), { mode: 0o600 }); }
      catch (error) { throw new AggregateError([failure, error], `could not record remaining cleanup: ${left.join(", ")}`); }
    }
    throw failure;
  } finally {
    if ((!owner || owner.stopped) && paths().length === 0) {
      rmSync(control, { force: true });
      rmSync(receipt, { force: true });
    }
  }
}

/** The app's launch modes: none, `--repo`, `review` and `graph --repo`. */
const SCREENS = ["monitor", "repo", "review", "graph"] as const;
type Screen = (typeof SCREENS)[number];
type Endpoint = { port: number; token: string };
const sessionDir = process.env.ARTIFACTIZE_SESSION_DIR;

type Request =
  | { op: "snapshot" }
  | { op: "click"; element: number }
  | { op: "type"; element?: number; text: string }
  | { op: "key"; key: string }
  | { op: "cli"; args: string[] }
  | { op: "launch"; screen: Screen }
  | { op: "change-declaration" }
  | { op: "stop" };

// WebDriver's element references, kept outside the page, retain identity across reorders.
// A removed control is stale; its number must never target its replacement at the same index.
const controls = new WeakMap<WebdriverIO.Browser, WebdriverIO.Element[]>();
const CONTROL_SELECTOR = "a, button, input, textarea, select, summary, [role], [tabindex], [aria-label]";

/** The window as text: its focus, every visible control with a number to act on, then its text. */
export async function snapshot(browser: WebdriverIO.Browser): Promise<string> {
  // Embedded WebDriver accepts element arguments but does not serialize DOM-node returns.
  const candidates = await browser.$$(CONTROL_SELECTOR).getElements();
  const shown = await browser.execute((references: HTMLElement[]) => {
    const indices: number[] = [];
    const visible = (element: Element) => {
      const box = element.getBoundingClientRect();
      const style = getComputedStyle(element);
      return box.width > 0 && box.height > 0 && style.visibility !== "hidden" && style.display !== "none";
    };
    const name = (element: Element) =>
      element.getAttribute("aria-label") ??
      (element as HTMLElement).innerText?.replace(/\s+/g, " ").trim().slice(0, 80) ??
      "";
    const lines: string[] = [];
    let count = 0;
    for (const [index, element] of references.entries()) {
      if (!element.isConnected) throw new Error("snapshot control became stale; take a new snapshot");
      if (!visible(element)) continue;
      const role = element.getAttribute("role") ?? element.tagName.toLowerCase();
      count += 1;
      indices.push(index);
      const states = [
        ["selected", "aria-selected"],
        ["expanded", "aria-expanded"],
        ["checked", "aria-checked"],
        ["pressed", "aria-pressed"],
        ["current", "aria-current"],
      ]
        .map(([label, attribute]) => (element.hasAttribute(attribute) ? `${label}=${element.getAttribute(attribute)}` : ""))
        .filter(Boolean);
      if ((element as HTMLButtonElement).disabled || element.getAttribute("aria-disabled") === "true") states.push("disabled");
      if (element === document.activeElement) states.push("focused");
      const value = (element as HTMLInputElement).value;
      if (typeof value === "string" && element.matches("input, textarea, select")) states.push(`value=${JSON.stringify(value)}`);
      lines.push(`[${count}] ${role} ${JSON.stringify(name(element))}${states.length ? ` (${states.join(", ")})` : ""}`);
    }
    return { text: `controls:\n${lines.join("\n")}\n\ntext:\n${document.body.innerText}`, indices };
  }, candidates as unknown as HTMLElement[]);
  // ID-only selectors cannot refetch by DOM position and retarget a replacement control.
  controls.set(browser, await Promise.all(shown.indices.map((index) => browser.$({
    "element-6066-11e4-a52e-4f735466cecf": candidates[index].elementId,
  }).getElement())));
  return shown.text;
}

/** Native completion identifies the current search even before its debounce dispatches. */
async function settled(browser: WebdriverIO.Browser, before?: Checkpoint): Promise<string> {
  await commandsRendered(browser, before, LAUNCH_TIMEOUT);
  return snapshot(browser);
}

/** A launch is ready when the fixture's actual entry-point content has rendered. */
async function rendered(browser: WebdriverIO.Browser, screen: Screen) {
  if (screen === "graph") {
    // This entry point gets an unused state directory, so it opens New chat, not a
    // Graph view in a saved session. The E2E restart case covers that other path.
    await browser.waitUntil(async () => await browser.execute(newChatBranch) === "repo / master",
      { timeout: LAUNCH_TIMEOUT, timeoutMsg: "graph launch did not open New chat on repo / master" });
  } else {
    await browser.waitUntil(() => browser.execute((entry) => {
      const main = document.querySelector('main[aria-label="Verify"]:not([hidden]) section.stage-area[aria-label="Main area"]');
      // Without arguments: the Pane lists the fixture's branch, nothing chosen, and the Main area
      // says how to choose one.
      if (entry === "monitor") {
        return [...document.querySelectorAll('[aria-label="Branches"] [role="treeitem"]')].some((row) => row.textContent?.includes("repo"))
          && !document.querySelector('[aria-label="Branches"] [role="treeitem"][aria-selected="true"]')
          && main?.querySelector(".empty")?.textContent?.trim() === "Choose a branch in the Pane.";
      }
      if (entry === "review") {
        const review = document.querySelector(`main[aria-label="Review"]:not([hidden]) [aria-label="Review's main area"]`);
        return !!review?.querySelector('[aria-label="Human review"] [aria-label="Instruction"]');
      }
      return !!main?.querySelector('.graph .svelte-flow__node[data-id="a:release"]');
    }, screen), { timeout: LAUNCH_TIMEOUT, timeoutMsg: `${screen} fixture content did not render` });
  }
  // The key helpers read what the page received from the passive recorder, as in the suite;
  // it goes on the page once that page has rendered.
  await recordKeys(browser);
}

export async function target(browser: WebdriverIO.Browser, element: number) {
  const found = controls.get(browser)?.[element - 1];
  if (!Number.isInteger(element) || element < 1 || !found || !(await found.isExisting()) || !(await found.isDisplayed())) {
    throw new Error(`no element [${element}] from the last snapshot remains visible; take a new snapshot`);
  }
  return found;
}

/** Keys as `Control+k` or `Enter`: modifiers first, one action key last. */
async function pressKey(browser: WebdriverIO.Browser, key: string): Promise<void> {
  const keys = key.split("+");
  const seen = page(browser);
  const before = (await seen.received()).length;
  await press(browser, keys, async () => (await seen.received()).length > before, `key ${key}`, { wait: 1000 });
}

/** The service merges process.env into the app environment, so sanitize that source too. */
async function launch(candidate: Candidate, fixture: Fixture, platformEnv: Environment, register: (owner: AppOwner) => void, args: string[] = []): Promise<Session> {
  const receipt = nativePath(newDirectory(asNativePath(candidate.root), "app-owner-"), "process.json");
  const env: Environment = { ...environment(fixture), ...platformEnv, ARTIFACTIZE_E2E_OWNER_FILE: receipt };
  for (const name of Object.keys(process.env)) if (env[name] === undefined) delete process.env[name];
  for (const [name, value] of Object.entries(env)) if (value !== undefined) process.env[name] = value;
  const capabilities = createTauriCapabilities(candidate.app, {
    appArgs: [...args, "--state-dir", fixture.state, "--reviewer", "alice"],
    driverProvider: "embedded",
    startTimeout: LAUNCH_TIMEOUT,
    commandTimeout: LAUNCH_TIMEOUT,
    logLevel: "error",
  });
  capabilities["wdio:enforceWebDriverClassic"] = true;
  const { ports: [port], close } = await embeddedPorts(1);
  capabilities["wdio:tauriServiceOptions"] = {
    ...capabilities["wdio:tauriServiceOptions"],
    embeddedPort: port,
    logDir: join(candidate.root, "logs"),
  };
  // Emergency recovery is for this private app birth identity only. The service still owns
  // ordinary startup and cleanup, even when startup fails before returning a browser.
  const ownership = superviseSession(() => {
    runProgramOk(candidate.app, ["--stop-e2e-owner", receipt], { cwd: asNativePath(candidate.root), env, timeout: LAUNCH_TIMEOUT });
  }, close);
  const session: { cleanup?: () => Promise<void> } = {};
  const owner = {
    get stopped() { return ownership.stopped; },
    stop: () => ownership.stop(session.cleanup),
  };
  register(owner);
  const browser = await startWdioSession(capabilities);
  session.cleanup = () => cleanupWdioSession(browser);
  // Commands must fail within one attempt rather than replaying actions after transport loss.
  browser.options.connectionRetryTimeout = LAUNCH_TIMEOUT;
  browser.options.connectionRetryCount = 0;
  return { browser, stop: owner.stop };
}

async function handle(candidate: Candidate, session: Session, fixture: Fixture, request: Request): Promise<unknown> {
  const { browser } = session;
  const before = await checkpoint(browser);
  switch (request.op) {
    case "snapshot":
      return { text: await settled(browser, before) };
    case "click":
      await (await target(browser, request.element)).click();
      return { text: await settled(browser, before) };
    case "type":
      if (request.element !== undefined) await (await target(browser, request.element)).click();
      await typeText(browser, request.text);
      return { text: await settled(browser, before) };
    case "key":
      await pressKey(browser, request.key);
      return { text: await settled(browser, before) };
    case "cli": {
      const done = spawnSync(candidate.cli, ["--repo", fixture.repo, "--state-dir", fixture.state, ...request.args], {
        env: environment(fixture),
        encoding: "utf8",
        timeout: 60000,
      });
      if (done.error) throw done.error;
      return { exitCode: done.status, stdout: done.stdout, stderr: done.stderr };
    }
    default:
      throw new Error("unknown operation");
  }
}

/** Close admission immediately, then release the latest owner after the active command settles. */
export function commandStream(close: () => void, release: () => Promise<void>) {
  let pending = Promise.resolve();
  let ending: Promise<void> | undefined;
  return {
    run<T>(operation: () => Promise<T>): Promise<T> {
      if (ending) return Promise.reject(new Error("the app session is stopping"));
      const result = pending.then(() => {
        if (ending) throw new Error("the app session is stopping");
        return operation();
      });
      // A failed command must not prevent shutdown from releasing its replacement owner.
      pending = result.then(() => {}, () => {});
      return result;
    },
    end(): Promise<void> {
      if (!ending) {
        ending = pending.then(release);
        close();
      }
      return ending;
    },
  };
}

/** Preserve the operation's failure as well as any failed cleanup, including in tool replies. */
async function throwAfterCleanup(error: unknown, release: () => Promise<void>): Promise<never> {
  try { await release(); }
  catch (shutdown) { throw new AggregateError([error, shutdown], "operation and cleanup failed"); }
  throw error;
}

function errorText(error: unknown): string {
  if (error instanceof AggregateError) return `${error.message}: ${error.errors.map(errorText).join("; ")}`;
  return error instanceof Error ? error.message : String(error);
}

/** The Agent protocol treats stdout's first line as readiness, never a driver log. */
export function forwardReadiness(source: NodeJS.ReadableStream, output: NodeJS.WritableStream, diagnostics: NodeJS.WritableStream) {
  let ready = false;
  const lines = createInterface({ input: source });
  lines.on("line", (line) => {
    if (line === "ready" && !ready) {
      ready = true;
      output.write("ready\n");
    } else diagnostics.write(line + "\n");
  });
  return lines;
}

/** Forward termination through the standard wrappers' inherited stdin, not their
 * PIDs: killing an intermediate wrapper can remove X11 before service cleanup. */
export async function superviseOwner(
  command: ReturnType<typeof runnerCommand>,
  onStartup?: (shutdown: AbortSignal) => Promise<void>,
): Promise<void> {
  const child = spawn(command.program, command.args, { env: command.env, stdio: ["pipe", "pipe", "inherit"] });
  const failures: unknown[] = [];
  const shutdown = new AbortController();
  let ownerClosed = false;
  const closed = new Promise<void>((done) => {
    child.once("error", (error) => { failures.push(error); });
    child.once("close", (code, signal) => {
      ownerClosed = true;
      shutdown.abort();
      if (code !== 0) failures.push(new Error(`desktop harness exited ${signal ?? code}`));
      done();
    });
  });
  let stopping = false;
  const requestStop = () => {
    if (stopping) return;
    stopping = true;
    shutdown.abort();
    if (!ownerClosed) child.stdin!.end();
  };
  const failed = (error: Error) => { failures.push(error); requestStop(); };
  let startup: Promise<void> | undefined;
  let lines: ReturnType<typeof forwardReadiness> | undefined;
  try {
    for (const signal of ["SIGINT", "SIGTERM"] as const) process.on(signal, requestStop);
    for (const output of [process.stdout, process.stderr]) output.on("error", failed);
    child.stdin!.on("error", failed);
    child.stdout!.on("error", failed);
    lines = forwardReadiness(child.stdout!, process.stdout, process.stderr);
    lines.on("line", (line) => {
      if (line !== "harness:startup-acquired" || startup || stopping || ownerClosed) return;
      // The optional callback is an internal controlled-ordering seam, not a CLI/env option.
      startup = Promise.resolve().then(() => onStartup?.(shutdown.signal)).then(() => {
        if (!stopping && !ownerClosed) child.stdin!.write("continue\n");
      }).catch((error: unknown) => { failures.push(error); requestStop(); });
    });
    await closed;
    await startup;
  } catch (error) {
    failures.push(error);
    requestStop();
    await closed;
    await startup;
  } finally {
    lines?.close();
    for (const signal of ["SIGINT", "SIGTERM"] as const) process.off(signal, requestStop);
    for (const output of [process.stdout, process.stderr]) output.off("error", failed);
    child.stdin!.off("error", failed);
    child.stdout!.off("error", failed);
  }
  if (failures.length) throw new AggregateError(failures, "desktop owner supervision failed");
}

/** Standard wrappers own the display and bus for the entire service host process. */
async function start(): Promise<void> {
  await superviseOwner(runnerCommand([fileURLToPath(import.meta.url), "serve"]));
}

async function serve(): Promise<void> {
  if (!sessionDir) throw new Error("ARTIFACTIZE_SESSION_DIR is not set; run this as a tool session.");
  assertHeadless();
  const platformEnv = displayEnvironment();
  process.chdir(sessionDir);
  let candidate: Candidate | undefined;
  let shown: { session: Session; fixture: Fixture } | undefined;
  let fixture: Fixture;
  let scope: Owned | undefined;
  let owner: AppOwner | undefined;
  const acquire = async (input: Candidate, target: Fixture, env: Environment, args?: string[]): Promise<Session> => {
    if (owner && !owner.stopped) throw new Error("Cannot launch again before the previous app has stopped.");
    try {
      return await launch(input, target, env, (started) => { owner = started; }, args);
    } catch (error) {
      return throwAfterCleanup(error, async () => { await owner?.stop(); });
    }
  };
  let stopping = false;
  let phase: "startup" | "ready" = "startup";
  const outputFailures: Error[] = [];
  let permitStartup!: () => void;
  const startupPermit = new Promise<void>((done) => { permitStartup = done; });
  // Service cleanup completes before public Run settlement or input deletion.
  // Startup is an active command too, so an in-flight acquisition is joined first.
  const release = async () => {
    if (server.listening) server.close();
    await releaseOwnedSession(sessionDir, owner, scope, candidate?.root);
  };
  let edits = 0;
  let graphLaunches = 0;
  const commands = commandStream(() => { stopping = true; }, release);
  const end = () => commands.end();
  let finishStop!: (result: { error?: unknown }) => void;
  const stopped = new Promise<{ error?: unknown }>((done) => { finishStop = done; });
  let requested = false;
  const requestStop = () => {
    if (requested) return;
    requested = true;
    const ending = end(); // Close admission before acknowledging receipt, not completion.
    console.log(`harness:shutdown-requested ${phase}`);
    permitStartup();
    void ending.then(
      () => finishStop(outputFailures.length ? { error: new AggregateError(outputFailures, "harness output failed") } : {}),
      (error: unknown) => finishStop({ error }),
    );
  };
  const outputFailed = (error: Error) => { outputFailures.push(error); requestStop(); };
  const token = randomBytes(32).toString("hex");
  const server = createServer((socket: Socket) => {
    socket.setTimeout(REQUEST_TIMEOUT, () => socket.destroy(new Error("desktop tool request timed out")));
    const lines = createInterface({ input: socket });
    socket.once("close", () => lines.close());
    socket.once("error", () => lines.close());
    lines.once("line", (line) => {
      lines.close();
      void (async () => {
        let reply: unknown;
        try {
          const envelope = JSON.parse(line) as { token: string; request: Request };
          if (envelope.token !== token) throw new Error("invalid desktop session token");
          const request = envelope.request;
          if (request.op === "stop") {
            try {
              await end();
              socket.end(JSON.stringify({ stopped: true }) + "\n", () => finishStop({}));
            } catch (error) {
              socket.end(JSON.stringify({ error: errorText(error) }) + "\n", () => finishStop({ error }));
            }
            return;
          }
          reply = await commands.run(async () => {
            const input = candidate;
            if (!input) throw new Error("the app session has no prepared candidate");
            if (request.op === "launch") {
              if (!SCREENS.includes(request.screen)) throw new Error("unknown desktop launch screen");
              await shown?.session.stop();
              shown = undefined;
              const target = request.screen === "graph" ? { ...fixture, state: nativePath(fixture.root, `graph-state-${++graphLaunches}`) } : fixture;
              // A graph launch's own state holds the Runs started in it: they end with the fixture's.
              if (target !== fixture) {
                if (!scope) throw new Error("the app session has no fixture owner");
                scope.defer(() => {
                  cancelRuns(target);
                  // The signal integration fixture asks for durable observation before this
                  // owner removes the files. No observation changes the Run.
                  const observed = join(sessionDir, "observe-run");
                  if (process.env.DESKTOP_TEST_SIGNAL_OUTPUT && existsSync(observed)) {
                    const id = readFileSync(observed, "utf8").trim();
                    const run = savedRuns(target).find((saved) => saved.id === id);
                    if (!run || ["RUNNING", "WAITING_HUMAN"].includes(run.status)) throw new Error(`Run ${id} was not settled before fixture teardown`);
                    writeFileSync(join(sessionDir, "run-settled.json"), JSON.stringify(run));
                  }
                });
                await installChatProvider(scope, target);
              }
              const args = { monitor: [], repo: ["--repo", target.repo], review: ["review"], graph: ["graph", "--repo", target.repo] }[request.screen];
              const session = await acquire(input, target, platformEnv, args);
              // Accept the replacement before rendering can fail or shutdown can drain us.
              shown = { session, fixture: target };
              try {
                await rendered(session.browser, request.screen);
                return { text: await settled(session.browser) };
              } catch (error) {
                return throwAfterCleanup(error, async () => {
                  await session.stop();
                  shown = undefined;
                });
              }
            } else if (request.op === "change-declaration") {
              const path = join(fixture.repo, ".artifactize", "docs.artf");
              const title = `Docs criterion revision ${++edits}`;
              writeFileSync(path, readFileSync(path, "utf8").replace(/title = "[^"]*"/, `title = "${title}"`));
              return { text: `Changed docs/lint title to ${title}. The app has not been refreshed.` };
            } else {
              if (!shown) throw new Error("no app session is running; launch an entry point first");
              return handle(input, shown.session, shown.fixture, request);
            }
          });
        } catch (error) {
          reply = { error: errorText(error) };
        }
        socket.end(JSON.stringify(reply) + "\n");
      })().catch((error: Error) => { socket.destroy(error); });
    });
  });
  // Install before the first asynchronous acquisition: endpoint creation is not a
  // prerequisite for shutdown. EOF also covers an unexpectedly lost start wrapper.
  for (const signal of ["SIGTERM", "SIGINT"] as const) process.on(signal, requestStop);
  for (const output of [process.stdout, process.stderr]) output.on("error", outputFailed);
  const control = createInterface({ input: process.stdin });
  control.on("line", (line) => {
    if (line === "continue") permitStartup();
    else outputFailed(new Error("unknown harness owner control message"));
  });
  control.once("close", requestStop);
  process.stdin.on("error", outputFailed);
  let startupStarted = false;
  try {
    await commands.run(async () => {
      startupStarted = true;
      candidate = process.env.DESKTOP_TEST_CANDIDATE
        ? await snapshotCandidate(asNativePath(sessionDir))
        : adopt(await prepare(asNativePath(sessionDir)));
      if (stopping) return;
      scope = own(nativePath(candidate.root, "fixtures"));
      fixture = await createRelease(scope);
      if (stopping) return;
      const session = await acquire(candidate, fixture, platformEnv);
      shown = { session, fixture };
      if (stopping) return;
      console.log("harness:startup-acquired");
      await startupPermit;
      if (stopping) return;
      await rendered(session.browser, "monitor");
      if (stopping) return;
      await new Promise<void>((done, fail) => {
        server.once("error", fail);
        server.listen(0, "127.0.0.1", () => { server.off("error", fail); done(); });
      });
      if (stopping) return;
      const address = server.address();
      if (!address || typeof address === "string") throw new Error("desktop control server has no TCP endpoint");
      writeFileSync(join(sessionDir, ENDPOINT), JSON.stringify({ port: address.port, token } satisfies Endpoint), { mode: 0o600, flag: "wx" });
      phase = "ready";
      console.log("ready");
    });
    const result = await stopped;
    if ("error" in result) throw result.error;
  } catch (error) {
    if (stopping && !startupStarted) { await end(); return; }
    return throwAfterCleanup(error, end);
  } finally {
    for (const signal of ["SIGTERM", "SIGINT"] as const) process.off(signal, requestStop);
    for (const output of [process.stdout, process.stderr]) output.off("error", outputFailed);
    process.stdin.off("error", outputFailed);
    control.off("close", requestStop);
    control.close();
    process.stdin.pause();
  }
}

/** One request to this session's loopback endpoint on every supported socket platform. */
function ask(request: Request): Promise<Record<string, unknown>> {
  if (!sessionDir) throw new Error("ARTIFACTIZE_SESSION_DIR is not set; run this as a tool session.");
  const endpoint = JSON.parse(readFileSync(join(sessionDir, ENDPOINT), "utf8")) as Endpoint;
  if (!Number.isInteger(endpoint.port) || endpoint.port < 1 || endpoint.port > 65535 || typeof endpoint.token !== "string") {
    throw new Error("invalid desktop session endpoint");
  }
  return new Promise((done, fail) => {
    const socket = createConnection({ host: "127.0.0.1", port: endpoint.port });
    socket.setTimeout(REQUEST_TIMEOUT, () => socket.destroy(new Error("desktop tool request timed out")));
    let text = "";
    socket.on("data", (chunk) => (text += chunk));
    socket.once("error", fail);
    socket.once("close", () => {
      try {
        done(JSON.parse(text) as Record<string, unknown>);
      } catch {
        fail(new Error("the app session ended without answering"));
      }
    });
    socket.write(JSON.stringify({ token: endpoint.token, request }) + "\n");
  });
}

async function input(): Promise<Record<string, unknown>> {
  let text = "";
  for await (const chunk of process.stdin) text += chunk;
  const envelope = JSON.parse(text) as { args?: Record<string, unknown> };
  return envelope.args ?? {};
}

function content(text: string, error = false) {
  console.log(JSON.stringify({ isError: error || undefined, content: [{ type: "text", text }] }));
}

if (import.meta.main) {
  const mode = process.argv[2];
  if (mode === "clippy" || mode === "test") {
    await cargoGate(mode);
  } else if (mode === "start") {
    await start();
  } else if (mode === "serve") {
    await serve();
    process.exit(0);
  } else if (mode === "stop") {
    const reply = await ask({ op: "stop" });
    if (typeof reply.error === "string") throw new Error(reply.error);
    if (reply.stopped !== true) throw new Error("the app session did not acknowledge cleanup");
  } else {
    const args = await input();
    const request: Request =
      mode === "snapshot"
        ? { op: "snapshot" }
        : mode === "cli"
          ? { op: "cli", args: args.args as string[] }
          : mode === "launch"
            ? { op: "launch", screen: args.screen as Screen }
            : mode === "change-declaration"
              ? { op: "change-declaration" }
              : args.action === "click"
                ? { op: "click", element: args.element as number }
                : args.action === "type"
                  ? { op: "type", element: args.element as number | undefined, text: args.text as string }
                  : { op: "key", key: args.key as string };
    const reply = await ask(request);
    if (typeof reply.error === "string") content(reply.error, true);
    else if (mode === "cli") content(`exit ${reply.exitCode}\n--- stdout\n${reply.stdout}\n--- stderr\n${reply.stderr}`, reply.exitCode !== 0);
    else content(String(reply.text));
  }
}
