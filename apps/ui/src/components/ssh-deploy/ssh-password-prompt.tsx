import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { SshPasswordDialog } from "@/components/ssh-password-dialog";
import type { SshPasswordRequest } from "@/desktop/ssh-deploy/deploy-to-host";

/**
 * Shown when the host refused this computer's SSH keys but accepts a
 * password: asks for it in a popup so the deploy can carry on.
 */
export function SshPasswordPrompt({
  request,
  onAnswer,
}: {
  request: SshPasswordRequest;
  onAnswer: (password: string | null) => void;
}) {
  const { t } = useTranslation();
  const submit = useCallback((password: string) => onAnswer(password), [onAnswer]);
  const cancel = useCallback(() => onAnswer(null), [onAnswer]);
  return (
    <SshPasswordDialog
      host={request.host}
      rejected={request.rejected}
      privacy={t("pairing.deployHost.sshPassword.privacy")}
      onSubmit={submit}
      onCancel={cancel}
      testID="deploy-host-ssh-password"
    />
  );
}
