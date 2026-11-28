# Spec: Verify engine

Artifactize's core: declarations, the Artifact graph, Runs, reviews and their state. This file
states the stack's boundaries. Its consumer seams are [mcp.md](mcp.md), [library.md](library.md)
and [cli.md](cli.md). Shape of its evals: [../eval-graph.md](../eval-graph.md).

Packages: `verify-harness` is `artifactize-harness`; `artifactize-engine` is `artifactize-core` together with `artifactize-tools`; `artifactize-cli` is `artifactize`; `artifactize-mcp` is `artifactize-mcp`.

## Boundary

- **VE-DEPENDS**: the Verify crates depend only on the Base and on each other, in one direction: `verify-harness`, then `artifactize-engine`, then `artifactize-cli` and `artifactize-mcp`.
- **VE-NO-CHAT**: no Verify crate depends on `acp`, `chat-daemon`, `chat-cli` or the desktop app.

## Guarantees

- **VE-BACKENDS-CLOSED**: the list of eval backends is closed. A backend outside it is rejected in a declaration, in a profile and when a Run admits an eval, so no ACP agent ever executes an eval.
- **VE-TOOLS-FROM-ENGINE**: the engine builds each eval's tools from the declarations and hands them to the harness. The harness knows no `.artf` type.
- **VE-STATE-SHARED**: processes that run the Verify binaries or link the Verify library use one Verify state directory at the same time, safely, with no daemon running.
- **VE-OWN-RECORDS**: review session records are Verify's own format and carry no Chat or ACP event.
- **VE-UNCHANGED**: the split changes no released behaviour of `.artf` projects, Runs, reuse or reviews. The MCP verification tools change as [mcp.md](mcp.md) states.

## Review invariants

- **VE-ENGINE-OWNS**: `artifactize-engine` owns the `.artf` language, the Artifact graph, fingerprints and reuse, Runs and their scheduling, Human review, the team review store and the Verify state directory.
- **VE-HARNESS-OWNS**: `verify-harness` runs Agent evals, through the provider's turn driver or an isolated `claude-agent`. It owns the verdict format, the budgets, format repair and the list of eval backends.
- **VE-NO-CHAT-KNOWLEDGE**: no Verify code names a Chat session, a Chat store, an ACP catalog or Workspace Trust.
