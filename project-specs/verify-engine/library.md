# Spec: Verify library

What a surface that links `artifactize-engine` relies on. Consumed by the command line, the
MCP server, desktop app and local browser server. The browser seam is the loopback origin
returned by `web::ensure`: its pages, HTTP commands and server-sent events. Part of
[the Verify engine spec](engine.md).

## Guarantees

- **LIB-OWNS-FLOWS**: the library owns every Verify and Review flow and its storage: reading declarations and the graph, predicting what a verify would do, submitting, observing and cancelling Runs, requests and their logs, claiming and submitting Human reviews, settings and limits, and the team review store.
- **LIB-ONE-RESULT**: the same operation gives the same result from the command line, the MCP server and a direct call to the library.
- **LIB-FOLLOW**: a surface follows a Run, a waiting review or a worktree's current state as it changes, through the library.
- **LIB-RUN-SUMMARY**: the library summarizes a Run's state, resolved profile variables and request counts by status. It lists RED, ERROR other than SUPERSEDED, and BLOCKED requests with blocker details, plus pending sign-offs (with their WAITING_HUMAN or DEFERRED status) and recorded unmet obligations at settlement. A DEFERRED sign-off is for handoff, never a reason for an agent to keep waiting.
- **LIB-WAIT-FOR-ACTION**: the library can observe a Run until a request fails, the Run settles or the scheduler has no runnable machine work left (including when only sign-offs remain). It returns the summary of the observed state. A bounded observer returns the latest summary on expiry; cancelling an observer never cancels the Run.
- **LIB-RUN-REFERENCE**: a Run reference from the command line, the MCP server or the library opens the same Run through any of them on the same state directory.
- **LIB-WEB-ACCESS**: a loopback link opens its Run or review directly in any browser on the computer, with no pairing code, sign-in, trust prompt or earlier session. Every local client that reaches the port is trusted alike. A page from another site or origin can neither read nor act: every request needs the server's own Host, so a rebound DNS name is refused; a command is a JSON POST from the server's own Origin with the Artifactize header; event streams and plugin pages answer same-origin requests only; and no GET claims, runs a tool, saves or submits.
- **LIB-WEB-REVIEW**: the browser can open a Run's graph and its sign-off by their existing IDs, read the criteria, target and tool actions without claiming, running a tool or submitting, and explicitly claim, save issues and a verdict, and submit the draft. Other surfaces see the same claim, draft and result.
- **LIB-WEB-TOOLS**: the browser chooses a Human tool by name, never a command or arguments. A review tool requires the reviewer's claim and admission for that request. A launch starts the declared program locally; output reaches the page as it is printed. A viewer can read the Artifact's files, not unrelated files. Plugin pages run in a sandbox without the host page's origin.

## Review invariants

- **LIB-SURFACES-CALL**: a surface calls these flows. It never implements one again and never reads or writes Verify state itself. The browser uses the same local Human tool flow, including opening targets in their default applications. It hands graphs and viewers to browser pages instead of desktop windows.
