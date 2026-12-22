# Spec: Verify engine

Artifactize's core: declarations, the Artifact graph, Runs, reviews and their state. This file
states the stack's boundaries. Its consumer seams are [mcp.md](mcp.md), [library.md](library.md)
and [cli.md](cli.md).

Packages: `verify-harness` is `artifactize-harness`; `artifactize-engine` is `artifactize-core` together with `artifactize-tools`; `artifactize-cli` is `artifactize`; `artifactize-mcp` is `artifactize-mcp`.

## Boundary

- **VE-DEPENDS**: of the workspace's crates, the Verify crates depend only on the Base and on each other, in one direction: `verify-harness`, then `artifactize-engine`, then `artifactize-cli` and `artifactize-mcp`.
- **VE-NO-CHAT**: no Verify crate depends on `acp`, `chat-daemon`, `chat-cli` or the desktop app.

## Guarantees

- **VE-BACKENDS-CLOSED**: the list of eval backends is closed: the agents of the provider's agent catalog that have a reviewer harness, the API providers and the custom providers. A backend outside it, such as an agent that is Chat only, is rejected in a declaration, in a profile and when a Run admits an eval, so no eval ever runs over ACP.
- **VE-RUN-PROFILES**: a Run resolves profile matches once at admission. A caller can override only the names declared by the project's profiles, and a string override must name one of their branches for that variable. Overrides change only profile matching, not process or tool environments. The Run records the effective match values (including `null` for default), and its worker uses that snapshot. Reuse continues to distinguish the profiles that requested and produced a result, not the way a branch was selected.
- **VE-TOOLS-FROM-ENGINE**: the engine builds each eval's tools from the declarations and hands them to the harness.
- **VE-STATE-SHARED**: one Verify engine process owns a Verify state directory's scheduling, eval queue, and state writes at a time; processes that run the Verify binaries or link the Verify library submit, observe, cancel, and review through that state directory concurrently and safely without store contention, and identical evals across concurrent requests execute once. The engine starts on demand without user setup, survives submitter exit, recovers open Runs if it ends unexpectedly, and stops once no open Runs remain.
- **VE-WEB-LIFETIME**: callers using the same runtime and state directory can start or rediscover the local browser server on demand. It is independent of the Run worker: a link still opens its review after the Run ends YELLOW. A new server for the same state opens the saved review, including its draft.
- **VE-OWN-RECORDS**: review session records are Verify's own format and carry no Chat or ACP event.
- **VE-UNCHANGED**: the split changes no released behaviour of `.artf` projects, Runs, reuse or reviews. The MCP verification tools change as [mcp.md](mcp.md) states, and the command line adds browser links and changes sign-in as [cli.md](cli.md) CLI-RELEASED states.
- **VE-ANTIGRAVITY-WHOLE**: a review by the Antigravity CLI (experimental) ends with a verdict only when the evaluator was offered the eval's tools and got, uncut, all they returned. A tool result longer than the CLI passes on reaches it in parts, which are no further tool runs; a verdict given before it has every part does not count, and the rest is delivered to it before it is asked again. A follow-up can read all of a saved review in parts. The review fails when the CLI did not connect to the tools, cut a result, summarized the conversation or gave no structured verdict. When the review ends, also after a failure or a cancellation, its conversation is deleted from the CLI's store, and then its own transcript directory is removed and nothing else; failing to remove the transcript changes no result.

## Review invariants

- **VE-ENGINE-OWNS**: `artifactize-engine` owns the `.artf` language, the Artifact graph, fingerprints and reuse, Runs and their scheduling, Human review, the team review store and the Verify state directory.
- **VE-WEB-LOCAL**: the runtime serves the shared Verify, Review and viewer UI from the executable, over loopback only, without a desktop app or an internet connection. It owns discovery and idle shutdown; a person never manages or signs in to a server.
- **VE-HARNESS-OWNS**: `verify-harness` runs Agent evals, through the provider's turn driver (the API providers, and Codex with the Codex CLI's own sign-in), an isolated Claude Code under its own sign-in, or an isolated Antigravity CLI under its own sign-in (experimental). It owns the verdict format, the budgets, format repair and the list of eval backends, which it reads from the provider's agent catalog.
- **VE-NO-CHAT-KNOWLEDGE**: no Verify code names a Chat session, a Chat store, an ACP catalog or Workspace Trust.
