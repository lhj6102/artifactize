# Spec: Verify library

What a surface that links `artifactize-engine` relies on. Consumed by the command line, the
MCP server and the desktop app. Part of [the Verify engine spec](engine.md).

## Guarantees

- **LIB-OWNS-FLOWS**: the library owns every Verify and Review flow and its storage: reading declarations and the graph, predicting what a verify would do, submitting, observing and cancelling Runs, requests and their logs, claiming and submitting Human reviews, settings and limits, and the team review store.
- **LIB-ONE-RESULT**: the same operation gives the same result from the command line, the MCP server and a direct call to the library.
- **LIB-FOLLOW**: a surface follows a Run, a waiting review or a worktree's current state as it changes, through the library.
- **LIB-RUN-SUMMARY**: the library summarizes a Run's state, resolved profile variables and request counts by status. It lists RED, ERROR other than SUPERSEDED, and BLOCKED requests with blocker details, plus pending sign-offs (with their WAITING_HUMAN or DEFERRED status) and recorded unmet obligations at settlement. A DEFERRED sign-off is for handoff, never a reason for an agent to keep waiting.
- **LIB-WAIT-FOR-ACTION**: the library can observe a Run until a request fails, the Run settles or the scheduler has no runnable machine work left (including when only sign-offs remain). It returns the summary of the observed state. A bounded observer returns the latest summary on expiry; cancelling an observer never cancels the Run.
- **LIB-RUN-REFERENCE**: a Run reference from the command line, the MCP server or the library opens the same Run through any of them on the same state directory.

## Review invariants

- **LIB-SURFACES-CALL**: a surface calls these flows. It never implements one again and never reads or writes Verify state itself.
