import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ProviderAccountLoginStatus } from "@frogg/protocol/messages";
import { useHostFeature } from "@/runtime/host-features";
import { useHostRuntimeClient } from "@/runtime/host-runtime";
import { openExternalUrl } from "@/utils/open-external-url";

export type InlineLoginPhase =
  /** Waiting for the daemon to start the CLI. */
  | "starting"
  /** The CLI is running; the user signs in in the browser and pastes the code. */
  | "waiting"
  /** The code was sent; waiting for the CLI to exit and the daemon to check the account. */
  | "checking"
  | "signedIn"
  | "failed";

export interface InlineLoginState {
  accountId: string;
  loginId: string | null;
  phase: InlineLoginPhase;
  url: string | null;
  log: string;
  status: ProviderAccountLoginStatus | null;
  error: string | null;
}

const LOG_LIMIT = 20_000;

/**
 * Terminal-free sign-in: the daemon runs the provider's sign-in-only command
 * under its own pty, this hook opens the authorize URL in the browser and sends
 * back the code the user pastes. One sign-in at a time; leaving the screen
 * cancels a sign-in that is still running.
 */
export function useInlineProviderLogin(serverId: string, onFinished?: () => void) {
  const { t } = useTranslation();
  const client = useHostRuntimeClient(serverId);
  const supported = useHostFeature(serverId, "providerAccountInlineLogin");
  const [state, setState] = useState<InlineLoginState | null>(null);
  const stateRef = useRef<InlineLoginState | null>(null);
  // Events can arrive faster than renders, so every change goes through the ref.
  const commit = useCallback(
    (update: (current: InlineLoginState | null) => InlineLoginState | null) => {
      const next = update(stateRef.current);
      stateRef.current = next;
      setState(next);
    },
    [],
  );
  const onFinishedRef = useRef(onFinished);
  onFinishedRef.current = onFinished;

  useEffect(() => {
    if (!client) return undefined;
    return client.on("provider.account.login.event", (message) => {
      const { loginId, accountId, event } = message.payload;
      const current = stateRef.current;
      // Events can beat the start response; adopt the id for the pending account.
      if (!current || current.accountId !== accountId) return;
      if (current.loginId !== null && current.loginId !== loginId) return;
      const base = { ...current, loginId };
      let next: InlineLoginState | null = base;
      if (event.kind === "output") {
        next = { ...base, log: (base.log + event.text).slice(-LOG_LIMIT) };
      } else if (event.kind === "url") {
        next = {
          ...base,
          url: event.url,
          phase: base.phase === "starting" ? "waiting" : base.phase,
        };
        void openExternalUrl(event.url);
      } else if (event.kind === "exit") {
        if (event.cancelled) {
          next = null;
        } else if (event.status?.loggedIn) {
          next = { ...base, phase: "signedIn", status: event.status, error: null };
        } else {
          next = {
            ...base,
            phase: "failed",
            status: event.status,
            error: t("settings.providers.settingsModal.inlineLogin.failed"),
          };
        }
        onFinishedRef.current?.();
      }
      commit(() => next);
    });
  }, [client, commit, t]);

  const cancel = useCallback(() => {
    const current = stateRef.current;
    commit(() => null);
    if (
      client &&
      current?.loginId &&
      (current.phase === "waiting" || current.phase === "checking")
    ) {
      void client.cancelProviderAccountLogin({ loginId: current.loginId }).catch(() => undefined);
    }
  }, [client, commit]);

  // Leaving Settings must not leave a CLI waiting for a code nobody will paste.
  const cancelRef = useRef(cancel);
  cancelRef.current = cancel;
  useEffect(() => () => cancelRef.current(), []);

  const start = useCallback(
    async (accountId: string) => {
      if (!client) return;
      cancel();
      commit(() => ({
        accountId,
        loginId: null,
        phase: "starting",
        url: null,
        log: "",
        status: null,
        error: null,
      }));
      try {
        const payload = await client.startProviderAccountLogin({ accountId });
        commit((current) => {
          if (!current || current.accountId !== accountId) return current;
          if (payload.error || !payload.loginId) {
            return {
              ...current,
              phase: "failed",
              error: payload.error ?? t("settings.providers.settingsModal.inlineLogin.failed"),
            };
          }
          // The code box is enabled straight away, not when a prompt matches, so
          // a missed URL never strands the user.
          return {
            ...current,
            loginId: payload.loginId,
            phase: current.phase === "starting" ? "waiting" : current.phase,
          };
        });
      } catch (cause) {
        commit((current) =>
          current && current.accountId === accountId
            ? {
                ...current,
                phase: "failed",
                error: cause instanceof Error ? cause.message : String(cause),
              }
            : current,
        );
      }
    },
    [cancel, client, commit, t],
  );

  const submit = useCallback(
    async (code: string) => {
      const current = stateRef.current;
      const trimmed = code.trim();
      if (!client || !current?.loginId || trimmed.length === 0) return;
      commit(() => ({ ...current, phase: "checking", error: null }));
      try {
        const payload = await client.submitProviderAccountLogin({
          loginId: current.loginId,
          code: trimmed,
        });
        if (payload.error) {
          commit((latest) =>
            latest?.loginId === current.loginId
              ? { ...latest, phase: "failed", error: payload.error }
              : latest,
          );
        }
      } catch (cause) {
        commit((latest) =>
          latest?.loginId === current.loginId
            ? {
                ...latest,
                phase: "waiting",
                error: cause instanceof Error ? cause.message : String(cause),
              }
            : latest,
        );
      }
    },
    [client, commit],
  );

  return {
    supported: supported && client !== null,
    state,
    start,
    submit,
    cancel,
    dismiss: useCallback(() => commit(() => null), [commit]),
  };
}
