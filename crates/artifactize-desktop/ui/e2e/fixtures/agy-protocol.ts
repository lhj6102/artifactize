// What the stand-in `agy` and its scenario agree on. It imports nothing, so the stand-in runs
// from a staged copy of itself and this file alone.
export const SIGN_IN_URL = "https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&state=e2e-only";
export const SIGN_IN_CODE = "fixture-code";
export const AGY_PROMPT = "Tell me which fixture model is answering.";
export const AGY_PARTIAL = "Fixture Pro is answering";
export const AGY_ANSWER = `${AGY_PARTIAL} over ACP.`;
export const AGY_MODELS = [{ value: "fixture-flash", name: "Fixture Flash" }, { value: "fixture-pro", name: "Fixture Pro" }];
/** A prompt the stand-in answers only after asking to edit a file, as a tool call does. */
export const AGY_PERMISSION_PROMPT = "Fix the release notes.";
export const AGY_PERMISSION_TITLE = "Edit RELEASE.md";
export const AGY_PERMISSION_OPTIONS = [{ optionId: "allow-once", name: "Allow once", kind: "allow_once" }, { optionId: "reject-once", name: "Reject", kind: "reject_once" }];
/** What the stand-in answers once the reviewer chose `optionId`. */
export const agyChose = (optionId: string) => `The agent got ${optionId}.`;

/** A session the fixture's terminal started and the desktop can load through ACP. */
/** The command the stand-in offers, what it answers it with, and the context it then uses. */
export const AGY_COMMAND = { name: "release-notes", description: "Draft the release notes" };
export const AGY_COMMAND_ANSWER = "Drafted the release notes.";
export const AGY_USAGE = { used: 50000, size: 200000 };
export const AGY_SAVED_TITLE = "Terminal release planning";
export const AGY_SAVED_PROMPT = "What should the next release include?";
export const AGY_SAVED_REPLY = "Start with the migration notes.";

/** A prompt the stand-in answers by calling `verify` on its own Artifactize MCP server, the one
 * a person configures for the CLI, not the server Chat hands the session. */
export const AGY_VERIFY_PROMPT = "Verify the release docs.";
export const AGY_VERIFY_TITLE = "verify (artifactize MCP Server)";
export const AGY_VERIFY_ANSWER = "Verify started on my own Artifactize server.";
