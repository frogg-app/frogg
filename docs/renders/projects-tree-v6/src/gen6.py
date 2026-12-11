import glob, os, html
D='/home/frogg/.frogg/discord-triage/wt-projects-tree/apps/client/ui/assets/status-icons/'
ICON={'working':'working.svg','needs':'permission.svg','failed':'failed.svg','idle':'idle.svg','unread':'review.svg'}
svg={k:open(D+f).read().strip() for k,f in ICON.items()}
css=''.join(f'<link rel="stylesheet" href="/{os.path.basename(c)}">' for c in sorted(glob.glob('dist/*.css')))
# (project, host, provider, account, title, status, minutes ago)
S=[('frogg','frogg-dev','Claude','paz','UX research: sidebar spacing & status','working',0),
('frogg','frogg-dev','Claude','paz','DISCORD: Projects tab UX renders','unread',1),
('frogg','frogg-dev','Claude','Steve','Fix Next lint and CI build','needs',4),
('frogg','frogg-dev','Codex','Steve 2','Find pushed worktrees and merge','failed',60),
('frogg','frogg-dev','Claude','paz','Modular UI write-up','unread',900),
('frogg','frogg-dev','Claude','paz','Usage visibility: context, weekly','idle',1500),
('frogg','macbook','Claude','Steve','Mac Leptos panic after alt-tab','working',2),
('frogg','macbook','Codex','Steve','Agent push notifications (mobile)','idle',2900),
('feedback-loop','frogg-dev','Claude','paz','VFL keepalive','working',3),
('feedback-loop','frogg-dev','Claude','paz','VFL base (do not use)','idle',2900),
('scratchpad','macbook','Codex','Steve','Try the new Codex model','needs',30)]
PRI={'unread':0,'needs':1,'failed':2,'working':3,'idle':4}
LBL={'working':'Working','needs':'Needs attention','unread':'Unread','failed':'Failed','idle':'Idle'}
COL={'working':'#38bdf8','needs':'#fbbf24','unread':'#4ade80','failed':'#f87171','idle':'#56636d'}
def key(s): return (0 if s[5]=='unread' else 1, s[6] if s[5]=='unread' else 0, PRI[s[5]], s[6])
def ago(m): return 'now' if m<1 else f'{m}m' if m<60 else f'{m//60}h' if m<1440 else f'{m//1440}d'
def av(a): return f'<span class="av av-{a.replace(" ","")}" title="{a}">{"".join(w[0] for w in a.split())[:2]}</span>'
def pv(p): return f'<span class="pv" title="{p}">{"✳" if p=="Claude" else "◎"}</span>'
def ic(s): return f'<span class="ic st-{s}" title="{LBL[s]}">{svg[s]}</span>'
def row(s,right='',sub=''):
    return f'<div class="row {"unread" if s[5]=="unread" else ""}">{ic(s[5])}<div class="mid"><div class="t">{html.escape(s[4])}</div>{f"<div class=sub>{sub}</div>" if sub else ""}</div>{right}</div>'
def group(items,k): 
    out={}; [out.setdefault(k(s),[]).append(s) for s in items]; return out
def page(name,body,legend):
    return f'''<!doctype html><html data-theme="dark"><head><meta charset=utf-8>{css}<style>
body{{margin:0;background:var(--bg2,var(--bg));font-family:var(--font-body);color:var(--text);width:340px}}
.wrap{{padding:20px 10px 24px}} .ph{{display:flex;align-items:center;gap:10px;padding:0 12px;margin:28px 0 8px;font-size:13px;font-weight:600;color:var(--muted)}}
.wrap>.ph:first-child,.wrap>.hs:first-child{{margin-top:4px}}
.pa{{width:18px;height:18px;border-radius:5px;display:grid;place-items:center;font-size:10px;font-weight:700;background:color-mix(in srgb,var(--mint) 16%,transparent);color:var(--mint)}}
.ph .m{{margin-left:auto;font-weight:400;font-size:12px;color:var(--faint);display:flex;gap:8px;align-items:center}}
.hh{{display:flex;align-items:center;gap:8px;padding:0 12px 0 40px;margin:12px 0 4px;font-size:12px;color:var(--faint)}}
.hh .m{{margin-left:auto;display:flex;gap:6px;align-items:center}}
.hs{{font-size:11px;letter-spacing:.06em;text-transform:uppercase;color:var(--faint);padding:0 12px;margin:32px 0 0;display:flex;gap:8px}}
.row{{display:flex;align-items:center;gap:12px;min-height:38px;padding:0 12px;margin:0 0 4px;border-radius:8px}}
.row .mid{{flex:1;min-width:0}} .t{{font-size:14px;line-height:20px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:color-mix(in srgb,var(--text) 82%,transparent)}}
.sub{{font-size:12px;line-height:16px;color:var(--faint);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:2px}}
.row:has(.sub){{min-height:52px;margin-bottom:6px}}
.row.unread .t{{color:var(--text);font-weight:600}}
.row.unread{{background:color-mix(in srgb,#4ade80 7%,transparent)}}
.row.unread::after{{content:"";width:6px;height:6px;border-radius:50%;background:#4ade80;flex:0 0 6px}}
.ic{{width:16px;height:16px;flex:0 0 16px;display:block}} .ic svg{{display:block}}
.tm{{font-size:12px;color:var(--faint);flex:0 0 auto}}
.av{{width:20px;height:20px;border-radius:50%;display:grid;place-items:center;font-size:9.5px;font-weight:700;flex:0 0 20px;color:#0d1117}}
.av-paz{{background:#c4b5fd}} .av-Steve{{background:#fdba74}} .av-Steve2{{background:#93c5fd}}
.pv{{font-size:12px;color:var(--muted);width:14px;text-align:center;flex:0 0 14px}}
.leg{{margin:28px 12px 0;padding-top:14px;border-top:1px solid color-mix(in srgb,var(--text) 8%,transparent);font-size:11px;color:var(--faint);line-height:18px}}
</style></head><body><div class="wrap">{body}<div class="leg">{legend}</div></div></body></html>'''
srt=lambda xs: sorted(xs,key=key)
pa=lambda p: f'<span class="pa">{p[0].upper()}</span>'
legend='✳ Claude · ◎ Codex · icon = status · ● green = unread'
# r1: Project → Host headers; row: status, title, provider mark, account avatar
b=''
for p,xs in group(S,lambda s:s[0]).items():
    b+=f'<div class="ph">{pa(p)}{p}<span class="m">{len(xs)}</span></div>'
    for h,ys in group(xs,lambda s:s[1]).items():
        b+=f'<div class="hh">⌂ {h}</div>'
        for s in srt(ys): b+=row(s,f'{pv(s[2])}{av(s[3])}')
open('dist/r1.html','w').write(page('r1',b,legend))
# r2: Project header with host+provider+account shared at group level ("frogg-dev · ✳ · paz"); split by that tuple
b=''
for p,xs in group(S,lambda s:s[0]).items():
    b+=f'<div class="ph">{pa(p)}{p}<span class="m">{len(xs)}</span></div>'
    for (h,pr,a),ys in group(xs,lambda s:(s[1],s[2],s[3])).items():
        b+=f'<div class="hh">{h} · {pr}<span class="m">{av(a)}</span></div>'
        for s in srt(ys): b+=row(s,f'<span class="tm">{ago(s[6])}</span>')
open('dist/r2.html','w').write(page('r2',b,'Group line = host · provider · account. '+'icon = status · ● green = unread'))
# r3: Host sections → Project headers; row: two lines (title / provider · account)
b=''
for h,xs in group(S,lambda s:s[1]).items():
    b+=f'<div class="hs">{h}</div>'
    for p,ys in group(xs,lambda s:s[0]).items():
        b+=f'<div class="ph" style="margin-top:14px">{pa(p)}{p}<span class="m">{len(ys)}</span></div>'
        for s in srt(ys): b+=row(s,f'<span class="tm">{ago(s[6])}</span>',f'{s[2]} · {s[3]}')
open('dist/r3.html','w').write(page('r3',b,'Section = host · second line = provider · account · icon = status'))
# r4: Project header states its defaults (host · provider · account); rows show only exceptions
b=''
for p,xs in group(S,lambda s:s[0]).items():
    from collections import Counter
    dh=Counter(s[1] for s in xs).most_common(1)[0][0]; dp=Counter(s[2] for s in xs).most_common(1)[0][0]; da=Counter(s[3] for s in xs).most_common(1)[0][0]
    b+=f'<div class="ph">{pa(p)}{p}<span class="m">{dh} · {dp} {av(da)}</span></div>'
    for s in srt(xs):
        ex=[v for v,d in ((s[1],dh),(s[2],dp)) if v!=d]
        b+=row(s,av(s[3]) if s[3]!=da else '<span style="width:20px;flex:0 0 20px"></span>',' · '.join(ex))
open('dist/r4.html','w').write(page('r4',b,'Header = project + its usual host · provider · account; rows show only what differs. icon = status'))
