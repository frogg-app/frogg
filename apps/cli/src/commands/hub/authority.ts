import { brandEnv } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import type { HubCredentialStore } from "./credentials.js";
import { HubCommandError } from "./error.js";
import { normalizeHubOrigin } from "./origin.js";

export interface HubAuthorityOptions {
  origin?: string;
  apiKey?: string;
}

interface ResolveHubInput {
  options: HubAuthorityOptions;
  env: Readonly<Record<string, string | undefined>>;
  credentials: HubCredentialStore;
}

export function resolveHubOrigin(input: ResolveHubInput): string {
  const configuredOrigin = input.options.origin ?? brandEnv(brand, input.env, "HUB_URL");
  const selectedOrigin = configuredOrigin ?? input.credentials.active()?.origin;
  if (!selectedOrigin) {
    throw new HubCommandError(
      "HUB_ORIGIN_REQUIRED",
      `Configure a Hub URL with --hub, ${brand.envPrefix}_HUB_URL, or an existing Hub login.`,
    );
  }
  return normalizeHubOrigin(selectedOrigin);
}

export function resolveHubCredential(input: ResolveHubInput & { origin: string }): string {
  const explicitCredential = input.options.apiKey ?? brandEnv(brand, input.env, "HUB_API_KEY");
  if (explicitCredential !== undefined) return explicitCredential;
  const stored = input.credentials.get(input.origin);
  if (stored !== null) return stored.credential;
  throw new HubCommandError(
    "HUB_API_KEY_REQUIRED",
    `No stored Hub login matches ${input.origin}. Run \`${brand.cliName} hub login ${input.origin}\`, pass --api-key <secret>, or set ${brand.envPrefix}_HUB_API_KEY.`,
  );
}
