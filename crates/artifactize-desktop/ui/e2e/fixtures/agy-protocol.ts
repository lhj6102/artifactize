// What the stand-in `agy` and its scenario agree on. It imports nothing, so the stand-in runs
// from a staged copy of itself and this file alone.
export const SIGN_IN_URL = "https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&state=e2e-only";
export const SIGN_IN_CODE = "fixture-code";
export const AGY_PROMPT = "Tell me which fixture model is answering.";
export const AGY_PARTIAL = "Fixture Pro is answering";
export const AGY_ANSWER = `${AGY_PARTIAL} over ACP.`;
/** A link attached to the first prompt; the stand-in answers a prompt carrying it with an image. */
export const AGY_LINK = "https://example.com/fixture-models";
export const AGY_IMAGE = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
export const AGY_MODELS = [{ value: "fixture-flash", name: "Fixture Flash" }, { value: "fixture-pro", name: "Fixture Pro" }];
/** A prompt the stand-in answers only after asking to edit a file, as a tool call does. */
export const AGY_PERMISSION_PROMPT = "Fix the release notes.";
export const AGY_PERMISSION_TITLE = "Edit RELEASE.md";
export const AGY_PERMISSION_OPTIONS = [{ optionId: "allow-once", name: "Allow once", kind: "allow_once" }, { optionId: "reject-once", name: "Reject", kind: "reject_once" }];
/** Before it asks, the stand-in runs a command whose output streams and which fails. */
export const AGY_COMMAND_TITLE = "npm test --prefix docs";
export const AGY_COMMAND_OUTPUT = ["checking 12 links\n", "docs: 2 links broken\n"];
export const AGY_COMMAND_EXIT = 1;
/** The files the edit it asks about changes: one diff each, on the card and the tool. */
export const AGY_PERMISSION_FILES = ["RELEASE.md", "CHANGELOG.md"];
/** What the stand-in answers once the reviewer chose `optionId`. */
export const agyChose = (optionId: string) => `The agent got ${optionId}.`;

/** Another permission turn, held until both the permission and the turn are cancelled. */
export const AGY_STOP_PROMPT = "Rework the migration notes.";
export const AGY_STOP_TOOL = "Edit MIGRATION.md";
export const AGY_STOP_FINAL = "The agent finished cleaning up after Stop.";

/** The command the stand-in offers, what it answers it with, and the context it then uses. */
export const AGY_COMMAND = { name: "release-notes", description: "Draft the release notes" };
export const AGY_COMMAND_ANSWER = "Drafted the release notes.";
/** The context the agent reports using, and its session's running cost. */
export const AGY_USAGE = { used: 50000, size: 200000, cost: { amount: 0.42, currency: "USD" } };
/** A message that names a file, an Artifact and a Run with `@`, and what the stand-in answers. */
export const AGY_MENTION_PROMPT = "Read what I named.";
export const AGY_MENTION_ANSWER = "Read the named file, Artifact and Run.";
/** A session the fixture's terminal started and the desktop can load through ACP. */
export const AGY_SAVED_TITLE = "Terminal release planning";
export const AGY_SAVED_PROMPT = "What should the next release include?";
export const AGY_SAVED_REPLY = "Start with the migration notes.";

/** A prompt the stand-in answers by calling `verify` on its own Artifactize MCP server, the one
 * a person configures for the CLI, not the server Chat hands the session. */
export const AGY_VERIFY_PROMPT = "Verify the release docs.";
export const AGY_VERIFY_TITLE = "verify (artifactize MCP Server)";
export const AGY_VERIFY_ANSWER = "Verify started on my own Artifactize server.";
