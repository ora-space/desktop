import { useMemo } from "react";
import { useNativeSessions } from "../../state/data/native-sessions";
import { nativeSessionKey } from "./native-session-format";
import { NativeSessionDetail } from "./native-session-detail";
import { useNativeSessionsStore } from "./native-sessions-store";

/**
 * Full-width native session reader hosted in the main workspace surface.
 * Selection and filtering live in `NativeSessionsSidebar` (mounted inside the workspace sidebar).
 */
export function NativeSessionsPane() {
  const sessionsQuery = useNativeSessions();
  const selectedKey = useNativeSessionsStore((state) => state.selectedKey);

  const selected = useMemo(() => {
    if (!selectedKey) return null;
    return (
      sessionsQuery.data?.sessions.find(
        (session) => nativeSessionKey(session) === selectedKey,
      ) ?? null
    );
  }, [selectedKey, sessionsQuery.data]);

  const harnessDisplayName = useMemo(() => {
    if (!selected) return undefined;
    return sessionsQuery.data?.harnesses.find((h) => h.id === selected.harness)
      ?.displayName;
  }, [selected, sessionsQuery.data]);

  return (
    <NativeSessionDetail
      session={selected}
      harnessDisplayName={harnessDisplayName}
    />
  );
}
