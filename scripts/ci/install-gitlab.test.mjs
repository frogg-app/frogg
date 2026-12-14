// deploy/install.sh against a GitLab distribution: releases API lookup per channel, generic
// package downloads, SHA256SUMS fallback when a bundle has no .sha256 sidecar, and the read
// token kept on the GitLab origin.
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { promisify } from "node:util";
import assert from "node:assert/strict";
import { execFile, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";

const source = readFileSync(path.resolve("deploy/install.sh"), "utf8");
const platform = process.platform === "darwin" ? "darwin" : "linux";
const arch = process.arch === "arm64" ? "arm64" : "x64";

function bundle(home, version) {
  const root = path.join(home, `bundle-${version}`);
  const dir = path.join(root, "bundle");
  mkdirSync(path.join(dir, "bin"), { recursive: true });
  writeFileSync(path.join(dir, "bin", "frogg"), "#!/bin/sh\necho cli\n", { mode: 0o755 });
  writeFileSync(
    path.join(dir, "manifest.json"),
    JSON.stringify({
      version,
      platform,
      arch: process.arch,
      brand: { id: "frogg", applicationId: "app.frogg.frogg" },
    }),
  );
  mkdirSync(path.join(dir, "node/bin"), { recursive: true });
  symlinkSync(process.execPath, path.join(dir, "node/bin/node"));
  const archive = path.join(root, "bundle.tar.gz");
  execFileSync("tar", ["-czf", archive, "-C", root, "bundle"]);
  return readFileSync(archive);
}

async function gitlab(t, home, { sidecar }) {
  const seen = [];
  const files = new Map();
  for (const version of ["1.0.0-acme.2", "1.1.0-beta.3"]) {
    const name = `frogg-daemon-${version.replace(/-acme\.\d+$/, "")}-${platform}-${arch}.tar.gz`;
    const data = bundle(home, version);
    const sha = createHash("sha256").update(data).digest("hex");
    const pkg = version.includes("beta") ? "frogg-beta" : "frogg";
    files.set(`/pkg/${pkg}/${version}/${name}`, data);
    if (sidecar) files.set(`/pkg/${pkg}/${version}/${name}.sha256`, `${sha}  ${name}\n`);
    files.set(`/pkg/${pkg}/${version}/SHA256SUMS`, `${"0".repeat(64)}  other\n${sha}  ${name}\n`);
  }
  const server = createServer((request, response) => {
    seen.push({ url: request.url, token: request.headers["private-token"] ?? null });
    if (request.url.startsWith("/api/v4/projects/a%2Fb/releases?")) {
      response.setHeader("content-type", "application/json");
      response.end(
        JSON.stringify([
          { tag_name: "v1.1.0-beta.3", assets: { links: [] } },
          { tag_name: "v1.0.1-RC.1", assets: { links: [] } },
          { tag_name: "v1.0.0-acme.2", assets: { links: [] } },
          { tag_name: "v1.0.0-acme.1", assets: { links: [] } },
          { tag_name: "v1.0.0", assets: { links: [] } },
        ]),
      );
      return;
    }
    const body = files.get(request.url);
    response.statusCode = body ? 200 : 404;
    response.end(body ?? "missing");
  });
  await promisify(server.listen.bind(server))(0, "127.0.0.1");
  t.after(() => server.close());
  return { port: server.address().port, seen };
}

function script(port, channel) {
  const base = `http://127.0.0.1:${port}`;
  return source
    .replace("BRAND_LEGACY='true'", "BRAND_LEGACY='false'")
    .replace("BRAND_CHANNEL='stable'", `BRAND_CHANNEL='${channel}'`)
    .replace(/BRAND_RELEASE_BASE='[^']*'/, `BRAND_RELEASE_BASE='${base}/a/b/-/releases'`)
    .replace(/BRAND_RELEASE_PROVIDER='[^']*'/, "BRAND_RELEASE_PROVIDER='gitlab'")
    .replace(
      /BRAND_RELEASES_API='[^']*'/,
      `BRAND_RELEASES_API='${base}/api/v4/projects/a%2Fb/releases'`,
    )
    .replace(
      /BRAND_PACKAGE_BASE='[^']*'/,
      `BRAND_PACKAGE_BASE='${base}/pkg/${channel === "beta" ? "frogg-beta" : "frogg"}'`,
    );
}

for (const [channel, sidecar, expected] of [
  ["stable", true, "1.0.0-acme.2"],
  ["beta", false, "1.1.0-beta.3"],
]) {
  test(`GitLab ${channel} install resolves ${expected} and verifies the bundle`, async (t) => {
    const home = mkdtempSync(path.join(tmpdir(), "frogg-gitlab-install-"));
    t.after(() => rmSync(home, { recursive: true, force: true }));
    const { port, seen } = await gitlab(t, home, { sidecar });
    const file = path.join(home, "install.sh");
    writeFileSync(file, script(port, channel));
    const { stdout } = await promisify(execFile)("bash", [file], {
      env: {
        HOME: home,
        PATH: "/usr/bin:/bin",
        SHELL: "/bin/bash",
        FROGG_INSTALL_DIR: path.join(home, "install"),
        FROGG_BIN_DIR: path.join(home, "bin"),
        FROGG_NO_SERVICE: "1",
        FROGG_NO_MODIFY_PATH: "1",
        FROGG_RELEASES_TOKEN: "glpat-read",
      },
    });
    assert.match(stdout, /checksum verified/);
    const manifest = JSON.parse(
      readFileSync(path.join(home, "install", "current", "manifest.json"), "utf8"),
    );
    assert.equal(manifest.version, expected);
    assert.equal(seen[0].token, "glpat-read");
    assert.ok(seen.every((entry) => entry.token === "glpat-read"));
    if (!sidecar) assert.ok(seen.some((entry) => entry.url.endsWith("/SHA256SUMS")));
  });
}
