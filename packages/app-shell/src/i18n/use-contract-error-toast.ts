import { toast } from "@ora/ui";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { useDiagnosticExport } from "../state/hooks/use-diagnostic-export";
import {
  hasDiagnosticRequestId,
  localizeContractError,
} from "./contract-error";

/** Shows contract failures consistently and offers logs when the message asks for a request ID. */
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
              onClick: () => void diagnosticExport.exportLogs(),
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
