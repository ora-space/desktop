import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  IconCurrentLocation,
  IconPlayerStop,
  IconX,
} from "@tabler/icons-react";
import type { RemoteOperation, RemoteProcess } from "@ora/contracts";
import { Button } from "@ora/ui";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import {
  useRemoteOperations,
  useRemoteOutput,
  useStopRemoteOperation,
} from "../../state/hooks/use-remote-operations";
import type { RemoteWorkspace } from "../../state/hooks/use-remote-workspace";
import { useOperationNotes } from "../chat/operation-notes";
import { ConnectionStateLabel } from "../remote-connection/connection-text";
import {
  formatDuration,
  isUnconfirmed,
  useBackgroundTasks,
} from "./background-tasks";

/** The commands a session runs on its server, with the output of the one that is chosen. */
export function BackgroundTasksPanel({
  sessionId,
  remote,
  toolbar,
  onLocate,
}: {
  sessionId: string | null;
  remote: RemoteWorkspace;
  toolbar: ReactNode;
  /** Shows the card in the conversation. */
  onLocate: (operationId: string) => void;
}) {
  const { t } = useTranslation();
  const operations = useRemoteOperations(sessionId);
  const { tasks, now } = useBackgroundTasks(operations.data);
  const [chosen, setChosen] = useState<string | null>(null);
  const all = [...tasks.running, ...tasks.ended];
  const shown = all.find((task) => task.id === chosen);
  const unconfirmed = isUnconfirmed(remote, operations.data);
  const server = operations.data?.server ?? remote.connection?.name ?? "";
  return (
    <section
      aria-label={t("backgroundTasks.title")}
      className="flex h-full min-h-0 flex-col bg-background"
    >
      <header className="flex h-12 shrink-0 items-center gap-2 border-b border-border px-3">
        <h2 className="min-w-0 flex-1 truncate text-sm font-medium">
          {t("backgroundTasks.title")}
        </h2>
        {toolbar}
      </header>
      {remote.connection !== undefined && !remote.isConnected && (
        <div className="flex shrink-0 flex-col gap-1 border-b border-border px-3 py-2 text-xs text-muted-foreground">
          <ConnectionStateLabel state={remote.connection.state} />
          <p>{t("backgroundTasks.away")}</p>
        </div>
      )}
      {all.length === 0 ? (
        <p className="p-4 text-xs text-muted-foreground">
          {t("backgroundTasks.empty")}
        </p>
      ) : (
        <ul className="min-h-0 flex-1 overflow-y-auto">
          {all.map((task) => (
            <Task
              key={task.id}
              task={task}
              server={server}
              now={now}
              isChosen={task.id === chosen}
              isConnected={remote.isConnected}
              isUnconfirmed={unconfirmed}
              onChoose={() =>
                setChosen((id) => (id === task.id ? null : task.id))
              }
              onLocate={() => onLocate(task.id)}
            />
          ))}
        </ul>
      )}
      {shown !== undefined && sessionId !== null && (
        <TaskOutput
          key={shown.id}
          sessionId={sessionId}
          task={shown}
          onClose={() => setChosen(null)}
        />
      )}
    </section>
  );
}

function Task({
  task,
  server,
  now,
  isChosen,
  isConnected,
  isUnconfirmed,
  onChoose,
  onLocate,
}: {
  task: RemoteOperation;
  server: string;
  now: number;
  isChosen: boolean;
  isConnected: boolean;
  isUnconfirmed: boolean;
  onChoose: () => void;
  onLocate: () => void;
}) {
  const { t } = useTranslation();
  const showError = useContractErrorToast();
  const notes = useOperationNotes(task);
  const stop = useStopRemoteOperation(task.sessionId ?? "");
  const isStopping = task.stop?.pending === true && task.mayRun;
  const end = (also: RemoteProcess[]) =>
    stop.mutate(
      {
        operationId: task.id,
        also: also.map(({ pid, startTicks }) => ({ pid, startTicks })),
      },
      { onError: (error) => showError(error) },
    );
  const command = task.subject.kind === "command" ? task.subject.command : "";
  // Of a command whose record nobody can read any more only the processes are known. It is still
  // listed, so that it can be stopped, and the row says why it has no text.
  const name = command === "" ? t("backgroundTasks.unreadable") : command;
  const uncertain = task.processes.filter((process) => !process.certain);
  return (
    <li
      data-background-task={task.id}
      className={`border-b border-border/60 px-3 py-2 text-xs ${isChosen ? "bg-muted/60" : ""}`}
    >
      <div className="flex items-start gap-2">
        <button
          type="button"
          aria-expanded={isChosen}
          onClick={onChoose}
          className="min-w-0 flex-1 text-left"
        >
          <span
            className={`line-clamp-2 break-all ${command === "" ? "italic text-muted-foreground" : "font-mono"}`}
            title={name}
          >
            {name}
          </span>
          <span
            className={`mt-1 block break-words ${task.state.kind === "unknown" ? "text-amber-700 dark:text-amber-400" : "text-muted-foreground"}`}
          >
            {[
              isStopping
                ? t("backgroundTasks.stopping")
                : t(`chat.hostNotes.state.${task.state.kind}`),
              ...notes,
              ...(isUnconfirmed && task.mayRun
                ? [t("chat.remoteCall.unconfirmed")]
                : []),
              server,
              formatDuration((task.finishedAt ?? now) - task.createdAt),
            ].join(" · ")}
          </span>
        </button>
        <Button
          type="button"
          size="icon-sm"
          variant="ghost"
          aria-label={t("backgroundTasks.locate")}
          title={t("backgroundTasks.locate")}
          onClick={onLocate}
        >
          <IconCurrentLocation />
        </Button>
        {task.mayRun && (
          <Button
            type="button"
            size="icon-sm"
            variant="ghost"
            aria-label={t("backgroundTasks.stop")}
            title={t("backgroundTasks.stop")}
            disabled={isStopping || stop.isPending}
            onClick={() => end([])}
          >
            <IconPlayerStop />
          </Button>
        )}
      </div>
      {isStopping && !isConnected && (
        <p className="mt-1 text-muted-foreground">
          {t("backgroundTasks.stopLater")}
        </p>
      )}
      {uncertain.length > 0 && (
        <div className="mt-2 flex flex-col gap-1">
          <p className="text-muted-foreground">
            {t("backgroundTasks.uncertain")}
          </p>
          {uncertain.map((process) => (
            <div
              key={`${process.pid}-${process.startTicks}`}
              className="flex items-center gap-2"
            >
              <span
                className="min-w-0 flex-1 truncate font-mono"
                title={process.commandLine}
              >
                {process.pid} {process.commandLine}
              </span>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="h-6 px-2 text-[11px]"
                disabled={!isConnected || stop.isPending}
                onClick={() => end([process])}
              >
                {t("backgroundTasks.end")}
              </Button>
            </div>
          ))}
        </div>
      )}
    </li>
  );
}

function TaskOutput({
  sessionId,
  task,
  onClose,
}: {
  sessionId: string;
  task: RemoteOperation;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { data, isError } = useRemoteOutput(sessionId, task);
  const output = data?.output;
  const streams =
    output?.kind === "kept"
      ? ([
          ["stdout", output.stdout],
          ["stderr", output.stderr],
        ] as const)
      : [];
  const printed = streams.filter(([, stream]) => stream.text !== "");
  const message = isError
    ? t("backgroundTasks.output.failed", { detail: "" })
    : output === undefined
      ? t("backgroundTasks.output.loading")
      : output.kind === "failed"
        ? t("backgroundTasks.output.failed", { detail: output.detail })
        : output.kind === "kept"
          ? printed.length === 0
            ? t("backgroundTasks.output.none")
            : null
          : t(`backgroundTasks.output.${output.kind}`);
  return (
    <div
      role="region"
      aria-label={t("backgroundTasks.output.title")}
      className="flex h-1/2 min-h-0 shrink-0 flex-col border-t border-border"
    >
      <div className="flex shrink-0 items-center px-3 py-1 text-xs font-medium">
        <span className="flex-1">{t("backgroundTasks.output.title")}</span>
        <Button
          type="button"
          size="icon-sm"
          variant="ghost"
          aria-label={t("backgroundTasks.output.close")}
          onClick={onClose}
        >
          <IconX />
        </Button>
      </div>
      {/* Reversed, so that it stays at the end while more is printed. */}
      <div className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto px-3 pb-3">
        <div className="mb-auto">
          {message !== null && (
            <p className="text-xs text-muted-foreground">{message}</p>
          )}
          {printed.map(([name, stream]) => (
            <div key={name}>
              {(name === "stderr" || stream.isCut) && (
                <p className="pt-2 text-[11px] text-muted-foreground">
                  {[
                    name,
                    ...(stream.isCut ? [t("backgroundTasks.output.cut")] : []),
                  ].join(" · ")}
                </p>
              )}
              <pre
                data-selectable
                className="whitespace-pre-wrap break-all font-mono text-[11px] leading-5"
              >
                {stream.text}
              </pre>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
