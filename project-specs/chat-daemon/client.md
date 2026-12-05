# Spec: Chat client seam

What a client of the Chat daemon relies on. Consumed by `chat-cli` and the desktop app. Part
of [the Chat daemon spec](daemon.md).

## Boundary

- **CC-ONE-SEAM**: `chat-cli` and the desktop app reach the daemon only through the client seam (`artifactize-chat-client`).

## Guarantees

- **CC-OPERATIONS**: a client lists projects and sessions (archived ones only when it asks for them), creates, moves, renames, pins, archives, unarchives and removes a session, chooses its target, sends a message (with images, files and links to an agent that accepts them), stops a turn, answers a permission request, answers or dismisses an agent question and reads a conversation. It also lists the agents with their sign-in and what they can run, signs an agent in and out through its own CLI or signs a Registry or custom agent in with the ACP sign-in it offers, updates an installed CLI through its own updater, never through an executable found inside the workspace it names, and gets the refreshed version, and installs a Registry agent at a pinned version. It can also list and open recent agent-owned conversations in a workspace; once opened they are ordinary Chat sessions, with a notice if their replay was truncated.
- **CC-CATALOGUE**: a client can read each ACP agent's last known model and configuration catalogue. It includes the choices received when opening a session and their reported updates, survives a daemon restart, and can be read without starting an agent. A client can create a session with the branch's latest saved target (or a known default, or none) without waiting for provider discovery or an agent launch.
- **CC-ATTACH**: a client that attaches to a session at any time receives the whole conversation so far, then every change as it happens, in order.
- **CC-AGENT-MODES**: the session view returns the modes, options and current selection reported by its agent, with grouped values and on/off options as the agent describes them, keeping the last reported options available between turns for that agent and checkout. A client chooses an offered mode as part of the session target, and that selection applies to subsequent turns. Chat does not substitute its own permission presets.
- **CC-AGENT-STATE**: a client can request preparation of an unsent session, so commands the agent advertises when opening a session can reach the view without the client sending a first message. The session view also returns the commands and the context usage its agent last reported, kept current while the agent waits between turns, and a title the agent sets names the session unless a client named it; a session whose name is cleared is named by its agent's title again.
- **CC-ARCHIVE**: archiving a session closes its agent's session and ends the agent's process, one prepared before its first message included, and no preparation starts an agent for it while it is archived; an archived session takes no turn until it is unarchived, and its next turn then continues the agent's session as a turn after a daemon restart does, loading it again. Removing a session removes it from Chat only: ACP has no way to delete the agent's own record of it.
- **CC-COMMANDS**: a message that is a slash command (`/name`, then what it takes) reaches the agent as typed. What Chat adds to a session's first message goes with its next ordinary message instead.
- **CC-MANY-CLIENTS**: several clients attached to one session see the same conversation and the same turn state.
- **CC-TYPED**: a conversation is typed items: messages with what was attached to them and the images, resources and links an agent's message carried, tool calls with what the agent reported about them (text, media, resources, links, diffs and a command's output and exit code), plans, permission requests with the tool call they are about, agent questions and their status, Tasks with their links, and how each turn ended (completed, stopped, interrupted or failed). Successful tool-only turns are completed. A failed turn explains whether the agent refused, hit a specific limit or reported another error.
- **CC-REMOTE-SAME**: a client behaves the same against a local daemon and one reached over SSH.
- **CC-CLI**: `chat-cli` offers `ls`, `run`, `attach`, `send` and `logs`, each against the local daemon or `--host ssh://…`.
