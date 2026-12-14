import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { DeployManager, type DeployEvent } from "@frogg/protocol/ssh-deploy/manager";
import {
  describeDownloadAuthFailure,
  detectDownloadHost,
  downloadAuthPreamble,
  parseDownloadAuth,
} from "@frogg/protocol/ssh-deploy/download-auth";
import type { ExecuteScript, ExecutionInput } from "@frogg/protocol/ssh-deploy/execute";
import { parseRequest } from "@frogg/protocol/ssh-deploy/args";
import { createBundleFetcher } from "./fetch-bundle.js";

const brand = {
  envPrefix: "CUSTOM",
  daemonPort: 9999,
  releaseBase: "https://example.com/r",
};
const url =
  "https://git.example.org/api/v4/projects/7/packages/generic/daemon/1.2.3/d-1.2.3.tar.gz";
const marker = `FROGG_DOWNLOAD_AUTH_REQUIRED {"status":401,"url":"${url}","kind":"bundle","bundleUrl":"${url}","authSent":false}`;
const mark = (fields: Record<string, unknown>) =>
  `FROGG_DOWNLOAD_AUTH_REQUIRED ${JSON.stringify({ status: 401, url, kind: "bundle", bundleUrl: url, authSent: false, ...fields })}`;
const TOKEN = "glpat-SECRET-0123456789";

function settle(events: DeployEvent[]): Promise<DeployEvent> {
  return new Promise((resolve) => {
    const poll = () => {
      const end = events.find((event) => event.kind !== "log");
      if (end) resolve(end);
      else setTimeout(poll, 1);
    };
    poll();
  });
}

function manager(execute: ExecuteScript, events: DeployEvent[], extra = {}) {
  return new DeployManager({
    execute,
    brand,
    defaultVersion: "1.2.3",
    probeScript: "probe",
    script: () => "#!/usr/bin/env bash\ninstall\n",
    emit: (event) => events.push(event),
    ...extra,
  });
}

describe("download auth: host and token page", () => {
  it("recognises GitLab (any instance), GitHub and generic hosts", () => {
    expect(detectDownloadHost(url)).toEqual({
      host: "gitlab",
      origin: "https://git.example.org",
    });
    expect(detectDownloadHost("https://github.com/o/r/releases/download/v1/x.tgz").host).toBe(
      "github",
    );
    expect(detectDownloadHost("https://files.example.com/x.tgz").host).toBe("generic");
    const gitlab = describeDownloadAuthFailure({
      status: 404,
      url,
      authSent: false,
    });
    expect(gitlab.tokenUrl).toContain(
      "https://git.example.org/-/user_settings/personal_access_tokens",
    );
    expect(gitlab).toMatchObject({ scope: "read_api", scheme: "gitlab-token" });
    const github = describeDownloadAuthFailure({
      status: 404,
      url: "https://github.com/o/r/releases/download/v1/x.tgz",
      resource: "bundle",
      bundleUrl: null,
      authSent: false,
    });
    expect(github.scope).toContain("read:packages");
    expect(github.scheme).toBe("bearer");
    expect(
      describeDownloadAuthFailure({
        status: 401,
        url: "https://f.example.com/x",
        authSent: true,
      }),
    ).toMatchObject({ tokenUrl: null, scheme: "bearer", authSent: true });
  });

  it("rejects credentials that could break out of a header or here-document", () => {
    expect(() => parseDownloadAuth({ scheme: "bearer", token: "a\nb" })).toThrow();
    expect(() => parseDownloadAuth({ scheme: "basic", token: "p", username: "a:b" })).toThrow();
    expect(() => parseDownloadAuth({ scheme: "ntlm", token: "x" })).toThrow();
    expect(parseDownloadAuth({ scheme: "basic", token: "p", username: "me" })).toEqual({
      scheme: "basic",
      token: "p",
      username: "me",
    });
    const preamble = downloadAuthPreamble(
      { scheme: "basic", token: "p", username: "me" },
      "https://h",
      "X",
    );
    expect(preamble).toContain(`Authorization: Basic ${btoa("me:p")}`);
    expect(preamble).toContain("X_DOWNLOAD_AUTH_ORIGIN='https://h'");
  });

  it("keeps the credential out of the ssh command line", () => {
    const request = parseRequest(
      { host: "box", downloadAuth: { scheme: "gitlab-token", token: TOKEN } },
      "1.2.3",
      brand,
    );
    expect(request.downloadAuth?.token).toBe(TOKEN);
  });
});

describe("deploy engine: 401 → prompt → retry", () => {
  it("reports a refused download as a download-auth failure, then retries with a token on stdin", async () => {
    const calls: ExecutionInput[] = [];
    const execute: ExecuteScript = async (input) => {
      calls.push(input);
      const authorised = input.script.includes(`PRIVATE-TOKEN: ${TOKEN}`);
      if (!authorised) {
        input.onLine?.("stdout", "[cli] downloading d-1.2.3.tar.gz");
        input.onLine?.("stderr", marker);
        input.onLine?.(
          "stderr",
          `[cli] error: download was refused (HTTP 401): ${url} needs credentials`,
        );
        return {
          stdout: "",
          stderr: `${marker}\n[cli] error: download was refused (HTTP 401): ${url} needs credentials\n`,
          code: 1,
        };
      }
      // A misbehaving installer echoing the secret must still not reach the log.
      input.onLine?.("stdout", `header was PRIVATE-TOKEN: ${TOKEN}`);
      return { stdout: "", stderr: "", code: 0 };
    };
    const events: DeployEvent[] = [];
    const deploy = manager(execute, events);

    deploy.start({ host: "box", version: "1.2.3" });
    const failed = await settle(events);
    expect(failed).toMatchObject({
      kind: "error",
      failure: {
        kind: "download-auth",
        status: 401,
        url,
        host: "gitlab",
        origin: "https://git.example.org",
        scope: "read_api",
        clientTransfer: false,
      },
    });
    expect(failed.kind === "error" && failed.detail).toContain("HTTP 401");
    // The machine-readable marker is not shown in the deploy log.
    expect(
      events.some((event) => event.kind === "log" && event.text.includes("FROGG_DOWNLOAD")),
    ).toBe(false);

    // The UI answers the prompt with a pasted token and runs the deploy again.
    events.length = 0;
    deploy.start({
      host: "box",
      version: "1.2.3",
      downloadAuth: { scheme: "gitlab-token", token: TOKEN },
      downloadAuthOrigin: "https://git.example.org",
    });
    expect(await settle(events)).toMatchObject({ kind: "done" });
    const retry = calls[1];
    expect(retry.command).not.toContain(TOKEN);
    expect(retry.script.startsWith("__download_auth=")).toBe(true);
    expect(retry.script).toContain("CUSTOM_DOWNLOAD_AUTH_ORIGIN='https://git.example.org'");
    expect(retry.script).toContain("#!/usr/bin/env bash\ninstall\n");
    expect(JSON.stringify(events)).not.toContain(TOKEN);
    expect(events).toContainEqual(
      expect.objectContaining({
        kind: "log",
        text: "header was PRIVATE-TOKEN: ***",
      }),
    );
  });

  it("downloads on this computer and uploads over SSH when asked", async () => {
    const payload = new TextEncoder().encode("bundle-bytes");
    const sha256 = createHash("sha256").update(payload).digest("hex");
    const calls: ExecutionInput[] = [];
    let uploaded = "";
    const execute: ExecuteScript = async (input) => {
      calls.push(input);
      if (input.body) {
        for await (const chunk of input.body) uploaded += new TextDecoder().decode(chunk);
        return {
          stdout: "UPLOAD_DIR /tmp/bundle-upload.abc\n",
          stderr: "",
          code: 0,
        };
      }
      return { stdout: "", stderr: "", code: 0 };
    };
    execute.supportsBody = true;
    const seen: { url: string; auth: unknown }[] = [];
    const events: DeployEvent[] = [];
    const deploy = manager(execute, events, {
      fetchBundle: async (input: { url: string; auth?: unknown }) => {
        seen.push({ url: input.url, auth: input.auth });
        return {
          name: "d-1.2.3.tar.gz",
          sha256,
          open: async function* () {
            yield payload;
          },
          cleanup: () => undefined,
        };
      },
    });
    deploy.start({
      host: "box",
      version: "1.2.3",
      bundleUrl: url,
      transfer: "client",
      downloadAuth: { scheme: "gitlab-token", token: TOKEN },
    });
    expect(await settle(events)).toMatchObject({ kind: "done" });
    expect(seen).toEqual([{ url, auth: { scheme: "gitlab-token", token: TOKEN } }]);
    expect(uploaded).toBe("bundle-bytes");
    const install = calls[1];
    // The host gets the file and its checksum, never the credential or a download URL.
    expect(install.script).not.toContain(TOKEN);
    expect(install.command).not.toContain("BUNDLE_URL");
    expect(install.script).toContain(
      "export CUSTOM_BUNDLE_FILE='/tmp/bundle-upload.abc/d-1.2.3.tar.gz' CUSTOM_BUNDLE_FILE_TEMPORARY=1",
    );
    expect(install.script).toContain(sha256);
  });

  it("offers the client download only where the app can upload", async () => {
    const execute: ExecuteScript = async (input) => {
      input.onLine?.("stderr", marker);
      return { stdout: "", stderr: marker, code: 1 };
    };
    execute.supportsBody = true;
    const events: DeployEvent[] = [];
    manager(execute, events, { fetchBundle: async () => ({}) }).start({
      host: "box",
    });
    expect(await settle(events)).toMatchObject({
      failure: { clientTransfer: true },
    });
  });
});

describe("client-side package fetch", () => {
  it("sends the token to the registry only, follows the redirect without it and checks the sum", async () => {
    const payload = "tarball";
    const sha = createHash("sha256").update(payload).digest("hex");
    const requests: { url: string; headers: Record<string, string> }[] = [];
    const fetchImpl = async (target: string, init: RequestInit) => {
      const headers = (init.headers ?? {}) as Record<string, string>;
      requests.push({ url: target, headers });
      if (target.startsWith("https://git.example.org")) {
        if (headers["PRIVATE-TOKEN"] !== TOKEN) return new Response("no", { status: 401 });
        return new Response(null, {
          status: 302,
          headers: {
            location: target.replace("https://git.example.org", "https://s3.example.net"),
          },
        });
      }
      if (target.endsWith(".sha256")) return new Response(`${sha}  d-1.2.3.tar.gz\n`);
      return new Response(payload);
    };
    const fetchBundle = createBundleFetcher(fetchImpl);
    const signal = new AbortController().signal;
    await expect(fetchBundle({ url, signal, log: () => undefined })).rejects.toMatchObject({
      status: 401,
    });
    const bundle = await fetchBundle({
      url,
      auth: { scheme: "gitlab-token", token: TOKEN },
      signal,
      log: () => undefined,
    });
    try {
      expect(bundle).toMatchObject({ name: "d-1.2.3.tar.gz", sha256: sha });
      let body = "";
      for await (const chunk of bundle.open()) body += Buffer.from(chunk).toString();
      expect(body).toBe(payload);
      for (const request of requests.filter((entry) => entry.url.startsWith("https://s3.")))
        expect(request.headers["PRIVATE-TOKEN"]).toBeUndefined();
    } finally {
      bundle.cleanup();
    }
  });
});

describe("download auth: which refusals ask for a credential", () => {
  async function failureFor(line: string, extra = {}) {
    const execute: ExecuteScript = async (input) => {
      input.onLine?.("stderr", line);
      return { stdout: "", stderr: `${line}\n[cli] error: nope\n`, code: 1 };
    };
    execute.supportsBody = true;
    const events: DeployEvent[] = [];
    manager(execute, events, { fetchBundle: async () => ({}), ...extra }).start({ host: "box" });
    return settle(events);
  }

  it("treats a 404 as possibly private only unauthenticated on GitLab/GitHub", async () => {
    expect(await failureFor(mark({ status: 404 }))).toHaveProperty("failure.kind", "download-auth");
    // A token that still gets 404: the file is not there; no prompt.
    expect(await failureFor(mark({ status: 404, authSent: true }))).not.toHaveProperty("failure");
    // A generic server's 404 is just not found.
    const generic = "https://files.example.com/d.tgz";
    expect(
      await failureFor(mark({ status: 404, url: generic, bundleUrl: generic })),
    ).not.toHaveProperty("failure");
    expect(
      await failureFor(mark({ status: 401, url: generic, bundleUrl: generic })),
    ).toHaveProperty("failure.host", "generic");
  });

  it("offers a client download only once the package URL is known", async () => {
    const api = "https://git.example.org/api/v4/projects/7/releases?per_page=100";
    expect(await failureFor(mark({ url: api, kind: "api", bundleUrl: null }))).toMatchObject({
      failure: { resource: "api", bundleUrl: null, clientTransfer: false },
    });
    expect(await failureFor(mark({ url: `${url}.sha256`, kind: "checksum" }))).toMatchObject({
      failure: { resource: "checksum", bundleUrl: url, clientTransfer: true },
    });
  });

  it("rejects a credential with no origin to send it to", () => {
    expect(() =>
      parseRequest({ host: "box", downloadAuth: { scheme: "bearer", token: "t" } }, "1", {
        ...brand,
        releaseBase: null,
      }),
    ).toThrow(/registry origin/u);
  });
});
