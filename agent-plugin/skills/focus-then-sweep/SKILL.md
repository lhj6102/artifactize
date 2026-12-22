---
name: focus-then-sweep
description: How a builder iterates with artifactize verify while fixing RED evals. Fix one RED eval at a time and rerun only it until it is GREEN (focus), then run everything once (sweep); widen the focus to the evals a fix may affect, or sweep after every fix when focusing saves little. Work toward YELLOW while sign-offs wait for people.
---

# Focus then sweep

You are building in a project that artifactize verifies, and a Run came back RED. When a
fix changes an Artifact's fingerprint (for example, editing source files covered by
`artifactsum`, as opposed to ignored files or comment-only edits to `.artf` definitions),
that change makes the earlier results of every eval whose reuse key covers that Artifact
stale: they need review again, including evals that were GREEN. Running all of them after
every fix (`verify --all`) costs time and money on each iteration, and a fix that targets
one eval rarely breaks another. So fix and rerun the RED evals one by one first, and review
everything else once at the end.

Choose a plan per task. Plan A is the default. The
[CLI and MCP Reference](https://artifactize.dev/docs/reference/cli-and-mcp.html)
and [Runs and Workflows](https://artifactize.dev/docs/concepts/runs.html) pages own every fact about the
commands below; when a page and this skill disagree, the page wins. Use the MCP tools
when they answer, and the CLI otherwise. If a tool answers that the host names no
project, pass `project`, the session's absolute project folder, with every call.

For CLI commands in this plugin, use the `hey-arti` skill's launcher in place of
`artifactize` (see its section 3). It finds or downloads the runtime. For each Run, post
the actual `verify_url` in the conversation and link each waiting request to its own
`review_urls` entry by request ID. Use `verify` or `run_show` (including Task metadata),
or CLI `verify … --json` and `run show RUN_ID --json`. Read the Run again for fresh links
if needed; never invent one.

## Before you make or change an Artifact

Read its tips first: `config_tips` with `{"artifact": "hero-rig"}` (CLI: `artifactize config
tips hero-rig --json`). They are the author's advice on making that Artifact well, often a
whole skill, and nothing in a Run tells you about them. `text` is the advice, `file` where it
lies, with the files it mentions beside it, and `names` what a tip of a shared graph calls
each Artifact here (`mesh` is `hero-mesh`) and where that one belongs. Without an argument,
the command lists the Artifacts that have tips. Tips are not criteria: when one and an
eval disagree, the eval decides.

## Observe a Run without waiting on a person

**CLI:** Start `artifactize verify SELECTOR` without `--wait` or `--watch`. It prints the
Run ID and returns on acceptance, not on a verdict. Follow `artifactize run watch RUN_ID`
for progress. In another terminal, or after Ctrl+C stops the watch without cancelling
verification, run `artifactize run show RUN_ID --json` to inspect the saved Run and its
individual requests. The watch is optional: `run show` can inspect an open Run directly.

**MCP:** Submit with `verify` and keep the returned Run ID (from the Task metadata if
supported by the host). Read `run_show` with `{"run": "RUN_ID", "summary": true}`
for the state, counts, failing or blocked requests, and sign-offs. While machine work
can still run, use `run_show` with `{"run": "RUN_ID", "wait_for_action": true}`
to get the summary when a failure appears, no runnable machine work remains, or the
Run settles. A host with Tasks reports completion of the wait Task; without Tasks,
a reply with `action: null` means the bounded wait expired with nothing to act on.
For paged results, concatenate `entries[].text`, passing `next_cursor` as `cursor`
until it is `null`. Continue a paged action wait with `summary: true`, not a new wait.
Use the reassembled summary for **all** Review links; an MCP preview can omit some.
Hand off outstanding sign-offs to people in Review, never through MCP. If asked to use
a named profile branch, pass its declared match variable in `profile_variables` on `verify`
(for example, `{"REVIEW_TIER": "cheap"}`).

On either surface, if the Run ends ERROR without a failed request (for example failed
preparation or cancellation), read `error` in the full Run audit (`run_show` without `summary`, or CLI `run show --json`), remedy the cause, and repeat the
same selection. A saved GREEN request on a cancelled Run does not mean the selection
finished. If you cannot remedy the cause, stop and report the blocker.

## Plan A: focus first, sweep last (the default)

**Focus.** Take one RED eval and read its issues: `run_show` identifies the failing
requests and their IDs, `request_show` returns the reviewer's reported
result and `request_logs` a runtime eval's output (CLI: `artifactize run show RUN_ID --json`
for the request ID, `artifactize request show REQUEST_ID --json` for the saved result,
and `artifactize request logs REQUEST_ID` for runtime `stdout`/`stderr`). If an unselected
obligation has a cached RED but no request, find its eval ID in the settled Run's
`evidence` (not `status`, which does not use speculative gating). Select that eval without
`--force` to attach the cached result to an inspectable request. If you already know the
64-hex reuse key, pass it to `cache_show` as `key` (CLI: `artifactize cache show KEY`).
Fix the Artifact the eval evaluates, then rerun only that eval:

- MCP: `verify` with `scope: {"kind": "eval", "evalId": "app/review"}` and
  `speculate: true`. Use `run_show` as above, inspecting the selected requests and
  evidence even while the Run is `WAITING_HUMAN`. A machine request can still be
  running or waiting on a gate or backend slot.
- CLI: `artifactize verify --eval app/review --speculate`. Use the printed ID to observe
  the Run as above. Inspect the machine verdicts and evidence even if a widened focus
  also selected a sign-off and remains `WAITING_HUMAN`.

Read that focused eval's own verdict (in MCP, find the focused eval's request in `run_show`
or `request_list` with `run` and check its `status` or `request_show`; in the CLI, read the
eval's output line or `run show RUN_ID`), not the Run's overall outcome. A focused machine
eval that passes (`GREEN`, or `PROVISIONAL` when a widened focus also selected an upstream
sign-off that is still pending) is done for focus. Whether the Run has settled or is still
open in `WAITING_HUMAN`, take another **RED** or **ERROR** eval into focus next if a
selected request or required obligation in the dependency closure failed. Do not wait
for a `DEFERRED` sign-off. A sign-off marked `ERROR/SUPERSEDED` is unanswered, not
failed; the reviewer signs off the replacement in the newer Run. If the Run ends
**INCOMPLETE** (exit 4)
with `Unmet obligation:` lines when other obligations in that closure have no valid reusable
evidence—whether because your fix made them stale, because they were never reviewed yet, or
because they have no reuse key such as `fingerprint = false` or a Live runtime check—leave
those unselected obligations for the sweep (downstream consumers outside that closure are not
obligations of the focused Run, so if all closure obligations are satisfied the focused Run
exits GREEN).
`--speculate` lets the focused eval run even when an external input it references went stale
through your fix; without `--speculate`, an eval waits for stale upstream gates outside its
own Artifact reference cycle that the focus did not select.

Repeat until the focused eval passes (`GREEN` or `PROVISIONAL`), then take the next RED eval.
A BLOCKED eval names what blocks it, a RED eval (`Dependency verdict RED: core/tests`)
or one that ended ERROR: fix that eval and focus on it first. An ERROR means no valid
verdict was recorded (such as a missing tool, timeout, or `INPUT_CHANGED` when files
changed during execution); repair its cause, never the verdict.

A RED sign-off is a person's verdict: make the changes they asked for, then focus on its
Artifact rather than the eval. When the sign-off's upstream dependency gates are already
satisfied, select the Artifact (`artifactize verify app`, or MCP `verify` with
`scope: {"kind": "artifact", "artifactId": "app"}`); when stale upstream prerequisites outside
`app` also need to run before the sign-off can be requested, use the recursive CLI command
`artifactize verify app --recursive`. In MCP, trace upstream inputs in `config_graph`
(the inputs of `app`'s evals and its parts, then their own inputs), use `status` to see
which still need evidence, and select the target and those prerequisites together, e.g.
`scope: {"kind": "artifacts", "artifactIds": ["app", "spec"]}`. The MCP selector is not
recursive. Note
that `--speculate` can start selected machine evals early, but a Human sign-off never starts
speculatively and is asked for only once its Artifact's machine evals pass (`GREEN` or
`PROVISIONAL`) and its upstream dependency gates are satisfied (`GREEN`, `PROVISIONAL`, or a
selected `DEFERRED` sign-off). Once `app`'s machine evals pass and the replacement sign-off
is recorded as `DEFERRED` (check `run_show` / `request_list` in MCP, or `artifactize run show
RUN_ID` in the CLI), move on to the next RED eval or the sweep without waiting for the person.

**Sweep.** Once the RED evals you focused on are passing (or waiting on a replacement sign-off),
run everything once:

- MCP: `verify` with `scope: {"kind": "all"}`. Use `run_show` with
  `wait_for_action: true`, even when the Run is `WAITING_HUMAN`.
- CLI: `artifactize verify --all`. Observe the printed Run ID as above, using
  `artifactize run show RUN_ID --json` to inspect requests and obligations. Stop the
  watch when returning to focus or handing off.

On either surface, decide in this order:

1. **Failure takes priority.** If any machine or non-superseded Human request is already
   `RED` or `ERROR`, read its issues and return to focus without waiting for other work.
   A sign-off marked `ERROR/SUPERSEDED` counts as unanswered, not failed. Its replacement
   is in the newer Run.
2. **Otherwise wait for runnable machine work.** Keep observing during Run preparation
   and while a machine request is `RUNNING`, `QUEUED`, or in `WAIT_DEPENDENCY` and can
   still run. Use `run_show` with `wait_for_action: true` in MCP rather than polling for every change.
3. **Check what remains.** Start with `waiting_signoffs` and `unmet_obligations` in the MCP
   summary. For details, read the full Run audit: `requests`, `evidence`, and, at settlement,
   `validation.obligations`. While the Run is open, use `config_graph` or `status`
   (CLI: `artifactize config graph` or `artifactize status`) to check for bare Artifacts
   with no evals, `parts`, or `basis = true`. Resolve any non-sign-off unmet obligation
   (`INCOMPLETE`) before sweeping again, or report the blocker. Hand off sign-offs once
   the Run is `YELLOW` or you confirm that only sign-offs remain.

Results with a reuse key whose inputs did not change are reused, the focus Runs' GREEN
results included (evals without a reuse key, such as Live runtime evals and `fingerprint = false`
targets, cannot reuse a saved verdict and execute whenever selected, unblocked by upstream
gates, and allowed by `--reuse-only`); the evals your fixes made stale run once their
upstream dependency gates pass (or do not run when an upstream gate fails with `RED` or
`ERROR`, becoming `BLOCKED` or remaining in `WAIT_DEPENDENCY`). A new RED or non-superseded
ERROR goes back to focus, and any non-sign-off unmet obligation (`INCOMPLETE`) is resolved
before sweeping again. The loop ends when the sweep ends GREEN or YELLOW (or is
`WAITING_HUMAN` with all machine work passing—`GREEN` or `PROVISIONAL`—no Human request in
`RED` or non-superseded `ERROR`, no other unmet obligations, and only sign-offs left).

## Plan B: focus with the expected impact, sweep last

When a fix may affect other evals, for example because you changed a shared input such
as a specification, a rule document or a library, focus on those evals too:

1. For each Artifact the fix changed, call `config_graph` with that Artifact as `scope`
   and `impact: true` (CLI: `artifactize config graph spec --impact`) to list the evals
   that read it. If `app/review` failed but the fix changed `spec`, query `spec` rather
   than only `app`. Use `status` to see which evals still need review.
2. Focus on the RED eval and the evals that matter for your fix together, as in Plan A.
3. References between peers in a reference cycle do not gate on the peer itself, though a
   Human eval still waits for its own Artifact's machine evals (`config_graph` components
   include both reference cycles and `parts` composition; identify reference-cycle peers by
   following the inputs the Artifacts' evals name, each naming the other, rather than `parts` links). When your focus in
   Plan B touches an Artifact in a reference cycle, keep the full set of evals from step 2
   and add every eval on every Artifact in that reference cycle (including the remaining
   evals on the Artifact already in focus) to the same focus Run with speculation (for
   example, `artifactize verify --evals app/review,docs/matches-app,docs/style,docs-ko/matches-en --speculate`,
   or MCP `verify` with `scope: {"kind": "evals", "evalIds": [...]}` and `speculate: true`
   for up to 64 eval IDs; if the combined set exceeds MCP's 64-ID `evalIds` limit, select the
   covering Artifacts with `scope: {"kind": "artifacts", "artifactIds": [...]}` or use CLI
   `--evals-file PATH`).

Then sweep as in Plan A.

## Plan C: always sweep

Run a full sweep after every fix (`artifactize verify --all`, or MCP `verify`
with `scope: {"kind": "all"}` followed by the same observation, unmet-obligation check, and
sign-off handoff steps as the Sweep in Plan A, except that if an open `WAITING_HUMAN` or
settled sweep exposes a `RED`, non-superseded `ERROR`, or non-sign-off `INCOMPLETE`
obligation, you fix or resolve it without waiting for sign-offs and run another full sweep
rather than returning to targeted focus). Choose it when focusing saves little: the evals
are few or cheap, most evals read what you changed (a rule document they all reference, say),
or many RED evals share one cause. If the sweep finds a RED, fix it and sweep again until the
sweep reaches GREEN or YELLOW (or `WAITING_HUMAN` with no other unmet obligations and only
sign-offs left).

## Work toward YELLOW

Sign-offs selected by the Run never hold you up (an unselected upstream sign-off without
reusable evidence still gates non-speculative dependents and—unless overridden by an
effective `RED` or `ERROR` elsewhere in the required closure, or satisfied in a separate Run
before you rerun—leaves a partial Run INCOMPLETE until included). artifactize asks a person for a selected sign-off once its
Artifact's machine evals pass (`GREEN` or `PROVISIONAL`) and its upstream gates are
satisfied, and other evals go on meanwhile. Once every other required obligation is
satisfied and nobody claims the remaining sign-offs within the sign-off idle grace (2
minutes unless set with `artifactize limits --signoff-idle-grace`; if any required obligation
is RED, ERROR or unmet for another reason, the Run ends RED, ERROR or INCOMPLETE instead),
the Run ends **YELLOW** (exit 5): everything else passed and only sign-offs remain.

That is the target of the loop. Keep working while sign-offs wait, and do not wait, poll
or keep turns alive for them. YELLOW is not approval: name the waiting sign-offs
(`request_list`, `request_show`) and give the reviewers the returned Review links.
Never claim or submit a sign-off yourself, and never weaken an eval to reach GREEN. After people sign off, verify again:
when fingerprinting is enabled and inputs still match, the new Run reuses their sign-offs.
