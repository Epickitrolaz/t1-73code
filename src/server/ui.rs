//! A tiny, dependency-free dashboard served at `/`.
//!
//! It is intentionally one HTML document: on a Pi Zero the whole UI is a few
//! kilobytes of static text and no build step.

pub fn index_html(token: Option<&str>) -> String {
    let injected = token
        .map(|t| serde_json::to_string(t).unwrap_or_else(|_| "null".into()))
        .unwrap_or_else(|| "null".into());
    HTML.replace("__TOKEN__", &injected)
}

const HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>t1.73code</title>
<style>
:root{color-scheme:dark;--bg:#0b0d10;--panel:#12161b;--line:#232a32;--text:#e6edf3;--muted:#8b98a5;--accent:#6ee7b7;--warn:#fbbf24;--bad:#f87171;--mono:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);font:14px/1.5 ui-sans-serif,system-ui,-apple-system,Segoe UI,Roboto,sans-serif}
header{display:flex;align-items:center;gap:12px;padding:12px 18px;border-bottom:1px solid var(--line);position:sticky;top:0;background:rgba(11,13,16,.92);backdrop-filter:blur(6px);z-index:2}
header h1{font-size:15px;margin:0;font-weight:650;letter-spacing:.2px}
.chip{border:1px solid var(--line);border-radius:999px;padding:2px 9px;color:var(--muted);font-size:12px;white-space:nowrap}
.chip b{color:var(--text);font-weight:600}
.grow{flex:1}.layout{display:grid;grid-template-columns:340px 1fr;min-height:calc(100vh - 53px)}
aside{border-right:1px solid var(--line);padding:14px;overflow:auto;max-height:calc(100vh - 53px)}
main{padding:16px 20px;overflow:auto;max-height:calc(100vh - 53px)}
h2{font-size:12px;text-transform:uppercase;letter-spacing:.08em;color:var(--muted);margin:18px 0 8px}
h2:first-child{margin-top:0}
.card{background:var(--panel);border:1px solid var(--line);border-radius:10px;padding:12px;margin-bottom:10px;cursor:pointer}
.card:hover{border-color:#374151}.card.active{border-color:var(--accent)}
.card .t{font-weight:600;margin-bottom:4px;display:flex;gap:8px;align-items:center}
.card .m{color:var(--muted);font-size:12px}
.badge{font-size:10px;border-radius:5px;padding:1px 6px;background:#1f2937;color:var(--muted);text-transform:uppercase;letter-spacing:.04em}
.badge.running{background:#3b2f0b;color:var(--warn)}.badge.error{background:#3b1111;color:var(--bad)}.badge.idle{background:#0f2e22;color:var(--accent)}
input,textarea,select,button{font:inherit;color:var(--text);background:#0d1117;border:1px solid var(--line);border-radius:8px;padding:8px 10px;width:100%}
textarea{resize:vertical;min-height:74px}button{cursor:pointer;background:#1b2430}button:hover{border-color:#3b4a5a}button.primary{background:#103d2d;border-color:#1b6b4f;color:#c9ffe9}
.row{display:flex;gap:8px}.row>*{flex:1}.row button{flex:0 0 auto;width:auto}
.messages{display:flex;flex-direction:column;gap:12px}
.msg{border:1px solid var(--line);border-radius:10px;padding:10px 12px;white-space:pre-wrap;word-wrap:break-word}
.msg.user{background:#0e1b24;border-color:#1d3546}.msg.assistant{background:#0d1a15;border-color:#1b3a2e}
.msg .role{font-size:11px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin-bottom:5px}
.events{margin-top:12px;border-top:1px solid var(--line);padding-top:8px;font:12px/1.45 var(--mono);color:var(--muted);max-height:220px;overflow:auto;white-space:pre-wrap}
.empty{color:var(--muted);text-align:center;padding:28px 10px;border:1px dashed var(--line);border-radius:10px}
.err{color:var(--bad);font-size:12px;white-space:pre-wrap}
.ok{color:var(--accent)}.hint{color:var(--muted);font-size:12px}
@media(max-width:820px){.layout{grid-template-columns:1fr}aside{border-right:0;border-bottom:1px solid var(--line);max-height:none}main{max-height:none}}
</style>
</head>
<body>
<header>
  <h1>t1.73code</h1>
  <span class="chip" id="env">connecting…</span>
  <span class="chip">rss <b id="rss">–</b></span>
  <span class="chip">turns <b id="runs">–</b></span>
  <span class="chip" id="tunnelChip" hidden><b id="tunnel"></b></span>
  <span class="grow"></span>
  <span class="chip" id="ver"></span>
</header>
<div class="layout">
<aside>
  <h2>New thread</h2>
  <div class="card" style="cursor:default">
    <textarea id="prompt" placeholder="What should the agent do?"></textarea>
    <div class="row" style="margin-top:8px">
      <select id="harness"></select>
      <input id="model" placeholder="model (optional)">
    </div>
    <div class="row" style="margin-top:8px">
      <input id="cwd" placeholder="working directory (optional)">
      <button class="primary" id="launch">Launch</button>
    </div>
    <div class="err" id="launchErr"></div>
  </div>
  <h2>Providers</h2>
  <div id="providers"></div>
  <h2>Threads</h2>
  <div id="threads"><div class="empty">No threads yet</div></div>
</aside>
<main>
  <div id="threadView"><div class="empty">Pick a thread, or launch a new one.</div></div>
</main>
</div>
<script>
const TOKEN_KEY='t3.token';
let token = __TOKEN__ || localStorage.getItem(TOKEN_KEY) || '';
if(__TOKEN__) localStorage.setItem(TOKEN_KEY, __TOKEN__);
if(token && location.search.includes('token=')) { history.replaceState({}, '', location.pathname); }
let current=null, ws=null;

function headers(){ return {'Authorization':'Bearer '+token, 'Content-Type':'application/json'}; }
async function api(method, params={}){
  const r = await fetch('/api/'+method, {method:'POST', headers:headers(), body:JSON.stringify(params)});
  const j = await r.json().catch(()=>({message:'bad response'}));
  if(!r.ok) throw new Error(j.message || ('HTTP '+r.status));
  return j;
}
async function get(path){
  const r = await fetch(path, {headers:headers()});
  const j = await r.json().catch(()=>({message:'bad response'}));
  if(!r.ok) throw new Error(j.message || ('HTTP '+r.status));
  return j;
}
function esc(s){ return (s||'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c])); }
function fmtBytes(kb){ if(!kb) return '–'; return (kb/1024).toFixed(kb>10240?0:1)+' MB'; }
function rel(ts){ if(!ts) return ''; const d=Date.now()/1000-ts; if(d<60)return 'now'; if(d<3600)return Math.floor(d/60)+'m'; if(d<86400)return Math.floor(d/3600)+'h'; return Math.floor(d/86400)+'d'; }

async function boot(){
  if(!token){ document.getElementById('threadView').innerHTML='<div class="empty">Open the URL printed by <code>t3 pair</code> (it contains a token) or set localStorage t3.token.</div>'; return; }
  try{
    const cfg = await get('/api/config');
    document.getElementById('env').innerHTML = '<b>'+esc(cfg.environmentName)+'</b> '+esc(cfg.environmentId);
    document.getElementById('ver').textContent = 'v'+cfg.descriptor.serverVersion;
    const sel=document.getElementById('harness'); sel.innerHTML='';
    (cfg.providers||[]).forEach(p=>{ const o=document.createElement('option'); o.value=p.kind; o.textContent=p.name+(p.installed?'':' (missing)'); if(p.kind===cfg.settings.defaultHarness)o.selected=true; sel.appendChild(o); });
    renderProviders(cfg.providers||[]);
    await refreshStatus(); await refreshThreads();
    connectWs();
  }catch(e){ document.getElementById('threadView').innerHTML='<div class="empty">'+esc(e.message)+'</div>'; }
}
function renderProviders(ps){
  document.getElementById('providers').innerHTML = ps.map(p=>'<div class="card" style="cursor:default"><div class="t">'+esc(p.name)+' <span class="badge '+(p.installed?'idle':'error')+'">'+(p.installed?'ready':'missing')+'</span></div><div class="m">'+esc(p.command)+(p.version?' · '+esc(p.version):'')+' · '+esc(p.mode)+'</div></div>').join('');
}
async function refreshStatus(){
  try{ const s=await get('/api/status'); document.getElementById('rss').textContent=fmtBytes(s.memory&&s.memory.rssKb); document.getElementById('runs').textContent=(s.runningTurns||0)+'/'+(s.threads||0);
    if(s.tunnel&&s.tunnel.url){document.getElementById('tunnelChip').hidden=false;document.getElementById('tunnel').textContent=s.tunnel.url;}
  }catch(e){}
}
async function refreshThreads(){
  const j=await get('/api/threads'); const list=j.threads||[];
  const el=document.getElementById('threads');
  if(!list.length){ el.innerHTML='<div class="empty">No threads yet</div>'; return; }
  el.innerHTML = list.slice().reverse().map(t=>'<div class="card '+(current&&current.id===t.id?'active':'')+'" data-id="'+t.id+'"><div class="t">'+esc(t.title)+' <span class="badge '+esc(t.status)+'">'+esc(t.status)+'</span></div><div class="m">'+esc(t.harness)+(t.model?' · '+esc(t.model):'')+' · '+rel(t.updatedAt)+'</div></div>').join('');
  el.querySelectorAll('.card').forEach(c=>c.onclick=()=>openThread(c.dataset.id));
}
async function openThread(id){
  const j=await get('/api/threads/'+id); current=j.thread; renderThread(); refreshThreads();
}
function renderThread(){
  if(!current){return;}
  const t=current;
  const msgs=(t.messages||[]).map(m=>'<div class="msg '+esc(m.role)+'"><div class="role">'+esc(m.role)+'</div>'+esc(m.text)+'</div>').join('');
  const evs=(t.events||[]).slice(-40).map(e=>'['+new Date(e.createdAt).toLocaleTimeString()+'] '+e.kind+' '+JSON.stringify(e.data)).join('\n');
  document.getElementById('threadView').innerHTML =
    '<div style="display:flex;gap:10px;align-items:center;margin-bottom:12px"><strong style="font-size:16px">'+esc(t.title)+'</strong><span class="badge '+esc(t.status)+'">'+esc(t.status)+'</span><span class="hint">'+esc(t.harness)+(t.model?' · '+esc(t.model):'')+' · '+esc(t.cwd)+'</span></div>'
    +(t.error?'<div class="err">'+esc(t.error)+'</div>':'')
    +'<div class="messages">'+(msgs||'<div class="empty">No messages yet</div>')+'</div>'
    +'<div class="row" style="margin-top:14px"><textarea id="followup" placeholder="Reply to this thread…"></textarea></div><div class="row" style="margin-top:8px"><button class="primary" id="send">Send</button><button id="stop">Stop</button><button id="del">Delete</button><span class="err" id="sendErr"></span></div>'
    +'<div class="events" id="events">'+esc(evs||'No tool events yet')+'</div>';
  document.getElementById('send').onclick=()=>sendFollowup();
  document.getElementById('stop').onclick=async()=>{try{await api('threads/'+t.id+'/stop',{});}catch(e){alert(e.message);}};
  document.getElementById('del').onclick=async()=>{if(!confirm('Delete this thread?'))return;try{await fetch('/api/threads/'+t.id,{method:'DELETE',headers:headers()});current=null;document.getElementById('threadView').innerHTML='<div class="empty">Deleted.</div>';refreshThreads();}catch(e){alert(e.message);}};
}
async function sendFollowup(){
  const el=document.getElementById('followup'); const text=el.value.trim(); if(!text)return;
  try{ el.value=''; await api('threads/'+current.id+'/messages',{text}); await openThread(current.id); }
  catch(e){ document.getElementById('sendErr').textContent=e.message; }
}
document.getElementById('launch').onclick=async()=>{
  const prompt=document.getElementById('prompt').value.trim();
  if(!prompt){document.getElementById('launchErr').textContent='Enter a prompt.';return;}
  const body={prompt,harness:document.getElementById('harness').value,model:document.getElementById('model').value||undefined,cwd:document.getElementById('cwd').value||undefined};
  try{ document.getElementById('launchErr').textContent=''; const j=await api('threads',body); document.getElementById('prompt').value=''; current=j.thread; renderThread(); refreshThreads(); refreshStatus(); }
  catch(e){ document.getElementById('launchErr').textContent=e.message; }
};
function connectWs(){
  try{
    const proto=location.protocol==='https:'?'wss':'ws';
    ws=new WebSocket(proto+'://'+location.host+'/ws?token='+encodeURIComponent(token));
    ws.onmessage=(m)=>{ try{ const v=JSON.parse(m.data); if(v.type==='event'&&current&&v.event.threadId===current.id){ if(['message.delta','tool','notice','error','turn.completed','turn.started','session'].includes(v.event.kind)) openThread(current.id); } if(v.type==='event'){ refreshStatus(); } }catch(e){} };
    ws.onclose=()=>setTimeout(connectWs,3000);
  }catch(e){}
}
setInterval(refreshStatus,5000);
boot();
</script>
</body>
</html>
"#;
