# Spec: Verify library

What a surface that links `artifactize-engine` relies on. Consumed by the command line, the
MCP server and the desktop app. Part of [the Verify engine spec](engine.md).

## Guarantees

- **LIB-OWNS-FLOWS**: the library owns every Verify and Review flow and its storage: reading declarations and the graph, predicting what a verify would do, submitting, observing and cancelling Runs, requests and their logs, claiming and submitting Human reviews, settings and limits, and the team review store.
- **LIB-ONE-RESULT**: the same operation gives the same result from the command line, the MCP server and a direct call to the library.
- **LIB-FOLLOW**: a surface follows a Run, a waiting review or a worktree's current state as it changes, through the library.
- **LIB-RUN-REFERENCE**: a Run reference from the command line, the MCP server or the library opens the same Run through any of them on the same state directory.

## Review invariants

- **LIB-SURFACES-CALL**: a surface calls these flows. It never implements one again and never reads or writes Verify state itself.
