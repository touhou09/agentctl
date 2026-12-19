# agentctl M0 사용 안내

`agentctl`은 Orca, Obsidian Kanban, GitHub를 사용하는 개발 작업을 연결하기 위한 Rust CLI입니다. M0는 설계와 합성 데이터 기반 인터페이스를 검증합니다.

## 로컬에서 실행하기

Rust와 Cargo가 설치된 환경에서 저장소를 열고 빌드합니다.

```sh
cargo build --locked
target/debug/agentctl fixture status demo-project demo-workflow
target/debug/agentctl fixture preview-request demo-project DEMO-1 sample-request-1 development
```

- 상태 조회 결과에 `source: "fixture"`, `phase: "awaiting_owner"`가 표시됩니다.
- 요청 미리보기 결과에 `disposition: "preview_only"`, `persisted: false`, `execution_available: false`가 표시됩니다. 실제 티켓 생성이나 작업 실행은 발생하지 않습니다.

## MCP 인터페이스 검증하기

```sh
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
cargo test --all-targets --all-features --locked
```

합성 요청으로 초기 연결, 두 도구의 목록, 상태 조회와 미리보기를 확인합니다. 예제의 승인 시도와 임의 명령 인자도 거부됩니다. 입력이 끝나면 프로세스가 종료됩니다.

Gemini CLI 및 Antigravity의 로컬 stdio 설정 예시는 [영문 MCP 계약](gemini-mcp.md)에 있습니다. 실제 제품별 연결은 검증되지 않았습니다. Gemini Apps의 Agent 제공 조건과 개인 MCP 연결 자격은 별개입니다. Agent 내 개인 MCP 도구 지원 및 이 HTTPS 설계의 정책 적용 여부는 확인되지 않았습니다. 기존 개인 HTTPS MCP 연결에 대한 [설계와 재사용 검토](https-bridge-design.md)도 제공하며, 원격 연결이나 설정 변경은 M0에 포함되지 않습니다.

## 개발 작업의 최종 승인

향후 워크플로에서는 Orca의 실제 실행 상태, Obsidian Kanban의 티켓, GitHub의 PR과 CI를 각각 원본 근거로 사용합니다. PR의 base/head와 검증 근거에 연결된 필수 독립 리뷰가 모두 끝나면 오너 승인을 요청합니다. 최대 세 번의 전체 리뷰 라운드 후 남은 작업은 후속 티켓 제안과 오너 결정으로 넘깁니다. 오너가 PR을 머지하면 실제 머지 결과와 승인된 티켓 처리 상태를 확인합니다.

설계와 단계별 계획은 [M0 아키텍처](m0-architecture.md), 기존 구성과 점진적 전환 계획은 [재사용 검토](reuse-and-migration.md), 검증 명령은 [개발 절차](development-workflow.md)에서 확인할 수 있습니다.
