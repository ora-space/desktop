import { useContext } from "react";
import { useTranslation } from "react-i18next";
import { IconAlertTriangle } from "@tabler/icons-react";
import type { RemoteOperation } from "@ora/contracts";
import { OperationNavigation, useOperationNotes } from "./operation-notes";

/**
 * Warns about operations of which nobody can say what became of them, until the agent knows.
 *
 * Their own cards may be far back in the conversation, and whether to do them again may be for the
 * user to decide.
 */
export function UnknownOutcomes({
  server,
  operations,
}: {
  server: string;
  operations: RemoteOperation[];
}) {
  const { t } = useTranslation();
  if (operations.length === 0) return null;
  return (
    <section
      role="alert"
      data-unknown-outcomes
      className="flex flex-col gap-1.5 rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs"
    >
      <p className="flex items-center gap-2 font-medium text-amber-800 dark:text-amber-300">
        <IconAlertTriangle className="size-3.5 shrink-0" aria-hidden="true" />
        <span className="min-w-0 break-words">
          {t("chat.unknownOutcomes.title", {
            server,
            count: operations.length,
          })}
        </span>
      </p>
      <ul className="flex flex-col gap-1">
        {operations.map((operation) => (
          <UnknownOutcome key={operation.id} operation={operation} />
        ))}
      </ul>
      <p className="text-muted-foreground">{t("chat.unknownOutcomes.hint")}</p>
    </section>
  );
}

function UnknownOutcome({ operation }: { operation: RemoteOperation }) {
  const { t } = useTranslation();
  const navigate = useContext(OperationNavigation);
  const notes = useOperationNotes(operation);
  const { subject, state } = operation;
  const name = subject.kind === "command" ? subject.command : subject.path;
  const cause =
    state.kind === "unknown"
      ? [t(`chat.unknownOutcomes.cause.${state.cause}`)]
      : [];
  return (
    <li className="flex min-w-0 items-center gap-2">
      <button
        type="button"
        title={`${name}\n${t("chat.hostNotes.navigate")}`}
        disabled={navigate === null}
        onClick={() => navigate?.(operation.id)}
        className="min-w-0 truncate text-left font-mono enabled:hover:underline"
      >
        {name}
      </button>
      <span className="mr-auto max-w-2/3 shrink-0 truncate text-muted-foreground">
        {[...cause, ...notes].join(" · ")}
      </span>
    </li>
  );
}
