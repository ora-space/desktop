import {
  IconChevronDown,
  IconFile,
  IconFileText,
  IconFileTypePdf,
  IconFileSpreadsheet,
  IconPresentation,
  IconCode,
  IconX,
} from "@tabler/icons-react";
import { ImagePreviewDialog } from "./image-preview-dialog";
import { useState } from "react";
import type { usePdfDelivery } from "./use-pdf-delivery";
import { testedProvider, approvalKey, resolvedMode } from "./pdf-vision";
import { useTranslation } from "react-i18next";
import { type Attachment, textExtensions } from "./attachment-content";
import { selectPages, PDF_PAGE_LIMIT, PDF_OUTPUT_LIMIT } from "./pdf-pages";
import { MAX_CHARACTERS } from "./attachment-content";
import {
  characterCount,
  current,
  exceedsBudget,
  setDocuments,
} from "./attachment-queue";
export function DocumentList({
  delivery,
  chatKey,
}: {
  delivery: ReturnType<typeof usePdfDelivery>;
  chatKey: string;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState<string>();
  const [preview, setPreview] = useState<number>();

  const { documents: items, status, target, byId } = delivery;
  return (
    <div
      className="flex max-h-56 flex-col gap-1 overflow-y-auto"
      aria-live="polite"
    >
      {status && (
        <div
          role={status === "rendering" ? "status" : "alert"}
          className="text-xs font-medium"
        >
          {delivery.limit
            ? t("chat.documents." + delivery.limit.kind, {
                name: items.find((x) => x.id === delivery.limit?.id)?.name,
                page: delivery.limit.page,
                actual: delivery.limit.actual.toLocaleString(),
                limit: delivery.limit.limit.toLocaleString(),
              })
            : t("chat.documents." + status)}
        </div>
      )}
      {target.agent !== testedProvider && (
        <span className="text-xs text-muted-foreground">
          {t("chat.documents.unverifiedAgent")}
        </span>
      )}
      {items.map((item) => {
        const { id, extension, name, size, result, error, confirmed, actual } =
          item;
        const batch = byId?.get(id);
        const pictures = batch?.images ?? [];
        const omitted = batch?.omitted ?? [];
        const expanded = open === id;
        const needsConfirmation = !!result?.warnings.length && !confirmed;
        const activeImage =
          pictures.find((p) => p.page === preview) ?? pictures[0];
        const pdf = result?.pdf;
        const changePages = (start: number, end: number) => {
          if (!pdf) return;
          const next = selectPages(pdf.pages, start, end);
          setDocuments(
            chatKey,
            current(chatKey).map((entry) =>
              entry.id === id
                ? {
                    ...entry,
                    result: next,
                    confirmed: false,
                    approvedTarget: undefined,
                  }
                : entry,
            ),
          );
        };
        const Icon =
          extension === "pdf"
            ? IconFileTypePdf
            : extension === "xlsx" || extension === "csv"
              ? IconFileSpreadsheet
              : extension === "pptx"
                ? IconPresentation
                : ["txt", "md", "mdx", "docx"].includes(extension)
                  ? IconFileText
                  : textExtensions.includes(extension)
                    ? IconCode
                    : IconFile;
        return (
          <div
            key={id}
            className="flex shrink-0 items-start gap-1 rounded-md border border-border bg-muted/40 px-2 py-1 text-xs"
          >
            <div className="min-w-0 flex-1">
              <button
                type="button"
                className="flex min-h-6 w-full items-center gap-2 text-left hover:text-foreground"
                aria-expanded={expanded}
                aria-controls={
                  "attachment-" + id + (result ? " settings-" + id : "")
                }
                aria-label={t(
                  expanded
                    ? "chat.documents.collapse"
                    : "chat.documents.expand",
                  { name },
                )}
                onClick={() => {
                  setOpen(expanded ? undefined : id);
                  setPreview(undefined);
                }}
              >
                <Icon
                  className="size-4 shrink-0 text-muted-foreground"
                  aria-hidden="true"
                />
                <span
                  className="min-w-0 flex-1 truncate font-medium"
                  title={name}
                >
                  {name}
                </span>
                <span className="truncate text-muted-foreground">
                  {pdf
                    ? [
                        t("chat.documents." + resolvedMode(item, target)),
                        pdf.start + "–" + pdf.end + " / " + pdf.pages.length,
                        pictures.length
                          ? t("chat.documents.imageNumber", {
                              n: pictures.length,
                            })
                          : "",
                      ]
                        .filter(Boolean)
                        .join(" · ")
                    : size >= 1048576
                      ? (size / 1048576).toFixed(1) + " MiB"
                      : Math.ceil(size / 1024) + " KiB"}
                </span>
                {!status &&
                  needsConfirmation &&
                  (result?.text || pictures.length > 0) && (
                    <span className="shrink-0 font-medium text-amber-700 dark:text-amber-400">
                      {t("chat.documents.review")}
                    </span>
                  )}
                <IconChevronDown
                  aria-hidden="true"
                  className={
                    "size-4 shrink-0 transition-transform " +
                    (expanded ? "rotate-180" : "")
                  }
                />
              </button>
              <div
                hidden={!expanded}
                id={"attachment-" + id}
                className="border-t border-border pt-1"
              >
                <span className="text-muted-foreground">
                  {extension.toUpperCase()} · {size.toLocaleString()} B
                </span>
              </div>
              {!expanded &&
                pdf &&
                !pdf.selected &&
                !result?.visualOnly &&
                !pictures.length &&
                !status && (
                  <div role="alert" className="text-destructive">
                    {t("chat.documents.noPages")}
                  </div>
                )}
              {error ? (
                <div role="alert" className="text-destructive">
                  {t("chat.documents." + error, {
                    actual: (actual ?? size).toLocaleString(),
                    limit: MAX_CHARACTERS.toLocaleString(),
                    pages: PDF_PAGE_LIMIT,
                    units: PDF_OUTPUT_LIMIT.toLocaleString(),
                  })}
                </div>
              ) : !result ? (
                <div>{t("chat.documents.loading")}</div>
              ) : (
                <div
                  hidden={!expanded}
                  id={"settings-" + id}
                  className="space-y-1 pb-1"
                >
                  <p className="text-muted-foreground">
                    {t("chat.documents.contextNotice")}
                  </p>
                  {pdf && (
                    <div className="my-1 flex flex-wrap items-center gap-1">
                      <span>
                        {t("chat.documents.pages", {
                          pages: pdf.pages.length,
                          total: pdf.total.toLocaleString(),
                        })}
                      </span>
                      {(["start", "end"] as const).map((side) => (
                        <label key={side} className="flex items-center gap-1">
                          {t("chat.documents." + side)}
                          <select
                            className="rounded border border-border bg-background p-1"
                            value={pdf[side]}
                            onChange={(event) => {
                              const value = Number(event.target.value);
                              if (side === "start")
                                changePages(value, Math.max(value, pdf.end));
                              else
                                changePages(Math.min(value, pdf.start), value);
                            }}
                          >
                            {pdf.pages.map((_, index) => (
                              <option key={index} value={index + 1}>
                                {index + 1}
                              </option>
                            ))}
                          </select>
                        </label>
                      ))}
                      <span>
                        {t("chat.documents.selected", {
                          selected: pdf.selected.toLocaleString(),
                          limit: MAX_CHARACTERS.toLocaleString(),
                        })}
                      </span>
                    </div>
                  )}
                  {pdf && (
                    <div className="my-1 space-y-1">
                      <label className="flex flex-wrap items-center gap-1">
                        {t("chat.documents.mode")}
                        <select
                          className="rounded border border-border bg-background p-1"
                          value={item.mode ?? "auto"}
                          onChange={(e) => {
                            const mode = e.target.value as Attachment["mode"];
                            setDocuments(
                              chatKey,
                              current(chatKey).map((entry) =>
                                entry.id === id
                                  ? {
                                      ...entry,
                                      mode,
                                      confirmed: false,
                                      approvedTarget: undefined,
                                    }
                                  : entry,
                              ),
                            );
                          }}
                        >
                          {(["auto", "text", "mixed", "vision"] as const).map(
                            (mode) => (
                              <option
                                key={mode}
                                value={mode}
                                disabled={
                                  (mode === "mixed" || mode === "vision") &&
                                  target.support === "no"
                                }
                              >
                                {t("chat.documents." + mode)}
                                {mode === "auto"
                                  ? " · " +
                                    t(
                                      "chat.documents." +
                                        resolvedMode(
                                          { ...item, mode: "auto" },
                                          target,
                                        ),
                                    )
                                  : ""}
                              </option>
                            ),
                          )}
                        </select>
                        <span className="text-muted-foreground">
                          {t("chat.documents." + target.support)}
                        </span>
                      </label>
                      {resolvedMode(item, target) === "mixed" &&
                        (omitted.length > 0 || item.allFigures) && (
                          <div className="text-muted-foreground">
                            {omitted.length > 0 && (
                              <span className="mr-2">
                                {t("chat.documents.reduced", {
                                  count: omitted.length,
                                  pages: omitted.join(", "),
                                })}
                              </span>
                            )}
                            <button
                              type="button"
                              className="underline"
                              onClick={() =>
                                setDocuments(
                                  chatKey,
                                  current(chatKey).map((entry) =>
                                    entry.id === id
                                      ? {
                                          ...entry,
                                          allFigures: !entry.allFigures,
                                          confirmed: false,
                                          approvedTarget: undefined,
                                        }
                                      : entry,
                                  ),
                                )
                              }
                            >
                              {t(
                                item.allFigures
                                  ? "chat.documents.fewer"
                                  : "chat.documents.allFigures",
                              )}
                            </button>
                          </div>
                        )}
                      {resolvedMode(item, target) !== "text" && !status && (
                        <div className="flex flex-wrap items-start gap-x-3">
                          <span>
                            {t("chat.documents.pictureCount", {
                              pages: pictures.length,
                              bytes: pictures
                                .reduce((n, p) => n + p.size, 0)
                                .toLocaleString(),
                            })}
                          </span>
                          {activeImage && (
                            <details>
                              <summary className="cursor-pointer break-words">
                                {t("chat.documents.imagePreview")} ·{" "}
                                {pictures.map((p) => p.page).join(", ")}
                              </summary>
                              <select
                                aria-label={t("chat.documents.imagePreview")}
                                value={activeImage.page}
                                onChange={(e) =>
                                  setPreview(Number(e.target.value))
                                }
                                className="rounded border border-border bg-background p-1"
                              >
                                {pictures.map((pic) => (
                                  <option key={pic.page} value={pic.page}>
                                    PDF p.{pic.page}
                                  </option>
                                ))}
                              </select>
                              {expanded && (
                                <PdfThumbnail
                                  key={activeImage.page}
                                  name={name + " · PDF p." + activeImage.page}
                                  data={activeImage.data}
                                />
                              )}
                            </details>
                          )}
                        </div>
                      )}
                    </div>
                  )}
                  {pdf &&
                    !pdf.selected &&
                    !result.visualOnly &&
                    !pictures.length && (
                      <div role="alert" className="text-destructive">
                        {t("chat.documents.noPages")}
                      </div>
                    )}
                  {result.text && (
                    <details>
                      <summary className="cursor-pointer text-muted-foreground">
                        {t("chat.documents.preview", {
                          count: Array.from(result.text).length,
                        })}
                      </summary>
                      <pre className="max-h-32 overflow-auto whitespace-pre-wrap break-all">
                        {result.text}
                      </pre>
                    </details>
                  )}
                  {(result.text || pictures.length > 0) &&
                    result.warnings.length > 0 &&
                    (!pdf || !status) && (
                      <label className="flex items-start gap-1">
                        <input
                          type="checkbox"
                          checked={!!confirmed}
                          onChange={() =>
                            setDocuments(
                              chatKey,
                              current(chatKey).map((entry) =>
                                entry.id === id
                                  ? {
                                      ...entry,
                                      confirmed: !confirmed,
                                      approvedTarget: approvalKey(
                                        target,
                                        omitted,
                                      ),
                                    }
                                  : entry,
                              ),
                            )
                          }
                        />
                        {["GB18030", "UTF-16LE", "UTF-16BE"].includes(
                          result.warnings[0],
                        )
                          ? t("chat.documents.inferred", {
                              encoding: result.warnings[0],
                            })
                          : (result.warnings.some((w) => w.includes("�"))
                              ? t("chat.documents.glyph") + " "
                              : "") +
                            t(
                              pictures.length
                                ? "chat.documents.confirmImages"
                                : "chat.documents.partial",
                            ) +
                            " " +
                            result.warnings
                              .filter((x) => !x.startsWith("Images omitted:"))
                              .map((x) =>
                                [
                                  "visual",
                                  "cached",
                                  "missing",
                                  "unverifiedVision",
                                ].includes(x)
                                  ? t("chat.documents." + x)
                                  : x,
                              )
                              .join(", ")}
                      </label>
                    )}
                </div>
              )}
            </div>
            <button
              type="button"
              aria-label={t("chat.documents.remove", { name })}
              onClick={() =>
                setDocuments(
                  chatKey,
                  current(chatKey).filter((entry) => entry.id !== id),
                )
              }
              className="rounded p-1 hover:bg-muted"
            >
              <IconX className="size-4" />
            </button>
          </div>
        );
      })}
      {exceedsBudget(items) && (
        <div role="alert" className="text-xs text-destructive">
          {t("chat.documents.budget", {
            actual: characterCount(items).toLocaleString(),
            limit: MAX_CHARACTERS.toLocaleString(),
          })}
        </div>
      )}
    </div>
  );
}

function PdfThumbnail({ name, data }: { name: string; data: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const src = "data:image/jpeg;base64," + data;
  return (
    <>
      <button
        type="button"
        className="mx-auto block w-80 max-w-full cursor-zoom-in rounded focus-visible:ring-2 focus-visible:ring-ring"
        aria-label={t("chat.content.expandImage", { name })}
        onClick={() => setOpen(true)}
      >
        <img alt={name} loading="lazy" className="w-full" src={src} />
      </button>
      <ImagePreviewDialog
        fullscreen
        open={open}
        name={name}
        src={src}
        onOpenChange={setOpen}
      />
    </>
  );
}
