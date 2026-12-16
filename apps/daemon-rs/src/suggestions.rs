//! Native `directory_suggestions_request` (phase 2 of the full port), opt-in via
//! `FROGG_RS_NATIVE_STORE`. A port of `utils/directory-suggestions.ts`, the
//! `scorePathMatch` ranking from `@frogg/protocol/search/text-match`, and the
//! handler in `session.ts`. Goldens in `tests/fixtures/suggestions` come from
//! the TS function itself (`scripts/generate-suggestion-goldens.mts`).
//!
//! Differences that do not change answers: the TS module caches directory
//! listings and `git ls-files` output for 8s; this reads fresh each time.
//! String offsets count chars where JS counts UTF-16 units, which only differs
//! for names outside the Basic Multilingual Plane.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::auth::Role;
use crate::files::{self, FilesCtx};

const DEFAULT_LIMIT: i64 = 30;
const MAX_LIMIT: i64 = 100;
const DEFAULT_MAX_DEPTH: usize = 12;
const DEFAULT_MAX_ENTRIES_SCANNED: usize = 20_000;
const MAX_CONFIDENT_FUZZY_SKIPS_PER_CHARACTER: i64 = 2;
const NONE: i64 = 9_007_199_254_740_991; // Number.MAX_SAFE_INTEGER
const NO_MATCH_TIER: i64 = 5;
const GIT_TIMEOUT: Duration = Duration::from_secs(10);
pub const WORKSPACE_SEARCH_HIDDEN_DIRECTORIES: &[&str] = &[
    ".agents",
    ".claude",
    ".codex",
    ".github",
    ".opencode",
    ".frogg",
    ".vscode",
];
const IGNORED_DIRECTORY_NAMES: &[&str] = &[
    "node_modules",
    "venv",
    "env",
    "virtualenv",
    "dist",
    "build",
    "target",
    "out",
    "coverage",
    "vendor",
    "__pycache__",
    ".git",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Directory => "directory",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub root: String,
    pub query: String,
    pub absolute: bool,
    pub include_files: Option<bool>,
    pub include_directories: Option<bool>,
    pub include_hidden_directories: Option<bool>,
    pub suffix: bool,
    pub rooted_policy: bool,
    pub root_aliases: Vec<String>,
    pub blank_children: bool,
    pub traversable_hidden: Vec<String>,
    pub limit: Option<f64>,
    pub max_depth: Option<usize>,
    pub max_entries_scanned: Option<usize>,
    pub confident_threshold: Option<usize>,
    pub respect_git_ignore: bool,
}

// ---------------------------------------------------------------------------
// Strings, indexed like JS (by char here).

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn index_of(hay: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

fn is_word_char_lower(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

// ---------------------------------------------------------------------------
// text-match.ts (the parts `scorePathMatch` reaches: no typo tier).

#[derive(Debug, Clone, Copy, PartialEq)]
struct MatchScore {
    tier: i64,
    offset: i64,
    spread: Option<i64>,
}

fn score_substring(q: &[char], t: &[char]) -> Option<MatchScore> {
    let mut best: Option<MatchScore> = None;
    let mut pos = 0usize;
    while q.len() <= t.len() && pos <= t.len() - q.len() {
        let Some(found) = index_of(t, q, pos) else {
            break;
        };
        let before = found.checked_sub(1).map(|i| t[i]);
        let after = t.get(found + q.len()).copied();
        let starts = found == 0 || before.map_or(true, |c| !is_word_char_lower(c));
        let ends = after.map_or(true, |c| !is_word_char_lower(c));
        let tier = if starts && ends {
            1
        } else if found == 0 {
            2
        } else if starts {
            3
        } else {
            4
        };
        let found = found as i64;
        if best.map_or(true, |b| {
            tier < b.tier || (tier == b.tier && found < b.offset)
        }) {
            best = Some(MatchScore {
                tier,
                offset: found,
                spread: None,
            });
        }
        pos = found as usize + 1;
    }
    best
}

fn score_subsequence(q: &[char], t: &[char]) -> Option<MatchScore> {
    let (mut qi, mut first, mut last) = (0usize, -1i64, -1i64);
    for (ti, c) in t.iter().enumerate() {
        if qi >= q.len() {
            break;
        }
        if *c != q[qi] {
            continue;
        }
        if first == -1 {
            first = ti as i64;
        }
        last = ti as i64;
        qi += 1;
    }
    if qi != q.len() || first == -1 {
        return None;
    }
    Some(MatchScore {
        tier: 5,
        offset: first,
        spread: Some(last - first + 1),
    })
}

fn score_match(query: &str, text: &str) -> Option<MatchScore> {
    if query.is_empty() {
        return Some(MatchScore {
            tier: 0,
            offset: 0,
            spread: None,
        });
    }
    let q = chars(&query.to_lowercase());
    let t = chars(&text.to_lowercase());
    if t == q {
        return Some(MatchScore {
            tier: 0,
            offset: 0,
            spread: None,
        });
    }
    score_substring(&q, &t).or_else(|| score_subsequence(&q, &t))
}

fn compact(value: &str) -> (String, Vec<i64>) {
    let mut out = String::new();
    let mut offsets = Vec::new();
    for (i, c) in value.chars().enumerate() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            offsets.push(i as i64);
        }
    }
    (out, offsets)
}

fn score_path_match(query: &str, path: &str) -> Option<MatchScore> {
    if let Some(direct) = score_match(query, path) {
        return Some(direct);
    }
    let (cq, _) = compact(query);
    let (cp, offsets) = compact(path);
    if cq.is_empty() || cp.is_empty() {
        return None;
    }
    let score = score_match(&cq, &cp)?;
    Some(MatchScore {
        offset: offsets
            .get(score.offset as usize)
            .copied()
            .unwrap_or(score.offset),
        ..score
    })
}

// ---------------------------------------------------------------------------
// Paths (POSIX `path` semantics; everything here is absolute).

fn join(base: &str, name: &str) -> String {
    files::resolve(&format!("{base}/{name}"))
        .to_string_lossy()
        .into_owned()
}

fn resolve2(base: &str, rel: &str) -> String {
    if rel.starts_with('/') {
        files::resolve(rel)
    } else {
        files::resolve(&format!("{base}/{rel}"))
    }
    .to_string_lossy()
    .into_owned()
}

fn relative(root: &str, target: &str) -> String {
    files::relative(Path::new(root), Path::new(target))
}

fn normalize_relative(root: &str, target: &str) -> String {
    let rel = relative(root, target);
    if rel.is_empty() {
        ".".into()
    } else {
        rel
    }
}

/// `isPathInsideRoot` for POSIX paths.
fn inside(root: &str, candidate: &str) -> bool {
    let rel = relative(
        &files::resolve(root).to_string_lossy(),
        &files::resolve(candidate).to_string_lossy(),
    );
    rel.is_empty() || !rel.starts_with("..")
}

fn dirname(p: &str) -> String {
    Path::new(p)
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

fn realpath(p: &str) -> Option<String> {
    std::fs::canonicalize(p)
        .ok()
        .map(|r| r.to_string_lossy().into_owned())
}

fn kind_of(p: &str) -> Option<Kind> {
    let meta = std::fs::metadata(p).ok()?;
    if meta.is_dir() {
        Some(Kind::Directory)
    } else if meta.is_file() {
        Some(Kind::File)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// The search.

#[derive(Debug, Clone)]
struct Plan {
    is_path_query: bool,
    parent_part: String,
    search_term: String,
    normalized_query: String,
    browse_exact_path: bool,
}

struct Input {
    root: String,
    plan: Plan,
    include_directories: bool,
    include_files: bool,
    include_hidden: bool,
    suffix: bool,
    absolute: bool,
    hidden_names: HashSet<String>,
    limit: usize,
    max_depth: usize,
    max_entries_scanned: usize,
    confident_threshold: Option<usize>,
    git_ignored: HashSet<String>,
}

#[derive(Debug, Clone)]
struct Child {
    name: String,
    resolved: String,
    kind: Kind,
}

#[derive(Debug, Clone)]
struct Traversed {
    child: Child,
    visible: String,
    depth: usize,
}

#[derive(Debug, Clone)]
struct Ranked {
    path: String,
    kind: Kind,
    tier: i64,
    segment: i64,
    offset: i64,
    fuzzy: i64,
    depth: i64,
}

pub fn search(options: &Options) -> Vec<Entry> {
    let Some(root) = realpath(&files::resolve(&options.root).to_string_lossy())
        .filter(|r| kind_of(r) == Some(Kind::Directory))
    else {
        return Vec::new();
    };
    let git_ignored = if options.respect_git_ignore {
        load_git_ignored(&root)
    } else {
        HashSet::new()
    };
    let Some(input) = build_input(options, root, git_ignored) else {
        return Vec::new();
    };
    let exact = if input.plan.browse_exact_path || (input.suffix && input.plan.is_path_query) {
        find_exact(&input)
    } else {
        None
    };
    if exact.is_some() && input.limit == 1 {
        return exact.into_iter().collect();
    }
    let browses_root = input.plan.is_path_query && input.plan.normalized_query.is_empty();
    let ranked = if browses_root || input.plan.browse_exact_path {
        search_children(&input)
    } else {
        search_tree(&input)
    };
    let mut results = sort_and_format(ranked, &input.root, input.absolute);
    results.truncate(input.limit);
    match exact {
        Some(exact) => {
            let mut out = vec![exact.clone()];
            out.extend(results.into_iter().filter(|e| *e != exact));
            out.truncate(input.limit);
            out
        }
        None => results,
    }
}

fn build_input(options: &Options, root: String, git_ignored: HashSet<String>) -> Option<Input> {
    let include_directories = options.include_directories.unwrap_or(true);
    let include_files = options.include_files.unwrap_or(false);
    if !include_directories && !include_files {
        return None;
    }
    let configured_root = files::resolve(&options.root).to_string_lossy().into_owned();
    let plan = parse_query(options, &root, &configured_root)?;
    let limit = match options.limit {
        Some(l) if l.is_finite() => l.trunc() as i64,
        _ => DEFAULT_LIMIT,
    }
    .clamp(1, MAX_LIMIT) as usize;
    Some(Input {
        root,
        plan,
        include_directories,
        include_files,
        include_hidden: options.include_hidden_directories.unwrap_or(false),
        suffix: options.suffix,
        absolute: options.absolute,
        hidden_names: options.traversable_hidden.iter().cloned().collect(),
        limit,
        max_depth: options.max_depth.unwrap_or(DEFAULT_MAX_DEPTH),
        max_entries_scanned: options
            .max_entries_scanned
            .unwrap_or(DEFAULT_MAX_ENTRIES_SCANNED),
        confident_threshold: options.confident_threshold,
        git_ignored,
    })
}

fn format(path: &str, kind: Kind, root: &str, absolute: bool) -> Entry {
    Entry {
        path: if absolute {
            path.to_string()
        } else {
            normalize_relative(root, path)
        },
        kind,
    }
}

fn find_exact(input: &Input) -> Option<Entry> {
    if input.plan.normalized_query.is_empty() {
        return None;
    }
    let visible = resolve2(&input.root, &input.plan.normalized_query);
    let resolved = realpath(&visible)?;
    if !inside(&input.root, &resolved) {
        return None;
    }
    let kind = kind_of(&resolved)?;
    if (kind == Kind::Directory && !input.include_directories)
        || (kind == Kind::File && !input.include_files)
    {
        return None;
    }
    Some(format(&visible, kind, &input.root, input.absolute))
}

fn search_children(input: &Input) -> Vec<Ranked> {
    let parent_part = if input.plan.parent_part.is_empty() {
        "."
    } else {
        &input.plan.parent_part
    };
    let visible_parent = resolve2(&input.root, parent_part);
    let Some(parent) = realpath(&visible_parent) else {
        return Vec::new();
    };
    if !inside(&input.root, &parent) || is_git_ignored(&parent, input) {
        return Vec::new();
    }
    read_children(&parent)
        .into_iter()
        .filter(|c| inside(&input.root, &c.resolved) && should_discover(c, input))
        .map(|child| Traversed {
            visible: join(&visible_parent, &child.name),
            child,
            depth: 1,
        })
        .filter(|t| should_suggest(t, input))
        .map(|t| rank(&t, input))
        .collect()
}

/// One `walkBranch` generator: yields its entry, then (lazily, on the next
/// pull) its children round-robin. Laziness matters: the shared `visited` set
/// is consulted at the same moment the TS generator consults it.
struct Branch {
    entry: Traversed,
    yielded: bool,
    done: bool,
    children: Option<RoundRobin>,
}

struct RoundRobin {
    active: VecDeque<Branch>,
    next_round: Vec<Branch>,
}

struct Walk<'a> {
    input: &'a Input,
    visited: HashSet<String>,
}

impl Branch {
    fn new(entry: Traversed) -> Self {
        Self {
            entry,
            yielded: false,
            done: false,
            children: None,
        }
    }

    fn next(&mut self, walk: &mut Walk) -> Option<Traversed> {
        if !self.yielded {
            self.yielded = true;
            return Some(self.entry.clone());
        }
        if self.done {
            return None;
        }
        if self.children.is_none() {
            let e = &self.entry;
            if e.child.kind != Kind::Directory
                || walk.visited.contains(&e.child.resolved)
                || e.depth >= walk.input.max_depth
                || is_opt_in_hidden(&e.child, walk.input)
            {
                self.done = true;
                return None;
            }
            walk.visited.insert(e.child.resolved.clone());
            let input = walk.input;
            let branches = read_children(&e.child.resolved)
                .into_iter()
                .filter(|c| inside(&input.root, &c.resolved) && should_discover(c, input))
                .map(|child| {
                    Branch::new(Traversed {
                        visible: join(&e.visible, &child.name),
                        child,
                        depth: e.depth + 1,
                    })
                })
                .collect();
            self.children = Some(RoundRobin::new(branches));
        }
        let next = self.children.as_mut().and_then(|c| c.next(walk));
        if next.is_none() {
            self.done = true;
        }
        next
    }
}

impl RoundRobin {
    fn new(branches: Vec<Branch>) -> Self {
        Self {
            active: branches.into(),
            next_round: Vec::new(),
        }
    }

    fn next(&mut self, walk: &mut Walk) -> Option<Traversed> {
        loop {
            if let Some(mut branch) = self.active.pop_front() {
                if let Some(value) = branch.next(walk) {
                    self.next_round.push(branch);
                    return Some(value);
                }
                continue;
            }
            if self.next_round.is_empty() {
                return None;
            }
            self.active = std::mem::take(&mut self.next_round).into();
        }
    }
}

fn search_tree(input: &Input) -> Vec<Ranked> {
    if input.max_entries_scanned == 0 {
        return Vec::new();
    }
    let branches = read_children(&input.root)
        .into_iter()
        .filter(|c| inside(&input.root, &c.resolved))
        .filter(|c| should_discover(c, input))
        .map(|child| {
            Branch::new(Traversed {
                visible: join(&input.root, &child.name),
                child,
                depth: 1,
            })
        })
        .collect();
    let mut walk = Walk {
        input,
        visited: HashSet::from([input.root.clone()]),
    };
    let mut robin = RoundRobin::new(branches);
    let mut ranked = Vec::new();
    let mut scanned = 0usize;
    let query = if input.plan.normalized_query.is_empty() {
        &input.plan.search_term
    } else {
        &input.plan.normalized_query
    };
    while let Some(entry) = robin.next(&mut walk) {
        scanned += 1;
        if should_suggest(&entry, input) {
            ranked.push(rank(&entry, input));
        }
        let confident = input
            .confident_threshold
            .is_some_and(|t| t > 0 && scanned >= t && has_confident(&ranked, query));
        if scanned >= input.max_entries_scanned || confident {
            break;
        }
    }
    ranked
}

fn should_discover(entry: &Child, input: &Input) -> bool {
    if is_git_ignored(&entry.resolved, input) {
        return false;
    }
    if entry.kind == Kind::File {
        return input.include_files && !entry.name.starts_with('.');
    }
    if IGNORED_DIRECTORY_NAMES.contains(&entry.name.as_str()) {
        return false;
    }
    if !entry.name.starts_with('.') {
        return true;
    }
    input.hidden_names.contains(&entry.name) || input.include_hidden
}

fn is_opt_in_hidden(entry: &Child, input: &Input) -> bool {
    entry.name.starts_with('.') && !input.hidden_names.contains(&entry.name)
}

fn is_git_ignored(absolute: &str, input: &Input) -> bool {
    let mut candidate = absolute.to_string();
    while candidate != input.root && inside(&input.root, &candidate) {
        if input.git_ignored.contains(&candidate) {
            return true;
        }
        let parent = dirname(&candidate);
        if parent == candidate {
            break;
        }
        candidate = parent;
    }
    false
}

fn should_suggest(entry: &Traversed, input: &Input) -> bool {
    let c = &entry.child;
    if c.name.starts_with('.') && !(c.kind == Kind::Directory && input.include_hidden) {
        return false;
    }
    if (c.kind == Kind::Directory && !input.include_directories)
        || (c.kind == Kind::File && !input.include_files)
    {
        return false;
    }
    if input.plan.normalized_query.is_empty() {
        return true;
    }
    if input.suffix {
        return suffix_matches(&entry.visible, &input.root, &input.plan.normalized_query);
    }
    rank(entry, input).tier != NO_MATCH_TIER
}

fn rank(entry: &Traversed, input: &Input) -> Ranked {
    let relative_path = normalize_relative(&input.root, &entry.visible);
    let lower_path = relative_path.to_lowercase();
    let query = if input.plan.is_path_query {
        &input.plan.normalized_query
    } else {
        &input.plan.search_term
    }
    .to_lowercase();
    let segments: Vec<&str> = if lower_path == "." {
        Vec::new()
    } else {
        lower_path.split('/').collect()
    };
    let path_score = if query.is_empty() {
        None
    } else {
        score_path_match(&query, &relative_path)
    };
    let (tier, segment, offset, fuzzy) = if input.plan.is_path_query {
        rank_path(path_score)
    } else {
        rank_text(&query, &lower_path, input.absolute, path_score, &segments)
    };
    Ranked {
        path: entry.visible.clone(),
        kind: entry.child.kind,
        tier,
        segment,
        offset,
        fuzzy,
        depth: if relative_path == "." {
            0
        } else {
            segments.len() as i64
        },
    }
}

type Fields = (i64, i64, i64, i64);

fn rank_path(score: Option<MatchScore>) -> Fields {
    match score {
        Some(s) => (s.tier.min(4), NONE, s.offset, s.spread.unwrap_or(NONE)),
        None => (NO_MATCH_TIER, NONE, NONE, NONE),
    }
}

fn rank_text(
    query: &str,
    lower_path: &str,
    absolute: bool,
    score: Option<MatchScore>,
    segments: &[&str],
) -> Fields {
    let q = chars(query);
    let offset = index_of(&chars(lower_path), &q, 0).map_or(-1, |i| i as i64);
    let fuzzy = fuzzy_subsequence(&q, &chars(segments.last().copied().unwrap_or("")));
    if query.is_empty() {
        return (3, NONE, NONE, NONE);
    }
    let match_offset = if offset >= 0 { offset } else { NONE };
    let fuzzy_or = fuzzy.unwrap_or(NONE);
    let find = |pred: &dyn Fn(&str) -> bool| segments.iter().position(|s| pred(s));
    if let Some(i) = find(&|s| s == query) {
        return (0, i as i64, match_offset, fuzzy_or);
    }
    if let Some(i) = find(&|s| s.starts_with(query)) {
        return (1, i as i64, match_offset, fuzzy_or);
    }
    if let Some(i) = find(&|s| s.contains(query)) {
        return (2, i as i64, match_offset, fuzzy_or);
    }
    let path_hit = if absolute {
        offset >= 0
    } else {
        lower_path.starts_with(query)
    };
    if path_hit {
        return (3, NONE, offset, fuzzy_or);
    }
    if let Some(f) = fuzzy {
        return (4, NONE, match_offset, f);
    }
    rank_path(score)
}

fn fuzzy_subsequence(q: &[char], candidate: &[char]) -> Option<i64> {
    let (mut qi, mut first, mut previous, mut gaps) = (0usize, -1i64, -1i64, 0i64);
    for (i, c) in candidate.iter().enumerate() {
        if qi >= q.len() {
            break;
        }
        if *c != q[qi] {
            continue;
        }
        let i = i as i64;
        if first < 0 {
            first = i;
        }
        if previous >= 0 {
            gaps += i - previous - 1;
        }
        previous = i;
        qi += 1;
    }
    (qi == q.len() && first >= 0).then_some(first + gaps)
}

fn compare_rank(a: &Ranked, b: &Ranked) -> Ordering {
    a.tier
        .cmp(&b.tier)
        .then(a.segment.cmp(&b.segment))
        .then(a.offset.cmp(&b.offset))
        .then(a.fuzzy.cmp(&b.fuzzy))
        .then(a.depth.cmp(&b.depth))
        .then_with(|| match (a.kind, b.kind) {
            (x, y) if x == y => Ordering::Equal,
            (Kind::Directory, _) => Ordering::Less,
            _ => Ordering::Greater,
        })
        .then_with(|| files::locale_compare(&a.path, &b.path))
}

fn sort_and_format(entries: Vec<Ranked>, root: &str, absolute: bool) -> Vec<Entry> {
    let mut order: Vec<String> = Vec::new();
    let mut unique: HashMap<String, Ranked> = HashMap::new();
    for entry in entries {
        let key = format!("{}:{}", entry.kind.as_str(), entry.path);
        match unique.get(&key) {
            Some(existing) if compare_rank(&entry, existing) != Ordering::Less => {}
            Some(_) => {
                unique.insert(key, entry);
            }
            None => {
                order.push(key.clone());
                unique.insert(key, entry);
            }
        }
    }
    let mut values: Vec<Ranked> = order
        .into_iter()
        .filter_map(|k| unique.remove(&k))
        .collect();
    values.sort_by(compare_rank);
    values
        .into_iter()
        .map(|e| format(&e.path, e.kind, root, absolute))
        .collect()
}

fn has_confident(entries: &[Ranked], query: &str) -> bool {
    let max = query.chars().count() as i64 * MAX_CONFIDENT_FUZZY_SKIPS_PER_CHARACTER;
    entries
        .iter()
        .any(|e| e.tier < 4 || (e.tier == 4 && e.fuzzy <= max))
}

fn suffix_matches(visible: &str, root: &str, query: &str) -> bool {
    let query = query.to_lowercase();
    let qs: Vec<&str> = query.split('/').filter(|s| !s.is_empty()).collect();
    if qs.is_empty() {
        return false;
    }
    let path = normalize_relative(root, visible).to_lowercase();
    let ps: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    ps.len() >= qs.len() && ps[ps.len() - qs.len()..] == qs[..]
}

fn parse_query(options: &Options, root: &str, configured_root: &str) -> Option<Plan> {
    let typed = options.query.trim().replace('\\', "/");
    let mut normalized = typed.clone();
    let mut rooted = false;
    let mut is_absolute = false;
    for alias in &options.root_aliases {
        if normalized == *alias || normalized.starts_with(&format!("{alias}/")) {
            rooted = true;
            normalized = normalized[alias.len()..]
                .trim_start_matches('/')
                .to_string();
            break;
        }
    }
    if normalized.starts_with('/') {
        is_absolute = true;
        let browse_dir = normalized.ends_with('/');
        let absolute = files::resolve(&normalized).to_string_lossy().into_owned();
        let query_root = if inside(root, &absolute) {
            root
        } else if inside(configured_root, &absolute) {
            configured_root
        } else {
            return None;
        };
        rooted = true;
        normalized = normalize_relative(query_root, &absolute);
        if browse_dir && normalized != "." {
            normalized.push('/');
        }
    }
    if normalized.starts_with("./") {
        rooted = true;
    }
    if let Some(rest) = normalized.strip_prefix('.') {
        if rest.starts_with('/') {
            normalized = rest.trim_start_matches('/').to_string();
        }
    }
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    if normalized == "." && (rooted || typed == ".") {
        normalized.clear();
    }

    if normalized.is_empty() {
        let explicit = rooted || typed == ".";
        if !explicit && !options.blank_children {
            return None;
        }
        return Some(Plan {
            is_path_query: true,
            parent_part: String::new(),
            search_term: String::new(),
            normalized_query: String::new(),
            browse_exact_path: false,
        });
    }
    if is_absolute && root == "/" && !normalized.contains('/') {
        return Some(Plan {
            is_path_query: true,
            parent_part: normalized.clone(),
            search_term: String::new(),
            normalized_query: normalized,
            browse_exact_path: true,
        });
    }
    let is_path_query = rooted || (!options.rooted_policy && normalized.contains('/'));
    let slash = normalized.rfind('/');
    let (parent_part, search_term) = match slash {
        Some(i) if is_path_query => (normalized[..i].to_string(), normalized[i + 1..].to_string()),
        _ => (String::new(), normalized.clone()),
    };
    Some(Plan {
        is_path_query,
        parent_part,
        search_term,
        normalized_query: normalized,
        browse_exact_path: false,
    })
}

fn read_children(directory: &str) -> Vec<Child> {
    if kind_of(directory) != Some(Kind::Directory) {
        return Vec::new();
    }
    let Ok(read) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut raw: Vec<(String, std::fs::FileType)> = read
        .filter_map(Result::ok)
        .filter_map(|e| {
            Some((
                e.file_name().to_string_lossy().into_owned(),
                e.file_type().ok()?,
            ))
        })
        .collect();
    raw.sort_by(|a, b| files::locale_compare(&a.0, &b.0));
    let mut children: Vec<Child> = raw
        .into_iter()
        .filter_map(|(name, ft)| {
            let visible = join(directory, &name);
            if ft.is_dir() {
                Some(Child {
                    name,
                    resolved: visible,
                    kind: Kind::Directory,
                })
            } else if ft.is_file() {
                Some(Child {
                    name,
                    resolved: visible,
                    kind: Kind::File,
                })
            } else if ft.is_symlink() {
                let resolved = realpath(&visible)?;
                let kind = kind_of(&resolved)?;
                Some(Child {
                    name,
                    resolved,
                    kind,
                })
            } else {
                None
            }
        })
        .collect();
    children.sort_by(|a, b| files::locale_compare(&a.name, &b.name));
    children
}

fn load_git_ignored(root: &str) -> HashSet<String> {
    let child = std::process::Command::new("git")
        .args([
            "ls-files",
            "-o",
            "-i",
            "--directory",
            "--exclude-standard",
            "-z",
        ])
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return HashSet::new();
    };
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(out) = stdout.as_mut() {
            let _ = std::io::Read::read_to_end(out, &mut buf);
        }
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < GIT_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = reader.join().unwrap_or_default();
    if !status.is_some_and(|s| s.success()) {
        return HashSet::new();
    }
    String::from_utf8_lossy(&output)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(|rel| resolve2(root, rel.strip_suffix('/').unwrap_or(rel)))
        .collect()
}

// ---------------------------------------------------------------------------
// The RPC.

/// The request shapes this module answers; anything else goes to Node, which
/// owns the schema errors.
pub fn claims(message: &Value) -> bool {
    let opt = |k: &str, check: &dyn Fn(&Value) -> bool| message.get(k).map_or(true, check);
    message.get("type").and_then(Value::as_str) == Some("directory_suggestions_request")
        && message.get("requestId").is_some_and(Value::is_string)
        && message.get("query").is_some_and(Value::is_string)
        && opt("cwd", &Value::is_string)
        && opt("includeFiles", &Value::is_boolean)
        && opt("includeDirectories", &Value::is_boolean)
        && opt("includeHiddenDirectories", &Value::is_boolean)
        && opt("matchMode", &|v| {
            matches!(v.as_str(), Some("fuzzy" | "suffix"))
        })
        && opt("limit", &|v| {
            v.as_i64().is_some_and(|n| (1..=100).contains(&n))
        })
}

fn request_options(message: &Value) -> Options {
    let cwd = message
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let workspace = !cwd.is_empty();
    let flag = |k: &str| message.get(k).and_then(Value::as_bool);
    Options {
        root: if workspace {
            files::expand_tilde(cwd)
        } else {
            std::env::var("HOME").unwrap_or_default()
        },
        query: message
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        absolute: !workspace,
        include_files: flag("includeFiles"),
        include_directories: flag("includeDirectories"),
        include_hidden_directories: flag("includeHiddenDirectories"),
        suffix: message.get("matchMode").and_then(Value::as_str) == Some("suffix"),
        rooted_policy: !workspace,
        root_aliases: if workspace {
            Vec::new()
        } else {
            vec!["~".into()]
        },
        blank_children: workspace,
        traversable_hidden: if workspace {
            WORKSPACE_SEARCH_HIDDEN_DIRECTORIES
                .iter()
                .map(|s| s.to_string())
                .collect()
        } else {
            Vec::new()
        },
        limit: message.get("limit").and_then(Value::as_f64),
        max_depth: None,
        max_entries_scanned: None,
        confident_threshold: if workspace { None } else { Some(5_000) },
        respect_git_ignore: workspace,
    }
}

/// `assertViewerSearchRoot`: viewers may only search inside a registered workspace.
fn assert_viewer_search_root(ctx: &FilesCtx, role: Role, cwd: Option<&str>) -> Result<(), String> {
    if role != Role::Viewer {
        return Ok(());
    }
    let cwd = cwd.map(str::trim).filter(|c| !c.is_empty());
    let Some(cwd) = cwd else {
        return Err(files::VIEWER_OUTSIDE_WORKSPACE.to_string());
    };
    ctx.assert_accessible(cwd, ".").map_err(|e| e.text())?;
    ctx.assert_inside_workspace(cwd).map_err(|e| e.text())
}

pub fn handle(message: &Value, role: Role, ctx: &FilesCtx) -> Value {
    let request_id = message
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let payload = match assert_viewer_search_root(
        ctx,
        role,
        message.get("cwd").and_then(Value::as_str),
    ) {
        Ok(()) => {
            let entries = search(&request_options(message));
            let directories: Vec<&str> = entries
                .iter()
                .filter(|e| e.kind == Kind::Directory)
                .map(|e| e.path.as_str())
                .collect();
            let entries: Vec<Value> = entries
                .iter()
                .map(|e| json!({ "path": e.path, "kind": e.kind.as_str() }))
                .collect();
            json!({ "directories": directories, "entries": entries, "error": null, "requestId": request_id })
        }
        Err(error) => {
            json!({ "directories": [], "entries": [], "error": error, "requestId": request_id })
        }
    };
    json!({ "type": "session", "message": { "type": "directory_suggestions_response", "payload": payload } })
}

#[cfg(test)]
mod tests;
