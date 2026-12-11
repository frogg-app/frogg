import glob,os,re,html
D='/home/frogg/.frogg/discord-triage/wt-projects-tree/apps/client/ui/assets/status-icons/'
IC={k:open(D+f).read().strip() for k,f in [('working','working.svg'),('needs','permission-alt.svg'),('failed','failed.svg'),('idle','idle.svg'),('unread','review.svg')]}
def logo(n): s=open(f'logo-{n}.svg').read(); return re.sub(r'<title>.*?</title>','',re.sub(r'(height|width)="1em"','',s.replace('style="flex:none;line-height:1"','')))
LG={'Claude':logo('claude'),'Codex':logo('codex')}
css=''.join(f'<link rel="stylesheet" href="/{os.path.basename(c)}">' for c in sorted(glob.glob('dist/theme-*.css')))
P=lambda d:f'<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{d}</svg>'
NAV=[('Projects',P('<path d="M3 7h6l2 2h10v10H3z"/>')),('Sessions',P('<path d="M4 6h16M4 12h16M4 18h10"/>')),('Search',P('<circle cx="11" cy="11" r="6"/><path d="M20 20l-4-4"/>')),
('Files',P('<path d="M6 3h8l4 4v14H6z"/>')),('Source control',P('<circle cx="6" cy="6" r="2"/><circle cx="6" cy="18" r="2"/><circle cx="18" cy="8" r="2"/><path d="M6 8v8M18 10c0 4-6 3-10 6"/>')),
('PRs & CI',P('<circle cx="6" cy="6" r="2"/><circle cx="18" cy="18" r="2"/><path d="M6 8v12M18 16V9a3 3 0 0 0-3-3h-4"/>')),('Terminals',P('<path d="M4 6l5 5-5 5M12 18h8"/>')),('Tasks',P('<path d="M5 7l2 2 4-4M5 15l2 2 4-4M14 8h6M14 16h6"/>'))]
NAV2=[('Archive',P('<path d="M3 5h18v4H3zM5 9v10h14V9M10 13h4"/>')),('Hosts',P('<rect x="4" y="4" width="16" height="6" rx="1"/><rect x="4" y="14" width="16" height="6" rx="1"/>')),('Usage',P('<path d="M4 20V10M10 20V4M16 20v-7M22 20H2"/>')),('Plugins',P('<path d="M9 3v4M15 3v4M7 7h10v5a5 5 0 0 1-10 0zM12 17v4"/>'))]
NAV3=[('Inbox',P('<path d="M4 13l3-8h10l3 8v6H4zM4 13h5l1 2h4l1-2h5"/>')),('Settings',P('<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M5 19l2-2M17 7l2-2"/>'))]
S=[('frogg-dev','frogg','DISCORD: Projects tab UX renders','Claude','paz','working',0,[('UX research: sidebar spacing','working','Claude')]),
('frogg-dev','frogg','Modular UI write-up','Claude','paz','unread',16*60,[]),
('frogg-dev','frogg','Fix Next lint and CI build','Claude','Steve','needs',4,[]),
('frogg-dev','frogg','Find pushed worktrees and merge','Codex','Steve 2','idle',60*24,[]),
('frogg-dev','frogg','Usage visibility: context, weekly','Claude','paz','idle',60*24,[]),
('frogg-dev','feedback-loop','VFL keepalive','Claude','paz','idle',3*1440,[]),
('macbook','frogg','Mac Leptos panic after alt-tab','Claude','Steve','failed',2,[]),
('macbook','frogg','Agent push notifications','Codex','Steve','idle',2*1440,[]),
('macbook','scratchpad','Try the new Codex model','Codex','Steve','idle',30,[])]
PRI={'unread':0,'needs':1,'failed':2,'working':3,'idle':4}
srt=lambda xs: sorted(xs,key=lambda s:(0 if s[5]=='unread' else 1,PRI[s[5]],s[6]))
ago=lambda m:'now' if m<1 else f'{m}m' if m<60 else f'{m//60}h' if m<1440 else f'{m//1440}d'
lg=lambda p,c='':f'<span class="lg {c}">{LG[p]}</span>'
def ic(st): return f'<span class="ic{" spin" if st=="working" else ""}">{IC[st]}</span>'
def slist(mode):
    h=''; seen=[]
    for host in dict.fromkeys(s[0] for s in S):
        h+=f'<div class="hs">{host}</div>'
        hs=[s for s in S if s[0]==host]
        for p in dict.fromkeys(s[1] for s in hs):
            ps=srt([s for s in hs if s[1]==p])
            h+=f'<div class="pg"><div class="ph"><span class="pa">{p[0].upper()}</span><span class="pn">{p}</span><span class="m">{len(ps)}</span></div>'
            for s in ps:
                sel=' sel' if s[2].startswith('DISCORD') else ''
                sub=f'<div class="sub">{lg(s[3])}{s[4]}{" · "+ago(s[6]) if mode=="comfortable" else ""}</div>'
                h+=f'<div class="row{" unread" if s[5]=="unread" else ""}{sel}">{ic(s[5])}<div class="mid"><div class="t">{html.escape(s[2])}</div>{sub}</div></div>'
                for t,st,pr in s[7]: h+=f'<div class="row n">{ic(st)}<div class="mid"><div class="t">{t}</div></div></div>'
            h+='</div>'
    return h
def rail(kind):
    def items(xs,act=None): return ''.join(f'<div class="ni{" on" if n==act else ""}" title="{n}">{svg}<span>{n}</span></div>' for n,svg in xs)
    return f'''<nav class="rail {kind}"><div class="brand"><span class="mark"></span><span>frogg</span></div>{items(NAV,"Sessions")}<div class="gap"></div>{items(NAV2)}<div class="flex"></div>{items(NAV3)}</nav>'''
def tool(cmd,ok=True): return f'<div class="tool"><span class="tg">{P("<path d=\"M4 6l5 5-5 5M12 18h8\"/>")}</span><code>{html.escape(cmd)}</code><span class="ok">{IC["unread"] if ok else IC["failed"]}</span></div>'
CONV=f'''
<div class="msg user">New messages in your #frogg-app thread. st3v3: the v9 Comfortable/Compact list is the baseline — now redesign the rail and conversation panel to fit.</div>
{tool("git fetch -q origin frogg-next && git log --oneline -5")}
{tool("node tools/v9cap.mjs")}
<div class="msg ai"><p>I posted both animated loops in the thread: Comfortable (t2) and Compact (t3).</p>
<ul><li>Each loop shows a subagent starting and finishing, a session going to needs-you and back, one failing, and one finishing as unread.</li>
<li>Hosts stay separate; provider is a small grey logo next to the account.</li><li>Branch <code>ui/projects-tree-variants</code> at <code>095ab7bda</code>, pushed, not merged.</li></ul></div>
<div class="msg user">This is clean af for a baseline no?</div>
{tool("scripts/discord/triage skip \"asking teammate\"")}
<div class="msg ai"><p>st3v3 thinks the animated mockups are a clean baseline and asked a teammate to confirm. Next step would be building it in <code>apps/client</code>.</p></div>'''
def composer(kind):
    def ring(lbl,pct,tip,show=False):
        d=f"{pct*37.7/100:.1f} 40"
        return f'<span class="ur"><svg viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-opacity=".18" stroke-width="2"/><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-dasharray="{d}" transform="rotate(-90 8 8)"/></svg><b>{lbl}</b>{pct}%{f"<span class=tip>{tip}</span>" if show else ""}</span>'
    meter='<span class="usage">'+ring('Ctx',14,'Context window: 28k of 200k tokens')+ring('Session',32,'Session usage: 32% of the 5-hour limit · resets in 2h 10m',True)+ring('Week',10,'Weekly usage: 10% · resets Mon')+'</span>'
    send='<span class="send">'+P('<path d="M12 19V5M5 12l7-7 7 7"/>')+'</span>'
    if kind=='summary':
        chips=f'<span class="chip">{lg("Claude","c")}Opus 5.5 · Low · Bypass ⌄</span><span class="chip q">paz</span>'
    else:
        chips=f'<span class="chip">{lg("Claude","c")}Opus 5.5</span><span class="chip q">Low</span><span class="chip q">Bypass</span><span class="chip q">paz</span>'
    return f'<div class="composer"><div class="ph-t">Message Claude</div><div class="cbar"><span class="plus">+</span>{chips}<span class="flex"></span>{meter}{send}</div></div>'
def header(kind):
    meta=f'{ic("working")}<span>Working</span><span class="dot">·</span>{lg("Claude")}<span>Opus 5.5</span><span class="dot">·</span><span>paz</span>'
    crumb='<div class="crumb">frogg-dev / frogg</div>'
    return f'<header class="ch">{crumb}<div class="ttl">DISCORD: Projects tab UX renders</div><div class="meta">{meta}</div></header>'
def page(label,rk,mode,ck,colw,extra=''):
    return f'''<!doctype html><html data-theme="dark"><head><meta charset=utf-8>{css}<style>
*{{box-sizing:border-box}} body{{margin:0;width:1440px;height:900px;overflow:hidden;background:var(--bg);font-family:var(--font-body);color:var(--text);display:flex;flex-direction:column}}
.lbl{{height:36px;flex:0 0 36px;display:flex;align-items:center;padding:0 20px;font-size:15px;font-weight:700;background:color-mix(in srgb,var(--text) 10%,var(--bg));border-bottom:1px solid color-mix(in srgb,var(--text) 14%,transparent)}}
.app{{flex:1;display:flex;min-height:0}}
.rail{{display:flex;flex-direction:column;padding:18px 12px;gap:2px;background:var(--bg);border-right:1px solid color-mix(in srgb,var(--text) 6%,transparent)}}
.rail.full{{width:200px}} .rail.icons{{width:64px;align-items:center}} .rail.icons span:not(.mark){{display:none}}
.brand{{display:flex;align-items:center;gap:10px;font-weight:700;font-size:15px;padding:0 10px 18px}} .rail.icons .brand{{padding:0 0 18px}}
.mark{{width:20px;height:20px;border-radius:6px;background:linear-gradient(135deg,var(--cyan2),var(--mint))}}
.ni{{display:flex;align-items:center;gap:12px;height:36px;padding:0 10px;border-radius:8px;color:var(--muted);font-size:13.5px}} .rail.icons .ni{{width:40px;justify-content:center;padding:0}}
.ni svg{{width:18px;height:18px;flex:0 0 18px;opacity:.8}} .ni.on{{background:color-mix(in srgb,var(--text) 7%,transparent);color:var(--text)}}
.gap{{height:20px}} .flex{{flex:1}}
.list{{width:320px;flex:0 0 320px;overflow:hidden;padding:14px 10px;background:var(--bg2,var(--bg));border-right:1px solid color-mix(in srgb,var(--text) 6%,transparent)}}
.lt{{display:flex;align-items:center;padding:4px 12px 6px;font-size:14px;font-weight:600}} .lt .m{{margin-left:auto;color:var(--faint);font-weight:400;font-size:12px}}
.hs{{font-size:11px;letter-spacing:.06em;text-transform:uppercase;color:var(--faint);padding:0 12px;margin:26px 0 0}}
.ph{{display:flex;align-items:center;gap:10px;padding:0 12px;margin:12px 0 6px;font-size:13px;font-weight:600;color:var(--muted)}} .ph .m{{margin-left:auto;font-weight:400;font-size:12px;color:var(--faint)}}
.pa{{width:18px;height:18px;border-radius:5px;display:grid;place-items:center;font-size:10px;font-weight:700;background:color-mix(in srgb,var(--mint) 16%,transparent);color:var(--mint)}}
.row{{display:flex;align-items:center;gap:12px;padding:0 12px;border-radius:8px}} .mid{{flex:1;min-width:0}}
.t{{font-size:14px;line-height:20px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:color-mix(in srgb,var(--text) 82%,transparent)}}
.sub{{font-size:12px;line-height:16px;color:var(--faint);display:flex;align-items:center;gap:5px;margin-top:2px;white-space:nowrap}}
.lg{{display:inline-flex;width:12px;height:12px;color:var(--text);opacity:.45}} .lg svg{{width:100%;height:100%}}
.ic{{width:16px;height:16px;flex:0 0 16px;display:block}} .ic svg{{display:block}}
.row.unread{{background:color-mix(in srgb,#4ade80 8%,transparent)}} .row.unread .t{{color:var(--text);font-weight:600}} .row.sel{{background:color-mix(in srgb,var(--text) 8%,transparent)}} .row.sel .t{{color:var(--text)}}
.row.n .t{{font-size:13px;color:var(--muted)}} .row.n .ic,.row.n .ic svg{{width:14px;height:14px;flex-basis:14px}}
[data-mode=comfortable] .row{{min-height:52px;margin-bottom:6px}} [data-mode=comfortable] .row.n{{min-height:30px;margin:-2px 0 4px 28px;gap:10px}}
[data-mode=compact] .row{{min-height:32px;margin-bottom:2px}} [data-mode=compact] .row.n{{min-height:28px;margin-left:28px;gap:10px}}
[data-mode=compact] .mid{{display:flex;align-items:center;gap:10px}} [data-mode=compact] .t{{flex:0 1 auto}} [data-mode=compact] .sub{{margin:0}}
main{{flex:1;display:flex;flex-direction:column;min-width:0;position:relative}}
.ch{{padding:22px 40px 18px;border-bottom:1px solid color-mix(in srgb,var(--text) 6%,transparent)}}
.crumb{{font-size:12px;color:var(--faint);margin-bottom:6px}} .ttl{{font-size:18px;font-weight:600;letter-spacing:-.01em}}
.meta{{display:flex;align-items:center;gap:7px;margin-top:8px;font-size:12.5px;color:var(--muted)}} .meta .ic,.meta .ic svg{{width:14px;height:14px}} .meta .dot{{color:var(--faint)}} .meta span:nth-child(2){{color:#38bdf8}}
.conv{{flex:1;overflow:hidden;display:flex;justify-content:center;padding:28px 40px 0}} .col{{width:{colw}px;max-width:100%;display:flex;flex-direction:column;gap:18px}}
.msg{{font-size:14.5px;line-height:24px}} .msg p{{margin:0 0 8px}} .msg ul{{margin:0;padding-left:20px}} .msg li{{margin:0 0 6px}}
.msg code,.tool code{{font-family:var(--font-mono);font-size:12.5px}} .msg code{{background:color-mix(in srgb,var(--text) 7%,transparent);padding:1px 5px;border-radius:4px}}
.msg.user{{align-self:flex-end;max-width:78%;background:color-mix(in srgb,var(--text) 6%,transparent);padding:12px 16px;border-radius:14px 14px 4px 14px;color:color-mix(in srgb,var(--text) 90%,transparent)}}
.tool{{display:flex;align-items:center;gap:10px;color:var(--faint);font-size:12.5px;height:28px}} .tool code{{flex:1;min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:var(--muted)}}
.tg svg{{width:14px;height:14px;display:block}} .ok svg{{width:13px;height:13px;display:block;opacity:.8}}
.composer{{margin:16px auto 22px;width:{colw}px;max-width:calc(100% - 80px);border-radius:14px;background:color-mix(in srgb,var(--text) 5%,var(--bg));border:1px solid color-mix(in srgb,var(--text) 9%,transparent);padding:14px 14px 10px}}
.ph-t{{font-size:14.5px;color:var(--faint);padding:2px 4px 18px}} .cbar{{display:flex;align-items:center;gap:6px}}
.chip{{display:inline-flex;align-items:center;gap:6px;height:28px;padding:0 10px;border-radius:8px;font-size:12.5px;color:var(--muted)}} .chip:first-of-type{{color:var(--text)}} .chip .lg{{opacity:.7}}
.chip.q{{color:var(--faint)}} .plus{{width:28px;height:28px;display:grid;place-items:center;color:var(--faint);font-size:18px}}
.meter{{display:inline-flex;align-items:center;gap:5px;font-size:12px;color:var(--faint)}} .meter svg{{width:14px;height:14px}} .cost{{font-size:12px;color:var(--faint);margin:0 8px 0 10px}}
.usage{{display:inline-flex;gap:14px;margin-right:12px}} .ur{{position:relative;display:inline-flex;align-items:center;gap:5px;font-size:12px;color:var(--faint)}} .ur b{{font-weight:500;color:var(--muted)}} .ur svg{{width:15px;height:15px;color:var(--muted)}}
.ur:nth-child(2) svg{{color:#38bdf8}}
.tip{{position:absolute;bottom:30px;right:-40px;white-space:nowrap;background:color-mix(in srgb,var(--text) 12%,var(--bg));border:1px solid color-mix(in srgb,var(--text) 14%,transparent);color:var(--text);font-size:12px;padding:7px 10px;border-radius:8px;box-shadow:0 6px 20px rgba(0,0,0,.4)}}
.send{{width:32px;height:32px;border-radius:9px;display:grid;place-items:center;background:var(--text);color:var(--bg)}} .send svg{{width:16px;height:16px}}
.fade{{position:absolute;left:0;right:0;height:40px;pointer-events:none}}
{extra}</style></head><body data-mode="{mode}"><div class="lbl">{label}</div><div class="app">{rail(rk)}
<aside class="list"><div class="lt">Sessions<span class="m">all projects ⌄</span></div>{slist(mode)}</aside>
<main>{header(ck)}<div class="conv"><div class="col">{CONV}</div></div>{composer(ck)}</main></div></body></html>'''

import json
V={"y1": ["Sentence-case host, small-caps project \u00b7 sessions 8 \u00b7 subagents +20", ".ph .pa{display:none} .hs{font-size:13px;font-weight:600;letter-spacing:0;text-transform:none;color:var(--muted);margin-top:30px} .ph{margin:26px 0 8px;font-size:11px;letter-spacing:.08em;text-transform:uppercase;font-weight:600;color:var(--faint)} .hs+.pg .ph{margin-top:12px}\n.pg .row:not(.n){margin-left:8px} .pg .row.n{margin-left:28px!important} "], "y2": ["Uppercase host, sentence-case project \u00b7 sessions 0 \u00b7 subagents +24", ".ph .pa{display:none} .hs{font-size:11px;font-weight:600;letter-spacing:.1em;text-transform:uppercase;color:var(--faint);margin-top:34px} .ph{margin:22px 0 6px;font-size:13px;font-weight:500;color:var(--muted)} .hs+.pg .ph{margin-top:12px}\n.pg .row:not(.n){margin-left:0px} .pg .row.n{margin-left:24px!important} "], "y3": ["Mono host, small-caps project \u00b7 sessions 16 \u00b7 subagents +24", ".ph .pa{display:none} .hs{font-family:var(--font-mono);font-size:12px;font-weight:500;letter-spacing:0;text-transform:none;color:var(--muted);margin-top:30px} .ph{margin:22px 0 6px;font-size:12px;font-variant:all-small-caps;letter-spacing:.07em;font-weight:600;color:var(--faint)} .hs+.pg .ph{margin-top:12px}\n.pg .row:not(.n){margin-left:16px} .pg .row.n{margin-left:40px!important} "], "y4": ["Bold host, dim project \u00b7 sessions 8 \u00b7 subagents +16", ".ph .pa{display:none} .hs{font-size:14px;font-weight:700;letter-spacing:-.005em;text-transform:none;color:var(--text);margin-top:32px} .ph{margin:18px 0 6px;font-size:12px;font-weight:500;color:var(--faint)} .hs+.pg .ph{margin-top:12px}\n.pg .row:not(.n){margin-left:8px} .pg .row.n{margin-left:24px!important} "], "y5": ["Quietest: tracked host, plain project, no counts \u00b7 sessions 0 \u00b7 subagents +20", ".ph .pa{display:none} .hs{font-size:10.5px;font-weight:600;letter-spacing:.14em;text-transform:uppercase;color:var(--faint);margin-top:38px} .ph{margin:20px 0 6px;font-size:12.5px;font-weight:600;color:var(--muted)} .hs+.pg .ph{margin-top:12px}\n.pg .row:not(.n){margin-left:0px} .pg .row.n{margin-left:20px!important} .ph .m{display:none}"]}
for k,(t,c) in V.items():
    open(f'dist/{k}.html','w').write(page(f'{k} · {t}','full','comfortable','chips',760,c))
