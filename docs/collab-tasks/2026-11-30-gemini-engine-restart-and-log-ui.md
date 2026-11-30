# Gemini 작업 지시서 — 작업자 지정이 무시되는 문제 + 로그 화면 빈 공간 (지시: Claude, 2026-11-30)

작업자: Gemini. **파일 도구만** 쓴다(셸·cargo·node·git 실행 금지 — 빌드/테스트는 Claude가 검토 때 돌린다).
커밋·push·브랜치 변경 금지. Rust는 rustfmt 기본 스타일(4칸). 새 UI 문구는 `language.text("영문 키")`로 쓰고
`src/localization/locales/*.toml` **14개 모두**에 키를 추가한다(`ko.toml`은 한국어, 나머지는 영어 그대로). 파일 끝에 덧붙이면 된다(정렬은 빌드가 한다).
끝나면 "바꾼 파일 경로 + 한 줄 이유" 목록으로 보고한다.

---

## 문제 1. "Gemini 작업"을 골랐는데 Claude가 작업함

### Claude가 확인한 원인
- 협업 엔진은 대시보드를 닫아도 계속 돈다. `src/collab.rs` `start_engine()`(596행)은 **엔진을 새로 켤 때만** `install_engine()`으로 `server.js`를 `%APPDATA%\ClaudeCodeUsageMonitor\collab\engine\`에 복사한다.
- 그래서 새 exe를 실행해도, 이미 떠 있는 **예전 엔진(12:21 시작, 11:45 버전 server.js)**에 그대로 붙는다. 예전 엔진은 `/api/ask`의 `worker` 값을 모르기 때문에 자동 배정을 했고, 사용량 비교로 Claude가 작업자가 됐다.
- 실제 기록(`jobs.jsonl`의 `jmx2pbv37`): 사유가 `Claude 51% · Gemini 43% 남음 → Claude가 작업, Gemini가 지시`이고, job에 `worker` 필드 자체가 없다.

### 할 일
1. **엔진 빌드 식별값** — `collab-engine/server.js`
   - 시작할 때 자기 파일 내용으로 식별값을 만든다: `var ENGINE_BUILD = fnv1a(fs.readFileSync(__filename))` — FNV-1a 32비트, 바이트 단위, 결과는 8자리 소문자 16진수 문자열.
   - `state()`(1014행) 반환값에 `engineBuild: ENGINE_BUILD`를 추가한다. `fnv1a`는 `module.exports`에도 넣는다.
2. **같은 계산을 Rust에서** — `src/collab.rs`
   - `pub fn bundled_engine_build() -> String`: `ENGINE_SERVER.as_bytes()`(466행)에 같은 FNV-1a 32비트를 적용해 8자리 소문자 16진수로 돌려준다. 새 crate는 쓰지 않는다.
   - `EngineState`(51행)에 `#[serde(rename = "engineBuild")] pub engine_build: String` 추가(구조체가 `#[serde(default)]`이면 예전 엔진은 빈 문자열이 된다).
   - 단위 테스트: 알려진 입력(`""` → `811c9dc5`, `"a"` → `e40c292c`)으로 Rust 함수를 검증한다. `collab-engine/test-engine.js`에도 같은 두 값으로 `fnv1a`를 검증한다.
   - 실제 엔진을 띄우는 통합 테스트 `dashboard_controls_work_against_a_real_engine`(1103행)에 `state.engine_build == bundled_engine_build()` 확인을 추가한다.
3. **예전 엔진이면 다시 시작** — `src/studio_app/studio_collab.rs`
   - 연결된 상태에서 `state.engine_build != crate::collab::bundled_engine_build()`(빈 문자열 포함)이면 엔진이 예전 버전이다.
   - 실행 중인 작업(`state.running`)과 대기열(`state.queue`)이 모두 비어 있으면 **자동으로** 다시 시작한다: `/api/shutdown`을 보낸 뒤 `crate::collab::start_engine()`. 기존 `view.act(...)` 패턴과 오류 처리를 그대로 쓴다. 한 세션에 한 번만 시도하도록 `CollabView`에 플래그를 둔다(실패하면 반복하지 않게).
   - 작업 중이면 대화 영역 위에 기존 `show_notice_banner`/`Notice` 방식으로 한 줄 안내를 띄운다: `"The collaboration center is an older version. It restarts when the current work finishes."`(ko `"협업 센터가 이전 버전입니다. 지금 작업이 끝나면 다시 시작합니다."`). 작업이 끝나 비면 위 자동 재시작이 돈다.
4. **지정한 작업자를 기록·표시**
   - `server.js` `newJob`은 이미 `worker`를 저장한다(357행). 그대로 둔다.
   - `src/collab.rs` `Job`(237행)에 `pub worker: String` 추가.
   - `user_prompt_bubble`(studio_collab.rs 2273행)의 메타 문구: 루트 작업의 `worker`가 `claude`/`gemini`이면 `target_label` 대신 `"Claude works"`/`"Gemini works"`(이미 있는 키)를 보인다. 함수 인자로 `worker: &str`를 넘긴다.

## 문제 2. 로그 화면에서 Claude 답변 아래 빈 공간이 크게 생김

### Claude가 확인한 원인 (실제 화면으로 확인)
- Claude 작업 카드에는 바뀐 파일 칩이 18개씩 붙는다(Gemini는 5개 안팎).
- `collab_step_card`(2369행)의 칩 줄(2526~2533행)이 `horizontal_wrapped` 안에서 `Frame`으로 그려지는데, **Frame은 줄바꿈되지 않아** 칩이 오른쪽 밖으로 계속 이어진다.
- 오른쪽 끝에 밀린 칩은 폭이 0에 가까워져, 칩 안의 글자(`file_chip`, 2354행의 `ui.label`)가 **한 글자씩 세로로 줄바꿈**된다. 그 높이만큼 카드가 길어지고, 그 부분은 화면 밖이라 빈 공간으로 보인다.

### 할 일
1. `file_chip`: 글자가 줄바꿈되지 않게 한다(`egui::Label::new(...).extend()` 또는 `wrap_mode(egui::TextWrapMode::Extend)`). 너무 긴 경로는 앞부분을 `…`로 줄인다(최대 48자, 기존 `truncate_name`처럼 뒤쪽 파일 이름이 남게).
2. 칩 줄바꿈을 직접 처리한다: 칩 폭을 미리 재고(`ui.painter().layout_no_wrap` + 좌우 여백 16 + 테두리) 남은 폭보다 크면 `ui.end_row()`. 또는 칩을 `Frame` 대신 한 번에 그리는 위젯(`allocate_exact_size` + painter로 배경·글자)으로 바꿔 `horizontal_wrapped`가 정상적으로 줄바꿈하게 한다. 둘 중 단순한 쪽을 고른다.
3. 칩은 처음 **6개까지만** 보이고, 넘으면 `"+{count} more"`(ko `"+{count}개 더"`) 칩을 마지막에 둔다. 카드가 펼쳐진 상태(`expanded`에 `job.id`가 있음 — 답변의 "더 보기"와 같은 상태)일 때는 전부 보인다.
4. 단위 테스트: 칩 줄 높이가 파일 18개에서도 일정 높이(예: 3줄 이하) 안에 들어오는지, egui `Context::run`으로 그려서 확인한다(`studio_collab.rs` tests에 이미 egui로 그리는 테스트가 있으면 그 방식을 따른다).

## 문제 3. 멈춘 작업 카드에 실행 명령 전체가 찍힘

- 원인: `server.js` `parseResult`(540행)에서 출력이 없으면 `err.message`를 답변으로 쓰는데, Node의 이 메시지는 `Command failed: …agy.exe -p <프롬프트 전체>`라 지시문 전체가 화면에 나온다.
- 할 일: 출력이 없을 때는 `err.message` 대신 짧은 문구를 쓴다 — 멈춤/시간 초과(`err.killed`)면 `'(시간 초과 또는 멈춤으로 중단됨)'`만, 그 밖에는 `'실행 실패' + (err.code != null ? ' (종료 코드 ' + err.code + ')' : '')`. `parseResult`를 `module.exports`에 넣고 `test-engine.js`에 이 경우 테스트를 추가한다(답변에 `Command failed`가 없어야 함).

## 건드리지 말 것
- 역할 배정 규칙(`pickRoles`), 넘기기, 테마 파일, `tests/snapshots/`, `.github/workflows/*`, `CHANGELOG.md`, `Cargo.toml` 버전.

## 보고 형식
```
1. 작업자 지정(엔진 재시작): …
2. 로그 빈 공간: …
3. 오류 문구: …
못 한 것/애매한 것: …
```
