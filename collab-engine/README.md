# 협업 엔진 (Claude ↔ Gemini)

Claude Code CLI와 Antigravity CLI(`agy`)에게 일을 나눠 주는 작은 Node 서버입니다. 외부 패키지가 필요 없습니다.
원래 [alba-manager](https://github.com/kimminho93/alba-manager)의 `tools/collab/`에 있던 것을 특정 저장소에 묶이지 않게 옮겼습니다.
화면 설계는 [docs/collab-design.html](../docs/collab-design.html)에 있습니다.

## 실행

보통은 위젯 대시보드의 **협업** 페이지에서 **협업 센터 켜기**를 누르면 됩니다. 위젯 실행 파일에 이 엔진이 들어 있어서,
`%APPDATA%\ClaudeCodeUsageMonitor\collab\engine\`에 풀어 놓고 8787~8799 중 빈 포트로 창 없이 실행합니다(출력은 `collab\engine.log`).
작업 폴더, 작업 방식, 모델, 작업 보내기, 멈추기, 끄기도 같은 페이지에서 합니다. `claude-code-usage-monitor.exe --studio --collab`으로 그 페이지를 바로 열 수 있습니다.

직접 실행하려면:

```powershell
node collab-engine/server.js
```

`http://127.0.0.1:8787`에서 열립니다(이 PC에서만, `COLLAB_PORT`로 변경). 작업 폴더는 처음 한 번 대시보드, 웹 페이지, 또는 아래 설정 파일에서 정합니다.

필요한 것:

- Claude Code CLI 로그인 (`claude` 한 번 실행 후 `/login`). PATH에 없으면 데스크톱 앱에 든 것을 찾아 씁니다.
- Antigravity CLI 로그인 (`agy`)
- 사용량 위젯이 켜져 있으면 남은 사용량으로 자동 배정합니다. 꺼져 있으면 오늘 쓴 토큰으로 배정합니다.

## 위젯과 주고받는 파일

`%APPDATA%\ClaudeCodeUsageMonitor\collab\`

| 파일 | 내용 |
| --- | --- |
| `connection.json` | `{version, port, token, pid, startedAt}`. 켜질 때 쓰고, Ctrl+C나 `/api/shutdown`으로 끌 때 지웁니다. 강제 종료하면 남을 수 있으니 pid가 살아 있는지 함께 확인하세요. |
| `settings.json` | `{mode: "auto"\|"claude"\|"gemini", models: {claude, gemini}, workspace}`. 작업을 시작할 때마다 다시 읽습니다. |
| `jobs.jsonl` | 끝난 작업 한 줄에 하나. `thread`(묶음 id), `model`, `workspace`가 들어 있습니다. |
| `ledger.jsonl` | 실행할 때마다 토큰 기록 |

## API

읽기는 토큰이 필요 없습니다. 쓰기(POST)는 `X-Collab-Token` 헤더(connection.json의 token)가 필요하고, Origin이 없거나 `http://127.0.0.1:<port>`여야 합니다. Host 헤더는 `127.0.0.1:<port>` 또는 `localhost:<port>`여야 합니다.

| 요청 | 설명 |
| --- | --- |
| `GET /api/state` | 설정, 작업 폴더, 남은 사용량, 두 에이전트 상태, 다음 자동 배정, 실행 중 작업, 대기열, 최근 작업 60개, Gemini 실시간 활동 |
| `GET /api/settings` / `POST /api/settings` | 모드, 모델, 작업 폴더. 바꿀 항목만 보내면 됩니다. |
| `GET /api/models` | Claude 모델 목록과 `agy models`의 Gemini 모델 목록(10분 캐시) |
| `GET /api/thread/:id` | 한 작업 묶음(넘기기로 이어진 작업들)을 시간순으로 |
| `POST /api/ask` | `{prompt, target?, cont?}`. target을 빼면 설정의 모드를 따릅니다. |
| `POST /api/stop` | 실행 중인 작업 멈추기 |
| `POST /api/shutdown` | 엔진 끄기 |

## 자동 배정

남은 여유 = `min(100 − 5시간 사용률, 100 − 주간 사용률)`. 여유가 큰 쪽이 받습니다. 지난번과 다른 쪽을 고르려면 차이가 10%p 이상이어야 합니다. 위젯 캐시가 3분 넘게 갱신되지 않았으면 오늘 쓴 토큰이 적은 쪽이 받습니다. 로그인이나 한도 문제가 생기면 다른 쪽이 이어받습니다.

지시자/작업자 역할은 아직 없습니다(설계 4단계).

## 점검

```powershell
node collab-engine/test-engine.js
```

실제 Claude·Gemini를 부르지 않고 연결 파일, 설정 API, 권한 검사, 종료 처리를 확인합니다.
