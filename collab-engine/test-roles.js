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

var failures = 0;
function ok(cond, msg) {
  console.log((cond ? '  ok   ' : '  FAIL ') + msg);
  if (!cond) failures++;
}

var BOTH = { claude: true, gemini: true };

console.log('모듈 불러오기');
ok(!fs.existsSync(path.join(DATA, 'connection.json')), 'require 시 서버를 띄우지 않고 connection.json도 만들지 않는다');
ok(typeof pickRoles === 'function' && typeof parseVerdict === 'function' && typeof parseHandoff === 'function' && typeof snapshotFiles === 'function' && typeof changedSince === 'function', 'pickRoles, parseVerdict, parseHandoff, snapshotFiles, changedSince가 내보내진다');

console.log('pickRoles — 여유 비교');
var r1 = pickRoles({ fresh: true, claude: { headroom: 59 }, gemini: { headroom: 68 } }, '', BOTH);
ok(r1.worker === 'gemini' && r1.director === 'claude' && r1.solo === false, 'Gemini 여유가 더 많으면 Gemini 작업, Claude 지시');
ok(typeof r1.reason === 'string' && r1.reason.indexOf('Gemini가 작업, Claude가 지시') >= 0, 'reason에 한국어 역할 설명이 들어 있다');

var r2 = pickRoles({ fresh: true, claude: { headroom: 80 }, gemini: { headroom: 40 } }, '', BOTH);
ok(r2.worker === 'claude' && r2.director === 'gemini' && r2.solo === false, 'Claude 여유가 더 많으면 Claude 작업, Gemini 지시');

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

console.log('pickRoles — 한쪽 사용 불가 또는 여유 < 5 → solo');
var r11 = pickRoles({ fresh: true, claude: { headroom: 90 }, gemini: { headroom: 50 } }, '', { claude: false, gemini: true });
ok(r11.solo === true && r11.director === null && r11.worker === 'gemini', 'Claude 사용 불가면 Gemini 단독(solo)');

var r12 = pickRoles({ fresh: true, claude: { headroom: 50 }, gemini: { headroom: 90 } }, '', { claude: true, gemini: false });
ok(r12.solo === true && r12.director === null && r12.worker === 'claude', 'Gemini 사용 불가면 Claude 단독(solo)');

var r13 = pickRoles({ fresh: true, claude: { headroom: 4 }, gemini: { headroom: 60 } }, 'claude', BOTH);
ok(r13.solo === true && r13.director === null && r13.worker === 'gemini', 'Claude 여유가 5% 미만(4%)이면 Gemini 단독(solo)');

var r14 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 0 } }, 'gemini', BOTH);
ok(r14.solo === true && r14.director === null && r14.worker === 'claude', 'Gemini 여유가 5% 미만(0%)이면 Claude 단독(solo)');

var r15 = pickRoles({ fresh: true, claude: { headroom: 60 }, gemini: { headroom: 5 } }, '', BOTH);
ok(r15.solo === false && r15.worker === 'claude' && r15.director === 'gemini', '여유가 정확히 5%면 solo가 아니라 협업한다');

var r16 = pickRoles({ fresh: true, claude: { headroom: 2 }, gemini: { headroom: 3 } }, '', BOTH);
ok(r16.solo === true && r16.director === null && r16.worker === 'gemini', '둘 다 여유 5% 미만이면 solo로 폴백한다');

var r17 = pickRoles({ fresh: true, claude: { headroom: 50 }, gemini: { headroom: 50 } }, '', { claude: false, gemini: false });
ok(r17.solo === true && r17.director === null && r17.worker === 'gemini', '둘 다 사용 불가면 solo로 폴백한다');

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

fs.rmSync(DATA, { recursive: true, force: true });
if (failures) {
  console.log('\n실패 ' + failures + '개');
  process.exit(1);
}
console.log('\n모두 통과');
