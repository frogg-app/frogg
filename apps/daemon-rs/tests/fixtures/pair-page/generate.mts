/**
 * Regenerates the pairing-page goldens pair_page.rs is checked against, from the
 * TS renderer and route (packages/server/src/server/pairing-code-*.ts):
 *
 *   npx tsx apps/daemon-rs/tests/fixtures/pair-page/generate.mts
 *
 * cases.json lists each case's inputs and expected status; <name>.html is the body.
 * qr.json holds both QR renderers' output for inputs that exercise mixed segmentation.
 */
import { writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { encodeOfferFragmentPayload } from "../../../../../packages/protocol/src/connection-offer.ts";
import { createClaimOfferStore } from "../../../../../packages/server/src/server/claim-offer-store.ts";
import { createPairingCodeHandler } from "../../../../../packages/server/src/server/pairing-code-route.ts";
import {
  renderPairingQr,
  renderPairingQrSvg,
} from "../../../../../packages/server/src/server/pairing-qr.ts";

const here = path.dirname(fileURLToPath(import.meta.url));
const SERVER_ID = "srv-golden";
const FAR = "2099-01-01T00:00:00.000Z";

const v3 = (serverId: string, token: string, hostname?: string, expiresAt = FAR): string =>
  encodeOfferFragmentPayload({
    v: 3,
    product: "frogg",
    serverId,
    ...(hostname === undefined ? {} : { hostname }),
    daemonPublicKeyB64: "cHVibGlj",
    direct: { endpoints: ["192.168.1.20:9999"] },
    claim: { token, expiresAt },
  });

const v2 = encodeOfferFragmentPayload({
  v: 2,
  serverId: "srv-relay",
  daemonPublicKeyB64: "cHVibGlj",
  relay: { endpoint: "relay.frogg.app:443", useTls: true },
});

interface Case {
  name: string;
  code: string;
  liveTokens: string[];
  pairingBaseUrl: string;
}

const cases: Case[] = [
  {
    name: "own-live",
    code: v3(SERVER_ID, "live-token", 'box <&> "q"'),
    liveTokens: ["live-token"],
    pairingBaseUrl: "https://pair.frogg.app/",
  },
  {
    name: "own-unknown-token",
    code: v3(SERVER_ID, "gone", "box"),
    liveTokens: [],
    pairingBaseUrl: "https://pair.frogg.app",
  },
  {
    name: "foreign",
    code: v3("srv-other", "t", "elsewhere"),
    liveTokens: [],
    pairingBaseUrl: "https://pair.frogg.app",
  },
  {
    name: "foreign-deep-link",
    code: v3("srv-other", "t"),
    liveTokens: [],
    pairingBaseUrl: "",
  },
  {
    name: "relay-v2",
    code: v2,
    liveTokens: [],
    pairingBaseUrl: "https://pair.example.test/code",
  },
  {
    name: "expired",
    code: v3("srv-other", "t", "h", "2001-01-01T00:00:00.000Z"),
    liveTokens: [],
    pairingBaseUrl: "https://pair.frogg.app",
  },
  {
    name: "malformed",
    code: "not-an-offer",
    liveTokens: [],
    pairingBaseUrl: "https://pair.frogg.app",
  },
];

async function render(c: Case): Promise<{ status: number; body: string }> {
  // The store issues random tokens, so stand in a fixed set of live ones.
  const store = createClaimOfferStore();
  const offers = {
    ...store,
    isLive: (token: string) => c.liveTokens.includes(token),
  };
  const handler = createPairingCodeHandler(
    { serverId: SERVER_ID, offers, pairingBaseUrl: () => c.pairingBaseUrl },
    () => c.code,
  );
  return new Promise((resolve) => {
    let status = 200;
    const res = {
      setHeader: () => res,
      status: (value: number) => {
        status = value;
        return res;
      },
      send: (body: string) => resolve({ status, body }),
    };
    handler({} as never, res as never, () => undefined);
  });
}

const index = [];
for (const c of cases) {
  const { status, body } = await render(c);
  writeFileSync(path.join(here, `${c.name}.html`), body);
  index.push({ ...c, serverId: SERVER_ID, status });
}
writeFileSync(path.join(here, "cases.json"), `${JSON.stringify(index, null, 2)}\n`);

const qrInputs = [
  "frogg",
  "HELLO WORLD 1234567890",
  "https://pair.frogg.app/code/ABCDEFGHIJ0123456789abc",
  "frogg://pair#offer=12345678901234567890XYZ-./:abc",
  "ABC123def456GHI789:/$%*+-. x",
  `https://pair.frogg.app/code/${cases[0]!.code}`,
];
const qr = [];
for (const url of qrInputs) {
  qr.push({
    url,
    svg: await renderPairingQrSvg(url),
    terminal: await renderPairingQr(url),
  });
}
writeFileSync(path.join(here, "qr.json"), `${JSON.stringify(qr, null, 2)}\n`);
