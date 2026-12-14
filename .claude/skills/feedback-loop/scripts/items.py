#!/usr/bin/env python3
"""Atomic edits to @VFL_ROOT@/site/items.json (flock + tmp + rename).
  items.py status <id> <status> [note]
  items.py render <id> <before|-> <after|-> <caption> [beforeCaption] [afterCaption]
  items.py set <id> <field> <value>        (field: title|area|notes|statusNote)
  items.py clear-renders <id>
"""
import json, os, sys, fcntl, datetime, tempfile
F = os.environ.get('ITEMS_JSON', '@VFL_ROOT@/site/items.json')
ST = {'pending', 'rendering', 'done', 'no-ui', 'failed', 'iterating', 'in-review', 'open', 'closed'}
def die(m): print(m, file=sys.stderr); sys.exit(2)
a = sys.argv[1:]
if len(a) < 2: die(__doc__)
cmd, iid = a[0], str(a[1]).lstrip('#')
now = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds').replace('+00:00', 'Z')
with open(F + '.lock', 'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d = json.load(open(F)) if os.path.exists(F) else {'items': []}
    items = d if isinstance(d, list) else d.setdefault('items', [])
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
    elif cmd == 'clear-renders':
        it['renders'] = []
    else: die(__doc__)
    it['updatedAt'] = now
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(F), prefix='.items.', suffix='.tmp')
    with os.fdopen(fd, 'w') as f: json.dump(d, f, indent=1, ensure_ascii=False); f.write('\n')
    os.chmod(tmp, 0o644); os.replace(tmp, F)
print(f"#{iid}: {it['status']}" + (f" ({it['statusNote']})" if it.get('statusNote') else ''))
