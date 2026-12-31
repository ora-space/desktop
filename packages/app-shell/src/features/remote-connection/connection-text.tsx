import { useTranslation } from "react-i18next";
import { cn } from "@ora/ui";
import type {
  RemoteConnectionDependent,
  RemoteConnectionFailure,
  RemoteConnectionState,
  RemoteServer,
} from "@ora/contracts";

const STATE_COLOR: Record<RemoteConnectionState["kind"], string> = {
  disconnected: "bg-muted-foreground/40",
  connecting: "bg-amber-500",
  awaitingInput: "bg-amber-500",
  preparing: "bg-amber-500",
  connected: "bg-emerald-500",
  reconnecting: "bg-amber-500",
  loginRequired: "bg-amber-500",
  failed: "bg-destructive",
};

/** The state in words, with a color that only repeats them. */
export function ConnectionStateLabel({
  state,
}: {
  state: RemoteConnectionState;
}) {
  const { t } = useTranslation();
  return (
    <span className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap text-xs text-muted-foreground">
      <span
        aria-hidden
        className={cn("size-2 rounded-full", STATE_COLOR[state.kind])}
      />
      {t(`remote.state.${state.kind}`)}
    </span>
  );
}

/** What comes next, where the reason alone does not say it. */
function nextStep(
  { temporary }: RemoteConnectionFailure,
  state: RemoteConnectionState | null,
) {
  switch (state?.kind) {
    case "reconnecting":
      return "remote.next.reconnecting";
    case "loginRequired":
      // Every reason that leads here asks for the login itself.
      return null;
    default:
      if (!temporary) return null;
      return state === null ? "remote.next.later" : "remote.next.retry";
  }
}

/** What went wrong and what helps; the technical text stays folded away. */
export function FailureText({
  failure,
  state,
}: {
  failure: RemoteConnectionFailure;
  /** Where the failure left the connection; null for an attempt that only had to be tried. */
  state: RemoteConnectionState | null;
}) {
  const { t } = useTranslation();
  const next = nextStep(failure, state);
  return (
    <div className="space-y-1 text-xs leading-5">
      <p className="text-destructive">
        {t(`remote.reason.${failure.reason}`)}
        {next !== null && ` ${t(next)}`}
      </p>
      {failure.detail !== null && (
        <details className="text-muted-foreground">
          <summary className="cursor-pointer">
            {t("remote.failure.detail")}
          </summary>
          <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words">
            {failure.detail}
          </pre>
        </details>
      )}
    </div>
  );
}

/** Tells beforehand that long commands may not survive a lost connection. */
export function LogoutCleanupHint({ server }: { server: RemoteServer }) {
  const { t } = useTranslation();
  if (server.logoutCleanup === "keepsProcesses") return null;
  return (
    <p className="text-xs leading-5 text-amber-700 dark:text-amber-400">
      {t(`remote.cleanup.${server.logoutCleanup}`)}
    </p>
  );
}

/** Names what uses a connection. */
export function DependentList({
  dependents,
}: {
  dependents: RemoteConnectionDependent[];
}) {
  const { t } = useTranslation();
  return (
    <ul className="max-h-40 list-disc space-y-1 overflow-y-auto pl-4 text-sm">
      {dependents.map((dependent) => (
        <li key={`${dependent.kind}:${dependent.id}`} className="break-words">
          {dependent.kind === "project"
            ? t("remote.dependent.project", { name: dependent.name })
            : t("remote.dependent.session", {
                title: dependent.title ?? t("remote.dependent.untitled"),
                project: dependent.projectName,
              })}
        </li>
      ))}
    </ul>
  );
}
