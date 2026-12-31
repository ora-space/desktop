import type { StoreApi } from "zustand/vanilla";
import type { ChatState, ChatSessionClient } from "./store.ts";
import type { FollowUpStorage } from "./follow-ups.ts";
import type { ChatTurn } from "./types.ts";

type Target = { turnId: string; attemptId: string };
export type Guidance = { target: Target; messageId: string; text: string };
type Pending = Guidance & {
  status:
    | "pending"
    | "unknown"
    | "record_failed"
    | "not_sent"
    | "transfer_unverified";
};
export interface SteeringState {
  guidance: Partial<Record<string, Pending>>;
  probeSteering(key: string): Promise<Target | null>;
  steer(key: string, target: Target, text: string): boolean;
  dismissGuidance(key: string): void;
}
const prefix = "ora.steer.v1/";
export function readGuidance(
  id: string | undefined,
  text: string,
): Guidance | undefined {
  if (!id?.startsWith(prefix)) return;
  try {
    const [turnId, attemptId, messageId] = JSON.parse(id.slice(prefix.length));
    if ([turnId, attemptId, messageId].every((v) => typeof v === "string" && v))
      return { target: { turnId, attemptId }, messageId, text };
  } catch {
    return;
  }
}
function same(a: Guidance, b: Guidance) {
  return (
    a.messageId === b.messageId &&
    a.target.turnId === b.target.turnId &&
    a.target.attemptId === b.target.attemptId &&
    a.text === b.text
  );
}
export function guided(turn: ChatTurn, item: Guidance): ChatTurn {
  if (turn.guidance?.some((g) => same(g, item))) return turn;
  return { ...turn, guidance: [...(turn.guidance ?? []), item] };
}
export function createSteering(
  get: () => ChatState,
  set: StoreApi<ChatState>["setState"],
  client: ChatSessionClient,
  storage: FollowUpStorage | undefined,
  settle: (key: string, normal: boolean, safe: boolean) => void,
) {
  const guidance: Record<string, Pending> = {};
  let readable = true;
  try {
    for (const [key, item] of Object.entries(
      JSON.parse(storage?.read() ?? "{}") as Record<string, Pending>,
    )) {
      if (
        typeof item?.text === "string" &&
        typeof item.messageId === "string" &&
        typeof item.target?.turnId === "string" &&
        typeof item.target.attemptId === "string"
      ) {
        guidance[key] = {
          ...item,
          status:
            item.status === "transfer_unverified" ||
            item.status === "not_sent" ||
            item.status === "record_failed"
              ? item.status
              : "unknown",
        };
      }
    }
  } catch {
    readable = false;
  }
  const waiting = new Map<string, () => void>();
  function save(key: string, item?: Pending) {
    if (!readable || !storage) return false;
    const next = { ...get().guidance };
    if (item) next[key] = item;
    else delete next[key];
    try {
      storage.write(JSON.stringify(next));
    } catch {
      return false;
    }
    set({ guidance: next });
    return true;
  }
  function forget(key: string) {
    waiting.delete(key);
    if (get().guidance[key] && !save(key)) {
      const next = { ...get().guidance };
      delete next[key];
      set({ guidance: next });
    }
  }
  function eligible(key: string) {
    const c = get().conversations[key];
    return (
      storage &&
      readable &&
      client.steer &&
      !get().guidance[key] &&
      c?.isResponding &&
      !c.isLoading &&
      !c.pendingPermissions.length &&
      c.activeTurnId
    );
  }
  async function deliver(key: string, item: Pending, turn: string) {
    let status: Pending["status"] | "injected" = "unknown";
    try {
      const { target, text, messageId } = item;
      status =
        (
          await client.steer!({
            sessionId: key,
            input: { target, text, messageId },
          })
        ).outcome ?? "unknown";
    } catch {
      /* Lost IPC cannot prove that the adapter refused the request. */
    }
    if (get().guidance[key] !== item) return;
    if (status === "injected") {
      const c = get().conversations[key];
      if (c)
        set({
          conversations: {
            ...get().conversations,
            [key]: {
              ...c,
              turns: c.turns.map((t) => (t.id === turn ? guided(t, item) : t)),
            },
          },
        });
      if (!save(key)) status = "unknown";
    }
    if (status !== "injected") {
      if (status !== "not_sent") get().pauseQueue(key);
      const result = { ...item, status };
      if (!save(key, result))
        set({ guidance: { ...get().guidance, [key]: result } });
    }
    const resume = waiting.get(key);
    waiting.delete(key);
    resume?.();
  }
  const state: SteeringState = {
    guidance,
    async probeSteering(key) {
      const turn = eligible(key);
      if (!turn) return null;
      try {
        const { target } = await client.steer!({ sessionId: key, input: null });
        return target?.turnId === turn && eligible(key) === turn
          ? target
          : null;
      } catch {
        return null;
      }
    },
    steer(key, target, text) {
      const turn = get().conversations[key]?.turns.at(-1);
      if (
        !turn ||
        eligible(key) !== target.turnId ||
        !text.trim() ||
        text.length > 32000
      )
        return false;
      const item: Pending = {
        text,
        target,
        messageId: crypto.randomUUID(),
        status: "pending",
      };
      if (!save(key, item)) return false;
      void deliver(key, item, turn.id);
      return true;
    },
    dismissGuidance(key) {
      if (get().guidance[key]?.status !== "pending") save(key);
    },
  };
  return {
    state,
    forget,
    // Persist a one-way fence before the queue write. A crash or failed cleanup
    // must never offer the same transfer again, even after that queue has drained.
    transfer(key: string, id: string, text: string, enqueue: () => boolean) {
      const item = get().guidance[key];
      if (
        item?.status !== "not_sent" ||
        item.messageId !== id ||
        item.text !== text
      )
        return false;
      if (!save(key, { ...item, status: "transfer_unverified" })) return false;
      const queued = enqueue();
      save(key, queued ? undefined : item);
      return queued;
    },
    reconcile(key: string) {
      const item = get().guidance[key];
      if (
        item &&
        item.status !== "pending" &&
        get().conversations[key]?.turns.some((t) =>
          t.guidance?.some((g) => same(g, item)),
        )
      )
        save(key);
    },
    settle(key: string, normal: boolean, safe: boolean) {
      const item = get().guidance[key];
      if (item?.status === "pending")
        waiting.set(key, () => settle(key, normal, safe));
      else {
        if (item && item.status !== "not_sent") get().pauseQueue(key);
        settle(key, normal, safe);
      }
    },
  };
}
