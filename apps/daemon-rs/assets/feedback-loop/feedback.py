#!/usr/bin/env python3
"""Atomic edits to @VFL_ROOT@/site/feedback.json (shares flock with nothing else; own lock).
  feedback.py add                      (JSON {itemId,text,author} on stdin; prints new entry)
  feedback.py state <fid> <new|queued|in-progress|addressed|failed> [note] [--agent ID] [--agent-name NAME] [--renders]
  feedback.py review <fid> "<summary>" [--renders]   (agent finished: thread goes to In review; --renders stamps rendersRefreshedAt)
  feedback.py approve <fid> [note]     (reviewer only, via the page: In review -> addressed)
  feedback.py addressed ...            (agents: treated as review; only FB_ACTOR=reviewer may mark addressed)
  feedback.py msg <fid> <reviewer|agent> <author> <text>   (reviewer msg on addressed/failed reopens it)
  feedback.py action <fid> <author> '<json {title,details,items}>'   (lead proposes an action card; prints action id)
  feedback.py decide <actionId> <confirmed|cancelled>   (reviewer only, via the page)
  feedback.py ack <fid> <text>        (worker: live status line for an unanswered message: received / queued / working / stalled)
  feedback.py forwarded <fid>          (mark reviewer messages as delivered to an agent)
  feedback.py cancelled <fid> <by>     (reviewer cancelled the agent's task from the Board: thread -> failed, 'Task cancelled by <by>' chip)
  feedback.py moved <itemId> <text>  (board move: status chip in the item's latest thread; a thread-less item gets a 'note' thread, which no agent picks up)
  feedback.py list [itemId]
  feedback.py migrate-origin           (one-off, idempotent: infer origin metadata on messages that have none)
Every new message gets origin metadata (#176): origin (user|agent|system|integration), author, authorId, via
(page|api|script|discord|github) and onBehalfOf for relays. Callers set it with FB_META='<json>' (the server does,
from the session); otherwise it comes from FB_ORIGIN / FB_AUTHOR_ID / FB_VIA / FB_ON_BEHALF_OF, and a reviewer-role
message from a script is recorded as relayed (origin agent), never as the signed-in user.
"""
import json, os, sys, fcntl, datetime, tempfile, secrets
ATT = json.loads(os.environ.get('FB_ATTACHMENTS') or '[]')[:10]
F = os.environ.get('FEEDBACK_JSON', '@VFL_ROOT@/site/feedback.json')
STATES = {'new', 'queued', 'in-progress', 'waiting', 'in-review', 'addressed', 'failed'}
REVIEWER = os.environ.get('FB_ACTOR') == 'reviewer'
META = json.loads(os.environ.get('FB_META') or '{}')
def users():
    p = os.path.join(os.environ.get('VFL_AUTH_DIR') or os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(F))), 'auth'), 'users.json')
    try: return set(json.load(open(p)).get('users', {}))
    except Exception: return set()
def stamp(m):
    """Origin metadata for a message this call created."""
    if 'origin' in m: return
    if m.get('author') == 'status' or m.get('decision') is not None and not META:
        m.update(origin='system', via='script'); return
    if META:
        for k in ('origin', 'author', 'authorId', 'via', 'onBehalfOf'):
            if META.get(k) and not (k == 'author' and m.get('author') == 'status'): m[k] = str(META[k])[:80]
        m.setdefault('origin', 'agent'); m.setdefault('via', 'api'); return
    m['origin'] = os.environ.get('FB_ORIGIN') or 'agent'
    m['authorId'] = os.environ.get('FB_AUTHOR_ID') or os.environ.get('FROGG_AGENT_ID') or m.get('author') or 'agent'
    m['via'] = os.environ.get('FB_VIA') or 'script'
    if m.get('role') == 'reviewer' and m['origin'] != 'user':
        m['onBehalfOf'] = os.environ.get('FB_ON_BEHALF_OF') or 'reviewer'
def infer(m, known):
    """Legacy messages: best guess, and anything unproven renders on the left."""
    if 'origin' in m: return False
    a = str(m.get('author') or '')
    if a == 'status' or m.get('status'): m.update(origin='system', via='script')
    elif m.get('role') == 'agent': m.update(origin='agent', authorId=a or 'agent', via='script')
    elif a.lower() in known: m.update(origin='user', authorId=a.lower(), via='page')
    elif a in ('', 'reviewer'): m.update(origin='user', author='unknown', authorId='unknown', via='page')
    else: m.update(origin='agent', authorId=a, via='api', onBehalfOf='unknown')
    return True
def now(): return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds').replace('+00:00', 'Z')
def die(m): print(m, file=sys.stderr); sys.exit(2)
def opt(a, k):
    if k in a:
        i = a.index(k); v = a[i+1] if i+1 < len(a) else ''; del a[i:i+2]; return v
    return None
def flag(a, k):
    if k in a: a.remove(k); return True
    return False
a = sys.argv[1:]
if not a: die(__doc__)
cmd = a.pop(0)
with open(F + '.lock', 'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d = json.load(open(F)) if os.path.exists(F) else {'feedback': []}
    fb = d.setdefault('feedback', [])
    out = None
    before = {id(m) for x in fb for m in x.get('messages', [])}
    if cmd == 'migrate-origin':
        known = users(); n = sum(infer(m, known) for x in fb for m in x.get('messages', []))
        if not n: print('migrate-origin: nothing to do'); sys.exit(0)
        out = {'migrated': n}
    if cmd == 'list':
        print(json.dumps([x for x in fb if not a or x['itemId'] == a[0]], indent=1)); sys.exit(0)
    if cmd == 'migrate-origin': pass
    elif cmd == 'add':
        e = json.load(sys.stdin)
        out = {'id': 'f' + secrets.token_hex(4), 'itemId': str(e['itemId']), 'text': str(e['text']),
               'author': str(e.get('author') or '')[:60], 'createdAt': now(), 'state': 'new', 'history': []}
        out['messages'] = [{'role': 'reviewer', 'author': out['author'] or 'reviewer', 'text': out['text'], 'at': out['createdAt'], 'forwarded': False, **({'attachments': ATT} if ATT else {})}]
        fb.append(out)
    elif cmd == 'cancelled':
        if len(a) < 2: die(__doc__)
        out = next((x for x in fb if x['id'] == a[0]), None)
        if not out: die(f'no feedback {a[0]}')
        t = now(); txt = f'Task cancelled by {str(a[1])[:60]}'
        out['state'] = 'failed'; out['note'] = txt
        out.setdefault('history', []).append({'state': 'failed', 'at': t, 'note': txt})
        out.setdefault('messages', []).append({'role': 'reviewer', 'author': 'status', 'status': 'failed', 'text': txt, 'at': t, 'forwarded': True})
    elif cmd == 'moved':
        if len(a) < 2: die(__doc__)
        t = now(); chip = {'role': 'reviewer', 'author': 'status', 'status': 'moved', 'text': str(a[1])[:200], 'at': t, 'forwarded': True}
        out = next((x for x in reversed(fb) if x['itemId'] == str(a[0])), None)
        if out: out.setdefault('messages', []).append(chip)
        else:
            out = {'id': 'f' + secrets.token_hex(4), 'itemId': str(a[0]), 'text': '', 'author': 'status', 'createdAt': t, 'state': 'note', 'history': [], 'messages': [chip]}
            fb.append(out)
    elif cmd in ('state', 'addressed', 'review', 'approve'):
        agent = opt(a, '--agent'); aname = opt(a, '--agent-name'); renders = flag(a, '--renders')
        if cmd == 'approve':
            if not REVIEWER: die('approve is reviewer-only')
            a.insert(1, 'addressed')
        elif cmd in ('addressed', 'review'): a.insert(1, 'in-review')
        if len(a) > 1 and a[1] == 'addressed' and not REVIEWER: a[1] = 'in-review'  # agents never close threads
        if len(a) < 2 or a[1] not in STATES: die(__doc__)
        out = next((x for x in fb if x['id'] == a[0]), None)
        if not out: die(f'no feedback {a[0]}')
        out['state'] = a[1]; t = now()
        if len(a) > 2: out['note'] = a[2]
        if agent: out['agentId'] = agent
        if aname: out['agentName'] = aname
        if a[1] == 'in-progress': out.setdefault('startedAt', t)
        if a[1] == 'addressed': out['addressedAt'] = t
        if a[1] == 'in-review': out['reviewAt'] = t
        if renders: out['rendersRefreshedAt'] = t
        msgs = out.setdefault('messages', [])
        if a[1] == 'in-progress' and agent and not any(m.get('status') == 'in-progress' and m.get('agentId') == agent for m in msgs):
            msgs.append({'role': 'agent', 'author': 'status', 'status': 'in-progress', 'agentId': agent, 'text': f'In progress, agent {agent[:8]}', 'at': t})
        elif a[1] in ('addressed', 'failed', 'in-review') and msgs and msgs[-1].get('author') == 'status' and msgs[-1].get('status') == a[1] and msgs[-1].get('text', '').endswith(a[2] if len(a) > 2 else ''):
            pass
        elif a[1] == 'waiting':
            if not (msgs and msgs[-1].get('status') == 'waiting'):
                msgs.append({'role': 'agent', 'author': 'status', 'status': 'waiting', 'text': 'Waiting on you: approve or request changes', 'at': t})
        elif a[1] == 'in-review':
            msgs.append({'role': 'agent', 'author': 'status', 'status': 'in-review', 'text': 'In review' + (': ' + a[2] if len(a) > 2 and a[2] else ''), 'at': t})
        elif a[1] == 'addressed':
            msgs.append({'role': 'reviewer' if REVIEWER else 'agent', 'author': 'status', 'status': 'addressed', 'text': ('Approved' if cmd == 'approve' else 'Addressed') + (': ' + a[2] if len(a) > 2 and a[2] else ''), 'at': t})
            if cmd == 'approve' and os.environ.get('FB_ACTOR_EMAIL'): out['approvedBy'] = os.environ['FB_ACTOR_EMAIL']; msgs[-1]['by'] = out['approvedBy']; msgs[-1]['text'] += ' by ' + out['approvedBy']
        elif a[1] == 'failed':
            msgs.append({'role': 'agent', 'author': 'status', 'status': 'failed', 'text': 'Failed' + (': ' + a[2] if len(a) > 2 and a[2] else ''), 'at': t})
        out.setdefault('history', []).append({'state': a[1], 'at': t, **({'note': a[2]} if len(a) > 2 else {}), **({'agentId': agent} if agent else {})})
    elif cmd == 'msg':
        if len(a) < 4 or a[1] not in ('reviewer', 'agent'): die(__doc__)
        out = next((x for x in fb if x['id'] == a[0]), None)
        if not out: die(f'no feedback {a[0]}')
        text = a[3].strip()[:4000]
        if not text and not ATT: die('empty')
        t = now(); m = {'role': a[1], 'author': a[2][:60] or a[1], 'text': text, 'at': t}
        if ATT: m['attachments'] = ATT
        msgs = out.setdefault('messages', [])
        if a[1] == 'reviewer':
            m['forwarded'] = False
            msgs.append(m)
            if out['state'] in ('addressed', 'failed', 'in-review'):
                cr = out['state'] == 'in-review'
                out['state'] = 'new'; out.setdefault('history', []).append({'state': 'new', 'at': t, 'note': 'changes requested' if cr else 'reopened by reviewer reply'})
                msgs.insert(len(msgs) - 1, {'role': 'reviewer', 'author': 'status', 'status': 'changes', 'text': 'Changes requested' if cr else 'Reopened', 'at': t})
        else: msgs.append(m)
        out = {'entry': out['id'], 'message': m}
    elif cmd == 'action':
        if len(a) < 3: die(__doc__)
        out = next((x for x in fb if x['id'] == a[0]), None)
        if not out: die(f'no feedback {a[0]}')
        spec = json.loads(a[2]); t = now(); aid = 'a' + secrets.token_hex(4)
        act = {'id': aid, 'title': str(spec.get('title', ''))[:200], 'details': str(spec.get('details', ''))[:4000],
               'items': [str(i) for i in (spec.get('items') or [])][:100], 'state': 'proposed', 'proposedAt': t}
        if not act['title']: die('action needs a title')
        out.setdefault('messages', []).append({'role': 'agent', 'author': a[1][:60] or 'Chat', 'text': '', 'at': t, 'action': act})
        out = {'entry': out['id'], 'action': act}
    elif cmd == 'decide':
        if not REVIEWER: die('decide is reviewer-only')
        if len(a) < 2 or a[1] not in ('confirmed', 'cancelled'): die(__doc__)
        hit = None
        for x in fb:
            for m in x.get('messages', []):
                if (m.get('action') or {}).get('id') == a[0]: hit = (x, m)
        if not hit: die(f'no action {a[0]}')
        x, m = hit; act = m['action']
        if act['state'] != 'proposed': die(f'action already {act["state"]}')
        t = now(); act['state'] = a[1]; act['decidedAt'] = t
        who = os.environ.get('FB_ACTOR_EMAIL') or 'reviewer'
        if who != 'reviewer': act['decidedBy'] = who
        x['messages'].append({'role': 'reviewer', 'author': who, 'text': f'{"Confirmed" if a[1] == "confirmed" else "Cancelled"} action {act["id"]}: {act["title"]}', 'at': t, 'forwarded': False, 'decision': {'id': act['id'], 'state': a[1]}})
        out = {'entry': x['id'], 'action': act}
    elif cmd == 'action-state':
        hit = [m['action'] for x in fb for m in x.get('messages', []) if (m.get('action') or {}).get('id') == a[0]]
        if not hit: die(f'no action {a[0]}')
        print(json.dumps(hit[0])); sys.exit(0)
    elif cmd == 'ack':
        if len(a) < 2: die(__doc__)
        out = next((x for x in fb if x['id'] == a[0]), None)
        if not out: die(f'no feedback {a[0]}')
        txt = str(a[1])[:200]
        if (out.get('ack') or {}).get('text') != txt: out['ack'] = {'text': txt, 'at': now()}
    elif cmd == 'forwarded':
        out = next((x for x in fb if x['id'] == a[0]), None)
        if not out: die(f'no feedback {a[0]}')
        for m in out.get('messages', []):
            if m.get('role') == 'reviewer': m['forwarded'] = True
    else: die(__doc__)
    # An item's Board column follows its agent: start -> In progress, hand-over -> Review, fail/cancel -> back where it was.
    ev = None
    if cmd in ('state', 'addressed', 'review') and len(a) > 1: ev = {'in-progress': 'start', 'in-review': 'review', 'failed': 'end'}.get(a[1])
    elif cmd == 'cancelled': ev = 'end'
    for x in fb:
        for m in x.get('messages', []):
            if id(m) not in before: stamp(m)
    ev_item = str(out.get('itemId')) if ev and isinstance(out, dict) and out.get('itemId') not in (None, 'lead') else None
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(F), prefix='.feedback.', suffix='.tmp')
    with os.fdopen(fd, 'w') as f: json.dump(d, f, indent=1, ensure_ascii=False); f.write('\n')
    os.chmod(tmp, 0o644); os.replace(tmp, F)
if ev_item:
    import subprocess
    r = subprocess.run(['python3', os.path.join(os.path.dirname(os.path.abspath(__file__)), 'items.py'), 'agent', ev_item, ev], capture_output=True, text=True)
    if r.returncode: print(f'items.py agent {ev_item} {ev}: {r.stderr.strip()}', file=sys.stderr)
print(json.dumps(out, ensure_ascii=False))
