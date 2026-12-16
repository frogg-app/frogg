import { execFile, spawn } from "node:child_process";
import { constants } from "node:fs";
import { access, mkdir, readdir, rm } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { verifyMacUpdate, type MacUpdateFile } from "./signature.js";

const run = promisify(execFile);

/**
 * Runs after the app exits: swaps the bundles and reopens the app. The new bundle is moved next to
 * the old one first, so the swap is two renames and a failure puts the old app back.
 */
export const INSTALL_SCRIPT = `
pid=$1 app=$2 staged=$3 relaunch=$4
next="$(dirname "$app")/.$(basename "$app").update"
old="$(dirname "$app")/.$(basename "$app").previous"
tries=0
while kill -0 "$pid" 2>/dev/null; do
  tries=$((tries + 1))
  if [ "$tries" -gt 600 ]; then echo "app did not exit; update postponed"; exit 1; fi
  sleep 0.2
done
[ -d "$staged" ] || { echo "staged update is gone"; exit 1; }
status=0
rm -rf "$next" "$old"
if mv "$staged" "$next" && mv "$app" "$old"; then
  if mv "$next" "$app"; then
    rm -rf "$old"
    echo "installed"
  else
    mv "$old" "$app"
    status=1
  fi
else
  status=1
fi
rm -rf "$next"
[ "$status" -eq 0 ] || echo "could not replace $app; kept the installed version"
if [ "$relaunch" = 1 ]; then "\${OPEN_COMMAND:-/usr/bin/open}" "$app"; fi
exit "$status"
`;

export interface MacUpdateDownload {
  version: string;
  archive: string;
  files: readonly MacUpdateFile[];
}

/** `/Applications/frogg.app/Contents/MacOS/frogg` -> `/Applications/frogg.app`. */
export function appBundlePath(executable: string): string {
  const bundle = path.resolve(executable, "../../..");
  if (!bundle.endsWith(".app")) throw new Error("The app is not running from an app bundle.");
  return bundle;
}

async function assertReplaceable(bundle: string, name: string): Promise<void> {
  if (bundle.startsWith("/Volumes/") || bundle.includes("/AppTranslocation/")) {
    throw new Error(`Move ${name} to your Applications folder and reopen it to install updates.`);
  }
  try {
    await access(path.dirname(bundle), constants.W_OK);
    await access(bundle, constants.W_OK);
  } catch {
    throw new Error(
      `${name} can't replace itself in ${path.dirname(bundle)}. Download the new version and install it by hand.`,
    );
  }
}

/** Verifies and unpacks a downloaded update, then swaps it in once the app has quit. */
export class MacUpdateInstaller {
  private staging: { key: string; result: Promise<string> } | null = null;

  constructor(
    private readonly options: {
      executable: string;
      stagingDirectory: string;
      applicationId: string;
      name: string;
      publicKey: string;
      extract?: (archive: string, destination: string) => Promise<unknown>;
    },
  ) {}

  /** Repeat calls for one download share the work; a failed attempt can be retried. */
  prepare(download: MacUpdateDownload): Promise<string> {
    const key = `${download.version}\n${download.archive}`;
    if (this.staging?.key === key) return this.staging.result;
    const previous = this.staging?.result.catch(() => undefined) ?? Promise.resolve(undefined);
    const result = previous.then(() => this.stage(download));
    const staging = { key, result };
    this.staging = staging;
    result.catch(() => {
      if (this.staging === staging) this.staging = null;
    });
    return result;
  }

  private async stage(download: MacUpdateDownload): Promise<string> {
    const { executable, stagingDirectory, applicationId, name, publicKey } = this.options;
    await assertReplaceable(appBundlePath(executable), name);
    await verifyMacUpdate({ ...download, applicationId, publicKey });
    await rm(stagingDirectory, { recursive: true, force: true });
    await mkdir(stagingDirectory, { recursive: true, mode: 0o700 });
    const extract =
      this.options.extract ??
      ((archive, destination) => run("/usr/bin/ditto", ["-x", "-k", archive, destination]));
    await extract(download.archive, stagingDirectory);
    const bundles = (await readdir(stagingDirectory)).filter((entry) => entry.endsWith(".app"));
    if (bundles.length !== 1) throw new Error("The update does not contain the app.");
    return path.join(stagingDirectory, bundles[0]!);
  }

  /** Starts the detached helper. The caller quits the app next. */
  install(staged: string, relaunch: boolean): void {
    spawn(
      "/bin/sh",
      [
        "-c",
        INSTALL_SCRIPT,
        "install-update",
        String(process.pid),
        appBundlePath(this.options.executable),
        staged,
        relaunch ? "1" : "0",
      ],
      { cwd: "/", detached: true, stdio: "ignore" },
    ).unref();
  }
}
