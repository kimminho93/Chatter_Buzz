# CLAUDE.md

Chatter_Buzz: Windows 작업 표시줄 AI 사용량 위젯 + 여러 AI(Claude·Codex·Gemini) 협업 센터.
Rust(egui/eframe) 앱 `Chatter_Buzz.exe`와 Node.js 협업 엔진(`collab-engine/server.js`)으로 이뤄진다.
원본은 CodeZeno/Claude-Code-Usage-Monitor(MIT)이며 README 상단의 원본 고지는 지운다거나 바꾸지 않는다.

## 답변·작업 규칙
- 사용자에게는 한국어로 짧고 구체적으로 답한다. 바꾼 파일은 경로와 이유를 함께 적는다.
- `git commit`·`push`·브랜치 변경·태그는 사용자가 요청할 때만 한다.
- 로그인·비밀번호·토큰 입력은 하지 않는다.

## 구조
- `src/` — Rust 앱. 위젯(`window/`, `theme_engine/`, `theme_render/`), 대시보드(`studio_app/`), 사용량 수집(`poller/`), 업데이터(`updater/`), 협업 센터 클라이언트(`collab.rs`, `studio_app/studio_collab.rs`).
- `collab-engine/` — 협업 엔진(Node.js, 의존성 없음). exe에 `include_str!`로 묶여 `%APPDATA%\…\collab\engine\`에 설치된다. 앱은 엔진 빌드 값(`engineBuild`)이 다르면 쉬고 있을 때 엔진을 다시 시작한다.
- `src/themes/*.json` — 내장 테마. Classic Clear는 `custom-themes/make-classic-clear.js`, Slim은 `custom-themes/make-slim.js`로 생성한다(손으로 고치지 않는다).
- `src/localization/locales/*.toml` — UI 문구 14개 언어. 새 문구는 `language.text("영문 키")`로 쓰고 **14개 파일 모두**에 키를 추가한다(`ko.toml`은 한국어, 나머지는 영어 그대로 가능, 파일 끝에 덧붙이면 빌드가 정렬한다).
- `docs/collab-tasks/` — AI 간 작업 지시서. `docs/feature-map.md` — 기능별 코드 위치.

## 확인 명령 (CI와 같음)
```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node collab-engine/test-engine.js
node collab-engine/test-roles.js
./tests/Test-Repository.ps1
```
- 테마를 바꿨으면 스냅샷을 갱신한다: `$env:CCUM_UPDATE_SNAPSHOTS=1; cargo test --locked theme_render` 후 바뀐 PNG를 눈으로 확인한다. 관계없는 테마의 스냅샷이 바뀌면 되돌린다.
- 실행 중인 `target\release` exe는 덮어쓸 수 없다. 앱이 켜져 있으면 `cargo build --release --target-dir target/dist`처럼 다른 폴더에 빌드한다.

## 알려진 함정
- `poller::grok`의 PowerShell 스크립트 테스트, `widget_tooltip`의 네이티브 팝업 테스트는 바쁜 환경에서 가끔 늦거나 실패한다. 단독으로 다시 돌려 확인한 뒤 판단한다.
- 엔진 테스트는 위젯 설정을 1초 캐시한다. 설정 파일을 바꾼 직후의 요청 테스트는 1.1초 기다린다.
- 협업 센터에서 Gemini는 셸 명령을 쓸 수 없다(무인 실행이라 거부됨). 빌드·테스트가 필요한 확인은 Claude나 사용자가 한다.

## 변경 기록과 릴리스
- 사용자에게 보이는 변경은 `CHANGELOG.md`의 `## [Unreleased]`에 Added/Changed/Fixed로 적는다. 버전은 릴리스 때만 올린다.
- 릴리스: `./scripts/New-Release.ps1 -Level minor|patch` → `main` push → `./scripts/Publish-Release.ps1`(태그 push). 자세한 절차는 `docs/releasing.md`.
- `AGENTS.md`, `workflow.cmd`는 로컬 전용(`.gitignore`)이라 커밋하지 않는다.
