import { toast } from "@ora/ui";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { useDiagnosticExport } from "../state/hooks/use-diagnostic-export";
import { useUiStore } from "../state/stores/ui-store";
import {
  hasDiagnosticRequestId,
  localizeContractError,
} from "./contract-error";

/**
 * Shows contract failures consistently and, when the message asks for a request ID, points to the
 * log export in Settings → Developer options. The export itself is not started from the toast: it
 * writes multi-day and plugin logs, and the notice next to the button must be seen first.
 */
export function useContractErrorToast(): (
  error: unknown,
  title?: string,
) => void {
  const { t } = useTranslation();
  const diagnosticExport = useDiagnosticExport();

  return useCallback(
    (error: unknown, title?: string) => {
      const message = localizeContractError(error, t);
      const action =
        diagnosticExport !== undefined && hasDiagnosticRequestId(error)
          ? {
              label: t("errors.exportLogs"),
              onClick: () => useUiStore.getState().openSettingsAt("developer"),
            }
          : undefined;

      toast.error(title ?? message, {
        description: title === undefined ? undefined : message,
        action,
      });
    },
    [diagnosticExport, t],
  );
}
