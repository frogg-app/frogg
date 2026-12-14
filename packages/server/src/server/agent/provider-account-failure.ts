import type { UsageLimitSignal } from "./agent-sdk-types.js";

/**
 * Why a provider refused a turn for reasons that belong to the account rather
 * than the request: retrying, or trying another model on the same account,
 * cannot succeed.
 */
export type ProviderAccountFailureKind = "auth" | "usage_limit";

/** A turn refused by the provider because of the account it ran on. */
export class ProviderAccountFailureError extends Error {
  readonly kind: ProviderAccountFailureKind;
  readonly provider: string | undefined;
  /** The account the refused agent actually ran on (`null` is the default account). */
  readonly providerAccountId: string | null | undefined;

  constructor(
    message: string,
    options: {
      kind: ProviderAccountFailureKind;
      provider?: string;
      providerAccountId?: string | null;
      cause?: unknown;
    },
  ) {
    super(message, options.cause === undefined ? undefined : { cause: options.cause });
    this.name = "ProviderAccountFailureError";
    this.kind = options.kind;
    this.provider = options.provider;
    this.providerAccountId = options.providerAccountId;
  }

  /** The same failure, attributed to the agent that hit it. */
  withAccount(provider: string, providerAccountId: string | null | undefined) {
    return new ProviderAccountFailureError(this.message, {
      kind: this.kind,
      provider,
      providerAccountId,
      cause: this.cause,
    });
  }
}

/** `turn_completed`/`turn_failed` code a provider sets when the account's sign-in was refused. */
export const PROVIDER_AUTH_FAILED_CODE = "auth_failed";

/** Thrown by `AgentManager.runAgent` when a turn fails; keeps the provider's structured fields. */
export class AgentTurnFailedError extends Error {
  readonly code: string | undefined;
  readonly usageLimit: UsageLimitSignal | undefined;

  constructor(message: string, options: { code?: string; usageLimit?: UsageLimitSignal }) {
    super(message);
    this.name = "AgentTurnFailedError";
    this.code = options.code;
    this.usageLimit = options.usageLimit;
  }
}

const AUTH_TEXT =
  /failed to authenticate|oauth (?:session|token)[^.\n]*(?:expired|revoked)|please run \/login|invalid api key|not logged in|authentication_error/i;
const USAGE_LIMIT_TEXT =
  /usage limit|rate limit|hit your limit|limit reached|out of extra usage|credit balance is too low/i;
/** Longer replies are real answers that happen to mention these words. */
const MAX_FAILURE_TEXT_CHARS = 600;

/**
 * Classifies a provider reply that is not an answer. Structured signals win;
 * the text match is the fallback for providers that report an account problem
 * only as the assistant's reply.
 */
export function classifyProviderAccountFailure(input: {
  code?: string;
  usageLimit?: UsageLimitSignal | null;
  text?: string;
}): ProviderAccountFailureKind | null {
  if (input.code === PROVIDER_AUTH_FAILED_CODE) return "auth";
  if (input.usageLimit) return "usage_limit";
  const text = input.text?.trim();
  if (!text || text.length > MAX_FAILURE_TEXT_CHARS) return null;
  if (AUTH_TEXT.test(text)) return "auth";
  if (USAGE_LIMIT_TEXT.test(text)) return "usage_limit";
  return null;
}

/** Turns a caller error into an account failure when it is one. */
export function toProviderAccountFailure(error: unknown): ProviderAccountFailureError | null {
  if (error instanceof ProviderAccountFailureError) return error;
  if (!(error instanceof Error)) return null;
  const structured = error as Partial<AgentTurnFailedError>;
  const kind = classifyProviderAccountFailure({
    code: typeof structured.code === "string" ? structured.code : undefined,
    usageLimit: structured.usageLimit,
    text: error.message,
  });
  return kind ? new ProviderAccountFailureError(error.message, { kind, cause: error }) : null;
}

/**
 * The short message a user sees, naming the provider and account, e.g.
 * "Claude sign-in for account Peter has expired. Sign in again in Settings → Accounts."
 */
export function describeProviderAccountFailure(
  failure: Pick<ProviderAccountFailureError, "kind">,
  names: { providerLabel: string; accountName?: string },
): string {
  const account = names.accountName ? `account ${names.accountName}` : "this account";
  if (failure.kind === "auth") {
    return `${names.providerLabel} sign-in for ${account} has expired. Sign in again in Settings → Accounts.`;
  }
  return `${names.providerLabel} ${account} has hit its usage limit. Try again later or pick another account.`;
}
