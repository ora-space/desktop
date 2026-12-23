/// <reference types="vite/client" />
import { getDocument, PDFWorker, OPS, type PDFDocumentProxy } from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import { readPdfPages } from "./pdf-pages";
import { type Extracted } from "./attachment-content";

export function extractPdf(
  bytes: Uint8Array,
  signal: AbortSignal,
): Promise<Extracted> {
  return withPdf(bytes, signal, (doc) => readPdfPages(doc, signal));
}

async function withPdf<T>(
  bytes: Uint8Array,
  signal: AbortSignal,
  run: (doc: PDFDocumentProxy) => Promise<T>,
): Promise<T> {
  signal.throwIfAborted();
  const port = new Worker(workerUrl, { type: "module" });
  const worker = PDFWorker.create({ port });
  const task = getDocument({
    data: bytes,
    worker,
    isEvalSupported: false,
    useWorkerFetch: false,
    disableFontFace: false,
    useSystemFonts: true,
    stopAtErrors: true,
    isOffscreenCanvasSupported: false,
  });
  const abort = () => {
    port.terminate();
  };
  signal.addEventListener("abort", abort, { once: true });
  try {
    const doc = await task.promise;
    return await run(doc);
  } finally {
    signal.removeEventListener("abort", abort);
    void task.destroy().catch(() => undefined);
    worker.destroy();
    port.terminate();
  }
}

import {
  checkPageBudget,
  chooseFigures,
  type PageImage,
  type RenderPlan,
} from "./pdf-vision";

// Vector plots often have no embedded raster. This is a hint, not a classifier.
export function hasGraphics(ops: number[]) {
  let paths = 0;
  for (const op of ops) {
    if (
      op === OPS.paintImageXObject ||
      op === OPS.paintInlineImageXObject ||
      op === OPS.paintImageMaskXObject ||
      op === OPS.shadingFill
    )
      return true;
    if (op === OPS.constructPath && ++paths >= 4) return true;
  }
  return false;
}

export async function renderPages(
  plan: RenderPlan,
  signal: AbortSignal,
  remaining: { bytes: number; count: number },
) {
  const bytes = new Uint8Array(await plan.source.arrayBuffer());
  return withPdf(bytes, signal, async (doc) => {
    const images: PageImage[] = [];
    const candidates: number[] = [];
    for (let number = plan.start; number <= plan.end; number++) {
      signal.throwIfAborted();
      const text = plan.pages[number - 1];
      if (
        plan.mode === "vision" ||
        !text ||
        text.includes("�") ||
        /[∑∫√∏∂∇≈≠≤≥]/u.test(text)
      ) {
        candidates.push(number);
        continue;
      }
      const page = await doc.getPage(number);
      try {
        if (hasGraphics((await page.getOperatorList()).fnArray))
          candidates.push(number);
      } finally {
        page.cleanup();
      }
    }
    const selected = chooseFigures(
      candidates,
      plan.pages,
      plan.mode === "vision" || plan.allFigures,
    );
    const omitted = candidates.filter((n) => !selected.includes(n));
    const compact =
      plan.mode === "mixed" && !plan.allFigures && candidates.length > 4;
    for (const number of selected) {
      signal.throwIfAborted();
      const page = await doc.getPage(number);
      const canvas = document.createElement("canvas");
      try {
        checkPageBudget(plan, number, 0, remaining);
        const size = page.getViewport({ scale: 1 });
        const viewport = page.getViewport({
          scale: (compact ? 1152 : 1600) / Math.max(size.width, size.height),
        });
        canvas.width = Math.max(1, Math.ceil(viewport.width));
        canvas.height = Math.max(1, Math.ceil(viewport.height));
        signal.throwIfAborted();
        const job = page.render({ canvas, viewport, background: "white" });
        const cancel = () => job.cancel();
        signal.addEventListener("abort", cancel, { once: true });
        try {
          await job.promise;
        } finally {
          signal.removeEventListener("abort", cancel);
        }
        const url = canvas.toDataURL("image/jpeg", compact ? 0.78 : 0.87);
        if (!url.startsWith("data:image/jpeg;base64,"))
          throw new Error("render");
        const data = url.slice(url.indexOf(",") + 1);
        const length =
          (data.length * 3) / 4 -
          (data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0);
        checkPageBudget(plan, number, length, remaining);
        remaining.bytes -= length;
        remaining.count--;
        images.push({ page: number, data, size: length });
      } finally {
        canvas.width = 0;
        canvas.height = 0;
        page.cleanup();
      }
    }
    return { images, omitted };
  });
}
