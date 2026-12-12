// Persistent state for the Claude connector OAuth broker: registered clients (RFC 7591 dynamic
// registration), granted clients with hashed tokens, and in-memory pending consents and auth codes.
// Tokens are never stored in the clear; only their SHA-256 digests are persisted.
import { createHash, randomBytes, randomInt } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";

export const CONNECTOR_SCOPES = ["read", "operate"] as const;
export type ConnectorScope = (typeof CONNECTOR_SCOPES)[number];

export const ACCESS_TOKEN_TTL_MS = 60 * 60 * 1000;
export const REFRESH_TOKEN_TTL_MS = 30 * 24 * 60 * 60 * 1000;
export const AUTH_CODE_TTL_MS = 5 * 60 * 1000;
export const CONSENT_TTL_MS = 10 * 60 * 1000;
const MAX_PENDING_CONSENTS = 20;
const MAX_REGISTERED_CLIENTS = 200;

export interface ConnectorClientRegistration {
  clientId: string;
  clientName: string;
  redirectUris: string[];
  createdAt: number;
}

export interface ConnectorGrant {
  grantId: string;
  clientId: string;
  scopes: ConnectorScope[];
  createdAt: number;
  lastUsedAt: number | null;
  accessTokenHash: string;
  accessTokenExpiresAt: number;
  refreshTokenHash: string;
  refreshTokenExpiresAt: number;
}

export interface ConnectorConsent {
  consentId: string;
  userCode: string;
  clientId: string;
  clientName: string;
  redirectUri: string;
  scopes: ConnectorScope[];
  state: string | null;
  codeChallenge: string;
  resource: string | null;
  createdAt: number;
  expiresAt: number;
  status: "pending" | "approved" | "denied";
  /** Set once approved: the URL the consent page sends the browser to. */
  redirectTo: string | null;
}

interface AuthCode {
  clientId: string;
  redirectUri: string;
  scopes: ConnectorScope[];
  codeChallenge: string;
  expiresAt: number;
}

interface PersistedState {
  version: 1;
  enabled: boolean;
  clients: ConnectorClientRegistration[];
  grants: ConnectorGrant[];
}

export interface ConnectedClientSummary {
  grantId: string;
  clientId: string;
  clientName: string;
  scopes: ConnectorScope[];
  createdAt: number;
  lastUsedAt: number | null;
}

export interface IssuedTokens {
  accessToken: string;
  refreshToken: string;
  expiresIn: number;
  scopes: ConnectorScope[];
}

export function hashToken(token: string): string {
  return createHash("sha256").update(token).digest("hex");
}

function randomToken(prefix: string): string {
  return `${prefix}${randomBytes(32).toString("base64url")}`;
}

function createUserCode(): string {
  // No 0/O/1/I so the code reads back unambiguously.
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  let out = "";
  for (let i = 0; i < 8; i += 1) {
    if (i === 4) out += "-";
    out += alphabet[randomInt(alphabet.length)];
  }
  return out;
}

export function normalizeScopes(raw: string | null | undefined): ConnectorScope[] | null {
  const parts = (raw ?? "").split(/\s+/).filter(Boolean);
  if (parts.length === 0) return ["read"];
  const out = new Set<ConnectorScope>();
  for (const part of parts) {
    if (!(CONNECTOR_SCOPES as readonly string[]).includes(part)) return null;
    out.add(part as ConnectorScope);
  }
  // operate implies read
  if (out.has("operate")) out.add("read");
  return CONNECTOR_SCOPES.filter((scope) => out.has(scope));
}

export interface ConnectorStoreOptions {
  /** Directory for connector.json; null keeps state in memory (tests). */
  froggHome: string | null;
  now?: () => number;
}

export class ConnectorStore {
  private readonly filePath: string | null;
  private readonly now: () => number;
  private state: PersistedState;
  private readonly consents = new Map<string, ConnectorConsent>();
  private readonly codes = new Map<string, AuthCode>();
  private readonly listeners = new Set<() => void>();

  constructor(options: ConnectorStoreOptions) {
    this.filePath = options.froggHome ? path.join(options.froggHome, "connector.json") : null;
    this.now = options.now ?? Date.now;
    this.state = this.load();
  }

  private load(): PersistedState {
    const empty: PersistedState = {
      version: 1,
      enabled: false,
      clients: [],
      grants: [],
    };
    if (!this.filePath || !existsSync(this.filePath)) return empty;
    try {
      const parsed = JSON.parse(readFileSync(this.filePath, "utf8")) as Partial<PersistedState>;
      return {
        version: 1,
        enabled: parsed.enabled === true,
        clients: Array.isArray(parsed.clients) ? parsed.clients : [],
        grants: Array.isArray(parsed.grants) ? parsed.grants : [],
      };
    } catch {
      return empty;
    }
  }

  private save(): void {
    if (this.filePath) {
      mkdirSync(path.dirname(this.filePath), { recursive: true });
      const tmp = `${this.filePath}.tmp`;
      writeFileSync(tmp, JSON.stringify(this.state, null, 2), { mode: 0o600 });
      renameSync(tmp, this.filePath);
    }
    for (const listener of this.listeners) listener();
  }

  /** Called whenever enabled state, grants or pending consents change. */
  onChange(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private notify(): void {
    for (const listener of this.listeners) listener();
  }

  isEnabled(): boolean {
    return this.state.enabled;
  }

  setEnabled(enabled: boolean): void {
    if (this.state.enabled === enabled) return;
    this.state = { ...this.state, enabled };
    if (!enabled) {
      // Disabling cuts every client off; they re-consent when it is switched back on.
      this.state.grants = [];
      this.consents.clear();
      this.codes.clear();
    }
    this.save();
  }

  registerClient(input: {
    clientName: string;
    redirectUris: string[];
  }): ConnectorClientRegistration {
    const client: ConnectorClientRegistration = {
      clientId: `fcc_${randomBytes(12).toString("base64url")}`,
      clientName: input.clientName.slice(0, 120) || "Unnamed client",
      redirectUris: input.redirectUris,
      createdAt: this.now(),
    };
    const granted = new Set(this.state.grants.map((grant) => grant.clientId));
    // Drop the oldest never-authorized registrations first so DCR cannot grow the file forever.
    let clients = [...this.state.clients, client];
    while (clients.length > MAX_REGISTERED_CLIENTS) {
      const index = clients.findIndex((entry) => !granted.has(entry.clientId));
      clients.splice(index === -1 ? 0 : index, 1);
    }
    this.state = { ...this.state, clients };
    this.save();
    return client;
  }

  getClient(clientId: string): ConnectorClientRegistration | undefined {
    return this.state.clients.find((client) => client.clientId === clientId);
  }

  private pruneConsents(): void {
    const now = this.now();
    for (const [id, consent] of this.consents) {
      if (consent.expiresAt <= now) this.consents.delete(id);
    }
    for (const [code, entry] of this.codes) {
      if (entry.expiresAt <= now) this.codes.delete(code);
    }
  }

  createConsent(input: {
    client: ConnectorClientRegistration;
    redirectUri: string;
    scopes: ConnectorScope[];
    state: string | null;
    codeChallenge: string;
    resource: string | null;
  }): ConnectorConsent {
    this.pruneConsents();
    const pending = [...this.consents.values()].filter((consent) => consent.status === "pending");
    if (pending.length >= MAX_PENDING_CONSENTS) {
      const oldest = pending.sort((a, b) => a.createdAt - b.createdAt)[0];
      if (oldest) this.consents.delete(oldest.consentId);
    }
    const now = this.now();
    const consent: ConnectorConsent = {
      consentId: randomBytes(16).toString("base64url"),
      userCode: createUserCode(),
      clientId: input.client.clientId,
      clientName: input.client.clientName,
      redirectUri: input.redirectUri,
      scopes: input.scopes,
      state: input.state,
      codeChallenge: input.codeChallenge,
      resource: input.resource,
      createdAt: now,
      expiresAt: now + CONSENT_TTL_MS,
      status: "pending",
      redirectTo: null,
    };
    this.consents.set(consent.consentId, consent);
    this.notify();
    return consent;
  }

  getConsent(consentId: string): ConnectorConsent | undefined {
    this.pruneConsents();
    return this.consents.get(consentId);
  }

  listPendingConsents(): ConnectorConsent[] {
    this.pruneConsents();
    return [...this.consents.values()].filter((consent) => consent.status === "pending");
  }

  /**
   * Approve or deny a pending consent. Only reachable from an authenticated (paired) Frogg
   * client or the local CLI, which is what ties connector consent to device pairing.
   */
  respondToConsent(
    consentId: string,
    approve: boolean,
    scopes?: ConnectorScope[],
  ): ConnectorConsent | null {
    const consent = this.getConsent(consentId);
    if (!consent || consent.status !== "pending") return null;
    const redirect = new URL(consent.redirectUri);
    if (approve) {
      // The approver can narrow the requested scopes, never widen them.
      const granted = scopes
        ? consent.scopes.filter((scope) => scopes.includes(scope))
        : consent.scopes;
      const finalScopes = granted.length > 0 ? granted : (["read"] as ConnectorScope[]);
      const code = randomToken("fcac_");
      this.codes.set(code, {
        clientId: consent.clientId,
        redirectUri: consent.redirectUri,
        scopes: finalScopes,
        codeChallenge: consent.codeChallenge,
        expiresAt: this.now() + AUTH_CODE_TTL_MS,
      });
      redirect.searchParams.set("code", code);
      consent.scopes = finalScopes;
      consent.status = "approved";
    } else {
      redirect.searchParams.set("error", "access_denied");
      consent.status = "denied";
    }
    if (consent.state !== null) redirect.searchParams.set("state", consent.state);
    consent.redirectTo = redirect.toString();
    this.notify();
    return consent;
  }

  /** Single-use: the code is consumed whether or not the exchange succeeds. */
  consumeAuthCode(code: string): AuthCode | null {
    this.pruneConsents();
    const entry = this.codes.get(code) ?? null;
    this.codes.delete(code);
    return entry;
  }

  issueTokens(clientId: string, scopes: ConnectorScope[]): IssuedTokens {
    const now = this.now();
    const accessToken = randomToken("fcat_");
    const refreshToken = randomToken("fcrt_");
    const grant: ConnectorGrant = {
      grantId: randomBytes(9).toString("base64url"),
      clientId,
      scopes,
      createdAt: now,
      lastUsedAt: null,
      accessTokenHash: hashToken(accessToken),
      accessTokenExpiresAt: now + ACCESS_TOKEN_TTL_MS,
      refreshTokenHash: hashToken(refreshToken),
      refreshTokenExpiresAt: now + REFRESH_TOKEN_TTL_MS,
    };
    this.state = { ...this.state, grants: [...this.state.grants, grant] };
    this.save();
    return {
      accessToken,
      refreshToken,
      expiresIn: ACCESS_TOKEN_TTL_MS / 1000,
      scopes,
    };
  }

  /** Rotates the refresh token; the old one stops working immediately. */
  refresh(clientId: string, refreshToken: string): IssuedTokens | null {
    const digest = hashToken(refreshToken);
    const now = this.now();
    const grant = this.state.grants.find((entry) => entry.refreshTokenHash === digest);
    if (!grant || grant.clientId !== clientId || grant.refreshTokenExpiresAt <= now) return null;
    const accessToken = randomToken("fcat_");
    const nextRefresh = randomToken("fcrt_");
    grant.accessTokenHash = hashToken(accessToken);
    grant.accessTokenExpiresAt = now + ACCESS_TOKEN_TTL_MS;
    grant.refreshTokenHash = hashToken(nextRefresh);
    grant.refreshTokenExpiresAt = now + REFRESH_TOKEN_TTL_MS;
    this.save();
    return {
      accessToken,
      refreshToken: nextRefresh,
      expiresIn: ACCESS_TOKEN_TTL_MS / 1000,
      scopes: grant.scopes,
    };
  }

  /** Resolves a bearer access token to its grant, or null when unknown, expired or disabled. */
  authenticate(accessToken: string): ConnectorGrant | null {
    if (!this.state.enabled) return null;
    const digest = hashToken(accessToken);
    const now = this.now();
    const grant = this.state.grants.find((entry) => entry.accessTokenHash === digest);
    if (!grant || grant.accessTokenExpiresAt <= now) return null;
    // Persist last-used at most once a minute to avoid a disk write per tool call.
    if (!grant.lastUsedAt || now - grant.lastUsedAt > 60_000) {
      grant.lastUsedAt = now;
      this.save();
    }
    return grant;
  }

  /** RFC 7009: revoke by access or refresh token. Unknown tokens are not an error. */
  revokeToken(token: string): void {
    const digest = hashToken(token);
    const before = this.state.grants.length;
    this.state = {
      ...this.state,
      grants: this.state.grants.filter(
        (grant) => grant.accessTokenHash !== digest && grant.refreshTokenHash !== digest,
      ),
    };
    if (this.state.grants.length !== before) this.save();
  }

  revokeGrant(grantId: string): boolean {
    const before = this.state.grants.length;
    this.state = {
      ...this.state,
      grants: this.state.grants.filter((grant) => grant.grantId !== grantId),
    };
    if (this.state.grants.length === before) return false;
    this.save();
    return true;
  }

  listConnectedClients(): ConnectedClientSummary[] {
    const now = this.now();
    return this.state.grants
      .filter((grant) => grant.refreshTokenExpiresAt > now)
      .map((grant) => ({
        grantId: grant.grantId,
        clientId: grant.clientId,
        clientName: this.getClient(grant.clientId)?.clientName ?? grant.clientId,
        scopes: grant.scopes,
        createdAt: grant.createdAt,
        lastUsedAt: grant.lastUsedAt,
      }));
  }
}
