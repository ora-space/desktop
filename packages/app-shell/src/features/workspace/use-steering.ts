import { useEffect, useState } from "react";

import { useStore } from "zustand";
import { useChatStore } from "../../chat-store-context";

type Target = { turnId: string; attemptId: string };
export function useSteering(key: string | null, turn: string | undefined) {
  const store = useChatStore();
  const item = useStore(store, (s) => (key ? s.guidance[key] : undefined));
  const [ready, setReady] = useState<{ key: string; target: Target }>();
  useEffect(() => {
    if (!key || !turn || item) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function check(id: string) {
      const target = await store.getState().probeSteering(id);
      if (disposed) return;
      setReady((prev) =>
        target && target.turnId === turn
          ? prev?.target.attemptId === target.attemptId
            ? prev
            : { key: id, target }
          : undefined,
      );
      timer = setTimeout(() => void check(id), 1000);
    }
    void check(key);
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [store, key, turn, item]);
  return key && ready?.key === key && ready.target.turnId === turn && !item
    ? (text: string) => store.getState().steer(key, ready.target, text)
    : undefined;
}
