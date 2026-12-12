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

def body(b, n=8000):
    """Issue body kept as Markdown (the page renders it); HTML comments dropped."""
    b = re.sub(r'<!--.*?-->', '', b or '', flags=re.S).strip()
    return b if len(b) <= n else b[:n].rsplit('\n', 1)[0] + '\n\n…'

def area(labels):
    for l in labels:
        if l.startswith('area:'): return l[5:].capitalize()
    skip = {'bug', 'enhancement', 'review', 'frogg-next', 'parity', 'ux'}
    rest = [l for l in labels if l not in skip and not l.startswith('project:')]
    return rest[0] if rest else 'GitHub'

PROJECTS = ('frogg-app', 'frogg-discord-plugin', 'feedback-loop')
def project(labels):
    for l in labels:
        if l.startswith('project:') and l[8:] in PROJECTS: return l[8:]
    return 'frogg-app'

try:
    out = subprocess.run(['gh', 'issue', 'list', '--repo', REPO, '--state', 'all', '--limit', '300',
                          '--json', 'number,title,state,labels,body,url,createdAt,updatedAt,assignees'],
                         capture_output=True, text=True, timeout=90, check=True).stdout
    issues = {i['number']: i for i in json.loads(out)}
except Exception as e:
    print('gh failed:', e, file=sys.stderr); sys.exit(1)

# #167: people.json maps page names to GitHub logins; GitHub assignees win for linked people,
# names without a login stay as set on the page. Unknown logins show as the login.
try: PEOPLE = json.load(open(os.path.join(os.path.dirname(F), 'people.json'))).get('people', [])
except Exception: PEOPLE = []
BY_LOGIN = {str(p.get('github', '')).lower(): p['name'] for p in PEOPLE if p.get('github') and p.get('name')}
LINKED = {p['name'] for p in PEOPLE if p.get('github') and p.get('name')}
def assignees(cur, gh):
    keep = [n for n in (cur or []) if n not in LINKED and n.lower() not in {l.lower() for l in gh}]
    return list(dict.fromkeys([BY_LOGIN.get(l.lower(), l) for l in gh] + keep))

with open(F + '.lock', 'a') as lk:
    fcntl.flock(lk, fcntl.LOCK_EX)
    d = json.load(open(F))
    items = d if isinstance(d, list) else d.setdefault('items', [])
    ids = [int(x['id']) for x in items if str(x.get('id', '')).isdigit()]
    lo = int(os.environ.get('VFL_GH_MIN') or (min(ids) if ids else 1))
    have = {str(x['id']): x for x in items}
    try: archived = {str(x['id']) for x in json.load(open(os.path.join(os.path.dirname(F), 'archive.json'))).get('items', [])}
    except Exception: archived = set()
    added, updated = [], []
    for num, i in sorted(issues.items()):
        if num < lo: continue
        labels = [l['name'] for l in i.get('labels', [])]
        gh = {'number': num, 'url': i['url'], 'state': i['state'].lower(), 'labels': labels, 'updatedAt': i.get('updatedAt')}
        if str(num) in archived: continue  # archived tickets stay archived
        it = have.get(str(num))
        if it:
            old = (it.get('title'), json.dumps(it.get('github'), sort_keys=True), it.get('body'), it.get('project'), it.get('assignees'))
            it['title'] = i['title']; it['github'] = gh; it['body'] = body(i.get('body')); it['project'] = project(labels)
            asg = assignees(it.get('assignees'), [x['login'] for x in i.get('assignees') or []])
            if asg: it['assignees'] = asg
            else: it.pop('assignees', None)
            if (it['title'], json.dumps(gh, sort_keys=True), it['body'], it['project'], it.get('assignees')) != old: updated.append(num)
        elif i['state'].lower() == 'open':
            items.append({'id': str(num), 'title': i['title'], 'area': area(labels), 'project': project(labels), 'status': 'open', 'statusNote': '',
                          'updatedAt': now, 'renders': [], 'notes': summary(i.get('body')), 'body': body(i.get('body')), 'source': 'github',
                          'addedAt': now, 'github': gh})
            asg = assignees([], [x['login'] for x in i.get('assignees') or []])
            if asg: items[-1]['assignees'] = asg
            added.append(num)
    if added or updated:
        items.sort(key=lambda x: int(x['id']) if str(x['id']).isdigit() else 1e9)
        fd, tmp = tempfile.mkstemp(dir=os.path.dirname(F), prefix='.items.', suffix='.tmp')
        with os.fdopen(fd, 'w') as f: json.dump(d, f, indent=1, ensure_ascii=False); f.write('\n')
        os.chmod(tmp, 0o644); os.replace(tmp, F)
print(json.dumps({'added': added, 'updated': updated}))
