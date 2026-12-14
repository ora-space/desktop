import { useSyncExternalStore } from "react";

const STORAGE_KEY = "ora.desktopUpdate.ignoredVersions";
const MAX_IGNORED_VERSIONS = 20;
let sessionFallback: ReadonlySet<string> | undefined;
const listeners = new Set<() => void>();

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
  for (const listener of listeners) listener();
}
