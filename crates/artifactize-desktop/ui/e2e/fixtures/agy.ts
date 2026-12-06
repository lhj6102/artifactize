// Stand-in `agy`: the CLI's version flag, manual sign-in on stdio, and ACP on stdio.
import { spawn } from "node:child_process";
import { appendFileSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { join } from "node:path";
import { AGY_CHANGELOG_ANSWER, AGY_CHANGELOG_FILE, AGY_CHANGELOG_PROMPT, AGY_CHANGELOG_TEXT, AGY_CHANGES_ANSWER, AGY_CHANGES_FILE, AGY_CHANGES_NEW, AGY_CHANGES_OLD, AGY_CHANGES_PROMPT, AGY_COMMAND, AGY_COMMAND_ANSWER, AGY_COMMAND_EXIT, AGY_COMMAND_FILE, AGY_COMMAND_FORMAT, AGY_COMMAND_OUTPUT, AGY_COMMAND_TITLE, AGY_IMAGE, AGY_LINK, AGY_MENTION_ANSWER, AGY_MENTION_PROMPT, AGY_MODELS, AGY_PARTIAL, AGY_PERMISSION_FILES, AGY_PERMISSION_OPTIONS, AGY_PERMISSION_PROMPT, AGY_PERMISSION_TITLE, AGY_PLAN, AGY_PLAN_OPTIONS, AGY_PLAN_PROMPT, AGY_PLAN_REVISE, AGY_PLAN_STEP, AGY_PLAN_TITLE, AGY_PROMPT, AGY_SAVED_PROMPT, AGY_SAVED_REPLY, AGY_SAVED_TITLE, AGY_SIDE_ANSWER, AGY_SIDE_PROMPT, AGY_SIDE_SUMMARY, AGY_SIDE_UNSEEDED, AGY_STOP_FINAL, AGY_STOP_PROMPT, AGY_STOP_TOOL, AGY_USAGE, AGY_VERIFY_ANSWER, AGY_VERIFY_PROMPT, AGY_VERIFY_TITLE, agyChose, agyMessage, SIGN_IN_CODE, SIGN_IN_URL, AGY_COMMIT_ASKED, AGY_COMMIT_TITLE, AGY_PULL_REQUEST_ASKED, AGY_PULL_REQUEST_TITLE } from "./agy-protocol.ts";

const signedIn = process.env.DESKTOP_TEST_AGY_SIGNED_IN;
const version = process.env.DESKTOP_TEST_AGY_VERSION;
const answer = process.env.DESKTOP_TEST_AGY_ANSWER;
const saved = process.env.DESKTOP_TEST_AGY_SAVED === "1";
const longHistory = process.env.DESKTOP_TEST_AGY_LONG_HISTORY === "1";
const prompts = process.env.DESKTOP_TEST_AGY_PROMPTS;
const starts = process.env.DESKTOP_TEST_AGY_STARTS;
const consent = process.env.DESKTOP_TEST_AGY_CONSENT;
/** The command of the CLI's own Artifactize MCP server, as a JSON array, when it has one. */
const ownServer = process.env.DESKTOP_TEST_AGY_MCP;
/** A Run the saved terminal session verified, when it did. */
const savedRun = process.env.DESKTOP_TEST_AGY_SAVED_RUN;
if (!signedIn || !version || !answer || !prompts || !starts || !consent) throw new Error("agy must run in its fixture environment");
const traceFile = process.env.DESKTOP_TEST_AGY_TRACE;
const trace = (step: string) => {
  if (!traceFile) return;
  try { appendFileSync(traceFile, `${Date.now()} ${process.pid} agy: ${step}\n`); }
  catch { console.error("Could not append the fixture’s ACP trace"); }
};
trace("entered fixture");
process.once("exit", () => trace("fixture exited"));
const args = process.argv.slice(2).join(" ");
const lines = () => createInterface({ input: process.stdin, crlfDelay: Infinity });

/** One MCP tool call on the CLI's own server, started in the session's folder for the call. */
async function callOwnServer(cwd: string, name: string, toolArguments: object): Promise<{ content?: object[]; isError?: boolean }> {
  if (!ownServer) throw new Error("the stand-in has no MCP server of its own");
  const [command, ...rest] = JSON.parse(ownServer) as string[];
  const server = spawn(command, rest, { cwd, stdio: ["pipe", "pipe", "ignore"] });
  const replies = createInterface({ input: server.stdout, crlfDelay: Infinity })[Symbol.asyncIterator]();
  const send = (message: object) => server.stdin.write(`${JSON.stringify(message)}\n`);
  const reply = async (id: number) => {
    for (;;) {
      const next = await replies.next();
      if (next.done) throw new Error("the stand-in's MCP server closed before it answered");
      const message = JSON.parse(next.value) as { id?: number; result?: { content?: object[]; isError?: boolean } };
      if (message.id === id) return message.result ?? { isError: true };
    }
  };
  send({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "agy", version: "fixture" } } });
  await reply(1);
  send({ jsonrpc: "2.0", method: "notifications/initialized" });
  send({ jsonrpc: "2.0", id: 2, method: "tools/call", params: { name, arguments: toolArguments } });
  const result = await reply(2);
  // Closing its input ends the server; the Run it started is the project's, not the server's.
  server.stdin.end();
  return result;
}

if (args === "--version") {
  trace("version reply");
  console.log(`agy ${readFileSync(version, "utf8")}`);
} else if (args === "update" && saved) {
  writeFileSync(version, "1.5.23");
} else if (args === "acp --login") {
  trace("sign-in prompt");
  console.log(`Open this URL to sign in: ${SIGN_IN_URL}`);
  // EOF or process cancellation does not sign the fixture in.
  for await (const code of lines()) {
    if (code === SIGN_IN_CODE) writeFileSync(signedIn, "signed in");
    else process.exitCode = 1;
    break;
  }
} else if (args === "acp" || args === "acp --sandbox --include-default-customizations=false") {
  trace("ACP fixture ready");
  let model = AGY_MODELS[0].value;
  let sessionId = "agy-fixture";
  let cwd = process.cwd();
  appendFileSync(starts, `${JSON.stringify({ cwd, consent: existsSync(consent) })}\n`);
  const config = (currentValue: string) => [{ id: "model", name: "Model", category: "model", type: "select", currentValue, options: AGY_MODELS }];
  const input = lines()[Symbol.asyncIterator]();
  const embeds = (prompt: unknown) => Array.isArray(prompt) && prompt.some((part: { type?: unknown }) => part.type === "resource");
  const update = (change: object) => console.log(JSON.stringify({ jsonrpc: "2.0", method: "session/update", params: { sessionId, update: change } }));
  const chunk = (text: string, sessionUpdate = "agent_message_chunk") => update({ sessionUpdate, content: { type: "text", text } });
  /** How many times the stand-in asked to leave plan mode: each ask has its own call and ID. */
  let planAsks = 0;
  /** How many times it asked to run a Git command for Commit with evidence. */
  let gitAsks = 0;
  for (;;) {
    const next = await input.next();
    if (next.done) break;
    const { id, method, params } = JSON.parse(next.value) as { id: number; method: string; params: Record<string, unknown> };
    if (["initialize", "session/list", "session/load", "session/resume", "session/new", "session/set_config_option", "session/prompt", "session/cancel"].includes(method)) trace(`received ${method}`);
    if (method === "session/prompt") appendFileSync(prompts, `${JSON.stringify(params.prompt)}\n`);
    if (typeof params?.cwd === "string") cwd = params.cwd;
    const message = method === "session/prompt" ? agyMessage(params.prompt) : "";
    let result: object;
    if (method === "initialize") result = { protocolVersion: 1, agentCapabilities: { auth: { logout: {} }, promptCapabilities: { image: true, embeddedContext: true }, ...(saved ? { loadSession: true, sessionCapabilities: { list: {}, resume: {} } } : {}) } };
    else if (method === "session/list" && saved && existsSync(signedIn)) {
      result = { sessions: [{ sessionId: "agy-terminal", cwd: params.cwd, title: AGY_SAVED_TITLE, updatedAt: "2026-08-14T12:00:00Z" }] };
    } else if ((method === "session/load" || method === "session/resume") && saved && existsSync(signedIn) && params.sessionId === "agy-terminal") {
      sessionId = "agy-terminal";
      model = AGY_MODELS[1].value;
      if (method === "session/load") {
        chunk(AGY_SAVED_PROMPT, "user_message_chunk");
        chunk(AGY_SAVED_REPLY);
        if (longHistory) {
          for (let event = 0; event < 2_100; event++) chunk(".");
        }
        // The terminal's verify, as its history keeps it: the tool's Run link and nothing else.
        if (savedRun) update({ sessionUpdate: "tool_call", toolCallId: "verify-saved", title: AGY_VERIFY_TITLE, kind: "other", status: "completed",
          content: [{ type: "content", content: { type: "resource_link", uri: `artifactize:run/${savedRun}`, name: savedRun } }] });
      }
      result = { configOptions: config(model) };
    }
    else if (method === "logout") {
      rmSync(signedIn, { force: true });
      result = {};
    } else if (method === "session/new" && existsSync(signedIn)) {
      sessionId = "agy-fixture";
      result = { sessionId, configOptions: config(model) };
      // The commands it offers follow the open reply, as adapters send them.
      console.log(JSON.stringify({ jsonrpc: "2.0", id, result }));
      update({ sessionUpdate: "available_commands_update", availableCommands: [{ ...AGY_COMMAND, input: null }] });
      continue;
    }
    else if (method === "session/set_config_option" && params.sessionId === sessionId && params.configId === "model" && typeof params.value === "string" && AGY_MODELS.some(({ value }) => value === params.value)) {
      model = params.value;
      result = { configOptions: config(model) };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && message.includes(AGY_SIDE_PROMPT)) {
      // A side chat's first message: the summary of the conversation it was opened from, which
      // holds that conversation's words, and the Run it asks about, each an embedded resource.
      const parts = (Array.isArray(params.prompt) ? params.prompt : []) as { type?: unknown; resource?: { uri?: unknown; text?: unknown } }[];
      const resource = (start: string) => parts.find((part) => part.type === "resource" && typeof part.resource?.uri === "string" && part.resource.uri.startsWith(start))?.resource;
      const summary = resource(AGY_SIDE_SUMMARY);
      const seeded = typeof summary?.text === "string" && summary.text.includes(AGY_SAVED_REPLY) && resource("artifactize:run/") !== undefined;
      chunk(seeded ? AGY_SIDE_ANSWER : AGY_SIDE_UNSEEDED);
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && message.includes(AGY_MENTION_PROMPT) && embeds(params.prompt)) {
      // Only the message that names things with `@` embeds a resource; the handoff of earlier
      // turns each new session's prompt carries repeats their text, never their resources.
      chunk(AGY_MENTION_ANSWER);
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId
      && (message === AGY_PLAN_PROMPT || message.startsWith(AGY_PLAN_REVISE))) {
      // The plan's steps and the pending call, then a request to leave plan mode that shows the
      // plan; it answers with the option chosen.
      planAsks += 1;
      const call = `leave-plan-${planAsks}`;
      update({ sessionUpdate: "plan", entries: [{ content: AGY_PLAN_STEP, priority: "high", status: "pending" }] });
      update({ sessionUpdate: "tool_call", toolCallId: call, title: AGY_PLAN_TITLE, kind: "switch_mode", status: "pending" });
      const ask = 9100 + planAsks;
      console.log(JSON.stringify({ jsonrpc: "2.0", id: ask, method: "session/request_permission", params: {
        sessionId,
        toolCall: { toolCallId: call, title: AGY_PLAN_TITLE, kind: "switch_mode", status: "pending",
          content: [{ type: "content", content: { type: "text", text: AGY_PLAN } }] },
        options: AGY_PLAN_OPTIONS,
      } }));
      let chosen: string | undefined;
      while (chosen === undefined) {
        const reply = await input.next();
        if (reply.done) throw new Error("the client closed the session before answering the plan");
        const message = JSON.parse(reply.value) as { id?: number; result?: { outcome?: { outcome?: string; optionId?: string } } };
        if (message.id !== ask) continue;
        const outcome = message.result?.outcome;
        chosen = outcome?.outcome === "selected" && typeof outcome.optionId === "string" ? outcome.optionId : `${outcome?.outcome ?? "no outcome"}`;
      }
      update({ sessionUpdate: "tool_call_update", toolCallId: call, status: "completed" });
      chunk(agyChose(chosen));
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && embeds(params.prompt)
      && (message.includes(AGY_COMMIT_ASKED) || message.includes(AGY_PULL_REQUEST_ASKED))) {
      // Commit with evidence: the Git command it would run, asked on its own permission card
      // as an agent's command is; it answers with the option chosen and runs nothing.
      gitAsks += 1;
      const call = `git-${gitAsks}`;
      const title = message.includes(AGY_PULL_REQUEST_ASKED) ? AGY_PULL_REQUEST_TITLE : AGY_COMMIT_TITLE;
      update({ sessionUpdate: "tool_call", toolCallId: call, title, kind: "execute", status: "pending" });
      const ask = 9200 + gitAsks;
      console.log(JSON.stringify({ jsonrpc: "2.0", id: ask, method: "session/request_permission", params: {
        sessionId,
        toolCall: { toolCallId: call, title, kind: "execute", status: "pending" },
        options: AGY_PERMISSION_OPTIONS,
      } }));
      let chosen: string | undefined;
      while (chosen === undefined) {
        const reply = await input.next();
        if (reply.done) throw new Error("the client closed the session before answering the Git command");
        const message = JSON.parse(reply.value) as { id?: number; result?: { outcome?: { outcome?: string; optionId?: string } } };
        if (message.id !== ask) continue;
        const outcome = message.result?.outcome;
        chosen = outcome?.outcome === "selected" && typeof outcome.optionId === "string" ? outcome.optionId : `${outcome?.outcome ?? "no outcome"}`;
      }
      update({ sessionUpdate: "tool_call_update", toolCallId: call, status: chosen === "allow-once" ? "completed" : "cancelled" });
      chunk(agyChose(chosen));
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId
      && (message.includes(AGY_PERMISSION_PROMPT) || message.includes(AGY_STOP_PROMPT))) {
      const stopping = message.includes(AGY_STOP_PROMPT);
      // Run a command whose output streams, then ask before editing two files and answer with
      // what the client chose. The Stop prompt only asks, and Stop answers.
      const diffs = stopping ? [] : AGY_PERMISSION_FILES.map((path) => ({ type: "diff", path, oldText: "Old notes\n", newText: `New notes for ${path}\n` }));
      if (!stopping) {
        update({ sessionUpdate: "tool_call", toolCallId: "test-docs", title: AGY_COMMAND_TITLE, kind: "execute", status: "in_progress",
          content: [{ type: "terminal", terminalId: "test-docs" }] });
        for (const data of AGY_COMMAND_OUTPUT) {
          update({ sessionUpdate: "tool_call_update", toolCallId: "test-docs", _meta: { terminal_output_delta: { terminal_id: "test-docs", data } } });
        }
        update({ sessionUpdate: "tool_call_update", toolCallId: "test-docs", status: "failed",
          _meta: { terminal_exit: { terminal_id: "test-docs", exit_code: AGY_COMMAND_EXIT, signal: null } } });
        update({ sessionUpdate: "tool_call", toolCallId: "edit-notes", title: AGY_PERMISSION_TITLE, kind: "edit", status: "pending", content: diffs });
      }
      trace("sending edit permission request");
      const ask = 9001;
      console.log(JSON.stringify({ jsonrpc: "2.0", id: ask, method: "session/request_permission", params: {
        sessionId,
        toolCall: stopping
          ? { toolCallId: "edit-notes", title: AGY_STOP_TOOL, kind: "edit", status: "pending" }
          : { toolCallId: "edit-notes", title: AGY_PERMISSION_TITLE, kind: "edit", status: "pending", content: diffs },
        options: AGY_PERMISSION_OPTIONS,
      } }));
      let chosen: string | undefined;
      let cancelSeen = false;
      while (chosen === undefined || (stopping && !cancelSeen)) {
        const reply = await input.next();
        if (reply.done) throw new Error("the client closed the session before answering the permission request");
        const message = JSON.parse(reply.value) as { id?: number; method?: string; result?: { outcome?: { outcome?: string; optionId?: string } } };
        if (message.method === "session/cancel") cancelSeen = true;
        if (message.id !== ask) continue;
        const outcome = message.result?.outcome;
        chosen = outcome?.outcome === "selected" && typeof outcome.optionId === "string" ? outcome.optionId : `${outcome?.outcome ?? "no outcome"}`;
      }
      if (stopping) {
        if (chosen !== "cancelled") throw new Error(`Stop must cancel the permission, got ${chosen}`);
        chunk(AGY_STOP_FINAL);
        result = { stopReason: "cancelled" };
      } else {
        update({ sessionUpdate: "tool_call_update", toolCallId: "edit-notes", status: chosen === "allow-once" ? "completed" : "cancelled" });
        chunk(agyChose(chosen));
        result = { stopReason: "end_turn" };
      }
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && message.includes(AGY_CHANGELOG_PROMPT)) {
      const changelog = join(cwd, AGY_CHANGELOG_FILE);
      writeFileSync(changelog, AGY_CHANGELOG_TEXT);
      update({ sessionUpdate: "tool_call", toolCallId: "write-changelog", title: `Write ${AGY_CHANGELOG_FILE}`, kind: "edit", status: "completed",
        content: [{ type: "diff", path: changelog, oldText: null, newText: AGY_CHANGELOG_TEXT }] });
      chunk(AGY_CHANGELOG_ANSWER);
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && message.includes(AGY_CHANGES_PROMPT)) {
      // An edit it reports as an ACP diff, written in the checkout as the agent's tool writes
      // it, then a command that changes another file there and reports no diff.
      const notes = join(cwd, AGY_CHANGES_FILE);
      writeFileSync(notes, AGY_CHANGES_NEW);
      update({ sessionUpdate: "tool_call", toolCallId: "edit-release", title: `Edit ${AGY_CHANGES_FILE}`, kind: "edit", status: "completed",
        locations: [{ path: notes }], content: [{ type: "diff", path: notes, oldText: AGY_CHANGES_OLD, newText: AGY_CHANGES_NEW }] });
      update({ sessionUpdate: "tool_call", toolCallId: "format-docs", title: AGY_COMMAND_FORMAT, kind: "execute", status: "in_progress" });
      appendFileSync(join(cwd, AGY_COMMAND_FILE), "Formatted.\n");
      update({ sessionUpdate: "tool_call_update", toolCallId: "format-docs", status: "completed" });
      chunk(AGY_CHANGES_ANSWER);
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && message.includes(AGY_VERIFY_PROMPT)) {
      // The CLI's own server answers, so the call never passes Chat's: the reference is what
      // the tool returned.
      update({ sessionUpdate: "tool_call", toolCallId: "verify-docs", title: AGY_VERIFY_TITLE, kind: "other", status: "in_progress" });
      trace("waiting for own Verify server");
      const called = await callOwnServer(cwd, "verify", { scope: { kind: "artifact", artifactId: "docs" } });
      update({ sessionUpdate: "tool_call_update", toolCallId: "verify-docs", status: called.isError ? "failed" : "completed",
        content: (called.content ?? []).map((content) => ({ type: "content", content })) });
      trace("own Verify server answered");
      chunk(AGY_VERIFY_ANSWER);
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId && message.includes(`/${AGY_COMMAND.name}`)) {
      chunk(AGY_COMMAND_ANSWER);
      update({ sessionUpdate: "usage_update", ...AGY_USAGE });
      result = { stopReason: "end_turn" };
    } else if (method === "session/prompt" && existsSync(signedIn) && params.sessionId === sessionId
      && model === AGY_MODELS[1].value && message.includes(AGY_PROMPT)) {
      trace("sending Fixture Pro partial reply");
      chunk(AGY_PARTIAL);
      const deadline = Date.now() + 30000;
      while (!existsSync(answer) && Date.now() < deadline) await delay(25);
      if (!existsSync(answer)) throw new Error("the case did not release the ACP response");
      chunk(" over ACP.");
      const linked = Array.isArray(params.prompt) && params.prompt.some((part: { type?: unknown; uri?: unknown }) => part.type === "resource_link" && part.uri === AGY_LINK);
      if (linked) update({ sessionUpdate: "agent_message_chunk", content: { type: "image", mimeType: "image/png", data: AGY_IMAGE } });
      result = { stopReason: "end_turn" };
    } else {
      const error = method === "session/new" ? { code: -32000, message: "Authentication required" } : { code: -32601, message: "Unsupported fixture request" };
      console.log(JSON.stringify({ jsonrpc: "2.0", id, error }));
      continue;
    }
    console.log(JSON.stringify({ jsonrpc: "2.0", id, result }));
  }
} else process.exitCode = 2;
