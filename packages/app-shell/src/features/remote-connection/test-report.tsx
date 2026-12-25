import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import {
  IconCircleCheck,
  IconCircleDashed,
  IconCircleX,
  IconLoader2,
} from "@tabler/icons-react";
import type {
  RemoteConnectionStep,
  TestRemoteConnectionResponse,
} from "@ora/contracts";
import { FailureText, LogoutCleanupHint } from "./connection-text";

const ICONS = {
  passed: <IconCircleCheck className="size-4 text-emerald-600" aria-hidden />,
  failed: <IconCircleX className="size-4 text-destructive" aria-hidden />,
  notReached: (
    <IconCircleDashed className="size-4 text-muted-foreground" aria-hidden />
  ),
};

/** In the order they run, to show what is tested before there is a result. */
const STEPS: RemoteConnectionStep[] = [
  "checkConfig",
  "reach",
  "hostKey",
  "login",
  "checkSystem",
  "prepareHelper",
];

/** Stands where the report will be while the test runs, in the same size. */
export function TestInProgress() {
  const { t } = useTranslation();
  return (
    <div
      role="status"
      className="space-y-2 rounded-md border border-border/70 p-3"
    >
      <ol className="space-y-1.5">
        {STEPS.map((step) => (
          <li key={step} className="flex gap-2 text-sm text-muted-foreground">
            <span className="mt-0.5">{ICONS.notReached}</span>
            {t(`remote.step.${step}`)}
          </li>
        ))}
      </ol>
      <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <IconLoader2 className="size-3.5 animate-spin" aria-hidden />
        {t("remote.action.testing")}
      </p>
    </div>
  );
}

/** Shows every step of a connection test; the failed one carries the reason. */
export function TestReport({
  report,
}: {
  report: TestRemoteConnectionResponse;
}) {
  const { t } = useTranslation();
  const result = useRef<HTMLDivElement>(null);
  // The result appears below a form that already fills the dialog.
  useEffect(() => {
    result.current?.scrollIntoView?.({ block: "nearest" });
  }, [report]);
  return (
    <div
      ref={result}
      role="status"
      className="space-y-2 rounded-md border border-border/70 p-3"
    >
      <ol className="space-y-1.5">
        {report.steps.map(({ step, outcome }) => (
          <li key={step} className="flex gap-2 text-sm">
            <span className="mt-0.5">{ICONS[outcome]}</span>
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex justify-between gap-2">
                <span>{t(`remote.step.${step}`)}</span>
                <span className="shrink-0 text-xs text-muted-foreground">
                  {t(`remote.outcome.${outcome}`)}
                </span>
              </div>
              {report.failure?.step === step && (
                <FailureText failure={report.failure} />
              )}
              {step === "prepareHelper" && report.server !== null && (
                <LogoutCleanupHint server={report.server} />
              )}
            </div>
          </li>
        ))}
      </ol>
      {report.failure === null && (
        <p className="text-xs text-muted-foreground">
          {t("remote.test.passed")}
        </p>
      )}
    </div>
  );
}
