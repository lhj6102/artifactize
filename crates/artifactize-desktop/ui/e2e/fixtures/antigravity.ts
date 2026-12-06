// A fixture-owned installation of the Antigravity CLI. Initially off PATH: the scenario can
// install it and change its reported version while the app is open, as on a user's machine.
import { statSync } from "node:fs";
import { folderHoldsCommand, nodeProgram, samePath, withPathFirst, writeNodeCommand, type Environment } from "../platform.ts";
import { copyFile, makeDirectory, nativePath, readTextIfExists, suitePath, writeText, type NativePath } from "../portable.ts";
import type { Fixture } from "./repo.ts";

export { AGY_ANSWER, AGY_COMMAND, AGY_COMMAND_ANSWER, AGY_COMMAND_EXIT, AGY_COMMAND_OUTPUT, AGY_COMMAND_TITLE, AGY_MODELS, AGY_PARTIAL, AGY_PERMISSION_FILES, AGY_PERMISSION_OPTIONS, AGY_PERMISSION_PROMPT, AGY_PERMISSION_TITLE, AGY_PROMPT, agyChose, SIGN_IN_CODE, SIGN_IN_URL } from "./agy-protocol.ts";
import { SIGN_IN_URL } from "./agy-protocol.ts";

/** The stand-in's own files, copied into `program`: an ACP preset runs no entry code held in a
 * repository or in this suite's checkout, so the CLI runs from the fixture's own folder. */
function stageProgram(program: NativePath): NativePath {
  for (const file of ["agy.ts", "agy-protocol.ts"]) copyFile(suitePath("fixtures", file), nativePath(program, file));
  writeText(nativePath(program, "package.json"), `${JSON.stringify({ type: "module" })}\n`);
  return nativePath(program, "agy.ts");
}

export function antigravity(fixture: Pick<Fixture, "root">, env: Environment) {
  const bin = makeDirectory(nativePath(fixture.root, "agy-bin"));
  const staged = makeDirectory(nativePath(fixture.root, "agy-staged"));
  const program = stageProgram(makeDirectory(nativePath(fixture.root, "agy-program")));
  // The launcher form ACP pins: `exec "$NODE" "$SCRIPT" "$@"`, both named by the fixture.
  const command = writeNodeCommand(staged, "agy", "DESKTOP_TEST_AGY_PROGRAM");
  const version = nativePath(fixture.root, "agy-version");
  writeText(version, "1.5.0");
  const answer = nativePath(fixture.root, "agy-answer");
  // Each prompt the stand-in receives, one line each: none may arrive before Trust.
  const prompts = nativePath(fixture.root, "agy-prompts");
  // The ACP child records its startup cwd and the test's consent boundary, independently of
  // whether Chat ever sends anything to it. The test alone writes the boundary file.
  const starts = nativePath(fixture.root, "agy-starts");
  const consent = nativePath(fixture.root, "agy-consent");
  return {
    env: {
      ...withPathFirst(env, [bin], (folder) => !folderHoldsCommand(folder, "agy")),
      DESKTOP_TEST_NODE: nodeProgram,
      DESKTOP_TEST_AGY_PROGRAM: program,
      DESKTOP_TEST_AGY_VERSION: version,
      DESKTOP_TEST_AGY_ANSWER: answer,
      DESKTOP_TEST_AGY_PROMPTS: prompts,
      DESKTOP_TEST_AGY_STARTS: starts,
      DESKTOP_TEST_AGY_CONSENT: consent,
      DESKTOP_TEST_AGY_SIGNED_IN: nativePath(fixture.root, "agy-signed-in"),
      // The engine checks the URL's shape; the stand-in browser never contacts Google.
      DESKTOP_TEST_BROWSER_RECORD_ONLY: SIGN_IN_URL,
    },
    data: { staged: nativePath(staged, command), installed: nativePath(bin, command), version, answer, prompts, starts, consent },
  };
}

/** Group allowlisted fixture timestamps by process, without exporting process IDs or inputs. */
function antigravityPhases(fixture: Fixture): unknown {
  const known = new Set(["start", "version", "initialize", "session/list", "session/load", "session/resume", "session/set_config_option", "session/prompt"]);
  const text = readTextIfExists(nativePath(fixture.root, "agy-prompts-methods"));
  const processes = new Map<number, { phase: string; at: string }[]>();
  for (const line of (text ?? "").trim().split("\n").slice(0, 256)) {
    try {
      const [pid, phase, at] = JSON.parse(line) as [number, string, string];
      if (!Number.isSafeInteger(pid) || !known.has(phase) || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/.test(at)) continue;
      const events = processes.get(pid) ?? [];
      events.push({ phase, at });
      processes.set(pid, events);
    } catch { /* Ignore a read concurrent with the fixture writing its last record. */ }
  }
  return [...processes.values()];
}

/** Observe the fixture’s existing logs after a journey fails. No path, prompt, or other input
 * is copied to evidence; file times stay in UTC so they can be aligned with runner logs. */
export function antigravityEvidence(fixture: Fixture): object {
  const read = (name: "starts" | "prompts") => {
    const file = nativePath(fixture.root, `agy-${name}`);
    const stat = statSync(file, { throwIfNoEntry: false });
    if (!stat) return null;
    const lines = (readTextIfExists(file) ?? "").trim().split("\n").filter(Boolean);
    return { createdAt: stat.birthtimeMs > 0 ? stat.birthtime.toISOString() : null, lastWrittenAt: stat.mtime.toISOString(), lines };
  };
  const starts = read("starts");
  const prompts = read("prompts");
  const observed = (log: ReturnType<typeof read>) => log && { createdAt: log.createdAt, lastWrittenAt: log.lastWrittenAt, records: log.lines.length };
  return {
    capturedAt: new Date().toISOString(),
    starts: starts && { ...observed(starts), workspaceRecords: starts.lines.filter((line) => {
      try { return samePath((JSON.parse(line) as { cwd: NativePath }).cwd, fixture.repo); }
      catch { return false; }
    }).length },
    prompts: observed(prompts),
    processes: antigravityPhases(fixture),
  };
}
