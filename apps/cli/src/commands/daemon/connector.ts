import { brand } from "@frogg/branding";
import type { Command } from "commander";
import type { ConnectorStatus, DaemonConnectorUpdateRequest } from "@frogg/protocol/messages";
import type { CommandError, CommandOptions, ListResult, OutputSchema } from "../../output/index.js";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";

/**
 * `frogg auth connector [status|on|off|approve <code>|deny <code>|revoke <id>]`: manage the
 * Claude connector (remote MCP). Approving a connection here, or from a paired app, is the
 * consent step of the OAuth flow, so only an owner credential can do it.
 */
export interface ConnectorRow {
  kind: "connector" | "client" | "pending";
  id: string;
  name: string;
  scopes: string;
  detail: string;
}

export const connectorSchema: OutputSchema<ConnectorRow> = {
  idField: "id",
  columns: [
    { header: "KIND", field: "kind", width: 10 },
    { header: "ID", field: "id", width: 14 },
    { header: "NAME", field: "name", width: 24 },
    { header: "SCOPES", field: "scopes", width: 14 },
    { header: "DETAIL", field: "detail", width: 48 },
  ],
};

export interface ConnectorOptions extends CommandOptions {
  host?: string;
  scope?: string;
}

const ACTIONS = ["status", "on", "off", "approve", "deny", "revoke"] as const;
type ConnectorAction = (typeof ACTIONS)[number];

function fail(code: string, message: string, details?: string): never {
  const error: CommandError = { code, message, ...(details ? { details } : {}) };
  throw error;
}

function normalizeCode(code: string): string {
  return code.replace(/[^A-Za-z0-9]/g, "").toUpperCase();
}

export function toConnectorRows(status: ConnectorStatus): ConnectorRow[] {
  const rows: ConnectorRow[] = [
    {
      kind: "connector",
      id: status.enabled ? "on" : "off",
      name: "Claude connector",
      scopes: "",
      detail:
        status.url ?? "no public URL (enable the relay or put a tunnel in front of /connector)",
    },
  ];
  for (const consent of status.pendingConsents) {
    rows.push({
      kind: "pending",
      id: consent.userCode,
      name: consent.clientName,
      scopes: consent.scopes.join(" "),
      detail: `approve with: ${brand.cliName} auth connector approve ${consent.userCode}`,
    });
  }
  for (const client of status.clients) {
    rows.push({
      kind: "client",
      id: client.grantId,
      name: client.clientName,
      scopes: client.scopes.join(" "),
      detail: client.lastUsedAt
        ? `last used ${new Date(client.lastUsedAt).toISOString()}`
        : "not used yet",
    });
  }
  return rows;
}

/** Resolve the action into a daemon update, or null for a read-only status call. */
export function resolveConnectorChange(
  action: ConnectorAction,
  arg: string | undefined,
  status: ConnectorStatus,
  scope: string | undefined,
): DaemonConnectorUpdateRequest["change"] | null {
  if (action === "status") return null;
  if (action === "on" || action === "off") {
    return { action: "set_enabled", enabled: action === "on" };
  }
  if (!arg) fail("CONNECTOR_ARGUMENT_MISSING", `${action} needs an argument`);
  if (action === "revoke") return { action: "revoke_client", grantId: arg };
  const consent = status.pendingConsents.find(
    (entry) => normalizeCode(entry.userCode) === normalizeCode(arg),
  );
  if (!consent) {
    fail(
      "CONNECTOR_CONSENT_NOT_FOUND",
      `No pending connection request with code ${arg}`,
      `List pending requests with: ${brand.cliName} auth connector`,
    );
  }
  if (scope !== undefined && scope !== "read" && scope !== "operate") {
    fail("CONNECTOR_SCOPE_INVALID", `--scope must be read or operate, got ${scope}`);
  }
  return {
    action: "respond_consent",
    consentId: consent.consentId,
    approve: action === "approve",
    ...(scope === "read" ? { scopes: ["read" as const] } : {}),
  };
}

export async function runConnectorCommand(
  actionArg: string | undefined,
  arg: string | undefined,
  options: ConnectorOptions,
  _command: Command,
): Promise<ListResult<ConnectorRow>> {
  const action = (actionArg ?? "status") as ConnectorAction;
  if (!ACTIONS.includes(action)) {
    fail("CONNECTOR_ACTION_INVALID", `Unknown action ${actionArg}; use ${ACTIONS.join(", ")}`);
  }
  const host = getDaemonHost({ host: options.host });
  let client: Awaited<ReturnType<typeof connectToDaemon>>;
  try {
    client = await connectToDaemon({ host: options.host });
  } catch (error) {
    fail(
      "DAEMON_NOT_RUNNING",
      `Cannot connect to daemon at ${host}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  try {
    if (client.getLastServerInfoMessage()?.features?.claudeConnector !== true) {
      fail("CONNECTOR_UNSUPPORTED", "This daemon does not support the Claude connector; update it");
    }
    const current = await client.getConnectorStatus();
    if (!current.status) fail("CONNECTOR_UNAVAILABLE", current.error ?? "Connector unavailable");
    const change = resolveConnectorChange(action, arg, current.status, options.scope);
    let status = current.status;
    if (change) {
      const updated = await client.updateConnector(change);
      if (updated.error) fail("CONNECTOR_UPDATE_FAILED", updated.error);
      if (updated.status) status = updated.status;
    }
    return { type: "list", data: toConnectorRows(status), schema: connectorSchema };
  } finally {
    await client.close().catch(() => undefined);
  }
}
