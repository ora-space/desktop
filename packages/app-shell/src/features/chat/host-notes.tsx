import { useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconChevronDown, IconServer } from "@tabler/icons-react";
import type { ChatHostNote } from "@ora/chat";
import type { RemoteOperation } from "@ora/contracts";
import { remoteNews } from "./latest-operations";
import { OperationNavigation, useOperationNotes } from "./operation-notes";

/**
 * What Ora told the agent, as entries of the conversation instead of words of the user.
 *
 * Each entry is closed at first and opens to the exact text that was sent.
 */
export function HostNotes({ notes }: { notes: ChatHostNote[] }) {
  const { t } = useTranslation();
  if (notes.length === 0) return null;
  return (
    <section data-host-notes className="flex flex-col gap-1 py-2">
      {notes.length > 1 && (
        <p className="px-1 text-xs text-muted-foreground">
          {t("chat.hostNotes.title", { count: notes.length })}
        </p>
      )}
      {notes.map((note, index) => (
        <HostNote key={index} note={note} />
      ))}
    </section>
  );
}

function HostNote({ note }: { note: ChatHostNote }) {
  const { t } = useTranslation();
  const navigate = useContext(OperationNavigation);
  const [open, setOpen] = useState(false);
  const topic = remoteNews(note)?.topic;
  return (
    <div
      data-host-note
      className="rounded-md border border-border bg-muted/30 text-xs"
    >
      <div className="flex min-w-0 items-center gap-2 px-2.5 py-1.5">
        <IconServer
          className="size-3.5 shrink-0 text-muted-foreground"
          aria-hidden="true"
        />
        {topic?.kind === "operation" ? (
          <OperationSummary
            operation={topic.operation}
            onNavigate={navigate && (() => navigate(topic.operation.id))}
          />
        ) : (
          <span className="min-w-0 flex-1 truncate">
            {topic === undefined
              ? t("chat.hostNotes.other")
              : [
                  t(
                    topic.usable
                      ? "chat.hostNotes.serverUsable"
                      : "chat.hostNotes.serverAway",
                  ),
                  t("chat.hostNotes.missedCalls", {
                    count: topic.calls.length,
                  }),
                ].join(" · ")}
          </span>
        )}
        <button
          type="button"
          aria-expanded={open}
          aria-label={t("chat.hostNotes.show")}
          title={t("chat.hostNotes.show")}
          onClick={() => setOpen((value) => !value)}
          className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-muted"
        >
          <IconChevronDown
            className={`size-3.5 transition-transform motion-reduce:transition-none ${open ? "rotate-180" : ""}`}
          />
        </button>
      </div>
      {open && (
        <pre
          data-selectable
          className="max-h-72 overflow-auto whitespace-pre-wrap break-words border-t border-border px-2.5 py-2 font-mono text-[11px] leading-5"
        >
          {note.text}
        </pre>
      )}
    </div>
  );
}

/** Which operation it is about, and how it stood when the agent was told. */
function OperationSummary({
  operation,
  onNavigate,
}: {
  operation: RemoteOperation;
  onNavigate: (() => void) | null;
}) {
  const { t } = useTranslation();
  const notes = useOperationNotes(operation);
  const { subject, state } = operation;
  const name = subject.kind === "command" ? subject.command : subject.path;
  const className = "min-w-0 truncate text-left font-mono";
  return (
    <>
      {onNavigate === null ? (
        <span className={className} title={name}>
          {name}
        </span>
      ) : (
        <button
          type="button"
          title={`${name}\n${t("chat.hostNotes.navigate")}`}
          onClick={onNavigate}
          className={`${className} hover:underline`}
        >
          {name}
        </button>
      )}
      <span
        className={`mr-auto max-w-2/3 shrink-0 truncate ${state.kind === "unknown" ? "text-amber-700 dark:text-amber-400" : "text-muted-foreground"}`}
      >
        {[t(`chat.hostNotes.state.${state.kind}`), ...notes].join(" · ")}
      </span>
    </>
  );
}
