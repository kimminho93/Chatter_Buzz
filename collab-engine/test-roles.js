#!/usr/bin/env node
/*
 * collab-engine/test-roles.js — 지시자/작업자 역할 배정(pickRoles)과 판정 파싱(parseVerdict) 단위 테스트
 *
 *   node collab-engine/test-roles.js
 */
'use strict';
var fs = require('fs');
var os = require('os');
var path = require('path');

var DATA = fs.mkdtempSync(path.join(os.tmpdir(), 'collab-roles-test-'));
process.env.COLLAB_DATA_DIR = DATA;

var engine = require('./server.js');
var pickRoles = engine.pickRoles;
var parseVerdict = engine.parseVerdict;
var parseHandoff = engine.parseHandoff;
var snapshotFiles = engine.snapshotFiles;
var changedSince = engine.changedSince;
var readHistory = engine.readHistory;
var historySummary = engine.historySummary;
var gitignoreCovers = engine.gitignoreCovers;
var appendHistory = engine.appendHistory;

var failures = 0;
function ok(cond, msg) {
  console.log((cond ? '  ok   ' : '  FAIL ') + msg);
  if (!cond) failures++;
}

var BOTH = { claude: true, gemini: true };

console.log('모듈 불러오기');
ok(!fs.existsSync(path.join(DATA, 'connection.json')), 'require 시 서버를 띄우지 않고 connection.json도 만들지 않는다');
ok(typeof pickRoles === 'function' && typeof parseVerdict === 'function' && typeof parseHandoff === 'function' && typeof snapshotFiles === 'function' && typeof changedSince === 'function' && typeof readHistory === 'function' && typeof historySummary === 'function' && typeof gitignoreCovers === 'function' && typeof appendHistory === 'function', '역할·파일·기록 함수가 모두 내보내진다');

console.log('pickRoles — 여유 비교');
var r1 = pickRoles({ fresh: true, claude: { headroom: 59 }, gemini: { headroom: 68 } }, '', BOTH);
ok(r1.worker === 'gemini' && r1.director === 'claude' && r1.solo === false, 'Gemini 여유가 더 많으면 Gemini 작업, Claude 지시');
ok(typeof r1.reason === 'string' && r1.reason.indexOf('Gemini가 작업, Claude가 지시') >= 0, 'reason에 한국어 역할 설명이 들어 있다');

var r2 = pickRoles({ fresh: true, claude: { headroom: 80 }, gemini: { headroom: 40 } }, '', BOTH);
ok(r2.worker === 'claude' && r2.director === 'gemini' && r2.solo === false, 'Claude 여유가 더 많으면 Claude 작업, Gemini 지시');

console.log('pickRoles — 사용자가 작업자 지정');
var USAGE_G = { fresh: true, claude: { headroom: 20 }, gemini: { headroom: 90 } };
var p1 = pickRoles(USAGE_G, 'gemini', BOTH, 'claude');
ok(p1.worker === 'claude' && p1.director === 'gemini' && !p1.solo && p1.pinned, '여유와 상관없이 지정한 Claude가 작업, Gemini가 지시');
var p2 = pickRoles(USAGE_G, '', { claude: true, gemini: false }, 'claude');
ok(p2.worker === 'claude' && p2.solo && p2.pinned, '상대가 사용 불가면 지정한 쪽 단독');
var p3 = pickRoles(USAGE_G, '', { claude: false, gemini: true }, 'claude');
ok(p3.worker === 'gemini' && !p3.pinned && /지정한 Claude 사용 불가/.test(p3.reason), '지정한 쪽이 사용 불가면 자동 배정으로 돌아가고 이유에 적는다');
var p4 = pickRoles(USAGE_G, '', BOTH, 'codex');
ok(p4.worker === 'gemini' && !p4.pinned, '모르는 지정값은 무시하고 자동 배정');

console.log('pickRoles — 흔들림 방지 (10%p)');
var r3 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 69 } }, 'claude', BOTH);
ok(r3.worker === 'claude' && r3.director === 'gemini' && r3.solo === false, '차이 9%p(<10%p)이면 lastWorker(claude)를 유지한다');

var r4 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 70 } }, 'claude', BOTH);
ok(r4.worker === 'gemini' && r4.director === 'claude' && r4.solo === false, '차이 10%p(>=10%p)이면 여유 많은 쪽(gemini)으로 바뀐다');

var r5 = pickRoles({ fresh: true, claude: { headroom: 69 }, gemini: { headroom: 60 } }, 'gemini', BOTH);
ok(r5.worker === 'gemini' && r5.director === 'claude' && r5.solo === false, '차이 9%p(<10%p)이면 lastWorker(gemini)를 유지한다');

var r6 = pickRoles({ fresh: true, claude: { headroom: 75 }, gemini: { headroom: 60 } }, 'gemini', BOTH);
ok(r6.worker === 'claude' && r6.director === 'gemini' && r6.solo === false, '차이 15%p(>=10%p)이면 여유 많은 쪽(claude)으로 바뀐다');

var r7 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 65 } }, '', BOTH);
ok(r7.worker === 'gemini' && r7.director === 'claude' && r7.solo === false, 'lastWorker가 없으면 차이가 작아도 여유 많은 쪽이 작업자');

console.log('pickRoles — 위젯 사용량 없음/오래됨 → 오늘 토큰 기준');
var r8 = pickRoles({ fresh: false, claude: { headroom: 10 }, gemini: { headroom: 90 }, today: { claude: { tokens: 1000 }, gemini: { tokens: 5000 } } }, '', BOTH);
ok(r8.worker === 'claude' && r8.director === 'gemini' && r8.solo === false, 'fresh=false면 오늘 토큰 적은 Claude가 작업자');

var r9 = pickRoles({ fresh: false, claude: { headroom: null }, gemini: { headroom: null }, today: { claude: { tokens: 9000 }, gemini: { tokens: 2000 } } }, '', BOTH);
ok(r9.worker === 'gemini' && r9.director === 'claude' && r9.solo === false, 'fresh=false면 오늘 토큰 적은 Gemini가 작업자');

var r10 = pickRoles({ fresh: true, claude: { headroom: null }, gemini: { headroom: 80 }, today: { claude: { tokens: 500 }, gemini: { tokens: 3000 } } }, '', BOTH);
ok(r10.worker === 'claude' && r10.director === 'gemini' && r10.solo === false, '한쪽 headroom이 null이면 오늘 토큰 적은 쪽이 작업자');

console.log('pickRoles — 한쪽 사용 불가 또는 여유 < 15 → solo');
var r11 = pickRoles({ fresh: true, claude: { headroom: 90 }, gemini: { headroom: 50 } }, '', { claude: false, gemini: true });
ok(r11.solo === true && r11.director === null && r11.worker === 'gemini', 'Claude 사용 불가면 Gemini 단독(solo)');

var r12 = pickRoles({ fresh: true, claude: { headroom: 50 }, gemini: { headroom: 90 } }, '', { claude: true, gemini: false });
ok(r12.solo === true && r12.director === null && r12.worker === 'claude', 'Gemini 사용 불가면 Claude 단독(solo)');

var r13 = pickRoles({ fresh: true, claude: { headroom: 12 }, gemini: { headroom: 60 } }, 'claude', BOTH);
ok(r13.solo === true && r13.director === null && r13.worker === 'gemini', 'Claude 여유가 15% 미만(12%)이면 Gemini 단독(solo)');

var r14 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 0 } }, 'gemini', BOTH);
ok(r14.solo === true && r14.director === null && r14.worker === 'claude', 'Gemini 여유가 15% 미만(0%)이면 Claude 단독(solo)');

var r15 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 15 } }, '', BOTH);
ok(r15.solo === false && r15.worker === 'claude' && r15.director === 'gemini', '여유가 정확히 15%면 solo가 아니라 협업한다');

var r16 = pickRoles({ fresh: true, claude: { headroom: 10 }, gemini: { headroom: 12 } }, '', BOTH);
ok(r16.solo === true && r16.director === null && r16.worker === 'gemini', '둘 다 여유 15% 미만이면 solo로 폴백한다');

var r17 = pickRoles({ fresh: true, claude: { headroom: 50 }, gemini: { headroom: 50 } }, '', { claude: false, gemini: false });
ok(r17.solo === true && r17.director === null && r17.worker === 'gemini', '둘 다 사용 불가면 solo로 폴백한다');

console.log('pickRoles — 3인(Claude·Codex·Gemini) 배정');
var THREE = { claude: true, codex: true, gemini: true };
var t1 = pickRoles({ fresh: true, claude: { headroom: 30 }, codex: { headroom: 85 }, gemini: { headroom: 60 } }, '', THREE);
ok(t1.solo === false && t1.worker === 'codex' && t1.director === 'gemini', '3인 중 여유 1등(Codex)이 작업, 2등(Gemini)이 지시');
var t2 = pickRoles({ fresh: true, claude: { headroom: 30 }, codex: { headroom: 85 }, gemini: { headroom: 60 } }, '', THREE, 'claude');
ok(t2.solo === false && t2.worker === 'claude' && t2.director === 'codex' && t2.pinned, '3인 중 Claude 작업 지정 시 남은 AI 중 가장 여유 많은 Codex가 지시');

console.log('parseVerdict');
ok(parseVerdict('잘 수정됐습니다.\n판정: 통과') === 'pass', '마지막 줄 "판정: 통과" → pass');
ok(parseVerdict('변수명이 다릅니다.\n판정: 수정 필요') === 'revise', '마지막 줄 "판정: 수정 필요" → revise');
ok(parseVerdict('판정 줄이 없는 일반 응답입니다.') === '', '판정 줄이 없으면 빈 문자열');
ok(parseVerdict('') === '' && parseVerdict(null) === '', '빈 값이나 null은 빈 문자열');
ok(parseVerdict('검토 완료\n  `판정: 통과`  \n') === 'pass', '앞뒤 공백과 백틱이 있어도 pass로 인식한다');
ok(parseVerdict('고쳐 주세요\n  `판정: 수정 필요`  ') === 'revise', '앞뒤 공백과 백틱이 있어도 revise로 인식한다');
ok(parseVerdict('검토 완료\n**판정: 통과**') === 'pass', '마크다운 굵게(**)가 있어도 pass로 인식한다');
ok(parseVerdict('고쳐 주세요\n판정: 수정필요') === 'revise', '"수정필요" 띄어쓰기 없어도 revise로 인식한다');
ok(parseVerdict('판정: 통과\n뒤에 추가 설명이 붙은 줄') === '', '마지막 줄이 아니면 판정으로 보지 않는다');

console.log('parseHandoff 호환');
var hm = parseHandoff('작업 완료\n@gemini: 테스트 파일 작성');
ok(!!hm && hm[1] === 'gemini', 'parseHandoff가 계속 동작한다');

console.log('snapshotFiles / changedSince');
var WS = fs.mkdtempSync(path.join(os.tmpdir(), 'collab-files-test-'));
try {
  fs.writeFileSync(path.join(WS, 'a.js'), 'console.log(1);\n');
  fs.writeFileSync(path.join(WS, 'b.js'), 'console.log(2);\n');
  fs.mkdirSync(path.join(WS, 'sub'));

  var snap1 = snapshotFiles(WS, ['a.js', 'b.js', 'missing.js', 'sub']);
  ok(snap1['missing.js'] === 'missing', '없는 파일은 스냅샷에 missing으로 저장된다');
  ok(!('sub' in snap1), '폴더처럼 읽을 수 없는 항목은 조용히 건너뛴다');
  ok(changedSince(WS, snap1).length === 0, '바뀐 내용이 없으면 빈 배열을 돌려준다');

  fs.writeFileSync(path.join(WS, 'a.js'), 'console.log(1 + 1);\n');
  fs.writeFileSync(path.join(WS, 'b.js'), 'console.log(2);\n');
  var diff1 = changedSince(WS, snap1);
  ok(diff1.length === 1 && diff1[0] === 'a.js', '내용이 바뀐 파일만 changed로 잡히고 같은 내용으로 다시 쓴 파일은 안 잡힌다');

  var snap2 = snapshotFiles(WS, ['a.js', 'b.js', 'missing.js']);
  fs.unlinkSync(path.join(WS, 'b.js'));
  fs.writeFileSync(path.join(WS, 'missing.js'), 'created\n');
  var diff2 = changedSince(WS, snap2);
  ok(diff2.indexOf('b.js') >= 0 && diff2.indexOf('missing.js') >= 0 && diff2.indexOf('a.js') < 0 && diff2.length === 2, '파일이 지워지거나 새로 생겨도 changed로 잡힌다');
} finally {
  fs.rmSync(WS, { recursive: true, force: true });
}

console.log('readHistory / historySummary / appendHistory');
var HIST_WS = fs.mkdtempSync(path.join(os.tmpdir(), 'collab-history-test-'));
try {
  ok(readHistory(HIST_WS).length === 0, '기록 파일이 없으면 빈 배열을 돌려준다');
  ok(historySummary([]) === null, '빈 기록의 historySummary는 null이다');

  var longReply = new Array(40051).join('a');
  appendHistory(HIST_WS, {
    id: 'j1', at: 1000, ended: 1200, thread: 't1', from: 'user',
    prompt: '첫 번째 요청', target: 'auto', status: 'done', phase: 'work',
    agent: 'gemini', reply: longReply, workspace: HIST_WS, files: []
  });
  appendHistory(HIST_WS, {
    id: 'j2', at: 2000, ended: 2100, thread: 't2', from: 'user',
    prompt: '두 번째 사용자 요청', target: 'auto', status: 'done', role: 'director', phase: 'plan',
    agent: 'claude', reply: '계획입니다', workspace: HIST_WS, files: []
  });
  appendHistory(HIST_WS, {
    id: 'j3', at: 2200, ended: 2400, thread: 't2', parent: 'j2', from: 'claude',
    prompt: '두 번째 사용자 요청', target: 'auto', status: 'done', role: 'worker', phase: 'work',
    agent: 'gemini', reply: '작업했습니다', workspace: HIST_WS, files: ['a.js']
  });
  appendHistory(HIST_WS, {
    id: 'j4', at: 2500, ended: 2700, thread: 't2', parent: 'j3', from: 'gemini',
    prompt: '두 번째 사용자 요청', target: 'auto', status: 'done', role: 'director', phase: 'review', verdict: 'pass',
    agent: 'claude', reply: '잘 됐습니다.\n판정: 통과', workspace: HIST_WS, files: []
  });

  var hist = readHistory(HIST_WS);
  ok(hist.length === 4, '기록 4줄을 순서대로 읽는다');
  ok(hist[0].v === 1 && !('workspace' in hist[0]), '기록에 v:1이 들어가고 workspace 경로는 저장하지 않는다');
  ok(hist[0].reply.length === 40005 && hist[0].reply.slice(-5) === '…(생략)', '40000자가 넘는 reply는 잘라서 …(생략)을 붙인다');

  var hist3 = readHistory(HIST_WS, 3);
  ok(hist3.length === 3 && hist3[0].id === 'j2' && hist3[2].id === 'j4', 'limit=3이면 끝에서 최근 3개만 돌려준다');

  var histPath = path.join(HIST_WS, '.collab', 'history.jsonl');
  fs.appendFileSync(histPath, '{broken json line\nnot-json\n');
  var histWithBroken = readHistory(HIST_WS);
  ok(histWithBroken.length === 4, '깨진 줄이 섞여 있어도 건너뛰고 정상 기록만 읽는다');

  var sum = historySummary(histWithBroken);
  ok(sum && sum.count === 2, 'historySummary는 서로 다른 thread 수(2)를 센다');
  ok(sum && sum.last && sum.last.prompt === '두 번째 사용자 요청', 'last.prompt는 두 번째 thread의 사용자 요청이다');
  ok(sum && sum.last && sum.last.verdict === 'pass' && sum.last.status === 'done', 'last.verdict는 pass, last.status는 done이다');
  ok(sum && sum.since === 1000 && sum.last.at === 2700, 'since는 첫 job의 at, last.at는 마지막 job의 종료 시각이다');
} finally {
  fs.rmSync(HIST_WS, { recursive: true, force: true });
}

console.log('gitignoreCovers');
var GI_WS = fs.mkdtempSync(path.join(os.tmpdir(), 'collab-gi-test-'));
try {
  ok(gitignoreCovers(GI_WS) === null, '.git 폴더가 없으면 null을 돌려준다');

  fs.mkdirSync(path.join(GI_WS, '.git'));
  ok(gitignoreCovers(GI_WS) === false, '.git이 있고 .gitignore가 없으면 false다');

  var giPath = path.join(GI_WS, '.gitignore');
  fs.writeFileSync(giPath, 'node_modules\n');
  ok(gitignoreCovers(GI_WS) === false, 'node_modules만 있으면 false다');

  fs.writeFileSync(giPath, '# .collab/\nnode_modules\n');
  ok(gitignoreCovers(GI_WS) === false, '주석 처리된 .collab/ 줄은 false다');

  fs.writeFileSync(giPath, 'node_modules\n.collab/\n');
  ok(gitignoreCovers(GI_WS) === true, '".collab/" 줄이 있으면 true다');

  fs.writeFileSync(giPath, '/.collab\n');
  ok(gitignoreCovers(GI_WS) === true, '"/.collab" 줄이 있으면 true다');

  fs.writeFileSync(giPath, '.collab\n');
  ok(gitignoreCovers(GI_WS) === true, '".collab" 줄이 있으면 true다');

  fs.writeFileSync(giPath, '/.collab/\n');
  ok(gitignoreCovers(GI_WS) === true, '"/.collab/" 줄이 있으면 true다');
} finally {
  fs.rmSync(GI_WS, { recursive: true, force: true });
}

fs.rmSync(DATA, { recursive: true, force: true });
if (failures) {
  console.log('\n실패 ' + failures + '개');
  process.exit(1);
}
console.log('\n모두 통과');
