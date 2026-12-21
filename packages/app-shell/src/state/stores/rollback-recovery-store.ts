import { create } from "zustand";

interface RollbackRecoveryNotice {
  checkpoint: string;
  error: string;
}

interface RollbackRecoveryState {
  recoveries: Record<string, RollbackRecoveryNotice>;
  record(runId: string, notice: RollbackRecoveryNotice): void;
  clear(runId: string): void;
}

/** Keeps received recovery notices across workflow surface remounts for this app session. */
export const useRollbackRecoveryStore = create<RollbackRecoveryState>()(
  (set) => ({
    recoveries: {},
    record: (runId, notice) =>
      set((state) => ({
        recoveries: { ...state.recoveries, [runId]: notice },
      })),
    clear: (runId) =>
      set((state) => ({
        recoveries: Object.fromEntries(
          Object.entries(state.recoveries).filter(([id]) => id !== runId),
        ),
      })),
  }),
);
