import type pino from "pino";

import type { SessionInboundMessage, SessionOutboundMessage } from "../../messages.js";
import {
  ProviderAccountLoginProcess,
  resolveLoginTarget,
  supportsInlineLogin,
  type LoginTarget,
} from "../../provider-accounts/provider-account-login.js";
import type { ProviderAccountStore } from "../../provider-accounts/provider-account-store.js";

export interface ProviderAccountLoginSessionOptions {
  emit(msg: SessionOutboundMessage): void;
  store: ProviderAccountStore;
  logger: pino.Logger;
  /** Called once a sign-in finishes so account and provider state refresh. */
  onProviderAccountsChanged?(): void;
  /** Test seam. */
  createProcess?(
    options: ConstructorParameters<typeof ProviderAccountLoginProcess>[0],
  ): Pick<
    ProviderAccountLoginProcess,
    "id" | "accountId" | "isRunning" | "start" | "submit" | "cancel"
  >;
  /** Test seam. */
  resolveTarget?(accountId: string): LoginTarget | null;
}

type LoginProcess = ReturnType<NonNullable<ProviderAccountLoginSessionOptions["createProcess"]>>;

/**
 * Terminal-free sign-in. One sign-in per session: starting another cancels the
 * previous one, and closing the session cancels whatever is running.
 */
export class ProviderAccountLoginSession {
  private readonly options: ProviderAccountLoginSessionOptions;
  private current: LoginProcess | null = null;

  constructor(options: ProviderAccountLoginSessionOptions) {
    this.options = options;
  }

  async handleProviderAccountLoginStartRequest(
    msg: Extract<SessionInboundMessage, { type: "provider.account.login.start.request" }>,
  ): Promise<void> {
    const reply = (loginId: string | null, error: string | null) =>
      this.options.emit({
        type: "provider.account.login.start.response",
        payload: { requestId: msg.requestId, loginId, error },
      });

    const target = (
      this.options.resolveTarget ?? ((id) => resolveLoginTarget(this.options.store, id))
    )(msg.accountId);
    if (!target) {
      reply(null, `Unknown or disabled provider account ${msg.accountId}`);
      return;
    }
    if (!supportsInlineLogin(target.provider)) {
      reply(null, `${target.provider} cannot sign in without a terminal`);
      return;
    }

    this.current?.cancel();
    const create =
      this.options.createProcess ?? ((options) => new ProviderAccountLoginProcess(options));
    const login: LoginProcess = create({
      accountId: msg.accountId,
      target,
      onEvent: (event) => {
        this.options.emit({
          type: "provider.account.login.event",
          payload: { loginId: login.id, accountId: msg.accountId, event },
        });
        if (event.kind === "exit") {
          if (this.current === login) this.current = null;
          this.options.onProviderAccountsChanged?.();
        }
      },
    });
    this.current = login;
    try {
      await login.start();
      reply(login.id, null);
    } catch (error) {
      if (this.current === login) this.current = null;
      this.options.logger.warn({ err: error }, "Failed to start provider sign-in");
      reply(null, error instanceof Error ? error.message : String(error));
    }
  }

  async handleProviderAccountLoginSubmitRequest(
    msg: Extract<SessionInboundMessage, { type: "provider.account.login.submit.request" }>,
  ): Promise<void> {
    let error: string | null = null;
    const login = this.find(msg.loginId);
    if (!login) {
      error = "The sign-in is no longer running";
    } else {
      try {
        login.submit(msg.code);
      } catch (cause) {
        error = cause instanceof Error ? cause.message : String(cause);
      }
    }
    this.options.emit({
      type: "provider.account.login.submit.response",
      payload: { requestId: msg.requestId, error },
    });
  }

  async handleProviderAccountLoginCancelRequest(
    msg: Extract<SessionInboundMessage, { type: "provider.account.login.cancel.request" }>,
  ): Promise<void> {
    // Cancelling something that already finished is not an error.
    this.find(msg.loginId)?.cancel();
    this.options.emit({
      type: "provider.account.login.cancel.response",
      payload: { requestId: msg.requestId, error: null },
    });
  }

  dispose(): void {
    this.current?.cancel();
    this.current = null;
  }

  private find(loginId: string): LoginProcess | null {
    return this.current && this.current.id === loginId && this.current.isRunning
      ? this.current
      : null;
  }
}
