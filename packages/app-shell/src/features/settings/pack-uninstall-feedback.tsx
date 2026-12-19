import type { UninstallPackResponse } from "@ora/contracts";
import { toast } from "@ora/ui";
import type { TFunction } from "i18next";

/** A global toast survives removal of the pack card and the confirmation dialog. */
export function showPackUninstallOutcome(
  outcome: UninstallPackResponse,
  t: TFunction,
) {
  const failures = outcome.hookDeinitReports.filter(
    (report) => report.outcome.state === "failed",
  );
  const failed = outcome.failed;
  const retained = outcome.hookConfigurationRetainedMemberIds;
  if (failed !== null || failures.length > 0) {
    toast.error(
      failed !== null
        ? t("settings.plugins.packUninstallPartial", {
            member: failed.memberId,
            code:
              failed.errorCode === "plugin_uninstall_directory_occupied"
                ? t("errors.plugin_uninstall_directory_occupied")
                : failed.errorCode,
          })
        : t("settings.plugins.packUninstallHookCleanupFailed"),
      {
        duration: Number.POSITIVE_INFINITY,
        closeButton: true,
        description: (
          <div className="space-y-2">
            {failed !== null && (
              <p>{t("settings.plugins.packUninstallRetry")}</p>
            )}
            {failures.length === 0 && outcome.hookDeinitReports.length > 0 && (
              <p>{t("settings.plugins.packUninstallHookRestart")}</p>
            )}
            {retained.map((member) => (
              <p key={member}>
                {t("settings.plugins.packUninstallHookNoDeinit", { member })}
              </p>
            ))}
            {failures.length > 0 && (
              <details>
                <summary>
                  {t("settings.plugins.packUninstallHookCleanupDetails")}
                </summary>
                <p>{t("settings.plugins.packUninstallHookManualCleanup")}</p>
                <ul className="list-disc pl-4">
                  {failures.map((report) => (
                    <li key={report.pluginId} className="break-words">
                      <strong>{report.pluginId}</strong>
                      {report.outcome.state === "failed" && (
                        <p>{report.outcome.reason}</p>
                      )}
                      {report.output && (
                        <pre className="max-h-32 overflow-y-auto whitespace-pre-wrap">
                          {report.output}
                        </pre>
                      )}
                      {report.outputTruncated && (
                        <p>
                          {t(
                            "settings.plugins.packUninstallHookOutputTruncated",
                          )}
                        </p>
                      )}
                    </li>
                  ))}
                </ul>
              </details>
            )}
          </div>
        ),
      },
    );
  } else {
    toast.success(t("settings.plugins.packUninstallSuccess"), {
      description:
        [
          ...(outcome.hookDeinitReports.length > 0
            ? [t("settings.plugins.packUninstallHookRestart")]
            : []),
          ...retained.map((member) =>
            t("settings.plugins.packUninstallHookNoDeinit", { member }),
          ),
        ].join("\n") || undefined,
    });
  }
}
