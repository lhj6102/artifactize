# CLI와 MCP 레퍼런스 {#cli-and-mcp-reference}

Verify와 Review에는 `artifactize`를, Chat에는 [`artifactize-chat`](#chat-cli)을 사용하세요.

대부분의 `artifactize` 하위 명령에서는 하위 명령 이름 앞이나 뒤에 `--repo PATH`, `--state-dir PATH`, `--json` 옵션을 붙일 수 있습니다.
- `monitor`는 기본적으로 데스크톱 앱을 엽니다. `monitor --json`은 앱을 여는 대신 현재 목록을 출력합니다. `review`는 앱을 여는 명령으로, `--json`을 받지 않습니다.
- `mcp`는 `--repo`와 `--state-dir`를 사용하고 [`--read-only`와 `--confine`](#limit-what-an-agent-can-do)을 받으며, 항상 표준 출력(`stdout`)으로 JSON-RPC 메시지를 보내고 진단 로그는 표준 오류(`stderr`)에 출력합니다.
- 내장 도구(`artifactize tools <read|list|glob|grep|section|help|open>` 및 단독 `artifactize-tools`)는 현재 작업 디렉터리에서 동작하고, 결과는 도구별 텍스트 또는 JSON 형식으로 출력하며 `--repo`, `--state-dir`, `--json`을 쓰지 않습니다.

`SELECTOR` 자리에는 위치 인자 `ARTIFACT` 또는 `ARTIFACT/EVAL`, `--eval ID`, `--evals CSV`, `--artifacts CSV`, `--evals-file PATH`, `--artifacts-file PATH`, `--all` 중 하나를 지정합니다. `--evals-file`에는 전체 eval ID를, `--artifacts-file`에는 Artifact 이름을 적습니다. 입력 파일에는 항목을 JSON 문자열 배열로 넣거나 일반 텍스트로 한 줄에 하나씩 적으세요.

## CLI 명령 레퍼런스 {#command-reference}

| 명령 | 플래그 및 인자 | 출력 및 동작 | 종료 코드 |
|---|---|---|---|
| `verify SELECTOR` | `--recursive`, `--force`, `--jobs N`, `--fingerprint-jobs N` (기본값: 사용 가능한 CPU 수), `--max-executions N`, `--wait` \| `--watch`, `--request-key KEY`, `--comment TEXT`, `--reuse-only KINDS`, `--speculate`, `--ignore-gates` | Run을 시작하거나 진행 상황을 확인합니다([Run과 실행 흐름](../concepts/runs.md) 참고). | `0` 접수 완료, 또는 `--wait`/`--watch` 시 [Run 결과 코드](../concepts/runs.md#sign-offs-and-the-end-of-a-run) |
| `status [SELECTOR]` (기본 `--all`) | `--recursive`, `--force`, `--fingerprint-jobs N` (기본값: 사용 가능한 CPU 수) | eval과 Artifact 상태, 예상 동작(`execute`, `reuse`, `wait`, `blocked`; [Run과 실행 흐름](../concepts/runs.md) 참고), 재사용할 결과가 없을 때 바뀐 입력([fingerprint와 재사용](../concepts/reuse.md#completed-result-reuse) 참고)을 보여 줍니다. | `0` 충족됨, `1` 아직 충족하지 못한 검증 요건이 있음, `2` 명령/상태 오류 |
| `config check` | — | 프로젝트 코드를 실행하지 않고 `.artifactize/` 선언을 정적으로 검증합니다. | `0` 유효함, `2` 오류 |
| `config graph [ARTIFACT]` | `--impact` | Artifact, eval, 순환 참조로 묶인 항목, 각 입력을 사용하는 eval을 출력합니다(`--impact`를 지정하면 해당 Artifact에 의존하는 하위 항목도 표시). | `0` |
| `config expand [ARTIFACT]` | — | 각 Artifact(또는 지정한 Artifact 하나)의 바인딩을 매크로와 toolset까지 채워 펼친 결과를 출력합니다. 결과마다 앞에 바인딩한 파일과 줄을 적습니다. | `0`, `2` 잘못된 선언 |
| `config symbols` | — | 전역 바인딩(Artifact, toolset, profile)과 매크로 시그니처를 선언된 위치와 함께 나열합니다. [그래프](../guides/shared-graphs.md)라면 입력마다 필요한 내용과 출력도 보여 줍니다. | `0`, `2` 잘못된 선언 |
| `config tips [ARTIFACT]` | — | Artifact의 [팁](../guides/shared-graphs.md#tips)과, 그래프 안의 이름이 이 프로젝트에서 무엇인지 출력합니다. Artifact를 지정하지 않으면 팁이 있는 Artifact를 나열합니다. | `0`, `2` 잘못된 선언 |
| `config migrate` | `--repo PATH` | [예전 정의를](declarations.md#upgrading-an-in-tree-project) `.artf` 언어로 바꿉니다. | `0` |
| `plugin add PATH` | `--repo PATH` | 폴더에서 [플러그인](../guides/viewer-plugins.md#install-a-plugin)을 설치합니다. | `0` |
| `plugin remove NAMESPACE` | `--repo PATH` | 프로젝트에 설치한 플러그인을 namespace로 제거합니다. | `0` |
| `plugin list` | `--repo PATH` | 내장 플러그인과 프로젝트에 설치한 플러그인을 나열합니다. | `0` |
| `config rename OLD NEW` | — | 코드에서 Artifact `OLD`를 가리키는 모든 곳(바인딩, `parts`, slot, `deps`)의 이름을 `NEW`로 바꿉니다. | `0` |
| `run list` | `--repo-only` \| `--all`, `--limit N` (50), `--offset N` (0) | 기본 설정(`--repo-only`)에서는 현재 저장소의 Run을 보여 주며, `--repo`를 지정하면 해당 저장소의 Run을 보여 줍니다. `--all`을 쓰면 상태 디렉터리에 기록된 Run을 저장소 구분 없이 모두 보여 줍니다. 목록은 최신순으로 정렬하며 상태, 개수, 메모를 함께 표시합니다. | `0` |
| `run show RUN_ID` | `--wait [--timeout-ms MS]` | 저장된 Run 전체 JSON(`origin`, `evidence`, `requests`, `usage`, `validation`)을 출력합니다. `--wait`를 지정하면 Run이 끝날 때까지 명령이 종료되지 않습니다(기본 대기 제한 시간 10분, `--timeout-ms`는 `--wait`와 함께 사용). | `0` (`--wait` 시 Run 결과 코드; 대기 제한 시간이 지나면 Run은 계속 실행되고 CLI 명령만 `3`으로 종료) |
| `run watch RUN_ID` | — | Run이 끝날 때까지 진행 상태(`update`, `eval_result`, `outcome`)를 이벤트마다 JSON 한 줄로 출력합니다. | Run 결과 코드 |
| `run cancel RUN_ID` | — | 아직 끝나지 않은 Run(`RUNNING` 또는 `WAITING_HUMAN`)에 대한 취소 요청을 기록·확인하고 이미 저장된 결과는 유지합니다. | `0` |
| `request list` | `--limit N` (100), `--repo PATH`, `--run RUN_ID` | 저장된 요청을 최신 Run부터 최대 N개까지 보여 줍니다. 각 요청의 상태와 리뷰어도 함께 표시합니다. 기본으로 모든 저장소의 요청을 보여 주며, `--repo`로 저장소를, `--run`으로 Run을 지정할 수 있습니다. JSON에는 `claim`과 `summary`가 포함됩니다. 저장된 정의는 `request show`에서 확인하세요. | `0` |
| `request show ID` | — | 저장된 요청 JSON(`evalId`, `status`, `result` 등 최상위 요청 필드와 `claim`, `execution`, `definition`, `provenance`, `summary`)을 출력합니다. | `0` |
| `request logs ID` | `--stream stdout\|stderr\|both` (기본 `both`), `[--tail N \| --start N [--end N] \| --end N]` (기본 `--tail 50`), `--search TEXT` | 실행 중에 수집한 Runtime `stdout`/`stderr` 로그를 조회합니다(`complete`, `partial`, `saved_audit`, `missing`, 또는 Agent·Human 요청의 `not_runtime`; `--tail`과 `--start`/`--end` 범위 조회는 함께 쓸 수 없음). | `0` |
| `request claim ID` | `--reviewer NAME` | 대기 중인 Human 승인 요청을 맡을 리뷰어를 지정합니다(기본 리뷰어: `$USER`, 없으면 Unix는 `$LOGNAME`, Windows는 `%USERNAME%`). | `0` |
| `request unclaim ID` | `--reviewer NAME` | 맡고 있던 Human 승인 요청에서 리뷰어 지정을 해제하며, 판정은 제출하지 않습니다. | `0` |
| `request tool ID TOOL` | `--reviewer NAME` | 맡은 요청에 선언된 Human `launch` 또는 `output` 도구를 실행합니다. `viewer` 도구는 데스크톱 앱에서 Artifact를 열도록 안내합니다. `--json`을 지정하면 뷰어 정보를 반환합니다. | `0` (`2` 도구 오류) |
| `request submit ID` | `--verdict GREEN\|RED`, `[--issue TEXT ... \| --issues-file PATH]`, `--reviewer NAME` | Human 승인 요청에 판정을 제출합니다. `GREEN`은 issue 없이, `RED`는 issue를 하나 이상 적어 제출합니다(issue마다 `--issue`를 한 번씩 쓰거나, `--issues-file`에 문자열 JSON 배열을 담음). | `0` (`RED` 제출도 `0`) |
| `session show REF` | `--summary` | 저장된 Agent 리뷰 대화 전문(또는 턴·토큰·도구 호출 요약)을 출력합니다. | `0` |
| `session send REF MSG` | — | 저장된 Agent 리뷰 대화에 후속 질문을 보내되 기존 판정은 그대로 둡니다. | `0` |
| `tools check [EVAL]` | 정적 검증: `[EVAL \| --eval ID] [--tool NAME]` 또는 `[--artifact ID] [--audience agent\|human] [--tool NAME]`; 시험 실행: `--execute --tool NAME (EVAL \| --eval ID \| --artifact ID --audience agent\|human) [--args JSON]` (`--args`는 Agent 도구 전용) | 도구 선언과 실행 파일을 정적으로 검증합니다(`--execute`로 단일 도구 시험 실행 가능). | `0` 준비됨/성공, `1` 검증/실행 실패 |
| `tools <subcommand>` | `read`, `list`, `glob`, `grep`, `section`, `help`, `open` | 현재 디렉터리에서 내장 도구를 실행합니다(`artifactize-tools`와 동일). | `0` 성공, `1` 도구 오류, `2` 사용법 오류 |
| `cache list` | `--history` | 각 재사용 키의 최신(또는 전체) 캐시 기록을 나열합니다. | `0` |
| `cache show KEY` | `--history` | 64자리 16진수 `KEY`의 캐시 기록을 JSON으로 출력합니다. | `0` (`4` 기록 없음) |
| `cache rm KEY` | — | 해당 `KEY`의 로컬 캐시 기록을 삭제합니다. | `0` |
| `provider` | `list`, `add NAME (--alias P \| --api openai-responses\|openai-chat\|anthropic\|gemini --url URL [--key])`, `remove NAME` | Agent eval과 Chat의 직접 연결에 쓸 사용자 지정 프로바이더를 관리합니다. | `0` |
| `models BACKEND` | `claude`, `codex`, `antigravity`, API 프로바이더나 사용자 지정 프로바이더 이름 | 해당 백엔드에서 사용할 수 있는 모델 ID와 표시 이름을 나열합니다. | `0` |
| `remote` | `login [--share summary\|full]`, `status`, `push [--dry-run]`, `logout`, `rm KEY` | GitHub로 로그인하거나 로그아웃하고, 연결 상태를 확인하거나, 업로드할 결과를 미리 보고 올립니다. `rm`은 16진수 64자리 재사용 키 `KEY`의 기록을 삭제합니다(소유자만 가능). [팀 리뷰 저장소와 CI](../guides/team-and-ci.md)를 참고하세요. | 성공 시 `0` |
| `remote team` | `create NAME`, `list`, `use NAME_OR_ID`, `join CODE`, `members`, `leave` | 팀을 만들거나 가입하면 그 팀을 사용합니다. 소속 팀 목록을 보거나 팀을 선택하고, 선택한 팀의 팀원 목록을 보거나 팀에서 나갈 수도 있습니다. | 성공 시 `0` |
| `remote team` (소유자) | `delete NAME_OR_ID`, `invite`, `role LOGIN owner\|member`, `remove LOGIN [--purge]` | 팀을 삭제하거나, 선택한 팀의 일회용 초대를 발급하고 팀원 역할을 바꾸거나 팀원을 내보냅니다. `--purge`를 지정하면 해당 팀원이 올린 기록도 삭제합니다. | 성공 시 `0` |
| `remote token` (소유자) | `add NAME --scopes read[,publish]`, `list`, `revoke NAME [--purge]` | 선택한 팀의 CI 토큰을 발급·조회·폐기합니다. 토큰 값은 발급할 때 한 번만 표시합니다. `--purge`를 지정하면 해당 토큰으로 올린 기록도 삭제합니다. | 성공 시 `0` |
| `doctor` | `--repo PATH` | Verify를 실행할 준비가 됐는지 확인합니다. 상태 디렉터리, 스키마, 제한 설정, 에이전트 로그인과 API 키, 팀 리뷰 저장소, 데스크톱 앱과 새 릴리스를 점검합니다. | `0` 준비됨, `1` 심각한 오류 |
| `limits` | `--signoff-idle-grace SECONDS` | 같은 상태 디렉터리를 쓰는 Run에 공통으로 적용할 한도를 `$STATE/limits.json`에서 조회하거나 설정합니다. | `0` |
| `prune` | `[--older-than DURATION]`, `[--dry-run]` | 처리할 요청이 남아 있지 않은 Run(`GREEN`/`RED`/`ERROR`/`INCOMPLETE`)의 임시 출력 폴더를 삭제하고 Agent 세션을 정리합니다. `--older-than`을 생략하면 정리 대상인 Run은 완료된 시점과 관계없이 모두 정리하며, `YELLOW` 및 실행 중 Run은 건너뜁니다. | `0` |
| `monitor [PATH \| --repo PATH \| --all]` | `--json` | 데스크톱 앱의 **Verify**를 엽니다. `PATH`나 `--repo PATH`를 지정하면 처음에 해당 브랜치나 프로젝트 폴더를 선택합니다. 기본값인 `--all`은 아무 항목도 선택하지 않습니다. `--json`을 쓰면 앱을 열지 않고 현재 목록을 출력합니다. `branches`에는 브랜치별 Run 목록, `selected`에는 선택한 항목(없으면 `null`), `unreadable`에는 읽지 못한 항목이 담깁니다. | `0` |
| `review [REQUEST_ID]` | `--repo PATH` \| `--all`, `--reviewer NAME` | **Review**에서 대기 중인 가장 최근 Human 리뷰를 엽니다. `REQUEST_ID`를 지정하면 필터에 해당하지 않아도 그 요청을 바로 엽니다. | `0` |

`verify`와 `run` 결과에는 [브라우저에서 Verify와 Review를 여는 링크](../agent-plugin/plugin.md#browser)가 나옵니다. Artifactize를 실행한 컴퓨터에서 링크를 여세요. `verify_url`은 해당 Run의 Verify 링크입니다. `review_urls`에는 승인 대기 중인 요청(`WAITING_HUMAN` 또는 `DEFERRED`)의 ID별로 Review 링크가 나옵니다. 대기 중인 요청이 없으면 빈 객체입니다.

JSON으로 출력하면 Run 접수 결과, 전체 기록, 취소 응답, 목록의 각 항목, 실시간 출력의 `update`와 `outcome`에서 두 필드를 확인할 수 있습니다. 일반 텍스트로 출력할 때 `--wait`나 `--watch` 없이 실행한 `verify`와 `run list`는 링크를 표준 오류로 출력합니다. 스크립트에서는 이전처럼 표준 출력에서 Run ID나 표를 읽으면 됩니다. 로컬 서버를 시작하지 못해도 Run 결과는 바뀌지 않습니다. 새 링크가 필요하면 `artifactize run show RUN_ID`를 실행하세요.

`run show`와 `run_show`는 새 Run을 어디서 시작했는지 `origin`에 표시합니다. 값은 `{"kind":"cli"}` 또는 `{"kind":"mcp"}`입니다. Chat에서 MCP 플러그인으로 제출한 Run도 MCP에서 시작한 것으로 표시합니다.

## 팀 리뷰 저장소 인증과 공유 수준 {#remote-sharing}

`remote login`은 GitHub 기기 인증을 사용합니다. `remote logout`을 실행하면 현재 세션을 무효화하고 로컬에 저장한 인증 정보도 지웁니다. 상태 디렉터리마다 공유 수준과 사용할 팀을 따로 설정합니다. 프로젝트 파일에서는 설정하지 않습니다.

| 환경 변수 | 용도 |
|---|---|
| `ARTIFACTIZE_REMOTE` | 서비스 주소입니다(기본값 `https://api.artifactize.dev`). `off`로 설정하면 팀 리뷰 저장소를 사용하지 않습니다. |
| `ARTIFACTIZE_REMOTE_TOKEN` | 팀에서 발급한 CI 토큰입니다. 로컬에 저장한 세션보다 우선하며, 토큰을 발급한 팀을 사용합니다. |
| `ARTIFACTIZE_REMOTE_SHARE` | `summary`(기본값) 또는 `full`로 지정해 저장된 공유 수준을 덮어씁니다. |

공유 수준에 관계없이 최상위 `executionPaths`가 있으면 포함합니다. `summary`는 `execution.provenance.repoPath`와 `execution.provenance.executionPaths`를 담은 `execution` 객체 전체를 제외합니다. `full`은 실행 중에 수집한 출력이나 로컬 체크아웃 경로가 들어갈 수 있는 `execution` 객체를 포함합니다. 어느 수준에서도 Git 원격 URL이나 다른 저장소 식별자를 별도로 붙이지 않습니다.

## 상태 디렉터리, 캐시, `limits.json` {#state-cache-and-limits}

Verify는 로컬 Run 기록, 캐시, Agent 리뷰 대화, 팀 리뷰 저장소 설정을 저장소 바깥의 상태 디렉터리에 보관합니다. 경로 우선순위는 `--state-dir PATH` → `$ARTIFACTIZE_STATE_HOME` → `$XDG_STATE_HOME/artifactize` → Windows의 `%LOCALAPPDATA%\artifactize` 또는 Linux·macOS의 `~/.local/state/artifactize`입니다. Microsoft Store 패키지는 별도 상태 디렉터리를 사용합니다. Chat 대화와 데스크톱 앱에 저장한 API 키는 Verify 상태와 별도로 보관합니다. 로그인 정보는 Claude Code, Codex CLI 같은 각 에이전트의 CLI가 따로 보관합니다.

같은 상태 디렉터리를 사용하는 모든 Run에 공통으로 적용할 한도가 필요하면 `$STATE/limits.json`에서 설정하세요.

```json
{
  "backends": { "codex": 4, "openai": 16 },
  "signoffIdleGraceSeconds": 120,
  "agentSessions": { "enabled": true }
}
```

| 설정 | 기본값 | 설명 |
|---|---|---|
| `backends.<name>` | 무제한 | 백엔드별로 동시에 실행할 수 있는 Agent 리뷰 수를 설정합니다. 같은 상태 디렉터리를 쓰는 모든 Run이 이 한도를 공유합니다. |
| `signoffIdleGraceSeconds` | `120` | 담당자가 없는 승인 요청만 남으면 잠시 기다립니다. 이 설정으로 `YELLOW`로 종료하기까지의 대기 시간을 초 단위로 지정합니다(자세한 동작은 [승인과 Run의 종료](../concepts/runs.md#sign-offs-and-the-end-of-a-run) 참고). |
| `agentSessions.enabled` | `true` | `$STATE/agent-sessions/`에 Agent 리뷰 대화를 저장합니다. |
| `agentSessions.maxBytes` / `targetBytes` | 자동 | `$STATE/agent-sessions/`를 자동 정리할 때 적용할 최대 용량과 정리 후 목표 용량을 바이트 단위로 설정합니다. |

## MCP stdio 서버 (`artifactize mcp`) {#mcp-stdio-server}

Chat을 포함해 MCP에서 Verify를 사용하려면 `artifactize mcp`에 연결해야 합니다. 이 서버는 표준 입출력(stdio)으로 검증, 조회, 플러그인 도구를 제공합니다. 도구를 호출할 때마다 다음 순서로 프로젝트를 찾습니다.

1. 호출할 때 `project` 인자를 지정했다면 그 절대 경로를 먼저 사용합니다.
2. 그다음에는 서버를 시작할 때 `--repo PATH`로 지정한 경로를 사용합니다. 호스트가 MCP 서버를 프로젝트 폴더 밖에서 실행한다면, 서버를 수동으로 등록할 때 이 옵션을 쓰세요.
3. 호스트가 알려 주는 첫 번째 MCP 루트를 사용합니다. 이 루트는 로컬 폴더여야 합니다.
4. 호스트가 루트를 알려 주지 않으면 서버를 시작한 디렉터리를 사용합니다. 플러그인 폴더에서 시작한 경우는 제외합니다.

프로젝트를 자동으로 찾지 못하면 호출할 때마다 `project`를 지정하세요. 예를 들어 Codex는 설치한 플러그인의 폴더에서 `--repo` 없이 서버를 시작합니다. 호스트가 나중에 루트를 바꾸더라도 이미 시작한 Run의 프로젝트는 바뀌지 않습니다.

### MCP 서버 등록 {#register-the-mcp-server}

Claude Code와 Codex에서는 [플러그인](../agent-plugin/plugin.md)을 설치하면 서버가 자동으로 등록됩니다. 프로젝트 폴더에서 수동으로 등록하려면 다음 명령을 실행하세요.

```sh
claude mcp add --transport stdio --scope project artifactize -- artifactize mcp   # Claude Code
codex mcp add artifactize -- artifactize mcp                                      # Codex CLI
```

### 에이전트가 할 수 있는 일 제한하기 {#limit-what-an-agent-can-do}

두 옵션으로 서버의 범위를 좁힐 수 있습니다. 둘 다 지정하지 않으면 꺼져 있습니다.

- `--read-only`는 읽기 전용으로 표시된 조회 도구만 등록합니다. `verify`, `run_cancel`, `status`, `plugin_add`, `plugin_remove`는 목록에 나오지 않고 호출도 거부되므로, Run이 시작되지 않고 프로젝트가 선언한 명령도 실행되지 않습니다.
- `--confine`은 `project` 인자가 링크를 따라간 뒤 `--repo` 폴더이거나 그 안의 폴더일 때만 받아들이고, 그 밖의 폴더는 허용된 폴더를 알려 주는 메시지와 함께 거부합니다. `--repo`가 있어야 합니다.

예를 들어 에이전트가 이 프로젝트의 Run을 읽기만 하게 하는 서버는 다음과 같이 등록합니다.

```sh
claude mcp add --transport stdio --scope project artifactize -- artifactize mcp --repo "$PWD" --read-only --confine
```

### 검증 및 조회 도구 {#verification-and-inspection-tools}

Run을 제출할 때는 `verify`, 조회할 때는 `run_show`, 취소할 때는 `run_cancel`을 사용합니다. 그 밖의 도구는 프로젝트나 리뷰 상태를 조회하거나 프로젝트의 플러그인을 관리합니다. 모든 도구에서 `project`를 지정할 수 있습니다. `run_show`를 포함한 조회 도구에서는 결과를 페이지별로 받을 때 `cursor`도 지정할 수 있습니다.

| 도구 | 인자 | 용도 |
|---|---|---|
| `verify` | **`scope`** (`{"kind":"all"}`, `{"kind":"artifact","artifactId":"..."}`, `{"kind":"eval","evalId":"..."}`, `{"kind":"artifacts","artifactIds":[...]}`, `{"kind":"evals","evalIds":[...]}`), 선택적 `request_key`, `comment`, `jobs`, `speculate`, `ignore_gates`, `profile_variables` | Run을 제출하고 Run ID를 즉시 반환합니다. Run ID는 일반 결과나 Task에 담깁니다. |
| `run_show` | **`run`**, 선택적 `summary`, `wait_for_action`, `seconds` (0~40초, 기본값 0) | Run 전체 기록 또는 조치가 필요한 항목을 요약해 보여 줍니다. `seconds`가 양수면 Run이 바뀌거나 끝날 때까지 지정한 시간만큼 대기합니다. `wait_for_action`을 쓰면 요약을 반환하며 `seconds`를 함께 지정할 수 없습니다. |
| `run_cancel` | **`run`** | 아직 끝나지 않은 Run의 취소를 요청합니다. |
| `status` | 선택적 `scope` (Selection 객체, 기본 `{"kind":"all"}`) | 현재 상태를 보여 주고, `verify`를 실행했을 때 각 eval을 새로 실행할지(`execute`), 이전 결과를 재사용할지(`reuse`), 선행 조건이 충족될 때까지 대기할지(`wait`), 실행이 막힐지(`blocked`) 알려 줍니다. |
| `config_check` | 없음 | `.artifactize/` 선언을 정적으로 검증합니다. |
| `config_expand` | 선택적 `artifact` | 각 Artifact(또는 하나)의 바인딩을 펼친 결과를 바인딩한 위치와 함께 반환합니다. 형식은 `config expand --json`과 같습니다. |
| `config_symbols` | 없음 | 전역 바인딩, 매크로 시그니처, 그래프의 입력과 출력을 `config symbols --json`과 같은 형식으로 반환합니다. |
| `config_tips` | 선택적 `artifact` | Artifact의 팁 본문과 그래프 안의 이름을, 지정하지 않으면 팁이 있는 모든 Artifact를 `config tips --json`과 같은 형식으로 반환합니다. |
| `plugin_list` | 없음 | 내장 플러그인과 프로젝트에 설치한 플러그인을 CLI JSON 형식으로 페이지별로 반환합니다. |
| `plugin_add` | `path` (폴더 절대 경로) | 플러그인을 설치합니다. `action: "added"`와 플러그인 namespace 및 상세 정보를 반환합니다. |
| `plugin_remove` | `namespace` | 프로젝트에 설치한 플러그인을 제거합니다. `action: "removed"`와 namespace를 반환합니다. |
| `config_graph` | 선택적 `scope` (Selection 객체), `impact` (불리언, 기본 `false`) | Artifact, eval, 순환 참조로 묶인 항목, 각 입력을 사용하는 eval을 조회합니다(`impact: true`를 지정하면 해당 Artifact에 의존하는 하위 항목도 표시). |
| `request_logs` | **`id`**, 선택적 `stream` (`"stdout"\|"stderr"\|"both"`), `tail`, `start`, `end`, `search` | 요청 `id`의 Runtime 출력 줄을 조회합니다. |
| `run_list` | 선택적 `limit` (기본 20), `offset` (기본 0) | 이 프로젝트에서 실행한 Run의 기록을 최신순으로 보여 줍니다. |
| `request_list` | 선택적 `run` | 이 프로젝트의 요청 목록을 조회하며, `run`을 지정하면 해당 Run의 요청만 보여 줍니다. |
| `request_show` | **`id`** | 저장된 요청의 전체 JSON을 조회합니다. |
| `session_show` | **`reference`**, 선택적 `summary` (불리언, 기본 `false`) | 저장된 Agent 리뷰 대화(또는 요약)를 조회합니다. |
| `tools_check` | 선택적 `eval`, 또는 `artifact`, `audience` (`"agent"\|"human"`), `tool` | 선언된 리뷰 도구를 정적으로 검증합니다. |
| `doctor` | 없음 | Verify를 실행할 준비가 됐는지 확인합니다. 로컬 상태, 에이전트 로그인과 API 키, 팀 리뷰 저장소, 데스크톱 앱과 최신 릴리스를 점검합니다. |
| `models` | **`provider`** | 내장 또는 사용자 지정 프로바이더의 모델 ID 목록을 조회합니다. |
| `remote_status` | 없음 | 팀 리뷰 저장소 로그인 상태, 현재 사용하는 팀, 서비스 연결 가능 여부를 확인합니다. |
| `cache_show` | **`key`**, 선택적 `history` (불리언, 기본 `false`) | 64자리 16진수 재사용 키의 캐시 기록을 조회합니다. |

프로젝트를 검증하려면 `verify`에 `{"scope":{"kind":"all"}}`을 넘기세요. 호출 결과로 받은 `run` ID는 따로 보관하세요. 제출이 곧 검증 판정은 아니며, 호스트 연결을 끊어도 Run은 계속 실행됩니다. 같은 프로젝트에서 `request_key`와 나머지 인자를 그대로 넘겨 다시 호출하면 같은 Run을 돌려줍니다. 같은 키에 다른 인자를 넘기면 호출이 거부됩니다. 저장된 요청의 결과는 `request_show`, runtime 출력은 `request_logs`로 확인합니다. Run을 취소하려면 `run_cancel`을 호출하세요.

이번 Run에서만 다른 profile 분기를 선택하려면 `profile_variables`를 지정하세요. 예를 들어 `{"scope":{"kind":"all"},"profile_variables":{"REVIEW_TIER":"cheap"}}`으로 호출합니다. profile에서 `match`로 읽는 변수만 지정할 수 있습니다. 선언한 분기 이름을 쓰거나, 기본 분기를 선택하려면 `null`을 넘기세요. 생략한 변수는 서버 환경에서 읽습니다. 서버 환경이나 eval 도구의 환경은 바뀌지 않습니다. Run에 적용한 값은 전체 JSON의 `definitions.environment`와 요약의 `profile_variables`에 표시합니다. 같은 `request_key`에 다른 값을 지정하면 호출을 거부합니다.

`{"run":"RUN_ID","summary":true}`로 Run 상태(`state`), 상태별 요청 수(`counts`), 조치가 필요한 요청(`requests_needing_action`), 승인할 요청(`waiting_signoffs`), Run 종료 시 충족하지 못한 의무(`unmet_obligations`)를 확인하세요. 조치 목록에는 요청 ID, eval ID, 요청 상태가 나옵니다. `BLOCKED`에는 진행을 막는 이유나 선행 조건도 표시합니다. `ERROR/SUPERSEDED`는 `ERROR` 건수에 포함하되 조치 목록에는 넣지 않습니다. 승인 목록에는 요청 ID, eval ID, 상태가 나옵니다. `DEFERRED` 승인은 사람에게 넘기고 에이전트는 승인 결과를 기다리지 않습니다. 자세한 내용은 Run 전체 기록 대신 `request_show`나 `request_logs`에서 해당 요청을 열어 보세요.

실패한 요청이 생기거나 실행할 자동 eval가 없어지거나 Run이 끝날 때만 결과를 받으려면 `{"run":"RUN_ID","wait_for_action":true}`를 호출하세요. 요약의 `action`에 반환 이유를 표시합니다. `request_failed`는 요청 실패, `no_machine_work`는 자동 eval가 끝나고 승인만 남은 경우, `settled`는 Run 종료입니다. Task를 지원하지 않는 호스트에서는 최대 40초까지 기다립니다. `action`이 `null`이면 아직 조치할 일이 없습니다. Task를 지원하는 호스트는 Run에 연결된 Task를 먼저 받고, 완료 시 `notifications/tasks` 또는 `tasks/get`으로 요약을 받습니다. 대기를 취소하거나 연결을 끊어도 Run은 계속 실행됩니다.

호스트가 MCP Tasks 확장(2026-07-28)을 지원한다고 알리면 `verify`는 Task를 반환합니다. Run ID는 `_meta["dev.artifactize/run"]`에 들어 있습니다. Run이 끝나면 결과가 `GREEN`, `RED`, `YELLOW`, `INCOMPLETE`, `ERROR` 중 무엇이든 Task 상태는 `completed`가 됩니다. 완료 결과에는 `run`과 `outcome`이 담깁니다. Run을 직접 취소한 경우 `outcome`은 `CANCELLED`입니다. `failed`는 JSON-RPC 오류, `cancelled`는 Task 자체를 취소했다는 뜻입니다. Task를 취소해도 Run은 취소되지 않습니다.

MCP에서는 Human 승인을 요청하지 않으며 Task도 `input_required` 상태가 되지 않습니다. `YELLOW`가 나오면 대기를 멈추고 사람이 Review에서 승인할 수 있도록 안내하세요. 완료된 `verify` Task의 `waiting_signoffs`에는 승인 요청 일부가 나옵니다. 아직 답하지 않은 승인 요청 전체는 `run_show`에 `summary: true`를 넘겨 확인하세요.

대화에는 `verify_url`과 `review_urls`의 링크를 올리세요. 두 필드는 `verify`와 `run_cancel` 결과, `run_show`의 각 페이지, `run_list`의 각 항목에 나옵니다. Task를 받으면 처음에는 `_meta`에서, 나중에는 완료 결과에서 확인할 수 있습니다. 응답 하나에는 링크가 일부만 나올 수 있습니다. 대기 중인 요청의 Review 링크를 모두 보려면 `run_show`에 `summary: true`를 넘기세요. 전체 페이지를 이어 붙인 JSON에서 `review_urls`를 확인하세요.

성공한 `verify`, `run_show`, `run_cancel` 결과에는 Run이 `artifactize:run/RUN_ID` 링크로 담기므로, 호스트는 결과를 파싱하지 않고도 Run을 보여 줄 수 있습니다. 같은 프로젝트의 어떤 호스트든 이 링크를 `resources/read`로 읽을 수 있으며, 기다리지 않고 바로 `run_show`의 전체 JSON을 돌려받습니다. 한 번의 응답에 담기지 않을 만큼 큰 Run은 `run_show`로 페이지를 나눠 읽으세요. 없는 Run이나 다른 URI는 invalid-params 오류가 됩니다.

모든 도구는 `title`과 구조화된 결과의 `outputSchema`를 선언합니다. `isError`인 결과에는 그 대신 `{"code":...,"message":...}`가 담깁니다. 서버는 결과, 오류 메시지, 로그에서 관리 중인 자격 증명을 가립니다. 조회 도구는 JSON을 페이지별로 나눠 `entries`와 `next_cursor`가 들어 있는 객체(`{"encoding":"json","entries":[{"offset":0,"text":"..."}],"next_cursor":...}`)로 반환합니다. 응답의 `next_cursor` 값을 다음 호출의 `cursor`에 넣어 `null`이 나올 때까지 반복 호출하세요. 모든 페이지를 받은 뒤 `entries[].text`를 순서대로 합쳐 JSON으로 파싱합니다. `wait_for_action`의 요약이 여러 페이지라면 `run_show`에 `summary: true`와 `cursor`를 넘겨 이어서 읽으세요. 그 사이 요약이 바뀌었다면 처음부터 다시 조회하세요. `config_check`로 선언을 검증하는 방법은 [Hey Arti](../agent-plugin/plugin.md#hey-arti-shape-and-audit-your-project)를 참고하세요. 에이전트가 검증 루프에서 `verify`, `run_show`, `request_show`, `request_logs`를 조합해 호출하는 방법은 [Focus then sweep](../agent-plugin/plugin.md#focus-then-sweep-iterate-on-red-evals)을 참고하세요.

MCP에서는 `remote_status`로 상태만 확인할 수 있습니다. 로그인과 로그아웃, 팀과 CI 토큰 관리, 팀 결과 업로드와 삭제는 사람이 직접 수행하세요. 키 저장, Human 승인 요청의 담당 지정·담당 해제·판정 제출, `prune`, `cache rm`, `session send`도 MCP에서는 지원하지 않습니다.

## Chat CLI {#chat-cli}

`artifactize-chat`은 `artifactize-chat-daemon`을 통해 작업 공간의 대화와 ACP 에이전트를 관리합니다. Chat을 실행할 컴퓨터에 두 프로그램을 모두 설치하세요. 설정 방법과 예시는 [터미널에서 Chat 사용하기](../guides/interfaces.md#chat-from-the-terminal)를 참고하세요. 모든 명령에서 `--host ssh://[user@]host[:port]`로 원격 Chat에 연결할 수 있습니다. 로컬 Chat에 별도 상태 디렉터리를 지정하려면 `--state-dir PATH`를 쓰세요. `--host`와 함께 쓸 수는 없습니다. `--json`을 쓰면 결과와 실시간 이벤트가 JSON Lines로 출력됩니다.

`run`과 `send`에는 `--agent AGENT`로 ACP 코딩 에이전트를, `--backend BACKEND --model MODEL [--effort EFFORT]`로 직접 연결할 모델을 지정할 수 있습니다. 대상을 지정하지 않으면 `run`은 작업 공간의 기본 대상을 사용합니다(사용 가능한 기본 대상이 있는 경우). `send`는 세션에서 이미 쓰고 있는 대상을 그대로 사용합니다.

| `artifactize-chat` 명령 | 용도 |
|---|---|
| `ls [--worktree PATH] [--query TEXT]` | 세션 목록을 표시합니다. 작업 공간이나 검색어로 좁힐 수 있습니다. |
| `run WORKSPACE MESSAGE [--detach]` | 세션을 만들어 첫 메시지를 보냅니다. 세션 ID를 출력하고, `--detach`가 없으면 답변을 실시간으로 보여 줍니다. |
| `attach SESSION` | 저장된 대화를 보여 주고, 연결을 끊을 때까지 새 내용도 이어서 표시합니다. |
| `send SESSION MESSAGE` | 메시지를 보냅니다. 응답을 실시간으로 보려면 `attach`를 사용하세요. |
| `logs SESSION` | 저장된 대화만 읽습니다. |
| `projects` | 찾은 프로젝트와 워크트리 목록을 표시합니다. |
| `move SESSION WORKSPACE` | 대화는 그대로 두고 다음 작업부터 다른 작업 공간을 사용합니다. |
| `remove SESSION` | 작업 중이 아닌 세션을 대화와 함께 삭제합니다. |
| `stop SESSION` | 진행 중인 작업과 그 작업에서 응답을 기다리는 권한 요청을 취소합니다. |
| `permission SESSION REQUEST OPTION` | 제시된 선택지의 ID를 넘겨 대기 중인 권한 요청에 응답합니다. |
| `chat-agent list` / `chat-agent probe AGENT [--refresh]` | 등록된 에이전트 목록을 표시하거나 특정 에이전트의 사용 가능 여부와 설정을 확인합니다. |
| `chat-agent add AGENT COMMAND [--name NAME] [--arg ARG]... [--env NAME=VALUE]...` / `chat-agent remove AGENT` | 사용자 지정 ACP 실행 명령을 등록하거나 제거합니다. |
| `chat-agent registry` / `chat-agent install DESCRIPTOR` | 레지스트리 항목을 표시하거나 검토한 JSON 파일에 적힌 에이전트를 그대로 설치합니다. |
| `chat-agent trust list` / `chat-agent trust check AGENT WORKSPACE` | Workspace Trust 기록을 표시하거나, 해당 작업 공간에서 에이전트 실행을 신뢰하도록 설정했는지 확인합니다. |
| `chat-agent trust grant WORKSPACE REQUIREMENT` / `chat-agent trust revoke AGENT SCOPE` | 검토한 요청 JSON 파일을 넘겨 신뢰를 허용하거나, 범위를 적은 JSON 파일을 넘겨 신뢰를 취소합니다. |
| `login AGENT` / `logout AGENT` | Chat을 실행하는 컴퓨터에서 에이전트 CLI의 로그인이나 로그아웃을 실행합니다. **Settings → Agents**와 같습니다. |
| `models AGENT` | ACP 에이전트에서 제공하는 모델과 설정 옵션을 확인합니다. |
| `doctor` | Chat 에이전트 목록과 Workspace Trust 기록을 표시합니다. 에이전트를 실행하지는 않습니다. |
| `plugins [--configure FILE]` | Chat 플러그인 목록을 표시하거나 JSON 배열로 목록 전체를 바꿉니다. [Chat을 Verify에 연결하기](../guides/interfaces.md#connect-chat-to-verify)를 참고하세요. |
