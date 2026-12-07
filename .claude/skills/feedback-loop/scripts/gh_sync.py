#!/usr/bin/env python3
"""Sync GitHub issues into items.json (items ARE issue numbers). No agent tokens: uses the gh CLI.
  gh_sync.py            new open issues (>= the lowest item id, or VFL_GH_MIN) become items; existing items get
                        their title, labels and open/closed state refreshed. Atomic (flock + rename).
Env: VFL_GH_REPO (default @VFL_GH_REPO@), ITEMS_JSON, VFL_GH_MIN.
"""
import json, os, re, subprocess, sys, fcntl, tempfile, datetime
REPO = os.environ.get('VFL_GH_REPO') or '@VFL_GH_REPO@'
F = os.environ.get('ITEMS_JSON', '@VFL_ROOT@/site/items.json')
now = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds').replace('+00:00', 'Z')

def summary(body, n=600):
    b = re.sub(r'<!--.*?-->', '', body or '', flags=re.S)
    b = re.sub(r'```.*?```', ' [code] ', b, flags=re.S)
    b = re.sub(r'!\[[^\]]*\]\([^)]*\)|<img[^>]*>', ' [image] ', b)
    b = re.sub(r'^#+\s*', '', b, flags=re.M)
    b = re.sub(r'[ \t]+', ' ', b); b = re.sub(r'\n{3,}', '\n\n', b).strip()
    return b if len(b) <= n else b[:n].rsplit(' ', 1)[0] + '…'

def area(labels):
    for l in labels:
        if l.startswith('area:'): return l[5:].capitalize()
    skip = {'bug', 'enhancement', 'review', 'frogg-next', 'parity', 'ux'}
    rest = [l for l in labels if l not in skip]
    return rest[0] if rest else 'GitHub'

try:
    out = subprocess.run(['gh', 'issue', 'list', '--repo', REPO, '--state', 'all', '--limit', '300',
                          '--json', 'number,title,state,labels,body,url,createdAt,updatedAt'],
                         capture_output=True, text=True, timeout=90, check=True).stdout
    issues = {i['number']: i for i in json.loads(out)}
except Exception as e:
    print('gh failed:', e, file=sys.stderr); sys.exit(1)

with open(F + '.lock', 'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d = json.load(open(F))
    items = d if isinstance(d, list) else d.setdefault('items', [])
    ids = [int(x['id']) for x in items if str(x.get('id', '')).isdigit()]
    lo = int(os.environ.get('VFL_GH_MIN') or (min(ids) if ids else 1))
    have = {str(x['id']): x for x in items}
    added, updated = [], []
    for num, i in sorted(issues.items()):
        if num < lo: continue
        labels = [l['name'] for l in i.get('labels', [])]
        gh = {'number': num, 'url': i['url'], 'state': i['state'].lower(), 'labels': labels, 'updatedAt': i.get('updatedAt')}
        it = have.get(str(num))
        if it:
            old = (it.get('title'), json.dumps(it.get('github'), sort_keys=True))
            it['title'] = i['title']; it['github'] = gh
            if (it['title'], json.dumps(gh, sort_keys=True)) != old: updated.append(num)
        elif i['state'].lower() == 'open':
            items.append({'id': str(num), 'title': i['title'], 'area': area(labels), 'status': 'open', 'statusNote': '',
                          'updatedAt': now, 'renders': [], 'notes': summary(i.get('body')), 'source': 'github',
                          'addedAt': now, 'github': gh})
            added.append(num)
    if added or updated:
        items.sort(key=lambda x: int(x['id']) if str(x['id']).isdigit() else 1e9)
        fd, tmp = tempfile.mkstemp(dir=os.path.dirname(F), prefix='.items.', suffix='.tmp')
        with os.fdopen(fd, 'w') as f: json.dump(d, f, indent=1, ensure_ascii=False); f.write('\n')
        os.chmod(tmp, 0o644); os.replace(tmp, F)
print(json.dumps({'added': added, 'updated': updated}))
