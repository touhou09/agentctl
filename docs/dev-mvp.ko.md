# 로컬 개발 작업 안내 (`agentctl dev`)

`agentctl dev`는 worktree 하나에서 Epic 하나를 진행합니다. 다음에 할 일을 짧은 brief로 알려 주고, 커밋마다 검사를 실행하고, 오너의 결정이 필요한 곳에서 멈춥니다.

```text
 오너     agentctl          구현자                 agentctl                    오너
 Epic ──→ 분해, 배정 ──→ 테스트 커밋(RED)  ──→  검사  ──통과──→  다음 brief
                         코드 커밋(GREEN) ──→   │                  │ 모두 끝남
                               ↑                │ 실패             ↓
                               └─ 수정 brief ───┘      전체 CI → 멈춤 → 승인 → PR 열기 → 머지
```

## 시작하기

작업 브랜치가 필요합니다. 기본 Rust 프로젝트는 기준 커밋에 `Cargo.toml`과 `scripts/ci.sh`가 있어야 합니다. Tauri 앱과 Node 프로젝트의 조건은 아래에 있습니다. 커밋하지 않은 변경이 있으면 시작하지 않습니다.

### 자동 분해와 Orca 배정

Orca 터미널 안에서 실행합니다. `orca` CLI와 로컬 Orca 런타임이 필요합니다.

```sh
cargo build --locked
agentctl dev start ../epic.md     # 오너의 Epic을 등록합니다.
agentctl dev derive               # Story > Task > Subtask를 만듭니다. 결과와 plan_digest를 읽습니다.
agentctl dev dispatch <plan_digest> claude claude-opus-5-5 high
agentctl dev status               # 진행 상태를 봅니다.
```

`dispatch`는 구현자 한 명을 새 하위 worktree와 새 브랜치에서 시작합니다. 구현자는 `agentctl dev -C <처음 worktree>`로 brief를 받고 검사합니다. `agentctl` 실행 파일은 작업이 끝날 때까지 같은 위치에 두고 다시 빌드하지 않습니다. 상태 파일에 이 빌드가 모르는 필드가 있으면 `invalid_state`로 멈춥니다. 그 Epic은 시작한 빌드로 끝냅니다. 읽지 못하는 옛 제안이 있으면 그 worktree에서 새 제안도 막힙니다. 파일(Git 디렉터리의 `agentctl/proposals.json`)을 옮겨 두고 다시 합니다.

계획에 `token_limit`(2 이상, Tauri 앱의 가져온 Epic만)이 있으면 감독 Epic입니다. `autonomy`는 `token_limit`이 있어야 합니다. 두 필드의 `null`은 필드가 없는 것과 같습니다. `agentctl`에는 감독자가 없습니다. 외부 감독자가 `dispatch <plan_digest> claude claude-opus-5-5 high --supervised`로 작업자를 시작하고, 단계마다 Git 디렉터리의 `agentctl/epic-permit.json`에 허가를 씁니다. `--supervised`가 없으면 `dispatch`는 작업자를 시작하지 않고 `supervisor_required`로 거부합니다. 허가가 없는 단계는 45초 기다린 뒤 `supervisor_required`로 멈춥니다.

Epic 본문은 구현자에게 전달됩니다. 그래서 자동으로 배정하지 않습니다. 사람이 분해 결과를 읽고 그 `plan_digest`를 직접 적어야 합니다.

### 티켓에서 시작

Epic 파일을 쓰는 대신 티켓 하나를 Epic으로 씁니다. 티켓 폴더는 [티켓 명령](tickets.md)과 같은 설정 파일이 정합니다. 이 명령은 티켓을 읽기만 합니다.

```sh
agentctl ticket ready demo --under DEMO-1 --limit 1   # 다음에 시작할 티켓을 고릅니다.
agentctl dev start --ticket DEMO-7 --scope src/lib.rs
agentctl dev derive
```

- Epic 제목은 티켓의 ID와 제목입니다. 인수 조건은 티켓 설명의 `인수 조건` 제목 아래에 있는 목록 항목입니다. 그 제목이 없으면 `확인 방법`, `Acceptance`, `완료 조건` 순서로 찾습니다. 항목마다 `A1`, `A2`처럼 번호를 붙입니다.
- 체크된 항목(`- [x]`)은 이미 맞는 결과이므로 `(keep)` 항목이 됩니다. 들여쓴 항목, 코드 블록 안의 줄, 댓글은 쓰지 않습니다.
- `--scope`는 Epic의 `## Scope`가 됩니다. 여러 번 쓸 수 있습니다. 없으면 `derive`가 `src/`를 씁니다. `## Out of scope`는 `- none`입니다.
- 목록 항목이 없는 티켓은 `invalid_ticket`으로 거부합니다. 만든 Epic 본문은 `claim` 결과의 `epic`에서 읽습니다. 사람이 분해 결과를 읽고 `plan_digest`를 적는 단계는 그대로입니다.
- 티켓의 상태는 바꾸지 않습니다. 시작한 뒤에 티켓이 바뀌어도 이 Epic은 바뀌지 않습니다.

### LLM이 만든 계획

`derive`는 규칙으로만 나눕니다. 뜻을 보고 나누려면 대화형 LLM이 만든 계획을 가져옵니다. 이 방법은 `start`와 `derive`를 쓰지 않습니다. [대화형 LLM으로 계획 만들기](plan-quickstart.ko.md)를 봅니다.

### 직접 진행

```sh
agentctl dev start ../epic.md
agentctl dev claim claude:<session-id>          # 구현자를 정합니다.
agentctl dev plan claude:<session-id> plan.json # 직접 쓴 계획을 검사하고 저장합니다.
agentctl dev watch claude:<session-id>          # 새 커밋마다 자동으로 검사합니다.
```

`plan` 대신 `agentctl dev derive`를 써도 됩니다. `watch` 대신 `agentctl dev check <identity>`를 쓰면 한 번만 검사합니다. Epic과 계획 파일은 worktree 밖에 두거나 먼저 커밋합니다.

### 가벼운 구현자로 직접 진행

구현자가 쓰는 토큰의 대부분은 요청마다 다시 보내는 시작 컨텍스트입니다. 직접 진행에서는 구현자를 여는 쪽이 실행 옵션을 정하므로, 도구와 설정을 줄여서 열 수 있습니다. `dispatch`는 Orca가 구현자를 열기 때문에 이 옵션을 쓸 수 없습니다.

```sh
agentctl dev start ../epic.md
agentctl dev claim claude:<session-id>
agentctl dev derive
claude -p "$(cat ../brief.md)" --model claude-opus-5-5 --effort high \
  --strict-mcp-config --setting-sources project,local \
  --tools "Bash,Read,Edit,Write,Grep,Glob" --permission-mode acceptEdits \
  --allowedTools "Bash(git add:*)" "Bash(git commit:*)" "Bash(git status:*)" "Bash(git diff:*)" \
    "Bash(git log:*)" "Bash(cargo:*)" "Bash(sh scripts/ci.sh:*)" "Bash(ls:*)" "Bash(cat:*)" "Bash(echo:*)" \
    "Bash(agentctl dev claim:*)" "Bash(agentctl dev check:*)" Read Edit Write Grep Glob
```

`../brief.md`에는 구현자가 따를 순서를 적습니다. 자신의 identity, `claim`으로 brief 받기, brief의 `allowed_paths`만 바꾸기, 커밋한 뒤 `check` 실행하기, `next.action`이 `await_owner`가 되면 멈추기입니다.

| 구현자를 여는 방법 | 시작 컨텍스트 | 인수 조건 2개인 합성 Epic 한 번 | 같은 일을 `agentctl` 없이 |
| --- | --- | --- | --- |
| 기본 설정 | 약 35k-38k 토큰 | 523k, 529k 토큰 (요청 12번) | 483k, 528k 토큰 (요청 11-12번) |
| 위 옵션 | 약 9k 토큰 | 166k, 176k 토큰 (요청 13-14번) | 146k, 142k 토큰 (요청 12번) |

- 2026-12-22에 작은 합성 Rust 프로젝트에서 측정했습니다. 모든 실행이 커밋 4개로 통합 검사를 통과했습니다. 실제 티켓의 비율은 다를 수 있습니다.
- 토큰을 줄이는 것은 실행 옵션입니다. `agentctl dev`는 구현자의 토큰을 줄이지 않습니다. `claim`과 `check`의 왕복으로 요청이 0-2번 늘어납니다. 그 대신 테스트가 먼저 실패하고 나중에 통과했다는 근거, 경로 검사, 승인 전 정지를 줍니다.
- 허용 목록에 없는 명령은 거부되고, 거부 한 번이 요청 한 번을 씁니다. 구현자가 흔히 쓰는 명령을 목록에 넣습니다. 목록이 좁았던 실행은 같은 일에 요청 17-18번, 196k-232k 토큰을 썼습니다.
- `--setting-sources project,local`은 사용자 설정을 읽지 않습니다. 그래서 사용자의 hook, 플러그인, 전역 지침이 구현자에게 적용되지 않습니다. MCP만 빼면 내장 도구 전체가 대신 올라와서 줄지 않습니다. `--tools`로 도구를 정해야 줄어듭니다.
- identity는 `dispatch`보다 약합니다. 직접 `claim`한 이름은 스스로 밝힌 것입니다.

## Epic 쓰기

Epic은 다음 형식으로 씁니다.

```markdown
# 제목

## Acceptance

### 사용자가 얻는 결과
- A1: `slugify("Hello World")`는 `hello-world`를 돌려준다
- A2: 결과는 64자를 넘지 않는다 (after A1)
- A3 (keep): `greet`는 지금처럼 `hello`를 돌려준다

## Scope

- src/lib.rs

## Out of scope

- docs/
```

| 쓰는 것 | 뜻 |
| --- | --- |
| `### 제목` | Story 하나. 없으면 Epic 전체가 Story 하나 |
| `- A1: 결과` | Subtask 하나. ID는 겹치면 안 됨 |
| 첫 번째 `` `코드 이름` `` | 같은 이름이나 명령을 다루는 항목은 Task 하나로 묶음 |
| `(after A1, A2)` | 먼저 끝나야 하는 항목. 앞에 나온 이름을 다시 쓰면 의존성이 자동으로 생김 |
| `(keep)` | 이미 맞는 결과. 코드를 바꾸지 않고 통과하는 테스트만 추가함 |
| `## Scope` | 바꿀 코드 경로. 없으면 `derive`는 `src/`를 씀. 있으면 모든 계획의 `paths`가 이 안에 있어야 함 |
| `## Risks` | `- A1: authority_bypass`처럼 적음. 해당 Story는 테스트 설계를 한 번 받음 |
| `## Open questions` | 검사로 답할 수 없는 시스템 간 질문 |
| `## Out of scope` | 필수. 제외할 경로가 없으면 `- none` |

Story, Task, Subtask ID는 Epic에 쓴 이름에서 나옵니다. 항목의 순서를 바꾸거나 다른 항목을 추가해도 그대로입니다. 직접 쓰는 계획의 JSON 양식은 `claim` 결과의 `template`에 있습니다.

## 단계별 검사

| 단계 | 검사 |
| --- | --- |
| RED | 변경 파일이 허용된 경로 안에 있음. 지정한 테스트가 실제로 실행되고 실패함. 컴파일 오류는 RED가 아님. Cargo 프로젝트는 `fmt`, `clippy` |
| GREEN | 같은 테스트가 통과함. 테스트 파일은 그대로임. Cargo 프로젝트는 `fmt`, `clippy`, Node 프로젝트는 `npm run check` |
| `(keep)` 항목 | RED 없음. 테스트 파일만 추가하고 바로 통과해야 함. GREEN과 같은 검사 |
| Task가 끝날 때 | 전체 테스트 |
| Story가 끝날 때 | Story에 속한 모든 Subtask의 테스트 |
| Epic이 끝날 때 | 통합 커밋에서 `scripts/ci.sh`, Tauri 앱의 `scripts/check.sh app` 또는 Node 프로젝트의 `npm run check`와 `npm test`, 그리고 모든 인수 테스트 |

검사 명령은 고정되어 있습니다. 계획은 검사 명령이나 `scripts/`를 바꿀 수 없습니다.

## 자동과 수동

| 자동 | 수동 |
| --- | --- |
| Epic 분해, 계획 검증, 다음 Subtask 선택, brief 작성 | Epic 작성, 분해 결과 확인, `dispatch` 실행(오너) |
| 구현자 시작, 모델과 worktree 확인 | 테스트와 코드 작성, 커밋(구현자) |
| 커밋 검사, 수정 brief, 다시 검사 | `watch`를 쓰지 않을 때 `check` 실행(구현자) |
| 통합 CI, 오래된 근거 무효화, 중복 거부 | 승인, 재시도 결정(오너) |
| 승인한 revision의 push와 PR 하나 열기(`pr open`), PR 상태 읽기(`pr status`) | `pr open`과 `pr status` 실행, 머지(오너) |
| 머지 뒤 작업자 release, worktree 삭제, 상태 보관(`finish`) | `finish` 실행, 남은 변경 처리(오너) |

`종료 코드 0`은 통과, `2`는 거부, `3`은 검사 실패나 결론 없음입니다.

## 멈추는 경우

- **같은 단계가 세 번 실패함:** 오너가 터미널에서 `agentctl dev retry`를 실행하면 그 Subtask를 RED부터 다시 합니다. 테스트가 잘못되었을 때도 이 방법을 씁니다. 지금 단계의 마지막 검사가 실패했으면 시도가 남아 있어도 `retry`를 쓸 수 있습니다.
- **통과한 Subtask에서 결함을 찾음:** 승인이나 PR 뒤에도 오너가 터미널에서 `agentctl dev retry <subtask>`를 실행하면 그 Subtask를 RED부터 다시 합니다. 통합 단계는 Subtask의 테스트 파일을 바꿀 수 없기 때문입니다. 확인 문구가 무효가 되는 것을 적습니다: 그 Subtask의 RED와 GREEN 실행, 그 Subtask에 기대는(`depends_on`, 간접 포함) Subtask의 GREEN 실행, 통합 실행, 승인. 기록은 `void`로 남고 코드와 커밋은 그대로입니다. RED는 고친 테스트가 실패해야 통과하므로 구현자는 그 Subtask의 구현을 같은 커밋에서 되돌리고 GREEN에서 다시 넣습니다. 기대는 Subtask에 바꿀 코드가 없으면 빈 커밋(`git commit --allow-empty`) 뒤에 `check`합니다. 새 revision은 `check`와 `approve`를 다시 거치고, 열린 PR은 `pr open`이 일반 push로 갱신합니다. 계획에 없는 Subtask(`not_in_plan`), 아직 통과하지 않은 Subtask(`not_passed`, 인자 없는 `retry`를 씁니다), 자동 진행 계획(`autonomy`, `token_limit`: `reopen_unsupported`)은 거부합니다. `finish`가 시작된 뒤(`already_merged`)에도 거부합니다. 한계: 로컬 상태는 PR 머지를 `finish` 전에는 모릅니다. 머지한 뒤 `finish` 전에 다시 열지 않습니다.
- **위험이 있는 Story:** 되돌릴 수 없는 데이터 손실, 개인정보 노출, 권한 우회만 해당합니다. 구현 전에 테스트 설계를 한 번 받습니다.
- **검사로 답할 수 없는 시스템 간 질문:** 통합 검사를 통과한 뒤 설계 평가를 Epic마다 한 번만 받습니다.
- **배정을 확인하지 못함:** 아래 "배정이 안전한 이유"를 봅니다.
- **모든 검사 통과:** 오너가 터미널에서 `agentctl dev approve <전체 revision>`을 실행합니다. 새 커밋이 생기면 승인과 근거는 무효입니다. 승인 뒤에는 [PR 열기와 머지 확인](#pr-열기와-머지-확인)으로 갑니다.

테스트 설계와 설계 평가는 `agentctl dev advice <story_id|epic> <identity> <file>`로 기록합니다. 구현자는 답할 수 없습니다. PR 리뷰어는 배정하지 않습니다.

## PR 열기와 머지 확인

승인한 revision을 GitHub PR로 보내고, 오너가 머지할 때까지 상태를 읽습니다. `git`과 `gh`가 필요합니다. 원격 저장소는 `origin`입니다. 모든 `gh` 호출은 `origin`의 GitHub 저장소를 `-R`로 지정합니다. 그래서 `upstream` 원격, `gh repo set-default`, `GH_REPO`는 결과를 바꾸지 않습니다.

```text
approve <rev> ──→ pr open <rev> ──→ pr status ──→ (CI, 리뷰) ──→ 오너 머지 ──→ pr status: merged
                   │ 승인 없음, 커밋 바뀜,                │ head가 승인과 다름
                   ↓ 트리 더러움: push 안 함              ↓ reapprove: 다시 check, approve
```

```sh
agentctl dev pr open <전체 revision>   # 작업 브랜치를 push하고 PR 하나를 엽니다.
agentctl dev pr status                 # PR 상태와 다음 행동을 JSON으로 돌려줍니다.
```

### `pr open`의 순서

1. 상태를 잠급니다. 인자가 현재 HEAD의 전체 revision이고, 작업 트리가 깨끗하고, `dev status`의 `next.action`이 `owner_merge`여야 합니다. 즉 같은 revision의 승인과 통합 검사 근거가 있어야 합니다. 아니면 `wrong_revision`, `dirty_worktree`, `not_approved`로 거부하고 아무것도 push하지 않습니다.
2. `git remote get-url origin`에서 GitHub 저장소(`HOST/OWNER/REPO`)를 읽습니다. https, ssh, scp 형식의 URL만 읽습니다. 읽지 못하면 `remote_unknown`입니다. 실제 push URL(`pushurl`, `insteadOf`, `pushInsteadOf`를 적용한 것)이 하나라도 다른 저장소를 가리키면 `remote_mismatch`입니다. 두 거부 모두 push와 `gh` 호출 전에 일어납니다.
3. `git ls-remote --symref origin HEAD`로 기본 브랜치를 읽습니다. 읽지 못하면 `remote_unknown`입니다. 작업 브랜치가 기본 브랜치이면 `default_branch`로 거부합니다.
4. `gh pr list -R <저장소> --head <작업 브랜치> --state all`로 기존 PR을 조회합니다. 조회하지 못하면 `pr_unknown`으로 거부하고 push하지 않습니다. 다른 저장소(fork)의 PR은 세지 않습니다.
5. PR을 하나 고릅니다. 열린 PR이 있으면 그 PR입니다. 없으면 head가 이 revision인 PR(머지됨, 닫힘)입니다. 고른 PR이 열려 있지 않으면 그 PR을 돌려줍니다. push하지 않고 새 PR도 열지 않습니다. `pr status`도 같은 규칙으로 PR을 고릅니다.
6. `git push origin <revision>:refs/heads/<작업 브랜치>`를 실행합니다. force push는 없습니다. 원격 브랜치에 승인한 revision의 조상이 아닌 커밋이 있으면 Git이 거부하고 `push_rejected`가 됩니다.
7. 열린 PR이 있으면 그 PR을 돌려줍니다(`created: false`). 없으면 `gh pr create -R <저장소> --base <기본 브랜치> --head <작업 브랜치>`로 하나를 엽니다(`created: true`). 생성 결과를 모르면 `pr_unknown`입니다. 같은 명령을 다시 실행하면 4단계에서 먼저 조회하므로 PR은 하나입니다.

명령은 이 두 형식만 받습니다. 브랜치, 원격, force, 머지를 고르는 인자는 없습니다. 다른 인자는 `invalid_usage`입니다. 오너 터미널 확인은 요구하지 않습니다. 오너의 결정은 `approve`이고, `pr open`은 승인한 revision만 내보냅니다. MCP는 이 명령을 노출하지 않습니다.

### `pr status`의 결과

```json
{"pr":{"number":7,"url":"https://github.com/o/r/pull/7","state":"OPEN"},
 "approved_revision":"<sha>","head":"<sha>","head_approved":true,
 "ci":"passed","review":"none","mergeable":"yes","merge_commit":null,
 "next":{"action":"owner_merge","reason":"ready"}}
```

| 필드 | 값 |
| --- | --- |
| `ci` | `passed`, `failed`, `pending`, `none`(보고된 검사 없음), `unknown` |
| `review` | `approved`, `changes_requested`, `required`, `none`, `unknown` |
| `mergeable` | `yes`, `no`(충돌), `unknown` |
| `head_approved` | PR head가 `approve`한 revision과 같은지. 다르면 로컬 근거와 승인을 통과로 세지 않습니다 |

`pr status`는 `pr open`의 2단계와 같은 규칙으로 저장소를 읽고, 같은 코드(`remote_unknown`, `remote_mismatch`)로 거부합니다. 조회에 실패하면 모든 값이 `unknown`이고 `next.action`은 `recheck`입니다. 실패는 통과가 아닙니다. `next.action`은 다음 중 하나이며 위에서부터 먼저 맞는 것입니다.

| `next.action` | 조건 |
| --- | --- |
| `recheck` | 조회 실패 |
| `open_pr` / `await_approval` | 열린 PR이 없고, head가 승인한 revision인 PR도 없음. 승인이 현재 HEAD의 것이면 `open_pr`. 머지되거나 닫힌 PR 뒤에 새 커밋을 승인한 경우도 `open_pr`입니다 |
| `merged` | PR이 머지됨. `merge_commit`에 커밋이 있습니다 |
| `closed` | 머지 없이 닫힘. 오너가 정합니다 |
| `reapprove` | PR head가 승인한 revision과 다름. 새 커밋은 `check`와 `approve`를 다시 거칩니다 |
| `fix_needed` | CI 실패, 변경 요청, 또는 충돌. `reason`이 원인을 적습니다 |
| `recheck` | `ci`, `review`, `mergeable` 중 하나가 `unknown`. `reason`이 그 필드를 적습니다 |
| `wait_ci` | CI가 진행 중 |
| `await_review` | 저장소 규칙이 리뷰를 요구함 |
| `owner_merge` | 오너가 머지합니다. `agentctl`은 머지하지 않습니다 |

`merged`이면 `next.then`이 `agentctl dev finish <승인한 revision>`입니다. [머지 뒤 정리](#머지-뒤-정리)를 봅니다.

`ci`가 `none`이면 GitHub에 보고된 검사가 없다는 뜻입니다. 이때는 승인한 revision의 로컬 통합 검사가 근거입니다. 그래서 `head_approved`가 `true`일 때만 `owner_merge`가 됩니다.

## 머지 뒤 정리

오너가 PR을 머지하면 `finish`가 그 Epic의 작업자와 worktree를 정리하고 상태를 보관합니다. 남은 변경이 있으면 아무것도 지우지 않습니다.

```text
pr status: merged ──→ finish <rev> --dry-run ──→ finish <rev>
                       (읽기만)                    │ 1. 모든 대상과 검사 로그 확인. 막는 것이 있으면 거부
                                                    │ 2. 기록 history/finish-<rev>.json
                                                    │ 3. state.json → history/ (close와 같은 보관)
                                                    │ 4. 보관본과 검사 로그 확인
                                                    │ worktree마다:
                                                    │ 5. 그 worktree의 작업자마다 다시 확인하고 release
                                                    │ 6. 그 worktree를 다시 검사
                                                    ↓ 7. git worktree remove <경로> (force 없음)
```

```sh
agentctl dev finish <전체 revision> --dry-run   # 지울 것, 남길 것, 막는 것을 JSON으로 봅니다.
agentctl dev finish <전체 revision>             # 정리합니다.
```

### 정리하는 조건

- **머지됨:** 인자가 `approve`한 revision이어야 합니다(`not_approved`). `pr status`와 같은 규칙으로 `origin` 저장소의 PR을 읽습니다. PR이 `MERGED`이고 PR head가 승인한 revision이어야 합니다. 조회 실패, 다른 상태, 다른 head는 `not_merged`로 거부합니다.
- **대상:** `state.dispatches`에 Dispatch ID와 worktree가 기록된 작업자와 그 worktree만 지웁니다. 배정이 없는 Epic은 상태만 보관합니다. 홈 worktree(상태가 있는 곳), 브랜치, 원격 브랜치는 남깁니다. Dispatch ID는 있고 worktree가 없는 작업자(예: 검증에 실패한 시작)는 release하지 않고 `keep.workers`에 보여 줍니다. 같은 worktree를 쓰는 다른 Dispatch(예: 조정자가 보낸 검토자)는 release하지 않지만, 모두 멈춰 있어야 지웁니다(아래 `worker`).
- **대상 worktree마다 막는 것(`blocked`):**

| `kind` | 조건 |
| --- | --- |
| `symlink` | 기록된 경로가 심볼릭 링크 |
| `not_listed` | 경로가 있지만 `git worktree list`에 없음 |
| `main_checkout` | 저장소의 주 checkout이거나 홈 worktree |
| `default_branch` | `origin`의 기본 브랜치를 checkout함 |
| `other_epic` | 그 worktree의 Git 디렉터리에 `agentctl/`이 있음(다른 Epic의 상태) |
| `replaced` | 이어서 실행할 때, 그 경로의 Git worktree 이름이나 브랜치가 첫 실행과 다름 |
| `uncommitted` | 커밋하지 않은 변경 |
| `untracked` | 추적하지 않는 파일(ignore되지 않은 것) |
| `ignored` | ignore된 파일 중 빌드 결과가 아닌 것(예: `.env`) |
| `local_commits` | 승인한 revision에 없는 커밋 |
| `unreadable` | Git 조회 하나라도 실패함: 상태, 커밋, ignore 목록, 기본 브랜치(`git ls-remote`, 실행마다 한 번) |
| `worker` | 그 worktree를 쓴 작업자 중 하나가 일할 수 있거나 상태를 모름. `worker-show`의 `activity`가 없거나 `idle`이고, 다음 중 하나일 때만 정리합니다: `state`가 `succeeded` 또는 `failed`이고 `stage`가 `settled`임. 또는 `state`가 `stopped`, `stage`가 `process_stopped`, `liveness`가 `exited`임(Orca가 프로세스의 끝을 확인함). 조회 실패, `liveness`가 `exited`가 아닌 `stopped`, `working`·`waiting`·`blocked` 같은 다른 `activity`는 막습니다. 같은 Orca workspace를 쓰는 모든 Dispatch에도 같은 규칙을 씁니다. 기록되지 않은 것, 다른 Run의 것, 후속 Dispatch(아래 **후속 Dispatch**)를 포함합니다. 그 Dispatch를 모두 확인하지 못하면 `<Dispatch> follow-ups unknown`으로 막습니다 |

- **ignore된 파일:** `git ls-files --others --ignored --exclude-standard --directory`로 읽고 `ignored` 목록에 `kind`와 함께 적습니다. worktree 루트의 `target/`, `src-tauri/target/`, `node_modules/`, `src-tauri/gen/`(또는 `src-tauri/gen/schemas/`)만 `build`이며 worktree와 함께 지웁니다. 다시 만들 수 있기 때문입니다. 단, 다음은 `other`입니다.
  - `target/` 바로 아래에서 Cargo가 만드는 항목(`CACHEDIR.TAG`, `.rustc_info.json`, `.future-incompat-report.json`, `debug`, `release`, `doc`, `package`, `tmp`)과 rust-analyzer의 `flycheck<숫자>/` 디렉터리가 아닌 것(예: 작업자가 남긴 `target/report.md`). 이 이름이라도 심볼릭 링크이면 `other`입니다(예: `target/tmp` → 다른 디렉터리).
  - `target/tmp/` 바로 아래의 디렉터리가 아닌 것: 일반 파일(예: `target/tmp/failed-seeds.txt`)과 심볼릭 링크. 디렉터리는 테스트의 fixture이므로 `build`입니다.
  - `src-tauri/gen/`에서 `schemas/` 디렉터리가 아닌 것. `schemas/`에서 Tauri build가 매번 쓰는 이름의 일반 파일이 아닌 것. 그 이름은 `acl-manifests.json`, `capabilities.json`, `desktop-schema.json`, `mobile-schema.json`, `<플랫폼>-schema.json`(`macOS`, `windows`, `linux`, `android`, `iOS`)입니다(tauri-build 2.6.2, tauri-utils 2.9.2의 소스).
  - `src-tauri/target/`도 `target/`과 같은 규칙입니다. 나머지도 모두 `other`이며 정리를 막습니다. 비밀값이나 손으로 만든 파일일 수 있기 때문입니다.
- **도구가 만든 폴더:** worktree 루트의 `.serena/`는 `tool`이며 worktree와 함께 지웁니다. Serena MCP가 자동으로 만드는 폴더입니다. 단, 다음은 `other`이며 정리를 막습니다.
  - `.serena/` 바로 아래에서 `project.yml`, `project.local.yml`, `.gitignore`(일반 파일), `memories/`, `cache/`(디렉터리)가 아닌 것. 이 이름이라도 심볼릭 링크이면 `other`입니다.
  - `memories/` 안의 모든 항목. Serena의 memory는 사람이나 에이전트가 쓴 내용입니다. `cache/` 안은 보지 않습니다. Serena가 다시 만들기 때문입니다.
  - worktree 루트가 아닌 `.serena/`(예: `src/.serena/`).
- **막는 것이 하나라도 있으면** 실행은 `finish_blocked`로 거부하고 message에 남은 것을 적습니다. 첫 실행이면 아무것도 바꾸지 않았고, message가 `Nothing was deleted.`로 시작합니다. 이어서 실행하다 막히면 message가 이미 한 일(보관본 경로, release한 작업자, 터미널이 남은 작업자, 지운 worktree)과 남은 worktree를 먼저 적습니다. `--dry-run`은 같은 목록을 `blocked`에 담아 종료 코드 0으로 돌려줍니다.
- **보관 먼저:** 첫 실행은 보관하기 전에 모든 검사 로그가 있고 남은 대상 worktree 밖에 있는지 확인합니다. 아니면 아무것도 바꾸지 않고 `logs_missing`으로 거부합니다. 보관한 뒤에는 지우기 전에 보관본이 읽히는지, 승인 기록이 같은지, 로그가 그대로인지 다시 확인합니다. 이때 거부하면 message가 이미 한 일을 먼저 적습니다. 로그와 보관본은 홈의 Git 디렉터리에 있으므로 worktree를 지워도 남습니다.
- **release:** worktree마다 그 worktree를 쓴 모든 작업자를 `orca orchestration worker-release`로 release합니다. 작업자마다 release 바로 전에 `worker-show`를 다시 읽고, 일할 수 있으면 release하지 않고 `finish_blocked`로 거부합니다. 종료 코드가 0이고 `result.state`가 `released` 또는 `already_released`일 때만 다음으로 갑니다. 예외: 프로세스가 끝난 `stopped` 작업자는 `retained`이고 `result.reason`이 `identity_unproven`이어도 다음으로 갑니다. Orca는 `stopped` 작업자에게 터미널을 검사하지 않고 항상 이 값을 줍니다. Orca는 그 터미널을 닫지 않으므로 터미널은 Orca에 남습니다. 결과는 그 작업자를 `delete.workers`가 아닌 `keep.terminals`에 적고, message는 `Released`가 아닌 `Kept terminal`에 적습니다. 그 밖의 `retained`(사용자가 연 터미널, 소유한 터미널이 없음 등), `release_pending`, `release_unknown`, 모르는 값은 `release_failed`로 거부하고 지우지 않습니다.
- **후속 Dispatch:** 조정자가 끝난 작업자에게 `orca orchestration send --to dispatch:<A> --type dispatch`로 일을 더 주면 Orca는 새 Dispatch B를 만들고 A의 터미널을 B에게 넘깁니다. 그러면 A의 release는 `retained`이고 `result.reason`이 `ownership_transferred`입니다. 이때 `finish`는 후속 Dispatch를 찾습니다. 찾는 방법은 아래 **같은 workspace의 Dispatch**와 같고, 그 가운데 `followUpOf`를 A부터 따라가 사슬(A→B→C)을 만듭니다. 사슬의 Dispatch마다 위의 `worker` 규칙으로 다시 확인합니다. 하나라도 일할 수 있으면 release하지 않고 `finish_blocked`로 거부합니다. 모두 끝났으면 사슬의 마지막 Dispatch만 release합니다(터미널을 가진 것). 결과가 `released` 또는 `already_released`가 아니면 `release_failed`로 거부합니다. release한 후속 Dispatch는 바로 `delete.workers`에 한 번만 더하고 기록에 씁니다. 그다음 A를 다시 release하고 위의 규칙으로 판단합니다. A의 release가 실패해도 message의 `Released`와 다시 실행한 결과의 `delete.workers`에 그 후속 Dispatch가 나옵니다. 사슬을 증명하지 못하면(조회 실패, 같은 Dispatch를 이은 후속이 둘 이상, 다른 workspace, 고리) 후속 Dispatch를 release하지 않습니다. 그러면 A는 `ownership_transferred`로 남고 `release_failed`로 거부합니다. `finish`는 터미널을 직접 닫거나 프로세스를 끝내지 않습니다.
- **같은 workspace의 Dispatch:** 기록된 작업자 A의 `worker-show`에서 `runId`와 `workspace`(Orca 저장소 ID와 worktree 경로)를 읽습니다. `run-list`로 모든 Run을 읽고(A의 Run이 없으면 모름), Run마다 `worker-list --run`을 읽습니다. 모든 목록은 `nextCursor`가 없을 때까지 읽습니다. A와 `workspace`가 같은 행마다 `worker-show`를 읽습니다. 다음은 모두 모름으로 보고 막습니다: Orca의 종료 코드가 0이 아님, `ok`가 `true`가 아님, 이미 받은 `nextCursor`가 다시 옴, 행의 `dispatchId`가 없음, `worker-show`의 `dispatchId`나 `workspace`가 다름. 남는 구멍: `workspace`가 없는 행(worktree가 없는 context-only Dispatch)은 보지 않습니다. 연결된 다른 Orca 서버의 Dispatch(`--include-remote`)는 보지 않습니다. `run-list`가 보여 주지 않는 Run의 Dispatch는 보지 못합니다(2026-12-22 실제 Orca에서 Run별 목록의 합과 `--run` 없는 전체 목록이 같았습니다).
- **지우는 방법:** release 다음에 그 worktree를 다시 검사하고, 바로 이어서 `git worktree remove <경로>`를 실행합니다. 검사의 마지막은 같은 workspace의 모든 Dispatch 확인이고, 그다음이 삭제입니다. 검사가 삭제 바로 앞에 오므로 release 중에 생긴 파일과 다시 일하기 시작한 Dispatch도 막습니다. 마지막 확인과 삭제 사이의 짧은 틈은 남습니다. 그 틈에 Dispatch가 ignore된 파일(예: `.serena/memories/`)을 쓰면 그 파일은 worktree와 함께 지워집니다. force가 없으므로 Git도 변경이 있는 worktree를 거부합니다. Git은 worktree 안의 심볼릭 링크를 따라가지 않습니다.

### 다시 실행

첫 실행은 `history/finish-<revision>.json`에 대상, 보관 경로, 대상마다 Git이 보여 준 worktree 이름과 브랜치를 먼저 씁니다. 대상마다 release와 삭제를 마칠 때마다 기록을 고칩니다. 중간에 끊기면 같은 명령이 이 기록으로 이어서 합니다. 이때 PR은 다시 조회하지 않습니다. 남은 대상을 release 전에 모두 다시 검사하고, worktree 이름이나 브랜치가 첫 실행과 다르면 `replaced`로 막습니다. 같은 경로에 새로 생긴 다른 worktree를 지우지 않기 위해서입니다. 이미 없는 worktree는 검사하지 않고 지운 것으로 봅니다. 기록에서 지운 대상은 다시 보지 않습니다. 그 경로에 새로 생긴 것은 이 Epic의 것이 아니므로 그대로 두고, 남은 대상을 정리합니다. 기록이 있을 때 `--dry-run`은 남은 대상을 다시 검사해 `delete`와 `blocked`에 보여 줍니다. 모두 끝났으면 같은 결과를 종료 코드 0으로 다시 돌려줍니다.

### 결과

```json
{"action":"finished","revision":"<sha>","pr":{"number":7,"url":"…","state":"MERGED"},
 "ticket":{"id":"DEMO-1","state":"started"},
 "delete":{"workers":["ctx_1"],"worktrees":["/…/child"]},
 "keep":{"home":"/…/repo","branch":"child","logs":4,"history":"/…/.git/agentctl/history",
  "workers":[],"terminals":[]},
 "ignored":[{"path":"target/","kind":"build"}],"blocked":[]}
```

`keep.terminals`는 release했지만 Orca가 터미널을 남긴 `stopped` 작업자입니다. 아직 release하지 않은 작업자는 `stopped`여도 `delete.workers`에 있습니다. `delete.workers`의 기록된 작업자 뒤에는 release한 후속 Dispatch가 붙습니다. `ignored`는 `--dry-run`에서 지금 있는 것입니다. 실행 결과에서는 각 worktree의 마지막 검사에서 찾아 그 worktree와 함께 지운 `build`와 `tool` 출력입니다. `--dry-run`은 `action`이 `preview`입니다. `ticket`은 티켓에서 시작한 Epic일 때만 값이 있고, 상태를 읽지 못하면 `unknown`입니다. 티켓 상태는 `agentctl ticket get <id> --meta`로 읽기만 하고 바꾸지 않습니다. 티켓을 완료로 바꾸는 것은 `agentctl ticket move <id> --to completed`입니다. 그 뒤의 `finish`는 `completed`를 적습니다. 오너 터미널 확인은 요구하지 않습니다. 오너의 결정은 머지입니다. `finish`는 push, 머지, 원격 브랜치 삭제, 로컬 브랜치 삭제를 하지 않습니다. MCP는 이 명령을 노출하지 않습니다.

## 배정이 안전한 이유

- **두 번 시작하지 않습니다.** 요청 ID를 먼저 저장하고 나서 시작합니다. 같은 명령을 다시 실행하면 기존 배정을 보여 줍니다.
- **결과를 모르면 조회만 합니다.** 응답을 잃으면 같은 명령을 다시 실행합니다. Orca가 그 요청을 완료로 기록했을 때만 기존 결과를 이어받습니다. 기록이 없어도 다시 시작하지 않습니다. 오너가 Orca를 확인한 뒤 터미널에서 `agentctl dev retry`를 실행합니다.
- **확인한 뒤에만 권한을 줍니다.** 요청한 모델과 effort, 로컬 실행, 별도 worktree와 브랜치가 Orca 기록과 모두 맞아야 합니다. 다르면 멈추며, 시작된 worker를 자동으로 끄지 않습니다.
- **자기 터미널만 씁니다.** 배정은 그 worktree의 Orca 터미널에서만 됩니다. 구현자 identity는 Orca가 만든 터미널에서만 쓸 수 있습니다.

## 이어서 하기

상태는 해당 worktree의 Git 디렉터리 안 `agentctl/`에 있습니다. 위치는 `git rev-parse --git-path agentctl`로 확인합니다.

- `agentctl dev status`: 진행 상태, 근거, 배정 횟수, 검사 시간을 보여 줍니다.
- 같은 identity로 `claim`하면 현재 brief를 다시 받습니다.
- 다른 세션이 이어받으려면 `agentctl dev claim <새 identity> --take-over <현재 identity>`를 실행합니다.
- 검사 도중 종료되면 결과를 남기지 않습니다. 다시 검사하면 됩니다.

## 한계

- **Epic마다 구현자 한 명입니다.** Subtask를 순서대로 진행하며 병렬로 나누지 않습니다. Kanban에는 연결되어 있지 않습니다. 티켓 상태는 바꾸지 않습니다.
- **GitHub는 `pr open`과 `pr status`만 씁니다.** 원격은 `origin`으로 고정입니다. 같은 저장소를 다른 호스트 이름으로 가리키는 URL(예: `ssh.github.com`)은 다른 저장소로 보고 거부합니다. 리뷰어를 지정하거나, 댓글을 쓰거나, CI를 다시 실행하거나, 머지하지 않습니다. 상태를 저장하지 않으므로 `pr status`는 매번 `gh`로 다시 조회합니다. 기다리는 daemon도 없습니다.
- **`pr status`는 `gh`가 보고한 값만 읽습니다.** 테스트는 가짜 `gh`와 임시 bare 저장소로만 했습니다. 실제 GitHub의 JSON 형식이 바뀌면 값은 `unknown`이 되고 `next.action`은 `recheck`입니다. 저장소 규칙(branch protection)의 모든 조건을 해석하지 않습니다. `owner_merge`여도 GitHub가 머지를 막을 수 있습니다.
- **`ci`는 rollup의 모든 항목을 봅니다.** 이름이 같은 검사가 여러 번 있고 그중 하나가 실패이면 `failed`입니다. 다시 실행해 통과한 검사의 옛 실패가 rollup에 남는지는 확인하지 못했습니다. 남는다면 `fix_needed`가 계속됩니다. 실패 쪽이므로 통과로 잘못 세지는 않습니다.
- **push 직후에는 `owner_merge`가 나올 수 있습니다.** GitHub Actions가 검사를 등록하기 전에는 보고된 검사가 없으므로 `ci`가 `none`입니다. 이때 근거는 로컬 통합 검사입니다. 실제로는 그 순간 `mergeable`이 `unknown`인 경우가 많아 `recheck`가 먼저 나옵니다. 오너는 머지 전에 `pr status`를 다시 읽습니다.
- **Epic을 `close`하거나 `finish`하면 `pr status`를 쓸 수 없습니다.** 상태가 승인과 브랜치를 알려 주기 때문입니다. 머지를 확인한 뒤에 `finish`합니다.
- **`finish`의 자동 시험은 가짜 `gh`와 가짜 `orca`를 씁니다.** 후속 Dispatch와 `.serena/`를 다루는 동작은 실제 Orca의 읽기 명령(`worker-show`, `worker-list`, `--full --json`)과 Orca 코드로 형식을 확인했지만, 실제 release로는 확인하지 않았습니다. 사슬(A→B→C)에서 마지막만 release하면 A가 `released`가 되는지는 A→B에서만 확인했습니다. A가 다시 `ownership_transferred`이면 `release_failed`로 멈춥니다. 지운 worktree를 Orca가 어떻게 표시하는지도 확인하지 못했습니다. 정리한 worktree가 Orca 목록에 남으면 오너가 Orca에서 지웁니다.
- **`finish`는 막는 쪽으로 틀립니다.** 프로세스가 끝났는지 모르는 `stopped` 작업자와, 정착한 작업자의 `retained` release는 정리를 계속 막습니다. 자료는 안전하지만 오너가 Orca와 Git에서 직접 정리해야 합니다. `target/` 바로 아래의 target triple 폴더(예: `src-tauri/target/aarch64-apple-darwin`)와 `flycheck-notes`처럼 `flycheck` 뒤가 숫자가 아닌 이름도 막습니다. `target/` 안쪽(`debug/`, `tmp/`의 디렉터리 안 등)의 내용은 보지 않습니다.
- **같은 이름과 같은 브랜치로 다시 만든 worktree는 `replaced`로 잡지 못합니다.** 첫 실행이 중간에 멈춘 뒤 같은 경로에 같은 브랜치로 worktree를 다시 만들면, 원래 것으로 보고 지웁니다. 같은 검사를 모두 거치므로 지우는 것은 허용한 `build` 출력뿐이고 브랜치는 남습니다. 후속 Dispatch는 원래 작업자와 같은 Run과 같은 Orca workspace에 있을 때만 찾습니다. 같은 workspace의 행이 `worker-show`에 `workspace`를 보여 주지 않으면 확인하지 못한 것으로 보고 막습니다.
- **`.serena/`의 설정 파일을 사람이 고쳤는지는 알 수 없습니다.** `project.yml`과 `project.local.yml`을 Serena가 만든 그대로인지 확인할 싸고 확실한 방법이 없습니다. 그래서 내용을 보지 않고 지웁니다. 그 설정을 남기려면 정리 전에 다른 곳에 옮깁니다. 저장소가 `.serena/` 전체를 ignore할 때만 `tool`로 봅니다. 일부만 ignore하면 나머지는 `untracked`나 `other`로 막습니다. 다른 도구의 폴더는 `other`입니다.
- **분해는 정해진 규칙입니다.** 모델을 쓰지 않으므로 뜻을 이해하지 못합니다. 인수 조건을 더 작게 나누거나 빠진 조건과 위험을 찾지 않습니다. 모든 Subtask가 같은 Scope를 받습니다.
- **테스트 내용은 판단하지 않습니다.** 지정한 테스트가 실패했다가 통과했는지만 봅니다. 인수 조건에 맞는지는 오너가 봅니다.
- **identity는 약한 확인입니다.** 직접 `claim`한 이름은 스스로 밝힌 것입니다. 배정된 구현자는 환경 변수의 터미널 값을 비교하며, 같은 OS 사용자의 프로세스는 이 값을 꾸밀 수 있습니다.
- **Orca 버전에 의존합니다.** Orca 1.4.271의 JSON 형식으로 확인했습니다. 첫 호출부터 요청 ID를 정하는 방법은 문서에 없고 설치된 코드와 실제 실행으로 확인했습니다. 형식이 바뀌면 권한을 주지 않고 멈춥니다.
- **승인은 사람임을 증명하지 않습니다.** 터미널이 없으면 거부합니다. 그러나 같은 OS 사용자의 프로세스는 가짜 터미널을 만들 수 있습니다.
- **근거는 실수를 막습니다.** 같은 OS 사용자가 상태 파일과 로그를 함께 고치는 것은 막지 못합니다.
- **Subtask마다 테스트 파일 한 개를 사용합니다.** 일반 프로젝트는 `tests/<name>.rs`, Tauri 앱은 `src-tauri/tests/<name>.rs`, Node 프로젝트는 `[<dir>/]<name>.test.mjs`에 둡니다.
- **검사가 한 번이라도 실행되면 계획을 바꿀 수 없습니다.** 범위를 바꾸려면 새 worktree에서 시작합니다.
- **토큰, 모델 비용, 작업 시간은 측정하지 않습니다.** 검사 시간만 측정합니다.

## 작업 공간 재사용 인수 사례

- L1. 통합 검사를 통과한 상태에서 Cargo 버전을 읽을 수 없으면 CLI와 MCP 모두 원인을 알린다. 환경을 복구하면 같은 검사 기록으로 승인 대기로 돌아간다. 버전이 바뀌면 재검사를 요구한다.
- L2. 터미널에서 검사한 전체 커밋을 지정해 Epic을 종료한다. 승인 여부와 기록을 보존하고 다음 Epic을 받을 수 있다. 진행 중이거나 커밋이 다르면 종료를 거부한다.
- L3. 계획 확인 시 직접 확인과 위임 확인을 구분한다. 위임자 지시의 참조 번호와 대리인 식별자를 기록한다. 재호출로 최초 기록을 바꿀 수 없다.

### 사용 방법

- 프로필의 도구(Cargo 또는 Node)를 실행할 수 없으면 `next.action`은 `restore_toolchain`, `next.reason`은 `cargo_unavailable`입니다. 이유 코드는 Node 프로필에서도 같습니다. 해당 클라이언트의 `HOME`과 `PATH`를 확인하고 안내에 있는 `cargo --version` 또는 `node --version`이 성공하면 상태를 다시 읽습니다. `cargo_version_changed`이면 이전 버전을 복구하거나 통합 검사를 다시 실행합니다.
- 직접 확인은 `agentctl dev confirm <id>`를 사용합니다. 해당 계획의 확인을 명시적으로 위임받았다면 `agentctl dev confirm <id> --delegate <agent:session> <decision_id>`를 사용합니다. 터미널에서 대리인과 결정 번호를 확인하고 계획 ID 앞 12자를 입력합니다. 계획 확인은 최종 승인을 부여하지 않습니다.
- `confirmation.mode`는 직접 확인 시 `direct`, 위임 확인 시 `delegated`, 예전 기록은 `unknown`입니다. 위임 시 `actor`와 `authority`도 저장합니다. 이 값은 신고한 내용이며 신원과 위임의 진위는 검증하지 않습니다. CLI와 MCP에 표시되므로 비밀값을 넣지 않습니다.
- `await_owner` 또는 `owner_merge`에서 `agentctl dev close <전체 커밋 ID>`를 실행하고 앞 12자를 입력합니다. 상태 파일은 Git 디렉터리의 `agentctl/history/`로 이동합니다. 검사 로그와 승인 기록은 보존됩니다. 승인 대기에서 종료하면 미승인으로 보관되며 이후 그 기록에서 승인할 수 없습니다.
- 종료 후 같은 작업 공간에서 새 Epic을 시작할 수 있습니다. 같은 기준 커밋의 종료된 계획은 다시 확인할 수 없습니다. 종료는 배정된 작업자 중지, 브랜치 삭제, 푸시 또는 병합을 실행하지 않습니다.

### Tauri 앱 인수 사례

- M1. Git이 추적하는 Tauri 앱 파일이 있으면 그 Tauri 패키지와 앱 검사 명령을 사용한다. 다른 프로젝트에서는 기존 루트 검사만 허용한다.
- M2. 앱 테스트가 먼저 실패하고 구현 후 통과하면 전체 앱 검사와 인수 테스트를 다시 실행한다. CI 실패 시 승인 대기를 막는다.

### Tauri 앱 프로필

기준 커밋에 루트 `Cargo.toml`이 없고, Git이 추적하는 일반 파일 `src-tauri/Cargo.toml`과 실행 파일(Git 모드 `100755`) `scripts/check.sh`가 있으면 `tauri-app` 프로필을 씁니다. 링크, 디렉터리, 실행 권한이 없는 스크립트는 인정하지 않습니다. 기본 프로젝트의 `scripts/ci.sh`도 같습니다. 패키지 이름은 보지 않습니다. 루트에 `package.json`이 있어도 이 프로필을 고릅니다. `scripts/check.sh`가 없는 Tauri+Node 저장소는 조건이 맞으면 `node` 프로필이 되고, 그 Rust 코드는 검사하지 않습니다. 앱 안의 파일만 계획에 지정합니다. 기본 기능으로 테스트하며 `scripts/check.sh app`을 통과해야 합니다. 웹과 서버의 검사는 별도로 실행합니다.

## Node 프로필

`agentctl dev`는 다음 조건이 모두 맞으면 `node` 프로필을 고릅니다: Git에 추적된 `package.json`의 `engines.node`가 정확히 문자열 `">=22"`이고(`>=22.0.0`이나 `^22`는 인정하지 않음), `scripts`의 `check`와 `test`가 비어 있지 않은 명령이고, 루트 `Cargo.toml`이 없고, Tauri 앱이 아닙니다. 패키지 이름은 보지 않습니다. 시작하려면 기준 커밋에 `tsconfig.json`도 있어야 합니다. 계획은 검사 명령을 정할 수 없습니다.

- 테스트 파일은 `[<dir>/]<name>.test.mjs`입니다. 코드 경로(`paths`)가 테스트 파일이 있는 디렉터리를 덮어도 됩니다. 단계마다 범위 검사가 RED 밖의 테스트 파일 변경을 거절합니다. `paths`에 테스트 파일 자체를 적으면 계획을 거절합니다.
- 이름 붙은 테스트: `node --test --test-reporter=tap --test-name-pattern=^<name>$ <file>`. RED는 각 테스트가 `ERR_ASSERTION`으로 실패해야 통과합니다. 모듈을 불러오지 못한 실패는 거절합니다.
- GREEN: 이름 붙은 테스트, `npm run check`. Task가 끝나면 `npm test`와 끝난 Subtask의 테스트 파일 전체(`node --test`)를 실행합니다. `package.json`이 새 테스트를 모르더라도 실행됩니다.
- 통합: `npm run check`, `npm test`, 그리고 모든 수용 테스트.
- 바꿀 수 없는 경로: `package.json`, `package-lock.json`, `tsconfig.json`, `node_modules`, `.npmrc`와 공통 보호 경로.
- `dev derive`는 Node 프로필의 테스트 파일을 만들지 않습니다. 계획은 제안(`preview`/`import`/`confirm`)이나 `dev plan`으로 넣습니다.
- `npm run check`가 `test/`를 타입 검사하는 패키지(예: `tsc --checkJs`)에서는 테스트 파일을 그 밖의 디렉터리(예: `examples/<dir>/`)에 둡니다. `test/` 아래의 새 테스트 파일은 첫 줄에 `// @ts-nocheck`가 없으면 GREEN에서 매번 실패합니다. RED는 Node에서 `check`를 실행하지 않으므로 이를 잡지 않고, GREEN에서는 테스트 파일을 고칠 수 없습니다. 회복은 소유자의 `retry`(RED로 돌아감)입니다.
- `start --ticket`으로 시작한 Epic에는 `dispatch`를 쓸 수 없습니다(`claim` 뒤에는 `claimed_by_another`, 제안의 `confirm`은 `epic_active`). 쓸 수 있는 순서는 둘입니다.
  - 직접 구현: `start --ticket <ID> --scope examples/<dir>/` → `claim <identity>` → worktree 밖에 계획 JSON을 쓰고 `plan <identity> <file>` → 같은 신원이 `check`(RED → GREEN → 통합) → 소유자 `approve <rev>` → `pr open <rev>` → 머지 → `ticket move <ID> --to completed` → `finish <rev>`.
  - Orca 작업자: `start` 없이 계획 JSON을 쓰고 `preview <file>` → `import <file>` → 소유자 터미널에서 `confirm <ID>` → Orca 터미널에서 `dispatch <ID> <agent> <model> <effort>` → 작업자가 `check` → `approve` → `pr open` → 머지 → `finish`. 이 경우 결과의 `ticket`은 `null`입니다.
