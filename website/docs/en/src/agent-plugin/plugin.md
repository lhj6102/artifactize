# Working with Coding Agents

Start with [Hey Arti](#hey-arti-shape-and-audit-your-project) alone. In **Claude Code** or **Codex**, [install the skill folder with its scripts](../getting-started/install.md#skill), then ask `/hey-arti` (Claude Code) or `$hey-arti` (Codex) to help set up your project. The skill gets the runtime on first use and can verify your project without MCP, a separate CLI install or a desktop app. [Watch and review in your browser](#browser).

## Add the plugin instead {#updates}

The plugin packages **Hey Arti** with [Focus then sweep](#focus-then-sweep-iterate-on-red-evals) for fixing failures and connects the [MCP server](../reference/cli-and-mcp.md#mcp-stdio-server) for inspection and verification. It uses the same runtime setup. You'll need Git (Git for Windows on Windows).

**Claude Code** (inside a session, or run `claude plugin ...` in a shell):

```text
/plugin marketplace add lhj6102/artifactize
/plugin install artifactize@artifactize
```

Run `/reload-plugins` (or start a new session in your project directory) and check `/mcp` to confirm the `artifactize` server is connected. Update later with `/plugin marketplace update artifactize`.

**Codex** (add the marketplace in a shell, then run `codex plugin add` or pick `artifactize` in `/plugins`):

```sh
codex plugin marketplace add lhj6102/artifactize
codex plugin add artifactize@artifactize
```

Start a new Codex session in your project directory. Update later with `codex plugin marketplace upgrade artifactize`.

**Other hosts (manual setup)**: [install the CLI](../getting-started/install.md#1-install-the-app-or-cli), register `artifactize mcp` over stdio ([Register the MCP server](../reference/cli-and-mcp.md#register-the-mcp-server)) and attach the canonical [`hey-arti/SKILL.md`](https://github.com/lhj6102/artifactize/blob/main/agent-plugin/skills/hey-arti/SKILL.md) and [`focus-then-sweep/SKILL.md`](https://github.com/lhj6102/artifactize/blob/main/agent-plugin/skills/focus-then-sweep/SKILL.md) files to your conversation. Do not combine the plugin and a manual MCP registration in the same host.

For Artifactize Chat, [configure its own MCP plugin](../guides/interfaces.md#connect-chat-to-verify) instead. The Claude Code and Codex installs above do not configure Chat.

## Hey Arti: shape and audit your project

The examples use the Claude Code plugin. In Codex, select `$artifactize:hey-arti` from the `$` skill picker instead. For the standalone skill, use `/hey-arti` or `$hey-arti` without the `artifactize:` prefix.

```text
/artifactize:hey-arti Explain Artifactize and tell me how we could apply it to this project
/artifactize:hey-arti Help me move our existing tests and reviews into Artifactize
/artifactize:hey-arti Use the graph at https://github.com/OWNER/REPO for my next character
```

How Arti works with you:

1. **Learns and interviews.** Arti inspects your repository's code, docs, specs, and test commands, then asks about what it cannot read: your goals, which pieces change together, external specs or shared policies, and which decisions require a person.
2. **Proposes a composition with reasons.** Arti suggests Artifacts and evals—drawing boundaries around independently edited modules rather than one whole-repository review—and waits for your agreement before writing `.artf` files under `.artifactize/`.
3. **Applies and validates.** Once you agree, Arti writes the definitions, checks them with `config check` (MCP: `config_check`), uses `status` to preview which evals verification would run or reuse, and submits a Run with `verify`.
4. **Respects human authority.** Arti marks an Artifact `basis = true` only when your team agrees nobody reviews it, never claims or submits a Human sign-off, and hands waiting sign-offs over to you as described in [Working toward YELLOW](#working-toward-yellow).

Arti also helps **adopt Artifactize gradually** in a large repo (starting with the single area that hurts most), **audit an existing setup** (`config check` and `config graph`), and **diagnose why checks re-ran** using `status`. Give Arti a link to a [shared evaluation graph](../guides/shared-graphs.md) and it installs the package, asks for the graph's inputs and writes the call; it also helps you turn a piece you made well into a graph others can use.

## Verify and Review in your browser {#browser}

Open the links your agent posts in the conversation **on the computer running Artifactize**. Artifactize serves these pages locally on loopback, not on a public website. Viewing them needs no internet connection. A link opens its Run or review right away, in any browser, with no code or sign-in. Opening a link never claims a review, runs a tool or submits a verdict. Keep talking to your coding agent in its own app: the browser has no Chat workspace.

1. **Verify** opens the Run. Watch the Artifact Graph update, check which evals reused results and select a failed eval to see the reason and its logs. An Artifact's own **Tools** run from its Detail without a review. Use the branch timeline to revisit earlier Runs.
2. Each **Review** link opens one waiting sign-off. Choose **Claim to review**, read the criteria and inspect the target. A click on a tool runs it at once. Only tools declared in the project and available for that request can run. `launch` starts a program on your computer, `output` streams its output to the page, and `open` uses your OS default app. [Artifact viewers](../guides/viewer-plugins.md) open in the browser.
3. **Decide and submit.** Choose **GREEN** with no issues to approve, or **RED** and add an issue for each change you need. Click **Submit** yourself. The agent can't sign off through MCP. See [Review](../guides/interfaces.md#review) for drafts and claims.

The browser and desktop app use the same declarations and review records when they share a [state directory](../reference/cli-and-mcp.md#state-cache-and-limits). A Run ending `YELLOW` doesn't close the review. The local server stops automatically when idle.

These pages trust everything running on your computer. Any program, sandboxed agent or other user account that can reach the local address can open them and act as you, including running declared tools and submitting a verdict. Web pages from other sites can't read these pages or act through them. On a computer you share, don't rely on the browser pages to keep a review from its other users.

If a link stops working, ask your agent for fresh links to the saved Run, not a new verification. Reopen the review to continue your saved draft. If the local server can't start, verification still works but there may be no links. Check the Run again with `artifactize run show RUN_ID` or MCP `run_show` for `verify_url` and the `review_urls` for waiting requests.

## Focus then sweep: iterate on RED evals

Invoke `/artifactize:focus-then-sweep` in Claude Code, or select `$artifactize:focus-then-sweep` from the `$` skill picker in Codex before asking it to fix a failing Run.

When an edit changes a fingerprint that other evals depend on, their earlier results become stale. Running `verify --all` after every edit wastes time and tokens. The `focus-then-sweep` skill teaches your coding agent three plans:

Start the CLI commands below without `--wait`. Keep the printed Run ID and inspect the open Run with `artifactize run show RUN_ID --json`, or follow `artifactize run watch RUN_ID` and stop watching with Ctrl+C without cancelling. With MCP, keep the Run ID from `verify` and read the Run with `run_show`. If the host supplies no project root, pass the absolute project path as `project` on every call.

- **Plan A: focus first, sweep last (default).** Locate one failed eval and its request ID with `run_show` (CLI: `artifactize run show RUN_ID --json`). Use `request_show` or `artifactize request show REQUEST_ID --json` for the saved result and `request_logs` or `artifactize request logs REQUEST_ID` for runtime output. Fix the evaluated Artifact and rerun only that eval with `artifactize verify --eval app/review --speculate` or MCP `verify` with `scope: {"kind":"eval","evalId":"app/review"}` and `speculate: true`. Check the eval's own verdict, even when the Run is not GREEN. Fix one failed eval at a time, then sweep with `artifactize verify --all` or MCP `scope: {"kind":"all"}`. A new failure sends you back to focus.
- **Plan B: focus with expected impact, sweep last.** Query each Artifact the fix actually changed. If `app/review` failed and you changed `spec`, use `artifactize config graph spec --impact` or `config_graph` with `scope: {"kind":"artifact","artifactId":"spec"}` and `impact: true`. Use `status` to see what needs review. Focus on the failed eval and affected evals together (`artifactize verify --evals app/review,docs/matches-app --speculate`, or MCP `scope: {"kind":"evals","evalIds":["app/review","docs/matches-app"]}` and `speculate: true`). Add all evals on any reference cycle the focus touches, then sweep as in Plan A.
- **Plan C: always sweep.** When checks are few or cheap or most read the changed Artifact, run `artifactize verify --all` or MCP `scope: {"kind":"all"}` after every fix.

### Working toward YELLOW {#working-toward-yellow}

Inspect requests and evidence even while a Run is `WAITING_HUMAN`:

1. Handle `RED` or `ERROR` first, without waiting for other work. A sign-off superseded by a newer Run is unanswered rather than failed; use the newer request.
2. If no request failed and machine work can still run, keep observing. In MCP, call `run_show` with `wait_for_action: true` to get the Run summary at the next failure, when only sign-offs remain, or at settlement. If an inline wait returns `action: null`, continue observing.
3. Once machine work is done, check the settled Run's `validation.obligations`. If the Run is open, also use `config_graph` or `status` to check for bare Artifacts. Resolve unmet non-sign-off obligations before sweeping again, or stop and report the blocker if you cannot resolve it.
4. When all machine checks pass and only sign-offs remain, stop observing and hand off the request IDs and [Review links](#browser) to a person. They can also use `artifactize review REQUEST_ID` with the desktop app, or the [`artifactize request` commands](../reference/cli-and-mcp.md#command-reference). The builder never submits a sign-off.
