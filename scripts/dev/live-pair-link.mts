// Mints a single-use pairing code on the `dev:live` daemon and prints the web client URL with it
// as a `#pair/direct?…` fragment, so the browser lands already paired.
//
//   npm run dev:live:pair    # a fresh link; codes are single-use and expire after 10 min
//
// The daemon only issues codes on loopback to whoever presents the launcher's control token
// (`.dev/live/control.json`, mode 0600), so this must run on the VM that runs `dev:live`.
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildDirectPairingDeepLink } from "../../packages/protocol/src/device-access.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const liveDir = path.join(root, ".dev/live");

interface DevPairingCode {
  code: string;
  fingerprint: string;
  serverId: string;
  role: "owner";
}

/** `webUrl` with a pairing fragment for the daemon at `daemonHost:daemonPort`. */
export async function mintPairedWebUrl(input: {
  webUrl: string;
  daemonHost: string;
  daemonPort: number;
}): Promise<string> {
  const control = JSON.parse(await readFile(path.join(liveDir, "control.json"), "utf8")) as {
    token?: string;
  };
  if (!control.token) throw new Error("dev:live control file has no token; is dev:live running?");
  const response = await fetch(`http://127.0.0.1:${input.daemonPort}/api/dev/pairing-code`, {
    method: "POST",
    headers: { authorization: `Bearer ${control.token}` },
  });
  if (!response.ok) throw new Error(`daemon refused a pairing code (HTTP ${response.status})`);
  const pairing = (await response.json()) as DevPairingCode;
  // The web client reads only the parameters, so the scheme is dropped below.
  const deepLink = buildDirectPairingDeepLink(
    {
      host: input.daemonHost,
      port: input.daemonPort,
      fingerprint: pairing.fingerprint,
      pairingCode: pairing.code,
      serverId: pairing.serverId,
      role: pairing.role,
    },
    "frogg",
  );
  const base = input.webUrl.split("#")[0] ?? input.webUrl;
  return `${base}#pair/direct?${deepLink.slice(deepLink.indexOf("?") + 1)}`;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const state = JSON.parse(await readFile(path.join(liveDir, "state.json"), "utf8")) as {
    webUrl: string;
    daemonEndpoint: string;
  };
  const separator = state.daemonEndpoint.lastIndexOf(":");
  console.log(
    await mintPairedWebUrl({
      webUrl: state.webUrl,
      daemonHost: state.daemonEndpoint.slice(0, separator),
      daemonPort: Number(state.daemonEndpoint.slice(separator + 1)),
    }),
  );
}
