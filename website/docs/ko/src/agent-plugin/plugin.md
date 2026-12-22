# 코딩 에이전트와 함께 쓰기 {#working-with-coding-agents}

먼저 [Hey Arti](#hey-arti-shape-and-audit-your-project) 스킬만 써 보세요. **Claude Code**나 **Codex**에 [스크립트까지 포함해 스킬 폴더를 설치](../getting-started/install.md#skill)한 뒤 `/hey-arti`(Claude Code)나 `$hey-arti`(Codex)로 프로젝트 설정을 도와 달라고 요청하세요. 처음 실행할 때 스킬이 런타임을 준비합니다. MCP를 연결하거나 CLI와 데스크톱 앱을 따로 설치할 필요가 없습니다. 검증 결과를 확인하고 리뷰할 때는 [브라우저를 쓰세요](#browser).

## 스킬 대신 플러그인 설치하기 {#updates}

플러그인에는 **Hey Arti**와 실패한 eval을 고칠 때 쓰는 [Focus then sweep](#focus-then-sweep-iterate-on-red-evals) 스킬이 들어 있습니다. 조회와 검증에 쓸 [MCP 서버](../reference/cli-and-mcp.md#mcp-stdio-server)도 연결합니다. 런타임을 준비하는 방법은 스킬만 설치할 때와 같습니다. Git이 필요합니다(Windows에서는 Git for Windows).

**Claude Code** (세션 안에서 실행하거나 셸에서 `claude plugin ...` 실행):

```text
/plugin marketplace add lhj6102/artifactize
/plugin install artifactize@artifactize
```

`/reload-plugins`를 실행하거나 프로젝트 폴더에서 새 세션을 시작한 뒤 `/mcp`에서 `artifactize` 서버 연결을 확인하세요. 업데이트할 때는 `/plugin marketplace update artifactize`를 실행합니다.

**Codex** (셸에서 마켓플레이스를 추가한 뒤 `codex plugin add`를 실행하거나 `/plugins`에서 `artifactize` 선택):

```sh
codex plugin marketplace add lhj6102/artifactize
codex plugin add artifactize@artifactize
```

프로젝트 폴더에서 새 Codex 세션을 시작하세요. 업데이트할 때는 `codex plugin marketplace upgrade artifactize`를 실행합니다.

**기타 호스트 (수동 설정)**: [CLI를 설치](../getting-started/install.md#1-install-the-app-or-cli)하세요. 표준 입출력(stdio)으로 `artifactize mcp`를 등록하고([MCP 서버 등록](../reference/cli-and-mcp.md#register-the-mcp-server)), [`hey-arti/SKILL.md`](https://github.com/lhj6102/artifactize/blob/main/agent-plugin/skills/hey-arti/SKILL.md)와 [`focus-then-sweep/SKILL.md`](https://github.com/lhj6102/artifactize/blob/main/agent-plugin/skills/focus-then-sweep/SKILL.md) 원본 파일을 대화에 첨부하세요. 플러그인을 설치한 호스트에는 MCP 서버를 따로 등록하지 마세요.

Artifactize Chat에서는 [Chat용 MCP 플러그인을 설정하세요](../guides/interfaces.md#connect-chat-to-verify). 위의 Claude Code와 Codex 설치 명령은 Chat 설정을 바꾸지 않습니다.

## Hey Arti: 프로젝트 구조 설계와 점검 {#hey-arti-shape-and-audit-your-project}

아래 예시는 Claude Code 플러그인 기준입니다. Codex에서는 `$` 스킬 선택기에서 `$artifactize:hey-arti`를 고르세요. 스킬만 설치했다면 `artifactize:`를 빼고 `/hey-arti`나 `$hey-arti`를 쓰세요.

```text
/artifactize:hey-arti Artifactize를 설명하고 이 프로젝트에 어떻게 적용할 수 있을지 알려 줘
/artifactize:hey-arti 기존 테스트와 리뷰 절차를 Artifactize로 옮기는 것을 도와줘
/artifactize:hey-arti https://github.com/OWNER/REPO 에 있는 그래프로 다음 캐릭터를 만들고 싶어
```

Arti와 함께 작업하는 순서:

1. **저장소 파악과 인터뷰**: Arti가 먼저 코드, 문서, 명세, 테스트 명령을 읽습니다. 이어서 코드만으로는 알 수 없는 목표, 보통 함께 수정하는 파일이나 모듈, 외부 명세나 공용 정책, 사람이 직접 판단해야 할 기준을 묻습니다.
2. **근거와 함께 구성 제안**: 저장소 전체를 하나로 묶지 않고 따로 수정하고 리뷰할 수 있는 단위를 찾습니다. 각 단위에 맞는 Artifact와 eval을 제안하고, 사용자가 동의할 때까지 `.artifactize/` 아래의 `.artf` 파일은 바꾸지 않습니다.
3. **선언 작성 및 검증**: 동의한 내용을 바탕으로 선언을 작성하고 `config check`(MCP에서는 `config_check`)로 문법을 확인합니다. 이어서 `status`로 실행할 eval과 재사용할 결과를 확인한 뒤 `verify`로 Run을 제출합니다.
4. **사람의 권한 존중**: Arti는 팀이 리뷰하지 않기로 합의한 입력에만 `basis = true`를 씁니다. 사람 대신 Human 승인 요청을 맡거나 판정을 제출하지는 않습니다. 대기 중인 승인 요청은 [자동 검증을 마치고 승인 요청 넘기기(`YELLOW`)](#working-toward-yellow)에 따라 사람에게 넘깁니다.

그 밖에도 큰 저장소에 **단계적으로 도입**하거나, 기존 선언을 **점검(`config check`, `config graph`)**하거나, `status`로 **eval이 왜 다시 실행됐는지 알아볼 때** Arti에게 요청할 수 있습니다. [공유된 평가 그래프](../guides/shared-graphs.md)의 링크를 주면 Arti가 패키지를 설치하고, 필요한 입력을 물어본 뒤 호출하는 코드를 작성합니다. 잘 만든 작업을 다른 사람도 쓸 수 있는 그래프로 정리할 때도 도와줍니다.

## 브라우저에서 Verify와 Review 사용하기 {#browser}

에이전트가 대화에 올린 링크는 **Artifactize를 실행하는 컴퓨터에서** 여세요. Artifactize는 공개 웹사이트가 아니라 로컬 루프백 주소에서 이 화면을 제공합니다. 인터넷에 연결하지 않아도 화면을 볼 수 있습니다. 링크를 열면 어느 브라우저에서든 코드 입력이나 로그인 없이 바로 해당 Run이나 리뷰가 나옵니다. 링크를 여는 것만으로는 리뷰를 맡거나 도구를 실행하거나 판정을 제출하지 않습니다. 브라우저에는 Chat 화면이 없으니 코딩 에이전트와는 원래 쓰던 앱에서 계속 대화하세요.

1. **Verify**: 링크를 열면 해당 Run이 나옵니다. Artifact Graph에서 진행 상황과 이전 결과를 재사용한 eval을 확인하세요. 실패한 eval을 선택하면 실패 이유와 로그를 볼 수 있습니다. Artifact의 Detail에서는 리뷰 없이도 그 Artifact의 **Tools**를 실행할 수 있습니다. 브랜치 타임라인에서 이전 Run도 열 수 있습니다.
2. **Review**: 대기 중인 승인 요청마다 링크가 하나씩 있습니다. **Claim to review**를 클릭하고 평가 기준을 읽은 뒤 대상을 살펴보세요. 도구는 클릭하면 바로 실행됩니다. 프로젝트에 선언한 도구 중 해당 요청에 허용된 도구만 쓸 수 있습니다. `launch`는 내 컴퓨터에서 프로그램을 실행하고, `output`은 실행 결과를 페이지에 실시간으로 표시합니다. `open`은 운영체제의 기본 앱으로 대상을 엽니다. [Artifact 뷰어](../guides/viewer-plugins.md)는 브라우저에서 열립니다.
3. **판정 제출**: 승인하려면 issue 없이 **GREEN**을 선택하세요. 수정이 필요하면 **RED**를 선택하고 고칠 내용마다 issue를 하나씩 추가하세요. 마지막으로 직접 **Submit**을 누르세요. 에이전트는 MCP로 판정을 제출할 수 없습니다. 초안 저장과 리뷰를 맡는 방법은 [Review](../guides/interfaces.md#review)를 참고하세요.

브라우저와 데스크톱 앱에서 같은 [상태 디렉터리](../reference/cli-and-mcp.md#state-cache-and-limits)를 쓰면 같은 선언과 리뷰 기록을 확인할 수 있습니다. Run이 `YELLOW`로 끝나도 리뷰는 계속할 수 있습니다. 로컬 서버는 한동안 쓰지 않으면 자동으로 종료됩니다.

이 화면은 내 컴퓨터에서 실행되는 모든 것을 신뢰합니다. 로컬 주소에 접속할 수 있는 프로그램, 샌드박스 안의 에이전트, 다른 사용자 계정이라면 누구든 이 화면을 열고 나처럼 쓸 수 있습니다. 선언된 도구를 실행하거나 판정을 제출하는 것도 포함됩니다. 다른 사이트의 웹 페이지는 이 화면을 읽거나 이 화면으로 작업할 수 없습니다. 여러 사람이 같이 쓰는 컴퓨터라면 브라우저 화면만으로 다른 사용자에게서 리뷰를 지킬 수 있다고 기대하지 마세요.

링크가 열리지 않으면 에이전트에게 새 검증 대신 저장된 Run의 링크를 요청하세요. 리뷰를 다시 열면 저장한 초안부터 이어서 작성할 수 있습니다. 로컬 서버를 시작할 수 없어도 검증은 진행되지만 링크가 나오지 않을 수 있습니다. `artifactize run show RUN_ID`나 MCP의 `run_show`로 Run을 다시 조회해 `verify_url`과 대기 중인 요청의 `review_urls`를 확인하세요.

## Focus then sweep: RED eval 반복 수정 {#focus-then-sweep-iterate-on-red-evals}

Claude Code에서는 `/artifactize:focus-then-sweep`을 호출하고, Codex에서는 실패 원인을 찾아 고쳐 달라고 요청하기 전에 `$` 스킬 선택기에서 `$artifactize:focus-then-sweep`을 선택합니다.

입력 Artifact의 fingerprint가 바뀌면 그 입력을 쓰는 eval의 이전 결과를 재사용할 수 없습니다. 수정할 때마다 `verify --all`을 실행하는 데 시간과 토큰이 많이 듭니다. 그래서 `focus-then-sweep` 스킬은 상황에 맞춰 세 가지 계획 중 하나를 고릅니다.

CLI에서는 `--wait` 없이 검증을 시작하세요. 출력된 Run ID로 `artifactize run show RUN_ID --json`을 실행하면 진행 중인 Run도 확인할 수 있습니다. 진행 상황을 계속 보려면 `artifactize run watch RUN_ID`를 쓰세요. Ctrl+C는 관찰만 멈출 뿐 Run을 취소하지 않습니다. MCP에서는 `verify`가 반환한 Run ID를 보관해 두고 `run_show`로 Run을 확인합니다. 호스트가 프로젝트 루트를 전달하지 않으면 모든 호출에 프로젝트의 절대 경로를 `project`로 넘기세요.

- **Plan A: 실패한 eval을 하나씩 고친 뒤 전체 검증 (기본값).** `run_show`에서 실패한 eval 하나와 요청 ID를 찾습니다. CLI에서는 `artifactize run show RUN_ID --json`을 사용합니다. 저장된 판정은 `request_show`나 `artifactize request show REQUEST_ID --json`으로, runtime 출력은 `request_logs`나 `artifactize request logs REQUEST_ID`로 확인하세요. 평가 대상 Artifact를 고친 뒤 `artifactize verify --eval app/review --speculate`로 해당 eval만 실행합니다. MCP에서는 `verify`에 `scope: {"kind":"eval","evalId":"app/review"}`와 `speculate: true`를 넘깁니다. Run 전체 결과와 별개로 해당 eval의 판정을 확인하세요. 실패한 eval을 하나씩 고친 뒤 `artifactize verify --all` 또는 `scope: {"kind":"all"}`로 전체를 검증합니다. 새 실패가 나오면 다시 그 eval에 집중합니다.
- **Plan B: 수정의 영향을 받는 eval부터 실행한 뒤 전체 검증.** 실제로 바꾼 Artifact마다 영향을 확인하세요. `app/review`가 실패했고 `spec`을 바꿨다면 `artifactize config graph spec --impact`를 실행합니다. MCP에서는 `config_graph`에 `scope: {"kind":"artifact","artifactId":"spec"}`와 `impact: true`를 넘깁니다. `status`로 재검증할 eval을 확인하세요. 실패한 eval과 영향을 받는 eval을 같이 실행합니다(`artifactize verify --evals app/review,docs/matches-app --speculate` 또는 MCP의 `scope: {"kind":"evals","evalIds":["app/review","docs/matches-app"]}`와 `speculate: true`). 대상이 참조 순환에 속하면 그 순환에 속한 Artifact의 모든 eval을 함께 실행합니다. 이후 Plan A처럼 전체 검증합니다.
- **Plan C: 매번 전체 검증.** eval이 적거나 빠르거나, 수정한 내용을 대부분의 eval이 읽는다면 수정할 때마다 `artifactize verify --all` 또는 MCP의 `scope: {"kind":"all"}`로 전체를 검증하세요.

### 자동 검증을 마치고 승인 요청 넘기기 (`YELLOW`) {#working-toward-yellow}

Run이 `WAITING_HUMAN`이어도 저장된 요청과 검증 근거를 다음 순서로 확인하세요.

1. `RED`나 `ERROR`가 있으면 다른 작업을 기다리지 말고 먼저 해결합니다. 새 Run이 대체한 승인 요청은 실패가 아니라 미응답으로 보고 새 요청을 확인하세요.
2. 실패가 없고 실행할 자동 eval가 남았다면 계속 관찰합니다. MCP에서는 `run_show`에 `wait_for_action: true`를 넘기세요. 요청이 실패하거나 승인만 남거나 Run이 끝날 때 요약을 받습니다. Task 없이 기다리다가 `action: null`을 받으면 계속 관찰하세요.
3. 자동 eval가 끝나면 Run의 `validation.obligations`를 확인합니다. Run이 아직 열려 있으면 `config_graph`나 `status`로 eval, `parts`, `basis = true` 설정이 모두 없는 Artifact도 확인하세요. 승인 외에 남은 요건을 해결한 뒤 전체 검증을 다시 실행합니다. 해결할 수 없다면 입력이 그대로인 Run을 반복하지 말고 문제를 알리세요.
4. 자동 eval을 모두 통과하고 승인만 남았다면 대기를 멈추고 담당자에게 요청 ID와 [Review 링크](#browser)를 전달합니다. 담당자는 `artifactize review REQUEST_ID`로 데스크톱 앱에서 리뷰하거나 [`artifactize request` 명령](../reference/cli-and-mcp.md#command-reference)을 쓸 수도 있습니다. 수정 작업을 맡은 에이전트가 직접 승인하지는 않습니다.
