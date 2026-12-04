# Spec: Chat client seam

What a client of the Chat daemon relies on. Consumed by `chat-cli` and the desktop app. Part
of [the Chat daemon spec](daemon.md).

## Boundary

- **CC-ONE-SEAM**: `chat-cli` and the desktop app reach the daemon only through the client seam (`artifactize-chat-client`).

## Guarantees

- **CC-OPERATIONS**: a client lists projects and sessions, creates, moves and removes a session, chooses its target, sends a message (with images, files and links to an agent that accepts them), stops a turn, answers a permission request and reads a conversation. It also lists the agents with their sign-in and what they can run, signs an agent in and out through its own CLI, updates an installed CLI through its own updater, never through an executable found inside the workspace it names, and gets the refreshed version, and installs a Registry agent at a pinned version. It can also list and open recent agent-owned conversations in a workspace; once opened they are ordinary Chat sessions, with a notice if their replay was truncated.
- **CC-ATTACH**: a client that attaches to a session at any time receives the whole conversation so far, then every change as it happens, in order.
- **CC-AGENT-MODES**: the session view returns the modes and current selection reported by its agent, keeping the last reported options available between turns for that agent and checkout. A client chooses an offered mode as part of the session target, and that selection applies to subsequent turns. Chat does not substitute its own permission presets.
- **CC-MANY-CLIENTS**: several clients attached to one session see the same conversation and the same turn state.
- **CC-TYPED**: a conversation is typed items: messages with what was attached to them and the images, resources and links an agent's message carried, tool calls with what the agent reported about them (text, media, resources, links, diffs and a command's output and exit code), plans, permission requests with the tool call they are about, Tasks with their links, and how each turn ended (completed, stopped, interrupted or failed).
- **CC-REMOTE-SAME**: a client behaves the same against a local daemon and one reached over SSH.
- **CC-CLI**: `chat-cli` offers `ls`, `run`, `attach`, `send` and `logs`, each against the local daemon or `--host ssh://…`.
