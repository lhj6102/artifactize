# Spec: Verify command line

What a person, a script or a CI job relies on from `artifactize`. Consumed by the
documentation and the skills. Part of [the Verify engine spec](engine.md).

## Guarantees

- **CLI-SUBMIT**: `verify` submits a Run, prints its Run ID and exits `0` once the Run is accepted. `--wait` and `--watch` observe the Run; stopping the observation never cancels it.
- **CLI-CANCEL**: only `run cancel` cancels a Run.
- **CLI-OUTCOME**: a command that waits for a Run exits with the Run's outcome: `0` `GREEN`, `1` `RED`, `2` `ERROR`, `4` `INCOMPLETE`, `5` `YELLOW`. An observation that times out exits `3`, and one interrupted from the keyboard exits `130`.
- **CLI-JSON**: every command that reports state can print it as JSON, and the MCP inspection tools return that same JSON.
- **CLI-OWN-STACK**: `artifactize` has commands for Verify and Review only. Its diagnostics report on the Verify stack only.
- **CLI-RELEASED**: the commands, flags, defaults and outputs are the released ones; [engine.md](engine.md) VE-UNCHANGED covers them. One change: `artifactize` keeps no sign-in of its own, so it has no `login` or `logout`. An agent signs in through its own CLI (`claude auth login`, `codex login`), and an API key comes from its environment variable or the desktop app's Settings.
