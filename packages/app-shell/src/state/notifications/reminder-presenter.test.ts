import { describe, expect, it } from "vitest";
import {
  ReminderPresenter,
  type FocusSource,
  type InAppReminder,
  type Reminder,
  type SystemReminder,
  type ViewingRule,
} from "./reminder-presenter";

/** A focus double the test drives; `isFocused` resolves only when the test says so. */
function focusDouble() {
  let listener: (focused: boolean) => void = () => undefined;
  let answer: (focused: boolean) => void = () => undefined;
  let unsubscribed = false;
  const source: FocusSource = {
    isFocused: () =>
      new Promise<boolean>((resolve) => {
        answer = resolve;
      }),
    onFocusChanged: (next) => {
      listener = next;
      return () => {
        unsubscribed = true;
      };
    },
  };
  return {
    source,
    change: (focused: boolean) => listener(focused),
    answer: (focused: boolean) => answer(focused),
    unsubscribed: () => unsubscribed,
  };
}

/** Records every channel call in order; a system call can be made to fail. */
function channelsDouble(systemFails = false) {
  const calls: Array<
    | { channel: "system"; title: string; body: string }
    | { channel: "inApp"; id: string; title: string; body: string }
  > = [];
  const toasts: InAppReminder[] = [];
  let activated: (target: string) => void = () => undefined;
  let activationsStopped = false;
  const dismissed: string[] = [];
  return {
    calls,
    toasts,
    dismissed,
    /** Delivers a host click on the system notification for `target`. */
    click: (target: string) => activated(target),
    activationsStopped: () => activationsStopped,
    channels: {
      system: async ({ title, body }: SystemReminder) => {
        calls.push({ channel: "system", title, body });
        if (systemFails) throw new Error("host refused");
      },
      onSystemActivated: (listener: (target: string) => void) => {
        activated = listener;
        return () => {
          activationsStopped = true;
        };
      },
      inApp: (reminder: InAppReminder) => {
        toasts.push(reminder);
        calls.push({
          channel: "inApp",
          id: reminder.id,
          title: reminder.title,
          body: reminder.body,
        });
      },
      dismiss: (id: string) => {
        dismissed.push(id);
      },
    },
  };
}

/** Builds a reminder whose viewing state and navigation outcome the test controls. */
function reminder(
  key: string,
  target: string,
  options: {
    viewing?: ViewingRule;
    isViewing?: () => boolean;
    open?: Reminder["open"];
  } = {},
): Reminder {
  return {
    key,
    target,
    group: "chat",
    title: `title ${key}`,
    body: `body ${key}`,
    tone: "success",
    viewing: options.viewing ?? "silence_while_viewing",
    isViewing: options.isViewing ?? (() => false),
    open: options.open ?? (async () => true),
  };
}

/** Lets queued promise callbacks run. */
async function settle(): Promise<void> {
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
}

describe("ReminderPresenter", () => {
  it("shows an in-app toast keyed by target while focused and looking elsewhere", () => {
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(
      channels,
      focusDouble().source,
      true,
    );

    presenter.present(reminder("k1", "session:a"));

    expect(calls).toEqual([
      { channel: "inApp", id: "session:a", title: "title k1", body: "body k1" },
    ]);
  });

  it("stays silent while looking at a chat or workflow target, but not for scheduled tasks", () => {
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(
      channels,
      focusDouble().source,
      true,
    );

    presenter.present(reminder("k1", "session:a", { isViewing: () => true }));
    presenter.present(
      reminder("k2", "task:t", {
        viewing: "always_remind",
        isViewing: () => true,
      }),
    );

    expect(calls).toEqual([
      { channel: "inApp", id: "task:t", title: "title k2", body: "body k2" },
    ]);
  });

  it("reminds once per key", () => {
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(
      channels,
      focusDouble().source,
      true,
    );

    presenter.present(reminder("k1", "session:a"));
    presenter.present(reminder("k1", "session:a"));

    expect(calls).toHaveLength(1);
  });

  it("sends a system notification while unfocused and shows the entry when focus returns", () => {
    const focus = focusDouble();
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a"));
    focus.change(true);

    expect(calls).toEqual([
      { channel: "system", title: "title k1", body: "body k1" },
      { channel: "inApp", id: "session:a", title: "title k1", body: "body k1" },
    ]);
  });

  it("keeps the entry when the host fails to notify", async () => {
    const focus = focusDouble();
    const { calls, channels } = channelsDouble(true);
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a"));
    await settle();
    focus.change(true);

    expect(calls.map((call) => call.channel)).toEqual(["system", "inApp"]);
  });

  it("skips pending entries the user is already looking at when focus returns", () => {
    const focus = focusDouble();
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a", { isViewing: () => true }));
    presenter.present(
      reminder("k2", "task:t", {
        viewing: "always_remind",
        isViewing: () => true,
      }),
    );
    focus.change(true);

    expect(calls.filter((call) => call.channel === "inApp")).toEqual([
      { channel: "inApp", id: "task:t", title: "title k2", body: "body k2" },
    ]);
  });

  it("replaces a target's pending entry with its newest one", () => {
    const focus = focusDouble();
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a"));
    presenter.present(reminder("k2", "session:b"));
    presenter.present(reminder("k3", "session:a"));
    focus.change(true);

    expect(
      calls
        .filter((call) => call.channel === "inApp")
        .map((call) => call.title),
    ).toEqual(["title k2", "title k3"]);
  });

  // The bound is a product decision (ADR D5), so the test states it rather than reading it back.
  it("keeps at most 20 pending entries, evicting the oldest", () => {
    const focus = focusDouble();
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    for (let i = 0; i < 21; i += 1)
      presenter.present(reminder(`k${i}`, `session:${i}`));
    focus.change(true);

    expect(
      calls
        .filter((call) => call.channel === "inApp")
        .map((call) => call.title),
    ).toEqual(Array.from({ length: 20 }, (_, i) => `title k${i + 1}`));
  });

  it("remembers the newest 1000 keys, so only an older key can remind again", () => {
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(
      channels,
      focusDouble().source,
      true,
    );

    for (let i = 0; i < 1001; i += 1)
      presenter.present(reminder(`k${i}`, "session:a"));
    const before = calls.length;
    // `k1` is the oldest key still remembered; `k0` was forgotten when `k1000` arrived.
    presenter.present(reminder("k1", "session:a"));
    presenter.present(reminder("k0", "session:a"));

    expect(calls.slice(before).map((call) => call.title)).toEqual(["title k0"]);
  });

  it("keeps entries that stand in for an unseen notification or a failed View until closed", async () => {
    const focus = focusDouble();
    const { toasts, channels } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, true);

    presenter.present(reminder("k1", "session:a", { open: async () => false }));
    focus.change(false);
    presenter.present(reminder("k2", "session:b"));
    focus.change(true);
    toasts[0]?.onView();
    await settle();

    expect(toasts.map((toast) => [toast.id, toast.lasting])).toEqual([
      ["session:a", "brief"],
      ["session:b", "until_closed"],
      ["session:a", "until_closed"],
    ]);
  });

  it("shows a pending entry only once, and not again on a later focus change", () => {
    const focus = focusDouble();
    const { calls, channels } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a"));
    focus.change(true);
    focus.change(false);
    focus.change(true);

    expect(calls.map((call) => call.channel)).toEqual(["system", "inApp"]);
  });

  it("keeps the toast when its navigation fails or throws, and closes it once it succeeds", async () => {
    const { toasts, dismissed, channels } = channelsDouble();
    const presenter = new ReminderPresenter(
      channels,
      focusDouble().source,
      true,
    );
    const outcomes = [
      async () => false,
      async () => {
        throw new Error("query failed");
      },
      async () => true,
    ];
    presenter.present(
      reminder("k1", "session:a", { open: () => outcomes.shift()!() }),
    );

    toasts[0]?.onView();
    await settle();
    toasts[1]?.onView();
    await settle();
    const dismissedBeforeSuccess = [...dismissed];
    toasts[2]?.onView();
    await settle();

    expect([
      toasts.map((toast) => toast.id),
      dismissedBeforeSuccess,
      dismissed,
    ]).toEqual([["session:a", "session:a", "session:a"], [], ["session:a"]]);
  });

  it("adopts the host's first focus reading unless an event already arrived", async () => {
    const first = focusDouble();
    const firstCalls = channelsDouble();
    const adopted = new ReminderPresenter(
      firstCalls.channels,
      first.source,
      true,
    );
    first.answer(false);
    await settle();
    adopted.present(reminder("k1", "session:a"));

    const second = focusDouble();
    const secondCalls = channelsDouble();
    const kept = new ReminderPresenter(
      secondCalls.channels,
      second.source,
      false,
    );
    second.change(true);
    second.answer(false);
    await settle();
    kept.present(reminder("k1", "session:a"));

    expect([
      firstCalls.calls.map((call) => call.channel),
      secondCalls.calls.map((call) => call.channel),
    ]).toEqual([["system"], ["inApp"]]);
  });

  it("opens a clicked system notification's target without a second toast on refocus", async () => {
    const focus = focusDouble();
    const { calls, channels, click } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);
    const opened: string[] = [];
    const open = (target: string) => async () => {
      opened.push(target);
      return true;
    };

    presenter.present(reminder("k1", "session:a", { open: open("session:a") }));
    presenter.present(reminder("k2", "session:b", { open: open("session:b") }));
    // The host sends the click before it focuses the window.
    click("session:a");
    focus.change(true);
    await settle();

    expect([opened, calls.map((call) => [call.channel, call.title])]).toEqual([
      ["session:a"],
      [
        ["system", "title k1"],
        ["system", "title k2"],
        ["inApp", "title k2"],
      ],
    ]);
  });

  it("tells a slower navigation that a later click took over and keeps its toast", async () => {
    const focus = focusDouble();
    const { channels, click, dismissed, toasts } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);
    let finishSlowRead: () => void = () => undefined;
    const slowRead = new Promise<void>((resolve) => {
      finishSlowRead = resolve;
    });
    presenter.present(
      reminder("k1", "session:slow", {
        open: async (isLatestClick) => {
          await slowRead;
          return isLatestClick();
        },
      }),
    );
    presenter.present(
      reminder("k2", "session:fast", {
        open: async (isLatestClick) => isLatestClick(),
      }),
    );

    click("session:slow");
    click("session:fast");
    await settle();
    finishSlowRead();
    await settle();

    expect([dismissed, toasts.map(({ id, lasting }) => [id, lasting])]).toEqual(
      [["session:fast"], [["session:slow", "until_closed"]]],
    );
  });

  it("opens the first target when more than 32 others were notified before its click", async () => {
    const focus = focusDouble();
    const { channels, click } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);
    const opened: string[] = [];
    for (let i = 0; i <= 33; i += 1) {
      presenter.present(
        reminder(`k${i}`, `session:${i}`, {
          open: async () => {
            opened.push(`session:${i}`);
            return true;
          },
        }),
      );
    }

    // The host keeps its first 32 callbacks, so the first toast is still clickable.
    click("session:0");
    await settle();

    expect(opened).toEqual(["session:0"]);
  });

  it("forgets the oldest click targets beyond 1,000", async () => {
    const focus = focusDouble();
    const { channels, click } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);
    const opened: string[] = [];
    for (let i = 0; i <= 1_000; i += 1) {
      presenter.present(
        reminder(`k${i}`, `session:${i}`, {
          open: async () => {
            opened.push(`session:${i}`);
            return true;
          },
        }),
      );
    }

    click("session:0");
    click("session:1");
    await settle();

    expect(opened).toEqual(["session:1"]);
  });

  it("shows the toast again when a clicked notification cannot open its target", async () => {
    const focus = focusDouble();
    const { calls, channels, click } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a", { open: async () => false }));
    click("session:a");
    focus.change(true);
    await settle();

    expect(calls.map((call) => call.channel)).toEqual(["system", "inApp"]);
  });

  it("still opens the target when the notification is clicked after focus returned", async () => {
    const focus = focusDouble();
    const { channels, click } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);
    let opened = 0;

    presenter.present(
      reminder("k1", "session:a", {
        open: async () => {
          opened += 1;
          return true;
        },
      }),
    );
    focus.change(true);
    click("session:a");
    click("session:a");
    click("session:unknown");
    await settle();

    expect(opened).toBe(1);
  });

  it("stops following focus and clicks and drops pending entries when disposed", () => {
    const focus = focusDouble();
    const { calls, channels, click, activationsStopped } = channelsDouble();
    const presenter = new ReminderPresenter(channels, focus.source, false);

    presenter.present(reminder("k1", "session:a"));
    presenter.dispose();
    click("session:a");
    focus.change(true);

    expect([
      focus.unsubscribed(),
      activationsStopped(),
      calls.map((call) => call.channel),
    ]).toEqual([true, true, ["system"]]);
  });
});
