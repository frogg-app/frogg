import { execFileSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
  PROVIDER_ACCOUNT_CAPABILITIES,
  type ProviderAccount,
} from "@frogg/protocol/provider-accounts";
import { syncProviderAccountAliases } from "./provider-account-aliases.js";

function account(provider: string, name: string, configDir: string, id = name): ProviderAccount {
  return { id, provider, name, configDir, linkedFolders: [], createdAt: "2026-01-01T00:00:00Z" };
}

describe("syncProviderAccountAliases", () => {
  let root: string;
  let froggHome: string;
  let homeDir: string;
  let binDir: string;

  beforeEach(() => {
    root = mkdtempSync(path.join(os.tmpdir(), "frogg-aliases-"));
    froggHome = path.join(root, "frogg");
    homeDir = path.join(root, "home");
    binDir = path.join(homeDir, ".local", "bin");
    mkdirSync(froggHome);
    mkdirSync(homeDir);
  });
  afterEach(() => rmSync(root, { recursive: true, force: true }));

  function sync(
    accounts: ProviderAccount[],
    platform: NodeJS.Platform = "linux",
    home = froggHome,
  ) {
    return syncProviderAccountAliases({
      froggHome: home,
      homeDir,
      accounts,
      platform,
      capabilities: PROVIDER_ACCOUNT_CAPABILITIES.map((c) =>
        Object.assign({}, c, { enabled: c.provider !== "pi" }),
      ),
    });
  }
  const read = (name: string) => readFileSync(path.join(binDir, name), "utf8");

  // The same bytes are asserted in apps/daemon-rs/src/agents/account_aliases_tests.rs.
  it("writes one command per named account and provider", () => {
    const warnings = sync([
      account("claude", "Steve 2", "/h/.claude-it's"),
      account("codex", "steve", "/h/.codex-steve"),
      account("codex", "Main", "/h/.codex", "default:codex"),
      account("claude", "default", "/h/.claude", "default:claude"),
      account("gemini", "g", "/h/.gemini-g"),
      account("pi", "off", "/h/.pi-off"),
    ]);
    expect(warnings).toEqual([]);
    expect(readdirSync(binDir).sort()).toEqual([
      "claude-steve-2",
      "codex-main",
      "codex-steve",
      "gemini-g",
    ]);
    const head = `#!/bin/sh\n# Frogg account alias, managed by ${froggHome}\n`;
    expect(read("claude-steve-2")).toBe(
      `${head}export CLAUDE_CONFIG_DIR='/h/.claude-it'\\''s'\nexec 'claude' "$@"\n`,
    );
    expect(read("codex-steve")).toBe(
      `${head}export CODEX_HOME='/h/.codex-steve'\nexec 'codex' "$@"\n`,
    );
    expect(read("codex-main")).toBe(`${head}unset CODEX_HOME\nexec 'codex' "$@"\n`);
    expect(read("gemini-g")).toBe(
      `${head}export HOME='/h/.gemini-g'\nexec 'npx' '-y' '@google/gemini-cli@0.52.0' "$@"\n`,
    );
  });

  it.skipIf(process.platform === "win32")("runs the CLI on the account with its arguments", () => {
    sync([account("claude", "work", "/h/a b")]);
    const fake = path.join(root, "fake");
    mkdirSync(fake);
    writeFileSync(path.join(fake, "claude"), '#!/bin/sh\necho "$CLAUDE_CONFIG_DIR|$#|$1"\n');
    chmodSync(path.join(fake, "claude"), 0o755);
    const file = path.join(binDir, "claude-work");
    expect(statSync(file).mode & 0o777).toBe(0o755);
    const env = { PATH: `${fake}:/usr/bin:/bin` };
    expect(execFileSync(file, ["x y", "z"], { env, encoding: "utf8" })).toBe("/h/a b|2|x y\n");
  });

  it("writes .cmd files on Windows", () => {
    const warnings = sync(
      [
        account("claude", "work", "C:\\u\\100%\\.claude-work"),
        account("codex", "Main", "C:\\u\\.codex", "default:codex"),
        account("gemini", "g", "C:\\u\\.gemini-g"),
      ],
      "win32",
    );
    expect(warnings).toEqual(['No command was added for account "g": not supported on Windows.']);
    expect(readdirSync(binDir).sort()).toEqual(["claude-work.cmd", "codex-main.cmd"]);
    const head = `@echo off\r\nrem Frogg account alias, managed by ${froggHome}\r\nsetlocal\r\n`;
    expect(read("claude-work.cmd")).toBe(
      `${head}set "CLAUDE_CONFIG_DIR=C:\\u\\100%%\\.claude-work"\r\nclaude %*\r\n`,
    );
    expect(read("codex-main.cmd")).toBe(`${head}set "CODEX_HOME="\r\ncodex %*\r\n`);
    expect(sync([], "win32")).toEqual([]);
    expect(readdirSync(binDir)).toEqual([]);
  });

  it("follows renames and removals but keeps files it did not write", () => {
    mkdirSync(binDir, { recursive: true });
    writeFileSync(path.join(binDir, "claude-mine"), "#!/bin/sh\necho mine\n");
    expect(sync([account("claude", "old", "/a"), account("claude", "mine", "/b")])).toEqual([
      `Left ${path.join(binDir, "claude-mine")} alone: it already exists and this daemon did not create it.`,
    ]);
    sync([account("claude", "new", "/a")]);
    expect(readdirSync(binDir).sort()).toEqual(["claude-mine", "claude-new"]);
    expect(read("claude-mine")).toBe("#!/bin/sh\necho mine\n");
  });

  it("shares the folder with another daemon until that daemon's home is gone", () => {
    const other = path.join(root, "other");
    mkdirSync(other);
    sync([account("claude", "a", "/a")], "linux", other);
    expect(sync([account("claude", "a", "/a")])).toEqual([]);
    expect(sync([account("claude", "a", "/b")])).toHaveLength(1);
    sync([]);
    expect(existsSync(path.join(binDir, "claude-a"))).toBe(true);
    rmSync(other, { recursive: true });
    expect(sync([account("claude", "a", "/b")])).toEqual([]);
    expect(read("claude-a")).toContain("CLAUDE_CONFIG_DIR='/b'");
  });

  it("warns when two names make the same command", () => {
    const warnings = sync([account("claude", "a b", "/1"), account("claude", "A-B", "/2")]);
    expect(warnings).toEqual(['Accounts share the command "claude-a-b"; it runs the first one.']);
    expect(read("claude-a-b")).toContain("'/1'");
  });
});
