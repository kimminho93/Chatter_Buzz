#!/usr/bin/env node
/*
 * collab-engine/server.js — Claude ↔ Gemini 협업 센터 (이 PC에서만 열린다)
 *
 *   node collab-engine/server.js   →   http://127.0.0.1:8787
 *
 * 원래 kimminho93/alba-manager 의 tools/collab/server.js 에서 옮겨 와, 특정 저장소에 묶이지 않게 바꾼 것이다.
 *
 * - 입력창 하나로 Claude(Claude Code CLI)와 Gemini(안티그래비티 agy)에게 일을 준다.
 * - 자동 배정: 사용량 위젯이 받아 둔 남은 사용량(5시간·주간 중 적은 쪽)이 많은 쪽이 받는다.
 *   위젯 캐시가 오래됐으면 오늘 쓴 토큰이 적은 쪽이 받는다. 한쪽이 실패(로그인·한도)하면 다른 쪽으로 넘긴다.
 * - 넘기기: 답 마지막 줄의 `@gemini: 할 일` / `@claude: 할 일`을 상대에게 이어서 맡긴다(최대 2번).
 * - 한 번에 한 작업만 돈다(같은 파일을 동시에 고치지 않게). 나머지는 줄을 선다.
 *
 * 위젯과 주고받는 파일 (%APPDATA%\ClaudeCodeUsageMonitor\collab\):
 *   connection.json  {port, token, pid, startedAt, version}  켜질 때 쓰고 꺼질 때 지운다
 *   settings.json    {mode, models:{claude, gemini}, workspace}  작업을 시작할 때마다 다시 읽는다
 *   jobs.jsonl, ledger.jsonl  작업·토큰 기록
 *
 * 보안: 127.0.0.1에만 열고 Host 헤더를 확인한다(DNS 리바인딩 방지). 바꾸는 요청(POST)은
 *       켜질 때 만든 비밀값(X-Collab-Token)과 Origin이 맞아야 한다. git commit·push는 어느 쪽에도 허용하지 않는다.
 */
'use strict';
var http = require('http');
var fs = require('fs');
var path = require('path');
var os = require('os');
var cp = require('child_process');
var crypto = require('crypto');

var VERSION = 1;
var PORT = +(process.env.COLLAB_PORT || 8787);
var TOKEN = crypto.randomBytes(16).toString('hex');
var MAX_HANDOFF = 2;
var MAX_REVIEW_ROUNDS = 1;
var MIN_HEADROOM = 15;
var SESSION_TOKEN_LIMIT = 150000;
var JOB_TIMEOUT_MS = 30 * 60 * 1000;
var USAGE_FRESH_MS = 3 * 60 * 1000;     // 위젯은 1분마다 갱신한다. 3분 넘게 멈췄으면 믿지 않는다
var SWITCH_MARGIN = 10;                 // 자동 배정: 여유 차이가 10%p 미만이면 지난번 쪽을 그대로 쓴다

var APP_DIR = path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'ClaudeCodeUsageMonitor');
var DATA_DIR = process.env.COLLAB_DATA_DIR || path.join(APP_DIR, 'collab');
fs.mkdirSync(DATA_DIR, { recursive: true });
var FILES = {
  connection: path.join(DATA_DIR, 'connection.json'),
  settings: path.join(DATA_DIR, 'settings.json'),
  jobs: path.join(DATA_DIR, 'jobs.jsonl'),
  ledger: path.join(DATA_DIR, 'ledger.jsonl'),
  usage: process.env.COLLAB_USAGE_CACHE || path.join(APP_DIR, 'usage-cache.json'),
  appSettings: process.env.COLLAB_APP_SETTINGS || path.join(APP_DIR, 'settings.json')   // 위젯 설정(어떤 AI를 켰는지)
};
var BRAIN_DIR = path.join(os.homedir(), '.gemini', 'antigravity-cli', 'brain');

/* ---------------- 공통 도우미 ---------------- */
function list(dir, filter) {
  try {
    return fs.readdirSync(dir).filter(filter || function () { return true; }).map(function (n) {
      var st = fs.statSync(path.join(dir, n));
      return { name: n, size: st.size, mtime: st.mtimeMs, dir: st.isDirectory() };
    });
  } catch (e) { return []; }
}
function readText(file, max) {
  try { var s = fs.readFileSync(file, 'utf8'); return max && s.length > max ? s.slice(-max) : s; } catch (e) { return ''; }
}
function readJson(file) { try { return JSON.parse(fs.readFileSync(file, 'utf8').replace(/^﻿/, '')); } catch (e) { return null; } }
function readJsonl(file, max) {
  return readText(file, max || 2000000).split('\n').filter(Boolean).map(function (l) { try { return JSON.parse(l); } catch (e) { return null; } }).filter(Boolean);
}
function appendJsonl(file, obj) { fs.appendFileSync(file, JSON.stringify(obj) + '\n'); }
/* 위젯이 읽는 도중 반쯤 쓴 파일을 보지 않게, 임시 파일에 쓰고 바꿔 넣는다 */
function writeJsonAtomic(file, obj) {
  var tmp = file + '.' + process.pid + '.tmp';
  fs.writeFileSync(tmp, JSON.stringify(obj, null, 2));
  fs.renameSync(tmp, file);
}
function short(s, n) { s = String(s || '').replace(/\s+/g, ' ').trim(); return s.length > n ? s.slice(0, n) + '…' : s; }
function clip(s, max) { s = String(s || '').trim(); return max && s.length > max ? s.slice(0, max) + '\n…' : s; }
function dayKey(ms) { var d = new Date(ms); return d.getFullYear() + '-' + (d.getMonth() + 1) + '-' + d.getDate(); }
function isDir(p) { try { return fs.statSync(p).isDirectory(); } catch (e) { return false; } }
function fnv1a(input) {
  var buf = Buffer.isBuffer(input) ? input : Buffer.from(String(input), 'utf8');
  var h = 0x811c9dc5;
  for (var i = 0; i < buf.length; i++) {
    h ^= buf[i];
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, '0');
}
var ENGINE_BUILD = fnv1a(fs.readFileSync(__filename));

/* ---------------- 에이전트 목록 (위젯 설정과 연동) ---------------- */
/* settingKey: 위젯 settings.json의 표시 여부, usageKey: usage-cache.json의 data 키.
   canRun: 이 센터가 CLI로 실제 일을 시킬 수 있는지(현재는 Claude Code CLI와 안티그래비티 agy만). */
/* 순서는 위젯의 ProviderId::ALL과 같다(Claude, Codex, Antigravity, …) */
var AGENT_DEFS = [
  { id: 'claude', name: 'Claude', settingKey: 'show_claude_code', usageKey: 'claude_code', canRun: true },
  { id: 'codex', name: 'Codex', settingKey: 'show_codex', usageKey: 'codex', canRun: true },
  { id: 'gemini', name: 'Gemini', settingKey: 'show_antigravity_gemini', fallbackKey: 'show_antigravity', usageKey: 'antigravity_gemini', canRun: true },
  { id: 'opencode', name: 'OpenCode', settingKey: 'show_opencode', usageKey: 'opencode', canRun: false },
  { id: 'cursor', name: 'Cursor', settingKey: 'show_cursor', usageKey: 'cursor', canRun: false },
  { id: 'grok', name: 'Grok', settingKey: 'show_grok', usageKey: 'grok', canRun: false },
  { id: 'copilot', name: 'Copilot', settingKey: 'show_copilot', usageKey: 'copilot', canRun: false }
];
var RUNNABLE_IDS = AGENT_DEFS.filter(function (d) { return d.canRun; }).map(function (d) { return d.id; });
var DEF = {};
AGENT_DEFS.forEach(function (d) { DEF[d.id] = d; });
var UNSUPPORTED = '협업 CLI 미지원';
var DEFAULT_ENABLED = ['claude', 'gemini'];
function enabledFrom(app) {
  if (!app || typeof app !== 'object') return DEFAULT_ENABLED.slice();
  var ids = AGENT_DEFS.filter(function (d) {
    var v = app[d.settingKey];
    if (typeof v !== 'boolean' && d.fallbackKey) v = app[d.fallbackKey];
    if (typeof v !== 'boolean') v = d.id === 'claude';   // 위젯 기본값: Claude만 켜짐
    return v;
  }).map(function (d) { return d.id; });
  return ids.length ? ids : DEFAULT_ENABLED.slice();
}
var enabledCache = { at: 0, ids: null };
/* 위젯에서 켠 AI 목록. 1초마다 상태를 물어 오므로 파일은 최대 1초에 한 번만 읽는다 */
function enabledAgents() {
  if (enabledCache.ids && Date.now() - enabledCache.at < 1000) return enabledCache.ids;
  enabledCache = { at: Date.now(), ids: enabledFrom(readJson(FILES.appSettings)) };
  return enabledCache.ids;
}
function isEnabled(a) { return enabledAgents().indexOf(a) >= 0; }
function canRun(a) { return !!(DEF[a] && DEF[a].canRun); }
function unsupportedMessage(a) { return (DEF[a] ? DEF[a].name : a) + '은(는) 아직 협업/단일 실행을 지원하지 않아요'; }
/* 요청의 대상(단일 사용)·작업자(협업) 검사. 문제가 없으면 '' */
function agentRequestError(a, field) {
  if (!DEF[a]) return field + '는 ' + ['auto'].concat(AGENT_DEFS.map(function (d) { return d.id; })).join(', ') + ' 중 하나여야 해요';
  if (!canRun(a)) return unsupportedMessage(a);
  if (!isEnabled(a)) return DEF[a].name + '이(가) 위젯 설정에서 꺼져 있어요';
  return '';
}

/* ---------------- 설정 ---------------- */
var MODES = ['auto', 'claude', 'codex', 'gemini'];
var DEFAULTS = {
  mode: 'auto',
  models: {
    claude: process.env.CLAUDE_MODEL || '',
    codex: process.env.CODEX_MODEL || '',
    gemini: process.env.GEMINI_MODEL || 'gemini-4-neon-high'
  },
  workspace: process.env.COLLAB_WORKSPACE || ''
};
function normalizeSettings(s) {
  s = s || {};
  var m = s.models || {};
  return {
    mode: MODES.indexOf(s.mode) >= 0 ? s.mode : DEFAULTS.mode,
    models: {
      claude: typeof m.claude === 'string' ? m.claude.trim() : DEFAULTS.models.claude,
      codex: typeof m.codex === 'string' ? m.codex.trim() : DEFAULTS.models.codex,
      gemini: typeof m.gemini === 'string' && m.gemini.trim() ? m.gemini.trim() : DEFAULTS.models.gemini
    },
    workspace: typeof s.workspace === 'string' ? s.workspace.trim() : DEFAULTS.workspace
  };
}
function loadSettings() { return normalizeSettings(readJson(FILES.settings)); }
if (!fs.existsSync(FILES.settings)) writeJsonAtomic(FILES.settings, normalizeSettings(null));

/* 모델 이름은 명령줄 인자로 넘어가므로 안전한 글자만 받는다 */
function validModel(v) { return v === '' || /^[A-Za-z0-9][A-Za-z0-9._:-]{0,79}$/.test(v); }
function validateSettings(b) {
  var cur = loadSettings();
  if (!b || typeof b !== 'object') return { error: '설정 형식이 잘못됐어요' };
  var next = JSON.parse(JSON.stringify(cur));
  if (b.mode !== undefined) {
    if (DEF[b.mode] && !canRun(b.mode)) return { error: unsupportedMessage(b.mode) };
    if (MODES.indexOf(b.mode) < 0) return { error: 'mode는 auto, claude, codex, gemini 중 하나여야 해요' };
    next.mode = b.mode;
  }
  if (b.models !== undefined) {
    if (typeof b.models !== 'object' || !b.models) return { error: 'models 형식이 잘못됐어요' };
    RUNNABLE_IDS.forEach(function (a) { if (typeof b.models[a] === 'string') next.models[a] = b.models[a].trim(); });
    if (!validModel(next.models.claude) || !validModel(next.models.codex) || !validModel(next.models.gemini) || !next.models.gemini) return { error: '모델 이름이 잘못됐어요' };
  }
  if (b.workspace !== undefined) {
    if (typeof b.workspace !== 'string') return { error: 'workspace 형식이 잘못됐어요' };
    var w = b.workspace.trim();
    if (w && (!path.isAbsolute(w) || !isDir(w))) return { error: '작업 폴더를 찾을 수 없어요: ' + w };
    next.workspace = w ? path.resolve(w) : '';
  }
  return { settings: normalizeSettings(next) };
}
function workspaceOf(s) {
  var w = (s || loadSettings()).workspace;
  return w && isDir(w) ? path.resolve(w) : '';
}

/* ---------------- 실행 파일 찾기 ---------------- */
function onPath(name) {
  try {
    var out = cp.execFileSync(process.platform === 'win32' ? 'where' : 'which', [name], { encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] });
    return out.split(/\r?\n/).filter(Boolean)[0] || '';
  } catch (e) { return ''; }
}
function findClaude() {
  if (process.env.CLAUDE_BIN && fs.existsSync(process.env.CLAUDE_BIN)) return process.env.CLAUDE_BIN;
  var p = onPath('claude'); if (p) return p;
  // 데스크톱 앱에 들어 있는 Claude Code (버전 폴더가 바뀌므로 가장 최근 것)
  var base = path.join(process.env.LOCALAPPDATA || '', 'Claude-Data');
  var found = [];
  list(base).filter(function (d) { return d.dir && /^claude_/.test(d.name); }).forEach(function (d) {
    var cc = path.join(base, d.name, 'claude-code');
    list(cc).forEach(function (v) {
      list(path.join(cc, v.name)).forEach(function (h) {
        var exe = path.join(cc, v.name, h.name, 'claude.exe');
        try { found.push({ p: exe, t: fs.statSync(exe).mtimeMs }); } catch (e) {}
      });
    });
  });
  found.sort(function (a, b) { return b.t - a.t; });
  return found.length ? found[0].p : '';
}
function findCodex() {
  if (process.env.CODEX_BIN && fs.existsSync(process.env.CODEX_BIN)) return process.env.CODEX_BIN;
  var p = onPath('codex'); if (p) return p;
  var candidates = [];
  if (process.env.APPDATA) {
    candidates.push(path.join(process.env.APPDATA, 'npm', 'codex.cmd'));
    candidates.push(path.join(process.env.APPDATA, 'npm', 'codex.exe'));
  }
  candidates.push(path.join(os.homedir(), '.local', 'bin', process.platform === 'win32' ? 'codex.exe' : 'codex'));
  for (var i = 0; i < candidates.length; i++) {
    if (fs.existsSync(candidates[i])) return candidates[i];
  }
  return '';
}
function findAgy() {
  var p = onPath('agy'); if (p) return p;
  var candidates = [
    path.join(os.homedir(), '.gemini', 'bin', process.platform === 'win32' ? 'agy.exe' : 'agy')
  ];
  if (process.env.LOCALAPPDATA) {
    candidates.push(path.join(process.env.LOCALAPPDATA, 'agy', 'bin', 'agy.exe'));
  }
  for (var i = 0; i < candidates.length; i++) {
    if (fs.existsSync(candidates[i])) return candidates[i];
  }
  return '';
}
/* 실행기가 있는 에이전트만 실행 파일을 찾는다. 나머지는 '' (상태·사용량만 보여 준다) */
var FINDERS = { claude: findClaude, codex: findCodex, gemini: findAgy };
var BIN = {}, NAME = {}, agentState = {};
AGENT_DEFS.forEach(function (d) {
  BIN[d.id] = d.canRun && FINDERS[d.id] ? FINDERS[d.id]() : '';
  NAME[d.id] = d.name;
  agentState[d.id] = {
    problem: !d.canRun ? UNSUPPORTED : BIN[d.id] ? '' : '실행 파일 없음',
    problemAt: 0,
    lastSession: '',
    soloSession: '',
    collabSession: '',
    soloClearedAt: 0,
    collabClearedAt: 0,
    soloTokens: 0
  };
});
function refreshBins() {
  AGENT_DEFS.forEach(function (d) {
    if (d.canRun && FINDERS[d.id]) BIN[d.id] = FINDERS[d.id]();
  });
}

function sessionScopeOf(job) {
  if (job && (job.scope === 'solo' || job.scope === 'collab')) return job.scope;
  return job && job.target === 'auto' ? 'collab' : 'solo';
}
function sessionIdForJob(agent, job) {
  if (job && job.sessionId) return job.sessionId;
  if (!job || !job.cont) return '';
  var st = agentState[agent];
  if (!st) return '';
  var scope = sessionScopeOf(job);
  return scope === 'collab' ? (st.collabSession || '') : (st.soloSession || '');
}
function saveAgentSession(agent, job, sessionId, usage) {
  if (!sessionId || !agentState[agent]) return;
  var st = agentState[agent];
  var scope = sessionScopeOf(job);
  var clearedAt = scope === 'collab' ? (st.collabClearedAt || 0) : (st.soloClearedAt || 0);
  if (job && job.started && job.started < clearedAt) return;
  if (scope === 'collab') {
    st.collabSession = sessionId;
  } else {
    st.soloSession = sessionId;
    var u = usage || (job && job.usage) || null;
    st.soloTokens = u ? ((u.input || 0) + (u.cacheRead || 0)) : 0;
  }
  st.lastSession = sessionId;
}
/* opts.internal: 세션 폴백·긴 대화 리셋처럼 실행 중인 작업이 스스로 비울 때. 이때는 「새 대화」 경합 방지
   시각(…ClearedAt)을 건드리지 않아야 그 작업이 새로 받은 세션이 저장된다. */
function clearSessions(scope, agent, opts) {
  var now = Date.now();
  var mark = !(opts && opts.internal);
  var targets = agent && agent !== 'all' ? [agent] : Object.keys(agentState);
  targets.forEach(function (id) {
    var st = agentState[id];
    if (!st) return;
    if (!scope || scope === 'all' || scope === 'solo') {
      st.soloSession = '';
      if (mark) st.soloClearedAt = now;
      st.soloTokens = 0;
    }
    if (!scope || scope === 'all' || scope === 'collab') {
      st.collabSession = '';
      if (mark) st.collabClearedAt = now;
    }
    st.lastSession = st.soloSession || st.collabSession || '';
  });
  if ((!scope || scope === 'all' || scope === 'solo') && (!agent || agent === 'all')) {
    lastSoloAutoAgent = '';
  }
}
var OTHER = { claude: 'gemini', gemini: 'claude' };   // 협업(지시자·작업자) 짝은 실행 가능한 둘끼리만 만든다
function baseProblem(a) { return !canRun(a) ? UNSUPPORTED : BIN[a] ? '' : '실행 파일 없음'; }
var PROBLEM_TTL = 10 * 60 * 1000;   // 로그인·한도 문제는 10분 뒤 다시 시도해 본다(그사이 로그인했을 수 있으므로)
function setProblem(a, p) { if (!agentState[a]) return; agentState[a].problem = p; agentState[a].problemAt = p ? Date.now() : 0; }
function problemOf(a) {
  var st = agentState[a];
  if (!st) return UNSUPPORTED;
  if (st.problem && st.problemAt && Date.now() - st.problemAt > PROBLEM_TTL) setProblem(a, '');
  return st.problem;
}

/* ---------------- 모델 목록 ---------------- */
var CLAUDE_MODELS = [
  { id: '', name: '기본값 (Claude Code 설정)' },
  { id: 'claude-opus-5-5', name: 'Claude Opus 5.5' },
  { id: 'claude-sonnet-5-5', name: 'Claude Sonnet 5.5' },
  { id: 'claude-haiku-5-5', name: 'Claude Haiku 5.5' }
];
var CODEX_MODELS = [
  { id: '', name: '기본값 (Codex CLI 설정)' },
  { id: 'gpt-5.4', name: 'GPT-5.4' },
  { id: 'gpt-5.3-codex', name: 'GPT-5.3 Codex' },
  { id: 'gpt-5.2-codex', name: 'GPT-5.2 Codex' },
  { id: 'o3', name: 'o3' }
];
var modelCache = { at: 0, gemini: null, error: '' };
function geminiModels(cb) {
  if (modelCache.gemini && Date.now() - modelCache.at < 10 * 60 * 1000) return cb(modelCache.gemini, '');
  if (!BIN.gemini) return cb([], 'agy 실행 파일 없음');
  cp.execFile(BIN.gemini, ['models'], { encoding: 'utf8', timeout: 30000, windowsHide: true, env: cleanEnv() }, function (err, stdout) {
    var models = String(stdout || '').split(/\r?\n/).map(function (l) {
      var p = l.split('\t'); return { id: (p[0] || '').trim(), name: (p[1] || p[0] || '').trim() };
    }).filter(function (m) { return /^gemini-/.test(m.id); });   // agy가 함께 보여 주는 Claude·GPT 모델은 Gemini 칸에 넣지 않는다
    if (models.length) { modelCache = { at: Date.now(), gemini: models, error: '' }; return cb(models, ''); }
    cb(modelCache.gemini || [], err ? '모델 목록을 가져오지 못했어요' : '모델 목록이 비었어요');
  });
}

/* ---------------- 남은 사용량 (위젯 캐시) ---------------- */
/* 위젯의 usage-cache.json: data.claude_code / data.antigravity_gemini 에 session·weekly {available, percentage} */
function headroomOf(u) {
  if (!u) return null;
  var left = [u.session, u.weekly].filter(function (w) { return w && w.available && typeof w.percentage === 'number'; })
    .map(function (w) { return Math.max(0, 100 - w.percentage); });
  return left.length ? Math.round(Math.min.apply(null, left)) : null;
}
function windowOf(w) {
  if (!w || !w.available || typeof w.percentage !== 'number') return null;
  return { used: Math.round(w.percentage * 10) / 10, resetsAt: w.resets_at && w.resets_at.secs_since_epoch ? w.resets_at.secs_since_epoch * 1000 : 0 };
}
function widgetUsage() {
  var c = readJson(FILES.usage);
  var at = c && c.updated_unix ? c.updated_unix * 1000 : 0;
  var d = (c && c.data) || {};
  var out = { at: at, fresh: !!at && Date.now() - at < USAGE_FRESH_MS };
  AGENT_DEFS.forEach(function (def) {
    var u = d[def.usageKey];
    out[def.id] = { headroom: headroomOf(u), session: windowOf(u && u.session), weekly: windowOf(u && u.weekly) };
  });
  return out;
}

/* ---------------- 토큰 장부 ---------------- */
/* 비교 기준(weighted): 입력 + 출력 + 캐시 생성 + 캐시 읽기×0.1 — Claude Code는 매번 긴 기본 지시문을 캐시에서 읽으므로 그대로 더하면 불공평하다 */
function weighted(u) { return Math.round((u.input || 0) + (u.output || 0) + (u.cacheWrite || 0) + (u.cacheRead || 0) * 0.1); }
function todayUsage() {
  var today = dayKey(Date.now()), sum = {};
  AGENT_DEFS.forEach(function (d) { sum[d.id] = { tokens: 0, runs: 0, cost: 0 }; });
  var files = [FILES.ledger];
  // 작업 폴더에 tools/gemini.sh 같은 스크립트가 쌓는 장부가 있으면 함께 센다
  var ws = workspaceOf();
  if (ws) files.push(path.join(ws, 'logs', 'collab', 'ledger.jsonl'));
  files.forEach(function (f) {
    readJsonl(f).forEach(function (e) {
      if (!sum[e.agent] || dayKey(e.at) !== today) return;
      if (f !== FILES.ledger && e.source === 'center') return;   // 예전 센터가 그 폴더에 쓴 기록은 이쪽 장부와 겹칠 수 있다
      sum[e.agent].tokens += e.weighted || 0; sum[e.agent].runs++; sum[e.agent].cost += e.cost || 0;
    });
  });
  return sum;
}

/* ---------------- 작업 줄 ---------------- */
var jobs = [];                                         // 이번 실행 중 메모리에 있는 작업
var queue = [];
var running = null;
var seq = Date.now();
var sessionStartedAt = Date.now();                     // 엔진 시작 또는 마지막으로 작업 폴더를 바꾼 시각
var lastAuto = '';                                     // 자동 배정이 지난번에 고른 쪽(흔들림 방지)
var lastSoloAutoAgent = '';                            // 단일 사용 '자동' 대화 고정(sticky)
var threadRoles = {};                                  // thread id -> { director, worker, rootPrompt, planReply, files, sessions }

function sameWorkspace(a, b) {
  if (!a && !b) return true;
  if (!a || !b) return false;
  return process.platform === 'win32' ? a.toLowerCase() === b.toLowerCase() : a === b;
}

/* 실행기가 있고, 위젯 설정에서 켜져 있고, 지금 문제(로그인·한도)가 없는 에이전트만 자동 배정에 쓴다 */
function available(agent) { return canRun(agent) && isEnabled(agent) && !!BIN[agent] && !problemOf(agent); }

function usageInput(w, u) {
  w = w || widgetUsage();
  u = u || todayUsage();
  return { fresh: w.fresh, claude: w.claude, codex: w.codex, gemini: w.gemini, today: u };
}
function availabilityMap() {
  var m = {};
  RUNNABLE_IDS.forEach(function (id) { m[id] = available(id); });
  return m;
}
function nextAvailableOther(agent, tries) {
  for (var i = 0; i < RUNNABLE_IDS.length; i++) {
    var id = RUNNABLE_IDS[i];
    if (id !== agent && available(id) && (!tries || tries.indexOf(id) < 0)) return id;
  }
  return '';
}

function pickRoles(usage, lastWorker, availability, pinned) {
  usage = usage || {};
  var avail = availability || { claude: true, gemini: true };
  var pool = RUNNABLE_IDS.filter(function (id) { return Object.prototype.hasOwnProperty.call(avail, id); });
  if (!pool.length) pool = ['claude', 'gemini'];

  function hrOf(id) {
    return usage[id] && typeof usage[id].headroom === 'number' ? usage[id].headroom : null;
  }
  function tokOf(id) {
    var today = usage.today || {};
    if (today[id] && typeof today[id].tokens === 'number') return today[id].tokens;
    if (usage[id] && typeof usage[id].tokens === 'number') return usage[id].tokens;
    return 0;
  }
  function tieRank(id, prev) {
    if (id === prev) return 0;
    if (id === 'gemini') return 1;
    if (id === 'codex') return 2;
    return 3;
  }

  var fresh = !!usage.fresh;
  var prev = pool.indexOf(lastWorker) >= 0 ? lastWorker : '';

  function sortCandidates(list) {
    var allHr = fresh && list.every(function (id) { return hrOf(id) !== null; });
    var sorted = list.slice().sort(function (a, b) {
      if (allHr) {
        var diff = hrOf(b) - hrOf(a);
        if (diff !== 0) return diff;
      } else {
        var td = tokOf(a) - tokOf(b);
        if (td !== 0) return td;
      }
      return tieRank(a, prev) - tieRank(b, prev);
    });
    return { sorted: sorted, byUsage: allHr };
  }

  // 사용자가 작업자를 지정했으면 사용량 비교보다 우선한다(쓸 수 있을 때만).
  if (pinned && pool.indexOf(pinned) >= 0) {
    if (avail[pinned]) {
      var mates = pool.filter(function (id) {
        if (id === pinned || !avail[id]) return false;
        var h = hrOf(id);
        return !(fresh && h !== null && h < MIN_HEADROOM);
      });
      if (!mates.length) {
        mates = pool.filter(function (id) { return id !== pinned && avail[id]; });
      }
      if (mates.length) {
        var mate = sortCandidates(mates).sorted[0];
        return { director: mate, worker: pinned, solo: false, pinned: true, reason: '사용자 지정 → ' + NAME[pinned] + '가 작업, ' + NAME[mate] + '가 지시' };
      }
      return { director: null, worker: pinned, solo: true, pinned: true, reason: '다른 AI 사용 불가 → 지정한 ' + NAME[pinned] + ' 단독' };
    }
    var fb = pickRoles(usage, lastWorker, availability);
    fb.reason = '지정한 ' + NAME[pinned] + ' 사용 불가 → ' + fb.reason;
    return fb;
  }

  var okList = pool.filter(function (id) {
    if (!avail[id]) return false;
    var h = hrOf(id);
    return !(fresh && h !== null && h < MIN_HEADROOM);
  });

  if (okList.length === 0) {
    var fallback = pool.indexOf('gemini') >= 0 ? 'gemini' : pool[0];
    return { director: null, worker: fallback, solo: true, reason: pool.map(function (id) { return NAME[id]; }).join('·') + ' 모두 사용 불가 → ' + NAME[fallback] + ' 단독 시도' };
  }
  if (okList.length === 1) {
    var only = okList[0];
    var whyList = pool.filter(function (id) { return id !== only; }).map(function (id) {
      if (!avail[id]) return NAME[id] + ' 사용 불가';
      return NAME[id] + ' 여유 부족(' + hrOf(id) + '%)';
    });
    return { director: null, worker: only, solo: true, reason: whyList.join(' · ') + ' → ' + NAME[only] + ' 단독' };
  }

  var ranked = sortCandidates(okList);
  var better = ranked.sorted[0];
  var worker = better;
  var kept = false;
  if (ranked.byUsage && prev && prev !== better && okList.indexOf(prev) >= 0 && Math.abs(hrOf(better) - hrOf(prev)) < SWITCH_MARGIN) {
    worker = prev;
    kept = true;
  }
  var director = ranked.sorted.filter(function (id) { return id !== worker; })[0];
  if (ranked.byUsage) {
    var txt = okList.map(function (id) { return NAME[id] + ' ' + hrOf(id) + '%'; }).join(' · ') + ' 남음';
    var reason = kept
      ? txt + ' (차이 ' + SWITCH_MARGIN + '%p 미만 유지) → ' + NAME[worker] + '가 작업, ' + NAME[director] + '가 지시'
      : txt + ' → ' + NAME[worker] + '가 작업, ' + NAME[director] + '가 지시';
    return { director: director, worker: worker, solo: false, reason: reason };
  }
  var t = okList.map(function (id) { return NAME[id] + ' ' + tokOf(id).toLocaleString(); }).join(' / ');
  return {
    director: director,
    worker: worker,
    solo: false,
    reason: '위젯 사용량 없음 · 오늘 토큰 ' + t + ' → ' + NAME[worker] + '가 작업, ' + NAME[director] + '가 지시'
  };
}

function pickAgent(target, prefer) {
  if (RUNNABLE_IDS.indexOf(target) >= 0) return { agent: target, reason: NAME[target] + '에게 직접 지정' };
  if (prefer && RUNNABLE_IDS.indexOf(prefer) >= 0) {
    if (available(prefer)) return { agent: prefer, reason: '상대가 넘긴 일 → ' + NAME[prefer] };
    var alt = nextAvailableOther(prefer, null) || OTHER[prefer] || 'gemini';
    return { agent: alt, reason: NAME[prefer] + ' 사용 불가(' + (problemOf(prefer) || '?') + ') → ' + NAME[alt] };
  }
  var availList = RUNNABLE_IDS.filter(available);
  if (!availList.length) {
    var def = enabledAgents().filter(canRun)[0] || 'gemini';
    return { agent: def, reason: '사용 가능한 AI 없음 → ' + NAME[def] + ' 시도' };
  }
  if (availList.length === 1) {
    return { agent: availList[0], reason: NAME[availList[0]] + '만 사용 가능 → ' + NAME[availList[0]] };
  }

  var w = widgetUsage();
  var allHr = w.fresh && availList.every(function (id) { return w[id] && typeof w[id].headroom === 'number'; });
  if (allHr) {
    var sorted = availList.slice().sort(function (a, b) {
      var d = w[b].headroom - w[a].headroom;
      if (d !== 0) return d;
      if (a === lastAuto) return -1;
      if (b === lastAuto) return 1;
      return a === 'gemini' ? -1 : b === 'gemini' ? 1 : 0;
    });
    var better = sorted[0];
    var chosen = better;
    if (lastAuto && lastAuto !== better && availList.indexOf(lastAuto) >= 0 && Math.abs(w[better].headroom - w[lastAuto].headroom) < SWITCH_MARGIN) {
      chosen = lastAuto;
    }
    var txt = availList.map(function (id) { return NAME[id] + ' ' + w[id].headroom + '%'; }).join(' · ') + ' 남음';
    return {
      agent: chosen,
      reason: chosen === better ? txt + ' → 여유가 많은 ' + NAME[chosen] : txt + ' → 차이가 ' + SWITCH_MARGIN + '%p 미만이라 ' + NAME[chosen] + ' 유지',
      basis: 'usage'
    };
  }
  var u = todayUsage();
  var sortedTok = availList.slice().sort(function (a, b) {
    var d = (u[a] ? u[a].tokens : 0) - (u[b] ? u[b].tokens : 0);
    if (d !== 0) return d;
    return a === 'gemini' ? -1 : b === 'gemini' ? 1 : 0;
  });
  var b = sortedTok[0];
  var t = availList.map(function (id) { return NAME[id] + ' ' + (u[id] ? u[id].tokens : 0).toLocaleString(); }).join(' / ');
  return { agent: b, reason: '위젯 사용량 없음 · 오늘 토큰 ' + t + ' → 덜 쓴 ' + NAME[b], basis: 'tokens' };
}

function newJob(o) {
  var target = o.target || 'auto';
  var j = {
    id: 'j' + (seq++).toString(36), at: Date.now(), prompt: o.prompt, target: target, cont: !!o.cont,
    scope: o.scope || (target === 'auto' ? 'collab' : 'solo'), soloAuto: !!o.soloAuto, sessionId: o.sessionId || '',
    parent: o.parent || '', thread: o.thread || '', depth: o.depth || 0, from: o.from || 'user', prefer: o.prefer || '', worker: o.worker || '', status: 'queued',
    role: o.role || '', phase: o.phase || '', round: o.round || 0, verdict: '',
    agent: '', model: '', workspace: o.workspace ? path.resolve(o.workspace) : workspaceOf(), reason: o.reason || '', reply: '', error: '', usage: null, weighted: 0, cost: 0, files: [], started: 0, ended: 0, handoff: '', tries: []
  };
  if (!j.thread) j.thread = j.id;
  if (o.front) queue.unshift(j);
  else queue.push(j);
  jobs.push(j);
  setImmediate(pump);
  return j;
}

function gitStatus(cwd) {
  try { return cp.execFileSync('git', ['status', '--porcelain'], { cwd: cwd, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] }).split(/\r?\n/).filter(Boolean); } catch (e) { return []; }
}
function hashFile(cwd, rel) {
  try {
    return crypto.createHash('sha1').update(fs.readFileSync(path.join(cwd, rel))).digest('hex');
  } catch (e) {
    return e && e.code === 'ENOENT' ? 'missing' : null;
  }
}
function snapshotFiles(cwd, files) {
  var snap = {};
  if (!cwd || !Array.isArray(files)) return snap;
  files.forEach(function (f) {
    if (!f) return;
    var h = hashFile(cwd, f);
    if (h !== null) snap[f] = h;
  });
  return snap;
}
function changedSince(cwd, snapshot) {
  var changed = [];
  if (!cwd || !snapshot) return changed;
  Object.keys(snapshot).forEach(function (f) {
    var h = hashFile(cwd, f);
    if (h !== null && h !== snapshot[f]) changed.push(f);
  });
  return changed;
}
function mergeFiles(base, extra) {
  var out = Array.isArray(base) ? base.slice() : [];
  (extra || []).forEach(function (f) {
    if (f && out.indexOf(f) < 0) out.push(f);
  });
  return out;
}

function preamble(agent, job, resuming) {
  var lines;
  if (resuming) {
    lines = ['(같은 대화를 이어서 진행한다. 앞의 규칙을 그대로 따른다.)'];
  } else {
    var ws = job.workspace;
    var w = widgetUsage(), u = todayUsage();
    lines = [
      '너는 작업 폴더 ' + ws + ' 에서 Claude·Codex·Gemini가 함께 일하는 팀의 ' + NAME[agent] + '다.',
      '사용자는 협업 센터 입력창 하나로 AI들에게 일을 주고, 답을 같은 대화 기록에서 본다.',
      '',
      '[규칙]',
      '- 작업 폴더에 CLAUDE.md나 AGENTS.md가 있으면 먼저 읽고 그 규칙을 따른다. 답은 한국어로 짧고 구체적으로.',
      '- git commit·push·브랜치 변경은 하지 않는다(커밋은 사용자가 검토 후에 한다).',
      '- 파일을 고쳤다면 무엇을 왜 고쳤는지 파일 경로와 함께 적는다.',
      '- 로그인·OAuth·비밀번호 입력은 하지 않는다.'
    ];
    if (agent === 'gemini') lines.push('- 터미널(셸) 명령은 실행하지 않는다(무인 실행이라 자동 거부되고 작업이 멈춘다). 파일 도구만 쓴다.');
    var mine = w.fresh && w[agent] ? w[agent].headroom : null;
    if (mine !== null) lines.push('', '[남은 사용량] 너(' + NAME[agent] + ') ' + mine + '%');
    else lines.push('', '[오늘 토큰] 너(' + NAME[agent] + ') ' + (u[agent] ? u[agent].tokens : 0).toLocaleString());
  }

  var prev = job.parent ? jobs.filter(function (x) { return x.id === job.parent; })[0] : null;
  var tr = threadRoles[job.thread];
  if (job.phase === 'plan') {
    lines.push('', '[역할: 지시자 · 계획]',
      '너는 지시자다. 파일을 고치지 말고, 작업자(상대)가 그대로 따라 할 수 있는 단계별 지시를 써라. 바꿀 파일 경로와 완료 기준을 적어라.');
    var worker = (tr && tr.worker) || nextAvailableOther(agent, null) || OTHER[agent] || 'gemini';
    if (worker === 'gemini') {
      lines.push('작업자는 셸(터미널) 명령을 실행할 수 없고 파일 도구만 쓸 수 있다. 명령 실행을 지시하지 마라.');
    } else if (worker === 'claude') {
      lines.push('작업자는 파일 도구와 node tests/*, npm test, git status/diff/log 명령만 쓸 수 있다.');
    } else if (worker === 'codex') {
      lines.push('작업자는 Codex CLI로 파일 도구와 테스트·git 조회 명령을 쓸 수 있다.');
    }
  } else if (job.phase === 'work' && job.role === 'worker') {
    lines.push('', '[역할: 작업자 · ' + (job.round > 0 ? '수정 ' + job.round + '차' : '실행') + ']',
      '너는 작업자다. 아래 지시대로 파일을 고치고, 바꾼 파일 경로와 결과를 짧게 보고하라.');
    if (job.round > 0) {
      if (!resuming && tr && tr.planReply) lines.push('', '[처음 지시]', clip(tr.planReply, 8000));
      if (prev) lines.push('', '[검토에서 고칠 점]', clip(prev.reply, 8000));
    } else if (prev) {
      lines.push('', '[지시]', clip(prev.reply, 8000));
    }
  } else if (job.phase === 'review') {
    lines.push('', '[역할: 지시자 · 검토]',
      '너는 지시자다. 파일을 고치지 말고, 아래 작업자의 답과 바뀐 파일을 보고 요청과 지시가 제대로 됐는지 검토하라.',
      '문제가 있으면 고칠 점을 구체적으로 적고, 답의 맨 마지막 줄을 정확히 `판정: 통과` 또는 `판정: 수정 필요` 로 써라.');
    var changedFiles = (tr && tr.files && tr.files.length) ? tr.files : (prev && prev.files ? prev.files : []);
    if (prev) lines.push('', '[작업자 답]', clip(prev.reply, resuming ? 3000 : 8000));
    lines.push('', '[바뀐 파일]', changedFiles.length ? changedFiles.join('\n') : '(없음)');
  } else if (prev) {
    lines.push('', '[앞 단계] ' + NAME[prev.agent] + '가 너에게 넘긴 일이다. 그 답 요약:', short(prev.reply, 2500));
  }
  lines.push('', '[요청]', job.prompt);
  return lines.join('\n');
}

var CLAUDE_TOOLS_WORK = 'Read,Edit,Write,Glob,Grep,Bash(node tests/*),Bash(node tools/*),Bash(npm test*),Bash(git status*),Bash(git diff*),Bash(git log*)';
var CLAUDE_TOOLS_READONLY = 'Read,Glob,Grep,Bash(git status*),Bash(git diff*),Bash(git log*)';

function claudeArgs(prompt, job, sid) {
  var readOnly = job.role === 'director' || job.phase === 'plan' || job.phase === 'review';
  var a = ['-p', prompt, '--output-format', 'json', '--permission-mode', 'acceptEdits',
    '--allowedTools', readOnly ? CLAUDE_TOOLS_READONLY : CLAUDE_TOOLS_WORK];
  if (job.model) a.push('--model', job.model);
  var sessionId = sid === undefined ? sessionIdForJob('claude', job) : sid;
  if (sessionId) a.push('--resume', sessionId);
  return a;
}
function geminiArgs(prompt, job, sid) {
  var a = ['-p', prompt, '--model', job.model, '--mode', 'accept-edits', '--output-format', 'json', '--add-dir', job.workspace, '--print-timeout', '1500s'];
  var sessionId = sid === undefined ? sessionIdForJob('gemini', job) : sid;
  if (sessionId) a.push('--conversation', sessionId);
  return a;
}
function codexArgs(prompt, job, sid) {
  var readOnly = job.role === 'director' || job.phase === 'plan' || job.phase === 'review';
  var sessionId = sid === undefined ? sessionIdForJob('codex', job) : sid;
  var a;
  if (sessionId) {
    a = ['exec', 'resume', sessionId, '--json', '--skip-git-repo-check'];
  } else {
    a = ['exec', '--json', '--skip-git-repo-check', '-C', job.workspace];
    if (readOnly) a.push('--sandbox', 'read-only');
    else a.push('--full-auto');
  }
  if (job.model) a.push('-m', job.model);
  a.push(prompt);
  return a;
}
/* Windows에서 npm 글로벌 .cmd 래퍼(codex.cmd 등)를 shell 없이 안전하게 실행하기 위해
   대응하는 Node 스크립트가 있으면 process.execPath(node)로 직접 실행한다. */
function resolveSpawn(bin, args) {
  if (process.platform === 'win32' && /\.(cmd|bat)$/i.test(bin)) {
    var dir = path.dirname(bin);
    var js = path.join(dir, 'node_modules', '@openai', 'codex', 'bin', 'codex.js');
    if (fs.existsSync(js)) {
      return { file: process.execPath, args: [js].concat(args) };
    }
  }
  return { file: bin, args: args };
}

/* stdout에서 마지막 JSON 객체를 꺼낸다 */
function lastJson(s) {
  var lines = String(s || '').split(/\r?\n/).filter(function (l) { return /^\s*\{/.test(l); });
  for (var i = lines.length - 1; i >= 0; i--) { try { return JSON.parse(lines[i]); } catch (e) {} }
  try { return JSON.parse(s); } catch (e) { return null; }
}

function parseResult(agent, stdout, stderr, err) {
  var j = lastJson(stdout);
  var raw = short((stdout || '') + '\n' + (stderr || ''), 2000);
  var r = { ok: false, reply: '', raw: raw, usage: { input: 0, output: 0, cacheWrite: 0, cacheRead: 0 }, cost: 0, session: '', problem: '' };
  if (agent === 'claude' && j) {
    var u = j.usage || {};
    r.usage = { input: u.input_tokens || 0, output: u.output_tokens || 0, cacheWrite: u.cache_creation_input_tokens || 0, cacheRead: u.cache_read_input_tokens || 0 };
    r.cost = j.total_cost_usd || 0; r.session = j.session_id || '';
    r.reply = j.result || '';
    r.ok = !j.is_error;
    if (/not logged in|\/login/i.test(r.reply)) r.problem = '로그인 필요';
    else if (/usage limit|rate limit|quota|limit reached|too many requests|429/i.test(r.reply) && !r.ok) r.problem = '사용 한도';
  } else if (agent === 'gemini' && j) {
    var g = j.usage || {};
    r.usage = { input: g.input_tokens || 0, output: (g.output_tokens || 0) + (g.thinking_tokens || 0), cacheWrite: 0, cacheRead: g.cache_read_tokens || 0 };
    r.session = j.conversation_id || '';
    r.reply = j.response || '';
    if (j.status === 'SUCCESS') {
      if (String(r.reply || '').trim()) {
        r.ok = true;
      } else {
        r.ok = false;
        r.problem = '빈 응답';
        r.transient = true;
        r.reply = '(Gemini가 최종 답 없이 끝났어요 — 하위 에이전트 결과만 넘기고 종료했을 수 있음)' + (raw ? '\n' + short(raw, 800) : '');
      }
    } else {
      r.ok = false;
      r.problem = 'Gemini 상태: ' + j.status;
      r.transient = true;
      if (j.error) r.reply = String(j.error.message || (typeof j.error === 'string' ? j.error : JSON.stringify(j.error)));
    }
    var gCheck = r.reply || raw;
    if (/not logged in|\/login/i.test(gCheck) && !r.ok) { r.problem = '로그인 필요'; r.transient = false; }
    else if (/usage limit|rate limit|quota|limit reached|too many requests|429/i.test(gCheck) && !r.ok) { r.problem = '사용 한도'; r.transient = false; }
  } else if (agent === 'codex') {
    var evLines = String(stdout || '').split(/\r?\n/).filter(function (l) { return /^\s*\{/.test(l); });
    var foundEvent = false;
    var errMsg = '';
    evLines.forEach(function (line) {
      var ev; try { ev = JSON.parse(line); } catch (e) { return; }
      if (!ev || typeof ev !== 'object') return;
      foundEvent = true;
      if (ev.type === 'thread.started' && ev.thread_id) r.session = ev.thread_id;
      if (ev.type === 'item.completed' && ev.item) {
        if (ev.item.type === 'agent_message' && typeof ev.item.text === 'string' && ev.item.text.trim()) {
          r.reply = ev.item.text;
        }
      }
      if (ev.type === 'turn.completed' && ev.usage) {
        r.usage = {
          input: ev.usage.input_tokens || 0,
          output: ev.usage.output_tokens || 0,
          cacheWrite: 0,
          cacheRead: ev.usage.cached_input_tokens || 0
        };
      }
      if (ev.type === 'error' && ev.message) errMsg = ev.message;
      if (ev.type === 'turn.failed' && ev.error && ev.error.message) errMsg = ev.error.message;
    });
    if (foundEvent) {
      j = { codex: true };
      r.ok = !err && !errMsg && !!r.reply;
      if (!r.reply && errMsg) r.reply = errMsg;
      var checkText = (errMsg || r.reply || raw || '');
      if (/not logged in|login|unauthorized|401|api key/i.test(checkText) && !r.ok) r.problem = '로그인 필요';
      else if (/usage limit|rate limit|quota|limit reached|too many requests|429/i.test(checkText) && !r.ok) r.problem = '사용 한도';
    }
  }
  if (!j) {
    if (raw) {
      r.reply = raw;
      if (/not logged in|login/i.test(r.reply)) r.problem = '로그인 필요';
    } else if (err && err.killed) {
      r.reply = '(시간 초과 또는 멈춤으로 중단됨)';
    } else if (err) {
      r.reply = '실행 실패' + (err.code != null ? ' (종료 코드 ' + err.code + ')' : '');
    } else {
      r.reply = '응답 없음';
    }
  }
  if (err && err.killed && r.reply.indexOf('(시간 초과 또는 멈춤으로 중단됨)') < 0) {
    r.reply = (r.reply ? r.reply + '\n' : '') + '(시간 초과 또는 멈춤으로 중단됨)';
  }
  return r;
}

function isSessionError(agent, r, err) {
  if (!r || r.ok || (err && err.killed) || r.problem) return false;
  var text = r.raw || r.reply || '';
  if (agent === 'claude') {
    return /no conversation found with session id/i.test(text);
  }
  if (agent === 'gemini') {
    return /(conversation|session)[^\n]{0,60}(not found|does not exist|unknown|invalid|expired)/i.test(text);
  }
  if (agent === 'codex') {
    return /(thread|session|conversation)[^\n]{0,60}(not found|does not exist|unknown|invalid|expired)/i.test(text);
  }
  return false;
}

/* 데스크톱 앱 안(Claude Code 세션)에서 센터를 켜면 앱 내부용 환경 변수(ANTHROPIC_BASE_URL, CLAUDE_CODE_* 등)가
   물려 들어와 Claude CLI가 사용자 로그인 대신 앱 내부 경로로 인증하려다 "Not logged in"이 된다 → 빼고 실행한다 */
function cleanEnv() {
  var e = {};
  Object.keys(process.env).forEach(function (k) { if (!/^(CLAUDE|ANTHROPIC)/i.test(k)) e[k] = process.env[k]; });
  return e;
}

var child = null;
function runAgent(agent, job, done) {
  if (!BIN[agent]) {
    return done({ ok: false, reply: NAME[agent] + ' 실행 파일이 없어요', raw: '', usage: { input: 0, output: 0, cacheWrite: 0, cacheRead: 0 }, cost: 0, session: '', problem: '실행 파일 없음' }, null);
  }
  var sid = sessionIdForJob(agent, job);
  var prompt = preamble(agent, job, !!sid);
  var rawArgs = agent === 'claude' ? claudeArgs(prompt, job, sid)
    : agent === 'codex' ? codexArgs(prompt, job, sid)
      : geminiArgs(prompt, job, sid);
  var spawnSpec = resolveSpawn(BIN[agent], rawArgs);
  child = cp.execFile(spawnSpec.file, spawnSpec.args, { cwd: job.workspace, env: cleanEnv(), encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, timeout: JOB_TIMEOUT_MS, windowsHide: true },
    function (err, stdout, stderr) { child = null; done(parseResult(agent, stdout, stderr, err), err); });
}

function finish(job) {
  job.ended = Date.now();
  appendJsonl(FILES.jobs, job);
  if (job.workspace) appendHistory(job.workspace, job);
  running = null;
  setImmediate(pump);
}

function pump() {
  if (running || !queue.length) return;
  var job = queue.shift();
  running = job;
  var settings = loadSettings();
  job.status = 'running'; job.started = Date.now();
  if (!job.workspace) job.workspace = workspaceOf(settings);
  if (!job.workspace || !isDir(job.workspace)) {
    job.workspace = '';
    job.status = 'failed'; job.error = '작업 폴더 없음'; job.reply = '설정에서 작업 폴더를 먼저 골라 주세요.';
    delete threadRoles[job.thread];
    return finish(job);
  }
  var startAgent = '';
  if (job.role) {
    var tr = threadRoles[job.thread];
    if (tr && tr[job.role]) {
      startAgent = tr[job.role];
    } else {
      var fallbackPick = pickAgent(job.target, job.prefer);
      startAgent = fallbackPick.agent;
      if (!job.reason) job.reason = fallbackPick.reason;
    }
  } else if (job.soloAuto) {
    job.role = '';
    job.phase = '';
    if (job.cont && lastSoloAutoAgent && available(lastSoloAutoAgent)) {
      startAgent = lastSoloAutoAgent;
      job.reason = NAME[startAgent] + ' 대화 이어가기';
    } else {
      var soloPick = pickAgent('auto', job.prefer);
      startAgent = soloPick.agent;
      if (lastSoloAutoAgent && lastSoloAutoAgent !== startAgent) {
        job.cont = false;
        job.reason = NAME[lastSoloAutoAgent] + ' 사용 불가 → ' + soloPick.reason;
      } else {
        job.reason = soloPick.reason;
      }
      if (available(startAgent)) lastSoloAutoAgent = startAgent;
    }
  } else if (job.from === 'user' && job.target === 'auto') {
    job.cont = false;
    var roles = pickRoles(usageInput(), lastAuto, availabilityMap(), job.worker);
    job.reason = roles.reason;
    if (roles.solo) {
      job.role = '';
      job.phase = 'work';
      job.round = 0;
      startAgent = roles.worker;
      if (available(roles.worker) && !roles.pinned) lastAuto = roles.worker;
    } else {
      if (!roles.pinned) lastAuto = roles.worker;   // 지정은 다음 자동 배정의 '유지' 기준을 흔들지 않는다
      threadRoles[job.thread] = { director: roles.director, worker: roles.worker, rootPrompt: job.prompt, planReply: '', files: [], sessions: {} };
      job.role = 'director';
      job.phase = 'plan';
      job.round = 0;
      startAgent = roles.director;
    }
  } else {
    var pick = pickAgent(job.target, job.prefer);
    if (job.target === 'auto' && !job.prefer && pick.basis) lastAuto = pick.agent;
    job.reason = pick.reason;
    startAgent = pick.agent;
  }
  var before = gitStatus(job.workspace);
  var beforeSnap = snapshotFiles(job.workspace, before.map(function (l) { return l.slice(3); }));
  (function attempt(agent) {
    if (sessionScopeOf(job) === 'solo' && job.cont && !job.sessionId && agentState[agent] && agentState[agent].soloSession && agentState[agent].soloTokens > SESSION_TOKEN_LIMIT) {
      clearSessions('solo', agent, { internal: true });
      job.cont = false;
      job.reason = (job.reason ? job.reason + ' · ' : '') + '대화가 길어 새 대화로 시작';
    }
    job.agent = agent;
    job.model = settings.models[agent] || '';
    job.tries.push(agent);
    runAgent(agent, job, function (r, err) {
      var entry = { at: Date.now(), agent: agent, source: 'center', job: job.id, model: job.model, usage: r.usage, weighted: weighted(r.usage), cost: r.cost };
      if (entry.weighted > 0) appendJsonl(FILES.ledger, entry);
      job.usage = r.usage; job.weighted = (job.weighted || 0) + entry.weighted; job.cost = (job.cost || 0) + (r.cost || 0);
      if (r.session) {
        saveAgentSession(agent, job, r.session, r.usage);
        if (job.role && threadRoles[job.thread] && threadRoles[job.thread].sessions) {
          threadRoles[job.thread].sessions[agent] = r.session;
        }
      }
      if (r.problem && !r.transient) setProblem(agent, r.problem);
      else if (r.ok) setProblem(agent, '');
      // 이전 세션 ID가 만료·거부되어 실패한 경우에만 한 번 새 세션으로 자동 폴백한다.
      if ((job.cont || job.sessionId) && !job.sessionFallbackTried && !job.stopped && isSessionError(agent, r, err)) {
        job.tries.pop();
        job.cont = false;
        job.sessionId = '';
        job.sessionFallbackTried = true;
        clearSessions(sessionScopeOf(job), agent, { internal: true });
        return attempt(agent);
      }
      // 자동 배정(단독)이었고 실패했으면 다른 쪽으로 한 번 넘긴다. 역할 흐름에서는 역할을 바꾸지 않고 멈춘다.
      var fallbackAgent = (!r.ok && job.target === 'auto' && !job.role && !job.stopped) ? nextAvailableOther(agent, job.tries) : '';
      if (fallbackAgent) {
        if (job.soloAuto) job.cont = false;
        job.reason += ' · ' + NAME[agent] + ' 실패(' + (r.problem || short(r.reply, 60)) + ') → ' + NAME[fallbackAgent] + '로 바꿈';
        return attempt(fallbackAgent);
      }
      if (r.ok && job.soloAuto) lastSoloAutoAgent = agent;
      job.reply = r.reply;
      if (!r.ok) job.raw = short(r.raw, 2000);
      job.status = job.stopped ? 'stopped' : r.ok ? 'done' : 'failed';
      job.error = r.ok ? '' : job.stopped ? '사용자가 멈춤' : (r.problem || '실패');
      var after = gitStatus(job.workspace);
      var statusDiff = after.filter(function (l) { return before.indexOf(l) < 0; }).map(function (l) { return l.slice(3); });
      var hashDiff = changedSince(job.workspace, beforeSnap);
      job.files = mergeFiles(statusDiff, hashDiff);

      if (job.role) {
        var curRoles = threadRoles[job.thread];
        if (!r.ok || job.stopped || !curRoles) {
          delete threadRoles[job.thread];
        } else if (job.phase === 'plan') {
          curRoles.planReply = job.reply;
          newJob({
            prompt: curRoles.rootPrompt, target: 'auto', scope: 'collab', parent: job.id, thread: job.thread, depth: job.depth + 1,
            from: agent, role: 'worker', phase: 'work', round: job.round, front: true, workspace: job.workspace,
            reason: NAME[curRoles.director] + ' 지시 완료 → ' + NAME[curRoles.worker] + ' 작업'
          });
        } else if (job.phase === 'work') {
          curRoles.files = mergeFiles(curRoles.files, job.files);
          newJob({
            prompt: curRoles.rootPrompt, target: 'auto', scope: 'collab', parent: job.id, thread: job.thread, depth: job.depth + 1,
            from: agent, role: 'director', phase: 'review', round: job.round, front: true, workspace: job.workspace,
            sessionId: (curRoles.sessions && curRoles.sessions[curRoles.director]) || '',
            reason: NAME[curRoles.worker] + ' 작업 완료 → ' + NAME[curRoles.director] + ' 검토'
          });
        } else if (job.phase === 'review') {
          job.verdict = parseVerdict(job.reply);
          if (job.verdict === 'revise' && job.round < MAX_REVIEW_ROUNDS) {
            var nextRound = job.round + 1;
            newJob({
              prompt: curRoles.rootPrompt, target: 'auto', scope: 'collab', parent: job.id, thread: job.thread, depth: job.depth + 1,
              from: agent, role: 'worker', phase: 'work', round: nextRound, front: true, workspace: job.workspace,
              sessionId: (curRoles.sessions && curRoles.sessions[curRoles.worker]) || '',
              reason: NAME[curRoles.director] + ' 수정 요청(라운드 ' + nextRound + ') → ' + NAME[curRoles.worker] + ' 재작업'
            });
          } else {
            delete threadRoles[job.thread];
          }
        }
      } else if (r.ok && !job.stopped && job.depth < MAX_HANDOFF) {
        var handoffMatch = parseHandoff(job.reply);
        if (handoffMatch) {
          var nextTarget = normalizeHandoffTarget(handoffMatch[1]);
          if (nextTarget && nextTarget !== agent) {
            newJob({
              prompt: handoffMatch[2].trim(),
              target: nextTarget,
              scope: job.scope,
              parent: job.id,
              thread: job.thread,
              depth: job.depth + 1,
              from: agent,
              front: true,
              workspace: job.workspace,
              reason: NAME[agent] + ' → ' + NAME[nextTarget] + ' 넘김'
            });
            job.handoff = nextTarget;
          }
        }
      }
      finish(job);
    });
  })(startAgent);
}

/* 답의 마지막 줄이 `판정: 통과` 또는 `판정: 수정 필요`인지 파싱한다 */
function parseVerdict(reply) {
  var lines = String(reply || '').trim().split(/\r?\n/);
  var last = (lines[lines.length - 1] || '').trim().replace(/^[`*\s]+|[`*\s]+$/g, '');
  if (/^판정\s*[:：]\s*통과$/.test(last)) return 'pass';
  if (/^판정\s*[:：]\s*수정\s*필요$/.test(last)) return 'revise';
  return '';
}

/* 답의 마지막 줄이 `@상대: 할 일` 이면 넘기기. 할 일 안에 백틱(파일 경로)이 있어도 된다 */
function parseHandoff(reply) {
  var lines = String(reply || '').trim().split(/\r?\n/);
  var last = (lines[lines.length - 1] || '').trim().replace(/^`|`$/g, '');
  var m = /^@(claude|클로드|codex|코덱스|gpt|제미나이|gemini)\s*[:：]\s*(.+)$/i.exec(last);
  return m && m[2].trim().length > 3 ? m : null;
}

function normalizeHandoffTarget(raw) {
  var t = String(raw || '').trim().toLowerCase();
  if (t === 'claude' || t === '클로드') return 'claude';
  if (t === 'codex' || t === '코덱스' || t === 'gpt') return 'codex';
  if (t === 'gemini' || t === '제미나이') return 'gemini';
  return '';
}

function stopRunning() {
  if (!child || !running) return false;
  running.stopped = true;
  try {
    if (process.platform === 'win32') cp.execFileSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
    else child.kill('SIGTERM');
  } catch (e) {}
  return true;
}

/* ---------------- Gemini 실시간 활동 (brain/transcript) ---------------- */
var procCache = { at: 0, n: 0 };
function geminiRunning() {
  if (Date.now() - procCache.at < 5000) return procCache.n;
  var n = 0;
  try {
    if (process.platform === 'win32') {
      var out = cp.execFileSync('powershell.exe', ['-NoProfile', '-Command',
        "@(Get-CimInstance Win32_Process -Filter \"Name='agy.exe'\" | Where-Object { $_.CommandLine -match ' -p ' }).Count"],
        { encoding: 'utf8', timeout: 4000, windowsHide: true });
      n = parseInt(out, 10) || 0;
    } else {
      n = cp.execSync("pgrep -fc 'agy.* -p ' || true", { encoding: 'utf8' }).trim() | 0;
    }
  } catch (e) { n = -1; }
  procCache = { at: Date.now(), n: n };
  return n;
}
var TOOL_KO = { read_file: '파일 읽기', write_file: '파일 쓰기', write_to_file: '파일 쓰기', replace_file_content: '파일 고치기',
  edit_file: '파일 고치기', list_dir: '폴더 보기', list_directory: '폴더 보기', find_by_name: '파일 찾기', grep_search: '내용 찾기',
  view_file: '파일 읽기', run_command: '명령 실행' };
function activity(file, ws) {
  var out = [];
  var prefix = ws ? ws.replace(/[\\/]+$/, '') : '';
  readText(file, 400000).split('\n').filter(Boolean).slice(-40).forEach(function (ln) {
    var j; try { j = JSON.parse(ln); } catch (e) { return; }
    var at = Date.parse(j.created_at) || 0;
    if (j.type === 'PLANNER_RESPONSE') {
      if (j.thinking) out.push({ at: at, kind: 'think', text: short(j.thinking, 220) });
      if (j.content) out.push({ at: at, kind: 'say', text: short(j.content, 300) });
      (j.tool_calls || []).forEach(function (t) {
        var a = t.args || {};
        var target = String(a.Path || a.TargetFile || a.AbsolutePath || a.DirectoryPath || a.SearchPath || a.CommandLine || '').replace(/^"|"$/g, '');
        if (prefix && target.toLowerCase().indexOf(prefix.toLowerCase()) === 0) target = target.slice(prefix.length).replace(/^[\\/]/, '');
        out.push({ at: at, kind: 'tool', text: (TOOL_KO[t.name] || t.name) + (target ? ' · ' + target : '') });
      });
    }
  });
  return out.slice(-15).reverse();
}
/* 이 센터가 돌리는 Gemini 작업의 활동만 보여 준다. 다른 곳(다른 센터, 터미널)에서 돌린 agy 기록이
   더 최근일 수 있으므로, 작업이 시작된 뒤에 바뀌었고 작업 폴더 경로가 들어 있는 기록만 고른다 */
function transcriptOf(dir) { return path.join(BRAIN_DIR, dir, '.system_generated', 'logs', 'transcript.jsonl'); }
function mentions(text, ws) {
  if (!ws) return false;
  var t = text.toLowerCase();
  return [ws, ws.replace(/\\/g, '/'), ws.replace(/\\/g, '\\\\')].some(function (p) { return t.indexOf(p.toLowerCase()) >= 0; });
}
function brainFor(job) {
  if (!job || job.agent !== 'gemini' || !job.started) return null;
  var dirs = list(BRAIN_DIR).filter(function (d) { return d.dir && d.mtime >= job.started - 5000; })
    .sort(function (a, b) { return b.mtime - a.mtime; }).slice(0, 5);
  for (var i = 0; i < dirs.length; i++) {
    var file = transcriptOf(dirs[i].name);
    if (!mentions(readText(file, 400000), job.workspace)) continue;
    return { id: dirs[i].name, mtime: dirs[i].mtime, feed: activity(file, job.workspace) };
  }
  return null;
}

/* ---------------- 프로젝트 작업 기록 (.collab/history.jsonl) ---------------- */
var HISTORY_REL = '.collab/history.jsonl';
var HISTORY_MAX_BYTES = 2 * 1024 * 1024;
var HISTORY_REPLY_MAX = 40000;
var historyCache = { ws: '', limit: 0, size: -1, mtime: -1, list: [] };

function historyFile(ws) {
  return path.join(ws, '.collab', 'history.jsonl');
}
function historyRecord(job) {
  var rec = Object.assign({ v: 1 }, publicJob(job));
  if (typeof rec.reply === 'string' && rec.reply.length > HISTORY_REPLY_MAX) {
    rec.reply = rec.reply.slice(0, HISTORY_REPLY_MAX) + '…(생략)';
  }
  return rec;
}
function appendHistory(ws, job) {
  if (!ws) return;
  try {
    var file = historyFile(ws);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    appendJsonl(file, historyRecord(job));
    if (sameWorkspace(historyCache.ws, ws)) historyCache.size = -1;
  } catch (e) {}
}
function readTailUtf8(file, maxBytes) {
  var fd;
  try {
    var st = fs.statSync(file);
    if (!st.isFile() || st.size === 0) return '';
    if (st.size <= maxBytes) return fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '');
    var buf = Buffer.alloc(maxBytes);
    fd = fs.openSync(file, 'r');
    var total = 0;
    while (total < maxBytes) {
      var n = fs.readSync(fd, buf, total, maxBytes - total, st.size - maxBytes + total);
      if (n <= 0) break;
      total += n;
    }
    var text = buf.toString('utf8', 0, total);
    var nl = text.indexOf('\n');
    return nl >= 0 ? text.slice(nl + 1) : '';
  } catch (e) {
    return '';
  } finally {
    if (fd !== undefined) { try { fs.closeSync(fd); } catch (e) {} }
  }
}
function readHistory(ws, limit) {
  if (!ws) return [];
  var max = (typeof limit === 'number' && limit > 0) ? Math.floor(limit) : 200;
  var text = readTailUtf8(historyFile(ws), HISTORY_MAX_BYTES);
  if (!text) return [];
  var lines = text.split(/\r?\n/);
  var out = [];
  for (var i = lines.length - 1; i >= 0 && out.length < max; i--) {
    var line = lines[i].trim();
    if (!line) continue;
    try {
      var obj = JSON.parse(line);
      if (obj && typeof obj === 'object' && !Array.isArray(obj)) out.push(obj);
    } catch (e) {}
  }
  out.reverse();
  return out;
}
function readHistoryCached(ws, limit) {
  if (!ws) return [];
  var max = (typeof limit === 'number' && limit > 0) ? Math.floor(limit) : 200;
  var file = historyFile(ws);
  var st;
  try { st = fs.statSync(file); } catch (e) {
    if (sameWorkspace(historyCache.ws, ws)) historyCache = { ws: '', limit: 0, size: -1, mtime: -1, list: [] };
    return [];
  }
  if (!st.isFile()) return [];
  if (sameWorkspace(historyCache.ws, ws) && historyCache.limit === max && historyCache.size === st.size && historyCache.mtime === st.mtimeMs) {
    return historyCache.list;
  }
  var items = readHistory(ws, max);
  historyCache = { ws: ws, limit: max, size: st.size, mtime: st.mtimeMs, list: items };
  return items;
}
/* 예전 기록에는 thread가 없으므로 parent를 따라 올라가 묶음을 찾는다 */
function threadIdIn(j, byId) {
  if (j.thread) return j.thread;
  var cur = j, guard = 0;
  while (cur && cur.parent && byId[cur.parent] && guard++ < 20) cur = byId[cur.parent];
  return (cur && cur.id) || j.id || '';
}
function historySummary(list) {
  if (!Array.isArray(list) || !list.length) return null;
  var sorted = list.slice().sort(function (a, b) { return (a.at || 0) - (b.at || 0); });
  var byId = {};
  sorted.forEach(function (j) { if (j && j.id) byId[j.id] = j; });
  var threads = {};
  var order = [];
  sorted.forEach(function (j) {
    var tid = threadIdIn(j, byId);
    if (!threads[tid]) {
      threads[tid] = [];
      order.push(tid);
    }
    threads[tid].push(j);
  });
  var lastTid = threadIdIn(sorted[sorted.length - 1], byId);
  var tJobs = threads[lastTid] || [];
  var root = tJobs.filter(function (j) { return j.from === 'user'; })[0] || tJobs[0];
  var lastJob = tJobs[tJobs.length - 1];
  var lastReview = null;
  for (var i = tJobs.length - 1; i >= 0; i--) {
    if (tJobs[i].phase === 'review') { lastReview = tJobs[i]; break; }
  }
  return {
    count: order.length,
    last: {
      prompt: (root && root.prompt) || '',
      verdict: lastReview ? (lastReview.verdict || '') : '',
      status: (lastJob && lastJob.status) || '',
      at: (lastJob && (lastJob.ended || lastJob.at)) || 0
    },
    since: sorted[0].at || 0
  };
}
function gitignoreCovers(ws) {
  if (!ws) return null;
  try {
    if (!fs.existsSync(path.join(ws, '.git'))) return null;
  } catch (e) {
    return null;
  }
  var text;
  try {
    text = fs.readFileSync(path.join(ws, '.gitignore'), 'utf8').replace(/^\uFEFF/, '');
  } catch (e) {
    return false;
  }
  var lines = text.split(/\r?\n/);
  for (var i = 0; i < lines.length; i++) {
    var l = lines[i].trim();
    if (!l || l[0] === '#') continue;
    if (/^\/?\.collab(\/(\*{1,2}|history\.jsonl)?)?$/.test(l)) return true;
  }
  return false;
}
function isPastJob(j) {
  if (!j) return false;
  if (j.status === 'queued' || j.status === 'running') return false;
  var t = j.ended || j.at || 0;
  return t < sessionStartedAt;
}
function workspaceJobs(ws) {
  var hist = ws ? readHistoryCached(ws, 200) : [];
  var byId = {};
  hist.forEach(function (j) { if (j && j.id) byId[j.id] = j; });
  jobs.forEach(function (j) {
    if (j && j.id && sameWorkspace(j.workspace, ws)) byId[j.id] = j;
  });
  return Object.keys(byId).map(function (id) { return byId[id]; })
    .sort(function (a, b) { return (a.at || 0) - (b.at || 0); });
}
function onWorkspaceChanged() {
  sessionStartedAt = Date.now();
  clearSessions('all');
  if (queue.length) {
    var cancelled = queue.splice(0, queue.length);
    var now = Date.now();
    cancelled.forEach(function (q) {
      q.status = 'stopped';
      q.error = '작업 폴더가 바뀌어 취소됨';
      q.ended = now;
      if (!running || running.thread !== q.thread) delete threadRoles[q.thread];
      try { appendJsonl(FILES.jobs, q); } catch (e) {}
      if (q.workspace) appendHistory(q.workspace, q);
    });
  }
}

/* ---------------- 상태 ---------------- */
function publicJob(j) {
  return { id: j.id, at: j.at, prompt: j.prompt, target: j.target, scope: j.scope || (j.target === 'auto' ? 'collab' : 'solo'), prefer: j.prefer, cont: j.cont, parent: j.parent, thread: j.thread || j.id,
    depth: j.depth, from: j.from, status: j.status,
    role: j.role || '', phase: j.phase || '', round: j.round || 0, verdict: j.verdict || '',
    agent: j.agent, model: j.model || '', reason: j.reason, reply: j.reply, error: j.error,
    weighted: j.weighted, cost: j.cost, files: j.files || [], started: j.started, ended: j.ended, handoff: j.handoff };
}
function thread(id) {
  var ws = workspaceOf();
  var pool = workspaceJobs(ws);
  var byId = {};
  pool.forEach(function (x) { byId[x.id] = x; });
  if (!byId[id]) {
    jobs.forEach(function (x) { if (!byId[x.id]) { byId[x.id] = x; pool.push(x); } });
  }
  var root = threadIdIn(byId[id] || { id: id }, byId);
  return pool.filter(function (j) { return threadIdIn(j, byId) === root; })
    .sort(function (a, b) { return (a.at || 0) - (b.at || 0); })
    .map(function (j) { var p = publicJob(j); p.thread = root; p.past = isPastJob(j); return p; });
}
function state() {
  var settings = loadSettings();
  var ws = workspaceOf(settings);
  var u = todayUsage();
  var w = widgetUsage();
  var gr = geminiRunning();
  var wsJobs = workspaceJobs(ws);
  var wsById = {};
  wsJobs.forEach(function (j) { if (j && j.id) wsById[j.id] = j; });
  var pastJobs = wsJobs.filter(isPastJob);
  return {
    version: VERSION,
    engineBuild: ENGINE_BUILD,
    now: Date.now(),
    settings: settings,
    workspace: { path: ws, name: ws ? path.basename(ws) : '', ok: !!ws },
    history: ws ? {
      summary: historySummary(pastJobs),
      file: HISTORY_REL,
      gitignored: gitignoreCovers(ws)
    } : null,
    usage: w,
    // 위젯 설정에서 켠 AI만, 위젯과 같은 순서로. supported=false면 상태·사용량만 보여 주고 일을 줄 수 없다
    agents: enabledAgents().map(function (a) {
      var own = !!(running && running.agent === a);
      // busy: this center's job. external: agy runs started elsewhere (another center, tools/gemini.sh, a terminal)
      return { id: a, name: NAME[a], supported: canRun(a), bin: !!BIN[a], model: settings.models[a] || '', problem: problemOf(a),
        busy: own, external: a === 'gemini' && !own && gr > 0,
        today: u[a], headroom: w[a].headroom,
        canContinue: !!(agentState[a].soloSession || agentState[a].collabSession),
        canContinueSolo: !!agentState[a].soloSession,
        canContinueCollab: !!agentState[a].collabSession };
    }),
    next: pickAgent(settings.mode === 'auto' ? 'auto' : settings.mode),
    roles: settings.mode === 'auto' ? pickRoles(usageInput(w, u), lastAuto, availabilityMap()) : null,
    running: running ? publicJob(running) : null,
    queue: queue.map(publicJob),
    jobs: wsJobs.slice(-120).map(function (j) { var p = publicJob(j); p.thread = threadIdIn(j, wsById); p.past = isPastJob(j); return p; }),
    gemini: { running: gr, brain: brainFor(running) }
  };
}

/* ---------------- HTTP ---------------- */
var HOSTS = ['127.0.0.1:' + PORT, 'localhost:' + PORT];
var ORIGINS = HOSTS.map(function (h) { return 'http://' + h; });
var PAGE_FILE = path.join(__dirname, 'page.html');
var JSON_T = 'application/json; charset=utf-8';

function send(res, code, type, body, extra) {
  var h = Object.assign({ 'Content-Type': type, 'Cache-Control': 'no-store', 'X-Content-Type-Options': 'nosniff', 'Referrer-Policy': 'no-referrer' }, extra || {});
  res.writeHead(code, h); res.end(body);
}
function sendJson(res, code, obj) { send(res, code, JSON_T, JSON.stringify(obj)); }
function readBody(req, cb) {
  var size = 0, chunks = [], done = false;
  req.on('data', function (c) { size += c.length; if (size > 100000) { done = true; req.destroy(); return; } chunks.push(c); });
  req.on('end', function () { if (done) return; try { cb(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}')); } catch (e) { cb(null); } });
}

var server = http.createServer(function (req, res) {
  if (HOSTS.indexOf(String(req.headers.host || '')) < 0) return send(res, 421, 'text/plain; charset=utf-8', '잘못된 Host');
  var u = new URL(req.url, 'http://127.0.0.1');

  if (req.method === 'POST') {
    var origin = req.headers.origin;
    if (req.headers['x-collab-token'] !== TOKEN || (origin && ORIGINS.indexOf(origin) < 0)) return send(res, 403, 'text/plain; charset=utf-8', '권한 없음');
    if (u.pathname === '/api/ask') {
      return readBody(req, function (b) {
        var prompt = b && typeof b.prompt === 'string' ? b.prompt.trim() : '';
        if (!prompt || prompt.length > 20000) return sendJson(res, 400, { error: '요청 내용이 비었거나 너무 깁니다' });
        var mode = loadSettings().mode;
        var target = b.target === undefined || b.target === null || b.target === '' ? mode : b.target;   // 보낼 때 고르지 않으면 설정의 방식을 따른다
        var soloAuto = target === 'solo-auto';
        if (soloAuto) {
          if (!enabledAgents().some(canRun)) {
            return sendJson(res, 400, { error: '협업을 실행할 수 있는 AI(Claude·Gemini)가 위젯 설정에서 꺼져 있어요' });
          }
          var sj = newJob({ prompt: prompt, target: 'auto', scope: 'solo', soloAuto: true, cont: !!b.cont });
          return sendJson(res, 200, { id: sj.id });
        }
        if (target !== 'auto') {
          var targetError = agentRequestError(target, 'target');
          if (targetError) return sendJson(res, 400, { error: targetError });
        }
        /* 실행 가능한 AI가 모두 꺼져 있으면 pickRoles 폴백이 꺼둔 AI를 실행하지 않게 막는다 */
        if (target === 'auto' && !enabledAgents().some(canRun)) {
          return sendJson(res, 400, { error: '협업을 실행할 수 있는 AI(Claude·Gemini)가 위젯 설정에서 꺼져 있어요' });
        }
        var worker = '';   // 협업에서 작업자 지정(없으면 자동)
        if (target === 'auto' && b.worker && b.worker !== 'auto') {
          var workerError = agentRequestError(b.worker, 'worker');
          if (workerError) return sendJson(res, 400, { error: workerError });
          worker = b.worker;
        }
        var j = newJob({ prompt: prompt, target: target, cont: !!b.cont, worker: worker });
        sendJson(res, 200, { id: j.id });
      });
    }
    if (u.pathname === '/api/settings') {
      return readBody(req, function (b) {
        var prevWs = workspaceOf();
        var v = validateSettings(b);
        if (v.error) return sendJson(res, 400, { error: v.error });
        writeJsonAtomic(FILES.settings, v.settings);
        var nextWs = workspaceOf(v.settings);
        if (!sameWorkspace(prevWs, nextWs)) onWorkspaceChanged();
        sendJson(res, 200, v.settings);
      });
    }
    if (u.pathname === '/api/stop') return sendJson(res, 200, { stopped: stopRunning() });
    if (u.pathname === '/api/shutdown') {
      // 위젯의 "끄기". 강제 종료(taskkill /F)는 종료 처리를 건너뛰어 connection.json이 남으므로 이 길로 끈다
      sendJson(res, 200, { ok: true });
      stopRunning();
      return setTimeout(function () { server.close(); process.exit(0); }, 100);
    }
    if (u.pathname === '/api/clear-problem') {
      refreshBins();
      AGENT_DEFS.forEach(function (d) { setProblem(d.id, baseProblem(d.id)); });
      return sendJson(res, 200, { ok: true });
    }
    if (u.pathname === '/api/new-session') {
      return readBody(req, function (b) {
        var scope = b && (b.scope === 'solo' || b.scope === 'collab' || b.scope === 'all') ? b.scope : 'all';
        var agent = b && typeof b.agent === 'string' && b.agent ? b.agent : 'all';
        clearSessions(scope, agent);
        sendJson(res, 200, { ok: true });
      });
    }
    return send(res, 404, 'text/plain; charset=utf-8', '없음');
  }

  if (u.pathname === '/api/state') return sendJson(res, 200, state());
  if (u.pathname === '/api/settings') return sendJson(res, 200, loadSettings());
  if (u.pathname === '/api/models') {
    return geminiModels(function (gm, err) { sendJson(res, 200, { claude: CLAUDE_MODELS, codex: CODEX_MODELS, gemini: gm, error: err }); });
  }
  var tm = /^\/api\/thread\/([A-Za-z0-9]{1,40})$/.exec(u.pathname);
  if (tm) return sendJson(res, 200, { id: tm[1], jobs: thread(tm[1]) });
  if (u.pathname === '/') {
    var html = readText(PAGE_FILE).replace('__COLLAB_TOKEN__', TOKEN);
    return send(res, 200, 'text/html; charset=utf-8', html, { 'X-Frame-Options': 'DENY',
      'Content-Security-Policy': "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'" });
  }
  send(res, 404, 'text/plain; charset=utf-8', '없음');
});

/* ---------------- 연결 정보 (위젯이 읽는다) ---------------- */
function writeConnection() {
  writeJsonAtomic(FILES.connection, { version: VERSION, port: PORT, token: TOKEN, pid: process.pid, startedAt: Date.now() });
}
function removeConnection() {
  // 다른 엔진이 이미 덮어썼다면 지우지 않는다
  var c = readJson(FILES.connection);
  if (c && c.pid === process.pid) { try { fs.unlinkSync(FILES.connection); } catch (e) {} }
}
if (require.main === module) {
  process.on('exit', removeConnection);
  ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK'].forEach(function (sig) {
    try { process.on(sig, function () { stopRunning(); process.exit(0); }); } catch (e) {}
  });

  server.on('error', function (e) {
    if (e.code === 'EADDRINUSE') console.error('포트 ' + PORT + '을 이미 쓰고 있어요. 협업 센터가 이미 켜져 있는지 확인하세요 (COLLAB_PORT로 바꿀 수 있어요).');
    else console.error(e);
    process.exit(1);
  });
  server.listen(PORT, '127.0.0.1', function () {
    writeConnection();
    var s = loadSettings();
    console.log('협업 센터: http://127.0.0.1:' + PORT + '  (끄려면 Ctrl+C)');
    console.log('작업 폴더: ' + (workspaceOf(s) || '없음 — 위젯이나 settings.json에서 골라 주세요'));
    console.log('Claude: ' + (BIN.claude || '없음') + (s.models.claude ? ' (모델 ' + s.models.claude + ')' : ''));
    console.log('Gemini: ' + (BIN.gemini || '없음') + ' (모델 ' + s.models.gemini + ')');
    console.log('기록: ' + DATA_DIR);
  });
}

module.exports = {
  AGENT_DEFS: AGENT_DEFS,
  enabledFrom: enabledFrom,
  fnv1a: fnv1a,
  pickRoles: pickRoles,
  parseResult: parseResult,
  isSessionError: isSessionError,
  preamble: preamble,
  parseVerdict: parseVerdict,
  parseHandoff: parseHandoff,
  normalizeHandoffTarget: normalizeHandoffTarget,
  sessionIdForJob: sessionIdForJob,
  saveAgentSession: saveAgentSession,
  clearSessions: clearSessions,
  snapshotFiles: snapshotFiles,
  changedSince: changedSince,
  readHistory: readHistory,
  historySummary: historySummary,
  gitignoreCovers: gitignoreCovers,
  appendHistory: appendHistory,
  historyRecord: historyRecord
};
