#!/usr/bin/env python3
"""Tools for the page-level Lead agent. All writes go through feedback.py / items.py (atomic, flocked).
  lead.py summary [area|status]          compact page overview: items, statuses, areas, threads, recent commits
  lead.py thread <item>                  full conversation(s) of one item
  lead.py say "<markdown>"               reply in the Lead chat
  lead.py post <item> "<markdown>"       post into an item's latest thread as Lead (does not start an agent)
  lead.py delegate <item> "<request>"    open a new thread on <item>; the worker forks a per-item agent for it
  lead.py status <item> <status> [note]  set an item status (done only via `close` with a confirmed action)
  lead.py propose "<title>" "<details>" [item ...]   action card with Confirm/Cancel; prints the action id
  lead.py action <actionId>              prints the action's state: proposed | confirmed | cancelled
  lead.py close <actionId> <item ...>    mark items done, only if that action is confirmed and lists them
"""
import json, os, subprocess, sys
T = os.path.dirname(os.path.abspath(__file__))
SITE = os.environ.get('VFL_SITE') or os.path.join(os.path.dirname(T), 'site')
ENV = {**os.environ, 'FEEDBACK_JSON': os.path.join(SITE, 'feedback.json'), 'ITEMS_JSON': os.path.join(SITE, 'items.json')}
ENV.pop('FB_ACTOR', None)
AUTHOR = os.environ.get('FB_AUTHOR') or 'Lead'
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
    print(fbpy('add', stdin=json.dumps({'itemId': a[0], 'text': a[1], 'author': 'Lead'})))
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
        r = subprocess.run(['python3', os.path.join(T, 'items.py'), 'status', str(i), 'done', f'closed by Lead (action {a[0]})'],
                           env={**ENV, 'FB_ACTOR': 'reviewer'}, capture_output=True, text=True); print(r.stdout.strip() or r.stderr.strip())
else: die(__doc__)
