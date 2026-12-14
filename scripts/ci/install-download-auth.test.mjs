import assert from "node:assert/strict";
import { test } from "node:test";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

const repo = path.resolve(import.meta.dirname, "../..");
const script = readFileSync(path.join(repo, ".generated/branding/scripts/install.sh"), "utf8");
const prefix = script.match(/^BRAND_ENV_PREFIX='([^']+)'$/m)[1];

function listen(handler) {
  return new Promise((resolve) => {
    const server = createServer(handler);
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

function run(env) {
  return new Promise((resolve) => {
    const child = spawn("bash", ["-s"], {
      env: { PATH: process.env.PATH, HOME: env.HOME, ...env },
      stdio: ["pipe", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => (stdout += chunk));
    child.stderr.on("data", (chunk) => (stderr += chunk));
    child.on("close", (code) => resolve({ code, stdout, stderr }));
    child.stdin.end(script);
  });
}

test(
  "a refused bundle download prints the auth marker; a header file gets it through, origin only",
  { skip: process.platform === "win32" },
  async () => {
    const scratch = mkdtempSync(path.join(os.tmpdir(), "install-auth-"));
    const seen = [];
    const storage = await listen((request, response) => {
      seen.push({
        where: "storage",
        token: request.headers["private-token"] ?? null,
      });
      response.end(request.url.endsWith(".sha256") ? `${"0".repeat(64)}  bundle\n` : "bundle");
    });
    const storageUrl = `http://127.0.0.1:${storage.address().port}`;
    const registry = await listen((request, response) => {
      const token = request.headers["private-token"] ?? null;
      seen.push({ where: "registry", token });
      if (token !== "s3cret") {
        response.statusCode = 401;
        response.end("401 Unauthorized");
        return;
      }
      response.statusCode = 302;
      response.setHeader("location", `${storageUrl}${request.url}`);
      response.end();
    });
    const origin = `http://127.0.0.1:${registry.address().port}`;
    const url = `${origin}/packages/1.0.0/daemon-1.0.0-linux-x64.tar.gz`;
    try {
      const base = {
        HOME: scratch,
        [`${prefix}_INSTALL_DIR`]: path.join(scratch, "install"),
        [`${prefix}_BIN_DIR`]: path.join(scratch, "bin"),
        [`${prefix}_NO_SERVICE`]: "1",
        [`${prefix}_BUNDLE_URL`]: url,
        // Stock Frogg reads FROGG_* directly.
        FROGG_INSTALL_DIR: path.join(scratch, "install"),
        FROGG_BIN_DIR: path.join(scratch, "bin"),
        FROGG_NO_SERVICE: "1",
        FROGG_BUNDLE_URL: url,
      };
      const refused = await run(base);
      assert.notEqual(refused.code, 0);
      const marker = refused.stderr
        .split("\n")
        .find((line) => line.startsWith("FROGG_DOWNLOAD_AUTH_REQUIRED "));
      assert.ok(marker, refused.stderr);
      assert.deepEqual(JSON.parse(marker.slice("FROGG_DOWNLOAD_AUTH_REQUIRED ".length)), {
        status: 401,
        url,
        kind: "bundle",
        bundleUrl: url,
        authSent: false,
      });
      assert.match(refused.stderr, /refused \(HTTP 401\)/u);
      assert.doesNotMatch(refused.stderr, /curl: \(22\)/u);

      seen.length = 0;
      const headers = path.join(scratch, "headers");
      writeFileSync(headers, "PRIVATE-TOKEN: s3cret\n", { mode: 0o600 });
      const auth = {
        [`${prefix}_DOWNLOAD_HEADER_FILE`]: headers,
        [`${prefix}_DOWNLOAD_AUTH_ORIGIN`]: origin,
        FROGG_DOWNLOAD_HEADER_FILE: headers,
        FROGG_DOWNLOAD_AUTH_ORIGIN: origin,
      };
      const accepted = await run({ ...base, ...auth });
      // Past the download: the fake bundle fails its checksum, which proves the bytes arrived.
      assert.match(accepted.stderr, /checksum mismatch/u);
      assert.doesNotMatch(accepted.stderr, /FROGG_DOWNLOAD_AUTH_REQUIRED/u);
      assert.ok(seen.some((entry) => entry.where === "registry" && entry.token === "s3cret"));
      // The redirect target never sees the token.
      assert.ok(seen.some((entry) => entry.where === "storage"));
      assert.ok(seen.filter((entry) => entry.where === "storage").every((entry) => !entry.token));
      assert.ok(!(accepted.stdout + accepted.stderr).includes("s3cret"));
      // The header file is gone once the installer exits.
      assert.equal(existsSync(headers), false);
    } finally {
      registry.close();
      storage.close();
      rmSync(scratch, { recursive: true, force: true });
    }
  },
);
