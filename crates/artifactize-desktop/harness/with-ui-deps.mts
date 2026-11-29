// Desktop evals may start together in a fresh worktree. Install in each eval, but only
// one at a time: pnpm cannot update one workspace's node_modules concurrently. The
// lock is released before the eval starts its actual work.
import { runStep } from "../ui/e2e/build.ts";
import { packageCommand, withVariable } from "../ui/e2e/platform.ts";
import { asNativePath, nativePath, realNativePath, runVisible, withMachineLock } from "../ui/e2e/portable.ts";

const [program, ...args] = process.argv.slice(2);
if (program !== "node" && program !== "pnpm") throw new Error("expected a node or pnpm command");
const ui = realNativePath(nativePath(import.meta.dirname, "..", "ui"));
const install = packageCommand(["install", "--frozen-lockfile", "--prefer-offline"]);
const env = withVariable(process.env, "npm_config_verify_deps_before_run", "false");
await withMachineLock(`desktop-ui-deps:${ui}`, async () => {
  await runStep(install.program, install.args, { cwd: ui, env });
});

// Nested pnpm commands use this installation rather than running another unguarded one.
const command = program === "pnpm" ? packageCommand(args) : { program: process.execPath, args };
process.exitCode = await runVisible(command.program, command.args, env, asNativePath(process.cwd()));
