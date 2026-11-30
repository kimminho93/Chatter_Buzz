#!/usr/bin/env node
/*
 * collab-engine/test-engine.js — 엔진 API 점검 (실제 Claude·Gemini는 부르지 않는다)
 *
 *   node collab-engine/test-engine.js
 *
 * 임시 기록 폴더와 다른 포트로 엔진을 띄워 연결 파일, 설정 API, 권한 검사, 작업 폴더 없음 처리,
 * 묶음(thread) 조회, 종료 시 연결 파일 삭제를 확인한다.
 */
'use strict';
var cp = require('child_process');
var fs = require('fs');
var os = require('os');
var path = require('path');
var http = require('http');

var PORT = 18787 + Math.floor(Math.random() * 1000);
var DATA = fs.mkdtempSync(path.join(os.tmpdir(), 'collab-test-'));
var WS = fs.mkdtempSync(path.join(os.tmpdir(), 'collab-ws-'));
var failures = 0;
function ok(cond, msg) { console.log((cond ? '  ok   ' : '  FAIL ') + msg); if (!cond) failures++; }

function req(method, p, body, headers) {
  return new Promise(function (resolve) {
    var data = body === undefined ? null : JSON.stringify(body);
    var h = Object.assign({ Host: '127.0.0.1:' + PORT }, headers || {});
    if (data) { h['Content-Type'] = 'application/json'; h['Content-Length'] = Buffer.byteLength(data); }
    var r = http.request({ host: '127.0.0.1', port: PORT, method: method, path: p, headers: h }, function (res) {
      var chunks = []; res.on('data', function (c) { chunks.push(c); });
      res.on('end', function () {
        var text = Buffer.concat(chunks).toString('utf8'), json = null;
        try { json = JSON.parse(text); } catch (e) {}
        resolve({ status: res.statusCode, json: json, text: text });
      });
    });
    r.on('error', function (e) { resolve({ status: 0, error: e }); });
    if (data) r.write(data);
    r.end();
  });
}
function wait(ms) { return new Promise(function (r) { setTimeout(r, ms); }); }

(async function main() {
  var env = Object.assign({}, process.env, { COLLAB_PORT: String(PORT), COLLAB_DATA_DIR: DATA, COLLAB_WORKSPACE: '' });
  var srv = cp.spawn(process.execPath, [path.join(__dirname, 'server.js')], { env: env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  var log = ''; srv.stdout.on('data', function (d) { log += d; }); srv.stderr.on('data', function (d) { log += d; });
  var conn = null;
  for (var i = 0; i < 50 && !conn; i++) { await wait(100); try { conn = JSON.parse(fs.readFileSync(path.join(DATA, 'connection.json'), 'utf8')); } catch (e) {} }

  console.log('연결 파일');
  ok(conn && conn.port === PORT && /^[0-9a-f]{32}$/.test(conn.token) && conn.pid === srv.pid, 'connection.json에 port, token, pid가 있다');
  var T = { 'X-Collab-Token': conn ? conn.token : '' };

  console.log('읽기');
  var st = await req('GET', '/api/state');
  ok(st.status === 200 && st.json && st.json.version === 1, '/api/state 응답');
  ok(st.json && st.json.workspace && st.json.workspace.ok === false, '작업 폴더가 없으면 workspace.ok=false');
  ok(st.json && st.json.usage && 'fresh' in st.json.usage && st.json.agents.length === 2, 'usage와 agents가 들어 있다');
  var s0 = await req('GET', '/api/settings');
  ok(s0.json && s0.json.mode === 'auto' && s0.json.models.gemini, '기본 설정: 자동, Gemini 모델 있음');
  ok((await req('GET', '/api/state', undefined, { Host: 'evil.example:' + PORT })).status === 421, '다른 Host는 거절');

  console.log('권한');
  ok((await req('POST', '/api/settings', { mode: 'claude' })).status === 403, '토큰 없이 설정 변경은 거절');
  ok((await req('POST', '/api/settings', { mode: 'claude' }, Object.assign({ Origin: 'https://evil.example' }, T))).status === 403, '다른 Origin은 거절');

  console.log('설정 변경');
  var s1 = await req('POST', '/api/settings', { mode: 'gemini', models: { gemini: 'gemini-3.8-flash-low', claude: 'claude-sonnet-5-5' }, workspace: WS }, T);
  ok(s1.status === 200 && s1.json.mode === 'gemini' && s1.json.models.gemini === 'gemini-3.8-flash-low', '모드와 모델이 바뀐다');
  ok(s1.json && path.resolve(s1.json.workspace) === path.resolve(WS), '작업 폴더가 저장된다');
  var onDisk = JSON.parse(fs.readFileSync(path.join(DATA, 'settings.json'), 'utf8'));
  ok(onDisk.mode === 'gemini' && onDisk.models.claude === 'claude-sonnet-5-5', 'settings.json 파일에도 저장된다');
  ok((await req('POST', '/api/settings', { mode: 'both' }, T)).status === 400, '없는 모드는 거절');
  ok((await req('POST', '/api/settings', { models: { gemini: 'x; rm -rf /' } }, T)).status === 400, '이상한 모델 이름은 거절');
  ok((await req('POST', '/api/settings', { workspace: path.join(WS, 'no-such-dir') }, T)).status === 400, '없는 폴더는 거절');
  ok((await req('POST', '/api/settings', { workspace: 'relative/dir' }, T)).status === 400, '상대 경로는 거절');
  var st2 = await req('GET', '/api/state');
  ok(st2.json.workspace.ok && st2.json.agents.every(function (a) { return a.model !== undefined; }), '상태에 작업 폴더와 모델이 반영된다');

  console.log('작업 폴더 없음 처리');
  await req('POST', '/api/settings', { workspace: '' }, T);
  var ask = await req('POST', '/api/ask', { prompt: '테스트' }, T);
  ok(ask.status === 200 && ask.json.id, '작업이 접수된다');
  var job = null;
  for (var k = 0; k < 30 && !(job && job.status === 'failed'); k++) {
    await wait(100);
    var s = await req('GET', '/api/state');
    job = (s.json.jobs || []).filter(function (j) { return j.id === ask.json.id; })[0];
  }
  ok(job && job.status === 'failed' && job.error === '작업 폴더 없음', '작업 폴더가 없으면 에이전트를 부르지 않고 실패로 끝낸다');
  ok(job && job.target === 'gemini', '보낼 때 고르지 않으면 설정의 방식(gemini)을 따른다');
  var th = await req('GET', '/api/thread/' + ask.json.id);
  ok(th.status === 200 && th.json.jobs.length === 1 && th.json.jobs[0].thread === ask.json.id, '/api/thread가 묶음을 돌려준다');
  ok(fs.readFileSync(path.join(DATA, 'jobs.jsonl'), 'utf8').indexOf(ask.json.id) >= 0, 'jobs.jsonl에 기록된다');
  ok((await req('GET', '/api/thread/..%2F..%2Fx')).status === 404, '이상한 묶음 id는 거절');

  console.log('넘기기 파싱');
  process.env.COLLAB_DATA_DIR = DATA;
  var engineMod = require('./server.js');
  var h1 = engineMod.parseHandoff('작업 완료\n@제미나이: 다음 단계를 진행해 줘');
  var h2 = engineMod.parseHandoff('@CLAUDE: verify `src/main.rs`');
  var h3 = engineMod.parseHandoff('@클로드: 확인 부탁해');
  var h4 = engineMod.parseHandoff('@Gemini: check tests');
  ok(h1 && engineMod.normalizeHandoffTarget(h1[1]) === 'gemini', 'parseHandoff + normalizeHandoffTarget: @제미나이 → gemini');
  ok(h2 && engineMod.normalizeHandoffTarget(h2[1]) === 'claude', 'parseHandoff + normalizeHandoffTarget: @CLAUDE → claude');
  ok(h3 && engineMod.normalizeHandoffTarget(h3[1]) === 'claude', 'parseHandoff + normalizeHandoffTarget: @클로드 → claude');
  ok(h4 && engineMod.normalizeHandoffTarget(h4[1]) === 'gemini', 'parseHandoff + normalizeHandoffTarget: @Gemini → gemini');

  console.log('종료');
  var sd = await req('POST', '/api/shutdown', {}, T);
  ok(sd.status === 200, '/api/shutdown 응답');
  for (var n = 0; n < 30 && fs.existsSync(path.join(DATA, 'connection.json')); n++) await wait(100);
  ok(!fs.existsSync(path.join(DATA, 'connection.json')), '끄면 connection.json이 지워진다');

  try { srv.kill(); } catch (e) {}
  fs.rmSync(DATA, { recursive: true, force: true });
  fs.rmSync(WS, { recursive: true, force: true });
  if (failures) { console.log('\n실패 ' + failures + '개\n--- 엔진 출력 ---\n' + log); process.exit(1); }
  console.log('\n모두 통과');
})();
