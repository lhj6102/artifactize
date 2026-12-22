# 평가 그래프 공유하기 {#shared-evaluation-graphs}

한 번 잘 만들어 둔 **평가 그래프**는 함수처럼 다시 쓸 수 있습니다. 캐릭터 시트 같은 입력 Artifact를 넘기면, 그 입력으로 만들어야 할 Artifact들이 각각의 eval, 팁과 함께 생깁니다. 그래프 전체가 `GREEN`이면 작업이 끝난 것입니다. 한 프로젝트에서 여러 번 쓸 그래프라면 프로젝트의 `.artf` 파일에 두면 되고, 다른 사람도 설치해서 쓰게 하려면 [플러그인](viewer-plugins.md#install-a-plugin)에 담아 배포하면 됩니다.

artifactize가 Artifact를 직접 만들지는 않습니다. 만드는 일은 사용자나 코딩 에이전트가 합니다. 그래프는 무엇을 만들지, 어떻게 하면 잘 만들 수 있는지, 결과가 충분한지를 알려 줍니다.

## 그래프 선언하기 {#declare-a-graph}

그래프는 본문에서 Artifact를 선언하는 `artf!` 매크로입니다.

```rust
// .artifactize/character.artf
artf checks = { path = "tools/checks/", basis = true }

artf! character(reviewer) = {
  outputs = [rig]

  input sheet : files = {
    path = "sheet.png"
    description = "A character sheet with front and side views of one character."
  }

  artf mesh : files = {
    path = "mesh/"

    eval matches-sheet : reviewer = {
      title = "The mesh matches the sheet"
      instruction = "Compare @{artf self} with @{artf sheet}. Each visible difference is an issue."
    }
  }

  artf rig : files = {
    path = "rig/"
    tip rigging = "docs/skills/rigging/"

    eval joints : runtime(command = "python3", args = ["@{path checks/rig.py}", "@{path mesh}", "@{path self}"]) = {
      title = "Every joint is inside the mesh"
    }
  }
}
```

- **`input`**: 호출하는 쪽에서 준비하는 Artifact입니다. `description`에는 무엇을 넣어야 하는지 적습니다. 파일이나 폴더가 아직 없으면 `config check`가 이 설명을 보여 주고, Arti도 이 설명을 보고 필요한 것을 물어봅니다. 입력에도 eval을 달 수 있습니다. 옆모습이 빠진 시트를 걸러 내는 eval이 그런 예입니다.
- **`artf`**: 만들어야 할 Artifact입니다. 그래프 안에서는 slot, `parts`, `deps` 어디에 쓰든 이 이름이 이번 호출의 Artifact를 가리킵니다. `checks`처럼 그래프에 없는 이름은 프로젝트의 Artifact입니다.
- **`outputs`**: 그래프 밖의 선언에서 가리킬 수 있는 Artifact 목록입니다. 나머지는 그래프 안에 숨겨집니다.
- **매개변수**: 일반 [매크로](../reference/declarations.md#macros)와 똑같이 씁니다. 위의 `reviewer`처럼 Agent profile을 매개변수로 받으면 어떤 모델로 리뷰할지 프로젝트마다 정할 수 있습니다.

## 호출하기 {#call-a-graph}

```rust
artf hero = character!(reviewer = reviewer)
artf enemy = character!(
  reviewer = reviewer,
  path = "cast/enemy/",
  sheet = "art/enemy-sheet.png",
)
```

호출할 때마다 `호출 이름-안쪽 이름` 형식의 Artifact가 새로 생깁니다. 위의 첫 호출은 `hero-sheet`, `hero-mesh`, `hero-rig`와, 이 셋을 part로 묶은 `hero`를 만듭니다. 그래서 `artifactize verify hero`는 셋을 모두 검증하고, 전부 `GREEN`이어야 `hero`가 끝납니다.

그래프 안의 경로는 호출 폴더를 기준으로 합니다. 호출에서 `path`를 주지 않으면 `hero/`가 호출 폴더입니다. 입력이나 Artifact 이름으로 인자를 넘기면 그 Artifact의 위치만 따로 정할 수 있고, 이때는 프로젝트 루트를 기준으로 씁니다.

`artifactize config expand hero-rig`는 호출로 생긴 Artifact 하나를 모든 값을 채워 보여 줍니다. Run은 호출로 생긴 Artifact를 다른 Artifact와 똑같이 다룹니다. eval은 자신이 가리키는 입력만 기다리고, 그래프 안에 숨겨진 Artifact에 승인이 필요하면 평소처럼 사람에게 요청합니다.

### 그래프 연결하기 {#link-graphs}

입력에는 다른 Artifact를 연결할 수 있습니다. 다른 호출의 출력도 됩니다.

```rust
artf idea = concept!(reviewer = reviewer)
artf hero = character!(reviewer = reviewer, sheet = idea-front)
```

`hero-sheet`는 이름과 eval을 그대로 두고 `idea-front`의 파일을 읽습니다. `hero-sheet`를 읽는 eval은 `idea-front`의 eval도 함께 기다립니다. 파일은 파일끼리, 폴더는 폴더끼리만 연결할 수 있습니다.

## 팁 {#tips}

**팁**은 Artifact를 잘 만드는 방법을 만드는 쪽에 알려 줍니다. `tip NAME = "PATH"`에 텍스트 파일이나 `SKILL.md`가 있는 폴더를 지정하므로, 이미 쓰던 에이전트 스킬을 고치지 않고 그대로 달 수 있습니다. 그래프에 속하지 않은 Artifact에도 달 수 있습니다.

```sh
artifactize config tips             # 팁이 있는 Artifact와, 각 팁을 언제 읽을지
artifactize config tips hero-rig    # 팁 본문과, 그래프 안의 이름이 여기서 무엇인지
```

팁 본문에는 `mesh`나 `rig` 같은 그래프 안의 이름을 써도 됩니다. 이번 호출에서 그 이름이 `hero-mesh`와 `hero-rig`라는 것과 각각의 경로를 명령이 함께 알려 줍니다. [플러그인](../agent-plugin/plugin.md)을 설치한 코딩 에이전트는 Artifact를 만들거나 고치기 전에 팁부터 읽습니다.

팁은 조언이지 평가 기준이 아닙니다. 리뷰어에게는 보이지 않고, 팁을 고쳐도 기존 결과는 그대로 유효합니다. 꼭 지켜야 하는 내용은 eval에 적으세요.

## 플러그인에 담아 배포하기 {#ship-a-graph}

플러그인에는 toolset과 함께, 또는 toolset 없이 그래프만 담을 수 있습니다.

```text
studio/
├── plugin.toml          namespace = "studio", title = "Character Studio"
├── character.artf       artf! character(…), artf rules, artf checks
├── rules/, checks/      eval이 읽고 실행하는 파일
├── skills/rigging/      팁
└── plugins/turntable/   studio만 쓰는 완전한 플러그인
```

```rust
artf rules : files = { path = "rules/", basis = true }
```

`artifactize plugin add PATH/TO/studio`로 설치한 뒤에는 `artf hero = studio.character!(reviewer = reviewer)`처럼 namespace를 붙여 호출합니다.

- **이름이 섞이지 않습니다.** 플러그인 안에서 `rules`는 언제나 플러그인의 Artifact이고, toolset 이름은 플러그인이나 내장 toolset을 가리킵니다. 프로젝트에 같은 이름이 있어도 그쪽을 가리키지 않습니다. 프로젝트의 profile도 직접 가리킬 수 없으니 매개변수로 받으세요.
- **함께 쓰는 자료**는 패키지 안의 경로를 가리키는 `basis` Artifact로 선언합니다. 모든 호출이 같은 자료를 읽고, 프로젝트에서는 `studio-rules`라는 이름으로 보입니다. 플러그인을 새 버전으로 바꾸는 등 이 자료의 파일이 바뀌면 자료를 읽는 eval을 다시 리뷰합니다.
- **필요한 플러그인**은 패키지 안의 `plugins/NAMESPACE/`에 넣습니다. 출력을 볼 뷰어가 필요할 때 쓰면 됩니다. 이 플러그인은 프로젝트에 보이지 않습니다.
- **설치할 때 패키지를 점검합니다.** 패키지에 없는 것을 가리키는 플러그인은 `plugin add`가 거부합니다. 설치한 폴더가 Git 저장소에 있으면 저장소 주소와 커밋도 기록하고, `plugin list`에서 보여 줍니다.

설치한 그래프는 내 저장소에 있는 사본이므로 마음껏 고쳐 써도 됩니다.

그래프를 공유하기 전에 다음을 확인하세요.

1. 머리색처럼 처음 만든 작품에만 맞는 내용은 eval에서 빼고 입력으로 옮깁니다.
2. 취향으로 정하는 Human eval은 그대로 둡니다. 전문 지식으로 판단하던 Human eval이라면 기준을 글로 적어 Agent eval로 바꾸거나, 함께 배포하는 기준 자료와 비교하게 합니다.
3. 새 프로젝트에 패키지를 설치하고 처음 만든 작품으로 그래프를 호출한 뒤, `GREEN`이 나올 때까지 `verify`를 실행합니다.

[translate 예제](https://github.com/lhj6102/artifactize/tree/main/examples/plugins/translate)는 바로 설치할 수 있는 완성된 패키지입니다. 번역할 문서를 넣으면 용어집과 번역문을 만들게 합니다.
