import type { StoreApi } from "zustand/vanilla";
import type { ChatState } from "./store.ts";
import { currentModel } from "./model-option.ts";

interface Entry {
  id: string;
  text: string;
}
interface Queue {
  items: Entry[];
  paused: boolean;
  model: string | undefined;
  canDeliver: () => boolean;
}

export interface FollowUpState {
  queues: Record<string, Queue>;
  enqueue(session: string, text: string, canDeliver: () => boolean): boolean;
  editQueued(session: string, id: string, text: string): boolean;
  removeQueued(session: string, id: string): void;
  pauseQueue(session: string): void;
  resumeQueue(session: string): void;
}

// Keep the renderer's unsent memory bounded. A refusal leaves the composer intact.
function valid(text: string) {
  return (
    text.length > 0 &&
    text.length <= 32000 &&
    !/(?<![A-Za-z0-9/])@[A-Za-z]/.test(text)
  );
}

/** The prompt operation owns the only automatic advancement edge. Replay never advances a queue. */
export function createFollowUps(
  get: StoreApi<ChatState>["getState"],
  set: StoreApi<ChatState>["setState"],
  busy: (session: string) => boolean,
  createId: () => string,
) {
  const model = (key: string) =>
    currentModel(get().conversations[key]?.configOptions ?? [])?.value;
  function save(key: string, queue?: Queue) {
    const queues = { ...get().queues };
    if (queue?.items.length) queues[key] = queue;
    else delete queues[key];
    set({ queues });
  }
  function pause(key: string) {
    const queue = get().queues[key];
    if (queue && !queue.paused) save(key, { ...queue, paused: true });
  }
  function advance(key: string) {
    const queue = get().queues[key];
    if (!queue || queue.paused || busy(key)) return;
    const conversation = get().conversations[key];
    if (
      !conversation ||
      conversation.isResponding ||
      conversation.pendingPermissions.length ||
      queue.model !== model(key) ||
      !queue.canDeliver()
    ) {
      pause(key);
      return;
    }
    const [head, ...items] = queue.items;
    if (!head) return;
    // sendMessage synchronously takes the operation lock and materializes the turn.
    // Once attempted, even an uncertain delivery belongs in the transcript, never in automatic retries.
    save(key, { ...queue, items });
    void get()
      .sendMessage({ oraSessionId: key, text: head.text })
      .catch(() => {
        // The normal prompt path reports the error on the attempted turn.
        pause(key);
      });
  }
  const state: FollowUpState = {
    queues: {},
    enqueue(key, raw, canDeliver) {
      const text = raw.trim();
      const queue = get().queues[key];
      if (
        !busy(key) ||
        !get().conversations[key]?.isResponding ||
        !valid(text) ||
        (queue?.items.length ?? 0) >= 20 ||
        (queue && !queue.canDeliver()) ||
        !canDeliver()
      )
        return false;
      const base = queue ?? {
        items: [],
        paused: false,
        model: model(key),
        canDeliver,
      };
      save(key, { ...base, items: [...base.items, { id: createId(), text }] });
      return true;
    },
    editQueued(key, id, raw) {
      const queue = get().queues[key];
      const text = raw.trim();
      if (!queue || !valid(text) || !queue.items.some((item) => item.id === id))
        return false;
      save(key, {
        ...queue,
        items: queue.items.map((item) =>
          item.id === id ? { id, text } : item,
        ),
      });
      return true;
    },
    removeQueued(key, id) {
      const queue = get().queues[key];
      if (queue)
        save(key, {
          ...queue,
          items: queue.items.filter((item) => item.id !== id),
        });
    },
    pauseQueue: pause,
    resumeQueue(key) {
      const queue = get().queues[key];
      if (!queue || !queue.paused || !queue.canDeliver()) return;
      save(key, { ...queue, paused: false, model: model(key) });
      advance(key);
    },
  };
  return { state, advance, forget: (key: string) => save(key) };
}
