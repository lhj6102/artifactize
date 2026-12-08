import { execFile } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, URL } from "node:url";
import { beforeAll, expect, test } from "vitest";
import { Fixture, jsonAt } from "./fixture.js";

const WORKSPACE = fileURLToPath(new URL("../../", import.meta.url));
const ALICE = { id: 101, login: "alice" };
const BOB = { id: 202, login: "bob" };
const TEAM = "Shared CLI reviews";
const CI = "read-ci";
// Watchdogs guard broken child processes, not the timing of any assertion.
const BUILD_TIMEOUT_MS = 12 * 60 * 1_000;
const CLI_TIMEOUT_MS = 45 * 1_000;

interface CommandOutput { code: number; stdout: string; stderr: string }

function command(program: string, args: string[], options: {
  cwd: string; env?: NodeJS.ProcessEnv; timeout: number;
}): Promise<CommandOutput> {
  return new Promise((resolve, reject) => {
    const child = execFile(program, args, { ...options, maxBuffer: 8 * 1024 * 1024 }, (error, stdout, stderr) => {
      if (error && typeof error.code !== "number") {
        // Do not include the command line or output in process errors: they can
        // contain an invite code or CI token.
        reject(new Error(`Could not complete ${program}: ${error.code ?? error.signal ?? "unknown cause"}.`));
        return;
      }
      resolve({ code: typeof error?.code === "number" ? error.code : 0, stdout, stderr });
    });
    child.stdin?.end();
  });
}

interface CargoArtifact { reason: string; target?: { name: string }; executable?: string }
let cli: string;
beforeAll(async () => {
  const built = await command("cargo", ["build", "--locked", "-p", "artifactize", "--bin", "artifactize", "--message-format=json-render-diagnostics"], {
    cwd: WORKSPACE, timeout: BUILD_TIMEOUT_MS,
  });
  expect(built.code, built.stderr).toBe(0);
  const executable = built.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line) as CargoArtifact)
    .findLast(event => event.reason === "compiler-artifact" && event.target?.name === "artifactize" && event.executable)?.executable;
  if (!executable) throw new Error("Cargo did not report an artifactize CLI executable.");
  cli = executable;
}, BUILD_TIMEOUT_MS + 5_000);

function localEnvironment(url: string, root: string): NodeJS.ProcessEnv {
  // User configuration, credentials, and HTTP proxies must not affect the fixture.
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(ARTIFACTIZE_|(?:ALL|HTTP|HTTPS|NO)_PROXY$)/i.test(key)));
  return { ...env, ARTIFACTIZE_REMOTE: url, ARTIFACTIZE_STATE_HOME: root };
}

class Machine {
  constructor(private readonly repo: string, private readonly state: string, private readonly env: NodeJS.ProcessEnv) {}

  run(...args: string[]): Promise<CommandOutput> {
    return command(cli, ["--state-dir", this.state, "--repo", this.repo, ...args], {
      cwd: this.repo, env: this.env, timeout: CLI_TIMEOUT_MS,
    });
  }

  async json<T>(args: string[]): Promise<T> {
    const output = await this.run(...args, "--json");
    expect(output.code, `CLI ${args.slice(0, 2).join(" ")} failed`).toBe(0);
    return JSON.parse(output.stdout) as T;
  }

  async verify(...policy: string[]): Promise<Run> {
    try {
      return await this.json<Run>(["verify", "app", "--wait", ...policy]);
    } catch (error) {
      // Losing a CLI observer does not cancel a Run. Settle opened Runs before
      // the fixture removes their inputs, even when verification fails.
      const runs = await this.json<Array<Pick<Run, "id" | "status">>>(["run", "list"]);
      for (const run of runs.filter(run => run.status === "RUNNING" || run.status === "WAITING_HUMAN")) {
        await this.json(["run", "cancel", run.id]);
        await this.run("run", "show", run.id, "--wait", "--timeout-ms", String(CLI_TIMEOUT_MS / 2));
      }
      throw error;
    }
  }

  async login(user: typeof ALICE): Promise<void> {
    const login = await this.run("remote", "login", "--json");
    expect(login.code).toBe(0);
    expect(login.stderr).toContain("Enter code ABCD-EFGH at https://github.test/login/device");
    expect(JSON.parse(login.stdout)).toEqual(user);
  }
}

interface Team { id: string; name: string; role: "owner" | "member" }
interface Run {
  id: string;
  status: string;
  executionsStarted: number;
  requests: Array<{
    key: string;
    status: string;
    executionId: string;
    origin?: { publisher: string };
    provenance: { runId: string };
  }>;
}

async function repository(root: string): Promise<string> {
  const repo = join(root, "repo");
  await mkdir(join(repo, ".artifactize"), { recursive: true });
  await mkdir(join(repo, "app"));
  await writeFile(join(repo, "app", "review.txt"), "a reviewable input\n");
  await writeFile(join(repo, ".artifactize", "repo.artf"), `
artf app : files = {
  path = "app/"
  eval check : runtime(command = ${JSON.stringify(process.execPath)}, args = ["-e", "process.exit(0)"]) = {
    title = "Check the app"
  }
}
`);
  return repo;
}

test("the real CLI publishes to the Worker and a second signed-in machine reuses without executing", { timeout: 180_000 }, async () => {
  const root = await mkdtemp(join(tmpdir(), "artifactize-cloud-cli-"));
  try {
    const repo = await repository(root);
    const service = await Fixture.start("production");
    try {
      const url = await service.url();
      const env = localEnvironment(url, root);
      const alice = new Machine(repo, join(root, "alice"), env);
      const bob = new Machine(repo, join(root, "bob"), env);

      service.armLogin(ALICE);
      await alice.login(ALICE);
      const team = await alice.json<Team>(["remote", "team", "create", TEAM]);
      expect(team).toEqual({ id: expect.any(String), name: TEAM, role: "owner" });
      const first = await alice.verify();
      expect(first).toMatchObject({ status: "GREEN", executionsStarted: 1, requests: [{ status: "GREEN" }] });

      const { code } = await alice.json<{ code: string }>(["remote", "team", "invite"]);
      service.armLogin(BOB);
      await bob.login(BOB);
      expect(await bob.json<Team>(["remote", "team", "join", code])).toEqual({ ...team, role: "member" });
      const status = await bob.run("remote", "status");
      expect(status.code).toBe(0);
      expect(status.stdout).toContain(`Remote: ${url}`);
      expect(status.stdout).toContain("Signed in as bob (scopes: read,publish).");
      expect(status.stdout).toContain(`Team: ${TEAM} (${team.id})`);
      const reused = await bob.verify("--max-executions", "0");
      expect(reused.id).not.toBe(first.id);
      expect(reused).toMatchObject({ status: "GREEN", executionsStarted: 0, requests: [{
        status: "GREEN", key: first.requests[0].key, origin: { publisher: ALICE.login }, provenance: { runId: first.id },
      }] });

      const { token } = await alice.json<{ token: string }>(["remote", "token", "add", CI, "--scopes", "read"]);
      const ci = new Machine(repo, join(root, "ci"), { ...env, ARTIFACTIZE_REMOTE_TOKEN: token });
      expect(await ci.json(["remote", "status"])).toMatchObject({ principal: CI, scopes: ["read"], selectedTeam: { id: team.id, name: TEAM } });
      const push = await ci.run("remote", "push");
      expect(push.code).not.toBe(0);
      expect(push.stderr).toContain(`Remote token ${CI} lacks the publish scope.`);

      // Also hit the actual service as CI: a client preflight refusal alone would
      // pass even if the Worker accepted a PUT. Reuse the real CLI's record body.
      const key = first.requests[0].key;
      const lookup = await jsonAt<{ records: Record<string, object> }>(await service.send("POST", `/v1/teams/${team.id}/lookup`, {
        token, value: { keys: [key] },
      }), 200);
      expect(lookup.records[key]).toMatchObject({ executionId: first.requests[0].executionId, publisher: ALICE.login });
      const refused = await service.send("PUT", `/v1/teams/${team.id}/entries/${key}`, { token, value: lookup.records[key] });
      expect(await jsonAt(refused, 403)).toEqual({ error: "This token lacks the publish scope." });
    } finally {
      await service.dispose();
    }
  } finally {
    // A settled --wait may print just before the worker closes the state files.
    await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
});
