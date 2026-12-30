import { useState, useEffect } from "react";
import { toast } from "@ora/ui";
import { useTranslation } from "react-i18next";
import { usePlatform } from "../../../platform";
import { writeClipboardText } from "../../editor/text-edit-context-menu";

/** Inspect on user gestures only. Focus checks compare metadata without reading contents. */
export function useDocumentActions(path: string | null) {
  const { locationActions: host } = usePlatform();
  const { t } = useTranslation();
  const [file, setFile] = useState<string | null>(null);
  const [opened, setOpened] = useState<{
    path: string;
    revision: string;
  } | null>(null);
  const [changed, setChanged] = useState<string | null>(null);
  const inspect = host.documentAction;
  const failure = () => toast.error(t("locationActions.documentFailed"));
  const probe = async () => {
    if (!path || !inspect) return;
    setFile(null);
    const result = await inspect(path, "inspect").catch(() => null);
    if (result?.kind === "file") setFile(path);
  };
  useEffect(() => {
    if (!opened || opened.path !== path || !inspect) return;
    let cancelled = false;
    let checking = false;
    const check = async () => {
      if (checking) return;
      checking = true;
      const result = await inspect(path, "inspect").catch(() => null);
      checking = false;
      if (
        !cancelled &&
        result &&
        (result.kind !== "file" || result.revision !== opened.revision)
      ) {
        setOpened(
          result.kind === "file" ? { path, revision: result.revision } : null,
        );
        setChanged(path);
        toast.warning(t("locationActions.changed"));
      }
    };
    window.addEventListener("focus", check);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", check);
    };
  }, [opened, path, inspect, t]);
  const launch = async (target: "document" | "vscode") => {
    if (!path) return;
    try {
      const result = await inspect?.(path, "inspect");
      if (target === "document") {
        if (!host.openDocument) return failure();
        await host.openDocument(path);
      } else await host.open("vscode", path);
      setChanged(null);
      setOpened(
        result?.kind === "file" ? { path, revision: result.revision } : null,
      );
    } catch {
      failure();
    }
  };
  const perform = async (action: "saveAs" | "copyText") => {
    if (!path || !inspect) return;
    try {
      const result = await inspect(path, action);
      switch (result.kind) {
        case "cancelled":
          return;
        case "saved":
          toast.success(t("locationActions.saved"));
          return;
        case "exists":
        case "tooLarge":
        case "binary":
          toast.error(t(`locationActions.${result.kind}`));
          return;
        case "text":
          if (await writeClipboardText(result.text))
            toast.success(t("locationActions.copied"));
          else toast.error(t("locationActions.copyFailed"));
          return;
        default:
          failure();
      }
    } catch {
      failure();
    }
  };
  return {
    probe,
    launch,
    perform,
    isFile: path !== null && file === path,
    changed: path !== null && changed === path,
  };
}
