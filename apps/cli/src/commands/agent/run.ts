import { brandEnv } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import { Command, Option } from "commander";
import { getStructuredAgentResponse, StructuredAgentResponseError } from "@frogg/server";
import type { AgentSnapshotPayload, WorkspaceDescriptorPayload } from "@frogg/protocol/messages";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import type {
  CommandOptions,
  SingleResult,
  OutputSchema,
  CommandError,
} from "../../output/index.js";
import { readFileSync, realpathSync } from "node:fs";
import { resolve, sep } from "node:path";
import { lookup } from "mime-types";
import { parseDuration } from "../../utils/duration.js";
import { collectMultiple } from "../../utils/command-options.js";
import { resolveProviderAndModel, type ResolvedProviderModel } from "../../utils/provider-model.js";
import { buildWorkspaceSource } from "../workspace/create.js";
import { fetchAllWorkspaces } from "../workspace/shared.js";
import { toSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import {
  buildForkParentageLabels,
  requireRunParentageSupport,
  resolveRunCallerAgentId,
  resolveRunParentage,
  type RunParentage,
} from "./run-parentage.js";

export { resolveProviderAndModel } from "../../utils/provider-model.js";

export function addRunOptions(cmd: Command): Command {
  return (
    cmd
      .description("Create and start an agent with a task")
      .argument("<prompt>", "The task/prompt for the agent")
      .option("-d, --background", "Run in background")
      // COMPAT(detachRunFlag): --detach used to mean background execution, not
      // ownership transfer. Added in v0.2.0; remove after 2027-01-17.
      .addOption(new Option("--detach", "Legacy alias for --background").hideHelp())
      .option(
        "--fork-from <id>",
        "Start as a fork of an idle agent's conversation (inherits its provider, model, cwd and workspace)",
      )
      .option("--title <title>", "Assign a title to the agent")
      .addOption(new Option("--name <name>", "Hidden alias for --title").hideHelp())
      .option(
        "--provider <provider>",
        "Agent provider, or provider/model (e.g. codex or codex/gpt-5.4)",
      )
      .option(
        "--model <model>",
        "Model to use (e.g., claude-sonnet-4-20250514, claude-3-5-haiku-20241022)",
      )
      .option("--thinking <id>", "Thinking option ID to use for this run")
      .option("--mode <mode>", "Provider-specific mode (e.g., plan, default, bypass)")
      .option("--new-workspace <local|worktree>", "Create a separate local or worktree workspace")
      .addOption(new Option("--worktree <name>", "Legacy workspace isolation alias").hideHelp())
      .option(
        "--worktree-mode <mode>",
        "Worktree mode: branch-off, checkout-branch, or checkout-pr",
      )
      .option("--worktree-slug <slug>", "Managed worktree path slug")
      .option("--new-branch <name>", "New branch name for branch-off mode")
      .option("--base <ref>", "Base ref for branch-off mode")
      .option("--branch <name>", "Existing branch for checkout-branch mode")
      .option("--pr-number <n>", "Pull request or change request number for checkout-pr mode")
      .option("--forge <forge>", "Forge for checkout-pr mode")
      .option(
        "--workspace <id>",
        "Run in an existing workspace (defaults to the caller workspace when agent-scoped)",
      )
      .option(
        "--image <path>",
        "Attach image(s) to the initial prompt (can be used multiple times)",
        collectMultiple,
        [],
      )
      .option("--cwd <path>", "Working directory (default: current)")
      .option(
        "--parent <id>",
        "Record this agent as the parent (default: the calling agent when agent-scoped)",
      )
      .option(
        "--detached",
        "Do not record the calling agent as parent; the run is a root agent with its own tab",
      )
      .option(
        "--group <name>",
        "Group name; sibling agents sharing it collapse into one sidebar row",
      )
      .option(
        "--env <key=value>",
        "Set environment variable(s) for the agent process (can be used multiple times)",
        collectMultiple,
        [],
      )
      .option(
        "--label <key=value>",
        "Add label(s) to the agent (can be used multiple times)",
        collectMultiple,
        [],
      )
      .option(
        "--wait-timeout <duration>",
        "Maximum time to wait for agent to finish (e.g., 30s, 5m, 1h). Default: no limit",
      )
      .option(
        "--output-schema <schema>",
        "Output JSON matching the provided schema file path or inline JSON schema",
      )
  );
}

/** Result type for agent run command */
export interface AgentRunResult {
  agentId: string;
  status: "created" | "running" | "completed" | "timeout" | "permission" | "error";
  provider: string;
  cwd: string;
  title: string | null;
  /** Set for `--fork-from` runs. */
  forkedFrom?: string;
  sessionId?: string;
}

/** Schema for agent run output */
export const agentRunSchema: OutputSchema<AgentRunResult> = {
  idField: "agentId",
  columns: [
    { header: "AGENT ID", field: "agentId", width: 12 },
    { header: "STATUS", field: "status", width: 10 },
    { header: "PROVIDER", field: "provider", width: 10 },
    { header: "CWD", field: "cwd", width: 30 },
    { header: "TITLE", field: "title", width: 20 },
  ],
};

export interface AgentRunOptions extends CommandOptions {
  forkFrom?: string;
  background?: boolean;
  detach?: boolean;
  title?: string;
  name?: string;
  provider?: string;
  model?: string;
  thinking?: string;
  mode?: string;
  newWorkspace?: string;
  worktree?: string;
  worktreeMode?: string;
  worktreeSlug?: string;
  newBranch?: string;
  base?: string;
  branch?: string;
  prNumber?: string;
  forge?: string;
  workspace?: string;
  image?: string[];
  cwd?: string;
  parent?: string;
  detached?: boolean;
  group?: string;
  env?: string[];
  label?: string[];
  waitTimeout?: string;
  outputSchema?: string;
}

function resolveNewWorkspaceKind(options: AgentRunOptions): string | undefined {
  return options.newWorkspace ?? (options.worktree ? "worktree" : undefined);
}

function buildRunWorkspaceSource(options: AgentRunOptions, cwd: string) {
  const newWorkspace = resolveNewWorkspaceKind(options) ?? "local";
  return buildWorkspaceSource({
    isolation: newWorkspace,
    path: cwd,
    mode: options.worktreeMode,
    worktreeSlug: options.worktreeSlug ?? options.worktree,
    newBranch: options.newBranch,
    base: options.base,
    branch: options.branch,
    prNumber: options.prNumber,
    forge: options.forge,
  });
}

function toRunResult(
  agent: AgentSnapshotPayload,
  statusOverride?: AgentRunResult["status"],
): AgentRunResult {
  return {
    agentId: agent.id,
    status: statusOverride ?? (agent.status === "running" ? "running" : "created"),
    provider: agent.provider,
    cwd: agent.cwd,
    title: agent.title,
  };
}

function loadOutputSchema(value: string): Record<string, unknown> {
  const trimmed = value.trim();
  if (!trimmed) {
    const error: CommandError = {
      code: "INVALID_OUTPUT_SCHEMA",
      message: "--output-schema cannot be empty",
      details: "Provide a JSON schema file path or inline JSON object",
    };
    throw error;
  }

  let source = trimmed;
  if (!trimmed.startsWith("{")) {
    try {
      source = readFileSync(resolve(trimmed), "utf8");
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      const error: CommandError = {
        code: "INVALID_OUTPUT_SCHEMA",
        message: `Failed to read output schema file: ${trimmed}`,
        details: message,
      };
      throw error;
    }
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(source);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "INVALID_OUTPUT_SCHEMA",
      message: "Failed to parse output schema JSON",
      details: message,
    };
    throw error;
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    const error: CommandError = {
      code: "INVALID_OUTPUT_SCHEMA",
      message: "Output schema must be a JSON object",
    };
    throw error;
  }

  return parsed as Record<string, unknown>;
}

class StructuredRunStatusError extends Error {
  readonly kind: "timeout" | "permission" | "error" | "empty";

  constructor(kind: "timeout" | "permission" | "error" | "empty", message: string) {
    super(message);
    this.name = "StructuredRunStatusError";
    this.kind = kind;
  }
}

async function fetchStructuredOutput(
  caller: (structuredPrompt: string) => Promise<string>,
  prompt: string,
  outputSchema: ReturnType<typeof loadOutputSchema>,
): Promise<Record<string, unknown>> {
  try {
    return await getStructuredAgentResponse<Record<string, unknown>>({
      caller,
      prompt,
      schema: outputSchema,
      schemaName: "RunOutput",
      maxRetries: 2,
    });
  } catch (err) {
    if (err instanceof StructuredRunStatusError) {
      throw {
        code: "OUTPUT_SCHEMA_FAILED",
        message: err.message,
      } satisfies CommandError;
    }
    if (err instanceof StructuredAgentResponseError) {
      throw {
        code: "OUTPUT_SCHEMA_FAILED",
        message: "Agent response did not match the required output schema",
        details:
          err.validationErrors.length > 0
            ? err.validationErrors.join("\n")
            : err.lastResponse || "No response",
      } satisfies CommandError;
    }
    throw err;
  }
}

type ConnectedDaemonClient = Awaited<ReturnType<typeof connectToDaemon>>;

export interface StructuredResponseTimelineClient {
  fetchAgentTimeline: ConnectedDaemonClient["fetchAgentTimeline"];
}

export async function resolveStructuredResponseMessage(options: {
  client: StructuredResponseTimelineClient;
  agentId: string;
  lastMessage: string | null;
}): Promise<string | null> {
  const direct = options.lastMessage?.trim();
  if (direct) {
    return direct;
  }

  try {
    const timeline = await options.client.fetchAgentTimeline(options.agentId, {
      direction: "tail",
      limit: 200,
    });
    for (let index = timeline.entries.length - 1; index >= 0; index -= 1) {
      const entry = timeline.entries[index];
      if (!entry || entry.item.type !== "assistant_message") {
        continue;
      }
      const text = entry.item.text.trim();
      if (text.length > 0) {
        return text;
      }
    }
  } catch {
    // Leave empty; caller will surface a consistent structured-output failure message.
  }

  return null;
}

function structuredRunSchema(output: Record<string, unknown>): OutputSchema<AgentRunResult> {
  return {
    ...agentRunSchema,
    serialize: () => output,
  };
}

function validateRunWorkspaceOptions(options: AgentRunOptions): void {
  const newWorkspace = resolveNewWorkspaceKind(options);
  if (
    options.newWorkspace &&
    options.newWorkspace !== "local" &&
    options.newWorkspace !== "worktree"
  ) {
    throw {
      code: "INVALID_OPTIONS",
      message: `Unsupported new workspace kind: ${options.newWorkspace}`,
      details: "Use --new-workspace local or --new-workspace worktree",
    } satisfies CommandError;
  }

  if (options.newWorkspace && options.worktree) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--new-workspace and --worktree cannot be combined",
      details: "Use --new-workspace worktree and the supported worktree options",
    } satisfies CommandError;
  }

  const hasWorktreeCreationOptions = [
    options.worktreeMode,
    options.worktreeSlug,
    options.newBranch,
    options.base,
    options.branch,
    options.prNumber,
    options.forge,
  ].some((value) => value !== undefined);
  if (hasWorktreeCreationOptions && newWorkspace !== "worktree") {
    throw {
      code: "INVALID_OPTIONS",
      message: "Worktree options require --new-workspace worktree",
      details: `Usage: ${brand.cliName} run --new-workspace worktree [worktree options] <prompt>`,
    } satisfies CommandError;
  }

  if (newWorkspace === "worktree") {
    try {
      buildRunWorkspaceSource(options, options.cwd ?? process.cwd());
    } catch (error) {
      throw {
        code: "INVALID_OPTIONS",
        message: error instanceof Error ? error.message : String(error),
      } satisfies CommandError;
    }
  }

  if (options.newWorkspace && options.workspace) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--new-workspace and --workspace cannot be combined",
      details: "Select an existing workspace or explicitly create a new one",
    } satisfies CommandError;
  }

  // COMPAT(worktreeRunFlag): --worktree implies a new worktree-isolated workspace.
  // Added in v0.2.0; remove after 2027-01-17.
  if (options.worktree && options.workspace) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--worktree and --workspace cannot be combined",
      details: "Use --new-workspace worktree instead of the legacy --worktree flag",
    } satisfies CommandError;
  }
}

function validateRunOptions(prompt: string, options: AgentRunOptions, outputSchema: unknown): void {
  if (!prompt || prompt.trim().length === 0) {
    throw {
      code: "MISSING_PROMPT",
      message: "A prompt is required",
      details: `Usage: ${brand.cliName} agent run [options] <prompt>`,
    } satisfies CommandError;
  }

  validateRunWorkspaceOptions(options);

  if (outputSchema && runsInBackground(options)) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--output-schema cannot be used with --background",
      details: "Structured output requires waiting for the agent to finish",
    } satisfies CommandError;
  }
}

function runsInBackground(options: Pick<AgentRunOptions, "background" | "detach">): boolean {
  return Boolean(options.background || options.detach);
}

function parseWaitTimeoutOption(waitTimeout: string | undefined): number {
  if (!waitTimeout) return 0;
  try {
    const ms = parseDuration(waitTimeout);
    if (ms <= 0) {
      throw new Error("Timeout must be positive");
    }
    return ms;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw {
      code: "INVALID_TIMEOUT",
      message: "Invalid wait timeout value",
      details: message,
    } satisfies CommandError;
  }
}

function loadRunImages(
  imagePaths: string[] | undefined,
): Array<{ data: string; mimeType: string }> | undefined {
  if (!imagePaths || imagePaths.length === 0) return undefined;
  return imagePaths.map((imagePath) => {
    const resolvedPath = resolve(imagePath);
    try {
      const imageData = readFileSync(resolvedPath);
      const mimeType = lookup(resolvedPath) || "application/octet-stream";
      if (!mimeType.startsWith("image/")) {
        throw new Error(`File is not an image: ${imagePath} (detected type: ${mimeType})`);
      }
      return {
        data: imageData.toString("base64"),
        mimeType,
      };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      throw new Error(`Failed to read image ${imagePath}: ${message}`, { cause: err });
    }
  });
}

function parseRunLabels(labelFlags: string[] | undefined): Record<string, string> {
  return parseKeyValueFlags(labelFlags, {
    flagName: "--label",
    code: "INVALID_LABEL",
    noun: "label",
    pluralNoun: "Labels",
  });
}

function parseRunEnv(envFlags: string[] | undefined): Record<string, string> {
  return parseKeyValueFlags(envFlags, {
    flagName: "--env",
    code: "INVALID_ENV",
    noun: "environment variable",
    pluralNoun: "Environment variables",
  });
}

function parseKeyValueFlags(
  flags: string[] | undefined,
  options: {
    flagName: string;
    code: CommandError["code"];
    noun: string;
    pluralNoun: string;
  },
): Record<string, string> {
  const labels: Record<string, string> = {};
  if (!flags) return labels;
  for (const labelStr of flags) {
    const eqIndex = labelStr.indexOf("=");
    if (eqIndex === -1) {
      throw {
        code: options.code,
        message: `Invalid ${options.noun} format: ${labelStr}`,
        details: `${options.pluralNoun} must be in key=value format`,
      } satisfies CommandError;
    }
    const key = labelStr.slice(0, eqIndex);
    labels[key] = labelStr.slice(eqIndex + 1);
  }
  return labels;
}

async function connectToDaemonOrThrow(
  hostOption: string | undefined,
  host: string,
): Promise<ConnectedDaemonClient> {
  try {
    return await connectToDaemon({ host: hostOption });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw {
      code: "DAEMON_NOT_RUNNING",
      message: `Cannot connect to daemon at ${host}: ${message}`,
      details: `Start the daemon with: ${brand.cliName} daemon start`,
    } satisfies CommandError;
  }
}

// A workspace is the explicit home of a run: it owns the directory the agent
// runs in. The CLI resolves one before creating any agent, so no run leans on
// createAgent's legacy cwd->workspace fallback.
interface RunWorkspace {
  id?: string;
  cwd: string;
}

export interface RunWorkspaceLookupClient {
  fetchWorkspaces(options: { filter: { query: string }; page: { limit: number } }): Promise<{
    entries: Array<{ id: string; workspaceDirectory: string }>;
    pageInfo: { nextCursor: string | null };
  }>;
}

export async function resolveExistingRunWorkspace(
  client: RunWorkspaceLookupClient,
  workspaceId: string,
): Promise<RunWorkspace> {
  const result = await client.fetchWorkspaces({
    filter: { query: workspaceId },
    page: { limit: 200 },
  });
  const workspace = result.entries.find((entry) => entry.id === workspaceId);
  if (workspace) {
    return { id: workspace.id, cwd: workspace.workspaceDirectory };
  }

  throw {
    code: "WORKSPACE_NOT_FOUND",
    message: `Workspace not found: ${workspaceId}`,
  } satisfies CommandError;
}

/**
 * The workspace an explicit --cwd names: the one whose directory holds the path. The deepest
 * wins, so a worktree inside its project's checkout is chosen over the checkout.
 */
export function findWorkspaceForPath(
  workspaces: Array<
    Pick<WorkspaceDescriptorPayload, "id" | "workspaceDirectory" | "chat" | "archivingAt">
  >,
  path: string,
): { id: string; cwd: string } | null {
  const target = canonicalPath(path);
  let best: { id: string; cwd: string; depth: number } | null = null;
  for (const workspace of workspaces) {
    if (!workspace.workspaceDirectory || workspace.chat || workspace.archivingAt) {
      continue;
    }
    const root = canonicalPath(workspace.workspaceDirectory);
    const holdsPath = target === root || target.startsWith(root.endsWith(sep) ? root : root + sep);
    if (holdsPath && (!best || root.length > best.depth)) {
      best = { id: workspace.id, cwd: workspace.workspaceDirectory, depth: root.length };
    }
  }
  return best ? { id: best.id, cwd: best.cwd } : null;
}

function canonicalPath(path: string): string {
  const absolute = resolve(path);
  try {
    return realpathSync(absolute);
  } catch {
    return absolute;
  }
}

/** The registered project whose root holds the path, deepest first; null when none does. */
export function findProjectForPath(
  projects: Array<{ projectRootPath: string }>,
  path: string,
): { projectRootPath: string } | null {
  const target = canonicalPath(path);
  let best: { projectRootPath: string; depth: number } | null = null;
  for (const project of projects) {
    if (!project.projectRootPath) {
      continue;
    }
    const root = canonicalPath(project.projectRootPath);
    const holdsPath = target === root || target.startsWith(root.endsWith(sep) ? root : root + sep);
    if (holdsPath && (!best || root.length > best.depth)) {
      best = { projectRootPath: project.projectRootPath, depth: root.length };
    }
  }
  return best ? { projectRootPath: best.projectRootPath } : null;
}

async function resolveCwdRunWorkspace(
  client: ConnectedDaemonClient,
  cwd: string,
): Promise<RunWorkspace> {
  let workspace = findWorkspaceForPath(await fetchAllWorkspaces(client), cwd);
  if (!workspace) {
    // A registered project with no open workspace yet: start its local workspace there.
    const project = findProjectForPath((await client.listProjects()).projects, cwd);
    if (!project) {
      throw {
        code: "WORKSPACE_NOT_FOUND",
        message: `--cwd ${resolve(cwd)} is not in a known project`,
        details:
          "Pass --new-workspace local (or worktree) to start a workspace there, " +
          "--workspace <id> to pick one, or leave out --cwd to run in the calling agent's workspace.",
      } satisfies CommandError;
    }
    const result = await client.createWorkspace({
      source: buildWorkspaceSource({ isolation: "local", path: project.projectRootPath }),
    });
    if (!result.workspace) {
      throw {
        code: "WORKSPACE_CREATE_FAILED",
        message: result.error ?? `Failed to create a workspace for ${project.projectRootPath}`,
      } satisfies CommandError;
    }
    workspace = {
      id: result.workspace.id,
      cwd: result.workspace.workspaceDirectory ?? project.projectRootPath,
    };
  }
  const where =
    canonicalPath(workspace.cwd) === canonicalPath(cwd) ? "" : ` (runs at ${workspace.cwd})`;
  console.error(
    `Using workspace ${toWorkspaceShortId(workspace.id)} for --cwd ${resolve(cwd)}${where}`,
  );
  return workspace;
}

// Workspace policy for `frogg run`. Precedence:
//   1. --workspace <id>            -> run in that existing workspace
//   2. --parent / $<PREFIX>_AGENT_ID -> with --cwd, the workspace holding that path;
//                                     otherwise the daemon resolves the caller's workspace
//   3. $<PREFIX>_WORKSPACE_ID        -> exported by workspace terminals
//   4. --new-workspace <kind>      -> mint a new workspace explicitly
//   5. bare run                    -> mint a new local-backed workspace for cwd
export async function resolveRunWorkspace(
  client: ConnectedDaemonClient,
  options: AgentRunOptions,
  cwd: string,
  callerAgentId: string | undefined,
): Promise<RunWorkspace> {
  const newWorkspace = resolveNewWorkspaceKind(options);
  const explicit = newWorkspace ? undefined : options.workspace?.trim();
  if (explicit) {
    console.error(`Using workspace ${explicit}`);
    return resolveExistingRunWorkspace(client, explicit);
  }

  if (!newWorkspace && callerAgentId) {
    // An explicit --cwd wins over the caller's workspace; it never falls back to it.
    return options.cwd === undefined ? { cwd } : resolveCwdRunWorkspace(client, cwd);
  }

  const ambientWorkspaceId = newWorkspace
    ? undefined
    : brandEnv(brand, process.env, "WORKSPACE_ID");
  if (ambientWorkspaceId) {
    console.error(`Using workspace ${ambientWorkspaceId}`);
    return resolveExistingRunWorkspace(client, ambientWorkspaceId);
  }

  // TODO: thread the run `prompt` as firstAgentContext so workspace-level
  // title/branch generation picks up the task description (U8/U6 deferred).
  const source = buildRunWorkspaceSource(options, cwd);
  const result = await client.createWorkspace({ source });

  if (!result.workspace) {
    throw {
      code: "WORKSPACE_CREATE_FAILED",
      message: result.error ?? "Failed to create workspace for this run",
    } satisfies CommandError;
  }

  const branch = result.workspace.gitRuntime?.currentBranch;
  const label = branch ? `${result.workspace.name} (${branch})` : result.workspace.name;
  console.error(`Created workspace ${result.workspace.id} - ${label}`);
  console.error(
    `Tip: pass --workspace <id> (or set ${brand.envPrefix}_WORKSPACE_ID) to run in an existing workspace.`,
  );
  return { id: result.workspace.id, cwd: result.workspace.workspaceDirectory ?? cwd };
}

export async function runRunCommand(
  prompt: string,
  options: AgentRunOptions,
  _command: Command,
): Promise<SingleResult<AgentRunResult>> {
  const host = getDaemonHost({ host: options.host });
  if (options.forkFrom !== undefined) {
    return runForkCommand(prompt, options, host);
  }
  const outputSchema = options.outputSchema ? loadOutputSchema(options.outputSchema) : undefined;

  validateRunOptions(prompt, options, outputSchema);
  const parentage = resolveRunParentage(options);
  const waitTimeoutMs = parseWaitTimeoutOption(options.waitTimeout);

  // Inside an agent, a run without --provider takes the caller's, read once connected.
  const explicitProviderModel =
    options.provider?.trim() || !parentage.callerAgentId ? resolveProviderAndModel(options) : null;
  const resolvedTitle = options.title ?? options.name;

  const client = await connectToDaemonOrThrow(options.host, host);

  try {
    const resolvedProviderModel =
      explicitProviderModel ??
      (await resolveCallerProviderModel(client, options, parentage.callerAgentId));
    // Resolve working directory
    const cwd = options.cwd ?? process.cwd();
    const thinkingOptionId = options.thinking?.trim();
    if (options.thinking !== undefined && !thinkingOptionId) {
      const error: CommandError = {
        code: "INVALID_THINKING_OPTION",
        message: "--thinking cannot be empty",
        details: `Provide a thinking option ID. Use "${brand.cliName} provider models <provider> --thinking" to list valid IDs.`,
      };
      throw error;
    }

    const images = loadRunImages(options.image);

    const labels = parseRunLabels(options.label);
    const env = parseRunEnv(options.env);
    const requestEnv = Object.keys(env).length > 0 ? env : undefined;

    requireRunParentageSupport(parentage, client.getLastServerInfoMessage()?.features);
    const workspace = await resolveRunWorkspace(client, options, cwd, parentage.callerAgentId);
    const workspaceId = workspace.id;
    const parentageRequest = buildCreateParentageRequest(parentage);
    const runCwd = workspace.cwd;

    if (outputSchema) {
      let structuredAgent: AgentSnapshotPayload | null = null;

      const callStructuredTurn = async (structuredPrompt: string): Promise<string> => {
        if (!structuredAgent) {
          structuredAgent = await client.createAgent({
            provider: resolvedProviderModel.provider,
            cwd: runCwd,
            workspaceId,
            ...parentageRequest,
            title: resolvedTitle,
            modeId: options.mode,
            model: resolvedProviderModel.model,
            thinkingOptionId,
            initialPrompt: structuredPrompt,
            outputSchema,
            images,
            env: requestEnv,
            labels: Object.keys(labels).length > 0 ? labels : undefined,
          });
        } else {
          await client.sendMessage(structuredAgent.id, structuredPrompt);
        }

        const state = await client.waitForFinish(structuredAgent.id, waitTimeoutMs);
        if (state.status === "timeout") {
          throw new StructuredRunStatusError("timeout", "Timed out waiting for structured output");
        }
        if (state.status === "permission") {
          throw new StructuredRunStatusError(
            "permission",
            "Agent is waiting for permission before producing structured output",
          );
        }
        if (state.status === "error") {
          throw new StructuredRunStatusError(
            "error",
            state.error ?? "Agent failed before producing structured output",
          );
        }

        const lastMessage = await resolveStructuredResponseMessage({
          client,
          agentId: structuredAgent.id,
          lastMessage: state.lastMessage,
        });
        if (!lastMessage) {
          throw new StructuredRunStatusError(
            "empty",
            "Agent finished without a structured output message",
          );
        }

        return lastMessage;
      };

      const output = await fetchStructuredOutput(callStructuredTurn, prompt, outputSchema);

      if (!structuredAgent) {
        const error: CommandError = {
          code: "OUTPUT_SCHEMA_FAILED",
          message: "Agent finished without a structured output message",
        };
        throw error;
      }

      await client.close();

      return {
        type: "single",
        data: toRunResult(structuredAgent, "completed"),
        schema: structuredRunSchema(output),
      };
    }

    // Create the agent
    const agent = await client.createAgent({
      provider: resolvedProviderModel.provider,
      cwd: runCwd,
      workspaceId,
      ...parentageRequest,
      title: resolvedTitle,
      modeId: options.mode,
      model: resolvedProviderModel.model,
      thinkingOptionId,
      initialPrompt: prompt,
      images,
      env: requestEnv,
      labels: Object.keys(labels).length > 0 ? labels : undefined,
    });

    // Default run behavior is foreground: wait for completion unless background execution is set.
    if (!runsInBackground(options)) {
      const state = await client.waitForFinish(agent.id, waitTimeoutMs);
      await client.close();

      const finalAgent = state.final ?? agent;
      const status: AgentRunResult["status"] = state.status === "idle" ? "completed" : state.status;

      return {
        type: "single",
        data: toRunResult(finalAgent, status),
        schema: agentRunSchema,
      };
    }

    await client.close();

    return {
      type: "single",
      data: toRunResult(agent),
      schema: agentRunSchema,
    };
  } catch (err) {
    await client.close().catch(() => {});

    if (err && typeof err === "object" && "code" in err) {
      throw err;
    }

    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "AGENT_CREATE_FAILED",
      message: `Failed to create agent: ${message}`,
    };
    throw error;
  }
}

export { resolveRunCallerAgentId };

/**
 * The provider for a run started inside an agent without --provider: the caller's. The daemon
 * then fills the model, thinking option and mode the run leaves unset from the same caller.
 */
export async function resolveCallerProviderModel(
  client: Pick<ConnectedDaemonClient, "fetchAgent">,
  options: Pick<AgentRunOptions, "provider" | "model">,
  callerAgentId: string | undefined,
): Promise<ResolvedProviderModel> {
  if (!callerAgentId) {
    return resolveProviderAndModel(options);
  }
  const caller = await client.fetchAgent(callerAgentId);
  if (!caller) {
    throw {
      code: "AGENT_NOT_FOUND",
      message: `Calling agent not found: ${callerAgentId}`,
      details: "Pass --provider <provider> to run without it.",
    } satisfies CommandError;
  }
  return resolveProviderAndModel({ ...options, defaultProvider: caller.agent.provider });
}

function buildCreateParentageRequest(parentage: RunParentage) {
  return {
    ...(parentage.callerAgentId ? { callerAgentId: parentage.callerAgentId } : {}),
    ...(parentage.detached ? { detached: true } : {}),
    ...(parentage.group ? { group: parentage.group } : {}),
  };
}

// Options a fork cannot take: a different provider or model can't reuse the source's
// prompt cache or resume its session, and Claude stores sessions per project folder,
// so the fork must stay in the source's cwd and workspace.
const FORK_REFUSED_OPTIONS: Array<[keyof AgentRunOptions, string]> = [
  ["provider", "--provider"],
  ["model", "--model"],
  ["thinking", "--thinking"],
  ["newWorkspace", "--new-workspace"],
  ["worktree", "--worktree"],
  ["worktreeMode", "--worktree-mode"],
  ["worktreeSlug", "--worktree-slug"],
  ["newBranch", "--new-branch"],
  ["base", "--base"],
  ["branch", "--branch"],
  ["prNumber", "--pr-number"],
  ["forge", "--forge"],
  ["workspace", "--workspace"],
  ["outputSchema", "--output-schema"],
];

export function validateForkOptions(prompt: string, options: AgentRunOptions): void {
  if (!options.forkFrom?.trim()) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--fork-from needs a source agent ID",
    } satisfies CommandError;
  }
  if (!prompt || prompt.trim().length === 0) {
    throw {
      code: "MISSING_PROMPT",
      message: "A prompt is required",
      details: `Usage: ${brand.cliName} agent run --fork-from <id> [options] <prompt>`,
    } satisfies CommandError;
  }
  const refused = FORK_REFUSED_OPTIONS.filter(([key]) => options[key] !== undefined).map(
    ([, flag]) => flag,
  );
  if (refused.length > 0) {
    throw {
      code: "INVALID_OPTIONS",
      message: `--fork-from cannot be combined with ${refused.join(", ")}`,
      details:
        "A fork inherits the source agent's provider, model, thinking, cwd and workspace so it can reuse its prompt cache",
    } satisfies CommandError;
  }
}

async function runForkCommand(
  prompt: string,
  options: AgentRunOptions,
  host: string,
): Promise<SingleResult<AgentRunResult>> {
  validateForkOptions(prompt, options);
  const waitTimeoutMs = parseWaitTimeoutOption(options.waitTimeout);
  const images = loadRunImages(options.image);
  const parentage = resolveRunParentage(options);
  const labels = { ...parseRunLabels(options.label), ...buildForkParentageLabels(parentage) };
  const env = parseRunEnv(options.env);
  const client = await connectToDaemonOrThrow(options.host, host);

  try {
    requireForkSupport(client, parentage);
    const source = await fetchIdleForkSource(client, options);

    const forkId = await client.branchAgent(
      source.id,
      buildForkBranchOptions(options, labels, env),
    );
    if (!forkId) {
      throw {
        code: "UNSUPPORTED",
        message: `fork is not supported for provider ${source.provider}`,
      } satisfies CommandError;
    }

    await client.sendAgentMessage(forkId, prompt, images ? { images } : undefined);

    const { status, fork } = await settleFork(client, forkId, options, waitTimeoutMs);
    await client.close();

    return {
      type: "single",
      data: {
        agentId: forkId,
        status,
        provider: fork?.provider ?? source.provider,
        cwd: fork?.cwd ?? source.cwd,
        title: fork?.title ?? null,
        forkedFrom: source.id,
        sessionId: toSessionId(forkId),
      },
      schema: agentRunSchema,
    };
  } catch (err) {
    await client.close().catch(() => {});
    throw toForkFailure(err);
  }
}

function requireForkSupport(client: ConnectedDaemonClient, parentage: RunParentage): void {
  const features = client.getLastServerInfoMessage()?.features;
  if (!features?.agentBranchLaunch) {
    throw {
      code: "UNSUPPORTED",
      message: "The daemon does not support --fork-from; update it first",
    } satisfies CommandError;
  }
  // Fork labels are stored as given, so --detached needs no daemon support here.
  requireRunParentageSupport({ ...parentage, detached: false }, features);
}

/** The agent named by --fork-from, refused unless it can be forked as it stands. */
async function fetchIdleForkSource(
  client: ConnectedDaemonClient,
  options: AgentRunOptions,
): Promise<AgentSnapshotPayload> {
  const fetched = await client.fetchAgent(options.forkFrom!.trim());
  if (!fetched) {
    throw {
      code: "AGENT_NOT_FOUND",
      message: `Agent not found: ${options.forkFrom}`,
    } satisfies CommandError;
  }
  const source = fetched.agent;
  if (options.cwd !== undefined && resolve(options.cwd) !== resolve(source.cwd)) {
    throw {
      code: "INVALID_OPTIONS",
      message: `--cwd must match the source agent's cwd (${source.cwd})`,
    } satisfies CommandError;
  }
  const waitingOnPermission = source.pendingPermissions.length > 0;
  if (waitingOnPermission || source.status === "running") {
    throw {
      code: "AGENT_BUSY",
      message: `Agent ${source.id} is ${
        waitingOnPermission ? "waiting on a permission prompt" : "running"
      }; fork it once it is idle`,
    } satisfies CommandError;
  }
  return source;
}

function buildForkBranchOptions(
  options: AgentRunOptions,
  labels: Record<string, string>,
  env: Record<string, string>,
): Parameters<ConnectedDaemonClient["branchAgent"]>[1] {
  const title = options.title ?? options.name;
  return {
    requireIdle: true,
    ...(title ? { title } : {}),
    ...(options.mode ? { modeId: options.mode } : {}),
    ...(Object.keys(labels).length > 0 ? { labels } : {}),
    ...(Object.keys(env).length > 0 ? { env } : {}),
  };
}

/** Waits for the fork unless it runs in the background, then reads its latest snapshot. */
async function settleFork(
  client: ConnectedDaemonClient,
  forkId: string,
  options: AgentRunOptions,
  waitTimeoutMs: number | undefined,
): Promise<{ status: AgentRunResult["status"]; fork: AgentSnapshotPayload | null }> {
  let status: AgentRunResult["status"] = "running";
  let fork: AgentSnapshotPayload | null = null;
  if (!runsInBackground(options)) {
    const state = await client.waitForFinish(forkId, waitTimeoutMs);
    fork = state.final;
    status = state.status === "idle" ? "completed" : state.status;
  }
  fork ??= (await client.fetchAgent(forkId))?.agent ?? null;
  return { status, fork };
}

/** CommandErrors pass through; anything else becomes AGENT_CREATE_FAILED. */
function toForkFailure(err: unknown): unknown {
  if (err && typeof err === "object" && "code" in err) {
    return err;
  }
  const message = err instanceof Error ? err.message : String(err);
  return {
    code: "AGENT_CREATE_FAILED",
    message: `Failed to fork agent: ${message}`,
  } satisfies CommandError;
}
