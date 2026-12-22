import { TextLimit } from "./attachment-content";
import { extractOffice } from "./office-attachment";
self.onmessage = ({ data }: { data: { bytes: Uint8Array; ext: string } }) => {
  try {
    self.postMessage(extractOffice(data.bytes, data.ext));
  } catch (error) {
    if (error instanceof TextLimit) {
      self.postMessage({ error: "textLimit", actual: error.actual });
      return;
    }
    self.postMessage({
      error: error instanceof RangeError ? "limit" : "invalid",
    });
  }
};
