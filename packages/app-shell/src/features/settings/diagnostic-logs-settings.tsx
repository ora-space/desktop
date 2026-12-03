import { Button } from "@ora/ui";
import { IconFileZip } from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import { useDiagnosticExport } from "../../state/hooks/use-diagnostic-export";

/**
 * Exports every retained Ora and plugin log as one ZIP so users can attach it to a report.
 * Renders nothing when the host cannot export so the web shell shows no dead button.
 */
export function DiagnosticLogsSettings() {
  const { t } = useTranslation();
  const diagnosticExport = useDiagnosticExport();
  if (diagnosticExport === undefined) return null;

  return (
    <section
      className="border-t border-border pt-4"
      aria-labelledby="diagnostic-logs-title"
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <IconFileZip className="hidden size-4 shrink-0 text-muted-foreground sm:block" />
        <div className="min-w-0 flex-1">
          <p id="diagnostic-logs-title" className="text-sm font-medium">
            {t("settings.privacy.exportLogs")}
          </p>
          <p className="mt-1 text-xs leading-5 text-muted-foreground">
            {t("settings.privacy.exportLogsDescription")}
          </p>
          <p className="mt-1 text-xs leading-5 text-muted-foreground">
            {t("settings.privacy.exportLogsNotice")}
          </p>
        </div>
        <Button
          size="sm"
          variant="outline"
          className="shrink-0"
          disabled={diagnosticExport.isExporting}
          onClick={() => void diagnosticExport.exportLogs()}
        >
          {diagnosticExport.isExporting
            ? t("settings.privacy.exportLogsInProgress")
            : t("settings.privacy.exportLogsButton")}
        </Button>
      </div>
    </section>
  );
}
