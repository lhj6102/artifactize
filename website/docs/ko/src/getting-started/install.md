# 설치 {#installation}

Artifactize는 [Apache License 2.0](https://github.com/lhj6102/artifactize/blob/main/LICENSE)으로 공개한 오픈 소스 프로젝트입니다. Linux(`x86_64`, `aarch64`, WSL 2 포함), macOS(Apple silicon, Intel), Windows(`x64`)에서 실행할 수 있습니다.

## Hey Arti 스킬로 시작하기 {#skill}

**Claude Code**나 **Codex**에 [hey-arti 폴더](https://github.com/lhj6102/artifactize/tree/main/agent-plugin/skills/hey-arti)를 `scripts/`까지 통째로 아래 경로에 설치해 달라고 요청하세요. 직접 폴더를 복사해도 됩니다. 프로젝트 폴더에서 새 세션을 열고 Arti에게 프로젝트에 맞는 평가 방법을 제안해 달라고 하세요.

| 에이전트 | 스킬 설치 경로 | 요청 앞에 붙일 명령 |
|---|---|---|
| Claude Code | `~/.claude/skills/hey-arti/` | `/hey-arti` |
| Codex | `~/.agents/skills/hey-arti/` | `$hey-arti` |

Windows에서 `~`는 사용자 프로필 폴더입니다. MCP 도구와 **Focus then sweep** 스킬도 쓰려면 [스킬 대신 플러그인을 설치하세요](../agent-plugin/plugin.md#updates). 어느 쪽이든 데스크톱 앱이나 CLI를 따로 설치할 필요가 없습니다.

스킬은 처음 실행할 때 `PATH`와 사용자 캐시에서 차례로 호환되는 `artifactize`를 찾습니다. 두 곳 모두에 없으면 운영체제와 CPU에 맞는 런타임을 다운로드합니다. 릴리스에 공개된 SHA-256 체크섬과 대조한 뒤 사용자 캐시에 저장합니다. 관리자 권한이 필요 없고 `PATH`나 셸 프로필도 바꾸지 않습니다. 다만 에이전트의 권한 설정에 따라 다운로드나 실행을 허용할지 묻거나 작업을 차단할 수 있습니다.

Linux와 macOS에서는 `sh`, `curl`, `tar`와 함께 `sha256sum`이나 `shasum`이 필요합니다. Windows에서는 Git for Windows가 필요합니다.

제안에 동의하면 Arti가 선언을 작성하고 `verify`를 실행합니다. 대화에 나온 **Verify**와 **Review** 링크를 열어 [브라우저에서 Run을 확인하고 판정을 제출하세요](../agent-plugin/plugin.md#browser).

## 데스크톱 앱이나 CLI를 따로 설치하기 {#1-install-the-app-or-cli}

데스크톱 앱의 **Chat**을 쓰거나 터미널에서 `artifactize`를 직접 실행하려면 아래 설치 방법 중 하나를 고르세요. 어느 방법으로 설치해도 내장 도구(`artifactize tools`, Microsoft Store 외 채널에서는 `artifactize-tools`도 포함)를 쓸 수 있습니다. 새 터미널에서 `artifactize --version`으로 버전을 확인한 뒤 [5분 만에 첫 프로젝트 만들어 보기](guide.md)를 따라 해 보세요.

### 데스크톱 앱 다운로드 {#download-the-desktop-app}

데스크톱 앱에는 `artifactize` CLI가 함께 들어 있습니다.

- **macOS**: [Artifactize.dmg](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize.dmg)(Apple silicon·Intel 공용)를 다운로드해 **Artifactize**를 응용 프로그램 폴더로 옮긴 뒤 한 번 실행하세요. 권한을 묻는 창에서 허용하면 터미널에서 `artifactize` 명령을 쓸 수 있습니다.
- **Windows**: [Microsoft Store의 Artifactize](https://apps.microsoft.com/detail/9PB6W4LL165D)(`x64`)를 설치한 뒤 새 터미널을 여세요.
- **Linux**: `x86_64` Ubuntu 22.04 또는 Debian 12 이상에서는 [Artifactize-amd64.deb](https://github.com/lhj6102/artifactize/releases/latest/download/Artifactize-amd64.deb)를 다운로드해 `sudo apt install ./Artifactize-amd64.deb`로 설치하세요.

### 명령줄에서 설치하기 {#or-install-from-the-command-line}

- **Linux** (`x86_64`, `aarch64`, WSL 2; `sudo` 없이 `~/.local/bin`에 설치하며, `x86_64` glibc 환경에서는 데스크톱 앱도 함께 설치):
  ```sh
  curl -fsSL https://artifactize.dev/install.sh | sh
  ```
- **[Homebrew](https://brew.sh/)를 쓰는 macOS**:
  ```sh
  brew install lhj6102/tap/artifactize          # CLI만 설치
  brew install --cask lhj6102/tap/artifactize   # 데스크톱 앱과 CLI 함께 설치
  ```
  Homebrew가 없다면 `curl -fsSL https://artifactize.dev/install.sh | sh`를 실행하세요(`~/.local/bin`에 CLI를, `~/Applications/Artifactize.app`에 데스크톱 앱을 설치합니다).
- **Windows**:
  ```powershell
  winget install 9PB6W4LL165D --source msstore  # Microsoft Store 패키지 (코드 서명 포함)
  irm https://artifactize.dev/install.ps1 | iex # %LOCALAPPDATA%\Programs\artifactize에 설치
  ```
  Windows Smart App Control이 서명되지 않은 PowerShell 설치 파일을 차단하면 Microsoft Store 패키지를 설치하세요.

### 기타 설치 방법 (AppImage, Cargo, 소스 빌드) {#other-channels-appimage-cargo-source}

- **Linux AppImage**: 릴리스 페이지에서 `artifactize-desktop-vVERSION-x86_64-unknown-linux-gnu.AppImage`를 다운로드해 `chmod +x`로 실행 권한을 주고 실행하세요. 앱을 처음 실행하면 `~/.local/bin`에 `artifactize` 명령용 심볼릭 링크를 만듭니다.
- **설치 스크립트 옵션**: `ARTIFACTIZE_VERSION=0.23.0` 또는 `ARTIFACTIZE_INSTALL_DIR="$HOME/bin"` 환경 변수를 지정해 특정 버전이나 설치 경로를 고를 수 있습니다.
- **Cargo**: `cargo binstall artifactize artifactize-tools` 또는 `cargo install artifactize artifactize-tools --locked`를 실행합니다.
- **소스에서 빌드**: 브라우저 UI를 빌드하려면 Node.js와 npm이 필요합니다. 스킬이나 릴리스 바이너리를 쓸 때는 둘 다 필요 없습니다.
  ```sh
  git clone https://github.com/lhj6102/artifactize && cd artifactize
  cargo install --path crates/artifactize --locked
  cargo install --path crates/artifactize-tools --locked
  ```
  `artifactize-desktop`까지 소스에서 빌드하려면 `pnpm -C crates/artifactize-desktop/ui install --frozen-lockfile && pnpm -C crates/artifactize-desktop/ui build`를 먼저 실행한 뒤 `cargo install --path crates/artifactize-desktop --locked --bin artifactize-desktop`을 실행하세요.

## AI 백엔드 연결 (선택 사항) {#2-connect-ai-backends-optional}

Runtime eval과 Human eval에는 모델 서비스가 필요하지 않으므로 바로 [5분 만에 첫 프로젝트 만들어 보기](guide.md)로 넘어가도 됩니다. Agent eval을 쓸 때는 해당 eval에 지정한 백엔드만 준비하세요. 에이전트는 자기 CLI로 로그인하고, Artifactize는 그 로그인을 그대로 씁니다. API 프로바이더는 환경 변수에 넣은 키를 씁니다. 데스크톱 앱의 **Settings → Agents**에서는 두 가지를 모두 할 수 있습니다. 에이전트의 로그인을 실행하고 API 키를 저장합니다.

| 백엔드 | 준비 방법 | 모델 목록 확인 |
|---|---|---|
| `claude` | Claude Code 2.1.248 이상에서 `claude auth login`으로 로그인 | `artifactize models claude` |
| `codex` | Codex CLI에서 `codex login`으로 로그인(Artifactize는 이 로그인을 읽고, 만료되면 그 자리에서 갱신합니다) | `artifactize models codex` |
| `antigravity`([실험적 기능](../concepts/evals.md#antigravity)) | Google의 Antigravity CLI(`agy` 1.6.2 이상)에서 `agy login`으로 로그인 | `artifactize models antigravity` |
| `openai` | `OPENAI_API_KEY` 설정 | `artifactize models openai` |
| `anthropic` | `ANTHROPIC_API_KEY` 설정 | `artifactize models anthropic` |
| `gemini` | `GEMINI_API_KEY` 설정 | `artifactize models gemini` |

`artifactize doctor`를 실행하면 상태 디렉터리, 이 로그인과 키, 데스크톱 앱 설치 여부를 한 번에 점검합니다. 새 릴리스가 있으면 함께 알려 줍니다. 사용자 지정 프로바이더는 [Agent eval](../concepts/evals.md#agent-evals)을 참고하세요.

Chat 설정은 [터미널에서 Chat 사용하기](../guides/interfaces.md#chat-from-the-terminal)를 참고하세요. `artifactize doctor`는 Chat을 점검하지 않습니다.

## 업데이트와 제거 {#3-update-and-uninstall}

**Hey Arti** 스킬을 업데이트하려면 폴더 전체를 교체하고, 제거하려면 해당 폴더를 삭제하세요. 플러그인은 에이전트의 [플러그인 관리자](../agent-plugin/plugin.md#updates)에서 관리합니다. 다운로드한 런타임은 캐시에서 따로 지울 수 있습니다. Linux에서는 `$XDG_CACHE_HOME/artifactize/runtime`(기본값 `~/.cache/artifactize/runtime`), macOS에서는 `~/Library/Caches/artifactize/runtime`입니다. Windows에서는 `%LOCALAPPDATA%\artifactize\runtime`입니다.

| 설치 채널 | 업데이트 | 제거 |
|---|---|---|
| `install.sh` / `install.ps1` | 같은 설치 스크립트 다시 실행 | `~/.local/bin`의 실행 파일을 지운 뒤 설치 방식에 따라 `~/.local/share/artifactize/desktop` 또는 `~/Applications/Artifactize.app`도 삭제(Windows에서는 `%LOCALAPPDATA%\Programs\artifactize` 삭제) |
| Homebrew | `brew upgrade artifactize` (또는 `--cask`) | `brew uninstall artifactize` (또는 `--cask`) |
| Microsoft Store | Store에서 자동 업데이트 | Windows **설정 → 앱**에서 제거 (Store 전용 상태 디렉터리도 함께 삭제됨) |
| `.deb` / `.dmg` | 새 릴리스 파일을 같은 방식으로 설치 | `sudo apt remove artifactize`, 또는 `Artifactize.app`을 휴지통으로 옮기고 `sudo rm -f /etc/paths.d/artifactize` 실행 |
| AppImage | 새 AppImage 파일을 다운로드해 실행 | AppImage 파일 삭제, 처음 실행할 때 CLI용 심볼릭 링크를 만들었다면 `~/.local/bin`의 `artifactize`·`artifactize-tools` 심볼릭 링크와 `${XDG_DATA_HOME:-$HOME/.local/share}/artifactize/bin`의 실행 파일 삭제 |
| Cargo | `cargo binstall` 또는 `cargo install --locked` 다시 실행 | `cargo uninstall artifactize artifactize-tools` |

Store 외 채널로 설치한 경우 로컬 상태는 `~/.local/state/artifactize`(Windows는 `%LOCALAPPDATA%\artifactize`)에 남습니다. Verify와 Review의 로컬 기록과 캐시를 지우려면 `artifactize doctor` 첫 줄에 나오는 디렉터리를 삭제하세요.
