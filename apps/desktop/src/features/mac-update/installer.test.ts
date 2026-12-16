import { execFileSync, spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync } from "node:fs";
import { rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { appBundlePath, INSTALL_SCRIPT, MacUpdateInstaller } from "./installer.js";
import { macUpdateStatement } from "./signature.js";

const keys = generateKeyPairSync("ed25519");
const rawPublicKey = keys.publicKey.export({ format: "der", type: "spki" }).subarray(12);
const publicKey = Buffer.from(
  `untrusted comment: test\n${Buffer.concat([Buffer.from("Ed"), Buffer.alloc(8), rawPublicKey]).toString("base64")}\n`,
).toString("base64");

let root: string;
beforeEach(() => {
  root = mkdtempSync(path.join(os.tmpdir(), "mac-update-"));
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

function bundle(directory: string, version: string): string {
  const app = path.join(directory, "My App.app");
  mkdirSync(path.join(app, "Contents/MacOS"), { recursive: true });
  writeFileSync(path.join(app, "Contents/MacOS/app"), version);
  return app;
}
const versionOf = (app: string) => readFileSync(path.join(app, "Contents/MacOS/app"), "utf8");

// The app never runs from a POSIX bundle on Windows, and the script needs /bin/sh.
describe.skipIf(process.platform === "win32")("mac update", () => {
  function setup(input: { signedVersion?: string; signed?: boolean } = {}) {
    const applications = path.join(root, "Applications");
    const app = bundle(applications, "old");
    const archive = path.join(root, "update.zip");
    writeFileSync(archive, "archive bytes");
    const sha512 = createHash("sha512").update("archive bytes").digest("base64");
    const url = "app-2.0.0-mac-arm64.zip";
    const signature = sign(
      null,
      macUpdateStatement({
        applicationId: "app.test",
        version: input.signedVersion ?? "2.0.0",
        file: url,
        sha512,
      }),
      keys.privateKey,
    ).toString("base64");
    let extractions = 0;
    const installer = new MacUpdateInstaller({
      executable: path.join(app, "Contents/MacOS/app"),
      stagingDirectory: path.join(root, "staged"),
      applicationId: "app.test",
      name: "My App",
      publicKey,
      extract: async (_archive, destination) => {
        extractions += 1;
        bundle(destination, "new");
      },
    });
    const files = [{ url, sha512, ...(input.signed === false ? {} : { signature }) }];
    return {
      app,
      applications,
      archive,
      installer,
      download: { version: "2.0.0", archive, files },
      extractions: () => extractions,
    };
  }

  it("stages a signed update once", async () => {
    const test = setup();
    const staged = await test.installer.prepare(test.download);
    expect(versionOf(staged)).toBe("new");
    await test.installer.prepare(test.download);
    expect(test.extractions()).toBe(1);
    expect(versionOf(test.app)).toBe("old");
  });

  it("refuses unsigned, re-versioned and altered updates before unpacking", async () => {
    const unsigned = setup({ signed: false });
    await expect(unsigned.installer.prepare(unsigned.download)).rejects.toThrow(/not signed/);
    const replayed = setup({ signedVersion: "1.0.0" });
    await expect(replayed.installer.prepare(replayed.download)).rejects.toThrow(/not valid/);
    const altered = setup();
    writeFileSync(altered.archive, "other bytes");
    await expect(altered.installer.prepare(altered.download)).rejects.toThrow(/does not match/);
    expect(unsigned.extractions() + replayed.extractions() + altered.extractions()).toBe(0);
    // A failure is not remembered: the next download can succeed.
    writeFileSync(altered.archive, "archive bytes");
    await expect(altered.installer.prepare(altered.download)).resolves.toContain("My App.app");
  });

  it("asks for a move out of the disk image", async () => {
    const test = setup();
    const installer = new MacUpdateInstaller({
      executable: "/Volumes/My App/My App.app/Contents/MacOS/app",
      stagingDirectory: path.join(root, "staged"),
      applicationId: "app.test",
      name: "My App",
      publicKey,
    });
    await expect(installer.prepare(test.download)).rejects.toThrow(/Applications folder/);
    expect(() => appBundlePath("/usr/lib/app/bin/app")).toThrow(/app bundle/);
  });

  function runScript(input: { pid: number; app: string; staged: string; relaunch: boolean }) {
    const opened = path.join(root, "opened");
    const open = path.join(root, "open");
    writeFileSync(open, `#!/bin/sh\nprintf %s "$1" > '${opened}'\n`);
    chmodSync(open, 0o755);
    const args = [String(input.pid), input.app, input.staged, input.relaunch ? "1" : "0"];
    const result = spawnSync("/bin/sh", ["-c", INSTALL_SCRIPT, "install-update", ...args], {
      encoding: "utf8",
      env: { ...process.env, OPEN_COMMAND: open },
    });
    return { ...result, opened: existsSync(opened) ? readFileSync(opened, "utf8") : null };
  }

  it("waits for the app to exit, swaps the bundle and reopens it", () => {
    const test = setup();
    const staged = bundle(path.join(root, "staged"), "new");
    // Orphaned through a shell so that the exited process is reaped, as the real app is.
    const pid = Number(
      execFileSync("/bin/sh", ["-c", "sleep 1 >/dev/null 2>&1 & echo $!"], { encoding: "utf8" }),
    );
    const started = Date.now();
    const result = runScript({ pid, app: test.app, staged, relaunch: true });
    expect(result.status).toBe(0);
    expect(Date.now() - started).toBeGreaterThan(700);
    expect(versionOf(test.app)).toBe("new");
    expect(result.opened).toBe(test.app);
    expect(readdirSync(test.applications)).toEqual(["My App.app"]);
  });

  it("leaves the app closed after an update on quit", () => {
    const test = setup();
    const staged = bundle(path.join(root, "staged"), "new");
    const result = runScript({ pid: 2 ** 22 + 1, app: test.app, staged, relaunch: false });
    expect(versionOf(test.app)).toBe("new");
    expect(result.opened).toBeNull();
  });

  it("puts the old app back when the new one cannot be moved in", () => {
    const test = setup();
    const staged = bundle(path.join(root, "staged"), "new");
    const bin = path.join(root, "bin");
    mkdirSync(bin);
    writeFileSync(
      path.join(bin, "mv"),
      '#!/bin/sh\ncase "$1" in *.update) exit 1;; esac\nexec /bin/mv "$@"\n',
    );
    chmodSync(path.join(bin, "mv"), 0o755);
    const previousPath = process.env.PATH;
    process.env.PATH = `${bin}:${previousPath}`;
    try {
      const result = runScript({ pid: 2 ** 22 + 1, app: test.app, staged, relaunch: true });
      expect(result.status).toBe(1);
      expect(result.opened).toBe(test.app);
    } finally {
      process.env.PATH = previousPath;
    }
    expect(versionOf(test.app)).toBe("old");
    expect(readdirSync(test.applications)).toEqual(["My App.app"]);
  });

  it.runIf(process.platform === "darwin")("unpacks with ditto and installs on macOS", async () => {
    const test = setup();
    const source = bundle(path.join(root, "source"), "new");
    rmSync(test.archive);
    execFileSync("/usr/bin/ditto", ["-c", "-k", "--keepParent", source, test.archive]);
    const sha512 = createHash("sha512").update(readFileSync(test.archive)).digest("base64");
    const url = "app-2.0.0-mac-arm64.zip";
    const statement = macUpdateStatement({
      applicationId: "app.test",
      version: "2.0.0",
      file: url,
      sha512,
    });
    const installer = new MacUpdateInstaller({
      executable: path.join(test.app, "Contents/MacOS/app"),
      stagingDirectory: path.join(root, "staged"),
      applicationId: "app.test",
      name: "My App",
      publicKey,
    });
    const signature = sign(null, statement, keys.privateKey).toString("base64");
    const staged = await installer.prepare({
      version: "2.0.0",
      archive: test.archive,
      files: [{ url, sha512, signature }],
    });
    const result = runScript({ pid: 2 ** 22 + 1, app: test.app, staged, relaunch: true });
    expect(result.status).toBe(0);
    expect(versionOf(test.app)).toBe("new");
  });
});
