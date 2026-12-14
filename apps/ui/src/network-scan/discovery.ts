import { brand } from "@frogg/branding";

/**
 * Whether this build sweeps the local network for daemons. Brands set it at
 * build time (`discovery.networkScan` in the brand manifest) and it defaults to
 * enabled; a build with it disabled neither scans nor offers to, so there is
 * deliberately no runtime setting to turn it back on. Detecting a daemon on
 * this machine is a separate, always-on check — see `use-local-daemon.ts`.
 */
export const isNetworkScanEnabled = brand.discovery.networkScan === "enabled";
