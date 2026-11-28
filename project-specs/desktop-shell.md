# Spec: desktop shell

One app for Chat, Verify and Review. It is the only place the two stacks meet, and it joins
them at the surface only. Its journeys and design stay in the app's own owner-approved
documents; this spec states how the app is joined to the stacks. Shape of its evals:
[eval-graph.md](eval-graph.md).

## Boundary

- **DS-DEPENDS**: of the workspace's crates, the desktop app links the Base, `artifactize-engine` and the Chat client seam. It links neither `chat-daemon` nor `acp`.

## Guarantees

- **DS-ONE-APP**: the app is one product with one design. A person installs one thing and starts nothing else: the app brings both stacks' runtimes with it.
- **DS-VERIFY-BY-LIBRARY**: Verify and Review work through [the Verify library](verify-engine/library.md). The app implements none of its flows again.
- **DS-CHAT-BY-CLIENT**: Chat works through [the Chat client seam](chat-daemon/client.md) only. The app never reads Chat state itself.
- **DS-DEFAULT-PLUGIN**: the app gives Chat the Artifactize MCP server and skills by configuring them as a plugin, the way any plugin is configured.
- **DS-RUN-REFERENCE**: when a conversation item links to an Artifactize Run, the app shows it as a Run reference (its ID, its status as it changes, what failed or waits for a person) that opens the Run in Verify. The app reads that Run through the Verify library.
- **DS-GRAPH-IN-CHAT**: Chat's Graph view shows the session's workspace through the Verify library.
- **DS-OWN-VIEW**: the app maps Verify's review records and Chat's conversations into its own view model. Neither stack's format reaches the interface code.

## Review invariants

- **DS-NO-PRIVATE-KNOWLEDGE**: no app code depends on the internal implementation or the private storage of either stack.
