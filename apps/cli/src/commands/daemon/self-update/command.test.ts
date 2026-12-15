import { describe, expect, test } from "vitest";
import { parseChannel } from "./command.js";
import { brand } from "@frogg/branding";
import { resolveSelfUpdateListen } from "./run.js";

describe("self-update --channel", () => {
  test("defaults to the channel of the running version", () => {
    expect(parseChannel(undefined, "1.6.14")).toBe("stable");
    expect(parseChannel(undefined, "1.6.14-acme.2")).toBe("stable");
    expect(parseChannel(undefined, "1.6.14-beta.2")).toBe("beta");
  });

  test("either channel updates the same install", () => {
    expect(parseChannel("beta", "1.6.14")).toBe("beta");
    expect(parseChannel("stable", "1.6.14-beta.2")).toBe("stable");
    expect(() => parseChannel("nightly", "1.6.14")).toThrow(/expected stable or beta/);
  });
});

describe("self-update listen address", () => {
  const p = brand.envPrefix.replace(/_+$/, "");

  test("prefers the gateway's public address over the worker's ephemeral one", () => {
    const env = { [`${p}_LISTEN`]: "127.0.0.1:46501", [`${p}_PUBLIC_LISTEN`]: "0.0.0.0:9969" };
    expect(resolveSelfUpdateListen(env, "/nonexistent")).toBe("0.0.0.0:9969");
  });

  test("falls back to LISTEN without a gateway", () => {
    expect(resolveSelfUpdateListen({ [`${p}_LISTEN`]: "0.0.0.0:9969" }, "/nonexistent")).toBe(
      "0.0.0.0:9969",
    );
  });
});
