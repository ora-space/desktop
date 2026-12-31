import type { StoreApi } from "zustand/vanilla";
import { RemoteContractError } from "@ora/contracts";
import type { ChatState, SendMessageRequest } from "./store.ts";
import { currentModel } from "./model-option.ts";

/** A provider acceptance always outranks a subsequent refusal-shaped error. */
export function isPromptRefusal(error: unknown, accepted: boolean): boolean {
  return (
    !accepted &&
    error instanceof RemoteContractError &&
    (error.code === "agent_model_discovery_failed" ||
      error.code === "session_stopped" ||
      error.code === "agent_start_failed" ||
      error.code === "session_busy" ||
      error.code === "workspace_busy" ||
      error.code === "prompt_too_large" ||
      error.code === "prompt_empty" ||
      error.code === "selected_skill_unavailable")
  );
}

interface Entry {
  id: string;
  text: string;
  delivery?: "sending" | "unknown";
}

export interface QueueTarget {
  intent?: {
    model?: string;
    prepare?: () => SendMessageRequest["prepare"];
    applied: () => void;
  };
  identity: string;
  ready: () => boolean;
}

interface Queue {
  items: Entry[];
  paused: boolean;
  manualOnly?: boolean;
  model?: string;
  identity: string;
  target?: QueueTarget;
  writeFailed?: boolean;
  edit?: { id: string; text: string };
}

type Queues = Record<string, Queue>;
export interface FollowUpStorage {
  read(): string | null;
  write(data: string): void;
}
export interface FollowUpState {
  queues: Queues;
  completionReminder(session: string, fact: string, present: () => void): void;
  enqueue(
    session: string,
    text: string,
    target: QueueTarget,
    guidanceId?: string,
  ): boolean;
  draftQueued(session: string, edit?: Entry): void;
  editQueued(session: string, id: string, text: string): boolean;
  removeQueued(session: string, id: string): void;
  pauseQueue(session: string): void;
  resumeQueue(session: string, target: QueueTarget, confirmed?: boolean): void;
}

function valid(text: string) {
  return (
    typeof text === "string" &&
    text.trim().length > 0 &&
    text.length <= 32000 &&
    !/(?<![A-Za-z0-9/])@[A-Za-z]/.test(text)
  );
}

function fits(queues: Queues) {
  let bytes = 0;
  const encoder = new TextEncoder();
  for (const { items } of Object.values(queues)) {
    for (const item of items) {
      bytes += encoder.encode(item.text).length;
      if (bytes > 1024 * 1024) return false;
    }
  }
  return true;
}

// A reload never establishes that an attempted prompt was rejected. Require a manual decision.
function restore(storage?: FollowUpStorage): Queues {
  const queues: Queues = Object.create(null);
  try {
    const data = JSON.parse(storage?.read() ?? "{}") as Queues;
    for (const [key, queue] of Object.entries(data)) {
      if (
        !queue ||
        typeof queue.identity !== "string" ||
        !Array.isArray(queue.items) ||
        !queue.items.length ||
        queue.items.length > 20 ||
        !queue.items.every(
          (item) => item && typeof item.id === "string" && valid(item.text),
        )
      )
        continue;
      const edit = queue.edit;
      queues[key] = {
        ...(edit &&
        typeof edit.text === "string" &&
        queue.items.some((item) => item.id === edit.id)
          ? { edit: { id: edit.id, text: edit.text } }
          : {}),
        identity: queue.identity,
        model: typeof queue.model === "string" ? queue.model : undefined,
        paused: true,
        items: queue.items.map(({ id, text, delivery }) => ({
          id,
          text,
          ...(delivery ? { delivery: "unknown" as const } : {}),
        })),
      };
    }
  } catch {
    return {};
  }
  return fits(queues) ? queues : {};
}

/**
 * The prompt operation owns the only automatic advancement edge. Replay never advances a queue by
 * itself; it only lets through the advance of a prompt that ended while the replay had begun.
 */
export function createFollowUps(
  get: StoreApi<ChatState>["getState"],
  set: StoreApi<ChatState>["setState"],
  busy: (session: string) => boolean,
  createId: () => string,
  storage?: FollowUpStorage,
) {
  // Completion facts and the prompt stream can arrive in either order.
  const held = new Map<string, Map<string, () => void>>();
  const suppressed = new Set<string>();
  const awaiting = new Map<string, string>();
  /** Sessions whose turn ended while something else had begun to read them. */
  const owed = new Set<string>();
  function release(key: string, accepted = false) {
    const fact = awaiting.get(key);
    awaiting.delete(key);
    if (accepted && fact) {
      suppressed.add(fact);
      if (suppressed.size > 128)
        suppressed.delete(suppressed.values().next().value!);
    }
    const reminders = held.get(key);
    held.delete(key);
    reminders?.forEach((present, id) => {
      if (!suppressed.has(id)) present();
    });
  }
  const model = (key: string) =>
    currentModel(get().conversations[key]?.configOptions ?? [])?.value;
  function save(key: string, queue?: Queue) {
    const queues = { ...get().queues };
    if (queue?.items.length) queues[key] = { ...queue, writeFailed: false };
    else delete queues[key];
    if (!fits(queues)) return false;
    try {
      storage?.write(
        JSON.stringify(queues, (name, value) =>
          name === "target" || name === "writeFailed" ? undefined : value,
        ),
      );
    } catch {
      const old = get().queues[key];
      if (old)
        set({
          queues: {
            ...get().queues,
            [key]: {
              ...old,
              paused: true,
              writeFailed: true,
              items: old.items.map((item) =>
                item.delivery === "sending"
                  ? { ...item, delivery: "unknown" }
                  : item,
              ),
            },
          },
        });
      return false;
    }
    set({ queues });
    return true;
  }
  function pause(key: string) {
    owed.delete(key);
    release(key);
    const queue = get().queues[key];
    if (queue && !queue.paused)
      set({ queues: { ...get().queues, [key]: { ...queue, paused: true } } });
  }
  function advance(key: string, automatic = false) {
    const queue = get().queues[key];
    if (!queue || queue.paused) return;
    if (busy(key)) {
      // A turn that Ora began is being followed. The message waits for it, and `caughtUp` sends it.
      if (automatic) owed.add(key);
      return;
    }
    const conversation = get().conversations[key];
    const [head, ...items] = queue.items;
    if (
      !head ||
      head.delivery ||
      !conversation ||
      conversation.isResponding ||
      conversation.pendingPermissions.length ||
      (!queue.target?.intent &&
        model(key) !== undefined &&
        queue.model !== model(key)) ||
      !queue.target?.ready()
    ) {
      pause(key);
      return;
    }
    // Write ahead of dispatch. The active head remains visible but cannot be edited or retried.
    if (
      !save(key, {
        ...queue,
        items: [{ ...head, delivery: "sending" }, ...items],
      })
    )
      return;
    const seq = conversation.turns.at(-1)?.turnEndedSeq;
    if (automatic && seq !== undefined)
      awaiting.set(key, "session:" + key + ":" + seq);
    else release(key);
    let accepted = false;
    void get()
      .sendMessage({
        oraSessionId: key,
        text: head.text,
        queued: true,
        model: queue.model,
        prepare: queue.target.intent?.prepare?.(),
        onPromptAccepted: () => {
          release(key, true);
          accepted = true;
          if (queue.target?.intent) {
            queue.target.intent.applied();
            const current = get().queues[key];
            if (current)
              save(key, {
                ...current,
                target: { identity: queue.identity, ready: queue.target.ready },
                model: queue.model ?? model(key),
              });
          }
        },
      })
      .catch((error: unknown) => {
        if (!accepted) release(key);
        const current = get().queues[key];
        if (!current || current.items[0]?.id !== head.id) return;
        if (isPromptRefusal(error, accepted)) {
          save(key, {
            ...current,
            paused: true,
            items: [head, ...current.items.slice(1)],
          });
        }
      });
  }
  function settle(key: string, normal: boolean, queueSafe: boolean) {
    owed.delete(key);
    const queue = get().queues[key];
    if (awaiting.has(key) || !queue) release(key);
    if (!queue) return;
    const [head, ...rest] = queue.items;
    if (head?.delivery === "sending") {
      const items = normal
        ? rest
        : [{ ...head, delivery: "unknown" as const }, ...rest];
      if (!save(key, { ...queue, paused: queue.paused || !normal, items }))
        return release(key);
    }
    if (normal && queueSafe) advance(key, true);
    else {
      pause(key);
      const current = get().queues[key];
      if (normal && !queueSafe && current)
        set({
          queues: { ...get().queues, [key]: { ...current, manualOnly: true } },
        });
    }
    if (!awaiting.has(key)) release(key);
  }
  const state: FollowUpState = {
    queues: restore(storage),
    completionReminder(key, fact, present) {
      if (suppressed.has(fact)) return;
      const queue = get().queues[key];
      const conversation = get().conversations[key];
      const seq = conversation?.turns.at(-1)?.userMessageSeq;
      if (
        awaiting.get(key) !== fact &&
        (!conversation?.isResponding ||
          !queue ||
          queue.paused ||
          !queue.items.some((item) => !item.delivery) ||
          (seq !== undefined && Number(fact.split(":").at(-1)) <= seq))
      )
        return present();
      const pending = held.get(key) ?? new Map<string, () => void>();
      pending.set(fact, present);
      held.set(key, pending);
    },
    enqueue(key, raw, target, guidanceId) {
      const guidance = get().guidance[key];
      if (
        guidanceId !== undefined &&
        (guidance?.status !== "transfer_unverified" ||
          guidance.messageId !== guidanceId ||
          guidance.text !== raw)
      )
        return false;
      const recoverIdle =
        guidanceId !== undefined &&
        !busy(key) &&
        !get().conversations[key]?.isResponding;
      const text = raw.trim();
      const queue = get().queues[key];
      if (
        (!recoverIdle &&
          !queue?.paused &&
          (!busy(key) || !get().conversations[key]?.isResponding)) ||
        get().conversations[key]?.isLoading ||
        target.intent ||
        !valid(text) ||
        (queue?.items.length ?? 0) >= 20 ||
        (queue &&
          (queue.identity !== target.identity || queue.model !== model(key))) ||
        !target.ready()
      )
        return false;
      const base = queue ?? {
        items: [],
        paused: false,
        model: model(key),
        identity: target.identity,
      };
      return save(key, {
        ...base,
        paused: base.paused || recoverIdle,
        target,
        items: [...base.items, { id: createId(), text }],
      });
    },
    draftQueued(key, edit) {
      const queue = get().queues[key];
      if (
        !queue ||
        (edit &&
          !queue.items.some(
            (item) => item.id === edit.id && item.delivery !== "sending",
          ))
      )
        return;
      const next = { ...queue, paused: true, edit };
      if (!save(key, next))
        set({
          queues: { ...get().queues, [key]: { ...next, writeFailed: true } },
        });
    },
    editQueued(key, id, raw) {
      const queue = get().queues[key];
      const text = raw.trim();
      if (
        !queue ||
        !valid(text) ||
        !queue.items.some(
          (item) => item.id === id && item.delivery !== "sending",
        )
      )
        return false;
      return save(key, {
        ...queue,
        edit: undefined,
        items: queue.items.map((item) =>
          item.id === id ? { id, text } : item,
        ),
      });
    },
    removeQueued(key, id) {
      const queue = get().queues[key];
      if (queue)
        save(key, {
          ...queue,
          items: queue.items.filter(
            (item) => item.id !== id || item.delivery === "sending",
          ),
        });
    },
    pauseQueue: pause,
    resumeQueue(key, target, confirmed = false) {
      const queue = get().queues[key];
      if (
        !queue?.paused ||
        queue.edit ||
        (target.intent && busy(key)) ||
        get().conversations[key]?.isLoading ||
        queue.items.some((item) => item.delivery === "unknown") ||
        (!confirmed &&
          (target.intent ||
            queue.identity !== target.identity ||
            queue.model !== model(key))) ||
        !target.ready()
      )
        return;
      if (
        save(key, {
          ...queue,
          paused: false,
          identity: target.identity,
          manualOnly: false,
          model: target.intent
            ? target.intent.model
            : (model(key) ??
              (target.identity === queue.identity ? queue.model : undefined)),
          target,
        })
      )
        advance(key);
    },
  };
  function unstarted(key: string) {
    release(key);
    const queue = get().queues[key];
    const head = queue?.items[0];
    if (queue && head?.delivery === "sending")
      save(key, {
        ...queue,
        paused: true,
        items: [{ id: head.id, text: head.text }, ...queue.items.slice(1)],
      });
    else pause(key);
  }
  return {
    state,
    settle,
    /**
     * The read that kept a session busy when its turn ended is over.
     *
     * `normal` is whether everything it read ended the way a turn must for the next message to
     * follow by itself. Only a message that a turn already owed is sent; a read alone sends none.
     */
    caughtUp(key: string, normal: boolean) {
      if (!owed.delete(key)) return;
      if (normal) advance(key, true);
      else pause(key);
    },
    unstarted,
    forget: (key: string) => {
      owed.delete(key);
      release(key);
      return save(key);
    },
  };
}
