import {
  useInfiniteQuery,
  useQuery,
  type QueryClient,
} from "@tanstack/react-query";
import type {
  GetNativeResumeCommandRequest,
  NativeResumeShell,
} from "@ora/contracts";
import { useContractsClient } from "../../contracts-client-context";
import { usePlatform } from "../../platform/use-platform";

/** Cache identity owned by native-session data; consumers never repeat its tuples. */
export const nativeSessionKeys = {
  all: ["nativeSessions"] as const,
  list: () => ["nativeSessions", "list"] as const,
  transcripts: () => ["nativeSessions", "transcript"] as const,
  transcript: (harness: string, nativeSessionId: string) =>
    ["nativeSessions", "transcript", harness, nativeSessionId] as const,
  resumes: () => ["nativeSessions", "resume"] as const,
  resume: (
    harness: string,
    nativeSessionId: string,
    shell: NativeResumeShell,
  ) => ["nativeSessions", "resume", harness, nativeSessionId, shell] as const,
};

/** Number of transcript entries fetched per page; matches the backend's default. */
const TRANSCRIPT_PAGE = 200;

/**
 * Refreshes every native-session surface safely:
 * - invalidates the session list
 * - resets infinite transcript queries back to page 1 (`offsetEntries: 0`) so refresh
 *   never replays stale page offsets against live agent files
 * - evicts inactive resume caches across every shell and resets active ones so changed
 *   ownership or directory facts are never served from stale cache.
 */
export function refreshNativeSessions(queryClient: QueryClient): void {
  void queryClient.invalidateQueries({ queryKey: nativeSessionKeys.list() });
  void queryClient.resetQueries({ queryKey: nativeSessionKeys.transcripts() });
  queryClient.removeQueries({
    queryKey: nativeSessionKeys.resumes(),
    type: "inactive",
  });
  void queryClient.resetQueries({
    queryKey: nativeSessionKeys.resumes(),
    type: "active",
  });
}

/** Resets one session's transcript infinite query back to page 1 after generation drift. */
export function resetNativeTranscript(
  queryClient: QueryClient,
  harness: string,
  nativeSessionId: string,
): void {
  void queryClient.resetQueries({
    queryKey: nativeSessionKeys.transcript(harness, nativeSessionId),
  });
}

/** Loads the merged native session list and dynamic harness descriptors across this machine. */
export function useNativeSessions() {
  const client = useContractsClient();
  return useQuery({
    queryKey: nativeSessionKeys.list(),
    queryFn: () => client.nativeSession.list({}),
    // Native files change outside Ora's event stream, so a focused view refetches.
    staleTime: 15_000,
  });
}

/**
 * Reads a native transcript page by page. Each page carries a generation token so the view
 * can detect mid-pagination changes and reload cleanly from page 1.
 */
export function useNativeTranscript(
  harness: string | null,
  nativeSessionId: string | null,
) {
  const client = useContractsClient();
  return useInfiniteQuery({
    queryKey: nativeSessionKeys.transcript(
      harness ?? "",
      nativeSessionId ?? "",
    ),
    enabled: harness !== null && nativeSessionId !== null,
    initialPageParam: 0,
    retry: false,
    queryFn: ({ pageParam }) =>
      client.nativeSession.getTranscript({
        harness: harness ?? "",
        nativeSessionId: nativeSessionId ?? "",
        offsetEntries: pageParam,
        maxEntries: TRANSCRIPT_PAGE,
      }),
    // The backend reports the next offset; `null` means the transcript is complete.
    getNextPageParam: (lastPage) => lastPage.nextOffset ?? undefined,
    staleTime: 15_000,
  });
}

/** Returns the default shell for this host OS so resume commands quote paths accurately. */
export function useDefaultResumeShell(): NativeResumeShell {
  const platform = usePlatform();
  const os =
    platform.windowControls.kind === "overlay"
      ? platform.windowControls.os
      : null;
  return os === "windows" ? "power_shell" : "posix";
}

/** What callers know about a session: the request carries no path, the backend reads it from the store. */
export type NativeResumeTarget = Pick<
  GetNativeResumeCommandRequest,
  "harness" | "nativeSessionId"
>;

/**
 * Renders the resume command on demand for the requested shell; the backend owns the directory
 * and all quoting. Callers opt in (`enabled: true` or `refetch()`) rather than fetching on select.
 */
export function useNativeResumeCommand(
  request: NativeResumeTarget | null,
  shellOverride?: NativeResumeShell,
  options?: { enabled?: boolean },
) {
  const client = useContractsClient();
  const defaultShell = useDefaultResumeShell();
  const shell = shellOverride ?? defaultShell;
  return useQuery({
    queryKey: nativeSessionKeys.resume(
      request?.harness ?? "",
      request?.nativeSessionId ?? "",
      shell,
    ),
    enabled: request !== null && (options?.enabled ?? false),
    // Backend refusals (Ora ownership, unverified bindings, missing session/cwd) are
    // deterministic; retrying creates a transient window where stale data looks valid.
    retry: false,
    queryFn: () =>
      client.nativeSession.getResumeCommand({
        harness: request?.harness ?? "",
        nativeSessionId: request?.nativeSessionId ?? "",
        shell,
      }),
    staleTime: Infinity,
  });
}
