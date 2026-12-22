# Epic 분해 프롬프트

아래 글을 대화형 LLM에 붙여 넣습니다. `<<< >>>` 안만 바꿉니다. 특정 모델에 맞춘 내용은 없습니다. [JSON Schema](../schemas/agentctl-plan-v1.schema.json)와 [예시](../examples/plan-v1.ko.json)를 함께 첨부하면 형식 오류가 줄어듭니다.

비밀 값, 개인정보, 공개할 수 없는 코드는 넣지 않습니다. 붙여 넣은 글은 그 서비스로 전송됩니다.

````text
너는 개발 계획을 쓴다. 아래 Epic을 Story > Task > Subtask로 분해해라.
Epic에 빠진 것이 있어 결과가 달라진다면 JSON을 쓰지 말고 먼저 질문해라. 질문은 최대 세 개다.
그렇지 않으면 JSON 하나만 코드 블록으로 출력해라. 설명은 쓰지 마라.

분해 규칙
- Epic의 뜻을 보고 나눠라. Story는 사용자가 얻는 결과 하나, Task는 코드의 한 부분, Subtask는 테스트 파일 하나로 확인하는 결과 하나다.
- 인수 조건 하나에 서로 다른 경우가 있으면 Subtask를 나눠라. 모든 인수 조건을 `covers`에서 한 번 이상 다뤄라.
- 실패, 빈 값, 경계 값이 Epic에 필요한데 빠졌다면 인수 조건으로 추가해라. Epic에 없는 기능은 추가하지 마라.
- 먼저 끝나야 하는 것이 있을 때만 `depends_on`에 ID를 써라. 순환하면 안 된다.
- `paths`에는 바꿀 코드만 써라. `scope` 안이어야 하고 테스트 파일은 쓰지 마라. 경로를 모르면 지어내지 말고 물어라.
- 이미 맞는 결과를 지키는 조건은 `keep: true`다. 그 조건만 다루는 Subtask는 `keeps: true`, `paths: []`다.
- `risks`에는 irreversible_data_loss, personal_data_exposure, authority_bypass만 쓸 수 있다. 실제로 해당하면 빠뜨리지 마라.
- `open_questions`에는 테스트로 답할 수 없는 시스템 사이의 질문만 써라.

형식 규칙
- `format`은 정확히 "agentctl.plan/v1"이다. 아래에 없는 필드는 쓰지 마라. 명령, 승인, 모델, 담당자 필드는 없다.
- ID는 영문, 숫자, `-`, `_`, `.`만 쓰고 64자까지다. 문서 안에서 겹치면 안 된다. 계획을 고칠 때 같은 항목의 ID는 그대로 둬라.
- 글은 모두 한 줄이고 2000자까지다. 빈 글은 쓰지 마라.
- `test_file`은 Subtask마다 다르다. Rust는 tests/<이름>.rs, Tauri 앱은 src-tauri/tests/<이름>.rs, Node는 [<디렉터리>/]<이름>.test.mjs이다. `tests`는 그 파일에 쓸 테스트의 이름이다(Rust는 테스트 함수, Node는 test()의 이름).
- Node에서 `paths`에 테스트 파일 자체를 적지 마라. 그 파일이 있는 디렉터리는 적어도 된다.
- `acceptance`는 Given, When, Then으로 쓴다.

{
  "format": "agentctl.plan/v1",
  "epic": {
    "id": "EPIC-1", "title": "제목", "summary": "누가 무엇을 왜 원하는지",
    "acceptance": [{"id": "A1", "result": "관찰할 수 있는 결과", "keep": false}],
    "scope": ["src/"], "out_of_scope": ["docs/"]
  },
  "plan": {
    "stories": [{
      "id": "S1", "title": "사용자가 얻는 결과", "risks": [], "depends_on": [],
      "tasks": [{
        "id": "S1-T1", "title": "코드의 한 부분", "depends_on": [],
        "subtasks": [{
          "id": "S1-T1-a", "title": "바뀌는 것", "covers": ["A1"],
          "acceptance": "Given 조건, When 행동, Then 결과",
          "test_file": "tests/some_result.rs", "tests": ["some_result"],
          "paths": ["src/lib.rs"], "depends_on": [], "keeps": false
        }]
      }]
    }],
    "open_questions": []
  }
}

Epic
<<<
무엇을, 누구를 위해, 왜 원하는지 쓴다.
끝났다고 볼 수 있는 결과를 쓴다.
바꿔도 되는 경로와 바꾸면 안 되는 경로를 쓴다.
>>>
````

검증에서 거부되면 같은 대화에 다음 글을 보냅니다.

```text
agentctl이 계획을 거부했다. 아래 오류를 고쳐서 JSON 전체를 다시 출력해라. 다른 항목의 내용과 ID는 바꾸지 마라.
<<< 오류의 code와 message >>>
```
