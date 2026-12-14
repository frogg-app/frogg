import { createHash } from "node:crypto";
import { describe, expect, it, vi } from "vitest";
import {
  encodeOfferFragmentPayload,
  type ConnectionOfferV3,
} from "@frogg/protocol/connection-offer";
import {
  daemonKeyFingerprint,
  deployAction,
  deployListenAddress,
  resolveDeployTarget,
  runDeployToHost,
  type DeployStepId,
  type DeployStepStatus,
  type DeployToHostDeps,
} from "./deploy-to-host";
import { buildDirectPairingDeepLink } from "@frogg/protocol/device-access";
import { SshDeployJobError, type SshDeployProbe } from "./ssh-deploy";

/** The daemon's own spelling: `sha256:<base64url>`. */
function daemonKeyFingerprintUrlSafe(keyB64: string): string {
  const digest = createHash("sha256").update(Buffer.from(keyB64, "base64")).digest("base64");
  return `sha256:${digest.replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/u, "")}`;
}

const KEY = Buffer.from("daemon-public-key-bytes").toString("base64");
const FINGERPRINT = `SHA256:${createHash("sha256")
  .update("daemon-public-key-bytes")
  .digest("base64")
  .replace(/=+$/u, "")}`;
const OFFER: ConnectionOfferV3 = {
  v: 3,
  serverId: "srv-1",
  hostname: "box",
  daemonPublicKeyB64: KEY,
  direct: { endpoints: ["10.0.0.2:9999"] },
  claim: { token: "t", expiresAt: "2999-01-01T00:00:00Z" },
};
const LINK = `frogg://pair#offer=${encodeOfferFragmentPayload(OFFER)}`;
const PROBE: SshDeployProbe = {
  os: "Linux",
  arch: "x86_64",
  hasDocker: false,
  hasSystemdUser: true,
  hasCurl: true,
  hasFrogg: { installed: false, version: null },
  hasDockerContainer: false,
  homeDir: "/home/u",
};

function deps(overrides: Partial<DeployToHostDeps> = {}): DeployToHostDeps {
  return {
    probe: vi.fn(async () => PROBE),
    install: vi.fn(async () => undefined),
    pairCode: vi.fn(async () => ({
      source: "pair-code" as const,
      deepLink: LINK,
      host: "10.0.0.2",
      port: 9999,
      fingerprint: FINGERPRINT,
      expiresAt: null,
    })),
    harden: vi.fn(async () => ({
      trustLan: false,
      applied: "live",
      unsupported: false,
    })),
    tunnelCredential: vi.fn(async () => "device-credential"),
    connectTunnel: vi.fn(async () => ({ serverId: "srv-1", hostname: "box" })),
    claim: vi.fn(async () => ({ serverId: "srv-1", hostname: "box" })),
    claimPairingLink: vi.fn(async () => ({
      serverId: "srv-1",
      hostname: "box",
    })),
    fingerprint: (key) => daemonKeyFingerprint(key),
    pinnedFingerprint: vi.fn(() => null),
    pinFingerprint: vi.fn(async () => undefined),
    ...overrides,
  };
}

function run(
  network: "tunnel" | "lan",
  d: DeployToHostDeps,
  signal = new AbortController().signal,
) {
  const steps: string[] = [];
  const promise = runDeployToHost({ target: { host: "u@box" }, network, daemonPort: 9999 }, d, {
    signal,
    onStep: (step: DeployStepId, status: DeployStepStatus) => steps.push(`${step}:${status}`),
  });
  return { promise, steps };
}

describe("deploy to host", () => {
  it("binds loopback for a tunnel, verifies the SSH-issued identity and connects", async () => {
    const d = deps();
    const { promise, steps } = run("tunnel", d);
    await expect(promise).resolves.toMatchObject({
      serverId: "srv-1",
      verified: true,
    });
    expect(d.install).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "native",
        listen: "127.0.0.1:9999",
        host: "u@box",
      }),
      expect.anything(),
    );
    // The tunnel pairs for real: the credential rides the tunnel as the
    // daemon password, so the daemon has a principal to revoke.
    expect(d.connectTunnel).toHaveBeenCalledWith({
      host: "u@box",
      daemonPort: 9999,
      password: "device-credential",
    });
    expect(d.claim).not.toHaveBeenCalled();
    expect(steps).toEqual([
      "connect:running",
      "connect:done",
      "install:running",
      "install:done",
      "secure:running",
      "secure:done",
      "pairCode:running",
      "pairCode:done",
      "pair:running",
      "pair:done",
    ]);
  });

  it("connects on the port the installer verified, not the one it asked for", async () => {
    // e.g. an upgrade that kept the daemon's old port, or an app whose
    // default differs from the installed daemon's.
    const d = deps({ install: vi.fn(async () => ({ listen: "127.0.0.1:9989" })) });
    const { promise } = run("tunnel", d);
    await expect(promise).resolves.toMatchObject({ serverId: "srv-1" });
    expect(d.tunnelCredential).toHaveBeenCalledWith(
      expect.anything(),
      expect.objectContaining({ daemonPort: 9989 }),
    );
    expect(d.connectTunnel).toHaveBeenCalledWith(expect.objectContaining({ daemonPort: 9989 }));
  });

  it("waits out a host's SSH rate limit once when the saved connection cannot connect", async () => {
    const sleep = vi.fn(async () => undefined);
    const connectTunnel = vi
      .fn()
      .mockRejectedValueOnce(new Error("ssh: connect to host box port 22: Connection timed out"))
      .mockResolvedValueOnce({ serverId: "srv-1", hostname: "box" });
    const { promise } = run("tunnel", deps({ connectTunnel, sleep }));
    await expect(promise).resolves.toMatchObject({ serverId: "srv-1" });
    expect(connectTunnel).toHaveBeenCalledTimes(2);
    expect(sleep).toHaveBeenCalledWith(30_000, expect.anything());
  });

  it("reports a tunnel host unverified when no credential could be obtained", async () => {
    const d = deps({ tunnelCredential: vi.fn(async () => null) });
    await expect(run("tunnel", d).promise).resolves.toMatchObject({
      verified: false,
    });
    expect(d.connectTunnel).toHaveBeenCalledWith(
      expect.not.objectContaining({ password: expect.anything() }),
    );
  });

  it("pins the daemon key on a first deploy", async () => {
    const d = deps();
    await expect(run("lan", d).promise).resolves.toMatchObject({
      serverId: "srv-1",
    });
    expect(d.pinFingerprint).toHaveBeenCalledWith("srv-1", FINGERPRINT);
  });

  it("refuses a known server id whose key changed", async () => {
    const d = deps({ pinnedFingerprint: vi.fn(() => "SHA256:someotherkey") });
    const { promise, steps } = run("lan", d);
    await expect(promise).rejects.toMatchObject({
      step: "pairCode",
      code: "fingerprint_changed",
    });
    expect(d.claim).not.toHaveBeenCalled();
    expect(d.claimPairingLink).not.toHaveBeenCalled();
    expect(steps).toContain("pairCode:failed");
  });

  it("accepts the same key spelled the daemon's way", async () => {
    const d = deps({
      pinnedFingerprint: vi.fn(() => daemonKeyFingerprintUrlSafe(KEY)),
    });
    await expect(run("lan", d).promise).resolves.toMatchObject({
      serverId: "srv-1",
    });
  });

  it("stops a fresh daemon trusting its LAN before any pairing code exists", async () => {
    const d = deps();
    const order: string[] = [];
    d.harden = vi.fn(async () => {
      order.push("harden");
      return { trustLan: false, applied: "live", unsupported: false };
    });
    const pairCode = d.pairCode;
    d.pairCode = vi.fn(async (target) => {
      order.push("pairCode");
      return pairCode(target);
    });
    await expect(run("lan", d).promise).resolves.toMatchObject({
      lanLockedDown: true,
    });
    expect(d.harden).toHaveBeenCalledWith({ host: "u@box" });
    expect(order).toEqual(["harden", "pairCode"]);
  });

  it("leaves an already-installed host's LAN trust alone", async () => {
    const d = deps({
      probe: vi.fn(async () => ({
        ...PROBE,
        hasFrogg: { installed: true, version: "1.0.0" },
      })),
    });
    const { promise, steps } = run("lan", d);
    await expect(promise).resolves.toMatchObject({ lanLockedDown: false });
    expect(d.harden).not.toHaveBeenCalled();
    expect(steps).toContain("secure:skipped");
  });

  it("reports a daemon too old to have the setting rather than failing", async () => {
    const d = deps({
      harden: vi.fn(async () => ({
        trustLan: true,
        applied: "unsupported",
        unsupported: true,
      })),
    });
    const { promise, steps } = run("lan", d);
    await expect(promise).resolves.toMatchObject({ lanLockedDown: false });
    expect(steps).toContain("secure:skipped");
  });

  it("stops the deploy when the daemon cannot be locked down", async () => {
    const d = deps({
      harden: vi.fn(async () => {
        throw new Error("permission denied");
      }),
    });
    const { promise, steps } = run("lan", d);
    await expect(promise).rejects.toMatchObject({
      step: "secure",
      code: "harden_failed",
    });
    expect(d.pairCode).not.toHaveBeenCalled();
    expect(steps).toContain("secure:failed");
  });

  it("claims over the LAN at the endpoint the pair command reported", async () => {
    const d = deps();
    await expect(run("lan", d).promise).resolves.toMatchObject({
      serverId: "srv-1",
    });
    expect(d.install).toHaveBeenCalledWith(
      expect.objectContaining({ listen: "0.0.0.0:9999" }),
      expect.anything(),
    );
    expect(d.claim).toHaveBeenCalledWith(expect.objectContaining({ serverId: "srv-1" }), {
      endpointOverride: "10.0.0.2:9999",
    });
  });

  it("redeems the pair/direct link the pair command prints, across fingerprint spellings", async () => {
    const directLink = buildDirectPairingDeepLink(
      {
        host: "10.0.0.2",
        port: 9999,
        fingerprint: daemonKeyFingerprintUrlSafe(KEY),
        pairingCode: "ABCD1234",
        serverId: "srv-1",
      },
      "frogg",
    );
    const d = deps({
      pairCode: async () => ({
        source: "pair-code",
        deepLink: directLink,
        host: "10.0.0.2",
        port: 9999,
        // The CLI prints OpenSSH-style; the link carries the daemon spelling.
        fingerprint: FINGERPRINT,
        expiresAt: null,
      }),
    });
    await expect(run("lan", d).promise).resolves.toMatchObject({
      serverId: "srv-1",
      verified: true,
    });
    expect(d.claimPairingLink).toHaveBeenCalledWith(
      expect.objectContaining({
        pairingCode: "ABCD1234",
        host: "10.0.0.2",
        port: 9999,
      }),
    );
    expect(d.claim).not.toHaveBeenCalled();
  });

  it("refuses a pairing code whose fingerprint does not match the offered key", async () => {
    const d = deps({
      pairCode: async () => ({
        source: "pair-code",
        deepLink: LINK,
        host: null,
        port: null,
        fingerprint: "SHA256:forged",
        expiresAt: null,
      }),
    });
    const { promise, steps } = run("lan", d);
    await expect(promise).rejects.toMatchObject({
      step: "pairCode",
      code: "fingerprint_mismatch",
    });
    expect(steps.at(-1)).toBe("pairCode:failed");
    expect(d.claim).not.toHaveBeenCalled();
  });

  it("rejects a tunnel that reaches a different daemon than the SSH session named", async () => {
    const d = deps({
      connectTunnel: async () => ({ serverId: "other", hostname: null }),
    });
    await expect(run("tunnel", d).promise).rejects.toMatchObject({
      step: "pair",
      code: "server_mismatch",
    });
  });

  it("fails a tunnel deploy when no pairing code is available", async () => {
    const d = deps({
      pairCode: async () => Promise.reject(new Error("already claimed")),
    });
    const { promise, steps } = run("tunnel", d);
    await expect(promise).rejects.toMatchObject({
      step: "pairCode",
      code: "pair_code_unavailable",
    });
    expect(steps).toContain("pairCode:failed");
    expect(steps).not.toContain("pair:running");
  });

  it("needs a pairing code for LAN and maps claim failures to actionable codes", async () => {
    await expect(
      run("lan", deps({ pairCode: async () => Promise.reject(new Error("claimed")) })).promise,
    ).rejects.toMatchObject({
      step: "pairCode",
      code: "pair_code_unavailable",
    });
    const unreachable = Object.assign(new Error("no answer"), {
      code: "unreachable",
    });
    await expect(
      run("lan", deps({ claim: async () => Promise.reject(unreachable) })).promise,
    ).rejects.toMatchObject({ step: "pair", code: "unreachable" });
  });

  it("stops on unsupported platforms and SSH failures before installing", async () => {
    const windows = deps({
      probe: async () => ({ ...PROBE, os: "MINGW64_NT" }),
    });
    await expect(run("tunnel", windows).promise).rejects.toMatchObject({
      step: "connect",
      code: "unsupported_platform",
    });
    expect(windows.install).not.toHaveBeenCalled();
    await expect(
      run(
        "tunnel",
        deps({
          probe: async () => Promise.reject(new Error("Permission denied")),
        }),
      ).promise,
    ).rejects.toMatchObject({
      code: "ssh_failed",
      detail: "Permission denied",
    });
  });

  it("reports cancellation during install as cancelled", async () => {
    const controller = new AbortController();
    const d = deps({
      install: async () => {
        controller.abort();
        throw Object.assign(new Error("Cancelled"), { cancelled: true });
      },
    });
    await expect(run("tunnel", d, controller.signal).promise).rejects.toMatchObject({
      step: "install",
      code: "cancelled",
    });
    expect(d.pairCode).not.toHaveBeenCalled();
  });

  it("builds the SSH target from a config alias or manual fields", () => {
    const base = {
      mode: "manual" as const,
      alias: null,
      host: "box.lan",
      user: "alice",
      sshPortText: "2222",
      identityFile: "",
      daemonPortText: "",
      network: "lan" as const,
      defaultDaemonPort: 9999,
    };
    expect(resolveDeployTarget({ ...base, mode: "config", alias: "prod" })).toEqual({
      ok: true,
      target: { host: "prod" },
      daemonPort: 9999,
    });
    expect(resolveDeployTarget({ ...base, identityFile: "~/.ssh/id_deploy" })).toEqual({
      ok: true,
      target: {
        host: "alice@box.lan",
        sshPort: 2222,
        identityFile: "~/.ssh/id_deploy",
      },
      daemonPort: 9999,
    });
    const credentials = {
      password: "pw",
      privateKey: " KEY \n",
      passphrase: "pp",
    };
    expect(resolveDeployTarget({ ...base, credentials })).toEqual({
      ok: true,
      target: {
        host: "alice@box.lan",
        sshPort: 2222,
        sshPassword: "pw",
        privateKey: "KEY",
        privateKeyPassphrase: "pp",
      },
      daemonPort: 9999,
    });
    expect(resolveDeployTarget({ ...base, user: "", credentials })).toEqual({
      ok: false,
      error: "userRequired",
    });
    const errors = [
      [{ mode: "config" as const }, "hostRequired"],
      [{ host: "" }, "hostRequired"],
      [{ host: "-oProxyCommand=x" }, "invalidHost"],
      [{ user: "a b" }, "invalidHost"],
      [{ sshPortText: "70000" }, "invalidSshPort"],
      [{ daemonPortText: "x" }, "invalidDaemonPort"],
      [{ identityFile: "id_rsa" }, "invalidKeyFile"],
    ] as const;
    for (const [override, error] of errors)
      expect(resolveDeployTarget({ ...base, ...override })).toEqual({
        ok: false,
        error,
      });
    // A manual key file now rides the tunnel too, so the saved host reconnects with it.
    expect(
      resolveDeployTarget({
        ...base,
        identityFile: "~/.ssh/k",
        network: "tunnel",
      }),
    ).toMatchObject({ ok: true, target: { identityFile: "~/.ssh/k" } });
  });

  it("chooses the listen address and the re-deploy action", () => {
    expect(deployListenAddress("tunnel", 7000)).toBe("127.0.0.1:7000");
    expect(deployListenAddress("lan", 7000)).toBe("0.0.0.0:7000");
    expect(deployAction(PROBE, "1.0.0")).toBe("deploy");
    expect(deployAction({ hasFrogg: { installed: true, version: "1.0.0" } }, "v1.0.0")).toBe(
      "reinstall",
    );
    expect(deployAction({ hasFrogg: { installed: true, version: "0.9.0" } }, "1.0.0")).toBe(
      "upgrade",
    );
  });
});

describe("deploy to host: ssh password", () => {
  const denied = () =>
    new Error("u@box: Permission denied (publickey,password,keyboard-interactive).");

  it("asks for the password when keys are refused, then uses it for every step", async () => {
    const probe = vi
      .fn<DeployToHostDeps["probe"]>()
      .mockRejectedValueOnce(denied())
      .mockResolvedValueOnce(PROBE);
    const requestSshPassword = vi.fn(async () => "hunter2");
    const d = deps({ probe, requestSshPassword });
    const { promise, steps } = run("tunnel", d);
    await promise;
    expect(requestSshPassword).toHaveBeenCalledWith(
      { host: "u@box", rejected: false },
      expect.any(AbortSignal),
    );
    expect(probe.mock.calls[1][0]).toMatchObject({ sshPassword: "hunter2" });
    expect(vi.mocked(d.install).mock.calls[0][0]).toMatchObject({
      sshPassword: "hunter2",
    });
    expect(steps).toContain("connect:done");
  });

  it("says when a password was refused, and fails as ssh_failed when the user gives up", async () => {
    const probe = vi.fn<DeployToHostDeps["probe"]>().mockRejectedValue(denied());
    const requestSshPassword = vi
      .fn<NonNullable<DeployToHostDeps["requestSshPassword"]>>()
      .mockResolvedValueOnce("wrong")
      .mockResolvedValueOnce(null);
    const d = deps({ probe, requestSshPassword });
    await expect(run("tunnel", d).promise).rejects.toMatchObject({
      step: "connect",
      code: "ssh_failed",
    });
    expect(requestSshPassword.mock.calls[1][0]).toEqual({
      host: "u@box",
      rejected: true,
    });
    expect(d.install).not.toHaveBeenCalled();
  });

  it("does not ask when the server offers no password sign-in", async () => {
    const requestSshPassword = vi.fn();
    await expect(
      run(
        "tunnel",
        deps({
          probe: async () => Promise.reject(new Error("Permission denied (publickey).")),
          requestSshPassword,
        }),
      ).promise,
    ).rejects.toMatchObject({ code: "ssh_failed" });
    expect(requestSshPassword).not.toHaveBeenCalled();
  });
});

describe("deploy to host: refused package download", () => {
  const failure = {
    kind: "download-auth" as const,
    status: 401,
    url: "https://git.example.org/api/v4/projects/7/packages/generic/d/1.0.0/d.tar.gz",
    origin: "https://git.example.org",
    host: "gitlab" as const,
    resource: "bundle" as const,
    bundleUrl: "https://git.example.org/api/v4/projects/7/packages/generic/d/1.0.0/d.tar.gz",
    authSent: false,
    tokenUrl: "https://git.example.org/-/user_settings/personal_access_tokens?scopes=read_api",
    scope: "read_api",
    scheme: "gitlab-token" as const,
    clientTransfer: true,
  };
  const refused = () => new SshDeployJobError("download was refused (HTTP 401)", false, failure);

  it("asks for a token on 401 and retries the install with it", async () => {
    const install = vi
      .fn<DeployToHostDeps["install"]>()
      .mockRejectedValueOnce(refused())
      .mockResolvedValueOnce(undefined);
    const requestDownloadAuth = vi.fn(async () => ({
      auth: { scheme: "gitlab-token" as const, token: "glpat-x" },
      transfer: "host" as const,
    }));
    const { promise, steps } = run("tunnel", deps({ install, requestDownloadAuth }));
    await promise;
    expect(requestDownloadAuth).toHaveBeenCalledWith(failure, expect.any(AbortSignal));
    expect(install).toHaveBeenCalledTimes(2);
    expect(install.mock.calls[0][0]).not.toHaveProperty("downloadAuth");
    expect(install.mock.calls[1][0]).toMatchObject({
      downloadAuth: { scheme: "gitlab-token", token: "glpat-x" },
      downloadAuthOrigin: "https://git.example.org",
    });
    expect(install.mock.calls[1][0]).not.toHaveProperty("transfer");
    expect(steps).toContain("install:done");
  });

  it("retries as a client download and upload when chosen", async () => {
    const install = vi
      .fn<DeployToHostDeps["install"]>()
      .mockRejectedValueOnce(refused())
      .mockResolvedValueOnce(undefined);
    const { promise } = run(
      "tunnel",
      deps({
        install,
        requestDownloadAuth: async () => ({ transfer: "client" }),
      }),
    );
    await promise;
    expect(install.mock.calls[1][0]).toMatchObject({
      transfer: "client",
      bundleUrl: failure.url,
    });
  });

  it("fails with a specific code when the user gives up, and keeps asking while refused", async () => {
    const install = vi.fn<DeployToHostDeps["install"]>().mockRejectedValue(refused());
    const requestDownloadAuth = vi
      .fn<NonNullable<DeployToHostDeps["requestDownloadAuth"]>>()
      .mockResolvedValueOnce({
        auth: { scheme: "bearer", token: "wrong" },
        transfer: "host",
      })
      .mockResolvedValueOnce(null);
    const { promise, steps } = run("tunnel", deps({ install, requestDownloadAuth }));
    await expect(promise).rejects.toMatchObject({
      code: "download_auth_required",
      step: "install",
    });
    expect(requestDownloadAuth).toHaveBeenCalledTimes(2);
    expect(steps).toContain("install:failed");
  });

  it("keeps the old install_failed for other installer errors", async () => {
    const install = vi.fn(async () => {
      throw new SshDeployJobError("tar: broken", false);
    });
    const requestDownloadAuth = vi.fn();
    await expect(
      run("tunnel", deps({ install, requestDownloadAuth })).promise,
    ).rejects.toMatchObject({ code: "install_failed" });
    expect(requestDownloadAuth).not.toHaveBeenCalled();
  });
});

describe("download auth session", () => {
  const base = {
    kind: "download-auth" as const,
    status: 401,
    url: "https://reg.example/releases",
    origin: "https://reg.example",
    host: "gitlab" as const,
    resource: "api" as const,
    bundleUrl: null,
    authSent: false,
    tokenUrl: null,
    scope: null,
    scheme: "gitlab-token" as const,
    clientTransfer: false,
  };
  it("retries client downloads with the package URL, never the refused API URL", async () => {
    const { downloadAuthRetryInput } = await import("./download-auth-session");
    expect(downloadAuthRetryInput(base, { transfer: "client" })).toEqual({});
    expect(
      downloadAuthRetryInput(
        {
          ...base,
          resource: "checksum",
          bundleUrl: "https://reg.example/d.tgz",
        },
        { transfer: "client" },
      ),
    ).toEqual({ transfer: "client", bundleUrl: "https://reg.example/d.tgz" });
  });
  it("tries a remembered credential once, and forgets it once refused", async () => {
    const { rememberDownloadAuth, rememberedDownloadAuth, forgetDownloadAuth } =
      await import("./download-auth-session");
    forgetDownloadAuth();
    const answer = {
      auth: { scheme: "gitlab-token" as const, token: "t" },
      transfer: "host" as const,
    };
    rememberDownloadAuth(base, answer);
    const tried = new Set<string>();
    expect(rememberedDownloadAuth(base, tried)).toEqual(answer);
    expect(rememberedDownloadAuth(base, tried)).toBeNull();
    expect(rememberedDownloadAuth({ ...base, authSent: true }, new Set())).toBeNull();
    expect(rememberedDownloadAuth(base, new Set())).toBeNull();
  });
});
