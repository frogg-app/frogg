import express, { type RequestHandler } from "express";
import type { Logger } from "pino";

import {
  DeviceClaimRequestSchema,
  IdentityProofRequestSchema,
  PairingRequestCreateSchema,
  PasswordLoginRequestSchema,
  daemonKeyFingerprint,
  type DeviceClaimResponse,
  type DeviceRole,
} from "@frogg/protocol/device-access";
import { deriveSharedKey, encrypt, importPublicKey } from "@frogg/relay/e2ee";
import type { KeyPair } from "@frogg/relay/e2ee";

import { isLoopbackIp } from "./access-policy.js";
import {
  clientKey,
  extractHttpBearerToken,
  verifyDaemonPassword,
  type DaemonAuthConfig,
} from "./auth.js";
import {
  isDaemonClaimed,
  type ClaimStore,
  type MintedPrincipal,
  type PairedVia,
} from "./claim-store.js";
import type { ClaimOfferStore } from "./claim-offer-store.js";
import { buildDirectClaimOffer, type ClaimOfferSource } from "./claim-offer.js";
import type { PairingCodeStore } from "./pairing-code-store.js";
import type { PairingRequestStore } from "./pairing-request-store.js";

/**
 * The device-access HTTP surface (packages/protocol/src/device-access.ts):
 *
 * - `POST /api/identity/proof`   prove the daemon holds the key behind the
 *                                fingerprint in the pairing link
 * - `POST /api/setup/claim`      redeem an offer token, a pairing code, or
 *                                claim an unclaimed daemon in claim mode
 * - `POST /api/setup/request`    ask an owner for access, `GET …/:pollId` polls
 * - `POST /api/auth/login`       exchange the daemon password for a device
 *
 * All of them are public routes (they are how a device gets its first
 * credential), so every one of them is throttled per client address.
 */
/**
 * Who may claim an unclaimed daemon in claim mode (`daemon.auth.claimScope`):
 * `any` reachable client, or only a `local` one — a loopback client whose
 * bearer is the daemon's local token (the file only the host user can read).
 */
export type ClaimScope = "any" | "local";

export interface DeviceAccessDependencies {
  serverId: string;
  daemonKeyPair: KeyPair;
  daemonPublicKeyB64: string;
  claimStore: ClaimStore;
  offers: ClaimOfferStore;
  pairingCodes: PairingCodeStore;
  pairingRequests: PairingRequestStore;
  auth: DaemonAuthConfig;
  /** `daemon.auth.claimMode`. */
  claimMode: () => boolean;
  /** `daemon.auth.claimScope`. Absent means `any`. */
  claimScope?: () => ClaimScope;
  /** The daemon's local-token check; required for a `local` claim scope. */
  isLocalToken?: (token: string | null) => boolean;
  onPaired?: (input: { minted: MintedPrincipal; via: PairedVia }) => void;
  logger: Logger;
}

const DEFAULT_DEVICE_NAME = "Paired device";

function fingerprintOf(deps: DeviceAccessDependencies): string {
  return daemonKeyFingerprint(deps.daemonPublicKeyB64);
}

function claimResponse(
  deps: DeviceAccessDependencies,
  minted: MintedPrincipal,
): DeviceClaimResponse {
  return {
    serverId: deps.serverId,
    principalId: minted.principalId,
    credentialId: minted.credentialId,
    credential: minted.credential,
    role: minted.role,
    deviceName: minted.deviceName,
    fingerprint: fingerprintOf(deps),
    permissions: minted.permissions,
  };
}

function mint(
  deps: DeviceAccessDependencies,
  input: { deviceName: string; role: DeviceRole; via: PairedVia },
): DeviceClaimResponse {
  const minted = deps.claimStore.mintPrincipal({
    label: input.deviceName,
    deviceName: input.deviceName,
    role: input.role,
    pairedVia: input.via,
  });
  deps.logger.info(
    { principalId: minted.principalId, role: input.role, via: input.via },
    "Device paired",
  );
  deps.onPaired?.({ minted, via: input.via });
  return claimResponse(deps, minted);
}

/**
 * Two-way authorisation: the client sends a challenge and an ephemeral public
 * key, and gets back the daemon's public key plus the challenge sealed to the
 * shared secret. Only the holder of the daemon's secret key can produce it, so
 * a client that checked the fingerprint from the pairing link knows it is
 * talking to the daemon it was shown and not a LAN impostor.
 */
export function createIdentityProofHandler(deps: DeviceAccessDependencies): RequestHandler {
  return (req, res) => {
    const parsed = IdentityProofRequestSchema.safeParse(req.body);
    if (!parsed.success) {
      res.status(400).json({ error: "Invalid identity proof request" });
      return;
    }
    let proofB64: string;
    try {
      const shared = deriveSharedKey(
        deps.daemonKeyPair.secretKey,
        importPublicKey(parsed.data.clientPublicKeyB64),
      );
      const challenge = Buffer.from(parsed.data.challengeB64, "base64");
      if (challenge.length === 0) throw new Error("empty challenge");
      proofB64 = Buffer.from(encrypt(shared, challenge.toString("base64"))).toString("base64");
    } catch {
      res.status(400).json({ error: "Invalid client key or challenge" });
      return;
    }
    res.setHeader("Cache-Control", "no-store");
    res.json({
      serverId: deps.serverId,
      daemonPublicKeyB64: deps.daemonPublicKeyB64,
      fingerprint: fingerprintOf(deps),
      proofB64,
    });
  };
}

export function createDeviceClaimHandler(deps: DeviceAccessDependencies): RequestHandler {
  return (req, res) => {
    const parsed = DeviceClaimRequestSchema.safeParse(req.body);
    if (!parsed.success) {
      res.status(400).json({ error: "Invalid claim request" });
      return;
    }
    const key = clientKey(req, deps.auth);
    if (deps.auth.limiter?.isBlocked(key)) {
      res.status(429).json({ error: "Too many failed attempts" });
      return;
    }
    const { token, pairingCode, claim } = parsed.data;
    const ways = [token, pairingCode, claim].filter((value) => value !== undefined).length;
    if (ways !== 1) {
      res.status(400).json({ error: "Send exactly one of token, pairingCode or claim" });
      return;
    }
    const deviceName = parsed.data.deviceName ?? parsed.data.label ?? DEFAULT_DEVICE_NAME;

    if (token !== undefined) {
      if (!deps.offers.consume(token)) {
        deps.auth.limiter?.recordFailure(key);
        deps.logger.warn("Rejected pairing claim with an unknown, used, or expired token");
        res.status(403).json({ error: "Invalid or expired claim token" });
        return;
      }
      deps.auth.limiter?.recordSuccess(key);
      // An offer is handed out by someone who already administers the daemon,
      // so it pairs an owner — this is also the legacy first-run claim path.
      res.status(201).json(mint(deps, { deviceName, role: "owner", via: "claim" }));
      return;
    }

    if (pairingCode !== undefined) {
      const redeemed = deps.pairingCodes.redeem(pairingCode);
      if (!redeemed) {
        deps.auth.limiter?.recordFailure(key);
        res.status(403).json({ error: "Invalid or expired pairing code" });
        return;
      }
      deps.auth.limiter?.recordSuccess(key);
      res.status(201).json(mint(deps, { deviceName, role: redeemed.role, via: "code" }));
      return;
    }

    handleOpenClaim(req, res, deps, key, deviceName);
  };
}

/**
 * Claim mode: the first client to reach an unclaimed daemon becomes its owner.
 * Once claimed, this path is closed forever (short of a reset).
 */
function handleOpenClaim(
  req: express.Request,
  res: express.Response,
  deps: DeviceAccessDependencies,
  key: string,
  deviceName: string,
): void {
  if (!deps.claimMode()) {
    res.status(409).json({ error: "This daemon is not in claim mode" });
    return;
  }
  if (deps.claimScope?.() === "local" && !isLocalClaimant(req, deps)) {
    deps.auth.limiter?.recordFailure(key);
    res.status(403).json({ error: "This daemon can only be claimed from the host itself" });
    return;
  }
  // A daemon password counts as claimed: it already has an administrator.
  if (isDaemonClaimed(deps.claimStore, deps.auth.password)) {
    deps.auth.limiter?.recordFailure(key);
    res.status(409).json({ error: "This daemon has already been claimed" });
    return;
  }
  res.status(201).json(mint(deps, { deviceName, role: "owner", via: "claim" }));
}

/**
 * A `local` claim needs both: the client resolves to loopback (proxy-aware, so
 * a forwarded remote client is not loopback), and it presents the local token.
 */
function isLocalClaimant(req: express.Request, deps: DeviceAccessDependencies): boolean {
  const address = deps.auth.access?.clientAddress(req) ?? req.socket?.remoteAddress;
  if (!isLoopbackIp(address)) return false;
  const token = extractHttpBearerToken(req.header("authorization"));
  return deps.isLocalToken?.(token) ?? false;
}

export function createPairingRequestCreateHandler(deps: DeviceAccessDependencies): RequestHandler {
  return (req, res) => {
    const parsed = PairingRequestCreateSchema.safeParse(req.body);
    if (!parsed.success) {
      res.status(400).json({ error: "Invalid pairing request" });
      return;
    }
    const key = clientKey(req, deps.auth);
    if (deps.auth.limiter?.isBlocked(key)) {
      res.status(429).json({ error: "Too many failed attempts" });
      return;
    }
    if (!deps.claimStore.isClaimed()) {
      res.status(409).json({ error: "This daemon has not been claimed yet" });
      return;
    }
    const created = deps.pairingRequests.create({
      deviceName: parsed.data.deviceName,
      remoteAddress: req.socket?.remoteAddress ?? null,
    });
    if (!created) {
      // Bounded so an unauthenticated caller cannot flood an owner's screen.
      res.status(429).json({ error: "Too many pending pairing requests" });
      return;
    }
    res.setHeader("Cache-Control", "no-store");
    res.status(201).json({
      pollId: created.pollId,
      matchCode: created.matchCode,
      expiresAt: created.expiresAt,
    });
  };
}

export function createPairingRequestPollHandler(deps: DeviceAccessDependencies): RequestHandler {
  return (req, res) => {
    const pollId = req.params.pollId ?? "";
    const state = deps.pairingRequests.poll(pollId);
    res.setHeader("Cache-Control", "no-store");
    if (!state) {
      res.status(200).json({ status: "expired" });
      return;
    }
    if (state.status === "approved") {
      res.json({
        status: "approved",
        result: mint(deps, {
          deviceName: state.name,
          role: state.role,
          via: "approval",
        }),
      });
      return;
    }
    res.json(state);
  };
}

/**
 * Password login mints a device credential, so a client never has to hold the
 * password itself: it logs in once and keeps a revocable per-device token.
 */
export function createPasswordLoginHandler(deps: DeviceAccessDependencies): RequestHandler {
  return (req, res) => {
    void (async () => {
      const parsed = PasswordLoginRequestSchema.safeParse(req.body);
      if (!parsed.success) {
        res.status(400).json({ error: "Invalid login request" });
        return;
      }
      const key = clientKey(req, deps.auth);
      if (deps.auth.limiter?.isBlocked(key)) {
        res.status(429).json({ error: "Too many failed attempts" });
        return;
      }
      const password = deps.auth.password;
      if (!password) {
        res.status(409).json({ error: "This daemon has no password configured" });
        return;
      }
      if (!(await verifyDaemonPassword(parsed.data.password, password))) {
        deps.auth.limiter?.recordFailure(key);
        res.status(401).json({ error: "Unauthorized" });
        return;
      }
      deps.auth.limiter?.recordSuccess(key);
      // Knowing the password is knowing the daemon's administrative secret.
      res.status(201).json(
        mint(deps, {
          deviceName: parsed.data.deviceName ?? DEFAULT_DEVICE_NAME,
          role: "owner",
          via: "password",
        }),
      );
    })();
  };
}

function issueOffer(
  source: ClaimOfferSource,
  body: Record<string, unknown>,
): { outcome: "ok" | "error"; result: Record<string, unknown> } {
  try {
    const built = buildDirectClaimOffer(source, {
      ...(typeof body.requestHost === "string" ? { requestHost: body.requestHost } : {}),
      useTls: body.useTls === true,
    });
    return {
      outcome: "ok",
      result: {
        url: built.url,
        expiresAt: built.expiresAt,
        endpoints: built.endpoints,
      },
    };
  } catch (error) {
    return {
      outcome: "error",
      result: { error: error instanceof Error ? error.message : String(error) },
    };
  }
}

function isOfferLive(deps: DeviceAccessDependencies, token: unknown): boolean {
  return typeof token === "string" && deps.offers.isLive(token);
}

/**
 * The device-access stores for the Rust front (front-channel.ts). The front
 * serves the claim and pairing-request routes itself: it parses the body,
 * throttles per client and decides locality; this runs the store step and
 * reports the outcome, so the front can shape the HTTP reply. Ops:
 *
 * - `offer` {token, deviceName}: redeem a claim offer (pairs an owner)
 * - `code` {pairingCode, deviceName}: redeem a pairing code
 * - `open` {deviceName, localClaimant}: claim an unclaimed daemon in claim mode
 * - `request` {deviceName, remoteAddress}: ask an owner for access
 * - `poll` {pollId}: the state of such a request; mints on approval
 * - `login` {deviceName}: the front checked the daemon password; mint an owner device
 * - `issue_offer` {requestHost, useTls}: a fresh direct claim offer (the front checked
 *   that the caller may mint one)
 * - `offer_live` {token}: whether a claim offer token is still live, without consuming
 *   it (the front's `/code/:code` page offers "Pair this browser" only then)
 */
export function createFrontDeviceAccessHandler(
  deps: DeviceAccessDependencies,
  extra: { offerSource?: ClaimOfferSource } = {},
): RequestHandler {
  return (req, res) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const name = (): string =>
      typeof body.deviceName === "string" && body.deviceName.length > 0
        ? body.deviceName
        : DEFAULT_DEVICE_NAME;
    switch (body.op) {
      case "offer": {
        if (typeof body.token !== "string" || !deps.offers.consume(body.token)) {
          res.json({ outcome: "invalid" });
          return;
        }
        res.json({
          outcome: "ok",
          result: mint(deps, {
            deviceName: name(),
            role: "owner",
            via: "claim",
          }),
        });
        return;
      }
      case "code": {
        const redeemed =
          typeof body.pairingCode === "string" ? deps.pairingCodes.redeem(body.pairingCode) : null;
        if (!redeemed) {
          res.json({ outcome: "invalid" });
          return;
        }
        res.json({
          outcome: "ok",
          result: mint(deps, {
            deviceName: name(),
            role: redeemed.role,
            via: "code",
          }),
        });
        return;
      }
      case "open": {
        if (!deps.claimMode()) {
          res.json({ outcome: "not_claim_mode" });
          return;
        }
        if (deps.claimScope?.() === "local" && body.localClaimant !== true) {
          res.json({ outcome: "not_local" });
          return;
        }
        if (isDaemonClaimed(deps.claimStore, deps.auth.password)) {
          res.json({ outcome: "claimed" });
          return;
        }
        res.json({
          outcome: "ok",
          result: mint(deps, {
            deviceName: name(),
            role: "owner",
            via: "claim",
          }),
        });
        return;
      }
      case "request": {
        if (!deps.claimStore.isClaimed()) {
          res.json({ outcome: "unclaimed" });
          return;
        }
        const created = deps.pairingRequests.create({
          deviceName: name(),
          remoteAddress: typeof body.remoteAddress === "string" ? body.remoteAddress : null,
        });
        if (!created) {
          res.json({ outcome: "full" });
          return;
        }
        res.json({
          outcome: "ok",
          result: {
            pollId: created.pollId,
            matchCode: created.matchCode,
            expiresAt: created.expiresAt,
          },
        });
        return;
      }
      case "poll": {
        const state = deps.pairingRequests.poll(typeof body.pollId === "string" ? body.pollId : "");
        if (!state) {
          res.json({ outcome: "ok", result: { status: "expired" } });
          return;
        }
        if (state.status === "approved") {
          res.json({
            outcome: "ok",
            result: {
              status: "approved",
              result: mint(deps, {
                deviceName: state.name,
                role: state.role,
                via: "approval",
              }),
            },
          });
          return;
        }
        res.json({ outcome: "ok", result: state });
        return;
      }
      case "login": {
        res.json({
          outcome: "ok",
          result: mint(deps, {
            deviceName: name(),
            role: "owner",
            via: "password",
          }),
        });
        return;
      }
      case "offer_live": {
        res.json({
          outcome: "ok",
          result: { live: isOfferLive(deps, body.token) },
        });
        return;
      }
      case "issue_offer": {
        if (!extra.offerSource) {
          res.status(400).json({ error: "Unknown op" });
          return;
        }
        res.json(issueOffer(extra.offerSource, body));
        return;
      }
      default:
        res.status(400).json({ error: "Unknown op" });
    }
  };
}

export function mountDeviceAccessRoutes(
  app: express.Application,
  deps: DeviceAccessDependencies,
): void {
  const json = express.json({ limit: "8kb" });
  app.post("/api/identity/proof", json, createIdentityProofHandler(deps));
  app.post("/api/setup/request", json, createPairingRequestCreateHandler(deps));
  app.get("/api/setup/request/:pollId", createPairingRequestPollHandler(deps));
  app.post("/api/auth/login", json, createPasswordLoginHandler(deps));
}
