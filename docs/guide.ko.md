# agentctl M0 사용 안내

`agentctl`은 Orca, Obsidian Kanban, GitHub를 함께 쓰는 개발 작업을 조율하는 Rust CLI입니다. M0는 설계와 작은 인터페이스를 검증하는 단계입니다. 모든 데이터는 합성 데이터이며, 실제 작업은 실행하지 않습니다.

## 할 수 있는 일과 할 수 없는 일

| 지금 할 수 있는 일 | 아직 할 수 없는 일 |
| --- | --- |
| 합성 워크플로 상태 조회 | 에이전트 실행, 중지, 재시도 |
| 요청 미리보기(저장하지 않음) | 티켓 생성과 수정 |
| 로컬 stdio MCP로 위 두 가지 호출 | 승인, 머지, 배포, 원격 접속 |

## 실행하기

Rust와 Cargo가 필요합니다.

```sh
cargo build --locked
target/debug/agentctl fixture status demo-project demo-workflow
target/debug/agentctl fixture preview-request demo-project DEMO-1 sample-request-1 development
```

- 상태 조회 결과에는 `source: "fixture"`와 `phase: "awaiting_owner"`가 나옵니다.
- 미리보기 결과에는 `persisted: false`와 `execution_available: false`가 나옵니다. 티켓도 실행도 생기지 않습니다.

## MCP 인터페이스 확인하기

```sh
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
cargo test --all-targets --all-features --locked
```

예제는 응답 여섯 개를 출력합니다. 마지막 두 응답은 일부러 거부되는 요청입니다. 하나는 없는 승인 도구를 호출하고, 다른 하나는 허용하지 않는 명령 인자를 보냅니다. 입력이 끝나면 프로세스도 끝납니다.

## Gemini 제품별 상태

| 제품 | 상태 |
| --- | --- |
| Antigravity | 로컬 stdio MCP를 공식 지원합니다. 실제 연결은 시험하지 않았습니다. |
| Gemini CLI | Google이 Antigravity로 대체하고 있습니다. 접근 권한이 남은 계정만 쓸 수 있습니다. 실제 연결은 시험하지 않았습니다. |
| Gemini 앱과 Agent | 로컬 stdio 서버에 연결할 수 없습니다. 개인 커스텀 앱과 Agent는 이용 조건이 서로 다릅니다. Agent에서 개인 MCP 도구를 쓸 수 있는지는 확인되지 않았습니다. |

설정 예시는 [영문 MCP 계약](gemini-mcp.md)에 있습니다. 기존 개인 HTTPS MCP 연결은 [설계 검토](https-bridge-design.md)만 했습니다. 이용 자격과 적용 정책이 확인될 때까지 원격 연결은 사용하지 않습니다.

## 앞으로의 작업 흐름

아래 흐름은 M1 이후의 계획입니다.

```text
요청 승인 → 구현 → 검증 → 독립 리뷰 → 오너 승인 → 오너 머지 → 티켓 확인
             ↑                  │
             └──── 수정 필요 ────┘   (전체 리뷰는 최대 3회)
```

- **오너가 결정합니다.** 오너가 요청을 승인하고, 결과를 승인하고, PR을 직접 머지합니다.
- **승인은 정확한 대상에만 유효합니다.** PR의 base나 head, 완료 조건, 정책이 바뀌면 이전 승인은 무효가 됩니다. 필수 CI를 다시 실행해도 무효가 되며, 오너가 새로 승인해야 합니다.
- **필수 리뷰어 전원이 통과해야 합니다.** 전체 리뷰를 세 번 해도 끝나지 않으면 후속 작업을 제안하고 오너에게 묻습니다.
- **모델은 프로젝트마다 고정합니다.** 고정한 모델이나 effort를 쓸 수 없으면 작업을 멈춥니다. 다른 모델이나 유료 API로 바꾸지 않습니다.
- **시도 횟수에 한도가 있습니다.** 한도를 다 쓰거나 승인된 범위를 벗어나면 새 작업을 실행하지 않고 오너에게 묻습니다.
- **확실하지 않으면 멈춥니다.** 실행 결과를 알 수 없으면 같은 작업을 다시 실행하지 않고 원본 시스템에서 먼저 확인합니다.
- **티켓은 Kanban이 기준입니다.** 안전한 자동 쓰기가 검증되기 전에는 오너가 카드를 옮기고 `agentctl`은 결과만 확인합니다.

자세한 내용은 [M0 아키텍처](m0-architecture.md), [재사용과 전환 계획](reuse-and-migration.md), [개발 절차](development-workflow.md)에 있습니다.
