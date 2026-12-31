import { createContext, useEffect, useState } from "react";
import type {
  ListRemoteOperationsResponse,
  RemoteOperation,
} from "@ora/contracts";
import type { RemoteWorkspace } from "../../state/hooks/use-remote-workspace";

/**
 * How long a foreground command runs at most before the agent gets its number and goes on without
 * it. Until then it is part of the agent's turn and not in the background. The host says which
 * commands were handed over earlier, but no longer knows after a restart.
 */
const FOREGROUND_LIMIT_MS = 45_000;

/** Where the list is shown, and which card of the conversation it wants to show. */
export interface BackgroundTasksPanel {
  isOpen: boolean;
  toggle: () => void;
  located: { operationId: string; request: number } | null;
}

/** Null where the workspace has no such list. */
export const BackgroundTasksContext =
  createContext<BackgroundTasksPanel | null>(null);

export interface BackgroundTasks {
  /** What may still run and can be stopped, the latest first. */
  running: RemoteOperation[];
  ended: RemoteOperation[];
}

/** Picks the commands of a session that outlived the call which started them. */
export function backgroundTasks(
  operations: RemoteOperation[],
  handedOver: string[],
  now: number,
): BackgroundTasks {
  const tasks = operations.filter(({ subject, ...operation }) => {
    if (subject.kind !== "command") return false;
    if (subject.background || leftSomething(operation)) return true;
    if (handedOver.includes(operation.id)) return true;
    const end = operation.finishedAt ?? now;
    return end - operation.createdAt >= FOREGROUND_LIMIT_MS;
  });
  tasks.sort((a, b) => b.createdAt - a.createdAt);
  return {
    running: tasks.filter((task) => task.mayRun),
    ended: tasks.filter((task) => !task.mayRun),
  };
}

function leftSomething(
  operation: Pick<RemoteOperation, "mayRun" | "finishedAt">,
): boolean {
  return operation.mayRun && operation.finishedAt !== null;
}

/** The background tasks as time goes by: a command that runs for long becomes one. */
export function useBackgroundTasks(
  work: ListRemoteOperationsResponse | undefined,
): {
  tasks: BackgroundTasks;
  now: number;
} {
  const operations = work?.operations ?? [];
  const [now, setNow] = useState(() => Date.now());
  const isTicking = operations.some((operation) => operation.mayRun);
  useEffect(() => {
    if (!isTicking) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [isTicking]);
  return {
    tasks: backgroundTasks(operations, work?.handedOver ?? [], now),
    now,
  };
}

/**
 * Whether what is known about running commands may be out of date, because the server cannot be asked
 * or Ora has not found out yet what became of them.
 */
export function isUnconfirmed(
  { connection, isConnected }: RemoteWorkspace,
  work: ListRemoteOperationsResponse | undefined,
): boolean {
  return (
    (connection !== undefined && !isConnected) || work?.checkProblem != null
  );
}

/** A duration for a list: `45s`, `3m 05s`, `2h 10m`. */
export function formatDuration(milliseconds: number): string {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  const pad = (value: number) => String(value).padStart(2, "0");
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${pad(seconds % 60)}s`;
  return `${Math.floor(minutes / 60)}h ${pad(minutes % 60)}m`;
}
