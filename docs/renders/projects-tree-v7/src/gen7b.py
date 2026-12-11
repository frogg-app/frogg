import glob, os, html, re
from collections import Counter
D='/home/frogg/.frogg/discord-triage/wt-projects-tree/apps/client/ui/assets/status-icons/'
ICON={'working':'working.svg','needs':'permission-alt.svg','failed':'failed.svg','idle':'idle.svg','unread':'review.svg'}
svg={k:open(D+f).read().strip() for k,f in ICON.items()}
def logo(n): s=open(f'logo-{n}.svg').read(); return re.sub(r'<title>.*?</title>','',re.sub(r'(height|width)="1em"','',s.replace('style="flex:none;line-height:1"','')))
LG={'Claude':logo('claude'),'Codex':logo('codex')}
BRAND={'Claude':'#d97757','Codex':'#e6edf3'}
css=''.join(f'<link rel="stylesheet" href="/{os.path.basename(c)}">' for c in sorted(glob.glob('dist/*.css')))
# project, host, provider, account, title, status, mins, subagents[(title,status,provider)]
S=[('frogg','frogg-dev','Claude','paz','UX research: sidebar spacing & status','working',0,[('Explore: reference sidebars','working','Claude'),('Render variants','idle','Claude')]),
('frogg','frogg-dev','Claude','paz','DISCORD: Projects tab UX renders','unread',1,[]),
('frogg','frogg-dev','Claude','Steve','Fix Next lint and CI build','needs',4,[('Run CI locally','needs','Claude')]),
('frogg','frogg-dev','Codex','Steve 2','Find pushed worktrees and merge','failed',60,[]),
('frogg','frogg-dev','Claude','paz','Modular UI write-up','unread',900,[]),
('frogg','frogg-dev','Claude','paz','Usage visibility: context, weekly','idle',1500,[]),
('frogg','macbook','Claude','Steve','Mac Leptos panic after alt-tab','working',2,[('Bisect alt-tab panic','working','Codex'),('Read crash logs','failed','Claude')]),
('frogg','macbook','Codex','Steve','Agent push notifications (mobile)','idle',2900,[]),
('feedback-loop','frogg-dev','Claude','paz','VFL keepalive','working',3,[]),
('feedback-loop','frogg-dev','Claude','paz','VFL base (do not use)','idle',2900,[]),
('scratchpad','macbook','Codex','Steve','Try the new Codex model','needs',30,[])]
PRI={'unread':0,'needs':1,'failed':2,'working':3,'idle':4}
def key(s): return (0 if s[5]=='unread' else 1, s[6] if s[5]=='unread' else 0, PRI[s[5]], s[6])
srt=lambda xs: sorted(xs,key=key)
def ago(m): return 'now' if m<1 else f'{m}m' if m<60 else f'{m//60}h' if m<1440 else f'{m//1440}d'
def ic(s,c=''): return f'<span class="ic {c}">{svg[s]}</span>'
def lg(p,mode): return f'<span class="lg {mode}" style="--b:{BRAND[p]}" title="{p}">{LG[p]}</span>'
def grp(items,k): out={}; [out.setdefault(k(s),[]).append(s) for s in items]; return out
pa=lambda p: f'<span class="pa">{p[0].upper()}</span>'
def row(st,title,right='',sub='',nested=False,unread=False):
    return f'<div class="row{" n" if nested else ""}{" unread" if unread else ""}">{ic(st)}<div class="mid"><div class="t">{html.escape(title)}</div>{f"<div class=sub>{sub}</div>" if sub else ""}</div>{right}</div>'
def subs(s,right=lambda sp:''):
    return ''.join(row(st,t,right(sp),nested=True) for t,st,sp in sorted(s[7],key=lambda x:PRI[x[1]]))
def page(body,legend):
    return f'''<!doctype html><html data-theme="dark"><head><meta charset=utf-8>{css}<style>
body{{margin:0;background:var(--bg2,var(--bg));font-family:var(--font-body);color:var(--text);width:340px}}
.wrap{{padding:20px 10px 24px}}
.ph{{display:flex;align-items:center;gap:10px;padding:0 12px;margin:28px 0 8px;font-size:13px;font-weight:600;color:var(--muted)}}
.wrap>.ph:first-child,.wrap>.hs:first-child{{margin-top:4px}}
.pa{{width:18px;height:18px;border-radius:5px;display:grid;place-items:center;font-size:10px;font-weight:700;background:color-mix(in srgb,var(--mint) 16%,transparent);color:var(--mint)}}
.ph .m{{margin-left:auto;font-weight:400;font-size:12px;color:var(--faint);display:flex;gap:6px;align-items:center}}
.ah{{padding:0 12px 0 40px;margin:14px 0 4px;font-size:12px;color:var(--faint)}}
.hs{{font-size:11px;letter-spacing:.06em;text-transform:uppercase;color:var(--faint);padding:0 12px;margin:36px 0 0}}
.row{{display:flex;align-items:center;gap:12px;min-height:38px;padding:0 12px;margin:0 0 4px;border-radius:8px}}
.row:has(.sub){{min-height:52px;margin-bottom:6px}}
.row.n{{min-height:30px;margin:-2px 0 4px 28px;gap:10px}} .row.n .t{{font-size:13px;color:var(--muted)}} .row.n .ic{{width:14px;height:14px;flex-basis:14px}} .row.n .ic svg{{width:14px;height:14px}}
.mid{{flex:1;min-width:0}} .t{{font-size:14px;line-height:20px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:color-mix(in srgb,var(--text) 82%,transparent)}}
.sub{{font-size:12px;line-height:16px;color:var(--faint);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;margin-top:2px;display:flex;align-items:center;gap:6px}}
.row.unread{{background:color-mix(in srgb,#4ade80 8%,transparent)}} .row.unread .t{{color:var(--text);font-weight:600}}
.ic{{width:16px;height:16px;flex:0 0 16px;display:block}} .ic svg{{display:block}}
.tm{{font-size:12px;color:var(--faint);flex:0 0 auto;min-width:26px;text-align:right}}
.lg{{display:inline-flex;width:13px;height:13px;flex:0 0 13px}} .lg svg{{width:100%;height:100%}}
.lg.mono{{color:var(--faint)}} .lg.brand{{color:var(--b)}} .lg.big{{width:15px;height:15px;flex-basis:15px}}
.leg{{margin:28px 12px 0;padding-top:14px;border-top:1px solid color-mix(in srgb,var(--text) 8%,transparent);font-size:11px;color:var(--faint);line-height:18px}}
</style></head><body><div class="wrap">{body}<div class="leg">{legend}</div></div></body></html>'''
def sv(n,b,l): open(f'dist/{n}b.html','w').write(page(b,l))
# s1 (r3): host → project; second line = mono logo + account name
b=''
for h,xs in grp(S,lambda s:s[1]).items():
    b+=f'<div class="hs">{h}</div>'
    for p,ys in grp(xs,lambda s:s[0]).items():
        b+=f'<div class="ph" style="margin-top:14px">{pa(p)}{p}<span class="m">{len(ys)}</span></div>'
        for s in srt(ys):
            b+=row(s[5],s[4],f'<span class="tm">{ago(s[6])}</span>',f'{lg(s[2],"mono")}{s[3]}',unread=s[5]=='unread')
            b+=subs(s,lambda sp,s=s: lg(sp,'mono') if sp!=s[2] else '')
sv('s1',b,'Section = host · second line = provider logo + account · subagent logo only if it differs')
# s2 (r3): host → project → account subheader; single-line rows, brand logo on right
b=''
for h,xs in grp(S,lambda s:s[1]).items():
    b+=f'<div class="hs">{h}</div>'
    for p,ys in grp(xs,lambda s:s[0]).items():
        b+=f'<div class="ph" style="margin-top:14px">{pa(p)}{p}<span class="m">{len(ys)}</span></div>'
        for a,zs in grp(srt(ys),lambda s:s[3]).items():
            b+=f'<div class="ah">{a}</div>'
            for s in zs:
                b+=row(s[5],s[4],f'{lg(s[2],"brand big")}<span class="tm">{ago(s[6])}</span>',unread=s[5]=='unread')
                b+=subs(s,lambda sp: lg(sp,'brand'))
sv('s2',b,'Section = host · quiet label = account · brand logo = provider')
# s3 (r4): header carries usual host · logo · account; rows show only exceptions (mono logo / text)
def defaults(xs): return [Counter(s[i] for s in xs).most_common(1)[0][0] for i in (1,2,3)]
b=''
for p,xs in grp(S,lambda s:s[0]).items():
    dh,dp,da=defaults(xs)
    b+=f'<div class="ph">{pa(p)}{p}<span class="m">{dh} · {lg(dp,"mono")} · {da}</span></div>'
    for s in srt(xs):
        ex=([s[1]] if s[1]!=dh else [])+([s[3]] if s[3]!=da else [])
        sub=(lg(s[2],'mono') if s[2]!=dp else '')+' · '.join(ex)
        b+=row(s[5],s[4],'',sub,unread=s[5]=='unread')
        b+=subs(s,lambda sp,dp=s[2]: lg(sp,'mono') if sp!=dp else '')
sv('s3',b,'Header = project + usual host · provider · account; rows only show what differs')
# s4 (r4): header = host · account defaults; brand logo at the start of every row's right edge, exceptions as text
b=''
for p,xs in grp(S,lambda s:s[0]).items():
    dh,dp,da=defaults(xs)
    b+=f'<div class="ph">{pa(p)}{p}<span class="m">{dh} · {da}</span></div>'
    for s in srt(xs):
        ex=([s[1]] if s[1]!=dh else [])+([s[3]] if s[3]!=da else [])
        b+=row(s[5],s[4],lg(s[2],'brand big'),' · '.join(ex),unread=s[5]=='unread')
        b+=subs(s,lambda sp: lg(sp,'brand'))
sv('s4',b,'Header = project + usual host · account · brand logo on every row = provider; rows only show what differs')
