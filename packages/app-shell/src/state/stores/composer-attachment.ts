/** In-memory document draft shared by the composer and its per-conversation store. */
export type Extracted = {
  text: string;
  warnings: string[];
  imagePages?: { image: number; page: number }[];
  visualOnly?: boolean;
  pdf?: {
    pages: readonly string[];
    start: number;
    end: number;
    total: number;
    selected: number;
  };
};
export interface Attachment {
  id: string;
  name: string;
  size: number;
  extension: string;
  result?: Extracted;
  source?: File;
  allFigures?: boolean;
  mode?: "auto" | "text" | "mixed" | "vision";
  approvedTarget?: string;
  confirmed?: boolean;
  actual?: number;
  error?:
    | "pdfPages"
    | "pdfMemory"
    | "textLimit"
    | "decodeLimit"
    | "count"
    | "fileSize"
    | "batchSize"
    | "imageSize"
    | "imageTotal"
    | "encoding"
    | "empty"
    | "unsupported"
    | "limit"
    | "invalid"
    | "timeout"
    | "unreadable"
    | "missing";
}
