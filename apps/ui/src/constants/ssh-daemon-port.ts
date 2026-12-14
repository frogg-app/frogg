import { brand } from "@frogg/branding";

/**
 * The daemon port a Remote SSH connection uses when none is given: this
 * build's own (beta and stable differ), the same default the desktop transport
 * and the installer apply. The protocol's DEFAULT_SSH_DAEMON_PORT is upstream's.
 */
export const DEFAULT_SSH_DAEMON_PORT: number = brand.daemonPort;
