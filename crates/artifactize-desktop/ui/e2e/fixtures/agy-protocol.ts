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
/** The model `agy models` lists for Review, one line for each of its efforts. */
export const AGY_REVIEW_MODEL = { value: "fixture-review", name: "Fixture Review", efforts: ["High", "Low"] };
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

/** A prompt the stand-in answers by asking to leave plan mode, as the Claude bridge asks it: its
 * plan's steps, then a standard `switch_mode` permission showing the plan with its options. A
 * message that starts as Revise… leaves it asks again with the plan revised. */
export const AGY_PLAN_PROMPT = "Plan the release notes update.";
export const AGY_PLAN_REVISE = "Revise the plan: ";
export const AGY_PLAN_TITLE = "Leave plan mode";
export const AGY_PLAN = "1. Rewrite `release/notes.md`\n2. Check the wording";
export const AGY_PLAN_STEP = "Rewrite the release notes";
/** The Artifact of the release project whose folder holds what the plan names. */
export const AGY_PLAN_ARTIFACTS = ["release"];
export const AGY_PLAN_OPTIONS = [{ optionId: "approve-plan", name: "Approve plan", kind: "allow_once" }, { optionId: "reject-plan", name: "Reject plan", kind: "reject_once" }];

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

/** A prompt the stand-in answers by editing a file of the checkout, reporting the edit as an
 * ACP diff, and by running a command that changes another file without reporting it. */
export const AGY_CHANGES_PROMPT = "Move the release to Friday.";
export const AGY_CHANGES_ANSWER = "The release notes say Friday now.";
/** The reported edit: one line replaced in the release's notes, written on disk too. */
export const AGY_CHANGES_FILE = "release/notes.md";
export const AGY_CHANGES_OLD = "# Release notes\n- Ready to ship.\n";
export const AGY_CHANGES_NEW = "# Release notes\n- Ready to ship on Friday.\n";
/** What the command changes on disk; its tool call carries no diff. */
export const AGY_COMMAND_FILE = "docs/notes.md";
export const AGY_COMMAND_FORMAT = "npm run format --prefix docs";
/** A second turn's reported edit: a new file of two lines. */
export const AGY_CHANGELOG_PROMPT = "Start a changelog.";
export const AGY_CHANGELOG_ANSWER = "The changelog is started.";
export const AGY_CHANGELOG_FILE = "CHANGELOG.md";
export const AGY_CHANGELOG_TEXT = "# Changelog\n- The release moves to Friday.\n";

/** A side chat's question about a Run (J-CHAT-SIDE): the stand-in answers it only when the
 * message carries the summary of the conversation it was opened from and the Run attached. */
export const AGY_SIDE_PROMPT = "What did this Run find?";
export const AGY_SIDE_ANSWER = "The Run found the migration notes missing.";
/** How a side chat's summary is named, and what it answers without one. */
export const AGY_SIDE_SUMMARY = "chat-summary:";
export const AGY_SIDE_UNSEEDED = "The side chat came without its summary or its Run.";
/** What Commit with evidence asks (J-CHAT-COMMIT): the stand-in answers either message, when it
 * carries the Run as an embedded resource, by asking to run its Git command and answering with
 * the option chosen, as an agent's own permission asks before a command. */
export const AGY_COMMIT_ASKED = "Commit the changes in this checkout with Git";
export const AGY_PULL_REQUEST_ASKED = "Open a pull request for this branch";
export const AGY_COMMIT_TITLE = "git commit";
export const AGY_PULL_REQUEST_TITLE = "gh pr create";

/** A cold ACP prompt can include earlier turns before its current message. Route only the
 * current message; an attached resource or a prior request must not count as fresh input. */
export function agyMessage(prompt: unknown): string {
  const parts: { type?: unknown; text?: unknown }[] = Array.isArray(prompt) ? prompt : [];
  const text = parts.find((part) => part?.type === "text")?.text;
  if (typeof text !== "string") return "";
  const boundary = "\n\nCurrent user message:\n";
  const at = text.lastIndexOf(boundary);
  return at < 0 ? text : text.slice(at + boundary.length);
}
