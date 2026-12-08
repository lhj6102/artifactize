# Team Review Store and CI

Sign in with GitHub and create or join an Artifactize team to share review results with your teammates and CI. There is no server to set up. An Artifactize team is separate from any GitHub organization. The store keeps one record per team and [reuse key](../concepts/reuse.md#the-reuse-key), so matching results can be reused across repositories in that team. Each machine still has its own local Runs and cache.

## 1. Sign in and choose a team {#sign-in-and-choose-a-team}

Run `artifactize remote login`. Artifactize prints a one-time code and opens GitHub's device page. Enter the code there and authorize Artifactize. Or go to **Settings → Team store** in the desktop app and choose **Sign in with GitHub**.

Create a team and generate an invite for a teammate:

```sh
artifactize remote team create "Example Team"
artifactize remote team invite
```

An invite can be used once within seven days. Your teammate signs in and runs `artifactize remote team join CODE` with that invite code. Creating or joining a team selects it automatically. If you belong to just one team, Artifactize uses it without a separate selection. If you belong to multiple teams and none is selected, you stay signed in but do not share or look up results until you select one.

```sh
artifactize remote team list
artifactize remote team use "Example Team"
artifactize remote status
```

You can also select a team by its ID. In the desktop app, choose **Create team**, **Join team**, or select one of your teams from the list in **Team store**. Use **Sign out** or `artifactize remote logout` to revoke the current session and remove it from this machine. Sign-in and team selection are local settings, not `.artf` declarations.

## 2. Share results {#share-results}

`verify` looks up matching verdicts in the selected team and publishes new `GREEN` or `RED` verdicts that have reuse keys. Human sign-offs submitted by signed-in team members can also be shared. If a matching sign-off is published elsewhere while a non-forced Run is waiting, it can settle that Run's waiting request without a CLI watcher. There are no review claims across machines.

- **`summary` (default):** shares the verdict and issues (including those on a `GREEN` Agent review), reuse key, fingerprints, declared profile, declared runtime `command` and `args`, digests for declared tool and session `execution_paths`, token usage, producer and reviewer names, and Agent session reference. It leaves out the local checkout path and captured runtime output. Neither share level uploads the full Agent conversation transcript.
- **`full`:** also shares the saved execution, including the local checkout path and captured `stdout` and `stderr`. Choose `full` before signing in on desktop, or use `artifactize remote login --share full`. Review what you share: even a summary can contain sensitive text from commands, arguments, or issues. See the [CLI reference](../reference/cli-and-mcp.md#remote-sharing) for record fields.

The store does not label records with the Git remote URL or any other repository identifier. The most recently **published** record for a key wins, even if its eval completed earlier. A record expires after 90 days without a read or write. See [Completed result reuse](../concepts/reuse.md#completed-result-reuse) for local comparison and `--force`.

To share results you already have locally, run `artifactize remote push --dry-run` to preview what would be uploaded, then `artifactize remote push`. Push considers the latest locally produced `GREEN` or `RED` verdict per reuse key across your state directory, and does not re-upload records mirrored from the team store.

If the store is unreachable, times out, or returns HTTP 5xx, verification warns and continues locally. Use `verify --wait` to see the warning. An authentication or permission failure (401 or 403), TLS failure, or invalid configuration stops the Run with `ERROR` (exit `2` with `verify --wait` or `run show RUN_ID --wait`). Check your session or CI token and team membership. The store reports lost access to a team as an error, not a cache miss.

## 3. Configure CI (`--reuse-only agent,human`) {#ci}

Have an owner of the selected team issue a **`read`** token. Add it to your CI secrets when it is printed: you will not be able to see it again.

```sh
artifactize remote token add ci --scopes read
```

```yaml
# Inside .github/workflows/ci.yml jobs.<job>.steps:
- run: artifactize verify --all --wait --reuse-only agent,human
  env:
    ARTIFACTIZE_REMOTE_TOKEN: ${{ secrets.ARTIFACTIZE_READ_TOKEN }}
```

A CI token already belongs to a team; no team selection or GitHub sign-in is needed in CI. The default endpoint is `https://api.artifactize.dev`. `ARTIFACTIZE_REMOTE=off` disables syncing, and `ARTIFACTIZE_REMOTE_SHARE` overrides the share level. These are environment settings, not project settings.

With `--reuse-only agent,human`, CI can run `runtime` checks (or reuse them) but only reuses `agent` and `human` verdicts from the team or local cache; it does not call an LLM or request a Human sign-off. If an eval reaches its reuse check and has no matching verdict (for example, a sign-off is pending or files changed after the review), it stays `STALE` and dependents gated on it do not run. If no higher-priority outcome applies, the Run is `INCOMPLETE` (exit `4`; see [Run outcomes](../concepts/runs.md#sign-offs-and-the-end-of-a-run)).

To let a CI job publish results as well, issue a token with `--scopes read,publish`. CI tokens cannot publish Human sign-offs, even with `publish`.

## Manage access and records {#manage-access-and-records}

Run `artifactize remote team members` to see who has access and `artifactize remote team leave` to leave the selected team. Owners can issue invites, change roles, remove members, delete records, and manage CI tokens. Removing a member or revoking a token does not remove their published results unless the owner also chooses to delete those results (`--purge` in the CLI). A team must keep at least one owner. Deleting the team also deletes its records and invalidates its invites and tokens. See [CLI commands](../reference/cli-and-mcp.md#command-reference) for the complete list.
