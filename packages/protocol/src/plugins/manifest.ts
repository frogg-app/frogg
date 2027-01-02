import { z } from "zod";

/**
 * Frogg plugin manifest (`frogg-plugin.json`) and declarative contribution schemas.
 * Shared by the daemon, client, CLI and repo CI. See docs/plans/plugins.md.
 *
 * These schemas are strict about what a *manifest* may contain. Wire messages that
 * echo manifest data (plugins.list, plugins.get_catalog) use open strings for enum-like
 * fields so an older client can still parse a newer daemon's output.
 */

export const PLUGIN_MANIFEST_FILENAME = "frogg-plugin.json";

/** API versions this build of the host can load. */
export const SUPPORTED_PLUGIN_API_VERSIONS = [1, 2] as const;
export const CURRENT_PLUGIN_API_VERSION = 2;

export const PLUGIN_ID_PATTERN = /^[a-z0-9]+(\.[a-z0-9-]+)+$/;
/** Semver core with optional prerelease/build, e.g. 1.2.0, 1.2.0-beta.1. */
export const PLUGIN_VERSION_PATTERN =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$/;
/** Contribution ids: lowercase, digits, dot, dash, underscore. Command and session action ids
 * are also the plugin RPC method they invoke, so plugins conventionally prefix them with the
 * plugin id (e.g. `acme.jira-links.open`). */
export const PLUGIN_CONTRIBUTION_ID_PATTERN = /^[a-z0-9][a-z0-9_.-]*$/;

export const PluginIdSchema = z.string().max(128).regex(PLUGIN_ID_PATTERN);
export const PluginVersionSchema = z.string().max(64).regex(PLUGIN_VERSION_PATTERN);

export const PLUGIN_SCOPES = ["daemon", "client", "hybrid", "build"] as const;
export const PluginScopeSchema = z.enum(PLUGIN_SCOPES);
export type PluginScope = z.infer<typeof PluginScopeSchema>;

export const PLUGIN_CAPABILITIES = [
  "network",
  "filesystem.workspace",
  "process.spawn",
  "agent.read",
  "agent.write",
  "settings.store",
  "ui.contribute",
  "rpc",
  "ui.view",
  "media.microphone",
  "media.audio",
  "composer",
  "speech",
  "agent.manage",
  "agent.permissions",
  "workspaces.read",
  "todos.read",
  "todos.write",
  "ui.external",
] as const;
export const PluginCapabilitySchema = z.enum(PLUGIN_CAPABILITIES);

/**
 * Capabilities added in API v2. A manifest declaring any of them must declare `apiVersion: 2` or
 * later, which keeps them out of the v1 repository index that shipped hosts parse strictly.
 */
export const PLUGIN_V2_CAPABILITIES: readonly PluginCapability[] = [
  "agent.manage",
  "agent.permissions",
  "workspaces.read",
  "todos.read",
  "todos.write",
  "ui.external",
];

/**
 * Capabilities that let an outside identity drive agents. Granted at install like any other but
 * inert until the host owner enables remote control for the plugin, and refused outright when the
 * brand forbids remote control.
 */
export const PLUGIN_REMOTE_CONTROL_CAPABILITIES: readonly PluginCapability[] = [
  "agent.manage",
  "agent.permissions",
  "todos.write",
];

export function isRemoteControlCapability(value: string): boolean {
  return (PLUGIN_REMOTE_CONTROL_CAPABILITIES as readonly string[]).includes(value);
}
export type PluginCapability = z.infer<typeof PluginCapabilitySchema>;

export function isPluginCapability(value: unknown): value is PluginCapability {
  return typeof value === "string" && (PLUGIN_CAPABILITIES as readonly string[]).includes(value);
}

const ContributionIdSchema = z.string().max(64).regex(PLUGIN_CONTRIBUTION_ID_PATTERN);
const TitleSchema = z.string().min(1).max(120);

/** Command Center entry. Invoking it calls plugin RPC method `<id>` with `{}`. */
export const PluginCommandContributionSchema = z.object({
  id: ContributionIdSchema,
  title: TitleSchema,
  description: z.string().max(500).optional(),
});

/**
 * Session header button. Invoking it calls plugin RPC method `<id>` with `{ agentId, cwd }`.
 */
export const PluginSessionActionContributionSchema = z.object({
  id: ContributionIdSchema,
  title: TitleSchema,
  icon: z.string().max(64).optional(),
});

/**
 * Custom view: a visible sandboxed iframe in the app that loads the plugin's client entry and
 * calls its exported `views[<id>](root, ctx)`. Needs a client entry and the "ui.view" capability.
 */
export const PluginViewContributionSchema = z.object({
  id: ContributionIdSchema,
  title: TitleSchema,
  icon: z.string().max(64).optional(),
});

/**
 * Composer button. Invoking it calls plugin RPC method `<id>` with `{ agentId, cwd }` (either may
 * be null when the composer is not attached to an agent). Needs the "composer" capability.
 */
export const PluginComposerActionContributionSchema = z.object({
  id: ContributionIdSchema,
  title: TitleSchema,
  icon: z.string().max(64).optional(),
});

/** Largest JSON Schema an agent tool may declare for its input, in serialised bytes. */
export const PLUGIN_AGENT_TOOL_SCHEMA_MAX_BYTES = 8192;

/**
 * Agent tool (API v2): a tool the agents on this host can call through the Frogg MCP server's
 * `call_connector_tool`. Invoking it calls plugin RPC method `tool.<id>` with the agent's
 * arguments, and the RPC context carries the calling `agentId`. Needs the "rpc" capability.
 * `inputSchema` is a JSON Schema object shown to the agent; the plugin validates its own input.
 */
export const PluginAgentToolContributionSchema = z.object({
  id: ContributionIdSchema,
  title: TitleSchema,
  description: z.string().min(1).max(1000),
  inputSchema: z
    .record(z.string(), z.unknown())
    .refine((v) => JSON.stringify(v).length <= PLUGIN_AGENT_TOOL_SCHEMA_MAX_BYTES, {
      message: `inputSchema must serialise to at most ${PLUGIN_AGENT_TOOL_SCHEMA_MAX_BYTES} bytes`,
    })
    .optional(),
});
export type PluginAgentToolContribution = z.infer<typeof PluginAgentToolContributionSchema>;

export const PLUGIN_PANEL_KINDS = ["list", "markdown", "form"] as const;
export const PluginPanelKindSchema = z.enum(PLUGIN_PANEL_KINDS);

/**
 * Panel. Content comes from plugin RPC `panel.<id>.render` (see PluginPanelContentSchema);
 * form submissions go to `panel.<id>.submit` with `{ values }`.
 */
export const PluginPanelContributionSchema = z.object({
  id: ContributionIdSchema,
  title: TitleSchema,
  kind: PluginPanelKindSchema,
});

const ThemeKeySchema = z
  .string()
  .min(1)
  .max(48)
  .regex(/^[A-Za-z0-9_.-]+$/);
const ThemeValueSchema = z
  .string()
  .max(400)
  .regex(/^[^;{}<]*$/);

/**
 * Theme for the Rust client (apps/client/ui/styles/THEMING.md): colour tokens, shape/type/depth
 * tokens and optional CSS scoped to `:root[data-theme="<pluginId>.<id>"]`. Unset tokens come
 * from `extends` (a built-in theme id). Purely declarative; requires "ui.contribute".
 */
export const PluginThemeContributionSchema = z.object({
  id: ContributionIdSchema,
  label: TitleSchema,
  description: z.string().max(200).optional(),
  scheme: z.enum(["dark", "light"]).optional(),
  extends: z.string().max(64).optional(),
  colors: z.record(ThemeKeySchema, ThemeValueSchema).optional(),
  tokens: z.record(ThemeKeySchema, ThemeValueSchema).optional(),
  syntax: z.record(ThemeKeySchema, ThemeValueSchema).optional(),
  terminal: z.record(ThemeKeySchema, ThemeValueSchema).optional(),
  css: z.string().max(65536).optional(),
  /** Contract v2: component variants by attribute; the client validates names and values. */
  components: z.record(ThemeKeySchema, z.string().max(32)).optional(),
  /** Registered layout ids the theme offers, default first (client-side registry). */
  layouts: z.array(z.string().max(32)).max(8).optional(),
  density: z.enum(["compact", "comfortable", "airy"]).optional(),
});
export type PluginThemeContribution = z.infer<typeof PluginThemeContributionSchema>;

/**
 * Layout for the Rust client (THEMING.md "Your own layouts"): where the app's shared panels go.
 * Listed for every theme as `<pluginId>.<id>`; a theme of the same plugin names it by its own id.
 * Placement values are open strings: the client ignores the ones it does not know, takes the
 * rest from `extends` and holds sizes to usable ranges. Requires "ui.contribute".
 */
const LayoutPlaceSchema = z.string().max(32).optional();
const LayoutSizeSchema = z.number().min(0).max(4000).optional();
export const PluginLayoutContributionSchema = z.object({
  id: ContributionIdSchema,
  label: TitleSchema,
  description: z.string().max(200).optional(),
  extends: z.string().max(64).optional(),
  nav: LayoutPlaceSchema,
  sessions: LayoutPlaceSchema,
  side: LayoutPlaceSchema,
  header: LayoutPlaceSchema,
  composer: LayoutPlaceSchema,
  usage: LayoutPlaceSchema,
  surface: LayoutPlaceSchema,
  aside: z.boolean().optional(),
  asidePlace: LayoutPlaceSchema,
  columnSearch: z.boolean().optional(),
  statusInColumn: z.boolean().optional(),
  columnWidth: LayoutSizeSchema,
  railWidth: LayoutSizeSchema,
  timelineWidth: LayoutSizeSchema,
  gutter: LayoutSizeSchema,
  asideWidth: LayoutSizeSchema,
});
export type PluginLayoutContribution = z.infer<typeof PluginLayoutContributionSchema>;

export const PLUGIN_SETTING_TYPES = ["string", "secret", "number", "boolean", "select"] as const;
export const PluginSettingTypeSchema = z.enum(PLUGIN_SETTING_TYPES);

/** Value of a declared settings field. The settings store itself holds any JSON value. */
export const PluginSettingValueSchema = z.union([z.string(), z.number(), z.boolean(), z.null()]);
export type PluginSettingValue = z.infer<typeof PluginSettingValueSchema>;

/** One field on the plugin's settings page. Values live in the per-plugin settings store. */
export const PluginSettingFieldSchema = z.object({
  key: z
    .string()
    .min(1)
    .max(64)
    .regex(/^[A-Za-z0-9_.-]+$/),
  title: TitleSchema,
  type: PluginSettingTypeSchema,
  description: z.string().max(500).optional(),
  default: PluginSettingValueSchema.optional(),
  required: z.boolean().optional(),
  options: z
    .array(z.object({ value: z.string(), label: z.string() }))
    .max(100)
    .optional(),
  /** Of a number: with both `min` and `max` it is a slider. Older apps show a text field. */
  min: z.number().optional(),
  max: z.number().optional(),
  step: z.number().positive().optional(),
  /** Said after the number, such as "%" or " min". */
  unit: z.string().max(20).optional(),
  /** A heading, shown above the first of the fields in a row that have the same one. */
  group: z.string().max(80).optional(),
});

/**
 * Built-in features a plugin can switch on. The code ships with the host; installing the
 * plugin is the opt-in, so the feature reaches a host through the plugin pipeline (ad-hoc
 * download, consent, enable/disable) without its code living in the plugin. Honoured only
 * for official and brand plugins, and dev links in developer mode.
 */
export const PLUGIN_BUILTIN_FEATURES = ["companion"] as const;
export const PluginBuiltinFeatureSchema = z.enum(PLUGIN_BUILTIN_FEATURES);
export type PluginBuiltinFeature = z.infer<typeof PluginBuiltinFeatureSchema>;

/** Tabs Frogg adds to a plugin's page; "panels" holds the panels and commands on no other tab. */
export const PLUGIN_BUILTIN_TABS = [
  "overview",
  "sessions",
  "settings",
  "permissions",
  "panels",
  "logs",
  "danger",
] as const;

/**
 * One tab of the plugin's page: a built-in tab by name, `view:<id>` for one of its views, or a
 * new tab that shows the listed panels and commands (session actions count as commands). The
 * list's order is the tab order and the first tab opens with the plugin. Tabs left out follow in
 * the usual order.
 */
export const PluginTabSchema = z.union([
  z.string().min(1).max(80),
  z.object({
    id: ContributionIdSchema,
    title: TitleSchema,
    panels: z.array(ContributionIdSchema).max(70).optional(),
    commands: z.array(ContributionIdSchema).max(70).optional(),
  }),
]);
export type PluginTab = z.infer<typeof PluginTabSchema>;

export const PluginContributesSchema = z.object({
  commands: z.array(PluginCommandContributionSchema).max(50).optional(),
  sessionActions: z.array(PluginSessionActionContributionSchema).max(20).optional(),
  panels: z.array(PluginPanelContributionSchema).max(20).optional(),
  views: z.array(PluginViewContributionSchema).max(20).optional(),
  composerActions: z.array(PluginComposerActionContributionSchema).max(10).optional(),
  /** v2 */
  agentTools: z.array(PluginAgentToolContributionSchema).max(20).optional(),
  settings: z.array(PluginSettingFieldSchema).max(100).optional(),
  features: z.array(PluginBuiltinFeatureSchema).max(PLUGIN_BUILTIN_FEATURES.length).optional(),
  themes: z.array(PluginThemeContributionSchema).max(10).optional(),
  layouts: z.array(PluginLayoutContributionSchema).max(10).optional(),
  tabs: z.array(PluginTabSchema).max(30).optional(),
});
export type PluginContributes = z.infer<typeof PluginContributesSchema>;

export const PluginEntrySchema = z
  .object({
    daemon: z.string().min(1).max(256).optional(),
    client: z.string().min(1).max(256).optional(),
  })
  .refine((e) => !e.daemon || isSafeRelativePath(e.daemon), {
    message: "entry.daemon must be a relative path inside the plugin",
  })
  .refine((e) => !e.client || isSafeRelativePath(e.client), {
    message: "entry.client must be a relative path inside the plugin",
  });

export const PluginManifestSchema = z
  .object({
    id: PluginIdSchema,
    name: z.string().min(1).max(80),
    version: PluginVersionSchema,
    apiVersion: z.number().int().positive(),
    scope: PluginScopeSchema,
    description: z.string().max(500).optional(),
    author: z.string().max(120).optional(),
    homepage: z.string().url().max(500).optional(),
    license: z.string().max(64).optional(),
    entry: PluginEntrySchema.optional(),
    capabilities: z.array(PluginCapabilitySchema).max(PLUGIN_CAPABILITIES.length),
    contributes: PluginContributesSchema.optional(),
  })
  .superRefine((m, ctx) => {
    for (const issue of manifestIssues(m)) ctx.addIssue({ code: "custom", ...issue });
  });
export type PluginManifest = z.infer<typeof PluginManifestSchema>;

interface ManifestIssue {
  path: (string | number)[];
  message: string;
}

function entryIssues(m: {
  scope: PluginScope;
  entry?: { daemon?: string; client?: string };
}): ManifestIssue[] {
  const issues: ManifestIssue[] = [];
  if ((m.scope === "daemon" || m.scope === "hybrid") && !m.entry?.daemon) {
    issues.push({ path: ["entry", "daemon"], message: `scope "${m.scope}" requires entry.daemon` });
  }
  if ((m.scope === "client" || m.scope === "hybrid") && !m.entry?.client) {
    issues.push({ path: ["entry", "client"], message: `scope "${m.scope}" requires entry.client` });
  }
  return issues;
}

/** Views and composer actions: the contributions added for app-side surfaces. */
function surfaceIssues(
  scope: PluginScope,
  capabilities: readonly string[],
  c: PluginContributes,
): ManifestIssue[] {
  const issues: ManifestIssue[] = [];
  if (c.themes?.length && !capabilities.includes("ui.contribute")) {
    issues.push({
      path: ["capabilities"],
      message: 'themes contributions require the "ui.contribute" capability',
    });
  }
  if (c.layouts?.length && !capabilities.includes("ui.contribute")) {
    issues.push({
      path: ["capabilities"],
      message: 'layouts contributions require the "ui.contribute" capability',
    });
  }
  if (c.views?.length) {
    if (!capabilities.includes("ui.view")) {
      issues.push({
        path: ["capabilities"],
        message: 'views contributions require the "ui.view" capability',
      });
    }
    if (scope !== "client" && scope !== "hybrid") {
      issues.push({
        path: ["contributes", "views"],
        message: "views need a client entry (scope client or hybrid)",
      });
    }
  }
  const panelIds = new Set((c.panels ?? []).map((p) => p.id));
  if ((c.views ?? []).some((v) => panelIds.has(v.id))) {
    issues.push({
      path: ["contributes", "views"],
      message: "a view id must not repeat a panel id; both open as the same tab",
    });
  }
  if (c.composerActions?.length && !capabilities.includes("composer")) {
    issues.push({
      path: ["capabilities"],
      message: 'composerActions contributions require the "composer" capability',
    });
  }
  if (c.agentTools?.length && !capabilities.includes("rpc")) {
    issues.push({
      path: ["capabilities"],
      message: 'agentTools contributions require the "rpc" capability',
    });
  }
  if (c.settings?.length && !capabilities.includes("settings.store")) {
    issues.push({
      path: ["capabilities"],
      message: 'settings contributions require the "settings.store" capability',
    });
  }
  return issues;
}

function tabIssues(c: PluginContributes): ManifestIssue[] {
  const issues: ManifestIssue[] = [];
  const known = new Set<string>([
    ...PLUGIN_BUILTIN_TABS,
    ...(c.views ?? []).map((v) => `view:${v.id}`),
  ]);
  const panels = new Set((c.panels ?? []).map((p) => p.id));
  const commands = new Set([...(c.commands ?? []), ...(c.sessionActions ?? [])].map((x) => x.id));
  const seen = new Set<string>();
  (c.tabs ?? []).forEach((tab, i) => {
    const add = (message: string, ...at: string[]) =>
      issues.push({ path: ["contributes", "tabs", i, ...at], message });
    const id = typeof tab === "string" ? tab : `tab:${tab.id}`;
    if (seen.has(id)) add("this tab is listed twice");
    seen.add(id);
    if (typeof tab === "string") {
      if (!known.has(tab)) add(`there is no tab ${tab}`);
      return;
    }
    if (!tab.panels?.length && !tab.commands?.length) add("needs panels or commands");
    for (const p of tab.panels ?? []) if (!panels.has(p)) add(`"${p}" is not declared`, "panels");
    for (const x of tab.commands ?? [])
      if (!commands.has(x)) add(`"${x}" is not declared`, "commands");
  });
  return issues;
}

function contributionIssues(
  scope: PluginScope,
  capabilities: readonly string[],
  c: PluginContributes | undefined,
): ManifestIssue[] {
  if (!c) return [];
  const issues: ManifestIssue[] = [];
  const invokesRpc =
    (c.commands?.length ?? 0) +
      (c.sessionActions?.length ?? 0) +
      (c.panels?.length ?? 0) +
      (c.composerActions?.length ?? 0) >
    0;
  if (invokesRpc && !capabilities.includes("rpc")) {
    issues.push({
      path: ["capabilities"],
      message: 'commands, sessionActions, panels and composerActions require the "rpc" capability',
    });
  }
  issues.push(...surfaceIssues(scope, capabilities, c), ...tabIssues(c));
  const idLists: Record<string, string[]> = {
    commands: (c.commands ?? []).map((x) => x.id),
    sessionActions: (c.sessionActions ?? []).map((x) => x.id),
    panels: (c.panels ?? []).map((x) => x.id),
    views: (c.views ?? []).map((x) => x.id),
    composerActions: (c.composerActions ?? []).map((x) => x.id),
    agentTools: (c.agentTools ?? []).map((x) => x.id),
    settings: (c.settings ?? []).map((x) => x.key),
    features: [...(c.features ?? [])],
    themes: (c.themes ?? []).map((x) => x.id),
    layouts: (c.layouts ?? []).map((x) => x.id),
  };
  for (const [key, ids] of Object.entries(idLists)) {
    if (new Set(ids).size !== ids.length)
      issues.push({ path: ["contributes", key], message: `duplicate ${key} id` });
  }
  return issues;
}

function manifestIssues(m: {
  apiVersion: number;
  scope: PluginScope;
  entry?: { daemon?: string; client?: string };
  capabilities: readonly string[];
  contributes?: PluginContributes;
}): ManifestIssue[] {
  const issues: ManifestIssue[] = [];
  if (new Set(m.capabilities).size !== m.capabilities.length) {
    issues.push({ path: ["capabilities"], message: "duplicate capability" });
  }
  const v2Only = m.capabilities.filter((c) =>
    (PLUGIN_V2_CAPABILITIES as readonly string[]).includes(c),
  );
  if (m.apiVersion < 2 && v2Only.length) {
    issues.push({
      path: ["apiVersion"],
      message: `capabilities ${v2Only.join(", ")} need apiVersion 2`,
    });
  }
  if (m.apiVersion < 2 && m.contributes?.agentTools?.length) {
    issues.push({ path: ["apiVersion"], message: "agentTools contributions need apiVersion 2" });
  }
  return [
    ...issues,
    ...entryIssues(m),
    ...contributionIssues(m.scope, m.capabilities, m.contributes),
  ];
}

export function isSafeRelativePath(p: string): boolean {
  if (p.startsWith("/") || p.startsWith("\\") || /^[A-Za-z]:/.test(p)) return false;
  return !p.split(/[\\/]/).some((seg) => seg === "..");
}

export function isSupportedPluginApiVersion(v: number): boolean {
  return (SUPPORTED_PLUGIN_API_VERSIONS as readonly number[]).includes(v);
}

/**
 * The manifest's declared `apiVersion` when this host cannot load it, read before full validation:
 * a newer manifest may use capabilities this host has never heard of, and should be reported as
 * incompatible rather than invalid.
 */
export function unsupportedManifestApiVersion(raw: unknown): number | null {
  if (!raw || typeof raw !== "object") return null;
  const v = (raw as { apiVersion?: unknown }).apiVersion;
  if (typeof v !== "number" || !Number.isInteger(v) || v < 1) return null;
  return isSupportedPluginApiVersion(v) ? null : v;
}

/** Capabilities in `next` not present in `prev` — an update that adds any needs re-consent. */
export function addedCapabilities(prev: readonly string[], next: readonly string[]): string[] {
  const before = new Set(prev);
  return next.filter((c) => !before.has(c));
}

// ---------------------------------------------------------------------------
// Panel content returned by `panel.<id>.render`. Pure schemas; the client validates
// the plugins.rpc.call result against this before rendering.

export const PluginPanelActionSchema = z.object({
  /** Plugin RPC method invoked when the item/button is pressed. */
  method: z.string().min(1).max(128),
  params: z.record(z.string(), z.unknown()).optional(),
});

/** A list item's button. */
export const PluginPanelButtonSchema = PluginPanelActionSchema.extend({
  label: z.string().min(1).max(40),
  /** Asks this before running. */
  confirm: z.string().max(300).optional(),
});

/** ctx.ui.setNotice: shown in the app until the plugin clears it. */
export const PluginNoticeSchema = z.object({
  id: z.string(),
  title: z.string(),
  detail: z.string().optional(),
  /** "info" | "success" | "warning" | "error" */
  level: z.string(),
  actions: z.array(PluginPanelActionSchema.extend({ label: z.string() })),
});
export type PluginNoticeEntry = z.infer<typeof PluginNoticeSchema>;

/** A small labelled bar in a list item, or with `values` a line over time. */
export const PluginPanelMeterSchema = z.object({
  label: z.string().min(1).max(40),
  /** How full it is, 0 to 100. Only a line can leave it out. */
  percent: z.number().optional(),
  /** Two or more make a line, oldest first. */
  values: z.array(z.number()).max(200).optional(),
  /** When the first value begins and how long each lasts, in ms. Shown when pointing at the line. */
  start: z.number().optional(),
  step: z.number().positive().optional(),
  /** The value in words, such as "12 GB of 32 GB". The percentage when missing. */
  text: z.string().max(60).optional(),
  /** Shown on hover. */
  detail: z.string().max(200).optional(),
  /** Colour, as for a badge. */
  tone: z.string().optional(),
});

/** Something that took a while, such as a job. */
export const PluginPanelRowSchema = z.object({
  id: z.string(),
  title: z.string(),
  subtitle: z.string().optional(),
  badge: z.string().optional(),
  tone: z.string().optional(),
  /** When it began and ended, in ms. Without an end it still runs. */
  start: z.number().optional(),
  end: z.number().optional(),
  actions: z.array(PluginPanelButtonSchema).max(4).optional(),
});

/** More about a list item, and settings of it. */
export const PluginPanelDialogSchema = z.object({
  markdown: z.string().optional(),
  /** A form. Saving it calls `method` with `params` and the `values`. */
  fields: z.array(PluginSettingFieldSchema).optional(),
  values: z.record(z.string(), PluginSettingValueSchema).optional(),
  submitLabel: z.string().optional(),
  method: z.string().optional(),
  params: z.record(z.string(), z.unknown()).optional(),
  /** Buttons only the dialog has, before those of the item. */
  actions: z.array(PluginPanelButtonSchema).max(4).optional(),
  /** A list of its own, such as jobs. */
  rowsTitle: z.string().optional(),
  rowsEmpty: z.string().optional(),
  rows: z.array(PluginPanelRowSchema).max(200).optional(),
});

export const PluginPanelListItemSchema = z.object({
  id: z.string(),
  title: z.string(),
  subtitle: z.string().optional(),
  badge: z.string().optional(),
  /** Colour of the badge: good, info, warn, bad or neutral. With `detail`, warn also marks the row. Apps ignore ones they don't know. */
  tone: z.string().optional(),
  url: z.string().optional(),
  action: PluginPanelActionSchema.optional(),
  /** Labelled buttons, instead of the single Open of `action`. Older apps ignore them. */
  actions: z.array(PluginPanelButtonSchema).max(4).optional(),
  /** Markdown shown beside the list, with the buttons, when the item is picked. */
  detail: z.string().optional(),
  /** Bars below the item, such as a computer's CPU and memory. Older apps ignore them. */
  meters: z.array(PluginPanelMeterSchema).max(6).optional(),
  /** Opens over the app when the item is clicked, with its bars and buttons. Older apps ignore it. */
  dialog: PluginPanelDialogSchema.optional(),
});

export const PluginPanelContentSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("list"),
    items: z.array(PluginPanelListItemSchema),
    emptyText: z.string().optional(),
  }),
  z.object({ kind: z.literal("markdown"), markdown: z.string() }),
  z.object({
    kind: z.literal("form"),
    fields: z.array(PluginSettingFieldSchema),
    values: z.record(z.string(), PluginSettingValueSchema).optional(),
    submitLabel: z.string().optional(),
  }),
]);
export type PluginPanelContent = z.infer<typeof PluginPanelContentSchema>;

/** RPC method names the host invokes for declarative contributions. */
export const pluginContributionMethods = {
  command: (id: string) => id,
  sessionAction: (id: string) => id,
  composerAction: (id: string) => id,
  panelRender: (id: string) => `panel.${id}.render`,
  agentTool: (id: string) => `tool.${id}`,
  panelSubmit: (id: string) => `panel.${id}.submit`,
} as const;
