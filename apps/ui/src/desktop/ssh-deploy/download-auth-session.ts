import type {
  SshDeployDownloadAuth,
  SshDeployDownloadAuthFailure,
  SshDeployStartInput,
} from "./ssh-deploy";

/** What the user chose when the package download was refused. */
export interface DownloadAuthAnswer {
  /** Absent only with `client` transfer, when this computer can reach the registry as is. */
  auth?: SshDeployDownloadAuth;
  transfer: "host" | "client";
}

/**
 * Registry credentials the user gave during this app session, by origin, so a
 * second deploy does not ask again. Memory only: never persisted, gone when
 * the app quits. Shared by Deploy to host and the Settings host card.
 */
const remembered = new Map<string, DownloadAuthAnswer>();

/**
 * A remembered answer for this refusal, tried once per run (`tried`), and
 * only when nothing was sent yet; a refused credential is forgotten.
 */
export function rememberedDownloadAuth(
  failure: SshDeployDownloadAuthFailure,
  tried: Set<string>,
): DownloadAuthAnswer | null {
  if (failure.authSent) {
    remembered.delete(failure.origin);
    return null;
  }
  const answer = remembered.get(failure.origin);
  if (!answer || tried.has(failure.origin)) return null;
  tried.add(failure.origin);
  // A remembered client download needs the package URL this time too.
  if (answer.transfer === "client" && !failure.clientTransfer)
    return answer.auth ? { auth: answer.auth, transfer: "host" } : null;
  return answer;
}

export function rememberDownloadAuth(
  failure: SshDeployDownloadAuthFailure,
  answer: DownloadAuthAnswer | null,
): void {
  if (answer?.auth) remembered.set(failure.origin, answer);
}

/** The start-input fields that retry a deploy with the user's answer. */
export function downloadAuthRetryInput(
  failure: SshDeployDownloadAuthFailure,
  answer: DownloadAuthAnswer,
): Partial<SshDeployStartInput> {
  const client = answer.transfer === "client" && failure.bundleUrl !== null;
  return {
    ...(answer.auth ? { downloadAuth: answer.auth, downloadAuthOrigin: failure.origin } : {}),
    ...(client ? { transfer: "client" as const, bundleUrl: failure.bundleUrl as string } : {}),
  };
}

/** Test hook. */
export function forgetDownloadAuth(): void {
  remembered.clear();
}
