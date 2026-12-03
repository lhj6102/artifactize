# Spec: Provider

The base both stacks build on. Everything depends on it, so it holds only what both stacks
need.

Packages: `foundation` is `artifactize-foundation`; `provider` is `artifactize-provider`.

## Boundary

- **PRV-DEPENDS**: of the workspace's crates, `provider` depends only on `foundation`.

## Guarantees: provider

- **PRV-OWNS**: `provider` owns credentials (API keys, and the Codex CLI's own sign-in read from and refreshed in that CLI's store) and the storage of API keys, the direct HTTP clients for LLM providers, the model catalog, the agent catalog, the inventory of managed secrets with scrubbing, and one tool-calling turn driver.
- **PRV-AGENT-CATALOG**: the agent catalog is one list both stacks read: each coding-agent CLI with its program, the commands of its own sign-in and self-update where supported, how its Chat runs over ACP (natively or through a built-in adapter) and how its Review runs (a reviewer harness, or why it has none), and each API provider. It is static data.
- **PRV-NO-PROCESS**: `provider` never starts an agent CLI. Its model catalog comes from the providers' own endpoints or from static data, and its agent catalog is static data.
- **PRV-NO-DOMAIN**: `provider` knows no ACP, Chat session, `.artf` or Verify scheduling concept.
- **PRV-TOOLS-INJECTED**: the turn driver runs only the tools its caller supplies. Which tools exist, who may run them and what they may touch is the caller's policy.
- **PRV-CREDENTIAL-USE**: a managed credential is sent only to the provider endpoint it belongs to.
- **PRV-WITHHELD**: a managed credential leaves `provider` only in a request to the endpoint it belongs to, or when a caller asks for that credential by name. The turn driver never places one in a tool's arguments.
- **PRV-SCRUB**: scrubbing a text removes every managed secret value from it, including a value replaced while the text was being produced. A value shorter than 8 characters cannot be told apart from ordinary text and is not treated as a secret. A secret appears in a text when its value, or an escaped spelling of it in that text's own syntax (such as a JSON or URL escape), appears there; other encodings of it, such as Base64, are outside this guarantee.

## Review invariants

- **PRV-NO-LEAK**: no code path writes a managed secret to a log, an error, a diagnostic, a transcript or an event.
