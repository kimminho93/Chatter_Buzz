const fs=require('fs'); const [src,out]=process.argv.slice(2);
const t=JSON.parse(fs.readFileSync(src,'utf8'));
t.id='classic-clear'; t.name='Classic Clear';
const s=t.surfaces[0]; const ch=s.children; const by=id=>ch.find(c=>c.id===id);
const W='ceil(10 / max(1, providers.count)) * 11 - 1';
const M=8, LEFT=54, VAL=80, GAP=8, MARKS=false, DOTS=true;
let sw=s.width;
const must=(str,a,b)=>{ if(!str.includes(a)) throw new Error('missing: '+a); return str.split(a).join(b); };
sw=must(sw,'42 + providers.count * ('+W+' + 4 + 62)', LEFT+' + providers.count * ('+M+' + '+W+' + 4 + '+VAL+')');
sw=must(sw,'max(0, providers.count - 1) * 3','max(0, providers.count - 1) * '+GAP);
s.width=sw;
by('session-label').width='32'; by('weekly-label').width='32';
const row=by('provider-row'); row.x=String(LEFT-1); row.width='canvas.width - '+LEFT; row.gap=String(GAP);
// value text widths
for(const c of ch){ if(c.width==='62') c.width=String(VAL); if(typeof c.width==='string') c.width=c.width.split('+ 4 + 62').join('+ 4 + '+VAL); }
const cu=by('claude-usage');
cu.x=must(cu.x,'canvas.width - 1 - (','canvas.width - '+(1+M)+' - (');
cu.x=must(cu.x,'41 + providers.cursor.enabled * (('+W+') + 4 + 90 + 3)', (LEFT-1)+' + providers.cursor.enabled * ('+M+' + ('+W+') + 4 + 90 + '+GAP+')');
const colors={claude:'#D97757FF',codex:'#10A37FFF',antigravity:'#4285F4FF',cursor:'#AAAAAAFF',opencode:'#AAAAAAFF',grok:'#AAAAAAFF',copilot:'#AAAAAAFF'};
const containers={'claude-usage':'claude','codex-provider':'codex','antigravity-provider':'antigravity','cursor-provider':'cursor','opencode-provider':'opencode','grok-provider':'grok','copilot-provider':'copilot'};
// pick each provider's own bar colour where available
for(const [cid,key] of Object.entries(containers)){ const seg=ch.find(c=>c.parent===cid && c.content && c.content.type==='progress'); if(seg && seg.content.fill && seg.content.fill.color) colors[key]=seg.content.fill.color; }
for(const c of ch){ if(containers[c.parent]) c.x=M+' + ('+(c.x||'0')+')'; }
for(const cid of [...Object.keys(containers),'claude-provider']){ const c=by(cid); if(!c) throw new Error('no '+cid); c.width=M+' + ('+c.width+')'; }
if(MARKS) for(const [cid,key] of Object.entries(containers)){
  const i=ch.findIndex(c=>c.id===cid);
  ch.splice(i+1,0,{id:key+'-mark',name:key+' logo',render:'1',parent:cid,x:'0',y:'16',width:'14',height:'14',
    content:{type:'provider_mark',provider:key,color:{color:colors[key]}}});
}
// Collaboration dots: a small dot before Claude's or Gemini's bars while the collab engine has it working.
if(DOTS) for(const [cid,key,flag] of [['claude-usage','claude','collab.claude.busy'],['antigravity-provider','antigravity','collab.gemini.busy']]){
  const i=ch.findIndex(c=>c.id===cid);
  ch.splice(i+1,0,{id:key+'-busy-dot',name:key+' working dot',render:flag,parent:cid,x:'0',y:'20',width:'5',height:'5',corner_radius:'2.5',
    background:{type:'colour',colour:{color:colors[key]}}});
}
fs.writeFileSync(out, JSON.stringify(t,null,2));
console.log('width:',s.width); console.log(colors);
