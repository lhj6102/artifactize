# Spec: ACP adapter

The one layer that speaks the Agent Client Protocol to coding-agent CLIs, and the gate that
decides whether such a CLI may run in a workspace.

Packages: `acp` is `artifactize-acp`.

## Boundary

- **ACP-DEPENDS**: of the workspace's crates, `acp` depends only on `foundation` and `provider`.

## Guarantees

- **ACP-OWNS**: `acp` owns the ACP v1 wire, Workspace Trust, the Chat side of the agent catalog (the built-in agents of the provider's catalog, Registry installs and custom agents) with its probes, each agent CLI's own sign-in (its status, signing in and signing out, through the CLI's own commands), each built-in CLI's own updater when available, the built-in bridges for CLIs without ACP, the pinned installs of Registry agents, model discovery, and the redaction of what crosses its edge.
- **ACP-NO-DOMAIN**: `acp` knows no `.artf`, Run, Verify state, Chat store or desktop concept.
- **ACP-TYPED-EDGE**: a caller receives typed conversation events. No raw ACP message and no unparsed JSON crosses the API, and protocol quirks stay inside. An RPC failure retains its code and recognized startup, authentication or runtime data in redacted, bounded fields.
- **ACP-ORDER**: events reach the caller in the order the agent sent them, and a turn's end is reported after everything the agent sent before it. A stop drains the active prompt's final updates within the cancellation grace period without admitting new permission requests.
- **ACP-TOOL-CONTENT**: a caller receives what an agent reports about a tool call, in a live turn and in a loaded session's history: its content whole and in the agent's order (text, images, audio, resources, links, every diff, and the terminal its output goes to), an update that clears that content told apart from one that leaves it, an update for a call the agent never announced, a running command's output as it is written and how the command ended, and, with a permission request, the tool call it is about and what the agent shows of it.
- **ACP-TRUST**: no agent process starts or is reused in a workspace before the user consented to that agent, that trust scope and that executable. An executable whose content changed asks again.
- **ACP-BUILT-IN-CHAT**: a built-in agent that lacks its own ACP mode runs Chat through an adapter shipped in artifactize, which drives the installed CLI under its own sign-in. It never installs or starts a separate ACP adapter. A completed Claude reply carried only in its result or a local command’s output reaches the caller once, without repeating a streamed answer.
- **ACP-PI-PLUGINS**: the bundled Pi bridge supplies admitted MCP servers to Pi's built-in MCP support through a private, process-scoped extension. The extension is not taken from the worktree or installed into Pi's configuration. A session requested with MCP servers reports that Chat plugins are unavailable if Pi does not load the integration.
- **ACP-SAVED-SESSIONS**: the adapter exposes typed ACP `session/list`, `session/load`, `session/resume` and `session/close`. Listing is scoped to the admitted working directory and returns bounded pages. The working directory a listed session carries is the agent's own report: it only narrows which saved sessions are listed or opened and decides no permission (ACP-SELF-REPORT), because loading or resuming any session runs in the admitted working directory under that workspace's trust. Loading returns bounded, redacted history in conversation order, without granting permissions, and reports omitted history. Bundled loads read a fixed view of the active saved conversation without resuming or changing it. Continuing uses `session/resume` without replay: Claude forks when a live CLI owns the requested session, Codex attaches through the shared local app server when it is available, and pi reopens its saved session. The adapter requests close when the agent advertises it and bounds how long it waits. No bridge installs hooks or imports Workspace Trust from a CLI.
- **ACP-CODEX-MODES**: the built-in Codex bridge offers Read-only, Workspace access, Auto review and Full access, plus allowed user-defined profiles listed by Codex for the admitted working directory. It initially selects the active profile if offered, otherwise Auto review. A new thread gets the initial mode’s approval and sandbox settings. When resuming an idle thread, the bridge lets Codex restore a saved profile when one could be offered; if none is active and offered, it sets Auto review. Replaying history and attaching to an already active thread do not change its settings. Each turn gets the selected mode’s settings. Read-only and Workspace access ask the user for approval; Auto review uses Codex’s automatic reviewer in the workspace-write sandbox; Full access runs unsandboxed without approval. Profile modes use Codex’s configured approval policy and reviewer (defaulting to on-request and user) and apply the native profile instead of a legacy sandbox override. An unavailable mode cannot be selected. The active profile Codex reports is the CLI's own configuration, not a permission the agent grants itself (ACP-SELF-REPORT): it is adopted only when it is one of the allowed profiles offered for the admitted working directory, which the user could select anyway, and otherwise Auto review applies. Isolated model probes do not select a mode for a workspace session.
- **ACP-UPDATE-ISOLATED**: an installed built-in CLI with its own updater is updated with that command from an isolated directory. The reported installed version is read again after the update; the CLI is never updated from a workspace or through a command supplied by it.
- **ACP-PRESET-OUTSIDE**: a built-in agent preset never runs an executable that lies inside the workspace.
- **ACP-NO-REPO-CONFIG**: an agent's command, arguments and environment never come from a file committed to the repository.
- **ACP-PROBES-ISOLATED**: status, version and model probes run only in the isolation probe's directory, never in a workspace.
- **ACP-WORKSPACE-SPAWN**: an agent spawned for a workspace works in that workspace's directory with its own native tools, and its `PATH` holds no relative entry.
- **ACP-REDACTED**: no declared secret appears in an event, an error or stored output, and output is bounded.

## Review invariants

- **ACP-TRUST-IDENTITY**: the executable the user consented to is the executable that runs, for a fresh start and for a reused process: neither another operating-system user nor a change to the consented files can put different code in its place.
- **ACP-CONFIG-SOURCES**: every source the host builds an agent's launch configuration (command, arguments, environment) from is outside the repository. What the agent itself reads once it runs in the workspace is the agent's own (ACP-WORKSPACE-SPAWN).
- **ACP-SELF-REPORT**: nothing an agent reports about itself, such as a tool call's kind or locations, decides a permission or a security check.
