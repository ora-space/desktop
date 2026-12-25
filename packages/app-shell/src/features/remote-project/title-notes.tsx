import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";
import { IconInfoCircle } from "@tabler/icons-react";

/** An icon beside a dialog title with what is good to know but not needed to go on. */
function TitleNote({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            aria-label={label}
            className="inline-flex rounded-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          />
        }
      >
        <IconInfoCircle className="size-4" aria-hidden="true" />
      </TooltipTrigger>
      <TooltipContent className="block max-w-80 space-y-1.5 text-left leading-5">
        {children}
      </TooltipContent>
    </Tooltip>
  );
}

/** Says that the Agent stays on this computer and what that spares the server. */
export function AgentPlaceNote() {
  const { t } = useTranslation();
  return (
    <TitleNote label={t("remoteProject.mode.label")}>
      <p>{t("remote.description")}</p>
    </TitleNote>
  );
}

/** What trusting a server and project means. It informs and never has to be confirmed. */
export function TrustNotice() {
  const { t } = useTranslation();
  return (
    <TitleNote label={t("remoteProject.trust.label")}>
      <p>{t("remoteProject.trust.content")}</p>
      <p>{t("remoteProject.trust.dataFlow")}</p>
      <p>{t("remoteProject.trust.account")}</p>
    </TitleNote>
  );
}
