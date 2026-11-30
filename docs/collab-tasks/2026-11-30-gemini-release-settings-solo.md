# Gemini 작업 지시서 (지시: Claude, 2026-11-30)

작업자: Gemini. **파일 도구만** 쓴다(셸·cargo·git 실행 금지 — 빌드/테스트는 Claude가 검토 때 돌린다).
커밋·push·브랜치 변경 금지. 끝나면 "바꾼 파일 경로 + 한 줄 이유" 목록으로 보고한다.
Rust는 기존 코드 스타일(rustfmt 기본, 4칸 들여쓰기)을 따르고, 새 UI 문구는 `language.text("영문 키")`로 쓰고
**`src/localization/locales/*.toml` 10개 모두**에 키를 추가한다(`ko.toml`은 한국어, 나머지는 영어 그대로 가능).
toml 키는 파일 안에서 **알파벳 순 정렬**을 유지해야 한다(`generated_translation_catalogues_are_sorted_and_complete` 테스트).

---

## 1. 빌드된 exe를 이 저장소(kimminho93)의 GitHub Releases에서 받게 하기

현황: `.github/workflows/release.yml`은 이미 `v*` 태그 push 때 exe를 빌드해 Release에 올린다. 문제는 앱·문서가 아직 **원본(CodeZeno) 저장소**를 가리킨다는 것.
업데이터는 `env!("CARGO_PKG_REPOSITORY")`(`src/updater.rs:546`)로 릴리스를 찾으므로 `Cargo.toml`만 바꾸면 자동 업데이트도 이 저장소를 보게 된다.

- `Cargo.toml:9` `repository` → `https://github.com/kimminho93/Claude-Code-Usage-Monitor`
- `src/studio_app/studio_core.rs:984` `GITHUB_URL` → 같은 주소
- `src/ui/components/navigation.rs:76` url → 같은 주소
- `src/updater/release/tests.rs:89,92` 테스트 URL의 `CodeZeno` → `kimminho93` (테스트 의미 유지: 89는 http, 92는 버전 불일치라 계속 거부돼야 함)
- `README.md` 설치 부분(47~50행 근처): winget 명령은 원본 패키지이므로 "원본 버전" 설명으로 내리고, 맨 앞에 이 저장소의 직접 다운로드를 둔다.
  - 최신 exe 직접 링크: `https://github.com/kimminho93/Claude-Code-Usage-Monitor/releases/latest/download/claude-code-usage-monitor.exe`
  - 릴리스 목록: `https://github.com/kimminho93/Claude-Code-Usage-Monitor/releases`
  - 새 버전 올리는 법 한 줄: `Cargo.toml` 버전 올림 → `git tag vX.Y.Z` → `git push origin vX.Y.Z` → Actions가 exe 첨부
- **건드리지 말 것**: `WINGET_PACKAGE_ID`, `.github/workflows/*`, `packaging/`, `CHANGELOG.md`, `README.md` 맨 위 "원본은 CodeZeno" 고지(라이선스 표시라 유지).

완료 기준: `src`·`Cargo.toml`·`README.md`에서 CodeZeno 저장소 **URL**은 README 상단 고지와 winget 설명만 남는다.

## 2. 왼쪽 메뉴 정리 — 필요한 것만 남기기

지금 메뉴(`src/studio_app/studio_core.rs:1005~1036`): 설정 · 협업 · 테마 스튜디오 · 컨텍스트 메뉴 · 에셋 · 진단.
바꿀 모양: **협업 · 단일 사용 · 설정** 세 개만. 테마 스튜디오·컨텍스트 메뉴·에셋·진단은 설정 안에서 들어간다.

- `enum Page`(`src/studio_app.rs:267`)는 지우지 말고 `Solo` 하나 추가. `Studio/ContextMenus/Assets/Diagnostics` 페이지 코드는 그대로 둔다(진입 경로만 바뀜).
- 메뉴 순서: 협업(`Page::Collab`), 단일 사용(`Page::Solo`, 키 `"Single AI"`, ko `"단일 사용"`), 설정(`Page::Settings`). 진단 위 구분선도 제거.
- 하위 페이지(Studio/ContextMenus/Assets/Diagnostics)에 있을 때는 메뉴에서 **설정이 선택된 것처럼** 보이게 한다.
  `nav()`(`src/studio_app/studio_context_menu_editor.rs:3`)는 그대로 두고, 설정 항목만 `selected = matches!(page, Settings|Studio|ContextMenus|Assets|Diagnostics)`로 직접 그리면 된다.
- 하위 페이지 본문 맨 위에 `← 설정` 텍스트 버튼(키 `"Back to settings"`, ko `"← 설정"`)을 둬서 `Page::Settings`로 돌아가게 한다. `studio_core.rs:1095`의 `match self.page` 앞에서 공통으로 그리면 각 페이지를 안 고쳐도 된다.
- `src/studio_app/studio_settings.rs`: 기존 "Theme editor" 행(188~197)을 없애고, 맨 아래에 섹션 `"Customize & tools"`(ko `"꾸미기 · 도구"`) 추가. 행 4개, 각 행 오른쪽에 `열기` 버튼:
  - 테마 스튜디오 → `Page::Studio` / 컨텍스트 메뉴 → `Page::ContextMenus` / 에셋 → `Page::Assets` / 진단 → `Page::Diagnostics`
  - 설명 문구는 짧게(예: "위젯 테마 만들기·편집", "트레이 우클릭 메뉴 편집", "테마에 쓰는 이미지·글꼴", "문제 확인용 정보").
  - `open_theme_studio: bool` 대신 `open_page: Option<Page>` 하나로 처리.
- `--theme-studio`, `--collab` 실행 인자(`src/studio_app.rs:122~127`)는 그대로 동작해야 한다. 인자 없이 열 때 기본 페이지는 그대로 `Settings`.

## 3. 단일 사용 탭

협업 탭(자동 배정, 지시자/작업자 흐름)과 별개로, 한 AI에게만 바로 묻는 탭.

- `studio_core.rs` match에 `Page::Solo => self.solo_page(ui)` 추가. 새 함수는 `src/studio_app/studio_collab.rs`에서 `collab_page`를 재사용한다:
  `CollabView`에 `solo: bool`, `solo_target: String`(기본 `"claude"`) 필드를 추가하고, `solo_page`는 `self.collab.solo = true` 후 같은 그리기 함수를 부른다(`collab_page`는 `false`로).
- 입력창 아래 세그먼트(`studio_collab.rs:2479~2496`):
  - 단일 탭: `Claude` / `Gemini` 두 개. 고르면 `view.solo_target`만 바꾼다(**`/api/settings` mode를 바꾸지 않는다**). 역할 힌트(`short_role_hint`)는 숨긴다.
  - 협업 탭: 모드 세그먼트 대신 **작업자 지정 세그먼트** `자동` / `Claude 작업` / `Gemini 작업`(키 `"Auto"`, `"Claude works"`, `"Gemini works"`)을 둔다.
    `CollabView.worker_pick: &'static str`(기본 `"auto"`)에 저장만 하고 설정 API는 부르지 않는다.
    `자동`일 때만 `short_role_hint`를 보이고, 지정했을 때는 `"{worker} works, {director} directs"`를 지정값으로 채워 보인다.
    (엔진은 Claude가 이미 고쳤다: `/api/ask`가 `worker: "claude"|"gemini"`를 받으면 그쪽을 작업자로 고정, 쓸 수 없으면 자동 배정으로 돌아감.)
- 보내기(`studio_collab.rs:2512`): 단일 탭은 `{"prompt", "target": solo_target}`, 협업 탭은 `{"prompt", "target": "auto"}`를 **항상 명시**하고, `worker_pick`이 `auto`가 아니면 `"worker": worker_pick`도 넣는다(엔진은 target이 없으면 설정 mode를 따름 — `collab-engine/server.js:984`).
- 대화 기록: 단일 탭은 묶음(thread)의 첫 작업 `target`이 `claude`/`gemini`인 것만, 협업 탭은 `auto`인 것만 보이게 거른다(`Job.target`, `src/collab.rs:183`). 상태를 복제해 `jobs`를 거른 뒤 기존 그리기에 넘기는 식이면 충분.
- 엔진 꺼짐/켜기 화면, 작업 폴더, 모델 고르기 팝오버는 두 탭이 그대로 공유.

## 4. 협업 엔진 넘기기 복구 (`collab-engine/server.js`)

`parseHandoff`(641행)가 정의만 돼 있고 아무 데서도 안 불린다 → `@gemini: …` 넘기기가 안 된다(이번 지시도 그래서 파일로 전달함).
`pump()`의 `runAgent` 콜백(594행 `if (job.role)` 블록)에 `else` 를 붙여 **역할 없는 작업**일 때:
`r.ok && !job.stopped && job.depth < MAX_HANDOFF` 이고 `parseHandoff(job.reply)`가 있으면
대상(`클로드`→claude, `제미나이`→gemini, 대소문자 무시)이 현재 agent와 다를 때만
`newJob({ prompt: m[2], target: 대상, parent: job.id, thread: job.thread, depth: job.depth + 1, from: agent, front: true, workspace: job.workspace, reason: NAME[agent] + ' → ' + NAME[대상] + ' 넘김' })` 하고 `job.handoff = 대상`.
`newJob`이 `front`를 어떻게 다루는지 먼저 읽고 맞춰라. `collab-engine/test-engine.js`에 parseHandoff 대상 정규화 테스트를 하나 추가.

---

## 보고 형식
```
1. exe 배포: 바꾼 파일…
2. 메뉴 정리: …
3. 단일 사용: …
4. 넘기기: …
못 한 것/애매한 것: …
```
