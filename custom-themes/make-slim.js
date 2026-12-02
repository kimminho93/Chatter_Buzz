/* Slim: 폭이 좁은 작업 표시줄 위젯. AI마다 5시간·7일 퍼센트와 얇은 막대만 보이고 남은 시간은 툴팁에 둔다.
   사용법: node custom-themes/make-slim.js src/themes/classic-clear.json src/themes/slim.json
   트레이 아이콘 면은 원본 테마 것을 그대로 쓴다. */
const fs = require('fs');
const [src, out] = process.argv.slice(2);
const base = JSON.parse(fs.readFileSync(src, 'utf8'));

const PAD = 6, LABEL = 32, LABEL_GAP = 4, COL = 34, GAP = 10, SLOT = 30;
const HOT = 80;                               // 쓴 양이 이 퍼센트 이상이면 빨간색
const ROWS = [{ text: 4, bar: 18 }, { text: 25, bar: 39 }];   // 46px 높이 안의 두 줄
const SHIFT = 'collab.running * ' + SLOT;     // 작업자 칸은 AI가 일할 때만 자리를 차지한다
const RED = { color: '#FF6B6BFF', light_color: '#C62828FF' };
const FABLE = '(providers.claude.enabled && claude.model.fable.available)';
// 5시간 한도가 없는 Claude 계정은 그 칸을, Claude만 켰다면 행 이름까지 숨긴다
const NO_SESSION_ROW = '(providers.count == 1 && providers.claude.enabled && !claude.session.available)';
const TRACK = { color: '#444444FF', light_color: '#C4C4C4FF' };

// [키, 5시간 창, 7일 창, 막대 색, 글자 색] — 창이 하나뿐인 AI는 5시간 자리를 비운다
const PROVIDERS = [
  ['cursor', 'session', 'weekly', ['#F5F5F5FF', '#1A1A1AFF'], ['#E0E0E0FF', '#1A1A1AFF']],
  ['claude', 'session', 'weekly', ['#D97757FF', '#D97757FF'], ['#F09A7AFF', '#A94F32FF']],
  ['codex', 'five_hour', 'weekly', ['#F5F5F5FF', '#1F1F1FFF'], ['#F5F5F5FF', '#1F1F1FFF']],
  ['antigravity', 'session', 'weekly', ['#4285F4FF', '#4285F4FF'], ['#8AB4F8FF', '#1967D2FF']],
  ['opencode', 'session', 'weekly', ['#4CAF50FF', '#2E7D32FF'], ['#81C784FF', '#1B5E20FF']],
  ['grok', null, 'weekly', ['#8B5CF6FF', '#7C3AEDFF'], ['#B79CFAFF', '#6D28D9FF']],
  ['copilot', null, 'weekly', ['#EC4899FF', '#DB2777FF'], ['#F58AC0FF', '#BE185DFF']]
];
const paint = p => ({ color: p[0], light_color: p[1] });
const text = (template, color, align, weight) => ({
  type: 'text', template, font_family: 'Segoe UI', font_size: '12', weight, rendering: 'clear_type', contrast: '1', align, color
});

const children = [];
// 작업자 칸: 일하는 AI의 로고 하나
for (const [key, , , bar] of PROVIDERS) {
  children.push({
    id: 'worker-' + key, name: 'Working AI ' + key, render: 'collab.working.' + key,
    x: String(PAD), y: '11', width: '24', height: '24', corner_radius: '6',
    background: { type: 'colour', colour: { color: bar[0].slice(0, 7) + '33', light_color: bar[1].slice(0, 7) + '33' } },
    mouse_events: { click: 'show_dashboard()', right_click: base.surfaces[0].mouse_events.right_click }
  }, {
    id: 'worker-mark-' + key, name: 'Working AI logo ' + key, render: 'collab.working.' + key,
    x: String(PAD + 4), y: '15', width: '16', height: '16',
    content: { type: 'provider_mark', provider: key, color: paint(bar) }
  });
}
['session', 'weekly'].forEach((w, i) => children.push({
  id: w + '-label', name: (i ? '7-day' : '5-hour') + ' label', render: i ? '1' : '!' + NO_SESSION_ROW,
  x: PAD + ' + ' + SHIFT, y: String(ROWS[i].text), width: String(LABEL), height: '13',
  content: text('{i18n.' + w + '_window}', { color: '#9A9A9AFF', light_color: '#404040FF' }, 'left', 'medium')
}));
children.push({
  id: 'provider-row', name: 'Enabled providers', render: '1',
  x: (PAD + LABEL + LABEL_GAP) + ' + ' + SHIFT, width: 'canvas.width - ' + (PAD * 2 + LABEL + LABEL_GAP) + ' - ' + SHIFT,
  height: '46', layout: 'row', gap: String(GAP)
});
/* 퍼센트와 막대 한 쌍. 평소 색과 한도에 가까울 때(HOT 이상) 색을 따로 만들어 한쪽만 보인다 */
function meter(id, v, row, parent, bar, ink, shown) {
  const hot = v + '.available && ' + v + '.percentage >= ' + HOT;
  for (const [suffix, when, fill, color, weight] of [['', '!(' + hot + ')', bar, ink, 'medium'], ['-hot', hot, RED, RED, 'bold']]) {
    const render = shown ? shown + ' && ' + when : when;
    children.push({
      id: id + '-value' + suffix, name: id + ' percent' + (suffix && ' (near limit)'), render, parent,
      y: String(row.text), width: String(COL), height: '13', content: text('{' + v + '.display:percent}', color, 'left', weight)
    }, {
      id: id + '-bar' + suffix, name: id + ' bar' + (suffix && ' (near limit)'), render, parent,
      y: String(row.bar), width: String(COL), height: '3',
      content: { type: 'progress', value: v + '.display', direction: 'left_to_right', fill, track: TRACK, corner_radius: '1' }
    });
  }
}
for (const [key, session, weekly, bar, ink] of PROVIDERS) {
  children.push({ id: key + '-provider', name: key + ' usage', render: 'providers.' + key + '.enabled', parent: 'provider-row', width: String(COL), height: '46' });
  if (session) meter(key + '-session', key + '.' + session, ROWS[0], key + '-provider', paint(bar), paint(ink), key === 'claude' ? 'claude.session.available' : '');
  meter(key + '-weekly', key + '.' + weekly, ROWS[1], key + '-provider', paint(bar), paint(ink), '');
  if (key === 'claude') {   // Claude 바로 옆에 모델별 7일 한도
    children.push({ id: 'fable-provider', name: 'Fable weekly meter', render: FABLE, parent: 'provider-row', width: String(COL), height: '46' }, {
      id: 'fable-label', name: 'Fable label', render: '1', parent: 'fable-provider', y: String(ROWS[0].text), width: String(COL), height: '13',
      content: text('Fable', { color: '#B5A8E0FF', light_color: '#5B4B8AFF' }, 'left', 'medium')
    });
    meter('fable-weekly', 'claude.model.fable', ROWS[1], 'fable-provider', paint(['#7C6BB0FF', '#7C6BB0FF']), paint(['#B5A8E0FF', '#5B4B8AFF']), '');
  }
}

const main = Object.assign({}, base.surfaces[0], {
  name: 'Slim taskbar widget',
  width: (PAD * 2 + LABEL + LABEL_GAP - GAP) + ' + (max(1, providers.count) + ' + FABLE + ') * ' + (COL + GAP) + ' + ' + SHIFT,
  height: '46', children
});
const theme = Object.assign({}, base, { id: 'slim', name: 'Slim', surfaces: [main].concat(base.surfaces.slice(1)) });
fs.writeFileSync(out, JSON.stringify(theme, null, 2) + '\n');
console.log('width:', main.width, '· layers:', children.length);
