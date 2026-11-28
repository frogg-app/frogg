import {
  ChevronDown,
  ChevronRight,
  Filter,
  FolderGit2,
  History,
  Layers,
  MessageSquare,
  Pin,
  Plus,
  Server,
} from "lucide-react-native";
import { useCallback, useMemo, useRef, useState, type ReactNode } from "react";
import { Pressable, ScrollView, StyleSheet, TextInput, View } from "react-native";
import { Brackets, BracketScope } from "./Brackets";
import { useHosts } from "../daemon/hosts";
import { parseQuestions } from "./chat/QuestionCard";
import { answerPermission, connect, useDaemon, useOtherHostSessions } from "../daemon/store";
import { bucketOf, type Bucket, type Session } from "../daemon/types";
import { alpha, anim, color, ease, font, motion, scheme, web } from "../theme/tokens";
import { useUi } from "../ui-store";
import { ago } from "../util";
import { Button } from "./Button";
import { Cut } from "./Cut";
import { useRunningSubWork } from "../daemon/subwork";
import { openSessionChat, useRowSubWork } from "./subwork/hooks";
import { SubWorkBody, SubWorkChip } from "./subwork/views";
import { useContextMenu } from "./sessions/contextMenu";
import {
  isChat,
  openSheet,
  projectIdOf,
  toggleHostCollapsed,
  useDirectory,
  type Prefs,
} from "./sessions/directory";
import { buildFamily, familyRows, sessionKey } from "./sessions/family";
import { ageGroup, HistoryList } from "./sessions/history";
import { DisplayMenu, ScopeMenu, SessionMenu } from "./sessions/menus";
import { splitByHost, type HostSection } from "./sessions/hostSections";
import { groupByHost, HostTerminals, useMergedTerminals } from "./sessions/merged";
import type { TerminalInfo } from "../daemon/terminals";
import { usePrefs } from "../prefs";
import { LabelChip, SessionSheets } from "./sessions/sheets";
import { StatusSummary } from "./sessions/StatusSummary";
import { StatusGlyph } from "./StatusGlyph";
import { T } from "./Text";
import { useAnchor, type Rect } from "./tools/Menu";

/** State sections, most urgent first. A session sits in the most urgent state of itself and its subagents. */
const ORDER: Array<{ b: Bucket; label: string; hint: string }> = [
  { b: "needs", label: "Needs you", hint: "Waiting for your approval or answer" },
  { b: "failed", label: "Failed", hint: "Stopped with an error" },
  { b: "review", label: "Ready to review", hint: "Finished a turn you have not opened yet" },
  { b: "working", label: "Working", hint: "Running a turn now" },
  { b: "idle", label: "Idle", hint: "Waiting for your next message" },
];

export function useBuckets() {
  const sessions = useDaemon((s) => s.sessions);
  return useMemo(() => {
    const out: Record<Bucket, Session[]> = {
      needs: [],
      failed: [],
      review: [],
      working: [],
      idle: [],
    };
    for (const s of Object.values(sessions)) out[bucketOf(s.agent)].push(s);
    for (const list of Object.values(out))
      list.sort((a, b) => Date.parse(b.agent.updatedAt) - Date.parse(a.agent.updatedAt));
    return out;
  }, [sessions]);
}

const openNewSession = () => useUi.getState().setNewSession(true);
const openImport = () => openSheet({ kind: "import" });

interface Group {
  key: string;
  label: string;
  /** What the section means, under its label (state sections). */
  hint?: string;
  list: Session[];
  /** Grouped by host (terminals merged in): whose terminals follow the sessions. */
  hostId?: string | null;
  /** Grouped by project: the project's name, drawn as an avatar and a readable header. */
  project?: string;
  /** Another host's project (not separated by host): its host, named once, quietly. */
  host?: string;
}

/** Branch names that say nothing beyond "the default checkout". */
const PLAIN_BRANCHES = new Set(["main", "master", "trunk", "develop"]);

/** The branch, only when it tells the reader something the title does not. */
export function telling(branch: string | null, title: string): string | null {
  if (!branch || PLAIN_BRANCHES.has(branch)) return null;
  const t = title.toLowerCase();
  return t === branch.toLowerCase() ? null : branch;
}

/** HSL to #rrggbb, so the tint helpers (which take hex) can wash it. */
function hsl(h: number, s: number, l: number): string {
  const a = s * Math.min(l, 1 - l);
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    const c = l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
    return Math.round(c * 255)
      .toString(16)
      .padStart(2, "0");
  };
  return `#${f(0)}${f(8)}${f(4)}`;
}

/**
 * A stable accent per project name, so a project keeps its colour across hosts and reloads.
 * Hashed onto 24 hues (not the five status colours), so neighbours rarely match.
 */
export function hueOf(name: string): string {
  let h = 0;
  for (let i = 0; i < name.length; i += 1) h = (h * 31 + name.charCodeAt(i)) | 0;
  const light = scheme === "light";
  return hsl((Math.abs(h) % 24) * 15, light ? 0.55 : 0.6, light ? 0.4 : 0.68);
}

const branchOf = (x: Session) =>
  x.project?.checkout.isGit ? x.project.checkout.currentBranch : null;
const projectName = (x: Session) => x.project?.projectName ?? x.agent.cwd.split("/").pop() ?? "";

const rank = (x: Session) => ORDER.findIndex((o) => o.b === bucketOf(x.agent));

function sorter(sort: Prefs["sort"], pinned: (x: Session) => boolean) {
  return (a: Session, b: Session) => {
    const p = Number(pinned(b)) - Number(pinned(a));
    if (p) return p;
    if (sort === "title") return (a.agent.title ?? "").localeCompare(b.agent.title ?? "");
    if (sort === "state") {
      const r = rank(a) - rank(b);
      if (r) return r;
    }
    const key = sort === "created" ? "createdAt" : "updatedAt";
    return Date.parse(b.agent[key]) - Date.parse(a.agent[key]);
  };
}

/** A workspace's diff is its own, not each session's: the keys of its first row per group. */
function firstOfWorkspace(groups: Group[]): Set<string> {
  const rows = new Set<string>();
  for (const g of groups) {
    const seen = new Set<string>();
    for (const x of g.list) {
      const ws = x.agent.workspaceId;
      if (ws && seen.has(ws)) continue;
      if (ws) seen.add(ws);
      rows.add(sessionKey(x));
    }
  }
  return rows;
}

/** Labels A–Z, then No label last; it says how to label when nothing is labelled yet. */
function orderLabelGroups(groups: Group[]): void {
  const none = (g: Group) => g.key === "~none";
  groups.sort((a, b) => Number(none(a)) - Number(none(b)) || a.label.localeCompare(b.label));
  const rest = groups.find(none);
  if (rest) {
    rest.hint =
      groups.length === 1
        ? "Nothing is labelled yet. Add labels from a session's menu"
        : "Sessions without a label";
  }
}

/** The scoped, filtered, grouped rows the list shows, plus per-bucket counts for the meter. */
function useListModel(needle: string, terminals: Record<string, TerminalInfo[]> | null) {
  const sessions = useDaemon((s) => s.sessions);
  const others = useOtherHostSessions();
  const hosts = useHosts((s) => s.hosts);
  const dir = useDirectory();
  return useMemo(() => {
    const { scope, prefs, hidden, workspaces } = dir;
    const labelsOf = (x: Session) =>
      (x.agent.workspaceId && workspaces[x.agent.workspaceId]?.labels) || [];
    const pinned = (x: Session) =>
      !!(x.agent.workspaceId && workspaces[x.agent.workspaceId]?.pinnedAt);
    const chats = scope === "chats";
    // "All projects" spans every connected host; a project or chats scope is the active host's.
    const pool =
      scope === "all" ? [...Object.values(sessions), ...others] : Object.values(sessions);
    const hostName = (x: Session) => hosts.find((h) => h.id === x.hostId)?.name ?? "host";
    // Children take their root's scope and section; their rows live under the parent's.
    const fam = buildFamily(pool);
    const { inScope, roots, nested, withKids } = familyRows(pool, fam, {
      inScope: (root) =>
        isChat(root, dir) === chats &&
        (chats || scope === "all" || projectIdOf(root, dir) === scope),
      passes: (root) =>
        (prefs.showHidden || !hidden.includes(root.agent.id)) &&
        (!prefs.label || labelsOf(root).includes(prefs.label)),
      matches: (x) =>
        !needle ||
        `${x.agent.title ?? ""} ${projectName(x)} ${branchOf(x) ?? ""}`
          .toLowerCase()
          .includes(needle),
    });
    const counts: Record<Bucket, number> = { needs: 0, failed: 0, review: 0, working: 0, idle: 0 };
    for (const x of inScope) counts[bucketOf(x.agent)] += 1;
    const visible = roots.sort(sorter(prefs.sort, pinned));
    const groups: Group[] = [];
    const push = (key: string, label: string, x: Session, extra?: Partial<Group>) => {
      let g = groups.find((y) => y.key === key);
      if (!g) {
        g = { key, label, list: [], ...extra };
        groups.push(g);
      }
      g.list.push(x);
    };
    if (chats) {
      // Already newest-first, so calendar groups come out in order.
      for (const x of visible) {
        const g = ageGroup(x.agent.updatedAt);
        push(g, g, x);
      }
    } else if (terminals) {
      const activeId = useHosts.getState().activeId;
      const withTerminals = new Set(
        Object.entries(terminals)
          // A project scope is the active host's, so only its terminals join it.
          .filter(([id, l]) => l.length > 0 && (scope === "all" || id === activeId))
          .map(([id]) => id),
      );
      groups.push(...groupByHost(visible, hosts, activeId, withTerminals));
    } else if (prefs.group === "project") {
      // With more than one host in the list, every project header names its host, the active
      // one's included; otherwise only the other hosts' projects would say where they run.
      // Host sections already name the host, so the project header drops it there.
      const multiHost = visible.some((x) => x.hostId);
      const activeName = hosts.find((h) => h.id === useHosts.getState().activeId)?.name;
      const headerHost = (x: Session) => {
        if (prefs.byHost) return undefined;
        if (x.hostId) return hostName(x);
        return multiHost ? activeName : undefined;
      };
      for (const x of visible) {
        const name = projectName(x);
        const extra = { project: name, host: headerHost(x) };
        if (x.hostId) push(`${x.hostId}:${name}`, name, x, extra);
        else push(projectIdOf(x, dir) ?? name, name, x, extra);
      }
      groups.sort((a, b) => a.label.localeCompare(b.label));
    } else if (prefs.group === "labels") {
      for (const x of visible) {
        const ls = labelsOf(x);
        if (!ls.length) push("~none", "No label", x);
        for (const l of ls) push(`l:${l}`, l, x);
      }
      orderLabelGroups(groups);
    } else {
      for (const o of ORDER) {
        const list = visible.filter((x) => fam.bucketOf(x) === o.b);
        if (list.length) groups.push({ key: o.b, label: o.label, hint: o.hint, list });
      }
    }
    const activeId = useHosts.getState().activeId;
    const activeName = hosts.find((h) => h.id === activeId)?.name;
    for (const g of groups) g.list = withKids(g.list);
    const diffRows = firstOfWorkspace(groups);
    // Separate by host: one section per host around the grouping. A single host gets no
    // section header (it would only repeat the one name), so the list looks as it did.
    const split =
      prefs.byHost && !chats && !terminals
        ? splitByHost(groups, activeId, (id) => hosts.find((h) => h.id === id)?.name ?? "host")
        : null;
    const sections = split && split.length > 1 ? split : null;
    // The Show > Host line: named once. Host sections, host groups and project headers already
    // say it, so rows repeat it only in groupings that do not (state, labels).
    const hostShown = !!sections || !!terminals || (prefs.group === "project" && !chats);
    const hostOf = (x: Session) => {
      // One host in the list: naming it on every row says nothing.
      if (!prefs.show.host || hostShown || !visible.some((y) => y.hostId)) return undefined;
      return x.hostId ? hostName(x) : activeName;
    };
    return {
      groups,
      sections,
      counts,
      total: inScope.length,
      scopeName: scopeName(dir),
      hostOf,
      nested,
      diffRows,
    };
  }, [sessions, others, hosts, dir, needle, terminals]);
}

function scopeName(d: ReturnType<typeof useDirectory.getState>): string {
  if (d.scope === "all") return "All projects";
  if (d.scope === "chats") return "Chats";
  if (d.scope === "archived") return "History";
  return d.projects.find((p) => p.projectId === d.scope)?.projectDisplayName ?? "Project";
}

function ScopeIcon({ scope }: { scope: string }) {
  if (scope === "chats") return <MessageSquare size={14} color={color.cyan2} />;
  if (scope === "archived") return <History size={14} color={color.cyan2} />;
  if (scope === "all") return <Layers size={14} color={color.cyan2} />;
  return <FolderGit2 size={14} color={color.cyan2} />;
}

export function SessionList() {
  const [q, setQ] = useState("");
  const scope = useDirectory((d) => d.scope);
  const needle = q.trim().toLowerCase();
  // Terminals merged into this list (opt-in): grouped by host, outside the chats and history views.
  const mergePref = usePrefs((p) => p.sessionsWithTerminals);
  const merged = mergePref && scope !== "chats" && scope !== "archived";
  const terminals = useMergedTerminals(merged);
  const {
    groups,
    sections,
    counts,
    total,
    scopeName: name,
    hostOf,
    nested,
    diffRows,
  } = useListModel(needle, merged ? terminals : null);
  const terminalCount = merged ? Object.values(terminals).reduce((n, l) => n + l.length, 0) : 0;
  // Sub-work is read from the active host, so only its own sessions are asked about.
  const ids = useMemo(
    () => groups.flatMap((g) => g.list.filter((x) => !x.hostId).map((x) => x.agent.id)),
    [groups],
  );
  const subRunning = useRunningSubWork(ids);
  const scopeA = useAnchor();
  const displayA = useAnchor();
  const [menu, setMenu] = useState<{ id: string; rect: Rect } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const openMenu = useCallback((id: string, rect: Rect) => setMenu({ id, rect }), []);
  const collapsed = useDirectory((d) => d.prefs.collapsedHosts);
  const chats = scope === "chats";
  const history = scope === "archived";
  const ctx = useMemo<GroupCtx>(
    () => ({ chats, hostOf, nested, diffRows, openMenu, merged, terminals, needle }),
    [chats, hostOf, nested, diffRows, openMenu, merged, terminals, needle],
  );
  let body: ReactNode;
  if (history) body = <HistoryList />;
  else if (!total && !terminalCount)
    body = <Empty name={name} chats={chats} all={scope === "all"} />;
  else
    body = (
      <>
        {!chats && <StatusSummary key={name} counts={counts} sub={subRunning} />}
        <Cut size={5} style={s.filter}>
          <TextInput
            value={q}
            onChangeText={setQ}
            placeholder={chats ? "Filter chats" : "Filter sessions"}
            placeholderTextColor={color.faint}
            style={s.filterIn}
          />
          <T v="mono" style={s.kbd}>
            /
          </T>
        </Cut>
        <ScrollView style={s.scroll} contentContainerStyle={s.scrollBody}>
          <BracketScope>
            {sections
              ? sections.map((sec) => (
                  <HostSectionView
                    key={sec.key}
                    sec={sec}
                    open={!collapsed.includes(sec.key)}
                    ctx={ctx}
                  />
                ))
              : groups.map((g) => <GroupView key={g.key} g={g} ctx={ctx} />)}
          </BracketScope>
          {!groups.length && <T style={s.none}>Nothing matches.</T>}
        </ScrollView>
      </>
    );
  return (
    <View style={s.root}>
      <View style={s.head}>
        <View ref={scopeA.ref} collapsable={false}>
          <Pressable
            style={s.scope}
            onPress={scopeA.open}
            accessibilityLabel="Switch scope"
            accessibilityRole="button"
          >
            <ScopeIcon scope={scope} />
            <T v="display" style={s.scopeT} numberOfLines={1}>
              {name}
            </T>
            <ChevronDown size={14} color={color.faint} />
          </Pressable>
        </View>
        <View style={s.spacer} />
        <View ref={displayA.ref} collapsable={false}>
          <Pressable onPress={displayA.open} accessibilityLabel="Display options" style={s.icon}>
            <Filter size={15} color={color.faint} />
          </Pressable>
        </View>
        <Pressable onPress={openNewSession} accessibilityLabel="New session" style={s.icon}>
          <Plus size={17} color={color.faint} />
        </Pressable>
      </View>
      {body}
      <ScopeMenu rect={scopeA.rect} onClose={scopeA.close} />
      <DisplayMenu rect={displayA.rect} onClose={displayA.close} />
      <SessionMenu rect={menu?.rect ?? null} agentId={menu?.id ?? null} onClose={closeMenu} />
      <SessionSheets />
    </View>
  );
}

interface GroupCtx {
  chats: boolean;
  hostOf: (x: Session) => string | undefined;
  diffRows: Set<string>;
  nested: ReadonlySet<string>;
  openMenu: (id: string, r: Rect) => void;
  merged: boolean;
  terminals: Record<string, TerminalInfo[]>;
  needle: string;
}

function GroupView({ g, ctx }: { g: Group; ctx: GroupCtx }) {
  const { terminals } = ctx;
  return (
    <View>
      {g.project ? (
        <ProjectHead name={g.project} host={g.host} count={g.list.length} />
      ) : (
        <View style={s.groupHead}>
          <View style={s.groupText}>
            <T v="label">{g.label}</T>
            {g.hint && (
              <T style={s.groupHint} numberOfLines={1}>
                {g.hint}
              </T>
            )}
          </View>
          <T v="mono" style={s.groupN}>
            {g.list.length + (g.hostId ? (terminals[g.hostId]?.length ?? 0) : 0)}
          </T>
        </View>
      )}
      {g.list.map((sess) => (
        <Row
          key={`${sess.hostId ?? ""}:${sess.agent.id}`}
          sess={sess}
          chat={ctx.chats}
          host={ctx.hostOf(sess)}
          nested={ctx.nested.has(sessionKey(sess))}
          inProject={!!g.project}
          showDiff={ctx.diffRows.has(sessionKey(sess))}
          onMenu={ctx.openMenu}
        />
      ))}
      {ctx.merged && g.hostId && (
        <HostTerminals hostId={g.hostId} list={terminals[g.hostId] ?? []} needle={ctx.needle} />
      )}
    </View>
  );
}

/** A row's project in flat groupings: the header's avatar, small, then the name in its hue. */
function ProjectTag({ name }: { name: string }) {
  const hue = hueOf(name);
  return (
    <View style={s.tag}>
      <Cut size={3} style={[s.tagAv, { backgroundColor: alpha(hue, 0.16) }]}>
        <T v="display" style={[s.tagAvT, { color: hue }]}>
          {(name[0] ?? "?").toUpperCase()}
        </T>
      </Cut>
      <T style={[s.proj, { color: hue }]} numberOfLines={1}>
        {name}
      </T>
    </View>
  );
}

/** A project group's header: a chamfered letter avatar in the project's hue, then its name. */
function ProjectHead({ name, host, count }: { name: string; host?: string; count: number }) {
  const hue = hueOf(name);
  const tint = useMemo(
    () => ({ bg: { backgroundColor: alpha(hue, 0.16) }, fg: { color: hue } }),
    [hue],
  );
  return (
    <View style={s.projHead} accessibilityRole="header">
      <Cut size={5} style={[s.avatar, tint.bg]}>
        <T v="display" style={[s.avatarT, tint.fg]}>
          {(name[0] ?? "?").toUpperCase()}
        </T>
      </Cut>
      <T v="display" style={s.projName} numberOfLines={1}>
        {name}
      </T>
      {host && (
        <View style={s.projHost}>
          <Server size={11} color={color.faint} />
          <T v="mono" style={s.projHostT} numberOfLines={1}>
            {host}
          </T>
        </View>
      )}
      <T v="mono" style={s.groupN}>
        {count}
      </T>
    </View>
  );
}

function HostSectionView({
  sec,
  open,
  ctx,
}: {
  sec: HostSection<Group>;
  open: boolean;
  ctx: GroupCtx;
}) {
  const toggle = useCallback(() => toggleHostCollapsed(sec.key), [sec.key]);
  return (
    <View>
      <Pressable
        onPress={toggle}
        accessibilityRole="button"
        accessibilityState={open ? EXPANDED : COLLAPSED}
        accessibilityLabel={`${sec.name}, ${sec.count} sessions`}
      >
        {({ hovered }) => (
          <View style={[s.hostHead, hovered && s.hostHeadHover]}>
            <ChevronRight size={13} color={color.faint} style={open ? s.chevOpen : s.chev} />
            <Server size={12} color={color.muted} />
            <T style={s.hostName} numberOfLines={1}>
              {sec.name}
            </T>
            <T v="mono" style={s.groupN}>
              {sec.count}
            </T>
          </View>
        )}
      </Pressable>
      {open && (
        <View style={s.hostBody}>
          {sec.groups.map((g) => (
            <GroupView key={g.key} g={g} ctx={ctx} />
          ))}
        </View>
      )}
    </View>
  );
}

const EXPANDED = { expanded: true };
const COLLAPSED = { expanded: false };

function Empty({ name, chats, all }: { name: string; chats: boolean; all: boolean }) {
  let title = `No sessions in ${name} yet`;
  if (chats) title = "No chats yet";
  else if (all) title = "No sessions yet";
  return (
    <View style={s.empty}>
      <View style={s.emptyMarkBox}>
        <View style={[s.emptyRing, s.emptyRingLoop]} />
        <View style={[s.emptyMark, s.emptyMarkLoop]} />
      </View>
      <T v="display" style={s.emptyT}>
        {title}
      </T>
      <T style={s.emptyB}>
        {chats
          ? "Ask a quick question without a project."
          : "Start one on a new worktree, or import an existing conversation."}
      </T>
      <Button kind="primary" label="New session" onPress={openNewSession} />
      {!chats && (
        <Pressable onPress={openImport}>
          <T style={s.emptyLink}>Import…</T>
        </Pressable>
      )}
    </View>
  );
}

/** Makes the session's host active (a no-op wait when it already is), then opens the session. */
async function openOnItsHost(sess: Session): Promise<void> {
  const host = sess.hostId && useHosts.getState().hosts.find((h) => h.id === sess.hostId);
  if (host) await connect(host);
  openSessionChat(sess.agent.id);
}

function Row({
  sess,
  chat,
  host,
  nested,
  showDiff,
  inProject,
  onMenu,
}: {
  sess: Session;
  chat: boolean;
  /** Under a project header, which already names the project. */
  inProject?: boolean;
  /** Draw the workspace diff stat (only its first row in a group does). */
  showDiff?: boolean;
  /** Another host's subagent, drawn indented under its parent's row. */
  nested?: boolean;
  /** Host name, shown when the list mixes sessions from several hosts. */
  host?: string;
  onMenu: (id: string, r: Rect) => void;
}) {
  const a = sess.agent;
  const elsewhere = !!sess.hostId;
  const bucket = bucketOf(a);
  const selected = useUi((st) => !elsewhere && st.selected === a.id);
  const prefs = useDirectory((d) => d.prefs);
  const ws = useDirectory((d) => (a.workspaceId ? d.workspaces[a.workspaceId] : undefined));
  const catalog = useDirectory((d) => d.labels);
  const hidden = useDirectory((d) => d.hidden.includes(a.id));
  const ref = useRef<View>(null);
  const sub = useRowSubWork(a.id, !elsewhere && (a.status === "running" || selected));
  const perm = a.pendingPermissions[0];
  const plan = perm?.kind === "plan";
  // A question needs an answer, not an approval: its button opens the session's QuestionCard.
  const question = perm?.kind === "question";
  const asked = useMemo(
    () => (question ? (parseQuestions(perm.input)?.[0]?.question ?? null) : null),
    [question, perm?.input],
  );
  const branch = branchOf(sess);
  const open = useCallback(() => void openOnItsHost(sess), [sess]);
  // Menu actions run against the active host, so another host's session opens instead.
  const menuAt = useCallback(
    (r: Rect) => (elsewhere ? void openOnItsHost(sess) : onMenu(a.id, r)),
    [a.id, elsewhere, onMenu, sess],
  );
  useContextMenu(ref, menuAt);
  const longPress = useCallback(() => {
    ref.current?.measureInWindow((x, y, w, h) => menuAt({ x, y, w, h }));
  }, [menuAt]);
  // Plans and questions need the session open; anything else approves in place.
  const act = useCallback(() => {
    if (!perm || perm.kind === "plan" || perm.kind === "question" || elsewhere)
      void openOnItsHost(sess);
    else void answerPermission(a.id, perm.id, true);
  }, [a.id, elsewhere, perm, sess]);
  const title = prefs.title === "branch" && branch ? branch : a.title || "Untitled session";
  const labels = prefs.show.labels ? (ws?.labels ?? []) : [];
  const shownBranch = prefs.title === "branch" ? null : telling(branch, title);
  const diff = ws?.diffStat;
  const hasDiff = showDiff && !!diff && (diff.additions > 0 || diff.deletions > 0);
  return (
    <View ref={ref} collapsable={false}>
      <Pressable onPress={open} onLongPress={longPress} delayLongPress={350}>
        {({ hovered }) => (
          <View
            style={[
              s.row,
              nested && s.rowNested,
              hovered && s.rowHover,
              selected && s.rowOn,
              hidden && s.rowHidden,
            ]}
          >
            <Brackets on={selected} />
            <View style={s.rowTop}>
              <View style={s.glyph}>
                {chat ? (
                  <MessageSquare size={12} color={color.muted} />
                ) : (
                  <StatusGlyph bucket={bucket} />
                )}
              </View>
              <T numberOfLines={1} style={s.title}>
                {title}
              </T>
              {ws?.pinnedAt && <Pin size={11} color={color.faint} />}
              <SubWorkChip
                items={sub.items}
                variant={sub.variant}
                open={sub.open}
                onToggle={sub.toggle}
              />
              <T v="mono" style={s.time}>
                {ago(a.updatedAt)}
              </T>
            </View>
            <View style={s.meta}>
              {nested && (
                <T v="mono" style={s.branch}>
                  subagent
                </T>
              )}
              {chat && (
                <T style={s.proj} numberOfLines={1}>
                  {a.model ?? a.provider} · read-only sandbox
                </T>
              )}
              {!chat && !inProject && prefs.show.project && <ProjectTag name={projectName(sess)} />}
              {!chat && prefs.show.branch && shownBranch && (
                <T v="mono" numberOfLines={1} style={s.branch}>
                  {shownBranch}
                </T>
              )}
              {!chat && prefs.show.provider && (
                <T v="mono" numberOfLines={1} style={s.branch}>
                  {a.provider}
                </T>
              )}
              {hasDiff && (
                <T v="mono" style={s.diff}>
                  <T v="mono" style={s.add}>{`+${diff.additions}`}</T>{" "}
                  <T v="mono" style={s.del}>{`-${diff.deletions}`}</T>
                </T>
              )}
              {labels.map((l) => (
                <LabelChip key={l} name={l} c={catalog.find((c) => c.name === l)?.color} />
              ))}
            </View>
            {host && (
              <View style={s.hostLine}>
                <Server size={10} color={color.faint} />
                <T v="mono" numberOfLines={1} style={s.host}>
                  {host}
                </T>
              </View>
            )}
            {bucket === "failed" && a.lastError && (
              <T v="mono" numberOfLines={2} style={s.error}>
                {a.lastError}
              </T>
            )}
            {perm && (
              <View style={s.permRow}>
                <View style={s.permCmd}>
                  <PermLabel plan={plan} asked={asked} fallback={perm.title ?? perm.name} />
                </View>
                <Pressable onPress={act}>
                  <Cut size={6} style={s.approve}>
                    <T style={s.approveT}>{actLabel(plan, question)}</T>
                    {!question && (
                      <T v="mono" style={s.approveK}>
                        A
                      </T>
                    )}
                  </Cut>
                </Pressable>
              </View>
            )}
            <SubWorkBody
              items={sub.items}
              variant={sub.variant}
              open={sub.open}
              onOpen={sub.onOpen}
            />
          </View>
        )}
      </Pressable>
    </View>
  );
}

function actLabel(plan: boolean, question: boolean): string {
  if (plan) return "Review";
  return question ? "Answer" : "Approve";
}

function PermLabel({
  plan,
  asked,
  fallback,
}: {
  plan: boolean;
  asked: string | null;
  fallback: string;
}) {
  if (plan)
    return (
      <T v="mono" numberOfLines={1} style={s.permPlan}>
        Plan ready
      </T>
    );
  if (asked)
    return (
      <T numberOfLines={1} style={s.permAsk}>
        {asked}
      </T>
    );
  return (
    <T v="mono" numberOfLines={1} style={s.permText}>
      {fallback}
    </T>
  );
}

export { Brackets, BracketScope } from "./Brackets";

const s = StyleSheet.create({
  root: { flex: 1, backgroundColor: color.bg2 },
  head: {
    flexDirection: "row",
    alignItems: "center",
    paddingHorizontal: 14,
    paddingTop: 14,
    paddingBottom: 10,
  },
  scope: { flexDirection: "row", alignItems: "center", gap: 7, flexShrink: 1 },
  scopeT: { fontSize: 15, flexShrink: 1 },
  spacer: { flex: 1 },
  icon: { marginLeft: 14, padding: 2 },
  none: { color: color.faint, fontSize: 12.5, textAlign: "center", marginTop: 24 },
  empty: { alignItems: "center", paddingHorizontal: 28, paddingTop: 48, gap: 10 },
  emptyMarkBox: {
    width: 48,
    height: 48,
    alignItems: "center",
    justifyContent: "center",
    marginBottom: 2,
  },
  emptyMark: {
    width: 34,
    height: 34,
    backgroundColor: color.line2,
    transform: [{ rotate: "45deg" }],
  },
  // Rests, then a quarter turn with a brief lift; the ring sheds off as it lands.
  emptyMarkLoop: anim(
    {
      "0%, 55%": { transform: "rotate(45deg) scale(1)", backgroundColor: color.line2 },
      "70%": { transform: "rotate(105deg) scale(0.86)", backgroundColor: color.faint },
      "82%, 100%": { transform: "rotate(135deg) scale(1)", backgroundColor: color.line2 },
    },
    "3.6s",
    "cubic-bezier(0.65, 0, 0.35, 1)",
    "infinite",
  ),
  emptyRing: {
    position: "absolute",
    width: 34,
    height: 34,
    borderWidth: 1,
    borderColor: alpha(color.cyan2, 0.5),
    opacity: 0,
    transform: [{ rotate: "45deg" }],
  },
  emptyRingLoop: anim(
    {
      "0%, 76%": { opacity: 0, transform: "rotate(135deg) scale(1)" },
      "80%": { opacity: 0.8, transform: "rotate(135deg) scale(1.02)" },
      "100%": { opacity: 0, transform: "rotate(135deg) scale(1.55)" },
    },
    "3.6s",
    "ease-out",
    "infinite",
  ),
  emptyT: { fontSize: 14.5, textAlign: "center" },
  emptyB: { fontSize: 12.5, color: color.muted, textAlign: "center", lineHeight: 19 },
  emptyLink: { fontSize: 12.5, color: color.text, marginTop: 4 },
  rowHidden: { opacity: 0.5 },
  filter: {
    flexDirection: "row",
    alignItems: "center",
    marginHorizontal: 12,
    marginBottom: 6,
    backgroundColor: color.panel,
    borderWidth: 1,
    borderColor: color.line,
  },
  filterIn: {
    flex: 1,
    paddingHorizontal: 10,
    paddingVertical: 7,
    color: color.text,
    fontFamily: font.body,
    fontSize: 13,
    ...web({ outlineStyle: "none" }),
  },
  kbd: {
    borderWidth: 1,
    borderColor: color.line2,
    paddingHorizontal: 5,
    marginRight: 8,
    fontSize: 10,
  },
  scroll: { flex: 1 },
  scrollBody: { paddingBottom: 16 },
  groupHead: {
    flexDirection: "row",
    justifyContent: "space-between",
    paddingHorizontal: 16,
    paddingTop: 16,
    paddingBottom: 6,
  },
  groupN: { color: color.faint, fontSize: 10.5 },
  hostHead: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    paddingHorizontal: 16,
    paddingTop: 14,
    paddingBottom: 8,
    borderBottomWidth: 1,
    borderBottomColor: color.line,
    ...web({ transition: `background-color 150ms ${ease}` }),
  },
  hostHeadHover: { backgroundColor: alpha(color.cyan, 0.04) },
  hostName: { flex: 1, fontSize: 13, color: color.text },
  hostBody: { ...motion.fade },
  chev: { transform: [{ rotate: "0deg" }], ...web({ transition: `transform 200ms ${ease}` }) },
  chevOpen: { transform: [{ rotate: "90deg" }], ...web({ transition: `transform 200ms ${ease}` }) },
  groupText: { flex: 1, gap: 2 },
  groupHint: { fontSize: 11, color: color.faint },
  rowNested: { marginLeft: 26, borderLeftWidth: 1, borderLeftColor: color.line },
  row: {
    marginHorizontal: 8,
    paddingHorizontal: 8,
    paddingVertical: 9,
    borderBottomWidth: 1,
    borderBottomColor: color.line,
  },
  rowHover: { backgroundColor: color.wash },
  rowOn: { backgroundColor: alpha(color.cyan2, 0.05) },
  rowTop: { flexDirection: "row", alignItems: "flex-start", gap: 4 },
  glyph: { width: 14, paddingTop: 5 },
  title: { flex: 1, fontSize: 13.5, fontWeight: "500" },
  time: { fontSize: 10.5, color: color.faint },
  meta: {
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    gap: 8,
    marginTop: 4,
    marginLeft: 18,
  },
  proj: { fontSize: 12, color: color.muted },
  tag: { flexDirection: "row", alignItems: "center", gap: 5, flexShrink: 1 },
  tagAv: { width: 14, height: 14, alignItems: "center", justifyContent: "center" },
  tagAvT: { fontSize: 9, fontWeight: "600" },
  host: { fontSize: 11, color: color.faint, flexShrink: 1 },
  hostLine: { flexDirection: "row", alignItems: "center", gap: 5, marginTop: 3, marginLeft: 18 },
  diff: { fontSize: 11 },
  add: { fontSize: 11, color: color.mint },
  del: { fontSize: 11, color: color.coral },
  projHead: {
    flexDirection: "row",
    alignItems: "center",
    gap: 9,
    paddingHorizontal: 16,
    paddingTop: 16,
    paddingBottom: 6,
  },
  avatar: { width: 22, height: 22, alignItems: "center", justifyContent: "center" },
  avatarT: { fontSize: 12, fontWeight: "600" },
  projName: { flex: 1, fontSize: 14, color: color.text },
  projHost: { flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 1 },
  projHostT: { fontSize: 11, color: color.faint },
  branch: { fontSize: 11, color: color.faint, flexShrink: 1 },
  error: { color: color.coral, marginTop: 6, marginLeft: 14 },
  permRow: { flexDirection: "row", gap: 8, marginTop: 8, marginLeft: 18 },
  permCmd: {
    flex: 1,
    backgroundColor: alpha(color.amber, 0.07),
    paddingHorizontal: 8,
    justifyContent: "center",
  },
  permText: { color: color.text },
  permPlan: { color: color.amber },
  permAsk: { color: color.text, fontSize: 12.5 },
  approve: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    paddingHorizontal: 10,
    paddingVertical: 5,
    backgroundColor: color.cyan2,
    ...web({ backgroundImage: `linear-gradient(135deg, ${color.cyan2}, ${color.cyan})` }),
  },
  approveT: { fontWeight: "600", color: color.onAccent, fontSize: 12.5 },
  approveK: {
    fontSize: 9.5,
    color: color.onAccent,
    borderWidth: 1,
    borderColor: alpha(color.onAccent, 0.35),
    paddingHorizontal: 3,
  },
});
