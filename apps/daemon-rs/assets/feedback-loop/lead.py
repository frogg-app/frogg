#!/usr/bin/env python3
"""Tools for the page-level Lead agent. All writes go through feedback.py / items.py (atomic, flocked).
  lead.py summary [area|status]          compact page overview: items, statuses, areas, threads, recent commits
  lead.py thread <item>                  full conversation(s) of one item
  lead.py say "<markdown>"               reply in the Chat panel
  lead.py post <item> "<markdown>"       post into an item's latest thread as Chat (does not start an agent)
  lead.py delegate <item> "<request>"    open a new thread on <item>; the worker forks a per-item agent for it
  lead.py status <item> <status> [note]  set an item status (blocked: note = what it waits on, e.g. "#163") (done only via `close` with a confirmed action);
                                         iterating (In progress) goes through `start`
  lead.py start <item> [by]              move <item> to In progress and start a per-item agent on it (issue body + notes
                                         as the request); skipped if a thread is already open; exit 3 = refused (reason on stderr)
  lead.py propose "<title>" "<details>" [item ...]   action card with Confirm/Cancel; prints the action id
  lead.py action <actionId>              prints the action's state: proposed | confirmed | cancelled
  lead.py issue "<title>" "<markdown body>" [--labels a,b] [--area X] [--att last|all|none]
                                         open a GitHub issue from the chat and its page item; the chat's screenshots go
                                         on the item (default: the latest reviewer message with attachments)
  lead.py close <actionId> <item ...>    mark items done, only if that action is confirmed and lists them
"""
import json, os, subprocess, sys
T = os.path.dirname(os.path.abspath(__file__))
SITE = os.environ.get('VFL_SITE') or os.path.join(os.path.dirname(T), 'site')
ENV = {**os.environ, 'FEEDBACK_JSON': os.path.join(SITE, 'feedback.json'), 'ITEMS_JSON': os.path.join(SITE, 'items.json')}
ENV.pop('FB_ACTOR', None)
AUTHOR = os.environ.get('FB_AUTHOR') or 'Chat'
def die(m): print(m, file=sys.stderr); sys.exit(2)
def load(n):
    with open(os.path.join(SITE, n)) as f: d = json.load(f)
    return d if isinstance(d, list) else d.get('items' if n == 'items.json' else 'feedback', [])
def fbpy(*a, env=ENV, stdin=None):
    r = subprocess.run(['python3', os.path.join(T, 'feedback.py'), *a], env=env, input=stdin, capture_output=True, text=True)
    if r.returncode: die(r.stderr.strip())
    return r.stdout.strip()
def latest(item):
    fs = [f for f in load('feedback.json') if str(f['itemId']) == str(item)]
    return fs[-1] if fs else None

a = sys.argv[1:]
if not a: die(__doc__)
cmd = a.pop(0)
if cmd == 'summary':
    flt = (a[0].lower() if a else '')
    fb = load('feedback.json'); by = {}
    for f in fb: by.setdefault(str(f['itemId']), []).append(f)
    for it in load('items.json'):
        if flt and flt not in (it.get('area', '') + ' ' + it.get('status', '')).lower(): continue
        th = by.get(str(it['id']), [])
        ts = ','.join(f"{f['id']}:{f['state']}" + (f":{f['agentId'][:8]}" if f.get('agentId') else '') for f in th) or '-'
        gh = (it.get('github') or {}).get('state', '')
        last = next((m['text'] for f in reversed(th) for m in reversed(f.get('messages', [])) if m.get('role') == 'agent' and m.get('author') != 'status' and m.get('text')), '')
        print(f"#{it['id']} [{it.get('status')}] {it.get('area','')} | {it['title'][:70]} | gh:{gh or '-'} | threads:{ts}" + (f" | last agent: {last[:140]!r}" if last else ''))
elif cmd == 'thread':
    for f in load('feedback.json'):
        if str(f['itemId']) != str(a[0]): continue
        print(f"== thread {f['id']} state={f['state']} agent={f.get('agentId','-')}")
        for m in f.get('messages', []): print(f"  [{m['at']}] {m.get('author') or m['role']}: {m.get('text','')}")
elif cmd == 'say':
    f = latest('lead') or die('no lead thread')
    print(fbpy('msg', f['id'], 'agent', AUTHOR, a[0]))
elif cmd == 'post':
    f = latest(a[0]) or die(f'#{a[0]} has no thread; use delegate to start one')
    print(fbpy('msg', f['id'], 'agent', AUTHOR, a[1]))
elif cmd == 'delegate':
    if len(a) < 2: die(__doc__)
    if not any(str(i['id']) == str(a[0]) for i in load('items.json')): die(f'unknown item {a[0]}')
    print(fbpy('add', stdin=json.dumps({'itemId': a[0], 'text': a[1], 'author': 'Chat'})))
    lf = latest('lead')  # visible trace in the Chat right away, even before the summary
    if lf: fbpy('msg', lf['id'], 'agent', AUTHOR, f"Dispatched #{a[0]}: {a[1][:140]}")
elif cmd == 'start' or (cmd == 'status' and len(a) >= 2 and a[1] == 'iterating'):
    if not a: die(__doc__)
    by = (a[1] if cmd == 'start' and len(a) > 1 else AUTHOR)[:60]
    it = next((i for i in load('items.json') if str(i['id']) == str(a[0])), None)
    if not it: die(f'unknown item {a[0]}')
    def refuse(m): print(m, file=sys.stderr); sys.exit(3)
    if (it.get('github') or {}).get('state') == 'closed': refuse(f"#{it['id']} is closed on GitHub; reopen it before starting an agent.")
    th = [f for f in load('feedback.json') if str(f['itemId']) == str(it['id'])]
    live = next((f for f in reversed(th) if f.get('state') in ('new', 'queued', 'in-progress', 'waiting')), None)
    if live: msg = f"already assigned: thread {live['id']} ({live['state']})"
    else:
        body = str(it.get('body') or '').strip(); notes = str(it.get('notes') or '').strip()
        parts = [p for p in (body, notes if notes and notes not in body else '') if p]
        if not parts: refuse(f"#{it['id']} has no issue body or notes for an agent to work from; add details first.")
        req = f"Moved to In progress by {by}. Work on #{it['id']} \"{it['title']}\" from the request below.\n\n" + '\n\n---\nReviewer notes:\n'.join(parts)
        msg = 'started thread ' + json.loads(fbpy('add', stdin=json.dumps({'itemId': str(it['id']), 'text': req, 'author': by})))['id']
    r = subprocess.run(['python3', os.path.join(T, 'items.py'), 'status', str(it['id']), 'iterating', f'moved to In progress by {by}'], env=ENV, capture_output=True, text=True)
    if r.returncode: die(r.stderr.strip())
    print(f"#{it['id']} In progress: {msg}")
elif cmd == 'status':
    if len(a) < 2: die(__doc__)
    if a[1] == 'done': die('use: lead.py close <confirmed actionId> <item...>')
    r = subprocess.run([os.path.join(T, 'set-status.sh'), *a[:3]], env=ENV, capture_output=True, text=True); print(r.stdout or r.stderr)
elif cmd == 'propose':
    if len(a) < 2: die(__doc__)
    f = latest('lead') or die('no lead thread')
    out = json.loads(fbpy('action', f['id'], AUTHOR, json.dumps({'title': a[0], 'details': a[1], 'items': a[2:]})))
    print(out['action']['id'], '(proposed; wait for the reviewer to Confirm before doing it)')
elif cmd == 'action':
    print(fbpy('action-state', a[0]))
elif cmd == 'close':
    act = json.loads(fbpy('action-state', a[0]))
    if act['state'] != 'confirmed': die(f"action {a[0]} is {act['state']}, not confirmed")
    for i in a[1:]:
        if act['items'] and str(i) not in act['items']: die(f'#{i} is not part of action {a[0]}')
        r = subprocess.run(['python3', os.path.join(T, 'items.py'), 'status', str(i), 'done', f'closed by Chat (action {a[0]})'],
                           env={**ENV, 'FB_ACTOR': 'reviewer'}, capture_output=True, text=True); print(r.stdout.strip() or r.stderr.strip())
elif cmd == 'issue':
    def opt(k, d=None):
        if k in a: i = a.index(k); v = a[i+1] if i + 1 < len(a) else ''; del a[i:i+2]; return v
        return d
    labels, ar, mode = opt('--labels', ''), opt('--area', ''), opt('--att', 'last')
    if len(a) < 2: die(__doc__)
    title, bodymd = a[0], a[1]
    msgs = [m for f in load('feedback.json') if str(f['itemId']) == 'lead' for m in f.get('messages', []) if m.get('role') == 'reviewer' and m.get('attachments')]
    atts = [] if mode == 'none' else [x for m in msgs for x in m['attachments']] if mode == 'all' else (msgs[-1]['attachments'] if msgs else [])
    repo = os.environ.get('VFL_GH_REPO') or '@VFL_GH_REPO@'
    if os.environ.get('VFL_GH_DRYRUN') == '1': num, url = os.environ.get('VFL_GH_DRYRUN_NUM', '9999'), f'https://github.com/{repo}/issues/dry-run'
    else:
        r = subprocess.run(['gh', 'issue', 'create', '--repo', repo, '--title', title, '--body-file', '-', *(['--label', labels] if labels else [])], input=bodymd, capture_output=True, text=True)
        if r.returncode: die(r.stderr.strip())
        url = r.stdout.strip().splitlines()[-1]; num = url.rstrip('/').rsplit('/', 1)[-1]
    if atts:
        bodymd = bodymd.rstrip() + f'\n\nScreenshots: see the review page item #{num} ({len(atts)} attached in the page chat).'
        if os.environ.get('VFL_GH_DRYRUN') != '1':
            subprocess.run(['gh', 'issue', 'edit', num, '--repo', repo, '--body-file', '-'], input=bodymd, capture_output=True, text=True)
    from_lines = bodymd
    up = {'title': title, 'area': ar or 'GitHub', 'body': from_lines, 'notes': from_lines[:600], 'source': 'chat', 'status': 'open',
          'github': {'number': int(num) if str(num).isdigit() else num, 'url': url, 'state': 'open', 'labels': [l for l in labels.split(',') if l]}}
    if atts: up['attachments'] = atts
    r = subprocess.run(['python3', os.path.join(T, 'items.py'), 'upsert', str(num), json.dumps(up)], env=ENV, capture_output=True, text=True)
    if r.returncode: die(r.stderr.strip())
    print(f'#{num} {url} ({len(atts)} attachment(s) on the page item)')
else: die(__doc__)
