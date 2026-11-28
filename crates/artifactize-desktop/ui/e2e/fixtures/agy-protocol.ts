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
