# Gemini 작업 지시서 — 위젯 사용량 막대 앞 AI 로고 (지시: Claude, 2026-11-30)

작업자: Gemini. **파일 도구만** 쓴다(셸·cargo·node·git 실행 금지 — 생성·빌드·테스트는 Claude가 검토 때 돌린다).
커밋·push·브랜치 변경 금지. 끝나면 "바꾼 파일 경로 + 한 줄 이유" 목록으로 보고한다.
Rust는 rustfmt 기본 스타일(4칸)을 따른다. **`*.json` 테마 파일은 손으로 고치지 않는다**(생성기로 만든다).

---

## 증상과 원인 (Claude가 확인함)

- 증상: 작업 표시줄 위젯에서 Claude·Gemini 사용량 막대 앞에 **AI 로고가 안 보인다**. 행 이름도 `5…`, `7…`처럼 잘린다.
- 원인 1: 사용자가 쓰는 테마는 기본 `Classic v1`(`src/themes/classic-usage-widget.json`)인데, 이 테마에는 로고 요소(`provider_mark`)가 **원래 없다**.
- 원인 2: 로고를 넣는 코드는 `custom-themes/make-classic-clear.js`에 이미 있지만 **`MARKS=false`로 꺼져 있다**(6행). 그래서 Classic Clear에도 막대 앞 로고가 없다. 지금 Classic Clear의 로고는 협업 센터가 켜졌을 때 왼쪽 작업 칸(slot)에만 나온다.
- 원인 3: Classic Clear는 사용자가 `%APPDATA%\ClaudeCodeUsageMonitor\themes\`에 직접 복사해야만 쓸 수 있는데, 지금은 그 폴더에 없다.
- 확인 방법: `claude-code-usage-monitor.exe --render-theme <테마> --out x.png --surface 0 --appearance dark --scale 2`로 그려 보면 두 테마 모두 막대 앞에 로고가 없다.

## 할 일

### 1. Classic Clear 생성기에서 로고 켜기 — `custom-themes/make-classic-clear.js`

- 6행: `MARKS=true`, `M=18`(로고 14px + 간격 4px)로 바꾼다. `M`은 각 공급자 묶음(`containers`)의 폭과 자식 x를 그만큼 밀어 주는 값이다(이미 `if(M){…}` 블록이 처리함). 바깥 폭 `sw` 계산에도 `M`이 이미 들어가 있으니 따로 고치지 않는다.
- `if(MARKS)` 블록(29행 근처)의 로고 위치를 다듬는다:
  - `x:'0'`, 크기 `14×14`는 유지.
  - `y`는 두 행(5h·7d)의 **세로 가운데**에 오도록 정한다. 원본 `src/themes/classic-usage-widget.json`에서 `session-label`/`weekly-label`의 `y`와 `height`를 읽어 계산하고, 고정 숫자를 쓸 때는 그 근거를 주석 한 줄로 남긴다.
  - 색은 지금처럼 공급자 막대 색(`colors[key]`)을 쓴다.
- `claude-usage`는 다른 공급자와 x 계산이 다르다(`cu.x` 처리, 19~20행). 로고가 들어간 뒤에도 Claude 묶음이 오른쪽 끝을 넘지 않는지 식을 확인한다. `must()`로 원본 문자열을 찾는 부분이 깨지지 않게 한다.
- 협업 작업 칸(`SLOT`)은 그대로 둔다. 로고와 작업 칸이 겹치지 않아야 한다(작업 칸은 `SHIFT`만큼 전체를 오른쪽으로 민다).
- 출력 위치는 그대로 인자(`out`)로 받는다. Claude가 검토 때
  `node custom-themes/make-classic-clear.js src/themes/classic-usage-widget.json src/themes/classic-clear.json`로 생성한다.

### 2. Classic Clear를 기본 내장 테마로 넣기

사용자가 파일을 복사하지 않아도 설정의 테마 목록에 Classic Clear가 나오게 한다.

- `build.rs` `build_themes()`의 파일 목록(44~48행)에 `"classic-clear.json"` 추가.
- `src/theme_engine.rs`:
  - `pub const CLASSIC_CLEAR_THEME_ID: &str = "classic-clear";` 추가(22~26행 상수들 옆).
  - `BUILTIN_THEME_SOURCES`에 `(CLASSIC_CLEAR_THEME_ID, include_str!(concat!(env!("OUT_DIR"), "/classic-clear.json")))` 추가(Classic v1 바로 다음).
- 기본 테마(`CLASSIC_THEME_ID`)와 사용자의 현재 활성 테마는 **바꾸지 않는다**.
- `src/themes/classic-clear.json`은 Claude가 생성기로 만든다. 그 파일이 없으면 빌드가 안 되므로, 보고 때 "생성 필요"라고 적는다.
- `README.md` 9행의 Classic Clear 안내를 "설정 → 테마에서 고를 수 있는 내장 테마"로 바꾼다(한/영 둘 다). `custom-themes/` 링크는 생성기 위치로 남긴다.
- 테마 개수나 id 목록을 세는 테스트가 있으면(`src/theme_engine/tests.rs`, `src/theme_render/tests.rs`에서 `BUILTIN_THEME_SOURCES`, `bundled_theme_ids` 검색) 새 테마에 맞춰 고친다. 스냅샷 PNG(`tests/snapshots/themes/`)는 Claude가 만든다.

## 건드리지 말 것

- `src/themes/classic-usage-widget.json` 등 기존 테마 JSON, `tests/snapshots/`, `.github/workflows/*`, `CHANGELOG.md`, `Cargo.toml` 버전.

## 보고 형식
```
1. 생성기: …
2. 내장 테마: …
못 한 것/애매한 것: …
```
