# Spec: foundation and provider

The base both stacks build on. Everything depends on it, so it holds only what both stacks
need. Shape of its evals: [eval-graph.md](eval-graph.md).

Packages: `foundation` is `artifactize-foundation`; `provider` is `artifactize-provider`.

## Boundary

- **FND-DEPENDS**: `foundation` depends on no other workspace crate.
- **PRV-DEPENDS**: of the workspace's crates, `provider` depends only on `foundation`.

## Guarantees: foundation

- **FND-NO-DOMAIN**: `foundation` knows no LLM, ACP, `.artf`, Chat or Verify concept.
- **FND-SPAWN**: a spawn runs the executable the caller resolved, in the working directory and with the environment the caller gave, and nothing else. An ordinary spawn does not require that the executable or its path be protected from other users.
- **FND-PROBE**: the isolation probe gives a working directory that is empty, private to the current user and outside every workspace, and removes it afterwards.
- **FND-PRIVATE**: a private file or directory is readable and writable only by the current operating-system user, on every supported system.
- **FND-PATHS**: one path names one place: two spellings of the same location normalize to the same value on every supported system.

## Guarantees: provider

- **PRV-OWNS**: `provider` owns credentials (API keys and OAuth sign-ins) and their storage, the direct HTTP clients for LLM providers, the model catalog, the inventory of managed secrets with scrubbing, and one tool-calling turn driver.
- **PRV-NO-PROCESS**: `provider` never starts an agent CLI. Its model catalog comes from the providers' own endpoints or from static data.
- **PRV-NO-DOMAIN**: `provider` knows no ACP, Chat session, `.artf` or Verify scheduling concept.
- **PRV-TOOLS-INJECTED**: the turn driver runs only the tools its caller supplies. Which tools exist, who may run them and what they may touch is the caller's policy.
- **PRV-CREDENTIAL-USE**: a managed credential is sent only to the provider endpoint it belongs to.
- **PRV-WITHHELD**: a managed credential leaves `provider` only in a request to the endpoint it belongs to, or when a caller asks for that credential by name. The turn driver never places one in a tool's arguments.
- **PRV-SCRUB**: scrubbing a text removes every managed secret value from it, including a value replaced while the text was being produced. A value shorter than 8 characters cannot be told apart from ordinary text and is not treated as a secret. A secret appears in a text when its value, or an escaped spelling of it in that text's own syntax (such as a JSON or URL escape), appears there; other encodings of it, such as Base64, are outside this guarantee.

## Review invariants

- **FND-ADMISSION**: `foundation` holds only operating-system primitives that both stacks use: resolving and spawning executables, binding verified images, the isolation probe, private files and directories, and path normalization. A primitive only one stack uses lives in that stack.
- **FND-SPAWN-IDENTITY**: when a caller verifies an executable before spawning it (for consent or by digest), then between that verification and the spawn neither another operating-system user nor a change to the verified file's content can put a different file in its place. A process of the same user that replaces the path is outside this guarantee. So is a descriptor another user opened for writing while the file was still writable to them.
- **PRV-NO-LEAK**: no code path writes a managed secret to a log, an error, a diagnostic, a transcript or an event.
