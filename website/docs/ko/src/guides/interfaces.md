# 데스크톱 앱 {#desktop-app}

Verify와 Review만 쓴다면 앱을 설치하지 않고 [브라우저에서 열어도 됩니다](../agent-plugin/plugin.md#browser). 데스크톱 앱에서는 Chat과 별도 창, 리뷰 오버레이도 쓸 수 있습니다.

데스크톱 앱(`artifactize-desktop`)은 `artifactize` 및 MCP 서버와 같은 Verify·Review 상태를 사용합니다. Run의 진행 상황, 리뷰 상태, 워크트리 목록은 새로고침하지 않아도 갱신됩니다. 아래쪽 막대는 어느 화면에서나 같은 자리에 있습니다. 왼쪽 로고를 클릭하면 명령 팔레트가 열리고, 가운데 **Chat**, **Verify**, **Review**로 화면을 전환합니다. 오른쪽에서는 **Settings**를 엽니다. 화면을 전환해도 각 화면의 선택 항목, 스크롤 위치, 열어 둔 패널, 입력 내용은 그대로 남습니다. **Review** 옆 숫자는 현재 필터와 상관없이 대기 중인 Human 리뷰가 몇 건인지 보여 줍니다. **Chat** 옆 숫자는 확인이 필요한 세션 수입니다. 권한 요청이나 질문에 답해야 하는 세션과, 마지막으로 연 뒤에 턴이 끝난 세션을 셉니다. Chat에서 지금 열어 둔 세션은 세지 않습니다. 다른 화면에 있는 동안에도 Chat 내용은 계속 갱신되므로, Review에 있는 사이에 끝난 턴은 Chat으로 돌아오자마자 끝난 상태로 보입니다.

## 앱 열기 {#open-the-app}

```sh
artifactize-desktop                                       # Verify에서 전체 프로젝트 목록 열기
artifactize-desktop --repo PATH                           # Verify에서 PATH의 Git 브랜치나 프로젝트 폴더 열기(`monitor --repo PATH`도 됨)
artifactize-desktop review [REQUEST_ID] [--reviewer NAME] # Review에서 가장 최근 대기 요청 또는 지정한 요청 열기
artifactize-desktop graph --repo PATH                     # Chat의 Graph 보기에서 PATH의 Current 열기
artifactize monitor [PATH | --repo PATH | --all]          # Verify를 여는 CLI 단축 명령
artifactize review [REQUEST_ID] [--repo PATH | --all] [--reviewer NAME]  # Review를 여는 CLI 단축 명령
```

`artifactize-desktop`은 `--state-dir PATH`, `--all`, `--repo PATH`(`--all`과 함께 쓸 수 없음), `--reviewer NAME` 옵션도 받습니다.

`graph --repo PATH`는 PATH 브랜치에서 아직 작업할 수 있는 가장 최근 세션을 Chat의 **Graph** 보기로 엽니다. 작업할 수 있는 세션이 없으면 가장 최근에 저장된 세션을 열고 그 이유를 보여 줍니다. 브랜치에 세션이 아직 없으면 그 브랜치로 **New chat**을 엽니다.

로고를 클릭하거나 `Ctrl+K`를 눌러 명령 팔레트를 엽니다. **Show or hide the Pane**(`Ctrl+B`)으로 Pane을 숨기거나 표시합니다. **Open a request by ID**로 요청을 바로 열 수 있습니다. **Keyboard shortcuts**에서는 단축키를 확인합니다. Verify 명령은 Verify 화면을 열었을 때만 팔레트에 표시됩니다. Pane 옆 구분선을 드래그해 Pane 너비를, **Detail** 왼쪽 가장자리를 드래그해 Detail 너비를 조절합니다. 이 앱에서 맡은 리뷰가 남아 있는 상태로 종료하면 **Stay** 또는 **Release and quit**을 선택할 수 있습니다. 앱은 자신이 맡은 리뷰만 해제합니다. 담당을 해제했다가 CLI에서 다시 맡은 리뷰는 앱을 종료해도 담당이 유지됩니다. 담당을 해제해도 초안은 남습니다.

## Chat: 에이전트와 작업하기 {#chat}

Chat 세션은 해당 브랜치의 워크트리에서 작업합니다. 그곳에서 다른 브랜치로 전환했다면 원래 브랜치로 돌아가거나 **Move**로 작업할 체크아웃을 바꾸세요. 에이전트는 ACP로 실행되며 자체 도구를 사용합니다. API 프로바이더의 모델은 Chat의 파일 작업 및 명령 실행 도구를 사용합니다. Chat에서 Verify를 쓰려면 [Artifactize MCP 플러그인](#connect-chat-to-verify)이 필요합니다.

1. **New chat**을 클릭하고 활성 브랜치를 고르세요. 해당 브랜치에서 마지막으로 쓴 대상이 아직 사용 가능하면 그대로 제안합니다. 그렇지 않으면 사용 가능한 모델이나 에이전트를 선택합니다. 아무 대상도 고르지 않고 **Create**를 누른 뒤 **Graph**에서 Current를 열 수 있습니다. 메시지를 보내기 전에는 입력란에서 대상을 고르세요. Pane에는 프로젝트별로 세션이 나옵니다. 고정한 세션이 먼저 나오고, 고정한 세션과 나머지 세션은 각각 최신순으로 정렬합니다. 각 줄에는 브랜치가 표시됩니다. 첫 메시지를 보내면 세션 제목이 생깁니다. 에이전트가 세션 이름을 직접 정하면 그 이름이 제목이 됩니다.
2. 입력란 아래의 선택 메뉴를 열면 다음 답변에 사용할 모델을 고를 수 있습니다. 사용할 수 있는 에이전트와 준비된 API 프로바이더가 **Settings → Agents**와 같은 순서로 각자의 모델을 보여 줍니다. 에이전트는 모드와 그 밖의 옵션도 에이전트가 붙인 설명과 함께 보여 줍니다. 에이전트가 묶어 둔 값은 그룹 이름 아래에 나오고, 켜고 끄는 옵션은 스위치 하나로 표시됩니다. **Manage agents**를 누르면 **Settings → Agents**로 이동합니다.
3. 메시지를 쓰고 **Send**를 클릭하거나 Enter를 누르세요. Shift+Enter로 줄을 바꿉니다. 에이전트에게 보내는 메시지에는 이미지, 파일, 링크를 첨부할 수 있습니다. 에이전트가 이미지나 파일을 읽을 수 있다고 알리면 **Attach**(클립 아이콘)로 이미지(PNG, JPEG, GIF, WebP)와 텍스트 파일을 고를 수 있고, 이미지를 붙여 넣어도 첨부됩니다. **Attach a link**로는 웹 링크를 추가합니다. 첨부한 항목은 보내거나 지울 때까지 입력한 글 위에 표시됩니다. 파일은 이름과 텍스트만 보내며, 텍스트에 저장된 비밀 값이 있으면 메시지 본문처럼 가려서 보냅니다. 저장된 비밀 값이 들어 있는 이미지를 첨부한 메시지는 보내지 않습니다. API 프로바이더의 모델에는 텍스트만 보낼 수 있습니다. ACP 에이전트에 대해 **Trust workspace**가 열리면 에이전트, 신뢰 범위, 실행 파일을 확인한 뒤 **Trust and continue**를 누르세요. 답변은 에이전트가 보내는 대로 표시됩니다. 작업이 끝날 때 한꺼번에 보낸 답변도 표시됩니다. 에이전트 메시지에 포함된 이미지, 파일, 링크도 함께 나옵니다. 링크가 저절로 열리지는 않습니다. 에이전트가 답변을 쓰지 않고 도구 작업만 마칠 수도 있습니다. 에이전트가 답변을 거절하거나 한도에 도달하면 대화에 이유가 표시됩니다. 도구 줄을 클릭하면 에이전트가 보고한 내용을 볼 수 있습니다. 명령 출력은 실행 중에도 계속 표시되고, 종료 코드와 편집한 파일별 diff, 이미지와 링크도 함께 나옵니다. 권한 요청에는 편집 diff처럼 어떤 도구 호출에 대한 요청인지가 함께 표시됩니다. 확인한 뒤 대화에서 응답하세요. **Always allow**처럼 에이전트가 다음에도 적용하는 선택지에만 에이전트 설정에 저장될 수 있다는 안내가 붙습니다. 응답한 카드는 고른 선택지만 보이는 한 줄로 접히고, 클릭하면 요청 내용을 다시 볼 수 있습니다. 에이전트가 명령을 제공하면 `/`를 입력해 목록을 열고, 명령을 고르면 입력란에 들어갑니다. 명령은 입력한 그대로 에이전트에 전달됩니다. Claude Code, Codex, pi는 Artifactize에 내장된 지원이 실행할 수 있는 CLI 명령(예: `/compact`)을 보여 줍니다. 첨부를 받지 않는 명령은 첨부 항목과 메시지를 나누어 보내세요. `@`를 입력하면 체크아웃의 파일이나 폴더, Current의 Artifact, 최근 Run을 메시지에 넣을 수 있습니다. 입력할수록 목록이 좁혀지고, 고른 항목은 첨부 항목과 함께 입력한 글 위에 표시됩니다. 파일과 폴더는 해당 위치를 가리키는 링크로 에이전트에 전달됩니다. Artifact와 Run은 텍스트로 전달되며, 여기에는 Artifact를 정의한 위치, 현재 상태나 Run의 판정, 실패했거나 사람의 판단이 필요한 eval, MCP 플러그인이 읽는 Run의 `artifactize:run/` 링크가 담깁니다. Run이면 결과를 재사용한 eval 수와 승인한 사람도 함께 담깁니다. 에이전트가 세션이 컨텍스트를 얼마나 쓰는지 알려 주면 **Send** 옆 게이지에 사용 비율이 나오고, 에이전트가 비용도 알려 주면 세션 비용도 함께 나옵니다. 게이지를 클릭하면 이 세션, 오늘, 이 프로젝트에 든 비용을 에이전트가 알려 준 대로 보여 줍니다. **Stop**을 클릭하거나 입력란에서 Esc를 누르면 작업을 중단하고 열려 있던 권한 요청과 에이전트 질문을 취소합니다. 중단하는 동안 에이전트가 보낸 마지막 내용도 대화에 남습니다. Verify가 이미 접수한 Run은 계속 실행됩니다.
4. 세션을 **Graph**로 바꾸면 그 브랜치의 Current가 보입니다. 현재 워크트리의 선언과 다음 verify에서 예상되는 결과를 보여 주며 `artifactize status`와 비슷합니다. 처음에는 확인하지 않은 상태입니다. Artifact를 선택하면 그 범위를 확인하고, **Check all**을 누르면 워크트리 전체를 확인합니다(**Cancel check**로 중단). **Refresh**는 상태를 확인하지 않고 선언만 다시 읽습니다. [선언을 읽을](#read-definitions-in-current) 때도 Current를 사용합니다. 입력란이 그래프 위에 떠 있어서 그래프를 보면서 에이전트에게 메시지를 쓸 수 있습니다.
5. MCP 플러그인을 연결했다면 에이전트에게 작업을 검증해 달라고 요청하세요. 에이전트가 시작하거나 읽거나 취소한 Run은 대화에 ID와 상태와 함께 표시되며, 에이전트 자체 세션에서 연 대화에서도 마찬가지입니다. **Open in Verify**를 누르면 **Verify**에서 그 Run이 열립니다. 남은 승인 요청은 담당자가 **Review**에서 처리하도록 넘기세요.

프로젝트의 Chat 목록에서 **Find {agent} chats**로 해당 작업 트리의 최근 대화를 찾고, **Refresh agent chats**로 목록을 다시 읽을 수 있습니다. 대화를 열면 메시지에 담긴 이미지를 포함한 저장된 기록을 보고 같은 에이전트와 이어서 대화할 수 있습니다. 기록의 일부만 표시되면 Chat에서 알려 줍니다.

### 한 턴에서 바뀐 내용 확인하기 {#review-changes}

에이전트가 파일을 편집했다고 보고한 턴이 끝나면, 턴 맨 끝에 **Changed 2 files +3 −1** 같은 줄이 표시됩니다. 이 줄을 클릭하면 대화 오른쪽에 **Changes** 패널이 뜹니다. **This turn**과 **This session**을 눌러 그 턴의 편집과 세션 전체의 편집을 오가며 볼 수 있습니다. 파일마다 추가하고 삭제한 줄이 나옵니다. Changes에는 에이전트가 보고한 편집만 나오고, 명령으로 바뀐 파일은 나오지 않습니다. 맨 위의 **Would run**은 **Check all**처럼 브랜치의 Current를 확인하고, 다음 verify에서 다시 실행할 eval을 보여 줍니다. 그래서 명령으로 바뀐 내용도 여기에서 확인할 수 있습니다. **Check again**을 누르면 다시 확인합니다. 편집한 줄을 클릭하면 그 줄에 의견을 쓸 수 있습니다. **Add to message**를 누르면 파일과 줄이 담긴 의견이 입력란에 들어가고, 다른 메시지처럼 직접 보내면 됩니다.

### 근거와 함께 커밋하기 {#commit-with-evidence}

에이전트 세션의 **Chat actions**(세션 줄이나 위쪽 도구 모음의 더보기 아이콘)에서 **Commit with evidence…**를 고르세요. 대화 상자에는 커밋에 근거로 남길 브랜치의 최신 Run이 나옵니다. Run ID와 판정, 결과를 재사용한 eval 수, Human 승인과 승인한 사람, 아직 승인을 기다리는 eval이 표시됩니다. 그 Run이 GREEN이 아니거나 브랜치에 Run이 아직 없으면 대화 상자에 그 사실이 표시되고, 버튼 이름이 **Commit anyway**와 **Open pull request anyway**로 바뀝니다. 그래도 그대로 진행할 수 있습니다. **Commit**을 누르면 에이전트에게 메시지를 보냅니다. 이 메시지는 체크아웃의 변경 사항을 push 없이 커밋하고, 커밋 메시지 끝에 `Artifactize-Run: run-4FT2KQ (GREEN)`, `Artifactize-Signed-off: release/signoff by bob (GREEN)` 같은 Git trailer로 Run의 근거를 남기라고 요청합니다. 메시지에는 `@` 멘션과 같은 방식으로 Run이 첨부됩니다. **Open pull request**는 체크아웃에 Git remote가 있을 때만 나타나며, 에이전트에게 커밋하고 브랜치를 push한 뒤 같은 근거로 pull request를 열라고 요청합니다. Artifactize가 직접 Git을 실행하지는 않습니다. Git 명령은 에이전트가 자기 도구로 실행하고, 에이전트 설정에 따라 권한 카드로 확인을 요청합니다.

### 사이드 채팅으로 묻기 {#side-chat}

대화에 남기지 않고 에이전트에게 따로 물어보려면 대화 오른쪽 위의 **Side chat**(말풍선 아이콘)을 클릭하세요. 턴이 실행 중일 때도 열 수 있습니다. 사이드 채팅은 **Changes**와 같은 패널에 뜹니다. 같은 체크아웃에서 같은 에이전트와 하는 별도의 세션이며, 첫 메시지에는 지금까지의 대화 요약이 함께 전달됩니다. 이 요약은 에이전트를 바꿀 때 Chat이 넘겨주는 요약과 같습니다. 사이드 채팅의 답변은 사이드 채팅에만 남습니다. 답변 아래의 **Quote in chat**을 누르면 그 답변이 인용된 채로 대화의 입력란에 들어가고, 다른 메시지처럼 직접 보내면 됩니다. Run 참조의 **Ask about this Run**을 누르면 그 Run이 첨부된 새 사이드 채팅이 열려 질문을 바로 쓸 수 있습니다. Side chat을 다시 열면 가장 최근의 사이드 채팅이 보이고, **New side chat**으로 새 사이드 채팅을 시작합니다. 아직 메시지가 없는 사이드 채팅에는 이전 사이드 채팅 목록이 나옵니다. 사이드 채팅은 Pane 목록에 나오지 않으며, 대화를 삭제하면 그 사이드 채팅도 함께 삭제됩니다. 사이드 채팅은 에이전트에서만 쓸 수 있고, API 프로바이더의 모델에서는 쓸 수 없습니다.

### Codex 권한 모드 {#codex-permission-modes}

입력란 아래의 선택 메뉴에서 Codex의 권한 모드를 고르세요. 선택한 모드는 다음 메시지부터 적용됩니다.

- **Read-only**: 파일을 수정하거나 네트워크에 접속하기 전에 사용자에게 묻습니다.
- **Workspace access**: 워크스페이스 안의 파일은 바로 수정할 수 있습니다. 워크스페이스 밖에 파일을 쓰거나 네트워크에 접속하기 전에는 사용자에게 묻습니다.
- **Auto review**: **Workspace access**와 같은 샌드박스를 사용합니다. Codex가 자동 검토할 수 있는 승인 요청은 MCP 도구를 포함해 직접 검토합니다. Codex가 사용자에게만 보낼 수 있는 MCP 도구 승인 요청을 보내면 Chat은 대신 묻지 않고 그 요청을 취소합니다.
- **Full access**: 파일과 네트워크에 제한 없이 접근하며 승인을 요청하지 않습니다.

Codex가 현재 워크스페이스에서 허용하는 [사용자 지정 권한 프로필](https://github.com/agentclientprotocol/codex-acp/blob/dc65c0e2fb02d43ab98cb34dbb15c6cbff255c56/docs/permission-profiles.md)도 세션을 열면 같은 메뉴에 이름으로 표시됩니다. 메뉴에 Codex에서 활성화한 사용자 지정 프로필이 있으면 그 프로필이 기본값입니다. 그렇지 않으면 기본값은 **Auto review**입니다. 어떤 모드를 쓰든 Workspace Trust는 필요합니다.

사용자가 승인하는 모드에서 Codex가 MCP 도구 사용 권한을 요청하면 Chat의 **Permission** 카드에서 허용하거나 거절할 수 있습니다. Codex와 Chat에 같은 이름의 MCP 서버가 있으면 Chat에 해당 이름이 표시됩니다. 서버 하나의 이름을 바꾸거나 서버 하나를 제거한 뒤 다시 시도하세요.

### 에이전트의 질문에 답하기 {#answer-an-agents-question}

Codex나 Claude가 질문하면 **Agent question** 카드에서 선택지를 고르거나 답을 입력한 뒤 **Answer**를 누릅니다. 질문은 권한 요청과 별개이므로 **Auto review**에서도 나올 수 있습니다. 질문만 닫으려면 **Cancel question**, 질문을 닫고 진행 중인 작업도 중단하려면 **Stop**을 누릅니다.

### Current에서 선언 읽기 {#read-definitions-in-current}

Current는 프로젝트를 [`.artf` 코드](../reference/declarations.md)가 선언한 그대로 자동 배치해 그립니다. 코드를 읽기만 하고 바꾸지는 않습니다. Artifact, parts, 입력을 바꾸려면 Chat이든 다른 곳이든 파일을 고친 뒤 **Refresh**로 결과를 확인하세요.

Artifact Detail의 **Definition**에는 Artifact가 바인딩된 곳(파일과 줄)과, 매크로로 만든 Artifact라면 그 매크로가 나옵니다. **Path**(대상이 없으면 옆에 빨간 글씨로 알려 줌), 누르면 그 part의 Detail이 열리는 **Parts**, 조합한 toolset을 보여 주는 **Tools**도 있습니다. **Source**를 펼치면 Artifact를 바인딩하는 코드를 줄 번호와 함께 읽을 수 있습니다. 매크로로 만든 Artifact라면 **Authored**에서 작성한 호출을, **Expanded**에서 모든 매개변수를 채워 펼친 선언을 봅니다. `artifactize config expand`가 출력하는 내용과 같습니다.

## 터미널에서 Chat 사용하기 {#chat-from-the-terminal}

작업 공간에서 에이전트와 대화하려면 `artifactize` 대신 `artifactize-chat`을 사용하세요. 소스에서 설치할 때는 저장소 루트에서 두 프로그램을 설치합니다.

```sh
cargo install --path crates/artifactize-chat --locked
cargo install --path crates/artifactize-chat-cli --locked
```

Chat은 필요할 때 자동으로 시작합니다. 대화 기록은 Verify 상태와 별도로 보관합니다. 모델에 직접 연결하려면 [API 프로바이더를 준비하세요](../getting-started/install.md#2-connect-ai-backends-optional). 에이전트를 쓰려면 그 CLI를 설치하고 `artifactize-chat login AGENT`(또는 CLI 자체)로 로그인한 뒤 `--agent`로 선택하세요. Claude Code, Codex, pi의 ACP 지원은 Artifactize에 내장되어 있습니다. 이 기능을 위해 별도의 어댑터나 Node.js를 설치할 필요는 없습니다. `artifactize-chat doctor`는 Chat 에이전트 목록과 Workspace Trust 기록을 보여 줍니다. 에이전트를 실행하지는 않습니다.

```sh
artifactize-chat run . "Summarize this project" --detach
artifactize-chat ls
artifactize-chat attach SESSION
artifactize-chat send SESSION "What should I look at next?"
artifactize-chat logs SESSION
```

`SESSION`에는 `run`이나 `ls`에서 확인한 세션 ID를 넣으세요. 첫 답변을 실시간으로 보려면 `--detach`를 빼세요. `attach`는 저장된 대화를 보여 준 뒤 새 내용도 이어서 표시합니다. `logs`는 저장된 대화만 읽습니다. `attach`로 대화를 보는 중에 후속 메시지를 보내려면 현재 작업이 끝난 뒤 다른 터미널에서 보내세요. Ctrl+C를 누르면 터미널에서 보는 것만 멈춥니다. 연결한 클라이언트가 하나도 없어도 에이전트는 계속 작업합니다. 진행 중인 작업 자체를 멈추려면 `artifactize-chat stop SESSION`을 실행하세요.

다른 컴퓨터에서 Chat을 쓰려면 원격 계정의 `PATH`에 `artifactize-chat-daemon`을 추가하고 평소처럼 SSH로 접속하세요.

```sh
artifactize-chat --host ssh://developer@build.example ls
```

다른 Chat 명령에도 같은 `--host`를 넘기세요. 작업 공간은 원격 컴퓨터의 절대 경로로 지정합니다. 에이전트, 플러그인, 대화 기록은 그 컴퓨터에서 로그인한 계정의 것을 사용합니다. 전체 명령은 [Chat CLI 레퍼런스](../reference/cli-and-mcp.md#chat-cli)를 참고하세요.

### Chat에서 Antigravity 사용하기 {#use-antigravity-in-chat}

Chat을 실행하는 컴퓨터에 Google의 Antigravity CLI(`agy` 1.5.1 이상)를 설치하고 `PATH`에 추가하세요. Google 계정으로 이미 로그인했다면 Chat에서 바로 사용할 수 있습니다. 로그인하지 않았다면 `artifactize-chat login antigravity`를 실행하세요. Google 링크를 열고 받은 코드를 터미널에 붙여 넣습니다. 로그인 정보는 Antigravity가 따로 보관합니다. 모델 목록은 `artifactize-chat models antigravity`로 확인하고, 에이전트를 선택할 때 `--agent antigravity`를 넘기세요. 로그아웃하려면 `artifactize-chat logout antigravity`를 실행합니다. `agy` 1.6.2 이상이면 Agent eval에서도 같은 로그인을 쓸 수 있습니다. 자세한 내용은 [Antigravity (실험적 기능)](../concepts/evals.md#antigravity)을 참고하세요.

### ACP 에이전트 신뢰 확인 {#workspace-trust}

Chat에서 ACP 에이전트를 실행하기 전에 해당 프로젝트에서 그 실행 파일을 신뢰하는지 확인합니다. 실행 파일이 바뀌면 다시 확인합니다. 터미널에서는 `artifactize-chat chat-agent trust check AGENT WORKSPACE`를 실행하세요. 응답에 `kind: "trustRequired"`가 나오면 에이전트, 신뢰 범위, 실행 파일을 살펴보고 `data` 객체를 `trust.json`에 저장합니다. 내용을 확인하고 신뢰할 수 있을 때만 `artifactize-chat chat-agent trust grant WORKSPACE trust.json`을 실행한 뒤 메시지를 보내세요.

### Chat을 Verify에 연결하기 {#connect-chat-to-verify}

데스크톱 앱은 Chat에서 쓸 [Artifactize MCP 서버](../reference/cli-and-mcp.md#mcp-stdio-server)를 설정합니다. [**Settings → MCP**](#settings)에서는 ACP 에이전트에 넘길 서버를 고릅니다. Artifactize 서버도 프로젝트별로 넘길지 정할 수 있습니다. API 프로바이더에 직접 연결한 모델은 ACP 세션을 거치지 않고 Chat을 통해 도구를 씁니다. 터미널에서 Artifactize 서버를 Chat 플러그인으로 등록하려면 `chat-plugins.json`의 JSON 배열에 다음 항목을 추가하세요. 예시 경로는 Chat을 실행하는 컴퓨터에 설치한 `artifactize`의 절대 경로로 바꾸세요.

```json
[
  {
    "name": "artifactize",
    "command": "/absolute/path/to/artifactize",
    "args": ["mcp"]
  }
]
```

`artifactize-chat plugins --configure chat-plugins.json`을 실행하면 Chat 계정의 플러그인 목록 전체를 바꿉니다. 계속 쓸 항목은 배열에 그대로 남겨 두세요. 저장된 목록은 `artifactize-chat plugins`로 확인합니다. 이 설정은 Claude Code나 Codex의 플러그인 목록에는 영향을 주지 않습니다.

Pi를 쓴다면 최신 버전으로 업데이트하고 Pi에 내장된 MCP 확장을 켜 두세요. 플러그인을 사용할 수 없으면 Chat이 그 이유를 알려 줍니다. Chat은 Pi의 설정을 바꾸지 않습니다.

에이전트에게 작업을 검증해 달라고 요청하세요. MCP 호스트가 Task를 지원하면 Task를 받고, 그렇지 않으면 일반 결과를 받습니다. Task가 완료됐다고 해서 Run이 통과한 것은 아닙니다. Run ID를 기록해 두고 Run을 제출한 환경에서 Verify 또는 `artifactize run show RUN_ID`로 결과를 확인하세요. 대화를 끝내거나 MCP Task를 취소해도 Run은 계속 실행됩니다. Run이 `YELLOW`로 끝나면 남은 승인 요청은 Chat이 아닌 **Review**에서 처리하세요.

## Verify: 브랜치와 타임라인 {#pane}

- **검색**: 일반 검색어는 프로젝트와 브랜치 이름에서 찾습니다. `repo:`나 `branch:`를 쓰면 해당 항목에서만 찾습니다. `sort:recent`(기본값) 또는 `sort:name`으로 목록을 정렬합니다. 입력하는 동안 조건에 쓸 키와 값이 제안됩니다.
- **브랜치**: Run 기록이 있는 프로젝트의 활성 브랜치와 Git을 쓰지 않는 프로젝트 폴더를 표시합니다. `--repo`로 연 프로젝트도 목록에 나옵니다. 브랜치를 클릭하면 타임라인을 펼치고 가장 최근 Run을 엽니다. 왼쪽 화살표를 누르면 Run을 열지 않고 타임라인만 접거나 펼칩니다. 타임라인에는 Run만 나옵니다. 맨 위에는 실행 중인 Run이 표시되고, 그 아래에는 저장된 Run이 최신순으로 나옵니다. **Older runs**로 이전 Run을 더 불러옵니다. Run이 없는 브랜치는 그렇다고 알려 주고 **Open in Chat**을 보여 줍니다. 이 버튼을 누르면 그 브랜치에서 작업할 수 있는 가장 최근 Chat 세션을 **Graph** 보기로 열어 Current를 표시합니다. 작업할 수 있는 세션이 없으면 가장 최근에 저장된 세션을 열고 그 이유를 보여 줍니다. 브랜치에 세션이 아직 없으면 그 브랜치로 **New chat**이 열리므로, 세션을 만든 뒤 **Graph**로 전환하면 Current를 볼 수 있습니다. 별표를 누른 브랜치는 목록에서 별표 없는 브랜치보다 위에 표시됩니다.

## Verify: Run, Detail {#current}

- **Run**: 선택한 Run의 Artifact Graph와 판정을 확인합니다. **Run details**에서는 Run 결과와 실패하거나 대기 중인 eval을 볼 수 있습니다. **Provenance**를 펼치면 Run을 시작한 곳이 CLI, MCP 클라이언트, Chat 세션 중 어디인지 알 수 있습니다. Chat에서 시작한 Run이라면 Verify 헤더의 **Chat · {session title}**을 눌러 해당 세션에서 Run이 언급된 곳으로 이동하세요. 이와 별도로 **Open in Chat**을 누르면 그 브랜치에서 작업할 수 있는 가장 최근 Chat 세션을 **Graph** 보기로 열어 Current를 표시합니다. 작업할 수 있는 세션이 없으면 가장 최근에 저장된 세션을 열고 그 이유를 보여 줍니다. 세션이 아직 없으면 그 브랜치로 **New chat**을 엽니다.
- **Artifact Graph와 Detail**: **Find**로 Artifact, eval, 즐겨찾기로 이동합니다. 배경을 드래그해 화면을 옮기고, 스크롤로 확대·축소합니다. **Fit View**로 그래프 전체를 화면에 맞춥니다. 일부가 화면 밖에 있으면 **Navigator**가 나타납니다. [공유된 평가 그래프](shared-graphs.md)를 호출한 Artifact는 입력과 출력만 담은 박스로 나오고, **Expand**를 누르면 나머지도 보입니다. 노드를 클릭하면 그래프 오른쪽에 **Detail** 패널이 뜹니다. eval을 클릭하면 요약과 Agent 대화 기록 또는 Runtime 로그를 확인할 수 있습니다. Artifact 탭에는 eval, 인접 Artifact, Human 도구가 나옵니다. 리뷰를 맡지 않고도 현재 워크트리에서 그 도구를 실행할 수 있습니다.
- **Code**: Run을 **Graph**에서 **Code**로 바꾸면 그 Run이 읽은 `.artf` 파일을 실행 당시 모습 그대로 볼 수 있습니다. 파일이 나중에 바뀌어도 마찬가지입니다. 왼쪽 탐색기에서 파일을 고르세요. 폴더와 파일마다 그 안에 선언된 eval 중 가장 나쁜 판정과 통과 개수가 표시됩니다. `artf`와 `eval` 줄 바로 위에는 그 Run의 판정이 나옵니다. 줄을 클릭하면 노드를 클릭할 때와 같은 **Detail**이 열립니다. 여기서도 **Find**를 쓸 수 있고, 연 항목은 **Graph**로 돌아가도 그대로 열려 있습니다.
- **Human 리뷰 링크**: Run의 Artifact Detail에서 대기 중인 Human eval을 **Claim to review**로 맡거나 **Release claim**으로 담당을 해제합니다. **Open in Review**를 누르면 Review에서 해당 요청을 엽니다. 두 화면에서 같은 담당 상태와 초안을 사용합니다.

## Review: Human 리뷰 찾기와 완료하기 {#review}

대기 중인 Human 리뷰는 **Review**의 기본 필터인 `type:human waiting`으로 찾으세요. 다른 요청을 찾으려면 필터에 입력한 내용을 바꾸세요. 조건이 여러 개면 모두 맞는 요청만 나옵니다. `type:human`이나 `type:agent`로 eval 종류를 고를 수 있습니다. `repo:`나 `branch:`를 붙이면 프로젝트나 브랜치 이름에서만 찾습니다. 일반 검색어는 eval, 프로젝트, 브랜치에서 찾습니다. 입력하는 동안 필터에 쓸 키와 값이 제안됩니다. 리뷰 목록은 프로젝트별로 나뉘며, 각 프로젝트에서 최신 요청부터 한 줄씩 표시합니다.

요청 링크를 누르면 목록에 없는 요청도 필터를 바꾸지 않고 바로 열 수 있습니다. 예를 들어 `repo:`로 프로젝트를 좁힌 상태에서도 **Open in Review**를 누르면 다른 프로젝트의 리뷰를 열 수 있습니다. Verify의 **Open in Review**로 열었을 때는 리뷰 헤더 맨 앞에 **Verify · {Run} › {Artifact}** 링크가 표시되어 해당 Run과 eval로 돌아갈 수 있습니다. 목록이나 실행 명령, 요청 ID로 연 리뷰에는 이 되돌아가기 링크가 없지만, 모든 리뷰 헤더의 **Open in Verify**로 해당 Run과 eval로 이동할 수 있습니다. 다른 요청과 승인 결과를 공유하는 리뷰도 담당을 맡거나 다시 불러온 뒤에 처음 연 요청의 ID와 Verify 링크를 유지합니다.

1. **Claim to review**를 클릭해 요청을 맡습니다. 지시를 읽고 바로 아래의 **Tools**로 Artifact를 살펴봅니다. 도구를 실행할 때마다 요청 아래에 실행 기록이 한 줄씩 추가됩니다. 각 줄을 클릭하면 그 실행의 출력을 펼치거나 접을 수 있습니다. 뷰어 도구는 [Artifact Viewer](viewer-plugins.md) 창을 엽니다. 뷰어에서 **Point**를 쓰면 리뷰의 **Points**에 위치가 추가됩니다.
2. Artifact에서 고쳐야 할 것을 하나씩 issue로 적습니다. 아래쪽 issue 입력 박스에 적고 Enter를 누르거나(Shift+Enter는 줄바꿈) **Add issue**를 클릭하면 추가됩니다. 포인트의 **Insert**를 누르면 issue 입력란의 현재 커서 위치에 그 텍스트가 들어갑니다. 추가한 issue는 입력 박스 위에 쌓이며, 수정하거나 지울 수 있습니다. 입력 박스 아래의 결정 막대에서 **GREEN** 또는 **RED**를 고르세요. **GREEN**은 Artifact를 지금 그대로 승인한다는 뜻이라 issue를 적을 수 없고, **RED**는 issue가 하나 이상 있어야 합니다. 준비되면 **Submit**을 클릭하세요. 입력란에 적어 두고 아직 추가하지 않은 issue가 남아 있으면 먼저 추가해야 제출할 수 있습니다. 제출할 수 없을 때는 Submit 옆에 이유가 나옵니다. 제출이 거절되면 초안을 고친 뒤 다시 시도하세요. 제출하지 않고 담당을 해제하려면 **Release claim**을 누릅니다.

리뷰는 한 열로 구성됩니다. 위쪽에 지시, **Tools**, 접힌 **Debug**가 놓이고, 그 아래에 도구 실행 기록, **Points**, 추가한 issue가 순서대로 이어집니다. 맨 아래에는 issue 입력 박스와 결정 막대가 고정되어 있습니다. 초안은 리뷰와 리뷰어별로 저장합니다. 포인트, 추가한 issue, 선택한 판정이 함께 남습니다. 직접 고르기 전에는 판정이 선택되지 않습니다. 맡은 리뷰를 다시 열면 저장된 초안이 그대로 표시됩니다. 앱을 다시 시작해도 같습니다. 담당을 해제해도 초안은 남습니다. 제출하면 선택한 판정과 issue가 결과로 저장되고 포인트를 포함한 초안은 지워집니다.

### 뷰어를 사용하면서 리뷰하기 {#review-while-using-a-viewer}

맡은 리뷰가 활성 상태에서 다른 모드로 바꾸거나 메인 창에서 포커스가 벗어나면 화면 오른쪽 아래에 작은 펫 오버레이가 나타납니다. 오버레이에서도 같은 초안을 사용합니다. **Points**(**Insert** 포함), 추가한 issue, **Add**와 **Point**가 함께 있는 간소화된 issue 입력란, **GREEN**·**RED** 선택, **Submit**이 표시됩니다. 오버레이 헤더의 링크를 누르면 메인 창에서 해당 리뷰를 다시 엽니다. 평가 화면으로 돌아오거나 담당을 해제하거나 제출하면 오버레이가 사라집니다.

지원하는 뷰어에서 [**Point**](viewer-plugins.md#point-into-the-active-review)를 눌러 활성 리뷰의 **Points**에 위치를 추가하세요. 어디서 언제 가리켰는지도 함께 남습니다. Review와 펫 오버레이에 같은 포인트가 보이며, 필요 없는 포인트는 Review에서 지울 수 있습니다. 리뷰 대상 Artifact를 **Point**를 지원하는 뷰어에서 열어 둔 경우 오버레이의 **Point**를 쓸 수 있습니다. Point는 리뷰를 제출하지 않습니다.

## Settings {#settings}

- **Agents**는 에이전트(Claude, Codex, Antigravity 등 내장 에이전트, Registry에서 설치한 에이전트, 사용자 지정 에이전트)와 API 프로바이더(OpenAI, Anthropic, Gemini API, 사용자 지정 프로바이더)를 한 목록으로 보여 줍니다. 각 항목에는 연결 여부와 Chat, Review에 쓸 수 있는지가 함께 나옵니다. 내장 에이전트는 해당 CLI에 로그인하면 바로 쓸 수 있습니다. **Sign in**과 **Sign out**은 CLI 자체 명령을 실행하고, **Check again**은 상태를 다시 확인합니다. 설정에서 Chat과 Review를 실행하는 방식과 Chat에서 신뢰한 작업 공간을 확인할 수 있습니다. Antigravity를 쓰는 Review는 [실험적 기능](../concepts/evals.md#antigravity)입니다. 각 작업 공간의 **Revoke**를 누르면 신뢰를 취소합니다. ACP Registry에서 에이전트를 추가할 때는 설치할 버전과 세부 정보를 확인한 뒤 승인해야 합니다. 로그인이 필요한 Registry 에이전트나 사용자 지정 에이전트가 ACP로 직접 로그인할 수 있으면 **Sign in**이 표시됩니다. 로그인은 에이전트가 직접 열고, 로그인 정보도 에이전트가 보관합니다. API 프로바이더에는 키를 넣습니다. 환경 변수에 키가 있으면 그 키를 먼저 씁니다. **List models**는 각 항목이 제공하는 모델과 그 모델을 Chat, Review 중 어디에 쓰는지 보여 줍니다. 아무것도 준비하지 않은 채 앱을 시작하면 Settings가 이 탭으로 열립니다.
- **MCP**에는 세션을 시작할 때 Chat이 ACP 에이전트에 넘겨 주는 MCP 서버가 나옵니다. 맨 위에는 내장 **Artifactize** 서버가 고정되어 있으며, 모든 프로젝트 또는 프로젝트별로 켜거나 끄는 것만 할 수 있습니다(**Use the default**를 누르면 그 프로젝트가 기본값을 다시 따릅니다). 이 서버를 끄면 그 프로젝트의 새 Chat 세션에는 Run 참조가 없고, 에이전트가 Artifactize로 검증할 수 없습니다. **Add server**로 직접 쓸 서버를 추가합니다. 이름, 전송 방식(명령과 인수를 쓰는 stdio, 또는 HTTP나 SSE URL), 환경 변수나 헤더, 적용할 프로젝트를 정합니다. 환경 변수와 헤더의 값은 쓰기 전용입니다. 저장한 뒤에는 이름만 보이고, 값을 바꾸거나 지울 수 있습니다. **Agent**에서는 에이전트가 받는다고 밝힌 전송 방식을 보여 줍니다(**Ask again**을 누르면 에이전트에 다시 묻습니다). 에이전트가 받지 않는 방식은 고를 수 없습니다. 각 서버에는 켜고 끄는 체크박스, **Edit**, 지우기 전에 한 번 더 묻는 **Remove…**가 있습니다. 바꾼 내용은 다음 세션부터 적용됩니다. ACP로는 이미 시작한 세션의 MCP 서버를 바꿀 수 없습니다. Artifactize 서버 없이, 또는 에이전트가 받지 않는 서버를 빼고 시작한 세션은 대화 맨 위에 그 사실을 알려 줍니다.
- **Usage**에서는 최근 30일 동안 Chat에 든 비용을 에이전트별, 프로젝트별, 날짜별로 보여 주고, Agent eval이 쓴 토큰은 따로 보여 줍니다. Chat 비용은 에이전트가 알려 준 금액만 셉니다. 비용을 알려 주지 않는 에이전트는 **—**로 표시합니다. Artifactize는 비용을 추정하지 않으며, 요금제 한도나 사용량 제한은 보여 주지 않습니다.
- **Review**에서는 앞으로 실행할 Run에 적용할 승인 요청 대기 시간을 설정합니다.
- **Notifications**에서는 시스템 알림을 켭니다. 처음에는 꺼져 있습니다. 앱이 뒤에 있을 때 에이전트가 턴을 끝내거나 답을 기다리면 세션 제목과 함께 알림이 오고, 예약한 검증이 `RED`나 `ERROR`로 끝나면 Run ID와 브랜치와 함께 알림이 옵니다.
- **Schedules**에서는 정한 시각에 브랜치를 검증합니다. 예를 들어 평일 09:00마다 검증할 수 있습니다. **New schedule**에서 브랜치(Verify에 나오는 브랜치), 요일, 시각(시스템 시간대 기준), 그리고 `RED`나 `ERROR`로 끝난 Run을 에이전트에게 고치게 할지를 정합니다. 예약은 그 시각의 브랜치 체크아웃에서 `verify --all`을 실행합니다. Run의 코멘트는 `Scheduled · {규칙}`이라서 Verify의 브랜치 타임라인에서 찾을 수 있습니다. 각 예약에는 다음 실행 시각과 최근 기록이 나옵니다. 기록에는 각 Run과 그 상태(ID를 누르면 Verify에서 열림), 놓친 시각, Run을 시작하지 못한 이유가 표시됩니다. **Run now**는 한 번 바로 실행하고, 체크박스로 예약을 켜거나 끕니다. 예약은 앱이 열려 있을 때만 실행됩니다. 앱이 닫혀 있는 동안이나 컴퓨터가 잠자기 상태로 그 시각을 한참 넘긴 경우에는 **Missed**로 표시되고 나중에 실행되지 않습니다. 실패한 Run을 에이전트에게 고치게 하면 앱이 그 브랜치에서 **New chat**으로 선택할 대상을 써서 새 Chat 세션을 엽니다. Run을 첨부하고 고친 뒤 다시 검증하라고 요청합니다. 에이전트의 권한 요청은 여전히 직접 승인해야 하며, Human 승인은 **Review**에서 사람이 합니다. 에이전트가 아직 그 작업 공간에서 신뢰되지 않았다면 기록에 그 이유가 나오고 세션은 남지 않습니다.
- **Team store**에서 [팀 리뷰 저장소](team-and-ci.md)에 연결합니다. 공유 수준을 고른 뒤 **Sign in with GitHub**를 누르고, 화면에 표시된 코드를 GitHub에 입력하세요. 팀을 만들거나 가입하고, 어느 팀을 사용할지 고를 수 있습니다. **Check status**는 연결 상태와 팀 정보를 다시 불러옵니다. 업로드할 로컬 결과를 미리 보거나 선택한 팀에 올릴 수도 있습니다. 소유자는 여기서 초대를 발급하고, 팀원과 CI 토큰을 관리하고, 팀을 삭제할 수 있습니다.

Settings 헤더에는 리뷰어 이름이 표시됩니다. Microsoft Store 설치 버전을 제외하면(Store에서 직접 업데이트함) 새 정식 버전이 나왔을 때 업데이트 방법을 여는 알림도 함께 표시됩니다. Artifactize가 직접 업데이트를 다운로드하거나 설치하지는 않습니다.
