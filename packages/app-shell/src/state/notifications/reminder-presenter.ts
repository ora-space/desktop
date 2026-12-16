/**
 * Chooses how one "needs the user" reminder reaches them (desktop notification ADR D4).
 *
 * - Main window not in the foreground: a system notification, plus a pending in-app entry
 *   that is shown when the window regains focus, because a click from the notification centre
 *   may not reach Ora. A click the host does deliver opens the target directly (ADR D5).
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
  /** The fact's category; the host groups and replaces system notifications by it. */
  group: "chat" | "workflow" | "scheduled_task";
  title: string;
  body: string;
  tone: "success" | "error";
  viewing: ViewingRule;
  /** Reads, at the moment of the decision, whether the user is looking at the target. */
  isViewing(): boolean;
  /**
   * Opens the target. Resolves `false` when the view did not change: the target is gone, a
   * query failed, the workflow editor refused to be left, or a later click took over.
   *
   * Opening reads the target and leaves the editor first, so two clicks can finish in either
   * order. An implementation checks `isLatestClick` after its reads, because leaving the editor
   * already closes it, and again before it changes the view; otherwise a slow earlier click would
   * undo what the user did last.
   */
  open(isLatestClick: () => boolean): Promise<boolean>;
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
  /** Settles once the navigation finished or the toast was shown again. */
  onView(): Promise<void>;
}

/** Accepts reminders for presentation; the app's `ReminderPresenter` or a test's double. */
export interface ReminderSink {
  present(reminder: Reminder): void;
}

/** What a system notification carries; the host echoes `key` and `target` back on click. */
export interface SystemReminder {
  key: string;
  target: string;
  group: Reminder["group"];
  title: string;
  body: string;
}

/** Where reminders are shown; injected so tests observe the decision without a host. */
export interface ReminderChannels {
  /** Shows one system notification; a rejection only means it was not shown. */
  system(notification: SystemReminder): Promise<unknown>;
  /** Shows the toast and keeps it open when "View" is clicked; only `dismiss` closes it. */
  inApp(reminder: InAppReminder): void;
  /** Closes the toast shown for `id`, once navigation reached the target. */
  dismiss(id: string): void;
  /**
   * Calls `listener` with the target of each clicked system notification the host could
   * deliver; returns the unsubscribe function.
   */
  onSystemActivated(listener: (target: string) => void): () => void;
}

/** Reports the main window's foreground state; see `WindowFocusCapability`. */
export interface FocusSource {
  isFocused(): Promise<boolean>;
  onFocusChanged(listener: (focused: boolean) => void): () => void;
}

/** Matches the scheduled-task queue this replaces (ADR D4). */
const MAX_PENDING_REMINDERS = 20;

/**
 * Reminders remembered, for dedupe and for a later click. A repeated delivery arrives right
 * after the original, so a bounded window keeps "once per key" without growing for the life of
 * the process.
 *
 * Clicks share the window instead of the host's bound of 32 callbacks (ADR D5): at its bound the
 * host keeps the older callbacks and shows newer toasts without one, so evicting at the same
 * count here would drop exactly the targets whose clicks still arrive.
 */
const REMEMBERED_REMINDERS = 1_000;

/** Presents reminders by focus and keeps the bounded pending queue. */
export class ReminderPresenter implements ReminderSink {
  private readonly seen = new Set<string>();
  /** Insertion order is age: the first entry is the oldest. */
  private readonly pending = new Map<string, Reminder>();
  /**
   * System notifications whose click may still arrive, by target, oldest first. The host does
   * not say which ones hold a callback, so one that never gets a click stays until evicted.
   */
  private readonly clickable = new Map<string, Reminder>();
  private focused: boolean;
  /** Set once a real focus reading or event arrived, so a late startup read cannot undo it. */
  private focusKnown = false;
  private readonly unsubscribe: () => void;
  private readonly unsubscribeActivations: () => void;
  /** A reminder resolved after the stream closed belongs to no subscriber any more. */
  private disposed = false;
  /** Counts clicks on any reminder, so a navigation can tell whether a later one began. */
  private clicks = 0;

  constructor(
    private readonly channels: ReminderChannels,
    focus: FocusSource,
    initiallyFocused: boolean,
  ) {
    this.focused = initiallyFocused;
    this.unsubscribeActivations = channels.onSystemActivated((target) =>
      this.activate(target),
    );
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
    this.disposed = true;
    this.unsubscribe();
    this.unsubscribeActivations();
    this.pending.clear();
    this.clickable.clear();
  }

  /** Presents one reminder unless its key was already presented. */
  present(reminder: Reminder): void {
    if (this.disposed || this.seen.has(reminder.key)) return;
    this.remember(reminder.key);

    if (this.focused) {
      if (this.silenced(reminder)) return;
      this.showInApp(reminder, "brief");
      return;
    }
    // The entry is queued before the host call so a slow or failing notification never
    // leaves the fact without its way back in.
    this.queue(reminder);
    this.rememberClickable(reminder);
    void this.channels
      .system({
        key: reminder.key,
        target: reminder.target,
        group: reminder.group,
        title: reminder.title,
        body: reminder.body,
      })
      .catch(() => undefined);
  }

  /**
   * Opens the target of a clicked system notification. The host sends the click before it
   * focuses the window, so the pending entry is withdrawn here first: the focus that follows
   * must not turn it into a redundant in-app toast while the navigation runs (ADR D4, D5).
   */
  private activate(target: string): void {
    const reminder = this.clickable.get(target) ?? this.pending.get(target);
    this.clickable.delete(target);
    this.pending.delete(target);
    if (reminder !== undefined) void this.openOrShowAgain(reminder);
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

  /** Same replacement and eviction as the pending queue, under the wider window. */
  private rememberClickable(reminder: Reminder): void {
    this.clickable.delete(reminder.target);
    this.clickable.set(reminder.target, reminder);
    while (this.clickable.size > REMEMBERED_REMINDERS) {
      const oldest = this.clickable.keys().next().value;
      if (oldest === undefined) break;
      this.clickable.delete(oldest);
    }
  }

  private remember(key: string): void {
    this.seen.add(key);
    if (this.seen.size > REMEMBERED_REMINDERS) {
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
      onView: () => this.openOrShowAgain(reminder),
    });
  }

  /**
   * Opens the target. A successful navigation closes the target's toast; a failed one keeps the
   * way back by showing it again until the user closes it.
   */
  private openOrShowAgain(reminder: Reminder): Promise<void> {
    const click = ++this.clicks;
    return reminder
      .open(() => click === this.clicks)
      .catch(() => false)
      .then((opened) => {
        if (opened) this.channels.dismiss(reminder.target);
        else this.showInApp(reminder, "until_closed");
      });
  }
}
