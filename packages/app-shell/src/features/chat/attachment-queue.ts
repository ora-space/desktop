import { TextLimit } from "./attachment-content";
import { PdfLimit } from "./pdf-pages";
import { useComposerInputStore } from "../../state/stores/composer-input-store";
import {
  activeModelReviewSession,
  useDraftSessionsStore,
} from "../../state/stores/draft-sessions-store";
import {
  type Attachment,
  type Extracted,
  MAX_BYTES,
  MAX_CHARACTERS,
  documentExtensions,
  extensionOf,
  extractText,
  textExtensions,
} from "./attachment-content";

const empty: Attachment[] = [];
export const current = (key: string) =>
  useComposerInputStore.getState().byKey[key]?.documents ?? empty;

export function setDocuments(key: string, documents: Attachment[]) {
  const drafts = useDraftSessionsStore.getState();
  const draftId = key.startsWith("draft:")
    ? key.slice("draft:".length)
    : drafts.drafts.find((d) => activeModelReviewSession(d) === key)?.id;
  if (draftId) {
    drafts.updateContent(draftId, {
      retainedDocuments: documents.length > 0,
    });
  }
  const store = useComposerInputStore.getState();
  store.setInput(key, {
    ...(store.byKey[key] ?? { text: "", images: [] }),
    documents,
    documentsExpired: false,
  });
}

export function useDocuments(key: string, enabled: boolean) {
  return useComposerInputStore((state) =>
    enabled ? (state.byKey[key]?.documents ?? empty) : empty,
  );
}

function office(bytes: Uint8Array, ext: string, signal: AbortSignal) {
  return new Promise<Extracted>((resolve, reject) => {
    const worker = new Worker(
      new URL("./office-reader.worker.ts", import.meta.url),
      { type: "module" },
    );
    const stop = () => worker.terminate();
    signal.addEventListener("abort", stop, { once: true });
    worker.onmessage = ({ data }) => {
      stop();
      if (data.error)
        reject(
          data.error === "textLimit" ? new TextLimit(data.actual) : data.error,
        );
      else resolve(data);
    };
    worker.onerror = () => {
      stop();
      reject("invalid");
    };
    worker.postMessage({ bytes, ext }, [bytes.buffer]);
  });
}

async function extract(
  file: File,
  ext: string,
  signal: AbortSignal,
  item: Attachment,
) {
  if (!documentExtensions.includes(ext)) throw "unsupported";
  if (file.size > MAX_BYTES) throw "limit";
  const bytes = new Uint8Array(await file.arrayBuffer());
  signal.throwIfAborted();
  if (bytes.length !== file.size) throw "unreadable";
  if (textExtensions.includes(ext)) return extractText(bytes, ext);
  if (ext === "pdf") {
    // PDF.js transfers the buffer. Freeze the same bytes for later page previews.
    const snapshot = new File([bytes], file.name, { type: "application/pdf" });
    const result = await (
      await import("./pdf-attachment")
    ).extractPdf(bytes, signal);
    item.source = snapshot;
    return result;
  }
  return office(bytes, ext, signal);
}

// Serialize heavy parsers so a multi-select cannot launch ten PDF workers at once.
let queue = Promise.resolve();
export function addDocument(
  key: string,
  file: File,
  error?: Attachment["error"],
  actual?: number,
) {
  const id = crypto.randomUUID(),
    extension = extensionOf(file.name);
  const item: Attachment = {
    id,
    extension,
    name: file.name,
    size: file.size,
    error,
    actual,
  };
  setDocuments(key, [...current(key), { ...item }]);
  if (error) return;
  queue = queue.then(async () => {
    const present = () => current(key).some((entry) => entry.id === id);
    if (!present()) return;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 15000);
    const unsubscribe = useComposerInputStore.subscribe(() => {
      if (!present()) controller.abort();
    });
    try {
      const aborted = new Promise<never>((_, reject) =>
        controller.signal.addEventListener("abort", () => reject("timeout"), {
          once: true,
        }),
      );
      item.result = await Promise.race([
        extract(file, extension, controller.signal, item),
        aborted,
      ]);
    } catch (reason) {
      if (reason instanceof PdfLimit || reason instanceof TextLimit)
        item.actual = reason.actual;
      item.error =
        reason instanceof TextLimit
          ? "textLimit"
          : reason instanceof Error && reason.message === "decodeLimit"
            ? "decodeLimit"
            : reason instanceof PdfLimit
              ? reason.kind
              : reason instanceof Error &&
                  (reason.message === "encoding" || reason.message === "empty")
                ? reason.message
                : reason instanceof RangeError
                  ? "limit"
                  : reason === "unreadable" ||
                      reason === "unsupported" ||
                      reason === "timeout" ||
                      reason === "limit"
                    ? reason
                    : reason instanceof DOMException
                      ? "unreadable"
                      : "invalid";
    } finally {
      clearTimeout(timer);
      unsubscribe();
    }
    if (present())
      setDocuments(
        key,
        current(key).map((entry) => (entry.id === id ? { ...item } : entry)),
      );
  });
}

export function characterCount(items: Attachment[]) {
  return items.reduce(
    (sum, item) =>
      sum +
      (item.result?.pdf?.selected ??
        Array.from(item.result?.text ?? "").length),
    0,
  );
}
export function exceedsBudget(items: Attachment[]) {
  return characterCount(items) > MAX_CHARACTERS;
}
