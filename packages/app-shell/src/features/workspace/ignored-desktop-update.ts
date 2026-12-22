import { useSyncExternalStore } from "react";

const STORAGE_KEY = "ora.desktopUpdate.ignoredVersions";
const DEFERRED_KEY = "ora.desktopUpdate.deferredVersion";
const MAX_IGNORED_VERSIONS = 20;
let sessionFallback: ReadonlySet<string> | undefined;
const listeners = new Set<() => void>();
type DeferredUpdate = { version: string; phase: "waiting" | "reminded" };
let deferredFallback: DeferredUpdate | null | undefined;

function readDeferred(): DeferredUpdate | null {
  if (deferredFallback !== undefined) return deferredFallback;
  try {
    const item = JSON.parse(
      window.localStorage.getItem(DEFERRED_KEY) ?? "null",
    );
    if (
      item &&
      typeof item.version === "string" &&
      (item.phase === "waiting" || item.phase === "reminded")
    )
      return item;
  } catch {
    /* An unavailable preference cannot authorize installation. */
  }
  return null;
}

function writeDeferred(item: DeferredUpdate | null): void {
  try {
    if (item === null) window.localStorage.removeItem(DEFERRED_KEY);
    else window.localStorage.setItem(DEFERRED_KEY, JSON.stringify(item));
    deferredFallback = undefined;
  } catch {
    deferredFallback = item;
  }
  for (const listener of listeners) listener();
}

/** Exposes a stable snapshot of the delayed reminder, including after a webview remount. */
export function useDeferredDesktopUpdate(): string | null {
  return useSyncExternalStore(
    subscribe,
    () => {
      const item = readDeferred();
      return item === null ? null : `${item.phase}:${item.version}`;
    },
    () => null,
  );
}

/** Explicitly deferring an ignored version replaces that ignore preference. */
export function deferDesktopUpdate(version: string): void {
  const versions = readIgnoredVersions();
  versions.delete(version);
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify([...versions]));
    sessionFallback = undefined;
  } catch {
    sessionFallback = versions;
  }
  writeDeferred({ version, phase: "waiting" });
}

/** Consumes a pending reminder exactly once before the card is shown. */
export function consumeDeferredDesktopUpdate(version: string): boolean {
  const item = readDeferred();
  if (item?.version !== version || item.phase !== "waiting") return false;
  writeDeferred({ version, phase: "reminded" });
  return true;
}

/** Clears preferences for a release that is no longer the current offer. */
export function clearDeferredDesktopUpdate(version: string | null): void {
  const item = readDeferred();
  if (item !== null && item.version !== version) writeDeferred(null);
}

/** Reads exact versions so ignoring one release leaves future reminders active. */
function readIgnoredVersions(): Set<string> {
  if (sessionFallback !== undefined) return new Set(sessionFallback);
  try {
    const stored: unknown = JSON.parse(
      window.localStorage.getItem(STORAGE_KEY) ?? "[]",
    );
    if (Array.isArray(stored)) {
      return new Set(
        stored
          .filter((value): value is string => typeof value === "string")
          .slice(-MAX_IGNORED_VERSIONS),
      );
    }
  } catch {
    // Unavailable or invalid storage has no persisted choices.
  }
  return new Set();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Shares the persisted choice between the floating notice and the Settings indicator. */
export function useIgnoredDesktopUpdate(version: string | null): boolean {
  return useSyncExternalStore(
    subscribe,
    () => version !== null && readIgnoredVersions().has(version),
    () => false,
  );
}

/** Remembers this version immediately, even if it cannot be saved across restarts. */
export function ignoreDesktopUpdate(version: string): void {
  const versions = readIgnoredVersions();
  versions.delete(version);
  versions.add(version);
  const recent = [...versions].slice(-MAX_IGNORED_VERSIONS);
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(recent));
    sessionFallback = undefined;
  } catch {
    sessionFallback = new Set(recent);
  }
  if (readDeferred()?.version === version) writeDeferred(null);
  for (const listener of listeners) listener();
}
