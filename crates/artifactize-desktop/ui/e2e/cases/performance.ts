// Opt-in reference workload. Timings are observations of visible UI and the fixture-owned
// native process, not sleeps used to synchronize with the product.
import { strict as assert } from "node:assert";
import { setTimeout as delay } from "node:timers/promises";
import { workspace } from "../build.ts";
import { artifactizeAsync, cli, environment, git, initRepo, newFixture, request, verifyWaiting } from "../fixtures/repo.ts";
import { measureLinuxProcess, nodeProgram, observeLinuxProcess, portablePath, variable } from "../platform.ts";
import { asNativePath, copyCheckout, exists, makeDirectory, nativePath, readText, writeJson, writeText } from "../portable.ts";
import { scenario } from "../scenario.ts";

const CLICK_COUNTS = [1, 2, 4, 8];
// Observe peaks while work is running, and sample idle CPU over the same soak as RSS.
const SAMPLE_MS = 500;
const IDLE_SAMPLE_MS = 10_000;
const SECOND = 1000;
const PROBE = "perf-reference-probe";
const MESSAGE = "Reference performance fixture";

type Rule = { operation: string; metric: string; axis: "reference" | "N"; comparison: string; bound: number; tolerance: number; forbidden: string };
type Samples = Map<string, [number, number][]>;

function rules(): Rule[] {
  const document = readText(nativePath(workspace, "project-specs", "perf-complexity.md"));
  const table = document.split("## Reference-machine budgets")[1];
  if (!table) throw new Error("No reference-machine performance contract");
  return table.split("\n").filter((line) => line.startsWith("|")).slice(2).map((line) => {
    const [operation, metric, axis, comparison, limit, slack, forbidden] = line.slice(1, -1).split("|").map((part) => part.trim());
    const bound = Number(limit);
    const tolerance = Number(slack);
    if (!operation || !metric || (axis !== "reference" && axis !== "N") || !Number.isFinite(bound) || !Number.isFinite(tolerance) || !forbidden) {
      throw new Error(`Invalid performance expectation: ${line}`);
    }
    return { operation, metric, axis, comparison, bound, tolerance, forbidden };
  });
}

const label = ({ operation, metric, axis }: Pick<Rule, "operation" | "metric" | "axis">) => `${operation}/${metric}/${axis}`;

function slope(points: [number, number][]): number {
  const x = points.map(([size]) => Math.log(size));
  const y = points.map(([, retained]) => Math.log(Math.max(1, retained)));
  const mean = (values: number[]) => values.reduce((sum, value) => sum + value, 0) / values.length;
  const [a, b] = [mean(x), mean(y)];
  const spread = x.reduce((sum, value) => sum + (value - a) ** 2, 0);
  return x.reduce((sum, value, at) => sum + (value - a) * (y[at] - b), 0) / spread;
}

function check(expectations: Rule[], samples: Samples): void {
  assert.ok(expectations.length, "the reference table names its expectations");
  const failures: string[] = [];
  for (const rule of expectations) {
    const key = label(rule);
    const points = samples.get(key) ?? [];
    if (!points.length) { failures.push(`${key}: no measurement`); continue; }
    const measurements = points.map(([, value]) => value);
    const value = rule.comparison === "order" ? slope(points) : rule.comparison === "min" ? Math.min(...measurements) : Math.max(...measurements);
    const passes = Number.isFinite(value) && (rule.comparison === "min" ? value >= rule.bound - rule.tolerance : value <= rule.bound + rule.tolerance);
    console.log(`${key}: ${rule.comparison} ${value}, bound ${rule.bound} ± ${rule.tolerance}; ${JSON.stringify(points)}`);
    if (!passes) failures.push(`${key}: ${value} violates ${rule.forbidden}`);
  }
  assert.deepEqual(failures, []);
}

export const reference = scenario({
  id: "performance-reference",
  title: "The large-workspace reference obeys the declared action, CPU and retained-memory budgets",
  journeys: [],
  localBenchmark: true,
  alone: true,
  // The fixture can spend the entire one-hour observation after the explicit status scan.
  timeout: 5_400_000,
  prepare: async (own) => {
    const repo = variable("PERF_REFERENCE_REPO");
    assert.ok(repo, "set PERF_REFERENCE_REPO to the local reference checkout");
    const fixture = newFixture(own);
    const reference = asNativePath(repo);
    const cliArgs = ["--repo", reference, "--state-dir", fixture.state];
    const config = measureLinuxProcess(cli(), [...cliArgs, "config", "check"], environment(fixture));
    assert.equal(config.status, 0, config.stdout);
    const status = measureLinuxProcess(cli(), [...cliArgs, "status", "--json"], environment(fixture));
    const forecast = JSON.parse(status.stdout) as { artifacts?: unknown[]; evals?: unknown[] };
    assert.ok([0, 1].includes(status.status) && forecast.artifacts?.length && forecast.evals?.length, "reference status produced its forecast");
    // One fingerprint job in a fresh state gives the serial time of the same work. It runs after
    // the parallel pass, so a warmer page cache can only lower the reported speedup.
    const serialArgs = ["--repo", reference, "--state-dir", nativePath(own.root, "serial-state"), "status", "--fingerprint-jobs", "1", "--json"];
    const serial = measureLinuxProcess(cli(), serialArgs, environment(fixture));
    const serialForecast = JSON.parse(serial.stdout) as { evals?: unknown[] };
    assert.ok([0, 1].includes(serial.status) && serialForecast.evals?.length === forecast.evals.length, "serial reference status produced the same forecast");

    copyCheckout(reference, fixture.repo);
    initRepo(fixture);
    git(fixture, fixture.repo, "commit", "--allow-empty", "-qm", "Reference workspace fixture");
    for (let n = 0; n <= Math.max(...CLICK_COUNTS); n++) writeText(nativePath(fixture.repo, `perf-item-${n}.md`), MESSAGE);
    writeText(nativePath(fixture.repo, "perf-probe.md"), MESSAGE);
    const started = nativePath(own.root, "perf-tool-started");
    const release = nativePath(own.root, "perf-tool-release");
    const probe = 'const fs = require("node:fs"); const [started, release, message] = process.argv.slice(1); fs.writeFileSync(started, "started"); const waiting = setInterval(() => { if (!fs.existsSync(release)) return; clearInterval(waiting); console.log(message); }, 25);';
    const args = JSON.stringify(["-e", probe, portablePath(started), portablePath(release), MESSAGE]);
    writeText(nativePath(fixture.repo, ".artifactize", "performance-probe.artf"), `
      tool perf-probe = { human read = builtin(op = "read", args = ["@{path self}"]) }
      artf! perf-item(path) : perf-probe = {
        path = "@{param path}"
        eval approve : human = { title = "Review the fixture file" instruction = "Read @{artf self}." }
      }
      ${Array.from({ length: Math.max(...CLICK_COUNTS) + 1 }, (_, at) => `artf perf-item-${at} = perf-item!(path = "perf-item-${at}.md")`).join("\n")}
      tool perf-tool = {
        human start = command(command = ${JSON.stringify(portablePath(asNativePath(nodeProgram)))}, args = ${args}, kind = "output", description = "Start a fixture tool with a controlled runtime.")
      }
      artf ${PROBE} : perf-probe & perf-tool = {
        path = "perf-probe.md"
        eval approve : human = { title = "Reference fixture review" instruction = "Read @{artf self}." }
      }
    `);
    const run = await verifyWaiting(fixture, fixture.repo, ["--eval", `${PROBE}/approve`]);
    return { fixture, args: ["graph", "--repo", fixture.repo], data: {
      run, request: request(fixture, `${PROBE}/approve`).id, configSeconds: config.wall,
      statusSeconds: status.wall, parallelSpeedup: serial.wall / status.wall, started, release,
    } };
  },
  run: async (app, { data, fixture, root, evidence }) => {
    const expectations = rules();
    const samples: Samples = new Map();
    const record = (operation: string, metric: string, value: number, axis: "reference" | "N" = "reference", size = 1) => {
      const key = label({ operation, metric, axis });
      const points = samples.get(key) ?? [];
      points.push([size, value]);
      samples.set(key, points);
    };
    const timed = async (operation: string, action: () => Promise<unknown>) => {
      const start = performance.now();
      await action();
      record(operation, "wall-seconds", (performance.now() - start) / SECOND);
    };
    const pid = Number(readText(nativePath(root, "benchmark-app-pid")));
    record("config-check", "wall-seconds", data.configSeconds);
    record("full-status", "wall-seconds", data.statusSeconds);
    record("full-status", "parallel-speedup", data.parallelSpeedup);
    await app.chat.createFromDialog("repo / master");
    await app.chat.show("Graph");
    await app.graph.until(async () => (await app.graph.scan()) === "Workspace not checked" && await app.graph.hasTool("Find"), "the reference graph and its Find tool are visible", 120_000);
    await app.graph.camera();
    const find = async (name: string) => {
      await app.graph.openFind();
      await app.graph.findText(name, (shown) => shown.entries.some((entry) => entry.name === name), `${name} is found`);
    };
    // Fold state is shared across Details; use a separate, unmeasured Artifact to open Source.
    const warm = "perf-item-0";
    await find(warm);
    await app.graph.chooseFound(warm, `Artifact ${warm}`);
    await app.detail.toggleSection("Source");
    await app.detail.definitionUntil(warm, (shown) => shown.source !== null, "the warm-up Source loaded");
    await app.detail.close();
    const sampler = observeLinuxProcess(pid, SAMPLE_MS);
    const read = sampler.read;
    const baseline = read();
    try {
      for (let n = 1; n <= Math.max(...CLICK_COUNTS); n++) {
        const name = `perf-item-${n}`;
        await find(name);
        const before = read().anonymous;
        await timed("graph-node", async () => {
          await app.graph.chooseFound(name, `Artifact ${name}`);
          await app.detail.definitionUntil(name, (shown) => shown.source !== null, `${name} Source loaded`);
          await app.until(async () => (await app.detail.section(`Tools of ${name}`)).includes("perf-probe.read"), `${name} tools are shown`);
          await app.detail.until((shown) => shown.evals.some((row) => row.id === `e:${name}/approve` && row.status === "would run"), `${name} scoped status settled`);
        });
        record("graph-node", "retained-bytes", Math.max(0, read().anonymous - before));
        if (CLICK_COUNTS.includes(n)) record("desktop-soak", "retained-bytes", Math.max(0, read().anonymous - baseline.anonymous), "N", n);
        await app.detail.close();
      }

      await app.mode("Review");
      await timed("human-open", () => app.review.openListed(data.request));
      await timed("human-claim", () => app.review.claim());
      await timed("human-tool", async () => {
        await app.review.runTool("perf-tool.start");
        await app.eventually(() => exists(data.started), "the tool reached its entry point");
      });
      // Release and check the deliberately gated work only after the measurement ends.
      writeText(data.release, "go");
      await app.review.runUntil("perf-tool.start", (rows) => rows.some((row) => row.includes(MESSAGE)), "the fixture tool returned its text");
      await app.review.choose("GREEN");
      await timed("human-submit", async () => assert.notEqual((await app.review.submit()).completed, ""));
      const ended = await artifactizeAsync(fixture, ["run", "show", data.run, "--wait", "--json"]);
      assert.equal(ended.status, 0, ended.stderr || ended.stdout);
      const worktree = nativePath(root, "benchmark-worktree");
      git(fixture, fixture.repo, "worktree", "add", "-qb", "benchmark-soak", worktree);
      writeText(nativePath(worktree, "changed.md"), MESSAGE);
      await app.mode("Verify");
      await app.pane.branch("repo  benchmark-soak");
      await app.mode("Chat");
      await app.chat.show("Graph");
      await app.graph.checkAll();
      await app.graph.until(async () => /^Scanned at /.test(await app.graph.scan()), "the explicit reference check settled", 900_000);
      await app.mode("Verify");
      const idleStart = performance.now();
      const idleCpu = read().cpuSeconds;
      const duration = expectations.find((rule) => label(rule) === "desktop-soak/wall-seconds/reference")?.bound;
      assert.ok(duration && duration > 0, "the contract declares the soak length");
      while (performance.now() - idleStart < duration * SECOND) {
        await delay(IDLE_SAMPLE_MS);
        await app.graph.title(); // Keep the WebDriver connection alive without acting on the app.
        read();
      }
      const settled = read();
      const peak = sampler.peak();
      record("desktop-soak", "wall-seconds", (performance.now() - idleStart) / SECOND);
      record("desktop-soak", "idle-cores", (settled.cpuSeconds - idleCpu) / ((performance.now() - idleStart) / SECOND));
      record("desktop-soak", "retained-bytes", Math.max(0, settled.anonymous - baseline.anonymous));
      console.log(`RssAnon bytes: baseline=${baseline.anonymous} peak=${peak} settled=${settled.anonymous}`);
      writeJson(nativePath(makeDirectory(evidence), "performance.json"), { samples: Object.fromEntries(samples), baseline: baseline.anonymous, peak, settled: settled.anonymous });
      check(expectations, samples);
    } finally {
      sampler.stop();
    }
  },
});
