import { toast } from "@ora/ui";
import { useCallback, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { useOptionalPlatform } from "../../platform";

/**
 * Whether an export is running anywhere in the app. The host admits one export at a time, so
 * every entry point shares this flag and disables itself instead of racing a second request.
 */
let exportInProgress = false;
const listeners = new Set<() => void>();

function setExportInProgress(next: boolean): void {
  exportInProgress = next;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Drives diagnostic ZIP exports and reports their outcome through shared toasts. */
export interface DiagnosticExportController {
  /** True while any export, started from any entry point, is still running. */
  readonly isExporting: boolean;
  /** Exports every retained Ora and plugin log; a dismissed save dialog completes silently. */
  readonly exportLogs: () => Promise<void>;
  /** Exports the logs plus one session's raw history. */
  readonly exportSession: (sessionId: string) => Promise<void>;
}

/**
 * Shares the diagnostic export between Settings, the session information panel and the error
 * toast action so all show identical messaging. Returns `undefined` when the host cannot export
 * (for example the web shell) so callers hide the affordance.
 */
export function useDiagnosticExport(): DiagnosticExportController | undefined {
  const { t } = useTranslation();
  const diagnosticLogs = useOptionalPlatform()?.diagnosticLogs;
  const isExporting = useSyncExternalStore(subscribe, () => exportInProgress);

  const run = useCallback(
    async (start: () => Promise<boolean>) => {
      if (exportInProgress) return;
      setExportInProgress(true);
      try {
        if (await start()) toast.success(t("errors.diagnosticsExported"));
      } catch {
        toast.error(t("errors.diagnosticsExportFailed"));
      } finally {
        setExportInProgress(false);
      }
    },
    [t],
  );

  const exportLogs = useCallback(async () => {
    if (diagnosticLogs === undefined) return;
    await run(() => diagnosticLogs.exportLogs());
  }, [diagnosticLogs, run]);

  const exportSession = useCallback(
    async (sessionId: string) => {
      if (diagnosticLogs === undefined) return;
      await run(() => diagnosticLogs.exportSessionDiagnostics(sessionId));
    },
    [diagnosticLogs, run],
  );

  return diagnosticLogs === undefined
    ? undefined
    : { isExporting, exportLogs, exportSession };
}
