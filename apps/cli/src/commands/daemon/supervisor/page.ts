/**
 * The status page: static HTML that polls `/api/snapshot` and renders it.
 * Self-contained (no fonts or scripts fetched), since it has to load when
 * nothing else on the machine is working. Colours are apps/client's theme
 * tokens (styles/theme.css, Material).
 */

const STYLE = `
:root{--bg:#131416;--bg2:#17181b;--panel:#1c1d21;--raise:#25272b;--text:#e4e5e8;--muted:#aaadb3;
--faint:#7c8088;--cyan:#94b4e8;--cyan2:#b5cbf0;--deep:#3d5a8c;--mint:#86c59a;--amber:#dfb866;
--coral:#e8918c;--violet:#b9a9e0;--line:rgba(255,255,255,.08);--line2:rgba(255,255,255,.14);
--wash:rgba(255,255,255,.03);--wash2:rgba(255,255,255,.055);--on-accent:#0e1c33;
--mono:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,monospace;
--body:"Inter",system-ui,-apple-system,"Segoe UI",sans-serif;--ease:cubic-bezier(.2,.7,.2,1)}
*{box-sizing:border-box}html,body{margin:0;background:var(--bg);color:var(--text);font:14px/1.45 var(--body);
-webkit-font-smoothing:antialiased}
a{color:var(--cyan)}
.wrap{max-width:1180px;margin:0 auto;padding:28px 24px 48px}
header{display:flex;align-items:center;gap:14px;margin-bottom:22px}
.mark{width:30px;height:30px;border-radius:8px;background:linear-gradient(135deg,var(--cyan2),var(--cyan) 55%,var(--deep));
box-shadow:0 0 18px rgba(148,180,232,.25)}
h1{font-size:17px;font-weight:600;margin:0;letter-spacing:.1px}
.sub{color:var(--faint);font:11px/1 var(--mono);letter-spacing:1.2px;text-transform:uppercase;margin-top:4px}
.spacer{flex:1}
.pill{display:inline-flex;align-items:center;gap:8px;padding:6px 12px;border-radius:999px;border:1px solid var(--line2);
background:var(--wash);font:11px/1 var(--mono);letter-spacing:1.2px;text-transform:uppercase;color:var(--muted)}
.dot{width:8px;height:8px;border-radius:50%;background:var(--faint)}
.up .dot{background:var(--mint);box-shadow:0 0 10px var(--mint)}.down .dot{background:var(--coral);box-shadow:0 0 10px var(--coral)}
.up{color:var(--mint)}.down{color:var(--coral)}
.grid{display:grid;grid-template-columns:repeat(12,1fr);gap:16px}
section{grid-column:span 6;background:var(--panel);border:1px solid var(--line);border-radius:12px;padding:18px 18px 16px;
transition:border-color .2s var(--ease)}
section:hover{border-color:var(--line2)}
section.wide{grid-column:span 12}
.label{font:10.5px/1 var(--mono);letter-spacing:1.6px;text-transform:uppercase;color:var(--faint)}
h2{display:flex;align-items:center;gap:10px;margin:0 0 14px;font:10.5px/1 var(--mono);letter-spacing:1.6px;
text-transform:uppercase;color:var(--muted);font-weight:500}
h2 .acc{width:3px;height:12px;border-radius:2px;background:var(--cyan)}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(130px,1fr));gap:10px;margin-bottom:14px}
.stat{background:var(--bg2);border:1px solid var(--line);border-radius:10px;padding:12px 12px 11px}
.stat .v{font-size:20px;font-weight:600;margin-top:8px;font-variant-numeric:tabular-nums;letter-spacing:-.2px}
.stat .s{color:var(--faint);font-size:12px;margin-top:2px}
.meter{height:6px;border-radius:3px;background:var(--wash2);overflow:hidden;margin-top:10px}
.meter i{display:block;height:100%;border-radius:3px;background:linear-gradient(90deg,var(--deep),var(--cyan));
transition:width .5s var(--ease)}
.meter.warn i{background:linear-gradient(90deg,#8a6d2c,var(--amber))}.meter.bad i{background:linear-gradient(90deg,#8c3d3a,var(--coral))}
table{width:100%;border-collapse:collapse;font-size:12.5px}
th{text-align:left;font:10px/1 var(--mono);letter-spacing:1.4px;text-transform:uppercase;color:var(--faint);font-weight:400;
padding:0 8px 8px}
td{padding:7px 8px;border-top:1px solid var(--line);font-variant-numeric:tabular-nums;vertical-align:top}
td.mono,.mono{font-family:var(--mono);font-size:11.5px}td.when{white-space:nowrap;color:var(--muted)}
section:not(.wide) .stats{grid-template-columns:repeat(2,1fr)}
td.cmd{color:var(--muted);max-width:420px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.r{text-align:right;white-space:nowrap}
.tag{display:inline-block;padding:2px 7px;border-radius:5px;font:10px/1.4 var(--mono);letter-spacing:.8px;text-transform:uppercase;
background:var(--wash2);color:var(--muted)}
.tag.daemon,.tag.owner{background:rgba(148,180,232,.14);color:var(--cyan2)}.tag.agent,.tag.operator{background:rgba(185,169,224,.14);color:var(--violet)}
.tag.crashed,.tag.watchdog{background:rgba(232,145,140,.12);color:var(--coral)}.tag.started{background:rgba(134,197,154,.12);color:var(--mint)}
.tag.restart{background:rgba(223,184,102,.12);color:var(--amber)}
pre{margin:0;max-height:260px;overflow:auto;background:var(--bg2);border:1px solid var(--line);border-radius:10px;padding:12px;
font:11.5px/1.55 var(--mono);color:var(--muted);white-space:pre-wrap;word-break:break-word}
.actions{display:flex;gap:8px;flex-wrap:wrap;margin-bottom:14px}
button{font:12.5px/1 var(--body);font-weight:600;padding:9px 14px;border-radius:8px;border:1px solid var(--line2);background:var(--raise);
color:var(--text);cursor:pointer;transition:background .15s var(--ease),border-color .15s var(--ease),transform .1s var(--ease)}
button:hover:not(:disabled){background:#2d3035;border-color:rgba(255,255,255,.22)}button:active:not(:disabled){transform:translateY(1px)}
button.primary{background:linear-gradient(135deg,var(--cyan2),var(--cyan));color:var(--on-accent);border-color:transparent}
button.danger{color:var(--coral)}
button:disabled{opacity:.4;cursor:not-allowed}
.note{color:var(--faint);font-size:12px}
.banner{display:flex;align-items:center;gap:10px;padding:14px;border-radius:10px;background:rgba(232,145,140,.08);
border:1px solid rgba(232,145,140,.22);color:var(--coral);font-size:13px}
.empty{color:var(--faint);font-size:13px;padding:10px 0}
.two{display:grid;grid-template-columns:1fr 1fr;gap:16px}
.kv{display:grid;grid-template-columns:auto 1fr;gap:8px 16px;font-size:13px}.kv .k{color:var(--faint)}
.kv .v{font-family:var(--mono);font-size:12px;word-break:break-all}
footer{margin-top:22px;color:var(--faint);font:11px/1 var(--mono);letter-spacing:.6px}
.login{max-width:360px;margin:12vh auto;background:var(--panel);border:1px solid var(--line);border-radius:14px;padding:26px}
.login input{width:100%;margin:14px 0 12px;padding:11px 12px;border-radius:8px;border:1px solid var(--line2);background:var(--bg2);
color:var(--text);font:14px var(--body);outline:none;transition:border-color .15s var(--ease)}
.login input:focus{border-color:var(--cyan)}
.login button{width:100%}.err{color:var(--coral);font-size:12.5px;min-height:18px;margin-top:10px}
@media (max-width:820px){section,section.wide{grid-column:span 12}.two{grid-template-columns:1fr}.wrap{padding:18px 14px 36px}
td.cmd{max-width:160px}.hide-sm{display:none}}
`;

const SCRIPT = `
const $=s=>document.querySelector(s);
const esc=s=>String(s??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const bytes=n=>{if(n==null)return'—';const u=['B','KB','MB','GB','TB'];let i=0;while(n>=1024&&i<u.length-1){n/=1024;i++}return(n>=100||i===0?n.toFixed(0):n.toFixed(1))+' '+u[i]};
const dur=s=>{if(s==null)return'—';const d=Math.floor(s/86400),h=Math.floor(s%86400/3600),m=Math.floor(s%3600/60);return d?d+'d '+h+'h':h?h+'h '+m+'m':m?m+'m '+(s%60)+'s':s+'s'};
const ago=iso=>{if(!iso)return'never';const s=Math.max(0,Math.round((Date.now()-Date.parse(iso))/1000));return dur(s)+' ago'};
const when=iso=>iso?new Date(iso).toLocaleString([], {month:'short',day:'numeric',hour:'2-digit',minute:'2-digit',second:'2-digit',hour12:false}):'—';
const meter=(f)=>{const p=Math.max(0,Math.min(1,f||0));return '<div class="meter '+(p>.9?'bad':p>.75?'warn':'')+'"><i style="width:'+(p*100).toFixed(1)+'%"></i></div>'};
const stat=(label,v,s,m)=>'<div class="stat"><div class="label">'+label+'</div><div class="v">'+v+'</div>'+(s?'<div class="s">'+s+'</div>':'')+(m??'')+'</div>';
let ROLE='viewer',ACTIONS=false;
function render(d){
  const D=d.daemon;
  $('#state').className='pill '+(D.up?'up':'down');$('#state-label').textContent=D.up?'Daemon up':'Daemon down';
  const can=ACTIONS&&ROLE==='owner';
  $('#daemon .body').innerHTML=
   (can?'<div class="actions"><button class="primary" data-a="restart">Restart</button><button data-a="start" '+(D.up?'disabled':'')+'>Start</button><button class="danger" data-a="stop" '+(D.up?'':'disabled')+'>Stop</button></div>'
       :'<div class="actions"><button disabled>Restart</button><button disabled>Start</button><button disabled>Stop</button><span class="note" style="align-self:center">'+(ACTIONS?'Owner role required':'Read-only: start the supervisor with --allow-actions to enable')+'</span></div>')+
   '<div class="stats">'+stat('Status','<span class="'+(D.up?'up':'down')+'">'+(D.up?'Up':'Down')+'</span>',esc(D.activeState+(D.subState?' · '+D.subState:'')))+
   stat('Uptime',dur(D.uptimeSeconds),D.startedAt?'since '+when(D.startedAt):'')+
   stat('Watchdog',D.lastWatchdogAt?ago(D.lastWatchdogAt):'—',D.systemd?'WatchdogSec=30':'no systemd unit')+
   stat('Restarts',D.restartCount??'—',D.pid?'pid '+D.pid:'not running')+'</div>'+
   '<div class="two"><div><div class="label" style="margin-bottom:10px">Restart history</div>'+
   (D.history.length?'<table><tbody>'+D.history.slice(0,10).map(e=>'<tr><td class="mono when">'+when(e.at)+'</td><td><span class="tag '+e.kind+'">'+e.kind+'</span></td><td class="cmd" title="'+esc(e.message)+'">'+esc(e.message)+'</td></tr>').join('')+'</tbody></table>':'<div class="empty">No lifecycle events in the journal.</div>')+
   '</div><div><div class="label" style="margin-bottom:10px">Journal tail · '+esc(D.unit)+'</div><pre>'+(D.logTail.length?esc(D.logTail.join('\\n')):'No journal lines.')+'</pre></div></div>';
  const pre=$('#daemon pre');if(pre)pre.scrollTop=pre.scrollHeight;
  const S=d.system,used=S.memTotal-S.memAvailable,swapUsed=S.swapTotal-S.swapFree;
  $('#system .body').innerHTML='<div class="stats">'+
   stat('CPU',S.cpuPercent==null?'—':S.cpuPercent+'%',S.cpuCount+' cores',meter((S.cpuPercent??0)/100))+
   stat('Memory',bytes(used),'of '+bytes(S.memTotal),meter(used/S.memTotal))+
   stat('Swap',bytes(swapUsed),'of '+bytes(S.swapTotal),meter(S.swapTotal?swapUsed/S.swapTotal:0))+
   stat('Load',S.load.map(x=>x.toFixed(2)).join(' '),'1 / 5 / 15 min',meter(S.load[0]/S.cpuCount))+'</div>'+
   (S.processes.length?'<table><thead><tr><th>Process</th><th class="r">CPU</th><th class="r">Memory</th><th class="r hide-sm">Elapsed</th><th>Command</th></tr></thead><tbody>'+
    S.processes.map(p=>'<tr><td><span class="tag '+p.role+'">'+p.role+'</span> <span class="mono">'+p.pid+'</span></td><td class="r mono">'+p.cpu.toFixed(1)+'%</td><td class="r mono">'+bytes(p.rssBytes)+'</td><td class="r mono hide-sm">'+esc(p.elapsed)+'</td><td class="cmd mono" title="'+esc(p.command)+'">'+esc(p.command)+'</td></tr>').join('')+'</tbody></table>'
    :'<div class="empty">The daemon is not running, so there is no process tree.</div>');
  const T=d.storage,diskUsed=T.diskTotal!=null?T.diskTotal-T.diskFree:null,maxWt=Math.max(1,...T.largestWorktrees.map(w=>w.bytes));
  $('#storage .body').innerHTML='<div class="stats">'+
   stat('Disk free',bytes(T.diskFree),T.diskTotal?'of '+bytes(T.diskTotal):'',meter(T.diskTotal?diskUsed/T.diskTotal:0))+
   stat('Frogg home',bytes(T.froggHomeBytes),'')+stat('Worktrees',bytes(T.worktreesBytes),T.largestWorktrees.length+' largest shown')+stat('Logs',bytes(T.logsBytes),'')+'</div>'+
   (T.largestWorktrees.length?'<table><thead><tr><th>Largest worktrees</th><th class="r">Size</th><th style="width:38%"></th></tr></thead><tbody>'+
    T.largestWorktrees.map(w=>'<tr><td class="mono">'+esc(w.name)+'</td><td class="r mono">'+bytes(w.bytes)+'</td><td>'+meter(w.bytes/maxWt).replace('meter','meter" style="margin-top:5px')+'</td></tr>').join('')+'</tbody></table>':'<div class="empty">No worktrees.</div>');
  const C=d.clients;
  $('#clients .body').innerHTML=(C.daemonUp?'<div class="stats">'+stat('Connected now',C.connected??'—','live connections')+stat('Paired',C.devices.length,'devices')+'</div>':'<div class="banner"><span class="dot" style="background:var(--coral)"></span>Daemon down: no clients can connect. Paired devices are listed from principals.json.</div><div style="height:12px"></div>')+
   (C.devices.length?'<table><thead><tr><th>Device</th><th>Role</th><th class="r">Last seen</th></tr></thead><tbody>'+
    C.devices.map(x=>'<tr><td><span class="pill '+(C.daemonUp&&x.online?'up':'')+'" style="padding:0;border:0;background:none;gap:9px"><span class="dot"></span></span> '+esc(x.name)+'</td><td><span class="tag '+esc(x.role)+'">'+esc(x.role)+'</span></td><td class="r mono">'+(C.daemonUp&&x.online?'<span class="up">online</span>':ago(x.lastSeenAt))+'</td></tr>').join('')+'</tbody></table>':'<div class="empty">No paired devices.</div>');
  const V=d.version;
  $('#version .body').innerHTML='<div class="kv"><span class="k">Channel</span><span class="v"><span class="tag owner">'+esc(V.channel)+'</span></span>'+
   '<span class="k">Daemon</span><span class="v">'+esc(V.daemon??(D.up?'unreachable':'down'))+'</span><span class="k">CLI / supervisor</span><span class="v">'+esc(V.cli)+'</span>'+
   '<span class="k">Listen</span><span class="v">'+esc(V.listen??'—')+'</span><span class="k">Server id</span><span class="v">'+esc(V.serverId??'—')+'</span>'+
   '<span class="k">Host</span><span class="v">'+esc(S.hostname)+'</span></div>';
  $('#updated').textContent='Updated '+new Date(d.generatedAt).toLocaleTimeString()+' · refreshes every 5s';
}
async function tick(){
  try{const r=await fetch('api/snapshot',{cache:'no-store'});if(r.status===401){location.href='login';return}
  const j=await r.json();ROLE=j.role;ACTIONS=j.actions;render(j.snapshot)}catch(e){$('#updated').textContent='Supervisor unreachable'}
}
document.addEventListener('click',async e=>{const b=e.target.closest('button[data-a]');if(!b)return;
  const a=b.dataset.a;if(a!=='start'&&!confirm(a[0].toUpperCase()+a.slice(1)+' the daemon?'))return;
  b.disabled=true;await fetch('api/action/'+a,{method:'POST',headers:{'x-frogg-supervisor':'1'}});setTimeout(tick,1200)});
tick();setInterval(tick,5000);
`;

function shell(title: string, body: string, script = ""): string {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="robots" content="noindex"><title>${title}</title><style>${STYLE}</style></head><body>${body}${
    script ? `<script>${script}</script>` : ""
  }</body></html>`;
}

export function renderStatusPage(brandName: string): string {
  const section = (id: string, title: string, wide = false) =>
    `<section id="${id}" class="${wide ? "wide" : ""}"><h2><span class="acc"></span>${title}</h2><div class="body"><div class="empty">Loading…</div></div></section>`;
  return shell(
    `${brandName} supervisor`,
    `<div class="wrap"><header><div class="mark"></div><div><h1>${brandName} supervisor</h1><div class="sub">Status &amp; admin</div></div>
<div class="spacer"></div><div id="state" class="pill"><span class="dot"></span><span id="state-label">Checking</span></div></header>
<div class="grid">${section("daemon", "Daemon health", true)}${section("system", "System", true)}${section(
      "storage",
      "Storage",
    )}${section("clients", "Connected devices")}${section("version", "Version", true)}</div>
<footer id="updated"></footer></div>`,
    SCRIPT,
  );
}

export function renderLoginPage(brandName: string, cliName: string, secrets: boolean): string {
  const form = secrets
    ? `<form method="post" action="login"><div class="label">Password or device key</div>
<input type="password" name="secret" autocomplete="current-password" autofocus placeholder="Daemon password">
<button class="primary" type="submit">Sign in</button><div class="err" id="err"></div></form>`
    : `<p class="note">This daemon has no password and no paired devices, so there is nothing to sign in with.
Set one with <span class="mono">${cliName} daemon set-password</span>.</p>`;
  return shell(
    `${brandName} supervisor · sign in`,
    `<div class="login"><header style="margin-bottom:6px"><div class="mark"></div><div><h1>${brandName} supervisor</h1><div class="sub">Sign in</div></div></header>${form}</div>`,
    `const q=new URLSearchParams(location.search);if(q.get('e')){const el=document.getElementById('err');if(el)el.textContent=q.get('e')==='rate'?'Too many attempts. Wait a minute.':'That credential was not accepted.'}`,
  );
}
