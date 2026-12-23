import { useEffect, useEffectEvent, useMemo, useState } from "react";
import type { Attachment } from "./attachment-content";
import {
  ImageLimit,
  preparePdf,
  resolvedMode,
  type RenderPlan,
  type PageImage,
  type VisionTarget,
} from "./pdf-vision";

type Batch = {
  key: string;
  byId: Map<string, { images: PageImage[]; omitted: number[] }>;
  limit?: ImageLimit;
  error?: "renderFailed" | "renderLimit" | "timeout";
};
export function usePdfDelivery(
  items: Attachment[],
  target: VisionTarget,
  images: { size: number }[],
) {
  const total = images.reduce((n, x) => n + x.size, 0);
  const plans: RenderPlan[] = [];
  let blocked = false;
  for (const item of items) {
    const pdf = item.result?.pdf;
    const mode = resolvedMode(item, target);
    if (!pdf || mode === "text") continue;
    if (target.support === "no" || !item.source) {
      blocked = true;
      continue;
    }
    plans.push({
      id: item.id,
      source: item.source,
      mode,
      allFigures: item.allFigures,
      pages: pdf.pages,
      start: pdf.start,
      end: pdf.end,
    });
  }
  const key =
    blocked || !plans.length
      ? ""
      : JSON.stringify([
          target.key,
          total,
          images.length,
          plans.map((p) => [p.id, p.start, p.end, p.mode, p.allFigures]),
        ]);
  const [batch, setBatch] = useState<Batch>();
  if (batch && batch.key !== key) setBatch(undefined);
  const run = useEffectEvent(async (signal: AbortSignal) => {
    const byId: Batch["byId"] = new Map();
    try {
      const { renderPages } = await import("./pdf-attachment");
      const remaining = {
        bytes: 10 * 1024 * 1024 - total,
        count: 32 - images.length,
      };
      for (const plan of plans) {
        signal.throwIfAborted();
        byId.set(plan.id, await renderPages(plan, signal, remaining));
      }
      if (!signal.aborted) setBatch({ key, byId });
    } catch (error) {
      if (!signal.aborted)
        setBatch({
          key,
          byId: new Map(),
          limit: error instanceof ImageLimit ? error : undefined,
          error: error instanceof RangeError ? "renderLimit" : "renderFailed",
        });
    }
  });
  useEffect(() => {
    if (!key) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      controller.abort();
      setBatch({ key, byId: new Map(), error: "timeout" });
    }, 30000);
    // Debounce rapid changes of page range before creating a PDF worker.
    const start = setTimeout(() => {
      void run(controller.signal).finally(() => clearTimeout(timer));
    }, 180);
    return () => {
      clearTimeout(start);
      clearTimeout(timer);
      controller.abort();
    };
  }, [key]);
  const active = key && batch?.key === key ? batch : undefined;
  const prepared = useMemo(() => {
    const pictures: PageImage[] = [];
    const documents = items.map((item) => {
      const data = active?.byId.get(item.id);
      const pages = data?.images ?? [];
      const prepared = preparePdf(
        item,
        target,
        pages,
        images.length + pictures.length,
        data?.omitted,
      );
      pictures.push(...pages);
      return prepared;
    });
    return { documents, pictures };
  }, [active, images.length, items, target]);
  return {
    ...prepared,
    ...(active?.limit ? { limit: active.limit } : {}),
    byId: active?.byId,
    status: blocked
      ? "unsupportedVision"
      : key && !active
        ? "rendering"
        : active?.error,
    target,
  };
}
