# fingerprint와 재사용 {#fingerprints-and-reuse}

`artifactize verify`는 eval의 재사용 키가 저장된 `GREEN` 또는 `RED` 판정의 키와 일치하면 eval을 다시 실행하지 않고 그 판정을 재사용할 수 있습니다. 입력이 그대로인 것만으로는 부족합니다. 예를 들어 Live Artifact를 확인하는 runtime eval이나 fingerprint가 꺼진 eval에는 재사용 키가 없습니다.

## fingerprint (`artifactsum`, `script`, `false`) {#fingerprints-artifactsum-script-false}

Artifact를 선언할 때 상태를 식별하는 데 쓸 fingerprint를 지정합니다.

- **기본값 (로컬 대상의 `artifactsum`)**: `folder`, `file`, `aspect` Artifact에서 `fingerprint`를 생략하면 해당 Artifact에 포함된 파일의 SHA-256 해시를 계산합니다.
  - **폴더(Folder)**를 대상으로 지정하면 Artifactize는 `path` 아래에서 제외 규칙에 해당하지 않는 파일을 해시합니다. 기본 제외 목록(`.git`, `target/`, `node_modules/`, `__pycache__/`, `*.pyc`), `.gitignore` 규칙에 맞는 경로, 그리고 선언된 모든 `parts`(폴더, 파일, Aspect 모두 포함)의 대상 경로는 자동으로 제외합니다. `fingerprint = { files = ["src"], ignore = ["*.log"] }`로 대상 경로를 좁히거나 제외 패턴을 추가할 수 있습니다. 기본 제외 목록, `.gitignore`, `ignore`는 디렉터리를 탐색할 때 적용됩니다. `files`에 직접 지정한 파일은 기본적으로 해시 대상에 포함합니다. 다만 파일이나 Aspect로 선언한 하위 Artifact의 파일은 해시 대상에서 뺍니다. 폴더로 선언한 하위 Artifact 안의 경로는 `files`에 직접 지정할 수 없습니다.
  - **파일(File)** Artifact에서는 대상 파일 하나의 해시만 계산합니다.
  - **Aspect**는 `select`로 고른 경로들만(하위 `parts` 제외) 해시합니다.
  - **선언** 대상(`path`로 `.artifactize/` 안의 폴더나 파일을 지정)이면 기본값으로 **선언 fingerprint**를 씁니다. 그곳의 선언을 펼쳤을 때 선언되는 내용, 곧 Artifact마다의 평가 기준과 관계를 해시합니다. 주석, 레이아웃, 같은 선언으로 펼쳐지도록 고친 매크로, `tags`, 제목, profile 같은 실행 옵션은 이 값을 바꾸지 않습니다.
- **사용자 지정 스크립트**:
  ```rust
  fingerprint = script(command = "python3", args = ["hash.py"], files = ["input.txt"], timeout_ms = 10000)
  ```
  명령은 Artifact의 실행 기준 폴더에서 실행되며 표준 입력(`stdin`)으로 `{"version": 1, "artifactId": "<name>"}` JSON을 받습니다. 스크립트는 종료 코드 `0`으로 끝나야 하며 표준 출력(`stdout`)에 일관된 한 줄짜리 fingerprint 토큰 하나만 출력해야 합니다. `verify`와 `status` 모두 이 스크립트를 실행할 수 있습니다. `files`에는 스크립트를 실행하기 전에 필요한 파일을 적으며, 경로는 명령을 실행하는 폴더를 기준으로 지정합니다. 이 필드는 생략할 수 있으며, 여기에 적은 파일은 자동으로 해시하지 않습니다. **Live** Artifact에서 `fingerprint`를 생략하면 스냅샷이 없어 재사용 키를 만들지 않습니다. Live 대상의 현재 상태(예: 배포된 커밋 SHA)를 스냅샷으로 출력하는 스크립트를 선언할 수 있습니다. 스냅샷이 바뀌지 않으면 Agent나 Human 리뷰의 이전 결과를 재사용합니다. `runtime` eval의 대상이나 하위 `parts`, 입력 가운데 Live Artifact가 있으면 재사용 키를 만들지 않습니다. 따라서 스냅샷 스크립트가 있어도 기존 판정을 재사용할 수 없습니다. 실행 대상으로 고른 eval을 새로 실행하려면 선행 조건을 충족해야 합니다. `--reuse-only` 적용 대상인 eval은 새로 실행하지 않습니다.
- **재사용 끄기**: `fingerprint = false`를 선언하면 해당 Artifact와 이를 참조하는 모든 eval에서 캐시 저장 및 재사용을 끕니다. 이 eval들은 재사용 키가 없어 결과를 재사용할 수 없습니다. 선택한 eval을 새로 실행하려면 선행 조건을 충족해야 합니다. `--reuse-only` 적용 대상인 eval은 새로 실행하지 않습니다.

## 재사용 키 (Reuse key) {#the-reuse-key}

각 eval의 **재사용 키**는 다음 네 가지를 조합한 64자리 16진수 해시입니다.

1. **eval 정의 해시**: eval의 `kind`(`runtime`, `agent`, `human`). Agent와 Human eval은 `instruction`, Agent eval은 `red_at`, runtime eval은 `command`, `args`, `deps`를 넣습니다.
2. **대상 Artifact**: 이름, 종류(`folder`, `file`, `aspect`, `live`), 현재 fingerprint.
3. **대상 Artifact의 모든 하위 `parts`**(재귀 포함): 각 하위 Artifact의 이름, 종류, fingerprint. 하위 Artifact가 없던 대상에 하나를 추가하거나 하나만 남은 하위 Artifact를 제거하면 재사용 키가 바뀝니다. 그 하위 Artifact를 이미 입력으로 직접 가리키고 있었어도 마찬가지입니다. 따라서 하위 Artifact가 바뀌면 해당 하위 Artifact와 상위 Artifact의 eval을 다시 실행합니다. 상위 Artifact에 속한 파일만 바뀌었다면, 구성 관계만으로 하위 Artifact의 eval까지 다시 실행하지는 않습니다. 다만 하위 Artifact의 eval이 상위 Artifact를 직접 가리키면 다시 실행합니다.
4. **직접 입력**: 재사용 키에는 eval이 instruction, runtime `args`, `deps`에서 직접 가리키는 입력 Artifact의 이름, 종류, fingerprint만 넣습니다. 직접 참조한 입력 Artifact를 거쳐 간접적으로 연결된 Artifact는 재사용 키에 넣지 않고 Run 통과 요건을 확인할 때만 살핍니다.

재사용 키가 있는 `runtime` eval이 끝나면 Artifactize는 내장 해시 값을 다시 확인합니다. 평가 대상이나 직접 입력에 지정한 fingerprint 스크립트도 다시 실행합니다. 해당 Artifact가 `parts`에 속해 있어도 마찬가지입니다. `parts`를 통해서만 포함한 하위 Artifact도 몇 단계 아래에 있든 재사용 키에 fingerprint를 넣습니다. 다만 이때는 스크립트를 다시 실행하지 않고 이번 Run을 준비할 때 받은 토큰을 씁니다. 이 스크립트로만 알 수 있는 변경 사항은 명령이 끝날 때가 아니라 다음 스캔에서 확인합니다.

### eval 정의 해시를 바꾸지 않는 항목 {#what-does-not-change-the-eval-definition-hash}

실행 옵션과 표시용 메타데이터는 eval 정의 해시에서 제외되므로, 평가 기준을 바꾸지 않고 실행 설정을 조정할 수 있습니다.

- Agent profile: `backend`, `model`, `reasoning`, `timeout_ms`, `max_tokens`, `max_tool_calls`, profile 이름, 환경 변수가 Run에서 고른 분기. 다른 profile로 만든 결과도 재사용하지만 구분해서 기록합니다. 결과에는 Run이 요청한 profile과 결과를 만든 profile이 함께 남고, `verify` 요약에서 그런 결과의 수를 보여 줍니다(`2 produced by another profile`).
- eval의 `title`, 주석, `mutex` 태그, Artifact의 `tags`, 실제 디스크 경로, toolset. (선언을 대상으로 하는 Artifact는 선언 fingerprint로 그 의미를 따라가므로, 그곳에서 eval의 평가 기준을 고치면 fingerprint가 바뀝니다.)

재사용 키에는 실제 디스크 경로를 넣지 않습니다. 따라서 Artifact 이름과 종류, fingerprint, 평가 기준만 같으면 다른 워크트리나 복제본에서도 결과를 재사용할 수 있습니다. [팀 리뷰 저장소](../guides/team-and-ci.md)를 쓰면 팀원의 개발 환경과 CI에서도 같은 결과를 쓸 수 있습니다. 이때 Git 저장소별로 나누지 않고 팀 안에서 재사용 키를 찾습니다.

## 완료된 결과 재사용과 `--force` {#completed-result-reuse}

- **최신 기록 선택 및 실행 중인 작업의 결과 공유**: eval이 끝날 때 확인한 입력이 실행 전과 같으면 `GREEN` 또는 `RED` 판정을 해당 재사용 키로 저장합니다. 오류가 나거나 취소된 eval의 결과는 저장하지 않습니다. [미리 실행한 eval](runs.md#speculation)의 결과는 선행 조건을 확인하기 전에 로컬 캐시에 먼저 저장될 수 있습니다. 나중에 선행 eval이 실패하면 미리 실행한 eval의 결과를 무효로 처리해 다시 쓰지 않습니다. 전체 Run을 나중에 취소하더라도 이미 저장한 정상 결과는 그대로 남습니다. 팀 리뷰 저장소는 평가 완료 시각이 아니라 서버에 업로드된 시각(`publishedAt`)을 기준으로 키마다 최신 기록 하나만 보관합니다. `verify`는 일치하는 결과를 비교할 때 공유 기록은 업로드 시각을, 로컬에만 있는 기록은 평가 완료 시각을 기준으로 삼습니다. 완료된 결과가 아직 없는 경우도 있습니다. 이때 같은 상태 디렉터리에서 재사용 키와 실행 프로필이 같은 `runtime` 또는 `agent` 작업이 진행 중일 수 있습니다. `--force`를 쓰지 않은 Run에서는 Artifactize가 새 작업을 시작하는 대신 이미 진행 중인 작업의 결과를 해당 Run에 반영합니다.
- **변경 내역 확인**: 재사용 키가 있는 eval에 재사용할 결과가 없으면 `artifactize status`는 로컬 캐시를 확인합니다. 이때 전체 eval ID와 평가 기준이 현재 eval과 일치하는 기록 중 가장 최근 것을 고릅니다. 이전 기록이 있으면 저장된 fingerprint를 현재 값과 비교해 어떤 입력 Artifact가 바뀌었는지, 대상 파일에 변경이 있는지 알려 줍니다. `status`는 `artifactsum` 기록에 파일 목록이 있으면 바뀐 개별 파일을 나열하고, 스크립트를 썼다면 fingerprint가 바뀌었다고만 표시합니다.
- **강제 재실행 (`--force`)**: `artifactize verify SELECTOR --force`를 실행하면 직접 선택한 항목 가운데 실행 가능한 eval은 캐시 결과나 이미 실행 중인 작업의 결과를 쓰지 않고 다시 실행합니다. 이 규칙은 선택한 Artifact의 하위 `parts`에도 적용되지만 선행 의존성에는 적용되지 않습니다. 해당 Run 전체에서 팀 리뷰 저장소 조회도 건너뜁니다. 그래도 새로 완료된 `GREEN` 또는 `RED` 결과는 로컬 캐시에 저장하고 팀 리뷰 저장소에 올릴 수 있습니다.
