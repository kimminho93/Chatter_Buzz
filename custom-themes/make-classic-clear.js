const fs=require('fs'); const [src,out]=process.argv.slice(2);
const t=JSON.parse(fs.readFileSync(src,'utf8'));
t.id='classic-clear'; t.name='Classic Clear';
const s=t.surfaces[0]; const ch=s.children; const by=id=>ch.find(c=>c.id===id);
const W='ceil(10 / max(1, providers.count)) * 11 - 1';
const M=0, LEFT=54, VAL=80, GAP=8, MARKS=false, SLOT=true;
const SLOT_X=4, SLOT_Y=6, SLOT_W=34, SLOT_H=34, SLOT_GAP=8;
const SHIFT='collab.connected * '+(SLOT_W+SLOT_GAP);
let sw=s.width;
const must=(str,a,b)=>{ if(!str.includes(a)) throw new Error('missing: '+a); return str.split(a).join(b); };
sw=must(sw,'42 + providers.count * ('+W+' + 4 + 62)', LEFT+' + providers.count * ('+M+' + '+W+' + 4 + '+VAL+')');
sw=must(sw,'max(0, providers.count - 1) * 3','max(0, providers.count - 1) * '+GAP);
s.width=SLOT ? '('+sw+') + '+SHIFT : sw;
by('session-label').width='32'; by('weekly-label').width='32';
const row=by('provider-row'); row.x=String(LEFT-1); row.width='canvas.width - '+LEFT+(SLOT ? ' - '+SHIFT : ''); row.gap=String(GAP);
// value text widths
for(const c of ch){ if(c.width==='62') c.width=String(VAL); if(typeof c.width==='string') c.width=c.width.split('+ 4 + 62').join('+ 4 + '+VAL); }
const cu=by('claude-usage');
cu.x=must(cu.x,'canvas.width - 1 - (','canvas.width - '+(1+M)+' - (');
cu.x=must(cu.x,'41 + providers.cursor.enabled * (('+W+') + 4 + 90 + 3)', (SLOT ? SHIFT+' + ' : '')+(LEFT-1)+' + providers.cursor.enabled * ('+M+' + ('+W+') + 4 + 90 + '+GAP+')');
const colors={claude:'#D97757FF',codex:'#10A37FFF',antigravity:'#4285F4FF',cursor:'#AAAAAAFF',opencode:'#AAAAAAFF',grok:'#AAAAAAFF',copilot:'#AAAAAAFF'};
const containers={'claude-usage':'claude','codex-provider':'codex','antigravity-provider':'antigravity','cursor-provider':'cursor','opencode-provider':'opencode','grok-provider':'grok','copilot-provider':'copilot'};
// pick each provider's own bar colour where available
for(const [cid,key] of Object.entries(containers)){ const seg=ch.find(c=>c.parent===cid && c.content && c.content.type==='progress'); if(seg && seg.content.fill && seg.content.fill.color) colors[key]=seg.content.fill.color; }
if(M){
  for(const c of ch){ if(containers[c.parent]) c.x=M+' + ('+(c.x||'0')+')'; }
  for(const cid of [...Object.keys(containers),'claude-provider']){ const c=by(cid); if(!c) throw new Error('no '+cid); c.width=M+' + ('+c.width+')'; }
}
if(MARKS) for(const [cid,key] of Object.entries(containers)){
  const i=ch.findIndex(c=>c.id===cid);
  // 5h(y=5, h=13) ~ 7d(y=28, h=13) 범위 [5, 41]의 세로 가운데: (5 + 41 - 14) / 2 = 16
  ch.splice(i+1,0,{id:key+'-mark',name:key+' logo',render:'1',parent:cid,x:'0',y:'16',width:'14',height:'14',
    content:{type:'provider_mark',provider:key,color:{color:colors[key]}}});
}
// Collaboration "working" square slot on the far left (hidden when the collab engine is off).
if(SLOT){
  for(const c of ch){
    if(c.parent || c.id==='claude-usage') continue;
    if(typeof c.x==='string' && c.x.includes('canvas.width')) continue;
    c.x='('+(c.x||'0')+') + '+SHIFT;
  }
  const providers=['claude','codex','antigravity','opencode','cursor','grok','copilot'];
  const tint=hex=>hex.slice(0,7)+'29';
  const slotMouse={click:'show_dashboard()'};
  if(s.mouse_events && s.mouse_events.right_click) slotMouse.right_click=s.mouse_events.right_click;
  const slotLayers=[
    {id:'collab-slot-bg',name:'Collab slot background',render:'collab.connected',
      x:String(SLOT_X),y:String(SLOT_Y),width:String(SLOT_W),height:String(SLOT_H),corner_radius:'8',
      background:{type:'colour',colour:{color:'#24272EFF'}},
      border:{color:{color:'#383D49FF'},width:'1'},
      mouse_events:slotMouse},
    ...providers.map(key=>({
      id:'collab-slot-working-'+key,name:'Collab working '+key,render:'collab.working.'+key,
      x:String(SLOT_X),y:String(SLOT_Y),width:String(SLOT_W),height:String(SLOT_H),corner_radius:'8',
      background:{type:'colour',colour:{color:tint(colors[key])}},
      border:{color:{color:colors[key]},width:'1.5'}
    })),
    ...providers.map(key=>({
      id:'collab-slot-mark-'+key,name:'Collab logo '+key,render:'collab.working.'+key,
      x:String(SLOT_X+7),y:String(SLOT_Y+7),width:'20',height:'20',
      content:{type:'provider_mark',provider:key,color:{color:colors[key]}}
    })),
    {id:'collab-slot-idle-bar',name:'Collab idle mark',render:'collab.idle',
      x:String(SLOT_X+(SLOT_W-8)/2),y:String(SLOT_Y+(SLOT_H-2)/2),width:'8',height:'2',corner_radius:'1',
      background:{type:'colour',colour:{color:'#8F929CFF'}}},
    {id:'collab-slot-idle-dot',name:'Collab idle dot',render:'collab.idle',
      x:String(SLOT_X+SLOT_W-10),y:String(SLOT_Y+3),width:'7',height:'7',corner_radius:'3.5',
      background:{type:'colour',colour:{color:'#30C476FF'}}},
    ...providers.map(key=>({
      id:'collab-slot-dot-'+key,name:'Collab active dot '+key,render:'collab.working.'+key,
      x:String(SLOT_X+SLOT_W-6),y:String(Math.max(3,SLOT_Y-3)),width:'9',height:'9',corner_radius:'4.5',
      background:{type:'colour',colour:{color:colors[key]}}
    })),
    {id:'collab-slot-queue',name:'Collab queue badge',render:'collab.queue > 0',
      x:String(SLOT_X+SLOT_W-16),y:String(SLOT_Y+SLOT_H-12),width:'20',height:'14',corner_radius:'7',
      background:{type:'colour',colour:{color:'#F2F4F6FF'}},
      content:{type:'text',template:'+{collab.queue:0}',font_family:'Segoe UI',font_size:'9',weight:'bold',
        rendering:'clear_type',contrast:'1',align:'center',color:{color:'#14161AFF'}}}
  ];
  ch.unshift(...slotLayers);
}
fs.writeFileSync(out, JSON.stringify(t,null,2));
console.log('width:',s.width); console.log(colors);
