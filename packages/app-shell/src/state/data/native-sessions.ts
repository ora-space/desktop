import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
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
  transcript: (harness: string, nativeSessionId: string) =>
    ["nativeSessions", "transcript", harness, nativeSessionId] as const,
};

/** Number of transcript entries fetched per page; matches the backend's default. */
const TRANSCRIPT_PAGE = 200;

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
 * Reads a native transcript page by page. Each page is its own query key so a
 * large session loads incrementally and the first page renders immediately.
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

/** Renders the resume command for the requested shell; the backend owns the directory and all quoting. */
export function useNativeResumeCommand(
  request: NativeResumeTarget | null,
  shellOverride?: NativeResumeShell,
) {
  const client = useContractsClient();
  const defaultShell = useDefaultResumeShell();
  const shell = shellOverride ?? defaultShell;
  return useQuery({
    queryKey: [
      ...nativeSessionKeys.all,
      "resume",
      request?.harness,
      request?.nativeSessionId,
      shell,
    ],
    enabled: request !== null,
    queryFn: () =>
      client.nativeSession.getResumeCommand({
        harness: request?.harness ?? "",
        nativeSessionId: request?.nativeSessionId ?? "",
        shell,
      }),
    staleTime: Infinity,
  });
}
