import {
  LocalTransportError,
  RemoteContractError,
  UnknownRemoteError,
} from "@ora/contracts";
import { toast } from "@ora/ui";
import { useCallback, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { localizeContractError } from "../../i18n/contract-error";
import {
  useOptionalPlatform,
  type DiagnosticExportOptions,
} from "../../platform";

/** Delay before showing an in-progress toast so quick exports never flash a loading indicator. */
export const DIAGNOSTIC_EXPORT_LOADING_DELAY_MS = 1500;

/**
 * Whether an export is running anywhere in the app. The host admits one export at a time, so
 * every entry point shares this flag and disables itself instead of racing a second request.
 */
let exportInProgress = false;
let nextToastSequence = 0;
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

function isLocalizedContractFailure(error: unknown): boolean {
  return (
    error instanceof RemoteContractError ||
    error instanceof UnknownRemoteError ||
    error instanceof LocalTransportError
  );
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
  const platform = useOptionalPlatform();
  const diagnosticLogs = platform?.diagnosticLogs;
  const locationActions = platform?.locationActions;
  const isExporting = useSyncExternalStore(subscribe, () => exportInProgress);

  const run = useCallback(
    async (
      kind: "logs" | "session",
      start: (options: DiagnosticExportOptions) => Promise<string | null>,
    ) => {
      if (exportInProgress) return;
      setExportInProgress(true);
      const toastId = `diagnostic-export-${++nextToastSequence}`;
      let loadingTimer: ReturnType<typeof setTimeout> | undefined;
      let loadingShown = false;

      const clearLoadingTimer = () => {
        if (loadingTimer !== undefined) {
          clearTimeout(loadingTimer);
          loadingTimer = undefined;
        }
      };

      const options: DiagnosticExportOptions = {
        onExportStart: () => {
          clearLoadingTimer();
          loadingTimer = setTimeout(() => {
            loadingShown = true;
            toast.loading(t("errors.diagnosticsExporting"), { id: toastId });
          }, DIAGNOSTIC_EXPORT_LOADING_DELAY_MS);
        },
      };

      try {
        const savedPath = await start(options);
        clearLoadingTimer();
        if (savedPath === null) {
          if (loadingShown) toast.dismiss(toastId);
          return;
        }
        const title =
          kind === "logs"
            ? t("errors.logsExported")
            : t("errors.diagnosticsExported");
        const action =
          locationActions?.canRevealInFileManager === true
            ? {
                label: t("errors.diagnosticsShowInFolder"),
                onClick: () => {
                  void locationActions.open("explorer", savedPath).catch(() => {
                    toast.error(t("errors.diagnosticsRevealFailed"), {
                      description: savedPath,
                    });
                  });
                },
              }
            : undefined;
        toast.success(title, {
          id: loadingShown ? toastId : undefined,
          description: savedPath,
          action,
        });
      } catch (error) {
        clearLoadingTimer();
        const message = isLocalizedContractFailure(error)
          ? localizeContractError(error, t)
          : t("errors.diagnosticsExportFailed");
        toast.error(message, {
          id: loadingShown ? toastId : undefined,
        });
      } finally {
        clearLoadingTimer();
        setExportInProgress(false);
      }
    },
    [locationActions, t],
  );

  const exportLogs = useCallback(async () => {
    if (diagnosticLogs === undefined) return;
    await run("logs", (options) => diagnosticLogs.exportLogs(options));
  }, [diagnosticLogs, run]);

  const exportSession = useCallback(
    async (sessionId: string) => {
      if (diagnosticLogs === undefined) return;
      await run("session", (options) =>
        diagnosticLogs.exportSessionDiagnostics(sessionId, options),
      );
    },
    [diagnosticLogs, run],
  );

  return diagnosticLogs === undefined
    ? undefined
    : { isExporting, exportLogs, exportSession };
}
