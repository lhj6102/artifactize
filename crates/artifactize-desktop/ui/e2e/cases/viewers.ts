// Artifact Viewers, Point and the pet overlay: a review's viewer tool opens its Artifact in a
// window of its own; Point appends a place there to the review's Points; the pet overlay keeps
// the review at hand while its evaluation space is not in front, and submits it.
import assert from "node:assert/strict";
import { request } from "../fixtures/repo.ts";
import { createNotes, createViewed, NOTES } from "../fixtures/viewers.ts";
import { scenario, type Scenario } from "../scenario.ts";
import { windows } from "../views/viewers.ts";

export const scenarios: Scenario[] = [
  scenario({
    id: "viewer-point-pet",
    title: "a review's viewer tool opens the File Explorer in a window of its own; Point appends the line clicked to the review's Points; away from Review the pet overlay holds the same Points and submits the review",
    journeys: ["J-VIEWER", "J-VIEWER-FILES", "J-POINT", "J-PET", "J-HUMAN-POINTS"],
    // Its windows take the display's focus from one another.
    alone: true,
    prepare: async (own) => {
      const fixture = await createNotes(own);
      return { fixture, args: ["review"], data: {} };
    },
    run: async (app, { fixture }) => {
      const w = windows();
      await w.claimReview(`${NOTES}/signoff`);
      // Away from Review, before opening a viewer, the Pet explains why Point is unavailable.
      await w.mode("Verify");
      await w.pet();
      const unopened = await w.petUntil((shown) => shown.choices.length > 0 && !shown.point && shown.why === `Open ${NOTES} in a viewer to point.`,
        "the pet shows the full reason Point is unavailable");
      assert.deepEqual([unopened.choices, unopened.radios, unopened.verdict, unopened.waits], [["GREEN", "RED"], 2, "", "Choose GREEN or RED"]);
      await w.petChoose("RED");
      await w.petAddIssue("Checking the notes.");
      assert.deepEqual(await w.petLayout(), { overflow: [], submitAtRight: true });
      await w.petOpenReview(`${NOTES}/signoff`);
      await app.review.until((shown) => shown.stage === "Yours" && shown.verdict === "RED" && shown.issues.join() === "Checking the notes.", "Review shows the pet's claimed draft");
      await app.until(async () => !(await w.petShown()), "the pet hid while its claimed review was in front");
      const beforePoint = "Checking the notes before pointing.";
      await app.review.enter(beforePoint);
      const label = await w.runTool("files.view");
      assert.equal(await w.viewer(label), `${NOTES} — File Explorer`, "titled {Artifact} — {viewer}");
      const strip = await w.stripUntil((shown) => shown.point, "Point offered for the claimed review");
      assert.deepEqual(strip.items.slice(0, 2), [NOTES, "File Explorer"]);
      // Folders first; a folder unfolds by a click; a file shows with its lines.
      const files = await w.entriesUntil("Files", (entries) => entries.includes("release.md"), "the notes' files listed");
      assert.equal(files[0], "drafts", "folders first");
      await w.choose("Files", "drafts");
      await w.entriesUntil("Files", (entries) => entries.includes("old.txt"), "drafts unfolded");
      await w.choose("Files", "release.md");
      const shown = await w.documentUntil((doc) => doc.lines.length >= 3, "release.md shown");
      assert.deepEqual(shown.lines.slice(0, 3), ["# Release", "Totals are rounded.", "Ship it."]);
      await w.point();
      await w.clickLine(2);
      const points = await w.pointsUntil((rows) => rows.length === 1 && /^release\.md L2:C\d+$/.test(rows[0]), "the line is in Points");
      assert.equal(await app.review.value(), beforePoint, "Point adds to Points without writing into the issue field");
      assert.deepEqual((await app.review.read())!.issues, ["Checking the notes."], "Point writes no issue");
      // Away from Review, the pet's Point arms the open viewer of the review's Artifact.
      await w.mode("Verify");
      await w.pet();
      await w.petUntil((shown) => shown.point, "the pet can Point in the open viewer");
      await w.petPoint();
      await w.viewer(label);
      await w.stripUntil((shown) => shown.pointing, "the pet armed the open viewer");
      await w.clickLine(3);
      await w.mode("Review");
      const both = await w.pointsUntil((rows) => rows.length === 2 && /^release\.md L3:C\d+$/.test(rows[1]), "the place clicked after the pet's Point was added to the draft");
      await w.removePoint(both[1]);
      await w.pointsUntil((rows) => rows.length === 1 && rows[0] === points[0], "Remove takes only the second point out of the draft");
      // Away from Review the pet shows the same draft's remaining Point.
      await w.mode("Verify");
      await w.pet();
      assert.equal(await w.title(), "Artifactize review");
      // The pet reads the draft again once the library says it changed: the removal reaches it.
      const pet = await w.petUntil((shown) => shown.choices.length > 0 && shown.points.join() === points.join(), "the pet offers the verdicts of the claimed review and its remaining Point");
      assert.ok(pet.head.startsWith(`${NOTES}/signoff · run-`));
      assert.deepEqual(pet.points, points);
      assert.equal(pet.point, true, "Point while the notes' viewer is open");
      // The verdict and issue chosen before opening the viewer stay in the same review draft.
      assert.deepEqual([pet.choices, pet.radios, pet.verdict, pet.issues], [["GREEN", "RED"], 2, "RED", ["Checking the notes."]]);
      await w.petChoose("GREEN");
      await w.petChoose("RED");
      const chosen = await w.readPet();
      assert.deepEqual([chosen.choices, chosen.radios], [["GREEN", "RED"], 2], "one verdict choice, as tabs");
      await w.petType("Checked the totals: ");
      assert.equal(await w.petInsert(), `Checked the totals: ${points[0]}`);
      await w.petUntil((shown) => shown.waits === "Add the typed issue first", "the pet's Submit waits for the typed issue");
      await w.petAdd();
      assert.deepEqual(await w.petLayout(), { overflow: [], submitAtRight: true });
      await w.petSubmit();
      await app.until(async () => !(await w.petShown()), "submission hid the pet while Verify is still shown");
      await w.mode("Review");
      await app.review.until((shown) => /verdict\s*RED/.test(shown.completed) && shown.completed.includes(`Checked the totals: ${points[0]}`)
        && !shown.sections.includes("Points"), "the submitted review shows RED with its issues and no Points");
      const saved = request(fixture, `${NOTES}/signoff`);
      assert.equal(saved.status, "RED", "the review is settled");
      assert.deepEqual(saved.result?.issues, [{ reason: "Checking the notes." }, { reason: `Checked the totals: ${points[0]}` }], "its issues, one each");
      // Closing the viewer's window closes it alone.
      await w.closeViewer(label);
      assert.deepEqual(await w.viewers(), []);
    },
  }),

  scenario({
    id: "review-point-restart",
    title: "an added Point survives the desktop app restarting in the same draft as the verdict and issues",
    journeys: ["J-HUMAN-DRAFT"],
    alone: true,
    prepare: async (own) => {
      const fixture = await createNotes(own);
      return { fixture, args: ["review"], data: { id: request(fixture, `${NOTES}/signoff`).id } };
    },
    run: async (app) => {
      const w = windows();
      await w.claimReview(`${NOTES}/signoff`);
      await app.review.choose("RED");
      await app.review.addIssue("Leave the total for tomorrow.");
      const label = await w.runTool("files.view");
      await w.viewer(label);
      await w.choose("Files", "release.md");
      await w.documentUntil((doc) => doc.lines[1] === "Totals are rounded.", "release notes shown");
      await w.point();
      await w.clickLine(2);
      const points = await w.pointsUntil((rows) => rows.length === 1 && /^release\.md L2:C\d+$/.test(rows[0]), "the pointed place is in the draft");
      await w.closeViewer(label);
      await app.review.release();
      return points[0];
    },
    restarted: async (app, { data: { id } }, point) => {
      const w = windows();
      await app.review.openListed(id);
      await app.review.claim();
      await app.review.until((shown) => shown.stage === "Yours" && shown.verdict === "RED" && shown.issues.join() === "Leave the total for tomorrow.", "the restarted review shows its saved claim, verdict and issue");
      await w.pointsUntil((rows) => rows.length === 1 && rows[0] === point, "the same Point survives the restart");
    },
  }),

  scenario({
    id: "viewer-builtins-plugin",
    title: "the guide named in its review's instruction opens in the Markdown viewer, which renders its two files and switches between them; the Artifactize Viewer draws the declared Artifacts, opens one's evals and, from an Artifact their criteria name, that Artifact's; the html plugin's page loads sandboxed from the viewer's own scheme",
    journeys: ["J-HUMAN-REF", "J-VIEWER-MARKDOWN", "J-VIEWER-ARTIFACTIZE", "J-VIEWER-PLUGIN"],
    alone: true,
    prepare: async (own) => {
      const fixture = await createViewed(own);
      return { fixture, args: ["review"], data: {} };
    },
    run: async () => {
      const w = windows();
      await w.claimReview("guide/signoff");
      // The guide its instruction names opens in the guide's viewer, as its markdown.view would.
      assert.equal(await w.viewer(await w.openReference("guide")), "guide — Markdown");
      assert.deepEqual(await w.entriesUntil("Markdown files", (entries) => entries.length === 2, "the guide's files listed"), ["install.md", "usage.md"]);
      const install = await w.documentUntil((doc) => doc.headings.includes("Install"), "install.md rendered");
      assert.deepEqual(install.items, ["one", "two"], "a list renders as a list");
      await w.choose("Markdown files", "usage.md");
      await w.documentUntil((doc) => doc.headings[0] === "Usage", "usage.md rendered");

      await w.mode("Review");
      await w.claimReview("system/signoff");
      await w.viewer(await w.runTool("artifactize.view"));
      const nodes = await w.nodesUntil((drawn) => drawn.length === 2, "the declared Artifacts drawn");
      assert.deepEqual(nodes.toSorted(), ["back files", "front files"], "no verdicts: names and the toolsets they compose");
      await w.edge("front", "back");
      const back = await w.openNode("back");
      assert.equal(back.head, "back files", "its name and the toolset it composes");
      assert.equal(back.evals.length, 2);
      assert.match(back.evals[0], /^back\/reads human Title A person reads back Criteria Read back as it serves front\. Reads front$/i, "a Human eval's criteria are its instruction, the Artifacts it names among its words");
      // A runtime eval asks nothing: its criteria are the command it runs, the stand-in's Node.
      assert.match(back.evals[1], /^back\/serves runtime Title Check back Criteria .+node(\.exe)? Reads front$/i);
      // front, named in back's criteria, opens its own panel from there.
      const front = await w.followReference("back/reads", "front");
      assert.equal(front.head, "front files");
      assert.match(front.evals[0] ?? "", /^front\/lint runtime/i);

      await w.mode("Review");
      await w.claimReview("page/signoff");
      const page = await w.runTool("html.view");
      assert.equal(await w.viewer(page), "page — HTML Viewer");
      // The page reached the bridge and, once its inner page loaded, reported the page and its
      // title: the strip's one status line says so, in place of Loading, a page that did not
      // connect or a page that did not load.
      const strip = await w.stripUntil((shown) => shown.page === "checkout/index.html · Checkout", "the HTML Viewer reports the loaded Checkout document");
      assert.ok(!strip.items.some((item) => item.startsWith("Loading") || item.includes("did not connect") || item.includes("did not load")), "no connection or load failure in the strip");
      const frame = await w.frameUntil((shown) => shown?.shown === true, "the loaded plugin's frame is displayed and reachable in the Viewer");
      assert.equal(frame?.sandbox, "allow-scripts", "the page runs sandboxed, without the app's origin");
      assert.match(frame?.src ?? "", /viewer/, "served from the viewer's own scheme");
      assert.equal(strip.point, true, "the claimed review can Point in the plugin");
      await w.main();
    },
  }),
];
