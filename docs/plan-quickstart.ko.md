# 대화형 LLM으로 계획 만들기

LLM이 Epic의 뜻을 보고 분해합니다. `agentctl`은 계획을 검증하고, 저장하고, 사용자가 확인한 계획만 실행 단계로 넘깁니다. 어떤 모델을 써도 같습니다.

```text
 대화형 LLM                        agentctl                              사용자           agentctl
 Epic 분해 ─→ 계획 JSON ─┬─ 파일 import ──┐
                          └─ 로컬 MCP ─────┴→ 같은 검증 → 제안 저장 ─→ 터미널에서 confirm ─→ 기존 dispatch
                                                  (아무것도 실행하지 않음)
```

## 어떤 방법을 쓰나

| 쓰는 도구 | 방법 | 확인한 범위 |
| --- | --- | --- |
| Gemini 앱 등 웹과 앱의 채팅 | 사용자가 JSON을 복사해 파일로 저장하고 `import` | 파일 형식과 CLI만 확인. Gemini 앱 화면은 시험하지 않음 |
| 로컬 stdio MCP를 지원하는 도구 | 사용자가 설정에 서버를 추가 | MCP 프로토콜을 쓰는 별도 프로세스로 확인. 특정 제품은 시험하지 않음 |

Gemini 앱에는 연결 앱(Connected Apps)을 만들지 않습니다. Google의 [정책](https://developers.google.com/connected-apps/connected-apps-policy)이 자율적으로 행동하는 AI 에이전트와의 연동을 금지하기 때문입니다(2026-12-20 확인). 계획은 사용자가 직접 복사합니다. 원격 서버, 중계, 자동 전송은 없습니다.

## 파일로 가져오기

1. 작업 브랜치의 깨끗한 worktree를 준비합니다. 기준 커밋에 프로필의 파일이 있어야 합니다. Rust는 `Cargo.toml`과 실행 파일 `scripts/ci.sh`, Tauri 앱은 `src-tauri/Cargo.toml`과 실행 파일 `scripts/check.sh`, Node는 `package.json`과 `tsconfig.json`입니다([조건](dev-mvp.ko.md)).
2. [프롬프트](plan-prompt.ko.md)에 Epic을 넣어 LLM에 보냅니다.
3. 답의 JSON만 복사해 worktree **밖**에 저장합니다. 예: `../plan.json`. 코드 블록 표시는 빼고 저장합니다.
4. 검증하고 저장합니다.

```sh
cargo build --locked
agentctl dev preview ../plan.json   # 검증만 합니다. 저장하지 않습니다.
agentctl dev import ../plan.json    # 제안으로 저장하고 ID를 보여 줍니다.
```

바로 해 보려면 `examples/plan-v1.ko.json`을 씁니다. 이 예시는 형식을 보여 주는 합성 계획입니다.

## 로컬 MCP로 제출하기

MCP는 사용자가 직접 설정할 때만 켜집니다. `agentctl`은 설정 파일을 만들거나 바꾸지 않습니다. 많은 도구가 다음 형식을 씁니다.

```json
{
  "mcpServers": {
    "agentctl-plans": {
      "command": "/absolute/path/to/agentctl",
      "args": ["mcp", "--stdio", "--worktree", "/absolute/path/to/worktree"]
    }
  }
}
```

설정 파일은 worktree 밖에 둡니다. worktree 안에 새 파일이 있으면 `confirm`이 `dirty_worktree`로 거부합니다.

| 도구 | 하는 일 |
| --- | --- |
| `submit_plan_proposal` | 계획을 검증하고 제안으로 저장. 인수는 계획 JSON 자체 |
| `get_plan_proposal` | ID로 제안 하나를 읽음 |
| `get_development_status` | 제안 목록과 진행 상태를 읽음 |

확인, 배정, 검사, 승인, 명령 실행, 파일 읽기 도구는 없습니다. worktree는 설정에서만 정하며 요청으로 바꿀 수 없습니다.

## 다른 세션에서 이어받기

제안은 worktree마다 한곳에 저장됩니다. CLI와 MCP가 같은 저장소를 읽습니다.

```sh
agentctl dev proposals        # 제안 목록과 진행 상태. get_development_status와 같은 결과
agentctl dev proposal <ID>    # 제안 전체. get_plan_proposal과 같은 결과
```

| `status` | 뜻 |
| --- | --- |
| `proposed` | 검증을 통과했고 확인을 기다림 |
| `stale` | 제출한 뒤 HEAD가 바뀜. 계획을 다시 보고 다시 제출함. ID는 같음 |
| `confirmed` | 사용자가 확인했고 이 worktree의 계획이 됨 |

## 확인하고 배정하기

사용자가 자기 터미널에서 실행합니다.

```sh
agentctl dev confirm <ID>
agentctl dev dispatch <ID> claude claude-opus-5-5 high   # 실제 worker를 시작합니다.
```

- `confirm`은 계획 전체를 보여 줍니다. ID의 앞 12자를 입력해야 확정됩니다.
- ID는 계획 내용의 digest입니다. 한 글자라도 바뀌면 ID가 바뀝니다. `dispatch`도 같은 ID만 받습니다.
- 확인한 계획은 바꿀 수 없습니다. 다른 계획은 새 worktree에서 시작합니다.
- 배정하지 않고 직접 하려면 `agentctl dev claim <agent>:<session>`을 실행합니다.
- 그다음의 검사, 승인, 머지는 [작업 안내](dev-mvp.ko.md)와 같습니다. 머지는 오너만 합니다.

## 거부될 때

오류는 `{"code", "message"}` 형식입니다. 한 번에 첫 번째 문제 하나를 알려 줍니다. CLI와 MCP가 같은 코드를 씁니다.

| `code` | 원인 | 할 일 |
| --- | --- | --- |
| `unsupported_format` | `format`이 `agentctl.plan/v1`이 아님 | 값을 고침 |
| `invalid_plan` | JSON 오류, 없는 필드, 빠진 필드, 겹친 ID, 다루지 않은 인수 조건, 순환 의존성, 허용되지 않은 경로, 여러 줄이거나 보이지 않는 문자가 있는 글 | `message`를 LLM에 보내 고침 |
| `duplicate_proposal` | 같은 계획이 이미 있음 | `message`의 ID를 사용 |
| `stale_proposal` | 제출한 뒤 HEAD가 바뀜 | 다시 보고 다시 제출 |
| `unknown_proposal` | ID가 없거나 일부만 씀 | `dev proposals`에서 전체 ID를 확인 |
| `owner_terminal_needed` | 터미널 없이 `confirm`을 실행함 | 사용자가 터미널에서 실행 |
| `epic_active` | 이 worktree에 다른 Epic이 있음 | 새 worktree를 사용 |
| `busy` | 다른 `agentctl`이 상태를 바꾸는 중 | 잠시 뒤 다시 실행 |
| `too_many_proposals` | 제안이 32개임 | 저장 파일에서 오래된 제안을 지움 |

바꿀 수 없는 경로는 `out_of_scope`, `scripts/`, `.cargo/`, toolchain과 lint 설정입니다. `paths`는 `scope` 안이어야 합니다.

## 알아둘 점

- **계획의 글은 데이터입니다.** 계획에는 명령, 승인, 모델, 담당자 필드가 없습니다. 그러나 글은 구현자에게 전달됩니다. 확인하기 전에 이상한 지시가 없는지 읽습니다.
- **형식만 검증합니다.** 분해가 좋은지, 테스트가 인수 조건에 맞는지, 빠진 위험이 있는지는 사용자가 봅니다.
- **터미널 확인은 사람임을 증명하지 않습니다.** 같은 OS 사용자의 프로세스는 가짜 터미널을 만들 수 있습니다.
- **MCP 도구는 로컬 클라이언트에 계획, 브랜치 이름, revision, 진행 상태를 보여 줍니다.** 그 클라이언트가 원격 모델을 쓰면 내용이 그 서비스로 갈 수 있습니다.
- **worktree마다 Epic은 하나입니다.** `dev start`로 시작한 Epic에는 제안을 붙일 수 없습니다.
