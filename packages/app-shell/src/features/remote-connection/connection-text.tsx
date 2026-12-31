import { useTranslation } from "react-i18next";
import { cn } from "@ora/ui";
import { IconFolder, IconMessageCircle } from "@tabler/icons-react";
import type {
  RemoteConnectionDependent,
  RemoteConnectionFailure,
  RemoteConnectionState,
  RemoteServer,
} from "@ora/contracts";
import { OverflowText } from "../../components/overflow-text";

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

/** A project that uses a connection, with those of its sessions that do. */
interface DependentProject {
  id: string;
  name: string;
  sessions: { id: string; title: string | null }[];
}

/** Puts each session under its project, in the order in which the host names them. */
function dependentProjects(
  dependents: RemoteConnectionDependent[],
): DependentProject[] {
  const projects = new Map<string, DependentProject>();
  const projectOf = (id: string, name: string) => {
    const known = projects.get(id);
    if (known !== undefined) return known;
    const added = { id, name, sessions: [] };
    projects.set(id, added);
    return added;
  };
  for (const dependent of dependents) {
    if (dependent.kind === "project") projectOf(dependent.id, dependent.name);
    else
      projectOf(dependent.projectId, dependent.projectName).sessions.push({
        id: dependent.id,
        title: dependent.title,
      });
  }
  return [...projects.values()];
}

/**
 * Names what uses a connection: each project, and under it the sessions. A long list scrolls
 * inside its frame, and each entry keeps to one line so that several show at once; the whole of
 * a long name appears on hover.
 */
export function DependentList({
  dependents,
}: {
  dependents: RemoteConnectionDependent[];
}) {
  const { t } = useTranslation();
  return (
    <ul
      aria-label={t("remote.dependent.list")}
      className="max-h-40 space-y-1.5 overflow-y-auto rounded-md border border-border px-2.5 py-2 text-sm"
    >
      {dependentProjects(dependents).map((project) => (
        <li key={project.id}>
          <div className="flex min-w-0 items-center gap-1.5 font-medium">
            <IconFolder
              className="size-4 shrink-0 text-muted-foreground"
              role="img"
              aria-label={t("remote.dependent.project")}
            />
            <OverflowText text={project.name} />
          </div>
          {project.sessions.length > 0 && (
            <ul className="mt-1 ml-2 space-y-1 border-l border-border pl-3.5">
              {project.sessions.map((session) => (
                <li
                  key={session.id}
                  className="flex min-w-0 items-center gap-1.5 text-muted-foreground"
                >
                  <IconMessageCircle
                    className="size-3.5 shrink-0"
                    role="img"
                    aria-label={t("remote.dependent.session")}
                  />
                  <OverflowText
                    text={session.title ?? t("remote.dependent.untitled")}
                  />
                </li>
              ))}
            </ul>
          )}
        </li>
      ))}
    </ul>
  );
}
