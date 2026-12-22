# Installation

Artifactize runs on Linux (`x86_64` and `aarch64`, including WSL 2), macOS (Apple silicon and Intel), and Windows (`x64`) under the [Apache License 2.0](https://github.com/lhj6102/artifactize/blob/main/LICENSE).

## Start with the Hey Arti skill {#skill}

In **Claude Code** or **Codex**, ask your agent to install the entire [hey-arti folder](https://github.com/lhj6102/artifactize/tree/main/agent-plugin/skills/hey-arti), including `scripts/`, in your user skills directory. You can also copy the folder yourself. Start a new session in your project and ask Arti to suggest checks for it.

| Agent | Install the folder at | Start your request with |
|---|---|---|
| Claude Code | `~/.claude/skills/hey-arti/` | `/hey-arti` |
| Codex | `~/.agents/skills/hey-arti/` | `$hey-arti` |

On Windows, `~` is your user profile. If you'd like MCP tools and the **Focus then sweep** skill too, [install the plugin instead](../agent-plugin/plugin.md#updates). Neither path requires a desktop app or a separate CLI install.

On first use, the skill looks for a compatible `artifactize` on `PATH`, then in your cache. If neither has one, it downloads the runtime for your OS and CPU, verifies its SHA-256 checksum against the release and caches it for your account. It needs no administrator rights and doesn't edit `PATH` or your shell profile. Your agent's download and execution permissions still apply.

Linux and macOS need `sh`, `curl`, `tar` and `sha256sum` or `shasum`; Windows needs Git for Windows.

Once you agree on the checks, Arti writes the declarations and runs `verify`. Follow the **Verify** and **Review** links in the conversation to [watch the Run and sign off in your browser](../agent-plugin/plugin.md#browser).

## Install the app or CLI separately {#1-install-the-app-or-cli}

For desktop **Chat** or to run `artifactize` directly in a terminal, choose one channel below. Each includes the built-in tools (`artifactize tools`; non-Store channels also provide `artifactize-tools`). Open a new terminal, run `artifactize --version`, then try [First Project in 5 Minutes](guide.md).

### Download the desktop app

The desktop app includes the `artifactize` CLI:

- **macOS**: [Artifactize.dmg](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize.dmg) (universal). Drag **Artifactize** to Applications, open it once, and approve the prompt so terminals find `artifactize`.
- **Windows**: [Artifactize on the Microsoft Store](https://apps.microsoft.com/detail/9PB6W4LL165D) (`x64`), then open a new terminal.
- **Linux**: [Artifactize-amd64.deb](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize-amd64.deb) for `x86_64` Ubuntu 22.04 or Debian 12+ (`sudo apt install ./Artifactize-amd64.deb`).

### Or install from the command line

- **Linux** (`x86_64`, `aarch64`, WSL 2; installs to `~/.local/bin` without `sudo`, plus the desktop app on `x86_64` glibc):
  ```sh
  curl -fsSL https://artifactize.dev/install.sh | sh
  ```
- **macOS with [Homebrew](https://brew.sh/)**:
  ```sh
  brew install lhj6102/tap/artifactize          # CLI only
  brew install --cask lhj6102/tap/artifactize   # Desktop app + CLI
  ```
  Without Homebrew, run `curl -fsSL https://artifactize.dev/install.sh | sh` (installs CLI to `~/.local/bin` and the app to `~/Applications/Artifactize.app`).
- **Windows**:
  ```powershell
  winget install 9PB6W4LL165D --source msstore  # Microsoft Store package (signed)
  irm https://artifactize.dev/install.ps1 | iex # Unsigned zip to %LOCALAPPDATA%\Programs\artifactize
  ```
  If Windows Smart App Control blocks the unsigned PowerShell download, use the Microsoft Store package.

### Other channels (AppImage, Cargo, source)

- **Linux AppImage**: download `artifactize-desktop-vVERSION-x86_64-unknown-linux-gnu.AppImage` from the release page, `chmod +x` it, and run it; first launch links `artifactize` into `~/.local/bin`.
- **Install script options**: pass `ARTIFACTIZE_VERSION=0.23.0` or `ARTIFACTIZE_INSTALL_DIR="$HOME/bin"` to `install.sh` (or in PowerShell before `install.ps1`).
- **Cargo**: `cargo binstall artifactize artifactize-tools` or `cargo install artifactize artifactize-tools --locked`.
- **From source** (requires Node.js and npm to build the browser UI; the skill and prebuilt releases don’t need either):
  ```sh
  git clone https://github.com/lhj6102/artifactize && cd artifactize
  cargo install --path crates/artifactize --locked
  cargo install --path crates/artifactize-tools --locked
  ```
  To build `artifactize-desktop` from source, run `pnpm -C crates/artifactize-desktop/ui install --frozen-lockfile && pnpm -C crates/artifactize-desktop/ui build`, then `cargo install --path crates/artifactize-desktop --locked --bin artifactize-desktop`.

## Connect AI backends (optional) {#2-connect-ai-backends-optional}

Runtime and Human evals need no model service, so you can go straight to [First Project in 5 Minutes](guide.md) now. When you use Agent evals, set up only the backends they declare. An agent signs in with its own CLI, and artifactize uses that sign-in; an API provider takes a key from its environment variable. In the desktop app, **Settings → Agents** does both: it runs an agent's own sign-in and saves API keys.

| Backend | Set up | List available models |
|---|---|---|
| `claude` | Sign in to Claude Code 2.1.248+: `claude auth login` | `artifactize models claude` |
| `codex` | Sign in to the Codex CLI: `codex login` (artifactize reads that sign-in and refreshes it there when it expires) | `artifactize models codex` |
| `antigravity` ([experimental](../concepts/evals.md#antigravity)) | Sign in to Google's Antigravity CLI (`agy` 1.6.2+): `agy login` | `artifactize models antigravity` |
| `openai` | Set `OPENAI_API_KEY` | `artifactize models openai` |
| `anthropic` | Set `ANTHROPIC_API_KEY` | `artifactize models anthropic` |
| `gemini` | Set `GEMINI_API_KEY` | `artifactize models gemini` |

Run `artifactize doctor` at any time to check your state directory, these sign-ins and keys, your desktop app, and whether a newer release is available. See [Agent evals](../concepts/evals.md#agent-evals) for custom providers.

To set up Chat, see [Chat from the terminal](../guides/interfaces.md#chat-from-the-terminal). `artifactize doctor` does not check Chat.

## Update and uninstall {#3-update-and-uninstall}

To update **Hey Arti**, replace its whole folder; to uninstall it, remove that folder. For the plugin, use your agent's [plugin manager](../agent-plugin/plugin.md#updates). You can remove cached runtime downloads separately: on Linux, `$XDG_CACHE_HOME/artifactize/runtime` (default `~/.cache/artifactize/runtime`); on macOS, `~/Library/Caches/artifactize/runtime`; or `%LOCALAPPDATA%\artifactize\runtime` on Windows.

| Channel | Update | Uninstall |
|---|---|---|
| `install.sh` / `install.ps1` | Re-run the install script | Remove binaries from `~/.local/bin` (and `~/.local/share/artifactize/desktop` or `~/Applications/Artifactize.app`); on Windows remove `%LOCALAPPDATA%\Programs\artifactize` |
| Homebrew | `brew upgrade artifactize` (or `--cask`) | `brew uninstall artifactize` (or `--cask`) |
| Microsoft Store | Automatic via Store | Uninstall from Windows **Settings → Apps** (also removes Store-private state) |
| `.deb` / `.dmg` | Install the newer release file | `sudo apt remove artifactize`; or drag `Artifactize.app` to Trash and `sudo rm -f /etc/paths.d/artifactize` |
| AppImage | Download and run the newer AppImage | Delete the AppImage file; if first launch installed the CLI commands, remove the `artifactize` and `artifactize-tools` symlinks in `~/.local/bin` and the command binaries in `${XDG_DATA_HOME:-$HOME/.local/share}/artifactize/bin` |
| Cargo | Re-run `cargo binstall` or `cargo install --locked` | `cargo uninstall artifactize artifactize-tools` |

Unpackaged installs keep their state in `~/.local/state/artifactize` (`%LOCALAPPDATA%\artifactize` on Windows); delete the directory printed on the first line of `artifactize doctor` if you want to remove local Verify and Review history and caches.
