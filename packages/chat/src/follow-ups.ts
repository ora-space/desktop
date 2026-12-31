import type { StoreApi } from "zustand/vanilla";
import { RemoteContractError } from "@ora/contracts";
import type { ChatState } from "./store.ts";
import { currentModel } from "./model-option.ts";

interface Entry {
  id: string;
  text: string;
  delivery?: "sending" | "unknown";
}

export interface QueueTarget {
  identity: string;
  ready: () => boolean;
}

interface Queue {
  items: Entry[];
  paused: boolean;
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
  enqueue(session: string, text: string, target: QueueTarget): boolean;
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

/** The prompt operation owns the only automatic advancement edge. Replay never advances a queue. */
export function createFollowUps(
  get: StoreApi<ChatState>["getState"],
  set: StoreApi<ChatState>["setState"],
  busy: (session: string) => boolean,
  createId: () => string,
  storage?: FollowUpStorage,
) {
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
    const queue = get().queues[key];
    if (queue && !queue.paused)
      set({ queues: { ...get().queues, [key]: { ...queue, paused: true } } });
  }
  function advance(key: string) {
    const queue = get().queues[key];
    if (!queue || queue.paused || busy(key)) return;
    const conversation = get().conversations[key];
    const [head, ...items] = queue.items;
    if (
      !head ||
      head.delivery ||
      !conversation ||
      conversation.isResponding ||
      conversation.pendingPermissions.length ||
      queue.model !== model(key) ||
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
    let accepted = false;
    void get()
      .sendMessage({
        oraSessionId: key,
        text: head.text,
        onPromptAccepted: () => {
          accepted = true;
        },
      })
      .catch((error: unknown) => {
        const current = get().queues[key];
        if (!current || current.items[0]?.id !== head.id) return;
        if (
          !accepted &&
          error instanceof RemoteContractError &&
          (error.code === "session_busy" ||
            error.code === "workspace_busy" ||
            error.code === "selected_skill_unavailable")
        ) {
          save(key, {
            ...current,
            paused: true,
            items: [head, ...current.items.slice(1)],
          });
        }
      });
  }
  function settle(key: string, normal: boolean) {
    const queue = get().queues[key];
    if (!queue) return;
    const [head, ...rest] = queue.items;
    if (head?.delivery === "sending") {
      const items = normal
        ? rest
        : [{ ...head, delivery: "unknown" as const }, ...rest];
      if (!save(key, { ...queue, paused: queue.paused || !normal, items }))
        return;
    }
    if (normal) advance(key);
    else pause(key);
  }
  const state: FollowUpState = {
    queues: restore(storage),
    enqueue(key, raw, target) {
      const text = raw.trim();
      const queue = get().queues[key];
      if (
        (!queue?.paused &&
          (!busy(key) || !get().conversations[key]?.isResponding)) ||
        get().conversations[key]?.isLoading ||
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
        get().conversations[key]?.isLoading ||
        queue.items.some((item) => item.delivery === "unknown") ||
        (!confirmed &&
          (queue.identity !== target.identity || queue.model !== model(key))) ||
        !target.ready()
      )
        return;
      if (
        save(key, {
          ...queue,
          paused: false,
          identity: target.identity,
          model: model(key),
          target,
        })
      )
        advance(key);
    },
  };
  return { state, settle, forget: (key: string) => save(key) };
}
