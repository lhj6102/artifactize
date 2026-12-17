# Spec: Verify MCP server

The seam every coding agent uses, the bundled Chat included. Consumed by the skills, the
agent-plugin documentation, MCP hosts and the desktop app. Part of
[the Verify engine spec](engine.md).

## Guarantees

- **MCP-STANDARD**: `artifactize mcp` is a standard MCP server over stdio, and the only MCP path into Verify.
- **MCP-PROJECT**: a call resolves its project from, in order, its `project` argument, the server's `--repo`, the host's first root, and the server's working directory. A verify keeps the project it was admitted with whatever the host's roots become later.
- **MCP-VERIFY-TOOLS**: verification is three tools. `verify` submits a Run and returns its Run reference at once. `run_show` reads a Run, and on request waits for a change, settlement or something needing action. `run_cancel` requests cancellation of a Run. Every other tool stays as released.
- **MCP-PROFILE-VARIABLES**: `verify` accepts `profile_variables`, a map from declared match variable names to branch strings or `null` (use the default). An omitted variable is read from the submitting server's environment. The map is part of the request key's argument identity; the resolved values are visible on the Run.
- **MCP-RUN-SUMMARY**: `run_show` with `summary: true` returns the engine's action summary through the same bounded JSON paging as the full audit. A continuation never waits. It does not take a caller-defined filter.
- **MCP-WAIT-FOR-ACTION**: `run_show` with `wait_for_action: true` implies `summary: true` and cannot be combined with `seconds`. Without Tasks it waits at most 40 seconds and returns the latest summary even if nothing needs action yet. With Tasks it returns the Run reference at once and the Task completes with the summary when action is needed; cancelling it or disconnecting only stops the observer.
- **MCP-RUN-OWNED**: a Run belongs to Artifactize, not to the MCP connection or to a Task. It continues when the host disconnects, and any host of the same project can read it by its reference.
- **MCP-RETRY**: a `verify` repeated with the same request key in the same project returns the same Run. The same key with different arguments is refused.
- **MCP-TASK**: to a host that declares the MCP Tasks extension (2026-07-28), `verify` returns a Task; to any other host it returns an ordinary result. Both carry the Run reference from the start and lead to the same Run.
- **MCP-TASK-OUTCOME**: the Task is `completed` when its Run settles, whatever the outcome (`GREEN`, `RED`, `YELLOW`, `INCOMPLETE` or `ERROR`), and its result carries that outcome and the Run reference. It is `failed` only for a JSON-RPC error and `cancelled` only when the Task itself was cancelled. The same lifecycle applies to an action wait, except it completes on the action condition rather than settlement alone.
- **MCP-TASK-CANCEL**: cancelling a Task ends that Task and never cancels a Run.
- **MCP-SIGNOFFS**: a Human sign-off is never asked through MCP. A Task is never `input_required`, and a Run that ends `YELLOW` reports the waiting sign-offs for a person to answer in Review.
- **MCP-RUN-RESOURCE**: a `verify`, `run_show` or `run_cancel` result that succeeds carries its Run's link (`artifactize:run/<id>`), so a host shows the Run without reading the tool's output. A Run link can be read with `resources/read` by any host of the same project. It reads the same full audit as `run_show` without waiting. An unknown Run or any other URI is an invalid-params error.
- **MCP-WEB-LINKS**: in addition to the Run resource, `verify`, `run_show` and `run_cancel` provide the local `verify_url` and `review_urls` from [CLI-WEB-LINKS](cli.md). A Task carries them in its initial `_meta` and in its completed result. Each `run_show` page carries them outside the text too. Bounded replies may preview review links; the reassembled summary, full audit, and each `run_list` row include every waiting sign-off. These URLs carry no authorization, and MCP never pairs a browser or runs a Human tool.
- **MCP-OUTPUT-SCHEMA**: each tool declares a title and the schema its structured result conforms to. A result marked `isError` carries `{code, message}` instead.
- **MCP-READ-ONLY**: a server started with `--read-only` lists and accepts only the tools marked read-only. None of them submits or cancels a Run, adds or removes a plugin, or runs a command the project declares.
- **MCP-CONFINE**: a server started with `--confine` and `--repo` accepts a `project` argument only when it is the `--repo` folder or inside it, compared after resolving symbolic links, and refuses any other with a message naming that folder. Without `--repo`, `--confine` is refused at start. `--read-only` and `--confine` are off unless given.
- **MCP-SCRUBBED**: no result, error or log this server returns contains a managed secret.
