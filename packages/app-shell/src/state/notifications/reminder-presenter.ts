/**
 * Chooses how one "needs the user" reminder reaches them (desktop notification ADR D4).
 *
 * - Main window not in the foreground: a system notification, plus a pending in-app entry
 *   that is shown when the window regains focus, because a system notification may not be
 *   able to navigate.
 * - Foreground but looking elsewhere: an in-app toast with a "View" action.
 * - Foreground and already looking at the target: nothing, for reminders that allow it.
 *
 * Chat, workflow and scheduled-task reminders share this owner. What differs between them
 * (text, navigation, whether looking at the target silences it) travels on the reminder.
 */

/** Whether looking at the target silences a reminder. */
export type ViewingRule =
  /** Chat and workflow facts: the user already sees what the reminder would say. */
  | "silence_while_viewing"
  /** Scheduled-task facts: every start, failure and miss is announced, even on its history. */
  | "always_remind";

/** One reminder about one committed fact. */
export interface Reminder {
  /** Fact identity; one key reminds at most once per process. */
  key: string;
  /** Target identity; a newer reminder for the same target replaces the older one. */
  target: string;
  title: string;
  body: string;
  tone: "success" | "error";
  viewing: ViewingRule;
  /** Reads, at the moment of the decision, whether the user is looking at the target. */
  isViewing(): boolean;
  /**
   * Opens the target. Resolves `false` when the view did not change: the target is gone, a
   * query failed, or the workflow editor refused to be left.
   */
  open(): Promise<boolean>;
}

/** An in-app toast; `id` makes a newer toast for the same target replace the older one. */
export interface InAppReminder {
  id: string;
  title: string;
  body: string;
  tone: Reminder["tone"];
  /**
   * `until_closed` for an entry that stands in for a notification the user has not seen
   * (shown on regaining focus) or for a failed navigation's retry: it is the way back to the
   * target (ADR D4/D5), so it stays until the user closes it or reaches the target. `brief`
   * for a toast raised while the user is in the app.
   */
  lasting: "brief" | "until_closed";
  onView(): void;
}

/** Where reminders are shown; injected so tests observe the decision without a host. */
export interface ReminderChannels {
  /** Shows one system notification; a rejection only means it was not shown. */
  system(notification: { title: string; body: string }): Promise<unknown>;
  /** Shows the toast and keeps it open when "View" is clicked; only `dismiss` closes it. */
  inApp(reminder: InAppReminder): void;
  /** Closes the toast shown for `id`, once its "View" reached the target. */
  dismiss(id: string): void;
}

/** Reports the main window's foreground state; see `WindowFocusCapability`. */
export interface FocusSource {
  isFocused(): Promise<boolean>;
  onFocusChanged(listener: (focused: boolean) => void): () => void;
}

/** Matches the scheduled-task queue this replaces (ADR D4). */
const MAX_PENDING_REMINDERS = 20;

/**
 * Keys remembered for dedupe. A repeated delivery arrives right after the original, so a
 * bounded window keeps "once per key" without growing for the life of the process.
 */
const REMEMBERED_KEYS = 1_000;

/** Presents reminders by focus and keeps the bounded pending queue. */
export class ReminderPresenter {
  private readonly seen = new Set<string>();
  /** Insertion order is age: the first entry is the oldest. */
  private readonly pending = new Map<string, Reminder>();
  private focused: boolean;
  /** Set once a real focus reading or event arrived, so a late startup read cannot undo it. */
  private focusKnown = false;
  private readonly unsubscribe: () => void;

  constructor(
    private readonly channels: ReminderChannels,
    focus: FocusSource,
    initiallyFocused: boolean,
  ) {
    this.focused = initiallyFocused;
    this.unsubscribe = focus.onFocusChanged((focused) => {
      this.focusKnown = true;
      this.applyFocus(focused);
    });
    void focus
      .isFocused()
      .then((focused) => {
        if (!this.focusKnown) this.applyFocus(focused);
      })
      .catch(() => undefined);
  }

  /** Stops following focus; pending entries are dropped with the presenter. */
  dispose(): void {
    this.unsubscribe();
    this.pending.clear();
  }

  /** Presents one reminder unless its key was already presented. */
  present(reminder: Reminder): void {
    if (this.seen.has(reminder.key)) return;
    this.remember(reminder.key);

    if (this.focused) {
      if (this.silenced(reminder)) return;
      this.showInApp(reminder, "brief");
      return;
    }
    // The entry is queued before the host call so a slow or failing notification never
    // leaves the fact without its way back in.
    this.queue(reminder);
    void this.channels
      .system({ title: reminder.title, body: reminder.body })
      .catch(() => undefined);
  }

  /** Records a focus change; regaining focus turns the pending entries into in-app toasts. */
  private applyFocus(focused: boolean): void {
    const regained = focused && !this.focused;
    this.focused = focused;
    if (regained) this.flush();
  }

  /** Shows every pending entry oldest first, skipping targets the user is already looking at. */
  private flush(): void {
    const entries = [...this.pending.values()];
    this.pending.clear();
    for (const reminder of entries) {
      if (this.silenced(reminder)) continue;
      this.showInApp(reminder, "until_closed");
    }
  }

  private silenced(reminder: Reminder): boolean {
    return reminder.viewing === "silence_while_viewing" && reminder.isViewing();
  }

  /** Replaces the target's older entry and evicts the oldest beyond the bound. */
  private queue(reminder: Reminder): void {
    // Deleting first moves a replaced target to the newest position.
    this.pending.delete(reminder.target);
    this.pending.set(reminder.target, reminder);
    while (this.pending.size > MAX_PENDING_REMINDERS) {
      const oldest = this.pending.keys().next().value;
      if (oldest === undefined) break;
      this.pending.delete(oldest);
    }
  }

  private remember(key: string): void {
    this.seen.add(key);
    if (this.seen.size > REMEMBERED_KEYS) {
      const oldest = this.seen.values().next().value;
      if (oldest !== undefined) this.seen.delete(oldest);
    }
  }

  /**
   * Shows an in-app toast whose "View" opens the target. The toast stays open until navigation
   * succeeds: a failed one keeps it as the way to retry rather than treating the click as
   * delivery (ADR D4), and it is shown again in case the channel closed it anyway.
   */
  private showInApp(
    reminder: Reminder,
    lasting: InAppReminder["lasting"],
  ): void {
    this.channels.inApp({
      id: reminder.target,
      title: reminder.title,
      body: reminder.body,
      tone: reminder.tone,
      lasting,
      onView: () => {
        void reminder
          .open()
          .catch(() => false)
          .then((opened) => {
            if (opened) this.channels.dismiss(reminder.target);
            else this.showInApp(reminder, "until_closed");
          });
      },
    });
  }
}
