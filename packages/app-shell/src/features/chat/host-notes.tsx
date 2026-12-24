import { useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconChevronRight, IconCurrentLocation } from "@tabler/icons-react";
import type { ChatHostNote } from "@ora/chat";
import type { RemoteNewsTopic, RemoteOperation } from "@ora/contracts";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@ora/ui";
import { remoteNews } from "./latest-operations";
import { OperationNavigation, useOperationResult } from "./operation-notes";

const LINE_CLASS =
  "flex min-h-7 w-full min-w-0 items-center gap-1.5 rounded-sm py-1 text-left outline-none transition-colors duration-200 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50";

/**
 * What Ora told the agent, as messages the agent received instead of words of the user.
 *
 * They arrive while the agent works or between its turns, so they stand by themselves and are
 * never part of a group of tool calls. They are as quiet as the time of a message, so that they
 * are taken neither for a call nor for something the user or the agent said. Those that came
 * together are one line. Each entry is closed at first and opens to the exact text that was sent.
 */
export function HostNotes({ notes }: { notes: ChatHostNote[] }) {
  if (notes.length === 0) return null;
  return (
    <section data-host-notes className="py-1.5 text-xs text-muted-foreground">
      {notes.length === 1 ? (
        <HostNote note={notes[0]!} isAlone />
      ) : (
        <HostNoteGroup notes={notes} />
      )}
    </section>
  );
}

function HostNoteGroup({ notes }: { notes: ChatHostNote[] }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const unknown = notes.filter((note) => {
    const topic = remoteNews(note)?.topic;
    return (
      topic?.kind === "operation" && topic.operation.state.kind === "unknown"
    );
  }).length;
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger className={LINE_CLASS}>
        <span className="min-w-0 truncate">
          {t("chat.hostNotes.receivedMany", { count: notes.length })}
        </span>
        {unknown > 0 && (
          <span className="shrink-0 text-amber-700 dark:text-amber-400">
            {t("chat.hostNotes.unknownAmong", { count: unknown })}
          </span>
        )}
        <Chevron open={open} />
      </CollapsibleTrigger>
      <CollapsibleContent className="pl-3">
        {notes.map((note, index) => (
          <HostNote key={index} note={note} isAlone={false} />
        ))}
      </CollapsibleContent>
    </Collapsible>
  );
}

/** One that stands alone also says that it is a message, which the line of a group does for all. */
function HostNote({ note, isAlone }: { note: ChatHostNote; isAlone: boolean }) {
  const [open, setOpen] = useState(false);
  const topic = remoteNews(note)?.topic;
  return (
    <Collapsible data-host-note open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger className={LINE_CLASS}>
        {topic?.kind === "operation" ? (
          <OperationSummary operation={topic.operation} isAlone={isAlone} />
        ) : (
          <ServerSummary topic={topic} isAlone={isAlone} />
        )}
        <Chevron open={open} />
      </CollapsibleTrigger>
      <CollapsibleContent>
        <div className="space-y-1.5 py-1 pl-3">
          {topic?.kind === "operation" && (
            <LocateOperation id={topic.operation.id} />
          )}
          <pre
            data-selectable
            className="max-h-72 overflow-auto whitespace-pre-wrap break-words font-mono text-[11px] leading-5"
          >
            {note.text}
          </pre>
        </div>
      </CollapsibleContent>
    </Collapsible>
  );
}

function Chevron({ open }: { open: boolean }) {
  return (
    <IconChevronRight
      className={`size-3.5 shrink-0 transition-transform motion-reduce:transition-none ${open ? "rotate-90" : ""}`}
      aria-hidden="true"
    />
  );
}

/** Which operation it is about, and how it stood when the agent was told. */
function OperationSummary({
  operation,
  isAlone,
}: {
  operation: RemoteOperation;
  isAlone: boolean;
}) {
  const { t } = useTranslation();
  const result = useOperationResult(operation);
  const { subject, state } = operation;
  const name = subject.kind === "command" ? subject.command : subject.path;
  const about =
    subject.kind !== "command"
      ? "file"
      : subject.background
        ? "backgroundCommand"
        : "command";
  const news = [
    t(`chat.hostNotes.about.${about}`, {
      state: t(`chat.hostNotes.state.${state.kind}`),
    }),
    ...result,
  ].join(" · ");
  return (
    <>
      <span
        className={`max-w-2/3 shrink-0 truncate ${state.kind === "unknown" ? "text-amber-700 dark:text-amber-400" : ""}`}
      >
        {isAlone ? t("chat.hostNotes.received", { news }) : news}
      </span>
      <span
        className="min-w-0 truncate font-mono text-[11px] opacity-80"
        title={name}
      >
        {name}
      </span>
    </>
  );
}

/** That the server can or cannot be used, and how many calls came to nothing. */
function ServerSummary({
  topic,
  isAlone,
}: {
  topic: Extract<RemoteNewsTopic, { kind: "missedCalls" }> | undefined;
  isAlone: boolean;
}) {
  const { t } = useTranslation();
  if (topic === undefined)
    return (
      <span className="min-w-0 truncate">{t("chat.hostNotes.other")}</span>
    );
  const news = [
    t(
      topic.usable
        ? "chat.hostNotes.serverUsable"
        : "chat.hostNotes.serverAway",
    ),
    t("chat.hostNotes.missedCalls", { count: topic.calls.length }),
  ].join(" · ");
  return (
    <span className="min-w-0 truncate">
      {isAlone ? t("chat.hostNotes.received", { news }) : news}
    </span>
  );
}

/** Leads to the card of the operation, which can be far up in the conversation. */
function LocateOperation({ id }: { id: string }) {
  const { t } = useTranslation();
  const navigate = useContext(OperationNavigation);
  if (navigate === null) return null;
  return (
    <button
      type="button"
      onClick={() => navigate(id)}
      className="flex items-center gap-1 rounded-sm text-[11px] outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50"
    >
      <IconCurrentLocation className="size-3.5 shrink-0" aria-hidden="true" />
      {t("chat.hostNotes.navigate")}
    </button>
  );
}
