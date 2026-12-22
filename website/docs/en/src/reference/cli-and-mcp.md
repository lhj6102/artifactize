# CLI and MCP Reference

Use `artifactize` for Verify and Review. Use [`artifactize-chat`](#chat-cli) for Chat.

Most `artifactize` subcommands accept `--repo PATH`, `--state-dir PATH`, and `--json` before or after the subcommand:
- `monitor` opens the desktop app by default; `monitor --json` prints its live catalog instead. `review` only opens the desktop app and rejects `--json`.
- `mcp` uses `--repo` and `--state-dir`, takes [`--read-only` and `--confine`](#limit-what-an-agent-can-do), and always speaks JSON-RPC on `stdout` with diagnostics on `stderr`.
- Current-directory built-in tools (`artifactize tools <read|list|glob|grep|section|help|open>` and standalone `artifactize-tools`) always run in the current directory with their own text or JSON output and do not use `--repo`, `--state-dir`, or `--json`.

`SELECTOR` is one of: positional `ARTIFACT` or `ARTIFACT/EVAL`, `--eval ID`, `--evals CSV`, `--artifacts CSV`, `--evals-file PATH`, `--artifacts-file PATH`, or `--all` (`--evals-file` and `--artifacts-file` accept a JSON array of strings or one qualified eval ID / Artifact name per line).

## CLI command reference {#command-reference}

| Command | Flags & arguments | Output & behavior | Exit codes |
|---|---|---|---|
| `verify SELECTOR` | `--recursive`, `--force`, `--jobs N`, `--fingerprint-jobs N` (default: available CPUs), `--max-executions N`, `--wait` \| `--watch`, `--request-key KEY`, `--comment TEXT`, `--reuse-only KINDS`, `--speculate`, `--ignore-gates` | Submits or follows a Run; see [Runs and Workflows](../concepts/runs.md). | `0` accepted, or [Run outcome](../concepts/runs.md#sign-offs-and-the-end-of-a-run) with `--wait`/`--watch` |
| `status [SELECTOR]` (default `--all`) | `--recursive`, `--force`, `--fingerprint-jobs N` (default: available CPUs) | Reports eval and Artifact states, predicted actions (`execute`, `reuse`, `wait`, `blocked`; see [Runs and Workflows](../concepts/runs.md)), and changed inputs when no reusable result matches (see [Fingerprints and Reuse](../concepts/reuse.md#completed-result-reuse)). | `0` satisfied, `1` obligations remain, `2` command/state error |
| `config check` | — | Validates `.artifactize/` definitions statically without running project code. | `0` valid, `2` invalid |
| `config graph [ARTIFACT]` | `--impact` | Prints Artifacts, evals, cycle components, and input-to-consumer relations (`--impact` adds downstream consumers). | `0` |
| `config expand [ARTIFACT]` | — | Prints what each Artifact's binding (or one Artifact's) expands to, macros and toolsets filled in, after the file and line it is bound at. | `0`, `2` invalid |
| `config symbols` | — | Lists the global bindings: Artifacts, toolsets and profiles, and the macros' signatures, each with where it is declared. A [graph](../guides/shared-graphs.md) also shows its inputs, with what each needs, and its outputs. | `0`, `2` invalid |
| `config tips [ARTIFACT]` | — | Prints an Artifact's [tips](../guides/shared-graphs.md#tips) and what its graph's names are here, or lists the Artifacts that have tips. | `0`, `2` invalid |
| `config migrate` | `--repo PATH` | [Converts older definitions](declarations.md#upgrading-an-in-tree-project) into the `.artf` language. | `0` |
| `plugin add PATH` | `--repo PATH` | Installs a [plugin](../guides/viewer-plugins.md#install-a-plugin) from a folder. | `0` |
| `plugin remove NAMESPACE` | `--repo PATH` | Removes a project-installed plugin by its namespace. | `0` |
| `plugin list` | `--repo PATH` | Lists the built-in and project-installed plugins. | `0` |
| `config rename OLD NEW` | — | Renames Artifact `OLD` to `NEW` wherever the code names it: its binding, `parts`, slots and `deps`. | `0` |
| `run list` | `--repo-only` \| `--all`, `--limit N` (50), `--offset N` (0) | Lists saved Runs newest first for the current/`--repo` repository (`--repo-only`, the default) or across all repositories in the state (`--all`), with status, counts, and comment. | `0` |
| `run show RUN_ID` | `--wait [--timeout-ms MS]` | Prints full saved Run JSON (`origin`, `evidence`, `requests`, `usage`, `validation`). `--wait` waits for an open Run (default 10-minute observation timeout; `--timeout-ms` requires `--wait`). | `0` (or Run outcome with `--wait`; `3` when `--wait` times out, leaving the Run running) |
| `run watch RUN_ID` | — | Streams JSON-line progress (`update`, `eval_result`, `outcome`) until settlement. | Run outcome |
| `run cancel RUN_ID` | — | Records and acknowledges a cancellation request for an open Run (`RUNNING` or `WAITING_HUMAN`), keeping results already saved. | `0` |
| `request list` | `--limit N` (100), `--repo PATH`, `--run RUN_ID` | Lists up to N saved requests, newest Run first, with status and current claimant. It lists across all repositories unless you set `--repo`, and can narrow to one Run with `--run`. JSON includes `claim` and `summary`; use `request show` for the saved definition. | `0` |
| `request show ID` | — | Prints the saved request JSON (top-level request fields such as `evalId`, `status`, and `result`, plus `claim`, `execution`, `definition`, `provenance`, and `summary`). | `0` |
| `request logs ID` | `--stream stdout\|stderr\|both` (default `both`), `[--tail N \| --start N [--end N] \| --end N]` (default `--tail 50`), `--search TEXT` | Reads bounded runtime `stdout`/`stderr` capture (`complete`, `partial`, `saved_audit`, `missing`, or `not_runtime` for Agent/Human requests; `--tail` and `--start`/`--end` range queries are mutually exclusive). | `0` |
| `request claim ID` | `--reviewer NAME` | Claims a waiting Human request (default reviewer: `$USER`, then `$LOGNAME` on Unix or `%USERNAME%` on Windows). | `0` |
| `request unclaim ID` | `--reviewer NAME` | Releases a Human claim without submitting a verdict. | `0` |
| `request tool ID TOOL` | `--reviewer NAME` | Runs a declared Human `launch` or `output` tool on a claimed request. A `viewer` tool instead tells you to open the Artifact in the desktop app (or returns a viewer descriptor with `--json`). | `0` (`2` tool error) |
| `request submit ID` | `--verdict GREEN\|RED`, `[--issue TEXT ... \| --issues-file PATH]`, `--reviewer NAME` | Settles the Human request: `GREEN` with no issues, or `RED` with at least one (`--issue` once for each, or a JSON array of strings in `--issues-file`). | `0` (also for `RED`) |
| `session show REF` | `--summary` | Prints saved Agent review transcript (or token/turn/tool-call summary). | `0` |
| `session send REF MSG` | — | Continues a saved Agent conversation with a follow-up question (verdict unchanged). | `0` |
| `tools check [EVAL]` | static: `[EVAL \| --eval ID] [--tool NAME]` or `[--artifact ID] [--audience agent\|human] [--tool NAME]`; execute: `--execute --tool NAME (EVAL \| --eval ID \| --artifact ID --audience agent\|human) [--args JSON]` (`--args` is for Agent tools only) | Validates tool declarations and executables statically (or runs one tool with `--execute`). | `0` ready/ok, `1` check/tool failed |
| `tools <subcommand>` | `read`, `list`, `glob`, `grep`, `section`, `help`, `open` | Runs a current-directory built-in tool (also available as `artifactize-tools`). | `0` ok, `1` tool error, `2` usage |
| `cache list` | `--history` | Lists latest (or all) cached reuse-key records. | `0` |
| `cache show KEY` | `--history` | Prints cached record JSON for 64-hex `KEY`. | `0` (`4` missing) |
| `cache rm KEY` | — | Deletes local cache records for `KEY`. | `0` |
| `provider` | `list`, `add NAME (--alias P \| --api openai-responses\|openai-chat\|anthropic\|gemini --url URL [--key])`, `remove NAME` | Manages custom providers that Agent evals and direct Chat models can use. | `0` |
| `models BACKEND` | `claude`, `codex`, `antigravity`, an API provider or a custom provider | Lists available model IDs and display names from the backend. | `0` |
| `remote` | `login [--share summary\|full]`, `status`, `push [--dry-run]`, `logout`, `rm KEY` | Signs in with GitHub, checks status, previews or publishes eligible results, signs out, or deletes a record for the 64-hex `KEY` (owner only). See [Team Review Store and CI](../guides/team-and-ci.md). | `0` on success |
| `remote team` | `create NAME`, `list`, `use NAME_OR_ID`, `join CODE`, `members`, `leave` | Creates or joins a team and selects it, lists or selects teams, lists members of the selected team, or leaves it. | `0` on success |
| `remote team` (owner) | `delete NAME_OR_ID`, `invite`, `role LOGIN owner\|member`, `remove LOGIN [--purge]` | Deletes a team, issues a single-use invite, changes a member's role, or removes a member from the selected team. `--purge` also deletes records that member published. | `0` on success |
| `remote token` (owner) | `add NAME --scopes read[,publish]`, `list`, `revoke NAME [--purge]` | Issues, lists, or revokes CI tokens for the selected team. A new secret is shown only once. `--purge` also deletes records that token published. | `0` on success |
| `doctor` | `--repo PATH` | Checks Verify readiness: state directory, schema, limits, the agents' sign-ins and API keys, team store, desktop app, and latest release. | `0` ready, `1` hard error |
| `limits` | `--signoff-idle-grace SECONDS` | Shows or sets limits in `$STATE/limits.json` (shared by Runs using that state directory). | `0` |
| `prune` | `[--older-than DURATION]`, `[--dry-run]` | Removes scratch output folders of finished `GREEN`/`RED`/`ERROR`/`INCOMPLETE` Runs that have no unsettled requests (omitting `--older-than` prunes all eligible finished Runs regardless of age; `YELLOW` and open Runs are skipped) and trims Agent sessions. | `0` |
| `monitor [PATH \| --repo PATH \| --all]` | `--json` | Opens the desktop app in **Verify**. `PATH` or `--repo PATH` selects an initial branch or project folder; `--all` (the default) starts without a selection. With `--json`, prints a snapshot of the live catalog instead of opening the app: `branches` with their Runs, `selected` (or `null`), and `unreadable`. | `0` |
| `review [REQUEST_ID]` | `--repo PATH` \| `--all`, `--reviewer NAME` | Opens **Review** on the newest waiting Human review or on `REQUEST_ID` directly, even outside the filter. | `0` |

`verify` and `run` results include links to [Verify and Review in your browser](../agent-plugin/plugin.md#browser). Open them on the computer running Artifactize. `verify_url` opens the Run. `review_urls` maps each waiting request ID (`WAITING_HUMAN` or `DEFERRED`) to its Review link. The map is empty when no sign-offs are waiting.

In JSON, look for these fields on the submission, report, cancellation, each history row, and the `update` and `outcome` lines of a watch. In plain text, `verify` without a follow flag and `run list` print links on stderr so scripts can still read the Run ID or table from stdout. If the local server cannot start, the Run result still stands. To get fresh links, use `artifactize run show RUN_ID`.

`run show` and `run_show` report the source of a new Run in `origin`: `{"kind":"cli"}` or `{"kind":"mcp"}`. A Run submitted through the MCP plugin in Chat also has MCP origin.

## Team store credentials and sharing {#remote-sharing}

`remote login` uses the GitHub device flow. `remote logout` revokes the current session and removes its locally saved credential. Share level and team choice are per state directory. These settings do not come from project files.

| Environment variable | Use |
|---|---|
| `ARTIFACTIZE_REMOTE` | The service URL (defaults to `https://api.artifactize.dev`); `off` disables the team store. |
| `ARTIFACTIZE_REMOTE_TOKEN` | A team-issued CI token. Overrides the locally saved session; the token determines the team. |
| `ARTIFACTIZE_REMOTE_SHARE` | `summary` (default) or `full`; overrides the saved share level. |

Both share levels include the top-level `executionPaths` when present. `summary` leaves out the full `execution` object (including `execution.provenance.repoPath` and `execution.provenance.executionPaths`). `full` includes `execution`, which may contain captured output and the local checkout path. No Git remote URL or other repository label is added at either level.

## State, cache, and `limits.json` {#state-cache-and-limits}

Verify state holds local Runs, cache entries, saved Agent review conversations, and team review store settings. It lives outside any repository: `--state-dir PATH`, else `$ARTIFACTIZE_STATE_HOME`, else `$XDG_STATE_HOME/artifactize`, else `%LOCALAPPDATA%\artifactize` on Windows or `~/.local/state/artifactize` on Linux and macOS (the Microsoft Store package keeps an isolated package-private state). Chat conversations and API keys saved in the desktop app are kept separately from Verify state. Each agent's CLI keeps its own sign-in, such as Claude Code's and the Codex CLI's.

Optional `$STATE/limits.json` configures bounds across all Runs sharing that state directory:

```json
{
  "backends": { "codex": 4, "openai": 16 },
  "signoffIdleGraceSeconds": 120,
  "agentSessions": { "enabled": true }
}
```

| Setting | Default | Purpose |
|---|---|---|
| `backends.<name>` | unlimited | Max concurrent in-flight Agent reviews per backend across Runs sharing that state directory. |
| `signoffIdleGraceSeconds` | `120` | Idle grace in seconds before a Run with only unclaimed sign-offs ends `YELLOW` (see [Sign-offs and the end of a Run](../concepts/runs.md#sign-offs-and-the-end-of-a-run)). |
| `agentSessions.enabled` | `true` | Saves Agent review transcripts under `$STATE/agent-sessions/`. |
| `agentSessions.maxBytes` / `targetBytes` | automatic | Size ceiling and trim target (in bytes) for automatic cleanup of `$STATE/agent-sessions/`. |

## MCP stdio server (`artifactize mcp`) {#mcp-stdio-server}

`artifactize mcp` is the only MCP entry point for Verify, including from Chat. It provides verification, inspection, and plugin tools over stdio. Each call resolves its project in this order:

1. The call’s optional `project` argument, an absolute project folder.
2. The server’s `--repo PATH`. Use it when registering a project-specific server that starts outside the project.
3. The host’s first MCP root, which must be a local folder.
4. If the host supplies no roots, the directory the server started in, except when it starts inside the plugin folder.

If the server cannot resolve a project, pass `project` on every call. For example, Codex starts the installed plugin's server in the plugin folder without `--repo`. A Run keeps the project it started with even if the host later changes its roots.

### Register the MCP server {#register-the-mcp-server}

The [plugin](../agent-plugin/plugin.md) registers the server automatically in Claude Code and Codex. To register it manually from your project directory:

```sh
claude mcp add --transport stdio --scope project artifactize -- artifactize mcp   # Claude Code
codex mcp add artifactize -- artifactize mcp                                      # Codex CLI
```

### Limit what an agent can do {#limit-what-an-agent-can-do}

Two options narrow the server; both are off unless given:

- `--read-only` registers only the inspection tools, the ones marked read-only. `verify`, `run_cancel`, `status`, `plugin_add` and `plugin_remove` are neither listed nor accepted, so no Run starts and no command the project declares runs.
- `--confine` accepts a `project` argument only when it is the `--repo` folder or a folder inside it, after resolving links, and refuses any other with a message naming that folder. It needs `--repo`.

For example, a server that lets an agent read this project's Runs and nothing else:

```sh
claude mcp add --transport stdio --scope project artifactize -- artifactize mcp --repo "$PWD" --read-only --confine
```

### Verification and inspection tools

Use `verify`, `run_show`, and `run_cancel` to submit, read, and cancel Runs. The remaining tools inspect project and review state or manage project plugins. Every tool accepts `project`; inspection tools, including `run_show`, also accept an optional `cursor` for pagination:

| Tool | Arguments | Purpose |
|---|---|---|
| `verify` | **`scope`** (`{"kind":"all"}`, `{"kind":"artifact","artifactId":"..."}`, `{"kind":"eval","evalId":"..."}`, `{"kind":"artifacts","artifactIds":[...]}`, `{"kind":"evals","evalIds":[...]}`), optional `request_key`, `comment`, `jobs`, `speculate`, `ignore_gates`, `profile_variables` | Submits a Run and returns its Run ID immediately, in a result or a Task. |
| `run_show` | **`run`**, optional `summary`, `wait_for_action`, `seconds` (0–40, default 0) | Reads the full saved Run or its action summary. A positive `seconds` waits for a change or settlement. `wait_for_action` implies `summary` and replaces `seconds`. |
| `run_cancel` | **`run`** | Requests cancellation of an open Run. |
| `status` | optional `scope` (Selection object, default `{"kind":"all"}`) | Predicts current states and `execute`/`reuse`/`wait`/`blocked` actions. |
| `config_check` | none | Static validation of `.artifactize/` definitions. |
| `config_expand` | optional `artifact` | What each Artifact's binding (or one Artifact's) expands to, with where it is bound, as `config expand --json` prints it. |
| `config_symbols` | none | The global bindings, macro signatures and graphs' inputs and outputs, as `config symbols --json` prints them. |
| `config_tips` | optional `artifact` | An Artifact's tips with their text and its graph's names, or every Artifact that has tips, as `config tips --json` prints them. |
| `plugin_list` | none | Lists the built-in and project-installed plugins in the paged CLI JSON format. |
| `plugin_add` | `path` (absolute folder) | Installs a plugin. Returns its namespace and details with `action: "added"`. |
| `plugin_remove` | `namespace` | Removes a project-installed plugin. Returns its namespace with `action: "removed"`. |
| `config_graph` | optional `scope` (Selection object), `impact` (boolean, default `false`) | Static graph of Artifacts, evals, cycles, and relations (`impact: true` includes downstream consumers). |
| `request_logs` | **`id`**, optional `stream` (`"stdout"\|"stderr"\|"both"`), `tail`, `start`, `end`, `search` | Reads bounded runtime output lines for request `id`. |
| `run_list` | optional `limit` (default 20), `offset` (default 0) | Lists saved Runs for this project, newest first. |
| `request_list` | optional `run` | Lists saved requests for this project (or for `run`). |
| `request_show` | **`id`** | Full saved request JSON. |
| `session_show` | **`reference`**, optional `summary` (boolean, default `false`) | Reads a saved Agent review conversation (or summary). |
| `tools_check` | optional `eval`, or `artifact`, `audience` (`"agent"\|"human"`), `tool` | Static validation of declared review tools. |
| `doctor` | none | Checks Verify readiness: local state, the agents' sign-ins and API keys, team store, desktop app, and latest release. |
| `models` | **`provider`** | Lists model IDs for a built-in or custom provider. |
| `remote_status` | none | Checks team store sign-in, the team in use, and service reachability. |
| `cache_show` | **`key`**, optional `history` (boolean, default `false`) | Reads cached record(s) for a 64-hex reuse key. |

To verify a project, call `verify` with `{"scope":{"kind":"all"}}`. Keep the returned `run` ID: submission is not a verdict, and the Run continues if the host disconnects. Retrying with the same `request_key` and arguments in the same project returns the same Run; the same key with different arguments is refused. Use `request_show` for a saved request's result or `request_logs` for runtime output. Only `run_cancel` cancels the Run.

Set `profile_variables` when this Run needs a different profile branch, for example `{"scope":{"kind":"all"},"profile_variables":{"REVIEW_TIER":"cheap"}}`. Only variables named by a profile's `match` are accepted. Use a declared branch name, or `null` for the default branch. Omitted variables still use the server's environment. Overrides do not change that environment or set variables for eval tools. The Run keeps the effective match values in `definitions.environment` in full JSON and `profile_variables` in the summary. Reusing the same `request_key` with a different override is a conflict.

Read `{"run":"RUN_ID","summary":true}` for the Run's `state`, `counts` by request status, `requests_needing_action`, `waiting_signoffs`, and `unmet_obligations` recorded at settlement. Requests in the action list carry their request and eval IDs and status. `BLOCKED` entries say what blocks them; `ERROR/SUPERSEDED` is counted as `ERROR` but omitted from the action list. Sign-offs carry their request and eval IDs and status. Hand off `DEFERRED` sign-offs to a person; do not wait on them. Open an individual request with `request_show` or `request_logs` instead of reading the whole Run.

Use `{"run":"RUN_ID","wait_for_action":true}` when you only need to hear about a failure, the end of runnable machine work (including when only sign-offs remain), or settlement. The returned summary's `action` says why it stopped: `request_failed`, `no_machine_work`, or `settled`. Without Tasks the wait is capped at 40 seconds; if `action` is `null`, nothing needs action yet. With Tasks, the wait returns a Task linked to the Run and delivers the summary on completion (`notifications/tasks` or `tasks/get`). Neither cancelling the wait nor closing the connection cancels the Run.

Hosts that declare the MCP Tasks extension (2026-07-28) get a Task from `verify`, with the Run ID in `_meta["dev.artifactize/run"]`. The Task becomes `completed` when the Run settles, whether the outcome is `GREEN`, `RED`, `YELLOW`, `INCOMPLETE`, or `ERROR`. The completed result carries `run` and `outcome` (explicit Run cancellation reports `CANCELLED`). `failed` means a JSON-RPC error; `cancelled` means the Task itself was cancelled. Cancelling the Task does not cancel the Run.

MCP never prompts for a Human sign-off; the Task never becomes `input_required`. On `YELLOW`, stop waiting and direct a person to Review. A completed `verify` Task previews sign-offs in `waiting_signoffs`; use `run_show` with `summary: true` for all sign-offs still pending.

Post `verify_url` and the `review_urls` in the conversation. Look for these fields in `verify` and `run_cancel` results, on each `run_show` page, and in each `run_list` row. Tasks return them in the initial `_meta` and again in the completed result. A single reply can show only a preview. For every waiting review link, read all pages of `run_show` with `summary: true` and use `review_urls` in the assembled JSON.

Successful `verify`, `run_show`, and `run_cancel` results carry their Run as a link, `artifactize:run/RUN_ID`, so a host can show the Run without parsing the result. Any host of the same project reads it with `resources/read`, which returns the full `run_show` JSON at once, without waiting; a Run too large for one response is read in pages with `run_show`. An unknown Run or any other URI is an invalid-params error.

Every tool declares a `title` and an `outputSchema` for its structured result; a result with `isError` carries `{"code":...,"message":...}` instead. The server hides managed credentials in results, errors, and logs. Inspection tools return JSON in paged envelopes (`{"encoding":"json","entries":[{"offset":0,"text":"..."}],"next_cursor":...}`); concatenate `entries[].text` and pass `next_cursor` as `cursor` on the same inspection until `next_cursor` is `null`. For a paged action wait, continue with `run_show`, `summary: true`, and the cursor; if the summary changed, read it again. See [Hey Arti](../agent-plugin/plugin.md#hey-arti-shape-and-audit-your-project) for declaration validation with `config_check` and [Focus then sweep](../agent-plugin/plugin.md#focus-then-sweep-iterate-on-red-evals) for how an agent combines `verify`, `run_show`, `request_show`, and `request_logs` across a verification loop.

MCP provides `remote_status` for inspection, not for signing in or out, managing teams and CI tokens, or pushing or deleting team results. It also omits saving keys, Human claim/submit/unclaim, `prune`, `cache rm`, and `session send` so human authority and destructive maintenance stay with the person.

## Chat CLI

`artifactize-chat` manages workspace conversations and ACP agents through `artifactize-chat-daemon`. Install both on the Chat host. For setup and examples, see [Chat from the terminal](../guides/interfaces.md#chat-from-the-terminal). Options shared by all commands: `--host ssh://[user@]host[:port]` for remote Chat, `--state-dir PATH` for a separate local Chat state directory (not with `--host`), and `--json` for structured output and follow events as JSON lines.

For `run` and `send`, you can select an ACP coding agent with `--agent AGENT` or a direct model with `--backend BACKEND --model MODEL [--effort EFFORT]`. Without a target, `run` uses the workspace's default if one is available, and `send` keeps the session's current target.

| `artifactize-chat` command | Purpose |
|---|---|
| `ls [--worktree PATH] [--query TEXT]` | Lists sessions, optionally filtered by workspace or search. |
| `run WORKSPACE MESSAGE [--detach]` | Creates a session and sends its first message. Prints the session ID and follows the turn unless detached. |
| `attach SESSION` | Replays the conversation and follows new activity until you detach. |
| `send SESSION MESSAGE` | Sends a message; use `attach` to follow its turn. |
| `logs SESSION` | Reads the saved conversation without following. |
| `projects` | Lists the discovered projects and worktrees. |
| `move SESSION WORKSPACE` | Uses a different workspace for future turns, keeping the conversation. |
| `remove SESSION` | Deletes an idle session and its conversation. |
| `stop SESSION` | Stops its turn and cancels its pending permission requests. |
| `permission SESSION REQUEST OPTION` | Answers a pending permission request with one of the offered option IDs. |
| `chat-agent list` / `chat-agent probe AGENT [--refresh]` | Lists available agent definitions or checks an agent's availability and configuration. |
| `chat-agent add AGENT COMMAND [--name NAME] [--arg ARG]... [--env NAME=VALUE]...` / `chat-agent remove AGENT` | Registers or removes a custom ACP launcher. |
| `chat-agent registry` / `chat-agent install DESCRIPTOR` | Lists registry entries or installs the exact agent described by a reviewed JSON descriptor. |
| `chat-agent trust list` / `chat-agent trust check AGENT WORKSPACE` | Lists Workspace Trust records or checks whether a launcher is trusted in that workspace. |
| `chat-agent trust grant WORKSPACE REQUIREMENT` / `chat-agent trust revoke AGENT SCOPE` | Grants trust using the reviewed requirement JSON file or revokes trust using a scope JSON file. |
| `login AGENT` / `logout AGENT` | Runs the agent CLI's own sign-in or sign-out on the Chat host, as **Settings → Agents** does. |
| `models AGENT` | Checks an ACP agent's available models and configuration options. |
| `doctor` | Shows Chat's agent catalog and Workspace Trust records, without starting an agent. |
| `plugins [--configure FILE]` | Lists configured Chat plugins or replaces the list from a JSON array. See [Connect Chat to Verify](../guides/interfaces.md#connect-chat-to-verify). |
