/** Providers whose CLI the daemon can drive without a terminal. Matches the daemon's list. */
export function supportsInlineProviderLogin(provider: string): boolean {
  return provider === "claude";
}
