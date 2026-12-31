import { useMemo, useRef, useState } from "react";
import type * as acp from "@agentclientprotocol/sdk";
import { IconPhoto, IconX } from "@tabler/icons-react";
import { Button } from "@ora/ui";
import { useTranslation } from "react-i18next";
import { ComposerEditor } from "../editor/composer-editor";
import { isEditUnchanged } from "./branch-helpers";
import type { ChatMessage } from "@ora/chat";

interface InlineMessageEditorProps {
  original: ChatMessage;
  initialText: string;
  initialImages: acp.ImageContent[];
  hasUnrestorableFiles?: boolean;
  disabled?: boolean;
  error?: string | null;
  onCancel: () => void;
  onSubmit: (text: string, images: acp.ImageContent[]) => void;
}

interface EditableImage {
  id: string;
  content: acp.ImageContent;
}

/** Reports whether an inline historical image can still be rendered from base64 data. */
function isUsableImage(image: acp.ImageContent): boolean {
  const data = image.data.trim();
  if (data === "" || !image.mimeType.startsWith("image/")) return false;
  try {
    return atob(data.replace(/\s+/g, "")).length > 0;
  } catch {
    return false;
  }
}

/** Reads one browser image into the ACP base64 image block shape. */
async function readImageFile(file: File): Promise<acp.ImageContent> {
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () =>
      reject(reader.error ?? new Error("failed to read image"));
    reader.onload = () => {
      if (typeof reader.result === "string") resolve(reader.result);
      else reject(new Error("failed to read image"));
    };
    reader.readAsDataURL(file);
  });
  const separator = dataUrl.indexOf(",");
  if (separator === -1) throw new Error("invalid image data");
  return {
    data: dataUrl.slice(separator + 1),
    mimeType: file.type,
    uri: file.name,
  };
}

/**
 * Inline editor mounted on a historical user message for editing and resending.
 *
 * Original inline images are restored by default and can be added or removed;
 * historical skill picks cannot be recovered, so the editor prompts reselection.
 */
export function InlineMessageEditor({
  original,
  initialText,
  initialImages,
  hasUnrestorableFiles = false,
  disabled = false,
  error = null,
  onCancel,
  onSubmit,
}: InlineMessageEditorProps) {
  const { t } = useTranslation();
  const [text, setText] = useState(initialText);
  const [images, setImages] = useState<EditableImage[]>(() =>
    initialImages.map((content) => ({ id: crypto.randomUUID(), content })),
  );
  const [imageError, setImageError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const imageContents = useMemo(
    () => images.map((image) => image.content),
    [images],
  );
  const usableImages = useMemo(
    () => imageContents.filter(isUsableImage),
    [imageContents],
  );
  const degradedImages = imageContents.length - usableImages.length;
  const trimmed = text.trim();
  const empty = trimmed === "" && usableImages.length === 0;
  const unchanged = isEditUnchanged(text, imageContents, original);
  const canSubmit = !disabled && !empty && !unchanged;

  const handleSubmit = () => {
    if (!canSubmit) return;
    onSubmit(trimmed, usableImages);
  };

  const handleAddImages = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    setImageError(null);
    try {
      const added = await Promise.all(
        Array.from(files)
          .filter((file) => file.type.startsWith("image/"))
          .map(async (file) => ({
            id: crypto.randomUUID(),
            content: await readImageFile(file),
          })),
      );
      if (added.length > 0) {
        setImages((current) => [...current, ...added]);
      }
    } catch {
      setImageError(t("chat.branch.imageReadFailed"));
    } finally {
      if (fileInputRef.current) fileInputRef.current.value = "";
    }
  };

  return (
    <div
      data-inline-edit
      className="w-full max-w-full rounded-2xl border border-border bg-background p-2.5 shadow-sm"
    >
      {images.length > 0 && (
        <div className="mb-2 flex flex-wrap gap-2">
          {images.map((image) => (
            <div
              key={image.id}
              className="relative flex items-center gap-1.5 rounded-lg border border-border bg-muted/40 p-1.5 text-xs"
            >
              {isUsableImage(image.content) ? (
                <img
                  src={`data:${image.content.mimeType};base64,${image.content.data}`}
                  alt={image.content.uri ?? t("chat.branch.attachedImage")}
                  className="size-12 rounded object-cover"
                />
              ) : (
                <div
                  data-degraded-image
                  className="flex size-12 items-center justify-center rounded bg-muted text-muted-foreground"
                  title={t("chat.branch.attachedImageUnavailable")}
                >
                  <IconPhoto className="size-4" />
                </div>
              )}
              <span className="max-w-24 truncate text-muted-foreground">
                {image.content.uri ?? t("chat.branch.attachedImage")}
              </span>
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                aria-label={t("chat.branch.removeImage")}
                onClick={() =>
                  setImages((current) =>
                    current.filter((candidate) => candidate.id !== image.id),
                  )
                }
              >
                <IconX className="size-3.5" />
              </Button>
            </div>
          ))}
        </div>
      )}

      <ComposerEditor
        initialText={initialText}
        placeholder={t("chat.branch.editPlaceholder")}
        autoFocus
        disabled={disabled}
        enterKey="submit"
        ariaLabel={t("chat.branch.editLabel")}
        className="min-h-12 text-sm"
        onSubmit={handleSubmit}
        onTextChange={setText}
      />

      <div className="mt-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <Button
            type="button"
            variant="ghost"
            size="xs"
            disabled={disabled}
            onClick={() => fileInputRef.current?.click()}
          >
            <IconPhoto className="size-3.5" />
            {t("chat.branch.addImage")}
          </Button>
          <input
            ref={fileInputRef}
            type="file"
            accept="image/*"
            multiple
            className="hidden"
            onChange={(event) => void handleAddImages(event.target.files)}
          />
          <span>{t("chat.branch.skillReselectHint")}</span>
        </div>
        <div className="flex items-center gap-1.5">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled}
            onClick={onCancel}
          >
            {t("common.cancel")}
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={!canSubmit}
            onClick={handleSubmit}
          >
            {t("chat.branch.resend")}
          </Button>
        </div>
      </div>

      {degradedImages > 0 && (
        <p
          role="status"
          className="mt-1.5 text-xs text-amber-600 dark:text-amber-400"
        >
          {t("chat.branch.attachmentUnavailableHint")}
        </p>
      )}
      {hasUnrestorableFiles && (
        <p
          role="status"
          className="mt-1.5 text-xs text-amber-600 dark:text-amber-400"
        >
          {t("chat.branch.fileContentUnavailableHint")}
        </p>
      )}
      {(empty || unchanged || error || imageError) && (
        <p role="alert" className="mt-1.5 text-xs text-destructive">
          {error ??
            imageError ??
            (empty
              ? t("chat.branch.emptyEditHint")
              : t("chat.branch.unchangedEditHint"))}
        </p>
      )}
    </div>
  );
}
