import { expect, it, vi } from "vitest";
import { addDocument, current, setDocuments } from "./attachment-queue";
import {
  useDraftSessionsStore,
  persistManagedIntent,
} from "../../state/stores/draft-sessions-store";

it("keeps a document-only managed intent until the attachment is removed", () => {
  const drafts = useDraftSessionsStore.getState();
  const id = drafts.ensureEmptyDraft({ projectId: null, taskId: null });
  const key = "draft:" + id;
  try {
    setDocuments(key, [
      { id: "pdf", name: "only.pdf", extension: "pdf", size: 24 },
    ]);
    drafts.discardIfEmpty(id);
    drafts.beginSend(id);
    expect(persistManagedIntent(id)).toBe(true);
    drafts.endSend(id);
    setDocuments(key, []);
    drafts.discardIfEmpty(id);
    expect(
      useDraftSessionsStore.getState().drafts.some((d) => d.id === id),
    ).toBe(false);
  } finally {
    drafts.remove(id);
  }
});

function source(name: string, read: () => Promise<ArrayBuffer>) {
  const file = new File(["ok"], name);
  Object.defineProperty(file, "arrayBuffer", { value: read });
  return file;
}

const bytes = () => Promise.resolve(new Uint8Array([111, 107]).buffer);
it("discards a removed pending read and isolates the next conversation", async () => {
  const a = "draft-a",
    b = "draft-b";
  let resolve!: (bytes: ArrayBuffer) => void;
  const pending = new Promise<ArrayBuffer>((done) => {
    resolve = done;
  });
  const read = vi.fn(() => pending);
  addDocument(a, source("slow.txt", read));
  await vi.waitFor(() => expect(read).toHaveBeenCalledOnce());
  setDocuments(a, []);
  addDocument(b, source("other.txt", bytes));
  resolve(await bytes());
  await vi.waitFor(() => expect(current(b)[0]?.result?.text).toBe("1: ok"));
  expect(current(a)).toEqual([]);
  expect(current(b)).toHaveLength(1);
  setDocuments(b, []);
});

it("keeps a frozen text result when a later read is denied", async () => {
  const key = "denied-read";
  const read = vi.fn(bytes);
  const file = source("source.txt", read);
  addDocument(key, file);
  await vi.waitFor(() => expect(current(key)[0]?.result?.text).toBe("1: ok"));
  read.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
  addDocument(key, file);
  await vi.waitFor(() => expect(current(key)[1]?.error).toBe("unreadable"));
  setDocuments(key, current(key).slice(0, 1));
  expect(current(key)[0].result?.text).toBe("1: ok");
  setDocuments(key, []);
});

it.each(["doc", "xls", "ppt"])(
  "rejects legacy %s before reading",
  async (ext) => {
    const read = vi.fn(bytes);
    const key = "legacy-" + ext;
    addDocument(key, source("legacy." + ext, read));
    await vi.waitFor(() => expect(current(key)[0]?.error).toBe("unsupported"));
    expect(read).not.toHaveBeenCalled();
    setDocuments(key, []);
  },
);
