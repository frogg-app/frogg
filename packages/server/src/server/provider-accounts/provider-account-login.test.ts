import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import type { ProviderAccountLoginEvent } from "@frogg/protocol/messages";
import { providerAccountDefaultId } from "@frogg/protocol/provider-accounts";

import {
  ProviderAccountLoginProcess,
  cleanLoginOutput,
  findAuthorizeUrl,
  parseAuthStatus,
  resolveLoginTarget,
} from "./provider-account-login.js";
import { ProviderAccountStore } from "./provider-account-store.js";

const AUTHORIZE_URL =
  "https://claude.ai/oauth/authorize?code=true&client_id=abc&response_type=code&redirect_uri=https%3A%2F%2Fconsole.anthropic.com%2Foauth%2Fcode%2Fcallback&scope=user%3Ainference&state=xyz";

describe("findAuthorizeUrl", () => {
  it("finds the URL by shape and trims trailing punctuation", () => {
    expect(findAuthorizeUrl(`If the browser didn't open, visit: ${AUTHORIZE_URL}.\n`)).toBe(
      AUTHORIZE_URL,
    );
  });

  it("matches the claude.com URL the current CLI prints", () => {
    const url =
      "https://claude.com/cai/oauth/authorize?code=true&client_id=abc&scope=user%3Ainference&state=xyz";
    expect(findAuthorizeUrl(`If the browser didn't open, visit: ${url}\n`)).toBe(url);
  });

  it("ignores other https links", () => {
    expect(findAuthorizeUrl("See https://docs.anthropic.com/en/docs for help")).toBeNull();
    expect(findAuthorizeUrl("https://claude.ai/settings")).toBeNull();
  });
});

describe("cleanLoginOutput", () => {
  it("strips ANSI escapes and carriage returns", () => {
    expect(cleanLoginOutput("\u001b[1mPaste code here\u001b[22m >\r")).toBe("Paste code here >");
  });
});

describe("parseAuthStatus", () => {
  it("reads the documented fields", () => {
    expect(
      parseAuthStatus(
        JSON.stringify({ loggedIn: true, authMethod: "claude.ai", email: "a@b.c", orgName: "Org" }),
      ),
    ).toEqual({ loggedIn: true, authMethod: "claude.ai", email: "a@b.c", orgName: "Org" });
  });

  it("returns null for anything that is not JSON", () => {
    expect(parseAuthStatus("Not logged in")).toBeNull();
  });
});

describe("resolveLoginTarget", () => {
  let root: string | null = null;
  afterEach(() => {
    if (root) rmSync(root, { recursive: true, force: true });
    root = null;
  });

  it("resolves the implicit default account and rejects unknown ids", () => {
    root = mkdtempSync(path.join(os.tmpdir(), "frogg-login-target-"));
    const store = new ProviderAccountStore({
      froggHome: path.join(root, "frogg"),
      homeDir: path.join(root, "home"),
    });
    expect(resolveLoginTarget(store, providerAccountDefaultId("claude"))?.provider).toBe("claude");
    expect(resolveLoginTarget(store, "nope")).toBeNull();
  });
});

describe.skipIf(process.platform === "win32")("ProviderAccountLoginProcess", () => {
  let binDir: string | null = null;
  afterEach(() => {
    if (binDir) rmSync(binDir, { recursive: true, force: true });
    binDir = null;
  });

  it("streams the URL, takes the code on stdin and reports auth status", async () => {
    binDir = mkdtempSync(path.join(os.tmpdir(), "frogg-fake-claude-"));
    const codeFile = path.join(binDir, "code");
    const script = path.join(binDir, "claude");
    writeFileSync(
      script,
      [
        "#!/bin/sh",
        'if [ "$1 $2" = "auth status" ]; then',
        `  if [ -f "${codeFile}" ]; then echo '{"loggedIn":true,"authMethod":"claude.ai","email":"dev@example.com"}'; else echo '{"loggedIn":false}'; fi`,
        "  exit 0",
        "fi",
        "echo 'Browser did not open? Use the url below to sign in:'",
        `echo '${AUTHORIZE_URL}'`,
        "printf 'Paste code here if prompted > '",
        "read code",
        `printf '%s' "$code" > "${codeFile}"`,
        "echo Login successful.",
      ].join("\n"),
    );
    chmodSync(script, 0o755);

    const events: ProviderAccountLoginEvent[] = [];
    const exited = new Promise<void>((resolve) => {
      const login = new ProviderAccountLoginProcess({
        accountId: "a",
        // The service manager's PATH does not reach the install; the login
        // must still run it, by the absolute path the resolver returns.
        target: { provider: "claude", env: { PATH: "/usr/bin:/bin" } },
        resolveExecutable: async (command) => (command === "claude" ? script : null),
        onEvent: (event) => {
          events.push(event);
          if (event.kind === "url") login.submit("the-code");
          if (event.kind === "exit") resolve();
        },
      });
      void login.start();
    });
    await exited;

    expect(events.find((event) => event.kind === "url")).toEqual({
      kind: "url",
      url: AUTHORIZE_URL,
    });
    expect(events.at(-1)).toEqual({
      kind: "exit",
      exitCode: 0,
      cancelled: false,
      status: { loggedIn: true, authMethod: "claude.ai", email: "dev@example.com" },
    });
  }, 20_000);

  it("refuses to start with an actionable error when the CLI is not installed", async () => {
    const login = new ProviderAccountLoginProcess({
      accountId: "a",
      target: { provider: "claude", env: {} },
      resolveExecutable: async () => null,
      onEvent: () => undefined,
    });
    await expect(login.start()).rejects.toThrow(/claude is not installed on this host/);
    expect(login.isRunning).toBe(false);
  });
});
