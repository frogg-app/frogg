import json
s=open('gen11.py').read()
s=s[:s.index("X1=")]
def v(host,proj,L,N,extra=''):
    return f""".ph .pa{{display:none}} .hs{{{host}}} .ph{{{proj}}} .hs+.pg .ph{{margin-top:12px}}
.pg .row:not(.n){{margin-left:{L}px}} .pg .row.n{{margin-left:{L+N}px!important}} {extra}"""
V={
'y1':('Sentence-case host, small-caps project · sessions 8 · subagents +20',
 'font-size:13px;font-weight:600;letter-spacing:0;text-transform:none;color:var(--muted);margin-top:30px',
 'margin:26px 0 8px;font-size:11px;letter-spacing:.08em;text-transform:uppercase;font-weight:600;color:var(--faint)',8,20),
'y2':('Uppercase host, sentence-case project · sessions 0 · subagents +24',
 'font-size:11px;font-weight:600;letter-spacing:.1em;text-transform:uppercase;color:var(--faint);margin-top:34px',
 'margin:22px 0 6px;font-size:13px;font-weight:500;color:var(--muted)',0,24),
'y3':('Mono host, small-caps project · sessions 16 · subagents +24',
 'font-family:var(--font-mono);font-size:12px;font-weight:500;letter-spacing:0;text-transform:none;color:var(--muted);margin-top:30px',
 'margin:22px 0 6px;font-size:12px;font-variant:all-small-caps;letter-spacing:.07em;font-weight:600;color:var(--faint)',16,24),
'y4':('Bold host, dim project · sessions 8 · subagents +16',
 'font-size:14px;font-weight:700;letter-spacing:-.005em;text-transform:none;color:var(--text);margin-top:32px',
 'margin:18px 0 6px;font-size:12px;font-weight:500;color:var(--faint)',8,16),
'y5':('Quietest: tracked host, plain project, no counts · sessions 0 · subagents +20',
 'font-size:10.5px;font-weight:600;letter-spacing:.14em;text-transform:uppercase;color:var(--faint);margin-top:38px',
 'margin:20px 0 6px;font-size:12.5px;font-weight:600;color:var(--muted)',0,20,'.ph .m{display:none}'),
}
s+="import json\nV="+json.dumps({k:[t,v(h,p,L,N,*e)] for k,(t,h,p,L,N,*e) in V.items()})+"\n"
s+="""for k,(t,c) in V.items():
    open(f'dist/{k}.html','w').write(page(f'{k} · {t}','full','comfortable','chips',760,c))
"""
open('gen12.py','w').write(s)
