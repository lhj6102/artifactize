# Fingerprints and Reuse

When an eval has a reuse key that matches a saved `GREEN` or `RED` verdict, `artifactize verify` can reuse that result instead of executing the eval again. Unchanged inputs alone are not enough: for example, a runtime eval observing a Live Artifact or an eval with fingerprinting disabled has no reuse key.

## Fingerprints (`artifactsum`, `script`, `false`) {#fingerprints-artifactsum-script-false}

Each Artifact declares how its own state is fingerprinted:

- **Default (`artifactsum` for local targets)**: omit `fingerprint` on a `folder`, `file`, or `aspect` Artifact to hash its own files with SHA-256.
  - A **folder** hashes all files under its `path`, automatically excluding built-in ignores (`.git`, `target/`, `node_modules/`, `__pycache__/`, `*.pyc`), `.gitignore` matches, and the targets of all declared `parts` (folder, file, and aspect parts alike). Narrow or filter a folder with `fingerprint = { files = ["src"], ignore = ["*.log"] }` (built-in ignores, `.gitignore`, and `ignore` filter directory walks, whereas a file path named explicitly in `files` is hashed unless owned by a declared file/aspect part; naming a path inside a declared folder part in `files` is rejected).
  - A **file** Artifact hashes only its target file.
  - An **aspect** hashes only its `select` paths (minus any parts' targets).
  - A **definitions** target (a folder or file `path` under `.artifactize/`) defaults to the **definitions fingerprint** instead: a hash of what the definitions there declare once expanded, each Artifact with its evaluation criteria and its relations. Comments, layout, a macro rewritten to expand to the same declarations, `tags`, titles and execution options such as profiles leave it unchanged.
- **Custom script**:
  ```rust
  fingerprint = script(command = "python3", args = ["hash.py"], files = ["input.txt"], timeout_ms = 10000)
  ```
  The command runs in the Artifact's execution folder, receives `{"version": 1, "artifactId": "<name>"}` on `stdin`, and must exit `0` and print one single-line stable fingerprint token on `stdout` (both `verify` and `status` may run it; optional `files` lists execution-folder-relative paths that must exist before the script runs, without hashing them automatically). Omitting `fingerprint` on a **Live** Artifact leaves it without a snapshot (and therefore without a reuse key); declare a script that prints a stable snapshot (such as a deployed commit SHA) if Agent or Human reviews on the Live target should be reused while that snapshot stands. Any `runtime` eval whose target, target `parts`, or inputs include a Live Artifact has no reuse key and cannot reuse a saved verdict (even when the Live Artifact declares a snapshot script), so it executes whenever selected, unblocked by dependency gates, and permitted by `--reuse-only`.
- **Disable reuse**: `fingerprint = false` disables caching and reuse for that Artifact and any eval that depends on it; those evals have no reuse key and execute whenever selected, unblocked, and permitted by `--reuse-only`.

## The reuse key {#the-reuse-key}

An eval's **reuse key** is a 64-character hex hash combining:

1. **The Eval definition hash**: the eval's `kind` (`runtime`, `agent`, or `human`); for Agent and Human evals, its `instruction`; for Agent evals, `red_at`; for runtime evals, `command`, `args` and `deps`.
2. **The target Artifact**: its name, kind (`folder`, `file`, `aspect`, or `live`), and current fingerprint.
3. **All `parts` of the target Artifact** (recursively): each part's name, kind, and fingerprint (adding the first part to or removing the last part from a target invalidates reuse even if that part was already named directly). Changing a part therefore re-reviews the part and the whole's evals, whereas composition alone does not re-review a part when only the whole's own files change (unless the part's eval names the whole).
4. **Direct inputs**, the Artifacts the eval names in its instruction, its runtime `args` or its `deps`: each one's name, kind, and fingerprint (one hop only; a dependency's own dependencies do not enter this eval's key, though they still gate final Run satisfaction).

When a `runtime` eval with a reuse key finishes, Artifactize rechecks all built-in hashes. It also reruns fingerprint scripts for the target and direct inputs, even if they are also parts. Artifacts included only through `parts` at any depth still contribute to the key, but Artifactize uses the tokens collected when preparing this Run instead of rerunning their scripts. Changes visible only to those scripts show up on the next scan, not when the command exits.

### What does NOT change the Eval definition hash

Execution options and presentation metadata are excluded from the Eval definition hash so you can tune execution without changing the evaluation criteria:

- The Agent profile: `backend`, `model`, `reasoning`, `timeout_ms`, `max_tokens`, `max_tool_calls`, the profile's name, and the branch the environment chose for the Run. A result another profile produced is reused, but it stays told apart: it names the profile that produced it beside the one the Run asked for, and `verify`'s summary counts such results (`2 produced by another profile`).
- Eval `title`, comments, `mutex` tags, Artifact `tags`, physical repository paths, and toolsets. (An Artifact whose target holds definitions follows their meaning through its definitions fingerprint: changing an eval's criteria there changes it.)

Because physical paths are not part of the key, separate worktrees and clones can reuse a verdict whenever Artifact names, kinds, fingerprints, and eval criteria match. The [team review store](../guides/team-and-ci.md) extends that reuse to teammates and CI. It looks up the key within the team, not within a Git repository.

## Completed result reuse and `--force` {#completed-result-reuse}

- **Latest record wins (and live execution joining)**: completed `GREEN` and `RED` eval executions (never `ERROR` or cancelled evals) are stored under their reuse key if the final check detects no input changes (even if the enclosing Run is later cancelled; see [Speculation](runs.md#speculation) for how a speculative result cached before its upstream gates resolve is withdrawn from reuse if an upstream gate fails). The team store keeps only the last record published for a key, ordered by the store's `publishedAt`, not by the time the eval finished. When comparing matching records, `verify` uses the store's publication time for shared records and the completion time for local-only results. When no completed result exists yet, a non-forced Run can join an already running `runtime` or `agent` execution with the same reuse key and effective profile in the same state directory instead of starting a duplicate execution.
- **Inspecting what changed**: when an eval with a reuse key has no current reusable result and a prior locally cached execution exists for both the same qualified eval ID and the same eval criteria, `artifactize status` compares current fingerprints against that latest record and reports which inputs or target files changed (naming individual files when comparable file-level artifactsum records exist, or reporting a changed fingerprint for script-based fingerprints).
- **Forcing re-evaluation (`--force`)**: `artifactize verify SELECTOR --force` bypasses local cache reuse and live execution joining only for the explicitly selected executable evals (and selected Artifacts' parts, never dependencies), and skips team store lookups for the entire Run. It still caches newly completed `GREEN` or `RED` results and can publish them to the team store.
