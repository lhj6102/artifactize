// The Claude Code CLI that Settings signs in to and artifactize's built-in ACP support starts.
// `login` opens a loopback sign-in page in the stand-in browser; its callback records the sign-in
// in the fixture before the CLI can list the account's models.
import { folderHoldsCommand, nodeProgram, withPathFirst, writeNodeCommand, type Environment } from "../platform.ts";
import { makeDirectory, nativePath, suitePath } from "../portable.ts";
import type { Fixture } from "./repo.ts";

/** `env` with the stand-in as the only `claude` on PATH, signed out. */
export function claudeCode(fixture: Pick<Fixture, "root">, env: Environment): Environment {
  const bin = makeDirectory(nativePath(fixture.root, "claude-bin"));
  writeNodeCommand(bin, "claude", "DESKTOP_TEST_CLAUDE_PROGRAM");
  return {
    // Another Claude Code on PATH, such as the developer's own, is left out.
    ...withPathFirst(env, [bin], (folder) => !folderHoldsCommand(folder, "claude")),
    DESKTOP_TEST_NODE: nodeProgram,
    DESKTOP_TEST_CLAUDE_PROGRAM: suitePath("fixtures", "claude-code.ts"),
    DESKTOP_TEST_CLAUDE_SIGNED_IN: nativePath(fixture.root, "claude-signed-in"),
    CLAUDE_CONFIG_DIR: makeDirectory(nativePath(fixture.root, "claude-config"), { private: true }),
  };
}
