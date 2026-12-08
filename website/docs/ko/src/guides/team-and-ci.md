# 팀 리뷰 저장소와 CI {#team-review-store-and-ci}

GitHub로 로그인하고 Artifactize 팀을 만들거나 가입하면 팀원과 CI가 리뷰 결과를 공유할 수 있습니다. 따로 서버를 설치할 필요는 없습니다. Artifactize 팀은 GitHub 조직과 별개입니다. 팀마다 [재사용 키](../concepts/reuse.md#the-reuse-key) 하나에 기록 하나를 보관합니다. 같은 팀이라면 Git 저장소가 달라도 조건이 맞는 결과를 재사용할 수 있습니다. 각 컴퓨터의 Run과 캐시는 계속 로컬에 보관합니다.

## 1. 로그인하고 팀 선택하기 {#sign-in-and-choose-a-team}

`artifactize remote login`을 실행하세요. Artifactize가 일회용 코드를 출력하고 브라우저에서 GitHub 기기 인증 페이지를 엽니다. 그 페이지에 코드를 입력하고 Artifactize를 승인하세요. 데스크톱 앱에서는 **Settings → Team store**에서 **Sign in with GitHub**를 누르세요.

다음 명령으로 팀을 만들고 팀원에게 보낼 초대 코드를 발급하세요.

```sh
artifactize remote team create "Example Team"
artifactize remote team invite
```

초대 코드는 7일 안에 한 번만 쓸 수 있습니다. 팀원은 로그인한 뒤 받은 코드를 `artifactize remote team join CODE`에 넣어 가입합니다. 팀을 만들거나 가입하면 바로 그 팀을 사용합니다. 소속 팀이 하나뿐이라면 따로 선택할 필요가 없습니다. 여러 팀에 속해 있고 선택한 팀이 없다면 로그인 상태는 유지되지만, 팀을 고르기 전까지 결과를 공유하거나 조회하지 않습니다.

```sh
artifactize remote team list
artifactize remote team use "Example Team"
artifactize remote status
```

팀 이름 대신 팀 ID로 선택할 수도 있습니다. 데스크톱 앱의 **Team store**에서는 **Create team**으로 팀을 만들고, **Join team**으로 가입하거나, 목록에서 사용할 팀을 고를 수 있습니다. **Sign out**을 누르거나 `artifactize remote logout`을 실행하면 현재 세션을 무효화하고 이 컴퓨터에서도 삭제합니다. 로그인과 팀 선택은 각 컴퓨터에서 설정하며 `.artf` 파일에 넣지 않습니다.

## 2. 결과 공유하기 {#share-results}

`verify`는 선택한 팀에서 재사용 키가 일치하는 판정을 찾습니다. 재사용 키가 있는 새 `GREEN` 또는 `RED` 판정은 팀에 업로드합니다. 로그인한 팀원이 제출한 Human 승인도 공유할 수 있습니다. `--force` 없이 시작한 Run에서 승인을 기다리는 중이라면, 다른 컴퓨터에서 같은 재사용 키의 승인을 올렸을 때 해당 요청이 처리될 수 있습니다. CLI를 켜 두고 진행 상황을 지켜볼 필요는 없습니다. 한 컴퓨터에서 리뷰를 맡아도 다른 컴퓨터의 담당 상태는 바뀌지 않습니다.

- **`summary`(기본값):** 판정과 issue(`GREEN`으로 끝난 Agent 리뷰의 issue 포함), 재사용 키, fingerprint, 선언된 profile, runtime의 `command`와 `args`를 공유합니다. 도구와 세션에 선언한 `execution_paths`의 해시, 토큰 사용량, 결과를 만든 주체와 리뷰어의 이름, Agent 세션 참조도 공유합니다. 로컬 체크아웃 경로나 실행 중에 수집한 runtime 출력은 보내지 않습니다. Agent 대화 전문은 어느 공유 수준에서도 올리지 않습니다.
- **`full`:** 저장된 실행 기록도 공유합니다. 로컬 체크아웃 경로와 실행 중에 수집한 `stdout`, `stderr`가 포함됩니다. 데스크톱에서는 로그인 전에 `full`을 고르세요. CLI에서는 `artifactize remote login --share full`을 실행하세요. 요약만 공유해도 명령, 인자, issue에 적은 민감한 정보가 함께 올라갈 수 있으니 주의하세요. 기록에 들어가는 필드는 [CLI 레퍼런스](../reference/cli-and-mcp.md#remote-sharing)를 참고하세요.

팀 리뷰 저장소는 Git 원격 URL이나 그 밖의 저장소 식별자로 기록을 구분하지 않습니다. 같은 키에는 평가를 마친 시각과 상관없이 **가장 최근에 업로드한** 기록이 남습니다. 90일 동안 읽거나 쓰지 않은 기록은 삭제합니다. 로컬 기록과 비교하는 방법과 `--force`의 동작은 [완료된 결과 재사용](../concepts/reuse.md#completed-result-reuse)에서 확인하세요.

이미 로컬에 있는 결과를 공유하려면 `artifactize remote push --dry-run`으로 업로드 대상을 확인한 뒤 `artifactize remote push`를 실행하세요. 상태 디렉터리 전체에서 재사용 키별로 가장 최근에 생성된 로컬 `GREEN` 또는 `RED` 판정을 대상으로 삼습니다. 팀 리뷰 저장소에서 내려받은 기록은 다시 올리지 않습니다.

저장소에 연결할 수 없거나, 제한 시간 안에 응답이 없거나, HTTP 5xx 오류가 나면 경고를 남기고 로컬에서만 검증을 계속합니다. `verify --wait`로 경고를 확인할 수 있습니다. 인증 또는 권한 오류(401, 403), TLS 오류, 잘못된 설정 때문에 검증을 멈추면 Run은 `ERROR`로 끝납니다(`verify --wait` 또는 `run show RUN_ID --wait`의 종료 코드 `2`). 세션이나 CI 토큰이 유효한지, 아직 팀에 속해 있는지 확인하세요. 팀에 접근할 권한을 잃었다면 일치하는 기록이 없다고 처리하지 않고 저장소 오류를 표시합니다.

## 3. CI 설정하기 (`--reuse-only agent,human`) {#ci}

선택한 팀의 소유자에게 **`read`** 권한이 있는 토큰을 발급해 달라고 하세요. 토큰은 발급할 때 한 번만 표시되므로 이때 CI 비밀 값으로 등록하세요.

```sh
artifactize remote token add ci --scopes read
```

```yaml
# Inside .github/workflows/ci.yml jobs.<job>.steps:
- run: artifactize verify --all --wait --reuse-only agent,human
  env:
    ARTIFACTIZE_REMOTE_TOKEN: ${{ secrets.ARTIFACTIZE_READ_TOKEN }}
```

CI 토큰은 발급한 팀에 속하므로 CI에서 팀을 고르거나 GitHub에 로그인할 필요가 없습니다. 기본 접속 주소는 `https://api.artifactize.dev`입니다. `ARTIFACTIZE_REMOTE=off`로 동기화를 끌 수 있고, `ARTIFACTIZE_REMOTE_SHARE`로 공유 수준을 바꿀 수 있습니다. 두 값 모두 프로젝트 파일이 아니라 환경 변수로 설정합니다.

`--reuse-only agent,human`을 지정하면 CI는 `runtime` eval을 실행하거나 결과를 재사용합니다. `agent`와 `human`은 팀이나 로컬 캐시의 판정만 재사용하므로 LLM을 호출하거나 사람에게 승인을 요청하지 않습니다. 아직 승인을 받지 않았거나 평가 뒤 파일이 바뀌는 등 일치하는 판정이 없으면, 재사용 여부를 확인한 eval은 `STALE`로 남고 그 판정을 기다리는 후속 eval은 실행하지 않습니다. 더 우선하는 결과가 없으면 Run은 `INCOMPLETE`로 끝납니다(종료 코드 `4`; [Run 결과](../concepts/runs.md#sign-offs-and-the-end-of-a-run) 참고).

CI에서 결과도 올리려면 `--scopes read,publish`로 토큰을 발급하세요. CI 토큰에는 `publish` 권한이 있어도 Human 승인을 올릴 수 없습니다.

## 접근 권한과 기록 관리하기 {#manage-access-and-records}

`artifactize remote team members`로 팀원 목록을 확인하고 `artifactize remote team leave`로 선택한 팀에서 나갈 수 있습니다. 소유자는 초대를 발급하고, 팀원 역할을 바꾸고, 팀원을 내보내고, 기록과 CI 토큰을 관리할 수 있습니다. 팀원을 내보내거나 토큰을 폐기할 때는 소유자가 함께 삭제하도록 선택해야 해당 팀원이나 토큰이 올린 결과까지 지웁니다(CLI에서는 `--purge`). 팀에는 소유자가 적어도 한 명 있어야 합니다. 팀을 삭제하면 팀 기록도 지우고 초대와 토큰도 무효화합니다. 전체 명령은 [CLI 명령 레퍼런스](../reference/cli-and-mcp.md#command-reference)를 참고하세요.
