# Spec: Verify command line

What a person, a script or a CI job relies on from `artifactize`. Consumed by the
documentation and the skills. Part of [the Verify engine spec](engine.md).

## Guarantees

- **CLI-SUBMIT**: `verify` submits a Run, prints its Run ID and exits `0` once the Run is accepted. `--wait` and `--watch` observe the Run; stopping the observation never cancels it.
- **CLI-WEB-LINKS**: `verify` and `run` results link to the local browser's Verify screen for that Run (`verify_url`) and to Review for each `WAITING_HUMAN` or `DEFERRED` request (`review_urls`, an object keyed by request ID, empty when none wait). JSON includes the fields on submission, the full report, cancellation, each history row and each watch `update` and `outcome`. Plain submission and history print links on stderr to keep stdout scriptable. A browser startup failure may omit the links but never changes acceptance or the Run outcome. Reading the Run again gets current links, including after `YELLOW`.
- **CLI-CANCEL**: only `run cancel` cancels a Run.
- **CLI-OUTCOME**: a command that waits for a Run exits with the Run's outcome: `0` `GREEN`, `1` `RED`, `2` `ERROR`, `4` `INCOMPLETE`, `5` `YELLOW`. An observation that times out exits `3`, and one interrupted from the keyboard exits `130`.
- **CLI-JSON**: every command that reports state can print it as JSON, and the MCP inspection tools return that same JSON.
- **CLI-OWN-STACK**: `artifactize` has commands for Verify and Review only. Its diagnostics report on the Verify stack only.
- **CLI-RELEASED**: the released commands, flags, defaults and outputs stay the same except for the additive browser links and sign-in changes; see [engine.md](engine.md) VE-UNCHANGED. `artifactize` keeps no sign-in of its own, so it has no `login` or `logout`. An agent signs in through its own CLI (`claude auth login`, `codex login`), and an API key comes from its environment variable or the desktop app's Settings.
