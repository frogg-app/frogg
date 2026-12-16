import assert from "node:assert/strict";
import { verify } from "node:crypto";
import { test } from "node:test";
import {
  createMacUpdateSigner,
  macUpdateStatement,
  parseUpdatePublicKey,
} from "./update-signing.mjs";

// A throwaway pair from `tauri signer generate -p testpw`; it signs nothing real.
const PRIVATE_KEY =
  "dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5ClJXUlRZMEl5ZllCSXYwTWZiY0xNSkNyRzFkOEVJWGg1ZmIwYThJVk10Uis1cXBqai9BSUFBQkFBQUFBQUFBQUFBQUlBQUFBQUxZVXhsTUVEMURXS2E3RHZVRC90Z01WWkNnbUlWUGlLZTZyNndhZk9SclZuTUFtb1pCMlg1d2Exa2gyVlM3Y0tiZnlKSE4xL1JmSW1ZUlpTZnE2MENjNW1pbEw0RWdzYUFHQTJqWWVIOEc5bERvUmVyS2pNVDZJWE5pRGhJMnNDL1M5Y2hTT3UzOGs9Cg==";
const PUBLIC_KEY =
  "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEFDQzFCOEY3Njg2RDdDNTUKUldSVmZHMW85N2pCckhkdDZPOHlvYjc3NDhZaEV2N2tMOG9xV2o4b0ZIUHFDL2FJeW9HeWZtRVcK";
const brand = { applicationId: "app.example", distribution: { updaterPublicKey: PUBLIC_KEY } };
const entry = { version: "1.2.3", file: "example-1.2.3-mac-arm64.zip", sha512: "abc=" };

test("signs a mac update with a password-protected Tauri key", () => {
  const signer = createMacUpdateSigner({ brand, privateKey: PRIVATE_KEY, password: "testpw" });
  const signature = Buffer.from(signer(entry), "base64");
  const check = (changes) =>
    verify(
      null,
      macUpdateStatement({ applicationId: "app.example", ...entry, ...changes }),
      parseUpdatePublicKey(PUBLIC_KEY),
      signature,
    );
  assert.equal(check({}), true);
  assert.equal(check({ version: "1.2.4" }), false);
  assert.equal(check({ applicationId: "app.other" }), false);
});

test("a wrong password, a missing key and a mismatched key all fail the release", () => {
  assert.throws(
    () => createMacUpdateSigner({ brand, privateKey: PRIVATE_KEY, password: "nope" }),
    /unlock/,
  );
  assert.throws(
    () => createMacUpdateSigner({ brand, privateKey: "" }),
    /TAURI_SIGNING_PRIVATE_KEY/,
  );
  const other = Buffer.from(PUBLIC_KEY, "base64").toString().split("\n");
  const bytes = Buffer.from(other[1], "base64");
  bytes[20] ^= 1;
  other[1] = bytes.toString("base64");
  const mismatched = {
    ...brand,
    distribution: { updaterPublicKey: Buffer.from(other.join("\n")).toString("base64") },
  };
  assert.throws(
    () =>
      createMacUpdateSigner({ brand: mismatched, privateKey: PRIVATE_KEY, password: "testpw" })(
        entry,
      ),
    /does not match|Invalid|invalid/,
  );
});

test("a brand without an updater key ships unsigned", () => {
  assert.equal(createMacUpdateSigner({ brand: { distribution: {} } }), null);
});
