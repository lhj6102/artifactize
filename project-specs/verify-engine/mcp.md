# Spec: Verify MCP server

The seam every coding agent uses, the bundled Chat included. Consumed by the skills, the
agent-plugin documentation, MCP hosts and the desktop app. Part of
[the Verify engine spec](engine.md).

## Guarantees

- **MCP-STANDARD**: `artifactize mcp` is a standard MCP server over stdio, and the only MCP path into Verify.
- **MCP-PROJECT**: a call resolves its project from, in order, its `project` argument, the server's `--repo`, the host's first root, and the server's working directory. A verify keeps the project it was admitted with whatever the host's roots become later.
- **MCP-VERIFY-TOOLS**: verification is three tools. `verify` submits a Run and returns its Run reference at once. `run_show` reads a Run, and on request waits a bounded time for it to change or settle. `run_cancel` requests cancellation of a Run. Every other tool stays as released.
- **MCP-RUN-OWNED**: a Run belongs to Artifactize, not to the MCP connection or to a Task. It continues when the host disconnects, and any host of the same project can read it by its reference.
- **MCP-RETRY**: a `verify` repeated with the same request key in the same project returns the same Run. The same key with different arguments is refused.
- **MCP-TASK**: to a host that declares the MCP Tasks extension (2026-07-28), `verify` returns a Task; to any other host it returns an ordinary result. Both carry the Run reference from the start and lead to the same Run.
- **MCP-TASK-OUTCOME**: the Task is `completed` when its Run settles, whatever the outcome (`GREEN`, `RED`, `YELLOW`, `INCOMPLETE` or `ERROR`), and its result carries that outcome and the Run reference. It is `failed` only for a JSON-RPC error and `cancelled` only when the Task itself was cancelled.
- **MCP-TASK-CANCEL**: cancelling a Task ends that Task and never cancels a Run.
- **MCP-SIGNOFFS**: a Human sign-off is never asked through MCP. A Task is never `input_required`, and a Run that ends `YELLOW` reports the waiting sign-offs for a person to answer in Review.
- **MCP-RUN-RESOURCE**: a Run link (`artifactize:run/<id>`) a tool returns can be read with `resources/read` by any host of the same project. It reads the same JSON as `run_show` without waiting. An unknown Run or any other URI is an invalid-params error.
- **MCP-OUTPUT-SCHEMA**: each tool declares a title and the schema its structured result conforms to. A result marked `isError` carries `{code, message}` instead.
- **MCP-READ-ONLY**: a server started with `--read-only` lists and accepts only the tools marked read-only. None of them submits or cancels a Run, adds or removes a plugin, or runs a command the project declares.
- **MCP-CONFINE**: a server started with `--confine` and `--repo` accepts a `project` argument only when it is the `--repo` folder or inside it, compared after resolving symbolic links, and refuses any other with a message naming that folder. Without `--repo`, `--confine` is refused at start. `--read-only` and `--confine` are off unless given.
- **MCP-SCRUBBED**: no result, error or log this server returns contains a managed secret.
