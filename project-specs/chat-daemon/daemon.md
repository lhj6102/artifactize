# Spec: Chat daemon

One long-lived process per user that owns every Chat session. Clients come and go; the daemon
keeps the work running. Its client seam is [client.md](client.md).

Packages: `chat-daemon` is `artifactize-chat`; the client seam is `artifactize-chat-client`; `chat-cli` is `artifactize-chat-cli`.

## Boundary

- **CD-DEPENDS**: of the workspace's crates, `chat-daemon` depends only on `foundation`, `provider` and `acp`. `chat-cli` depends only on the Base and the client seam.
- **CD-NO-VERIFY**: no Chat crate depends on a Verify crate or on the desktop app.

## Guarantees: ownership

- **CD-SINGLE-OWNER**: one daemon owns a Chat state directory: its sessions, conversations, permissions and warm agent processes. A second daemon on the same directory does not start.
- **CD-OWN-STORE**: Chat state is separate from the Verify state directory, and only the daemon reads or writes it.
- **CD-SURVIVES-CLIENTS**: a session and its running turn continue when every client disconnects.
- **CD-LIFECYCLE**: the user never starts, stops or configures the daemon. It starts when a client needs it and never stops while a turn runs.
- **CD-VERSIONS**: a client and a daemon of different versions either work together or the client says which side must be updated. An update loses no session and no conversation.
- **CD-RECOVERY**: after the daemon ends unexpectedly and starts again, a turn that was running is marked interrupted with what it did so far kept, and is never resumed or sent again by itself. No agent process from before keeps running.
- **CD-PERMISSION-ONCE**: a permission request is answered at most once, by whichever client answers first. Stopping a turn cancels its open requests and does not admit new ones. The conversation keeps final updates the agent sends before it settles, within the adapter's cancellation window. An answer to a request from before a restart is refused.
- **CD-QUESTION-ONCE**: a live agent question is answered or dismissed once, by whichever client responds first. Stop, a request withdrawn by the agent, and an interrupted turn close the unanswered question. Chat retains the question and its status, not the response submitted through the question card.

## Guarantees: access

- **CD-LOCAL-ONLY-USER**: the daemon's local endpoint is reachable only by the operating-system user that owns it.
- **CD-SSH**: a remote daemon is reached through SSH as the account SSH authenticated, at that account's own local endpoint. The daemon has no accounts of its own and listens on no network port.
- **CD-SESSION-WORKSPACE**: a session is bound to one workspace. Its agent and its tools act in that workspace, and moving the session takes effect from its next turn.

## Guarantees: agents and plugins

- **CD-TARGETS**: a session runs on an ACP agent through `acp`, or on a direct provider model through the provider's turn driver with the daemon's own workspace tools. Both produce one conversation model.
- **CD-AGENT-SESSIONS**: the daemon lists recent conversations from agents that advertise ACP list and load in a worktree that has explicit Workspace Trust. A listed conversation is named by the daemon, never by the agent's own session identifier. Opening one loads its saved history into the common conversation model and says if only part could be shown. Continuing uses the agent’s session. The daemon has no per-agent history reader.
- **CD-TOOL-REPORTS**: a conversation keeps what an ACP agent reported about each tool call, in a live turn and in an agent conversation that was opened: its content in the agent's order with every diff, a running command's output as it is written and its exit code, a result the agent cleared, and a call it reported on without announcing it. A permission request shows the tool call it is about, with what the agent showed of that call.
- **CD-ATTACHMENTS**: a message to an ACP agent can carry the images, files and links the agent accepts (ACP-PROMPT-CONTENT), within the same bounds; they are kept with the message, and a conversation shows them, and the images, resources and links an agent's messages carry, in a live turn, when it is read again and in an agent conversation that was opened, where two messages the agent told apart stay apart. A file's text is scrubbed before it is sent or stored. An ACP peer without embedded-context support receives a text resource as plain text identifying the source, but it does not receive an unsupported binary attachment. An attachment holding a managed secret that cannot be scrubbed is refused before anything is recorded. A message to a direct provider model carries text only. A daemon that cannot take attachments never receives them: the client refuses to send it a message that carries any (CD-VERSIONS).
- **CD-AGENT-UPDATE**: an explicitly requested built-in CLI update waits for that agent’s running Chat turns to finish. No new turn for that agent starts while its updater runs; other agents are independent.
- **CD-PLUGINS**: plugins (MCP servers and skills) are configured in one way, the same for Artifactize's and for anyone else's, and a configured plugin is available to every session whichever target runs it. Pi uses the same turn-scoped daemon relay as other ACP agents and requires Pi's built-in MCP extension; if it is unavailable, Chat reports why rather than running the turn without plugins.
- **CD-PREPARED-CHAT**: the daemon can prepare an unsent Chat by opening an ACP session in its trusted workspace without recording or sending a prompt. It does not start an agent without Workspace Trust, and preparation does not admit tool calls. The first prompt reuses a still-valid prepared session directly, without opening or loading another session. Idle unused agents are retired within a bounded time, and revoking Trust or closing the session retires the prepared agent. Closing cannot leave a pending preparation published on the closed session.
- **CD-NO-ARTIFACTIZE**: the daemon knows no `.artf`, Run or Verify state, and has no code path for one particular MCP server.
- **CD-TASKS**: a tool call that a server turns into an MCP Task shows in the conversation with its status as it changes and the links the server gave. The Task is followed to its end across client disconnects and daemon restarts, and its result reaches the agent.
- **CD-LINKS-OPAQUE**: the daemon stores and relays links a tool returns without interpreting them.
- **CD-SCRUBBED**: no managed secret appears in a conversation, an event or a log, and none is handed to an agent or a plugin unless the user configured exactly that.

## Review invariants

- **CD-OWNERSHIP-EXCLUSIVE**: taking and releasing ownership of the state directory leaves no moment with two owners or with a stale owner that still writes.
- **CD-CALLER-BOUND**: every request on a session, including a permission answer, is checked against the caller the transport authenticated.
