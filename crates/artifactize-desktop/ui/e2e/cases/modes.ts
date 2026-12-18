// Mode references as a person follows them across Verify, Review and Chat.
import assert from "node:assert/strict";
import { renameSync } from "node:fs";
import { AGY_CHANGELOG_ANSWER, AGY_CHANGELOG_FILE, AGY_CHANGELOG_PROMPT, AGY_CHANGES_ANSWER, AGY_CHANGES_FILE, AGY_CHANGES_PROMPT, AGY_COMMAND_FILE, AGY_MODELS, AGY_PERMISSION_PROMPT, AGY_PERMISSION_TITLE, AGY_SAVED_REPLY, AGY_SAVED_TITLE, AGY_SIDE_ANSWER, AGY_SIDE_PROMPT, AGY_VERIFY_ANSWER, AGY_VERIFY_PROMPT, agyChose, AGY_COMMIT_TITLE, AGY_PULL_REQUEST_TITLE } from "../fixtures/agy-protocol.ts";
import { antigravity } from "../fixtures/antigravity.ts";
import { claudeCode } from "../fixtures/claude.ts";
import { CHAT_ANSWER, CHAT_GATE, CHAT_MODEL, DECLARE_ANSWER, DEFAULT_MODEL, GRAPH_ANSWER, GRAPH_GATE, GRAPH_PROMPT, NEXT_DELTA, CONTINUE_ANSWER, CONTINUE_PROMPT, installChatProvider, PARTIAL_ANSWER, QUIT_PROMPT, STOP_PROMPT, STOP_STREAM_CLOSED, WORK_PROMPT } from "../fixtures/chat.ts";
import { runtimeProfile } from "../fixtures/declarations.ts";
import { addRepository, artifactize, cli, createEmpty, createRelease, declareRelease, environment, git, initRepo, request, requests, savedRuns, signOff, verifyWaiting } from "../fixtures/repo.ts";
import { exists, makeDirectory, nativePath, readText, readTextIfExists, removeTree, writeText, type NativePath } from "../portable.ts";
import { portablePath } from "../platform.ts";
import { scenario, type Scenario } from "../scenario.ts";
import type { App } from "../views/app.ts";
import { ACP_START_TIMEOUT } from "../views/chat.ts";
import { windows } from "../views/viewers.ts";

/** The file the test build writes the system's notifications to, one JSON object a line. */
const NOTICES = "notices.jsonl";

/** The name a person gives the session that started a Run (J-CHAT-SESSIONS). */
const RENAMED = "Release notes check";

/** The new verification of docs opens its actual scope, not just its selected timeline row. */
async function docsRun(app: App, id: string): Promise<void> {
  await app.graph.titled(id);
  await app.graph.until(async () => (await app.graph.nodes()).map((node) => node.id).join() === "a:docs", "Verify draws the new Run's docs-only graph");
  await app.graph.openRunDetail();
  await app.detail.until((shown) => shown.title === `Run ${id}`, "the main Run's Detail names the Run from Chat");
  await app.graph.closeRunDetail();
}

export const scenarios: Scenario[] = [
  scenario<{ id: string; runId: string; otherId: string; otherRun: string }>({
    id: "review-reference",
    title: "Claim from Verify; open the review outside an unclaimed filter; edit the same draft in Detail and Review, keep it on release and restart, then submit and return to its Run and Artifact",
    journeys: ["J-DETAIL-REVIEW", "J-REVIEW-REF", "J-REVIEW-BACK", "J-HUMAN-DRAFT", "J-PANE-ROWS"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      const { id, runId } = request(fixture);
      await addRepository(fixture, "other");
      const other = requests(fixture).find((saved) => saved.evalId === "release/signoff" && saved.id !== id)!;
      assert.notEqual(other.runId, runId);
      return { fixture, args: ["--repo", fixture.repo], data: { id, runId, otherId: other.id, otherRun: other.runId } };
    },
    run: async (app, { fixture, data: { id, runId, otherId } }) => {
      await app.graph.titled(runId);
      await app.graph.open("a:release", "Artifact release");
      const stage = (shown: string) => app.detail.until((detail) => detail.evals.find((row) => row.id === "e:release/signoff")?.stage === shown, `the sign-off's row reads ${shown}`);
      await stage("claimable");
      // Another reviewer's claim shows on the row, named; released, the review is claimable again.
      assert.equal(artifactize(fixture, ["request", "claim", id, "--reviewer", "bob"]).status, 0);
      await stage("taken by bob");
      assert.equal(artifactize(fixture, ["request", "unclaim", id, "--reviewer", "bob"]).status, 0);
      await stage("claimable");
      await app.detail.reviewAction("Claim to review");
      await stage("yours");
      // A claimed review still waits for a person, its claimant: the bar keeps counting it and
      // the waiting filter keeps listing it.
      await app.waitingBadge(2);
      await app.mode("Review");
      const listed = async () => (await app.review.list()).map((row) => row.id);
      await app.until(async () => [...await listed()].sort().join() === [id, otherId].sort().join(), "the waiting filter lists the claimed review beside the other");
      await app.review.filterFor("type:human is:unclaimed");
      await app.until(async () => (await listed()).join() === otherId, "the unclaimed filter lists only the other review");
      await app.review.openListed(otherId);
      await app.review.until((shown) => shown.stage === "Waiting", "the unclaimed review opened");
      await app.mode("Verify");
      await app.graph.titled(runId);
      await app.detail.until((detail) => detail.evals.some((row) => row.id === "e:release/signoff"), "returning to Verify restored the Artifact Detail as left");
      await app.mode("Review");
      assert.equal(await app.review.filter(), "type:human is:unclaimed", "returning to Review kept the filter");
      await app.until(async () => (await listed()).join() === otherId, "returning to Review kept the filtered list");
      await app.review.until((shown) => shown.stage === "Waiting", "returning to Review restored the opened review");
      await app.mode("Verify");
      await app.detail.reviewAction("Open in Review");
      await app.review.until((shown) => shown.stage === "Yours", "Open in Review switched to the claimed review");
      await app.review.titleContains("release/signoff");
      await app.until(async () => (await app.review.backLabel()) === `Verify · ${runId} › release`, "Open in Review shows the contextual way back to Verify");
      assert.equal(await app.review.hasBack(), true, "Open in Review shows the contextual way back to Verify");
      assert.match(await app.review.find("approve"), /^1 of \d+$/, "Find in the review conversation matches the instruction");
      assert.equal(await app.review.find("no such review phrase"), "No match");
      await app.review.closeFind();
      await app.review.back();
      await app.graph.titled(runId);
      await app.detail.until((detail) => detail.tabs.some((tab) => tab.name === "signoff" && tab.selected), "back returned to Verify with the sign-off tab open");
      await app.detailReview.until((shown) => shown.stage === "Yours", "the sign-off Detail shows this reviewer's claim");
      await app.detailReview.addIssue("Check the linked notes");
      await app.detailReview.choose("RED");
      // Both evaluation spaces are already open. Switch modes without reopening the request or
      // releasing the claim, and read what changed in the other space each time.
      await app.mode("Review");
      await app.review.until((shown) => shown.stage === "Yours" && shown.verdict === "RED" && shown.issues.join() === "Check the linked notes", "Review shows the draft written in Verify's Detail");
      await app.review.editIssue(0, "Check the linked notes again");
      await app.review.choose("GREEN");
      await app.mode("Verify");
      await app.detailReview.until((shown) => shown.stage === "Yours" && shown.verdict === "GREEN" && shown.issues.join() === "Check the linked notes again", "Verify's still-open Detail shows the changes made in Review");
      assert.equal(request(fixture).status, "DEFERRED", "neither edit submitted the review");
      await app.detail.reviewAction("Open in Review");
      await app.review.titleContains("release/signoff");
      await app.review.until((shown) => shown.stage === "Yours", "the direct reference shows the claimed review");
      assert.equal(await app.review.hasOutsideHint(), false);
      assert.equal(await app.review.filter(), "type:human is:unclaimed");
      assert.deepEqual(await listed(), [otherId], "opening the exact review did not pin it into the filtered list");
      assert.match(await app.review.debugState(), new RegExp(`^Request ${id} `));
      await app.review.choose("RED");
      await app.review.release();
      await app.waitingBadge(2);
    },
    restarted: async (app, { fixture, data: { id, runId, otherRun } }) => {
      await app.mode("Verify");
      await app.pane.selectBranch("other  master");
      await app.graph.titled(otherRun);
      await app.mode("Review");
      await app.review.openListed(id, true);
      await app.review.claim();
      await app.review.until((shown) => shown.verdict === "RED", "Review automatically opens the saved RED verdict after restart");
      assert.deepEqual((await app.review.read())!.issues, ["Check the linked notes again"], "the issues kept across the restart");
      // Without any new verdict selection, the pet also opens the draft's last verdict.
      const w = windows();
      await w.mode("Verify");
      await w.pet();
      await w.petUntil((shown) => shown.verdict === "RED", "the pet opens the persisted RED verdict after restart");
      await w.mode("Review");
      const completed = await app.review.submit();
      assert.match(completed.completed, /verdict\s*RED/);
      assert.match(completed.completed, /Check the linked notes again/);
      const saved = requests(fixture).find((row) => row.id === id);
      assert.equal(saved?.status, "RED");
      await app.waitingBadge(1);
      await app.review.openInVerify();
      await app.graph.titled(runId);
      await app.detail.until((detail) => detail.tabs.some((tab) => tab.name === "signoff" && tab.selected), "the originating Artifact Detail is open on its sign-off");
    },
  }),
  scenario({
    id: "chat-verify-stop",
    title: "New Chat uses a listed fixture model, reads and verifies, opens the Run and returns by the origin chip, then stops an in-flight turn; after a restart the session is renamed, another pinned, it is archived and still reached from its Run, unarchived, then removed and its Run names it no more",
    journeys: ["J-BAR", "J-MODES", "J-CHAT", "J-CHAT-NEW", "J-CHAT-MODEL", "J-CHAT-SEND", "J-CHAT-RUN", "J-CHAT-STOP", "J-RUN-ORIGIN", "J-CHAT-READ", "J-CHAT-GRAPH", "J-PANE-ROWS", "J-CHAT-SESSIONS", "J-CHAT-ARCHIVE"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      await installChatProvider(owned, fixture);
      const gate = nativePath(fixture.root, "chat-run-gate");
      const definition = nativePath(fixture.repo, ".artifactize", "docs.artf");
      writeText(definition, readText(definition).replace(/^(\s*eval lint : )runtime\(.*\)( = \{)$/m,
        (_, head: string, tail: string) => `${head}${runtimeProfile("slow", 120000, portablePath(gate))}${tail}`));
      return { fixture, args: ["--repo", fixture.repo], data: { firstRun: request(fixture).runId, gate } };
    },
    run: async (app, { fixture, data: { firstRun, gate } }) => {
      await app.graph.titled(firstRun);
      const bar = await app.bottomBar();
      await app.mode("Review");
      assert.equal(await app.bottomBar(), bar, "Review keeps the shared bar in place");
      await app.mode("Chat");
      assert.equal(await app.bottomBar(), bar, "Chat keeps the shared bar in place");
      // The branch has no session yet: it starts on the first model listed, not the one chosen
      // next, which the fixture provider lists second.
      const starting = await app.chat.create(DEFAULT_MODEL);
      assert.match(starting, /^\S.* · \S+$/, "the dialog names the starting provider and model");
      assert.notEqual(starting, `fixture · ${CHAT_MODEL}`, "the session does not start on the model chosen next");
      // Only the fixture provider answers, and it refuses a turn on any other model than this.
      await app.chat.model(CHAT_MODEL, DEFAULT_MODEL);
      await app.chat.send(WORK_PROMPT);
      await app.chat.says("release/notes.md");
      const run = await app.chat.runCard();
      assert.notEqual(run, firstRun);
      await app.chat.runStatus(run, "Running");
      writeText(gate, "finish the live eval");
      await app.chat.says(CHAT_ANSWER);
      await app.chat.runStatus(run, "GREEN");
      await app.until(async () => { const where = await app.chat.reading(run); return where.atEnd && !where.reference; }, "the completed turn follows its long answer beyond the Run reference");
      await app.mode("Verify");
      await app.graph.titled(firstRun);
      await app.graph.node("a:release", () => true, "Verify is still drawing the earlier full Run");
      await app.mode("Chat");
      await app.chat.openRun(run);
      await docsRun(app, run);
      await app.pane.branch("repo  master", (branch) => branch.expanded && branch.entries.some((entry) => entry.id === run && entry.shown), "Open in Verify expanded the branch and selected this Run in its timeline");
      await app.mode("Chat");
      // A new session on the branch starts with the model its last session used.
      assert.equal(await app.chat.create(CHAT_MODEL), `fixture · ${CHAT_MODEL}`);
      assert.equal(await app.chat.selected(), CHAT_MODEL);
      await app.chat.emptySession();
      await app.mode("Verify");
      await app.graph.titled(run);
      await app.graph.openOrigin(WORK_PROMPT);
      await app.until(async () => { const where = await app.chat.reading(run); return where.reference && !where.atEnd; }, "the origin opens at the Run reference, not the conversation's end");
      await app.chat.scrollToEnd(run);
      await app.chat.send(STOP_PROMPT);
      await app.chat.says(PARTIAL_ANSWER);
      await app.chat.working();
      await app.chat.scrollUp(run);
      const reading = await app.chat.reading(run);
      writeText(nativePath(fixture.root, CHAT_GATE), "continue streaming");
      await app.chat.says(NEXT_DELTA);
      const streamed = await app.chat.reading(run);
      assert.equal(streamed.top, reading.top, "a new streamed line does not move what is being read");
      assert.equal(streamed.atEnd, false);
      // Switching to Verify and back restores Verify's selected Run without re-selecting it,
      // and restores Chat's exact session and scrolled reading position (J-MODES, J-CHAT-READ).
      await app.mode("Verify");
      await app.graph.titled(run);
      await app.mode("Chat");
      await app.until(async () => { const where = await app.chat.reading(run); return where.top === reading.top && !where.atEnd; }, "returning to Chat restored the scrolled reading position");
      await app.chat.scrollToEnd(run);
      const closed = nativePath(fixture.root, STOP_STREAM_CLOSED);
      assert.equal(exists(closed), false, "the provider is still streaming before Stop");
      await app.chat.stop(PARTIAL_ANSWER);
      await app.eventually(() => exists(closed), "Stop closed the provider's unfinished response stream");
      await app.chat.send(CONTINUE_PROMPT);
      await app.chat.says(CONTINUE_ANSWER);
      await app.chat.show("Graph");
      await app.mode("Verify");
      await app.graph.titled(run);
      await app.mode("Chat");
      await app.chat.viewShown("Graph");
    },
    restarted: async (app) => {
      await app.mode("Chat");
      await app.chat.sessionsUntil([WORK_PROMPT, "New chat"]);
      await app.chat.filter(WORK_PROMPT);
      await app.chat.sessionsUntil([WORK_PROMPT]);
      await app.chat.openSaved(WORK_PROMPT, true);
      await app.chat.viewShown("Graph");
      await app.chat.show("Conversation");
      await app.chat.says(CONTINUE_ANSWER);
      const run = await app.chat.runCard();
      await app.chat.closeFilter();
      // A name a person gives wins over the session's own title; a pinned session leads its project.
      await app.chat.rename(WORK_PROMPT, RENAMED);
      await app.chat.pin("New chat");
      await app.until(async () => (await app.chat.order()).join() === ["New chat", RENAMED].join(), "the pinned session is listed first");
      // Archived: out of the list, shown read-only, and still the Run's origin under its new name.
      await app.chat.archive();
      await app.chat.sessionsUntil(["New chat"]);
      await app.chat.openRun(run);
      await app.graph.titled(run);
      await app.graph.openOrigin(RENAMED);
      await app.until(async () => (await app.chat.reading(run)).reference && await app.chat.archivedShown(), "the origin opens the archived session at the Run reference, read-only");
      await app.chat.filter("is:archived");
      await app.chat.sessionsUntil([RENAMED]);
      await app.chat.unarchive();
      await app.chat.closeFilter();
      await app.chat.sessionsUntil(["New chat", RENAMED]);
      // Removed: gone from Artifactize, the agent's own record named in one sentence, and the
      // Run no longer leads to it.
      assert.match(await app.chat.remove(RENAMED), /the agent keeps its own record, which ACP cannot delete/);
      await app.chat.sessionsUntil(["New chat"]);
      await app.mode("Verify");
      await app.graph.titled(run);
      await app.graph.noOrigin();
    },
  }),
  scenario({
    id: "chat-agent-question",
    title: "Answer and dismiss a bundled agent's question, then Stop with one open",
    journeys: ["J-CHAT-QUESTION", "J-CHAT-STOP"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      const env = claudeCode(fixture, environment(fixture));
      writeText(nativePath(fixture.root, "claude-signed-in"), "signed in");
      return { fixture, args: ["--repo", fixture.repo], data: null,
        env: { ...env, DESKTOP_TEST_CLAUDE_QUESTIONS: "1" } };
    },
    run: async (app) => {
      const question = "Which checkout should I use?";
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model("Fixture Sonnet");
      await app.chat.send("Ask which checkout to use", false);
      await app.chat.trustWorkspace();
      await app.chat.question(question, "Waiting for your answer");
      await app.chat.answerQuestion("This checkout");
      await app.chat.question(question, "Answered");
      await app.chat.choosePermission("Ask a question", "Send answers");
      await app.chat.says("I received the checkout choice.");
      await app.chat.finished();

      await app.chat.send("Ask again; I will dismiss the question");
      await app.chat.question(question, "Waiting for your answer");
      await app.chat.cancelQuestion();
      await app.chat.question(question, "Cancelled");
      await app.chat.says("The question was dismissed.");
      await app.chat.finished();

      await app.chat.send("Ask once more; I will stop the turn");
      await app.chat.question(question, "Waiting for your answer");
      await app.chat.stop(question);
      await app.chat.question(question, "Cancelled");
    },
  }),
  scenario({
    id: "chat-signals",
    title: "A turn that ends while Review is shown is counted on the bar's Chat and shows ended the moment Chat is shown again; a question waiting in a session not looked at is counted until it is opened; the notification choice starts off, once on a turn that ends while the window is behind shows one notification naming the session and its branch, and the choice is kept in the next launch",
    journeys: ["J-CHAT-ATTENTION", "J-MODES", "J-BAR", "J-SET-NOTIFY"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      await installChatProvider(owned, fixture);
      const env = claudeCode(fixture, environment(fixture));
      writeText(nativePath(fixture.root, "claude-signed-in"), "signed in");
      // The test build writes the system's notifications to this file (J-SET-NOTIFY).
      return { fixture, args: ["--repo", fixture.repo], data: null, env: { ...env, DESKTOP_TEST_CLAUDE_QUESTIONS: "1", ARTIFACTIZE_E2E_NOTICES: nativePath(fixture.root, NOTICES) } };
    },
    run: async (app, { fixture }) => {
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(CHAT_MODEL);
      // The provider answers once the gate opens: the turn runs while the person is in Review.
      await app.chat.send(GRAPH_PROMPT);
      await app.chat.working();
      await app.chatBadge(0);
      await app.mode("Review");
      writeText(nativePath(fixture.root, GRAPH_GATE), "answer");
      await app.chatBadge(1);
      // Chat kept up behind Review: its first look already holds the ended turn, nothing stale.
      await app.mode("Chat");
      const first = await app.chat.now();
      assert.equal(first.running, false, "Chat shows Send, not Stop, as soon as it is shown again");
      assert.ok(first.text.includes(GRAPH_ANSWER), "Chat shows the answer that arrived while Review was shown");
      await app.chatBadge(0);
      // A question waits in a second session: counted only while that session is not looked at.
      const question = "Which checkout should I use?";
      await app.chat.create();
      await app.chat.model("Fixture Sonnet");
      await app.chat.send("Ask which checkout to use", false);
      await app.chat.trustWorkspace();
      await app.chat.question(question, "Waiting for your answer");
      await app.chatBadge(0);
      await app.mode("Verify");
      await app.chatBadge(1);
      await app.mode("Chat");
      await app.chatBadge(0);
      await app.chat.answerQuestion("This checkout");
      // Sending the answers is a tool call the agent asks consent for, as in chat-agent-question.
      await app.chat.choosePermission("Ask a question", "Send answers");
      await app.chat.says("I received the checkout choice.");
      await app.chat.finished();
      await app.chatBadge(0);
      // Notifications start off; turned on, the choice holds after Settings closes.
      await app.settings.open();
      await app.settings.tab("Notifications");
      assert.equal(await app.settings.notifies(), false, "notifications start off");
      assert.equal(await app.settings.toggleNotify(), true);
      await app.settings.close("Close");
      await app.settings.open();
      await app.settings.tab("Notifications");
      assert.equal(await app.settings.notifies(), true, "the choice holds while the app runs");
      await app.settings.close("Close");
      // With the choice on, a turn that ends while the window is behind shows one notification:
      // what happened in which session, and its project and branch. Nothing was shown before.
      const notices = nativePath(fixture.root, NOTICES);
      assert.equal(exists(notices), false, "no notification while the choice was off");
      removeTree(nativePath(fixture.root, GRAPH_GATE));
      await app.chat.create();
      await app.chat.model(CHAT_MODEL);
      await app.chat.send(GRAPH_PROMPT);
      await app.chat.working();
      await app.background();
      writeText(nativePath(fixture.root, GRAPH_GATE), "answer");
      await app.eventually(() => exists(notices), "the turn that ended behind the window showed a notification");
      await app.front();
      await app.chat.finished();
      const shown = readText(notices).trim().split("\n").map((line) => JSON.parse(line) as unknown);
      assert.deepEqual(shown, [{ title: `Agent finished · ${await app.chat.shownTitle()}`, body: "repo · master" }], "one notification names the session, its project and branch");
    },
    restarted: async (app) => {
      await app.settings.open();
      await app.settings.tab("Notifications");
      assert.equal(await app.settings.notifies(), true, "the choice is kept in the next launch");
      await app.settings.close("Close");
    },
  }),
  scenario({
    id: "chat-agent-run",
    title: "An ACP agent's conversation loaded from its CLI shows the Run its history links to, and a verify on the agent's own Artifactize server shows its Run reference; Open in Verify opens each Run",
    journeys: ["J-CHAT-RUN", "J-CHAT-AGENT-SESSIONS"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      const native = antigravity(fixture, environment(fixture));
      renameSync(native.data.staged, native.data.installed);
      writeText(native.data.version, "1.5.22");
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      const saved = request(fixture).runId;
      // The CLI's own MCP server, as a person configures one: not the server Chat hands it.
      const own = JSON.stringify([cli(), "--state-dir", fixture.state, "mcp"]);
      return { fixture, args: ["--repo", fixture.repo], data: { saved },
        env: { ...native.env, DESKTOP_TEST_AGY_SAVED: "1", DESKTOP_TEST_AGY_SAVED_RUN: saved, DESKTOP_TEST_AGY_MCP: own } };
    },
    run: async (app, { data: { saved } }) => {
      await app.mode("Chat");
      await app.chat.discoverAgent("Antigravity");
      await app.chat.trustWorkspace();
      await app.chat.openAgentSession(AGY_SAVED_TITLE, "Antigravity");
      await app.chat.says(AGY_SAVED_REPLY);
      assert.deepEqual(await app.chat.runCards(1), [saved], "the loaded history refers to the terminal's Run");
      await app.chat.openRun(saved);
      await app.graph.titled(saved);
      await app.graph.node("a:release", () => true, "the terminal's full Run is drawn");
      await app.graph.openRunDetail();
      await app.detail.until((shown) => shown.title === `Run ${saved}`, "the terminal's Run is open in the main area");
      await app.graph.closeRunDetail();
      await app.mode("Chat");
      await app.chat.send(AGY_VERIFY_PROMPT);
      await app.chat.says(AGY_VERIFY_ANSWER);
      const [first, started] = await app.chat.runCards(2);
      assert.equal(first, saved);
      assert.notEqual(started, saved, "the agent's verify refers to the Run it started");
      await app.chat.openRun(started);
      await docsRun(app, started);
      await app.pane.branch("repo  master", (branch) => branch.expanded && branch.entries.some((entry) => entry.id === started && entry.shown), "Open in Verify expanded the branch and selected the agent's Run");
    },
  }),
  scenario({
    id: "chat-side",
    title: "While a turn waits on a permission, a Run reference's Ask about this Run opens a side chat beside the conversation with the Run attached; its message carries the conversation's summary, its answer stays in the side chat, and Quote in chat puts it into the composer unsent",
    journeys: ["J-CHAT-SIDE"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      const native = antigravity(fixture, environment(fixture));
      renameSync(native.data.staged, native.data.installed);
      writeText(native.data.version, "1.5.22");
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      const saved = request(fixture).runId;
      return { fixture, args: ["--repo", fixture.repo], data: { saved },
        env: { ...native.env, DESKTOP_TEST_AGY_SAVED: "1", DESKTOP_TEST_AGY_SAVED_RUN: saved } };
    },
    run: async (app, { data: { saved } }) => {
      await app.mode("Chat");
      await app.chat.discoverAgent("Antigravity");
      await app.chat.trustWorkspace();
      await app.chat.openAgentSession(AGY_SAVED_TITLE, "Antigravity");
      await app.chat.says(AGY_SAVED_REPLY);
      assert.deepEqual(await app.chat.runCards(1), [saved]);
      // The conversation's turn waits on a permission while the side chat is opened and answers.
      await app.chat.send(AGY_PERMISSION_PROMPT);
      await app.chat.permissionUntil(AGY_PERMISSION_TITLE, (card) => card.options.length > 0, "the turn waits on its permission");
      await app.chat.askAboutRun(saved);
      await app.chat.sideSend(AGY_SIDE_PROMPT);
      const answered = await app.chat.sideUntil((shown) => shown.log.includes(AGY_SIDE_ANSWER), "the side chat answers from the summary and the Run");
      assert.match(answered.log, /Summary of this chat/, "its message names the summary it carried");
      assert.ok(!(await app.chat.conversation()).includes(AGY_SIDE_ANSWER), "the answer stays out of the conversation");
      await app.chat.quoteSide();
      assert.equal((await app.chat.composeState()).draft, `From the side chat:\n> ${AGY_SIDE_ANSWER}`);
      await app.chat.closeSide();
      // The conversation's turn goes on as it was; the quote waits unsent.
      await app.chat.choosePermission(AGY_PERMISSION_TITLE, "Allow once");
      await app.chat.says(agyChose("allow-once"));
      await app.chat.finished();
      assert.equal((await app.chat.composeState()).draft, `From the side chat:\n> ${AGY_SIDE_ANSWER}`, "nothing was sent for the person");
    },
  }),
  scenario({
    id: "chat-changes",
    title: "A turn whose agent reported editing a file and ran a command ends with one line saying what it changed; the line opens Changes on that turn, with what verify would run again on the checkout, the command's change included; a later turn's Changes shows its own file or the whole session's, and a comment on a line goes into the composer unsent",
    journeys: ["J-CHAT-CHANGES"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      const native = antigravity(fixture, environment(fixture));
      renameSync(native.data.staged, native.data.installed);
      writeText(native.data.version, "1.5.22");
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      return { fixture, args: ["--repo", fixture.repo], env: native.env, data: null };
    },
    run: async (app) => {
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(AGY_MODELS[0].name);
      await app.chat.send(AGY_CHANGES_PROMPT, false);
      await app.chat.trustWorkspace();
      // Echoing a send does not mean ACP has opened a session. Each turn can start a new
      // child; its own edit is the first visible event from that agent, before the answer.
      await app.until(async () => (await app.chat.conversation()).includes(`Edit ${AGY_CHANGES_FILE}`), "the agent reports the release edit", ACP_START_TIMEOUT);
      await app.chat.says(AGY_CHANGES_ANSWER);
      await app.chat.finished();
      // The reported edit is one line replaced; the command's change is not an edit it reported.
      assert.deepEqual(await app.chat.changedLines(1), ["Changed 1 file +1 −1"]);
      await app.chat.openChanges(0);
      const turn = await app.chat.changesUntil((shown) => shown.files.length > 0 && shown.wouldRun !== null, "Changes shows the turn's file and what would run");
      assert.equal(turn.scope, "This turn");
      assert.equal(turn.total, "1 file +1 −1");
      assert.deepEqual(turn.files, [`${AGY_CHANGES_FILE} +1 −1`], "the edit by its path from the checkout's root");
      assert.match(turn.note, /^Only the edits the agent reported are shown here/);
      // What would run is the checkout's: the reported edit's sign-off and the command's docs.
      assert.ok(turn.wouldRun?.includes("release/signoff"), `the edited notes' sign-off would run again: ${turn.wouldRun?.join(", ")}`);
      assert.ok(turn.wouldRun?.includes("docs/lint"), `the docs the command changed (${AGY_COMMAND_FILE}) would run again: ${turn.wouldRun?.join(", ")}`);
      await app.chat.closeChanges();
      // A later turn's line shows its own file; the session shows both.
      await app.chat.send(AGY_CHANGELOG_PROMPT);
      await app.until(async () => (await app.chat.conversation()).includes(`Write ${AGY_CHANGELOG_FILE}`), "the agent reports the new changelog", ACP_START_TIMEOUT);
      await app.chat.says(AGY_CHANGELOG_ANSWER);
      await app.chat.finished();
      assert.deepEqual(await app.chat.changedLines(2), ["Changed 1 file +1 −1", "Changed 1 file +2 −0"]);
      await app.chat.openChanges(1);
      const later = await app.chat.changesUntil((shown) => shown.files.length > 0, "Changes shows the later turn's file");
      assert.deepEqual(later.files, [`${AGY_CHANGELOG_FILE} +2 −0`]);
      await app.chat.changesScope("This session");
      const whole = await app.chat.changesUntil((shown) => shown.scope === "This session" && shown.files.length === 2, "Changes shows the session's files");
      assert.equal(whole.total, "2 files +3 −1");
      assert.deepEqual(whole.files, [`${AGY_CHANGES_FILE} +1 −1`, `${AGY_CHANGELOG_FILE} +2 −0`]);
      // A comment on a line becomes the next message, waiting in the composer.
      const comment = "Say which Friday.";
      await app.chat.commentOnLine(AGY_CHANGES_FILE, "- Ready to ship on Friday.", comment);
      assert.equal((await app.chat.composeState()).draft, `In ${AGY_CHANGES_FILE}, about this added line:\n> - Ready to ship on Friday.\n${comment}`);
      assert.deepEqual(await app.chat.changedLines(2), ["Changed 1 file +1 −1", "Changed 1 file +2 −0"], "the comment was not sent");
      await app.chat.closeChanges();
    },
  }),
  scenario<{ prompts: NativePath }>({
    id: "chat-commit",
    title: "Commit with evidence asks the session's agent to commit, citing the branch's latest Run: while the Run waits for a person the dialog warns and goes ahead anyway, the message carries the Run, and the agent's Git command asks on its own permission card; once a person signed off and the checkout has a remote, it offers to open a pull request that names who signed off",
    journeys: ["J-CHAT-COMMIT"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      const native = antigravity(fixture, environment(fixture));
      renameSync(native.data.staged, native.data.installed);
      writeText(native.data.version, "1.5.22");
      writeText(native.env.DESKTOP_TEST_AGY_SIGNED_IN, "signed in");
      return { fixture, args: ["--repo", fixture.repo], env: native.env, data: { prompts: native.data.prompts } };
    },
    run: async (app, { fixture, data: { prompts } }) => {
      const { id: signoff, runId: run } = request(fixture);
      /** What the agent was last asked: its text and the Run it carries. */
      const asked = () => {
        const prompt = JSON.parse((readTextIfExists(prompts) ?? "").trim().split("\n").at(-1) ?? "[]") as { type: string; text?: string; resource?: { uri: string; text?: string } }[];
        return { text: prompt.find((part) => part.type === "text")?.text ?? "", run: prompt.find((part) => part.type === "resource")?.resource };
      };
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(AGY_MODELS[0].name);
      // The branch's latest Run still waits for its sign-off: the dialog says what it cites and
      // warns; without a remote it offers no pull request.
      const waiting = await app.chat.openCommit();
      assert.deepEqual(waiting.facts.map(([term]) => term), ["Run", "Reused", "Waiting"]);
      assert.equal(waiting.facts[0][1], `${run} Waiting`);
      assert.match(waiting.facts[1][1], /^0 of \d+ evals$/);
      assert.equal(waiting.facts[2][1], "release/signoff");
      assert.equal(waiting.warning, "The branch's latest Run has not ended yet.");
      assert.deepEqual(waiting.buttons, ["Cancel", "Commit anyway"]);
      await app.chat.commitWith("Commit anyway");
      await app.chat.trustWorkspace();
      // The agent's own Git command waits on its permission card; the app ran none.
      await app.chat.permissionUntil(AGY_COMMIT_TITLE, (card) => card.status === "Waiting", "the agent's git commit waits on its permission card", ACP_START_TIMEOUT);
      const commit = asked();
      assert.ok(commit.text.includes(`citing the attached Artifactize Run ${run} as its evidence`), commit.text);
      assert.ok(commit.text.includes(`Artifactize-Run: ${run} (WAITING_HUMAN)\nArtifactize-Reused: 0 of `), commit.text);
      assert.ok(commit.text.includes("Artifactize-Waiting: release/signoff"), commit.text);
      assert.ok(commit.text.includes("Do not push."), commit.text);
      assert.equal(commit.run?.uri, `artifactize:run/${run}`, "the Run goes as the resource a @ mention attaches");
      assert.ok((commit.run?.text ?? "").startsWith(`Artifactize Run ${run}: WAITING_HUMAN.`), commit.run?.text);
      await app.chat.choosePermission(AGY_COMMIT_TITLE, "Allow once");
      await app.chat.says(agyChose("allow-once"));
      await app.chat.finished();
      // A person signs off, and the checkout gets a remote: GREEN, by whom, and a pull request.
      signOff(fixture, signoff, "bob");
      await app.until(async () => savedRuns(fixture).find((saved) => saved.id === run)?.status === "GREEN", "the Run ended GREEN once bob signed off", 60_000);
      git(fixture, fixture.repo, "remote", "add", "origin", portablePath(nativePath(fixture.root, "origin.git")));
      const green = await app.chat.openCommit();
      assert.deepEqual(green.facts.map(([term]) => term), ["Run", "Reused", "Signed off"]);
      assert.equal(green.facts[0][1], `${run} GREEN`);
      assert.equal(green.facts[2][1], "release/signoff by bob GREEN");
      assert.equal(green.warning, null);
      assert.deepEqual(green.buttons, ["Cancel", "Open pull request", "Commit"]);
      await app.chat.commitWith("Open pull request");
      await app.chat.permissionUntil(AGY_PULL_REQUEST_TITLE, (card) => card.status === "Waiting", "the agent's gh pr create waits on its permission card");
      const pullRequest = asked();
      assert.ok(pullRequest.text.includes("push the branch to its remote"), pullRequest.text);
      assert.ok(pullRequest.text.includes(`Artifactize-Run: ${run} (GREEN)`), pullRequest.text);
      assert.ok(pullRequest.text.includes("Artifactize-Signed-off: release/signoff by bob (GREEN)"), pullRequest.text);
      assert.ok((pullRequest.run?.text ?? "").includes("Signed off by people:\n- release/signoff by bob (GREEN)"), pullRequest.run?.text);
      await app.chat.choosePermission(AGY_PULL_REQUEST_TITLE, "Reject");
      await app.chat.says(agyChose("reject-once"));
    },
  }),
  scenario({
    id: "chat-quit-while-working",
    title: "the palette's Quit while a Chat turn runs and no claim is held asks first, naming the turn: Stay keeps the turn running, Quit stops it and the app exits",
    journeys: ["J-QUIT"],
    prepare: async (owned) => {
      const fixture = await createRelease(owned);
      await installChatProvider(owned, fixture);
      return { fixture, args: ["--repo", fixture.repo], data: null };
    },
    run: async (app) => {
      await app.mode("Chat");
      await app.chat.create();
      await app.chat.model(CHAT_MODEL);
      await app.chat.send(QUIT_PROMPT);
      await app.chat.working();
      await app.command("Quit");
      const asked = await app.dialogTitled("Quit while the agent works?");
      assert.ok(asked.text.includes(`A Chat turn is running in ${QUIT_PROMPT}; quitting stops it.`), asked.text);
      assert.ok(!asked.text.includes("review claim"), "no claim is named");
      await app.dialogButton("Stay");
      await app.dialogClosed();
      await app.command("Quit");
      await app.dialogTitled("Quit while the agent works?");
      await app.exitsBy(() => app.dialogButton("Quit"));
    },
    restarted: async (app) => {
      await app.mode("Chat");
      await app.chat.openSaved(QUIT_PROMPT);
      await app.chat.finished();
      const ends = await app.chat.turnEnds();
      assert.ok(ends.some((end) => /^(Stopped|Interrupted)/.test(end)), `quitting stopped the running turn instead of resuming it: ${JSON.stringify(ends)}`);
    },
  }),
  scenario<{ notes: string }>({
    id: "chat-first-run",
    title: "a new machine's Chat shows Get started; Open folder… makes a Git checkout with no Run a project and New chat opens on it, whose empty session offers to draft declarations and to verify, and the draft starter sends its prompt; a plain folder opened from the Pane is still a project after a restart, and a first Run started elsewhere takes the checklist away",
    journeys: ["J-CHAT-FIRST-RUN", "J-PROJECT-OPEN", "J-CHAT-STARTERS"],
    prepare: async (owned) => {
      // No Run, no launch folder: Chat knows no project. The fixture's API keys count as an
      // agent set up (J-ONBOARD), and its chat provider answers.
      const fixture = createEmpty(owned);
      initRepo(fixture);
      writeText(nativePath(fixture.repo, "README.md"), "# A project without declarations\n");
      git(fixture, fixture.repo, "add", ".");
      git(fixture, fixture.repo, "commit", "-qm", "Start");
      const notes = makeDirectory(nativePath(fixture.root, "notes"));
      await installChatProvider(owned, fixture);
      return { fixture, data: { notes: portablePath(notes) } };
    },
    run: async (app, { fixture, data: { notes } }) => {
      await app.mode("Chat");
      const steps = await app.chat.firstRunUntil(["Connect an agent"], "Get started: an agent set up, no project, no Run");
      assert.deepEqual(steps.map((step) => [step.name, step.action, step.usable]), [
        ["1. Connect an agent", null, false],
        ["2. Open a project", "Open folder…", true],
        ["3. Verify for the first time", "New chat", false],
      ]);
      // Open folder… from the checklist: the checkout is a project, and New chat opens on it.
      await app.chat.openFolder(portablePath(fixture.repo), "checklist", "repo / master");
      await app.chat.createFromDialog();
      assert.ok((await app.chat.projects()).some((project) => project.name === "repo"), "the Pane lists the opened checkout");
      // Its empty session offers, for a checkout without declarations or Runs, to draft them and to verify.
      await app.until(async () => (await app.chat.starters()).map((card) => card.name).join() === "Draft Artifact declarations,Verify this branch", "the empty session offers to draft declarations and to verify");
      await app.chat.model(CHAT_MODEL, DEFAULT_MODEL);
      await app.chat.start("Draft Artifact declarations", DECLARE_ANSWER);
      // Open folder… after the Pane's projects: a folder outside Git is a project of its own.
      await app.chat.openFolder(notes, "pane", "notes");
      await app.chat.cancelNewChat();
      await app.until(async () => (await app.chat.projects()).some((project) => project.name === "notes"), "the Pane lists the opened folder");
    },
    restarted: async (app, { fixture }) => {
      await app.mode("Chat");
      // Both projects are kept; the folder has no session and no Run.
      await app.until(async () => (await app.chat.projects()).map((project) => project.name).sort().join() === "notes,repo", "the Pane lists both opened projects again");
      await app.chat.firstRunUntil(["Connect an agent", "Open a project"], "Get started: a project known, the first verify still to do");
      // A first Run started from the CLI ticks the last step, and the checklist is gone.
      declareRelease(fixture);
      await verifyWaiting(fixture);
      assert.equal(await app.chat.startLine(), "Choose a session in the Pane, or start one with New chat.");
    },
  }),
];
