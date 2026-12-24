import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  IconCircleCheck,
  IconCircleDashed,
  IconCircleX,
  IconLoader2,
} from "@tabler/icons-react";
import type {
  RemoteConnection,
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

/** In the order they run. */
const STEPS: RemoteConnectionStep[] = [
  "checkConfig",
  "reach",
  "hostKey",
  "login",
  "checkSystem",
  "prepareHelper",
];

/** Between two steps that are known at once, so that they can be followed one by one. */
const STEP_INTERVAL_MS = 120;

/** How many steps are certainly behind an attempt that is still running. */
function passedSteps(connection: RemoteConnection | undefined) {
  if (connection === undefined) return 0;
  const { prompt, state } = connection;
  if (state.kind === "preparing") return STEPS.indexOf("checkSystem");
  if (prompt === null) return 0;
  // `ssh` asks for a secret only after it has checked whose server it is.
  return STEPS.indexOf(prompt.kind.kind === "hostKey" ? "hostKey" : "login");
}

/** How many steps a finished test has something to say about: up to the failed one, or all. */
function decidedSteps({ steps }: TestRemoteConnectionResponse) {
  const failed = steps.findIndex(({ outcome }) => outcome === "failed");
  return failed === -1 ? steps.length : failed + 1;
}

/**
 * Shows every step of a connection test, from its start on; the failed one carries the reason.
 *
 * A step is marked once it is certain, and those that become certain together one after another.
 * Has to be keyed by the test, so that nothing of the previous one is left.
 */
export function TestReport({
  connection,
  report,
}: {
  /** What is being tested, which tells how far a running test has come. */
  connection: RemoteConnection | undefined;
  /** Null while the test runs. */
  report: TestRemoteConnectionResponse | null;
}) {
  const { t } = useTranslation();
  const result = useRef<HTMLDivElement>(null);
  const [known, setKnown] = useState(0);
  const [shown, setShown] = useState(0);
  // Kept, because the connection goes back to an earlier state once a question is answered.
  const latest =
    report === null ? passedSteps(connection) : decidedSteps(report);
  if (latest > known) setKnown(latest);
  useEffect(() => {
    if (shown >= known) return undefined;
    const timer = setTimeout(
      () => setShown((count) => count + 1),
      STEP_INTERVAL_MS,
    );
    return () => clearTimeout(timer);
  }, [known, shown]);
  const isDone = report !== null && shown >= decidedSteps(report);
  // It appears below a form that already fills the dialog, and grows with the reason.
  useEffect(() => {
    result.current?.scrollIntoView?.({ block: "nearest" });
  }, [isDone]);

  const rows =
    report?.steps ??
    STEPS.map((step) => ({ step, outcome: "passed" as const }));
  return (
    <div
      ref={result}
      role="status"
      className="space-y-2 rounded-md border border-border/70 p-3"
    >
      <ol className="space-y-1.5">
        {rows.map(({ step, outcome }, index) => {
          const isShown = isDone || index < shown;
          return (
            <li key={step} className="flex gap-2 text-sm">
              <span className="mt-0.5">
                {ICONS[isShown ? outcome : "notReached"]}
              </span>
              <div className="min-w-0 flex-1 space-y-1">
                <div className="flex justify-between gap-2">
                  <span
                    className={isShown ? undefined : "text-muted-foreground"}
                  >
                    {t(`remote.step.${step}`)}
                  </span>
                  {isShown && (
                    <span className="shrink-0 text-xs text-muted-foreground">
                      {t(`remote.outcome.${outcome}`)}
                    </span>
                  )}
                </div>
                {isDone && report.failure?.step === step && (
                  <FailureText
                    failure={report.failure}
                    // Ora may go on by itself after the test of a saved connection.
                    state={
                      connection?.state.kind === "reconnecting"
                        ? connection.state
                        : null
                    }
                  />
                )}
                {isDone &&
                  step === "prepareHelper" &&
                  report.server !== null && (
                    <LogoutCleanupHint server={report.server} />
                  )}
              </div>
            </li>
          );
        })}
      </ol>
      {!isDone && (
        <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <IconLoader2 className="size-3.5 animate-spin" aria-hidden />
          {t("remote.action.testing")}
        </p>
      )}
      {isDone && report.failure === null && (
        <p className="text-xs text-muted-foreground">
          {t("remote.test.passed")}
        </p>
      )}
    </div>
  );
}
