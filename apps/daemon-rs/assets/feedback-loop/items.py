#!/usr/bin/env python3
"""Atomic edits to @VFL_ROOT@/site/items.json (flock + tmp + rename).
  items.py status <id> <status> [note]
  items.py render <id> <before|-> <after|-> <caption> [beforeCaption] [afterCaption]
  items.py set <id> <field> <value>        (field: title|area|notes|statusNote)
  items.py clear-renders <id>
  items.py upsert <id> '<json>'           (merge title|area|notes|body|attachments|source|github|status; creates the item)
  items.py agent <id> <start|review|end>   (feedback.py calls this: start -> iterating (remembers prevStatus), review -> in-review, end -> prevStatus)
  items.py assign <id> '<json list of names>'  (#167: the ticket's assignees; [] clears)
  items.py order <id> <number>             (Board position within its column; does not touch updatedAt)
  items.py archive <id> | restore <id>     (moves the item between items.json and archive.json)
  items.py drop <id>                       (delete a stray non-ticket entry, e.g. 'lead'; numeric issue ids refuse)
  items.py archive-done [days]             (archives every done/no-ui item; with days, only those untouched that long)
Statuses: todo is reviewer-set (Board 'To do'); see SKILL.md for the Board column mapping.
"""
import json, os, sys, fcntl, datetime, tempfile
F = os.environ.get('ITEMS_JSON', '@VFL_ROOT@/site/items.json')
ST = {'todo', 'pending', 'rendering', 'done', 'no-ui', 'failed', 'iterating', 'in-review', 'open', 'closed', 'blocked'}
def die(m): print(m, file=sys.stderr); sys.exit(2)
a = sys.argv[1:]
if a[:1] == ['archive-done'] and len(a) == 1: a.append('all')
if len(a) < 2: die(__doc__)
cmd, iid = a[0], str(a[1]).lstrip('#')
# 'lead' is the page Chat, never a ticket: writes for it are no-ops (only drop may touch it)
if iid.lower() in ('lead', 'chat') and cmd != 'drop': print(json.dumps({'skipped': iid})); sys.exit(0)
now = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds').replace('+00:00', 'Z')
A = os.path.join(os.path.dirname(F), 'archive.json')
def write(path, d):
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path), prefix='.items.', suffix='.tmp')
    with os.fdopen(fd, 'w') as f: json.dump(d, f, indent=1, ensure_ascii=False); f.write('\n')
    os.chmod(tmp, 0o644); os.replace(tmp, path)
with open(F + '.lock', 'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d = json.load(open(F)) if os.path.exists(F) else {'items': []}
    items = d if isinstance(d, list) else d.setdefault('items', [])
    if cmd in ('archive', 'restore', 'archive-done'):
        ad = json.load(open(A)) if os.path.exists(A) else {'items': []}
        arch = ad.setdefault('items', [])
        by = os.environ.get('FB_ACTOR_EMAIL') or os.environ.get('FB_ACTOR') or 'agent'
        if cmd == 'restore':
            it = next((x for x in arch if str(x.get('id')) == iid), None)
            if it is None: die(f'#{iid} is not archived')
            arch.remove(it); it.pop('archivedAt', None); it.pop('archivedBy', None); it['updatedAt'] = now
            items.append(it); items.sort(key=lambda x: int(x['id']) if str(x['id']).isdigit() else 1e9); moved = [iid]
        else:
            if cmd == 'archive':
                pick = [x for x in items if str(x.get('id')) == iid]
                if not pick: die(f'no item #{iid}')
            else:
                days = float(a[1]) if a[1] not in ('-', 'all', '0') else 0
                cut = (datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=days)).isoformat(timespec='seconds').replace('+00:00', 'Z')
                pick = [x for x in items if x.get('status') in ('done', 'no-ui') and (not days or str(x.get('updatedAt', '')) <= cut)]
            for it in pick:
                items.remove(it); it['archivedAt'] = now; it['archivedBy'] = by
                arch[:] = [x for x in arch if str(x.get('id')) != str(it['id'])] + [it]
            moved = [str(x['id']) for x in pick]
        if moved: write(A, ad); write(F, d)
        print(json.dumps({cmd: moved})); sys.exit(0)
    if cmd == 'drop':
        if iid.isdigit(): die('drop is for stray non-ticket entries; archive real tickets')
        n = len(items); items[:] = [x for x in items if str(x.get('id')) != iid]
        if len(items) != n: write(F, d)
        print(json.dumps({'dropped': n - len(items)})); sys.exit(0)
    it = next((x for x in items if str(x.get('id')) == iid), None)
    if it is None:
        it = {'id': iid, 'title': iid, 'area': '', 'status': 'pending', 'statusNote': '', 'updatedAt': now, 'renders': [], 'notes': ''}
        items.append(it)
    if cmd == 'status':
        if len(a) < 3: die(__doc__)
        s = a[2].lower()
        if s == 'no-ui' or s == 'noui': s = 'no-ui'
        if s in ('review', 'inreview'): s = 'in-review'
        if s == 'done' and os.environ.get('FB_ACTOR') != 'reviewer': s = 'in-review'  # only the reviewer marks items done
        if s not in ST: die(f'bad status {a[2]!r}; one of {sorted(ST)}')
        it['status'] = s
        it['statusNote'] = a[3] if len(a) > 3 else ''
    elif cmd == 'render':
        if len(a) < 5: die(__doc__)
        r = {'before': None if a[2] == '-' else a[2], 'after': None if a[3] == '-' else a[3], 'caption': a[4]}
        if len(a) > 5 and a[5]: r['beforeCaption'] = a[5]
        if len(a) > 6 and a[6]: r['afterCaption'] = a[6]
        rs = it.setdefault('renders', [])
        k = next((i for i, x in enumerate(rs) if x.get('caption') == r['caption']), None)
        if k is None: rs.append(r)
        else: rs[k] = r
    elif cmd == 'set':
        if len(a) < 4 or a[2] not in ('title', 'area', 'notes', 'statusNote'): die(__doc__)
        it[a[2]] = a[3]
    elif cmd == 'upsert':
        if len(a) < 3: die(__doc__)
        try: j = json.loads(a[2])
        except ValueError: die('upsert needs a JSON object')
        for k in ('title', 'area', 'notes', 'body', 'attachments', 'source', 'github', 'status'):
            if k in j: it[k] = j[k]
        if it.get('status') not in ST: it['status'] = 'open'
        it.setdefault('addedAt', now)
    elif cmd == 'agent':
        if len(a) < 3 or a[2] not in ('start', 'review', 'end'): die(__doc__)
        s = it.get('status')
        if a[2] == 'start':
            if s not in ('iterating', 'rendering'): it['prevStatus'] = s; it['status'] = 'iterating'
        elif a[2] == 'review':
            if s != 'done': it['status'] = 'in-review'
            it.pop('prevStatus', None)
        elif s in ('iterating', 'rendering'):
            it['status'] = it.pop('prevStatus', None) or 'open'
        else: it.pop('prevStatus', None)
    elif cmd == 'order':
        if len(a) < 3: die(__doc__)
        try: it['order'] = round(float(a[2]), 6)
        except ValueError: die('order must be a number')
    elif cmd == 'assign':
        if len(a) < 3: die(__doc__)
        try: names = json.loads(a[2])
        except ValueError: die('assign needs a JSON list')
        if not isinstance(names, list): die('assign needs a JSON list')
        names = list(dict.fromkeys(str(n).strip()[:64] for n in names if str(n).strip()))[:10]
        if names: it['assignees'] = names
        else: it.pop('assignees', None)
    elif cmd == 'clear-renders':
        it['renders'] = []
    else: die(__doc__)
    if cmd != 'order': it['updatedAt'] = now
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(F), prefix='.items.', suffix='.tmp')
    with os.fdopen(fd, 'w') as f: json.dump(d, f, indent=1, ensure_ascii=False); f.write('\n')
    os.chmod(tmp, 0o644); os.replace(tmp, F)
print(f"#{iid}: {it['status']}" + (f" ({it['statusNote']})" if it.get('statusNote') else ''))
