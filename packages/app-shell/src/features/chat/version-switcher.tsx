import { useContext } from "react";
import { IconChevronLeft, IconChevronRight } from "@tabler/icons-react";
import { Button } from "@ora/ui";
import { useTranslation } from "react-i18next";
import { VersionContext } from "./version-context";
import { versionChoices } from "./entry-versions";

export function VersionSwitcher({ seq, turn }: { seq?: number; turn: number }) {
  const context = useContext(VersionContext);
  const { t } = useTranslation();
  if (!context || seq === undefined) return null;
  const siblings = versionChoices(context.session, context.sessions, seq, turn);
  const currentIndex = siblings.findIndex((s) => s.active);
  if (currentIndex < 0 || siblings.length < 2) return null;
  const switchSibling = (delta: number) => {
    const next =
      siblings[(currentIndex + delta + siblings.length) % siblings.length];
    if (next) context.select(next.target);
  };
  return (
    <div className="mt-1 flex justify-end text-xs text-muted-foreground">
      {" "}
      {siblings.length > 1 && (
        <span className="inline-flex items-center gap-1 rounded-md border border-border/70 bg-background px-1 py-0.5">
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={t("chat.branch.previousVersion")}
            onClick={() => switchSibling(-1)}
          >
            <IconChevronLeft className="size-3.5" />
          </Button>
          <span className="min-w-8 text-center tabular-nums">
            {t("chat.branch.versionPosition", {
              current: currentIndex + 1,
              total: siblings.length,
            })}
          </span>
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={t("chat.branch.nextVersion")}
            onClick={() => switchSibling(1)}
          >
            <IconChevronRight className="size-3.5" />
          </Button>
        </span>
      )}
    </div>
  );
}
