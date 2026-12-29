export type EditingDraft = {
  sessionId: string;
  turnId: string;
  submitting: boolean;
};

export function restoreEditingMessage<T extends EditingDraft>(
  current: T | null,
  draft: T,
): T {
  return current &&
    (current.sessionId !== draft.sessionId ||
      current.turnId !== draft.turnId ||
      !current.submitting)
    ? current
    : draft;
}
