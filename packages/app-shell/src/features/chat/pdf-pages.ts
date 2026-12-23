import type { PDFDocumentProxy } from "pdfjs-dist";
import { MAX_CHARACTERS, type Extracted } from "./attachment-content";

export const PDF_PAGE_LIMIT = 300;
export const PDF_OUTPUT_LIMIT = 1_000_000;

export class PdfLimit extends Error {
  readonly kind: "pdfPages" | "pdfMemory";
  readonly actual: number;
  constructor(kind: "pdfPages" | "pdfMemory", actual: number) {
    super(kind);
    this.kind = kind;
    this.actual = actual;
  }
}

export function selectPages(
  pages: readonly string[],
  start = 1,
  end = pages.length,
): Extracted {
  if (
    !Number.isInteger(start) ||
    !Number.isInteger(end) ||
    start < 1 ||
    start > end ||
    end > pages.length
  )
    throw new RangeError();
  const warnings: string[] = [];
  const lines: string[] = [];
  let total = 0,
    selected = 0;
  for (const [i, page] of pages.entries()) {
    const number = i + 1;
    const included = number >= start && number <= end;
    if (!page) {
      if (included) warnings.push("PDF p." + number);
      continue;
    }
    if (included && page.includes("�"))
      warnings.push("PDF p." + number + " (�)");
    const line = "Page " + number + ": " + page;
    const length = Array.from(line).length;
    total += length + (total ? 1 : 0);
    if (included) {
      selected += length + (selected ? 1 : 0);
      if (selected <= MAX_CHARACTERS) lines.push(line);
    }
  }
  if (start !== 1 || end !== pages.length)
    warnings.unshift("PDF p." + start + "–" + end + " / " + pages.length);
  return {
    pdf: { pages, start, end, total, selected },
    text: selected > MAX_CHARACTERS ? "" : lines.join("\n"),
    warnings,
  };
}

// Keep page text local to the draft. Only the selected range enters the prompt.
export async function readPdfPages(
  doc: PDFDocumentProxy,
  signal: AbortSignal,
): Promise<Extracted> {
  if (doc.numPages > PDF_PAGE_LIMIT)
    throw new PdfLimit("pdfPages", doc.numPages);
  const pages: string[] = [];
  let units = 0;
  for (let i = 1; i <= doc.numPages; i++) {
    signal.throwIfAborted();
    const page = await doc.getPage(i);
    try {
      const reader = page.streamTextContent().getReader();
      let text = "";
      for (;;) {
        signal.throwIfAborted();
        const { done, value } = await reader.read();
        if (done) break;
        for (const item of value.items) {
          if (!("str" in item)) continue;
          units += item.str.length + 1;
          if (units > PDF_OUTPUT_LIMIT) throw new PdfLimit("pdfMemory", units);
          text += item.str + (item.hasEOL ? "\n" : " ");
        }
      }
      pages.push(text.replaceAll("\0", "�").trim());
    } finally {
      page.cleanup();
    }
  }
  return selectPages(pages);
}
