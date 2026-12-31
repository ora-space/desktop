import type { AnchorHTMLAttributes, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuTrigger,
  ContextMenuItem,
  toast,
} from "@ora/ui";
import { writeClipboardText } from "../editor/text-edit-context-menu";
import { useOptionalPlatform } from "../../platform";

const HTTP_HREF = /^https?:/i;

export interface ChatExternalLinkProps extends Omit<
  AnchorHTMLAttributes<HTMLAnchorElement>,
  "target" | "rel"
> {
  href: string;
  children?: ReactNode;
}

/**
 * Renders a chat `http(s)` link that always leaves the webview.
 *
 * Desktop's main window registers no `on_new_window` hook (only plugin surface
 * webviews do, see `surface/hooks.rs`), so a plain `<a target="_blank">` click
 * is silently dropped there even though it opens fine in a real browser tab
 * and in every component test run under jsdom. Route the click through the
 * same `openExternalUrl` command the prompt box already uses instead of
 * relying on native new-window handling.
 */
export function ChatExternalLink({
  href,
  children,
  ...props
}: ChatExternalLinkProps) {
  const platform = useOptionalPlatform();
  const { t } = useTranslation();
  const anchor = (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      {...props}
      onClick={(event) => {
        props.onClick?.(event);
        if (platform === null || !HTTP_HREF.test(href)) {
          return;
        }
        event.preventDefault();
        void platform.openExternalUrl(href);
      }}
    >
      {children}
    </a>
  );
  if (!platform || !HTTP_HREF.test(href)) return anchor;
  return (
    <ContextMenu>
      <ContextMenuTrigger className="select-text" render={anchor} />
      <ContextMenuContent>
        <ContextMenuItem
          onClick={() =>
            void platform.openExternalUrl(href).catch(() =>
              toast.error(
                t("locationActions.openFailed", {
                  app: t("locationActions.openWeb"),
                }),
              ),
            )
          }
        >
          {t("locationActions.openWeb")}
        </ContextMenuItem>
        <ContextMenuItem
          onClick={async () => {
            if (await writeClipboardText(href))
              toast.success(t("locationActions.copied"));
            else toast.error(t("locationActions.copyFailed"));
          }}
        >
          {t("locationActions.copyWeb")}
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );
}
