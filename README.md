[![CI](https://github.com/lhj6102/artifactize/actions/workflows/ci.yml/badge.svg)](https://github.com/lhj6102/artifactize/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/artifactize.svg)](https://crates.io/crates/artifactize)
[![License](https://img.shields.io/github/license/lhj6102/artifactize)](LICENSE)
[![Download for macOS](https://img.shields.io/badge/Download-macOS-black)](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize.dmg)
[![Get it on Windows](https://img.shields.io/badge/Get%20it-Windows-0078D4)](https://apps.microsoft.com/detail/9PB6W4LL165D)
[![Download for Linux](https://img.shields.io/badge/Download-Linux%20.deb-E95420)](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize-amd64.deb)

English · [한국어](assets/readme/README.kr.md) · Homepage: [artifactize.dev](https://artifactize.dev)

# Artifactize: Evaluation-driven development for people and AI agents.

Artifactize checks your project piece by piece—from code and documents to images and the running app—with tests, AI agent reviews, and human sign-offs. Each reviewed piece is an **Artifact**, each check on it is an **eval**, and each verification session is a **Run** that records the checks and their results so you and your teammates can trust what AI agents changed without watching every step.

Test runners check code and review bots check pull requests in isolation. Artifactize connects tests, AI agent reviews, and human sign-offs on one **Artifact Graph**, a project-wide map of your Artifacts and the inputs each check reads: only checks whose inputs changed run again, while unchanged checks reuse earlier results across branches. With the [team review store](https://artifactize.dev/docs/guides/team-and-ci.html), teammates and CI can reuse them too.

## At a glance

Artifactize checks itself. Here is its own Artifact Graph in the desktop app, release by release:

<p align="center">
  <img src="assets/demos/graph-growth.gif" width="960"
       alt="Real recording of the Artifactize desktop app showing this repository's own Artifact Graph release by release: releases 0.1.0 to 0.6.0 had no Artifacts, and from 0.7.0 to the latest release the graph grows as the project declares more Artifacts and checks.">
</p>

Declare each Artifact and its checks in the small `.artf` language under `.artifactize/`, and how its Agent evals run in an `.artfprofiles` file, then run `artifactize verify`:

```rust
// .artifactize/profiles.artfprofiles
profile reviewer : agent = { backend = "codex", model = "gpt-6.2-sol", reasoning = "high" }
```

```rust
// .artifactize/api.artf
artf api : files = {
  path = "crates/api/"

  // Run the API's test suite.
  eval tests : runtime(command = "cargo", args = ["test", "--locked"]) = {
    title = "API tests pass"
  }

  eval matches-spec : reviewer = {
    title = "API implementation matches the specification"
    instruction = "Review @{artf self} against @{artf spec}. Each route that does not match is an issue."
  }
}
```

```sh
$ artifactize verify --all --wait
  spec/approved    [run-8fK2a1-1]: GREEN (reused from run-3bX9q0)
  api/tests        [run-8fK2a1-2]: GREEN
  api/matches-spec [run-8fK2a1-3]: GREEN
Summary: executed 2 (runtime 1, agent 1, human 0), reused 1 (human 1)
```

## Quick Start

### 1. Install

**Start with [Hey Arti](https://artifactize.dev/docs/getting-started/install.html#skill)**, Artifactize’s project guide. Paste this into Claude Code or Codex:

```text
Install the hey-arti skill from https://github.com/lhj6102/artifactize/tree/main/agent-plugin/skills/hey-arti, including its scripts.
```

The skill sets up Artifactize on first use, without admin rights or a desktop download. For MCP tools and the Focus then sweep skill too, **install the plugin instead**:

```sh
claude plugin marketplace add lhj6102/artifactize && claude plugin install artifactize@artifactize   # Claude Code
codex plugin marketplace add lhj6102/artifactize && codex plugin add artifactize@artifactize         # Codex
```

**Optional: download the desktop app** (includes the `artifactize` CLI):
- **macOS** (Apple silicon & Intel): [Artifactize.dmg](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize.dmg) — drag to Applications and open once.
- **Windows** (x64): [Artifactize in the Microsoft Store](https://apps.microsoft.com/detail/9PB6W4LL165D), then open a new terminal.
- **Linux** (x86_64 Ubuntu 22.04 / Debian 12+): [Artifactize-amd64.deb](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize-amd64.deb) (`sudo apt install ./Artifactize-amd64.deb`).

Or install from the command line:

| System | Command |
|---|---|
| Linux (x86_64, aarch64, WSL 2), desktop app on x86_64 | `curl -fsSL https://artifactize.dev/install.sh \| sh` |
| macOS with [Homebrew](https://brew.sh/) | `brew install lhj6102/tap/artifactize` (add `--cask` for the desktop app too) |
| macOS without Homebrew | `curl -fsSL https://artifactize.dev/install.sh \| sh` |
| Windows (Microsoft Store via winget) | `winget install 9PB6W4LL165D --source msstore` |

See the [installation guide](https://artifactize.dev/docs/getting-started/install.html) for PowerShell (`irm https://artifactize.dev/install.ps1 | iex`), AppImage, Cargo, and source builds.

### 2. Try your first task

Start a new session in your project. With the standalone skill, use `/hey-arti` in Claude Code or `$hey-arti` in Codex. With the plugin, use `$artifactize:hey-arti` in Codex or this command in Claude Code:

```text
/artifactize:hey-arti Explain Artifactize and tell me how we could apply it to this project
```

Arti reads your project and proposes checks. Once you agree, it writes `.artf` declarations and runs `verify`. Open the [local browser links](https://artifactize.dev/docs/agent-plugin/plugin.html#browser) in the conversation to watch the Run in **Verify** and sign off in **Review**. No AI account? Try the [5-minute quick start](https://artifactize.dev/docs/getting-started/guide.html).

## How it works

1. Evaluations define the result; AI agents iterate until it passes.
2. Tests, AI agents and people can all be equal evaluators, each good at different evaluations.
3. Each evaluated result becomes part of the next evaluation, all the way to the final result.

## Highlights

<p align="center">
  <img src="assets/others/graph-example.en.png" width="800"
       alt="Example Artifact Graph: PROBLEM.md, SPEC.md, code/ and docs/ are declared as Artifacts in .artf code under .artifactize/, connected by command checks, AI agent reviews and a human sign-off.">
</p>

| Feature | What it does |
|---|---|
| **Artifact Graph** | Declare each file, folder, or live URI with an `artf` statement under `.artifactize/`, with `path`, `parts`, and the inputs its evals name (`@{artf spec}`), so dependencies are explicit; macros write what repeats once. |
| **Three kinds of checks** | Combine `runtime` commands (tests, linters), `agent` reviews (LLM judgment with read-only tools), and `human` sign-offs in one workflow. |
| **Input-based reuse** | Content fingerprints (`artifactsum` by default) track what each check reads. Sign in with GitHub and create or join an Artifactize team to share and reuse matching verdicts with teammates and CI, without running a server. |
| **Durable Runs** | `artifactize verify` runs in the background while agents fix failing checks, and requests human sign-offs only after automated checks pass. |
| **Desktop app** | Work with a coding agent or provider model in **Chat**, track Runs in **Verify** and read declarations as code on a Current, and claim or complete Human reviews in **Review**. |
| **Artifact viewers** | Give an Artifact a type to reuse its review tools. Open files, Markdown, or scoped Artifactize declarations in a dedicated viewer. Use Point in supported viewers to add a location to your review. |

## Learn more

- [Documentation](https://artifactize.dev/docs/): concepts, guides, examples, and CLI/MCP reference, including [Chat from the terminal](https://artifactize.dev/docs/guides/interfaces.html#chat-from-the-terminal).
- [Community on Discord](https://discord.gg/VswgKkPkS9): questions, ideas, and help.
- [License](LICENSE): open source under Apache License 2.0.
