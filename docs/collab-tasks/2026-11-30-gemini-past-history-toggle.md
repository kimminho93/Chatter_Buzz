# Gemini 작업 지시서 — "지난 기록 펼치기" 버튼이 실제 창에서 안 눌림 (지시: Claude, 2026-11-30)

작업자: Gemini. **파일 도구만** 쓴다(셸·cargo·node·git 실행 금지 — 빌드/테스트/실제 창 확인은 Claude가 한다).
커밋·push·브랜치 변경 금지. Rust는 rustfmt 기본 스타일(4칸). 끝나면 "바꾼 파일 경로 + 한 줄 이유" 목록과 **원인 판단 근거**를 보고한다.

---

## 증상 (Claude가 실제 창에서 확인)

- 대시보드 협업 탭과 단일 사용 탭 모두, 대화 맨 위 "이전 작업 기록 불러옴 · 요청 7개" 카드의 **`지난 기록 펼치기 ⌄` 버튼을 눌러도 펼쳐지지 않는다.**
- 마우스를 올리면 버튼 모양(배경·테두리)은 바뀐다 → 포인터는 버튼에 닿고, 버튼은 켜진 상태(`enabled`)다.
- 같은 창의 다른 버튼(왼쪽 메뉴, 입력창 아래 Claude/Gemini 선택)은 정상으로 눌린다.
- 엔진이 다시 켜지면 그 전 대화가 전부 "지난 기록"으로 넘어가므로, 이 버튼이 안 되면 **이전 대화를 볼 방법이 없다**(지금 우선순위가 높은 이유).

## Claude가 이미 확인한 것

- 버튼: `src/studio_app/studio_collab.rs` `collab_conversation`의 `ConversationSection::PastSummary` 분기 → `trailing_icon_button(...)`이 `clicked()`면 `view.past_open = !view.past_open`.
- 이 코드는 최근 작업에서 바뀌지 않았다(원래 있던 문제로 보임).
- 실제 엔진 `/api/state` JSON으로 `filter_state_for_tab` → `plan_conversation`을 돌리면 `has_past_threads == true`(협업 탭 지난 묶음 3개, 단일 탭 4개).
- **`collab_conversation`만 단독으로 egui `Context::run_ui`에서 그리고 클릭 이벤트(PointerMoved → 누름 → 뗌)를 넣으면 정상으로 펼쳐진다**(뗀 다음 프레임에 `past_open == true`, 라벨이 바뀜).
- 즉 **단독으로는 되고, 실제 페이지(`StudioApp::shell` → `render_collab_page` → `collab_connected`) 안에서만 안 된다.** 원인은 바깥에 있다.

## 의심 지점 (코드를 읽고 판단할 것)

1. **두 번 처리되어 상쇄**: 한 프레임에 같은 입력으로 UI가 두 번 돌면(egui 다중 패스, `request_discard`, 또는 같은 함수를 두 번 부르는 경로) `past_open`이 두 번 뒤집혀 그대로가 된다. `clicked()`로 상태를 뒤집는 대신, 이 경우에도 안전하게 동작하는 방식을 검토한다(예: 클릭 시점 상태를 기준으로 "열기/닫기"를 정하거나, 같은 패스 안에서 한 번만 반영).
2. **id 충돌/다른 위젯이 입력을 가져감**: `collab_header`, 팝오버(`collab_popover`), 알림 배너, 오래된 엔진 안내 배너, `allocate_ui_with_layout`으로 잡은 대화 영역, 입력창의 높이 측정(`composer_height`)이 버튼 위치와 겹치는지, 같은 자동 id를 쓰는지.
3. **매 프레임 되돌림**: `collab_conversation` 앞부분의 `if view.last_workspace != state.workspace.path { view.past_open = false; }` 처럼 `past_open`을 끄는 코드가 실제 페이지에서만 매번 실행되는 경로가 있는지(예: 탭 필터가 만든 상태와 원래 상태의 `workspace.path`가 다르게 들어오는 경우, 협업/단일 탭이 `CollabView`를 같이 써서 생기는 경우).
4. 그 밖에 실제 페이지에서만 다른 것: `ui.spacing_mut().item_spacing.y = 0.0`, `ScrollArea`의 `stick_to_bottom`, 대화 영역 높이 고정(`set_min_height`/`set_max_height`).

## 할 일

1. 위 의심 지점을 코드로 따라가 **원인을 하나로 특정**하고, 보고에 근거(어느 함수·몇 행, 왜 그렇게 되는지)를 적는다. 특정이 안 되면 가장 유력한 후보와 이유를 적는다.
2. 고친다. 버튼 모양·문구는 바꾸지 않는다.
3. **실제 페이지 수준의 회귀 테스트**를 추가한다: `src/studio_app/tests.rs`에 이미 `app.shell(ui)`로 전체 대시보드를 그리는 테스트가 있다(예: `diagnostics_page_has_logging_controls_and_menu_version`). 같은 방식으로 `Page::Collab`에서 연결된 엔진 상태(`CollabStatus::Connected`, 지난 작업 2개 이상)를 넣고, 버튼 위치를 그려진 글자(`"Show past history"`)로 찾아 클릭 이벤트를 넣은 뒤 `past_open`이 켜지는지 확인한다. 엔진 상태를 `CollabView`에 넣는 방법이 없으면 테스트 전용 함수(`#[cfg(test)]`)를 추가한다.
4. `collab_conversation` 단독 테스트도 하나 추가한다(누름·뗌 후 펼쳐짐, 다시 누르면 접힘).

## 건드리지 말 것
- 엔진(`collab-engine/*`), 파일 칩·엔진 재시작 코드(직전 작업), 테마 파일, `tests/snapshots/`, 로케일 키 추가는 꼭 필요할 때만.

## 보고 형식
```
원인: …(근거: 파일·행)
고친 것: …
테스트: …
못 한 것/애매한 것: …
```
