import { useTranslation } from "react-i18next";
import { Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";
import { IconInfoCircle } from "@tabler/icons-react";

const ROWS = ["internet", "install", "close"] as const;

/**
 * Says that the Agent stays on this computer, and on request how that differs from tools that put
 * it on the server. Only what a person notices, no component names.
 */
export function ModeDifference() {
  const { t } = useTranslation();
  return (
    <div className="space-y-2 rounded-md bg-muted/50 px-3 py-2.5 text-xs leading-5 text-muted-foreground">
      <p>{t("remote.description")}</p>
      <details>
        <summary className="w-fit cursor-pointer text-foreground">
          {t("remoteProject.mode.learnMore")}
        </summary>
        <table className="mt-2 w-full table-fixed border-collapse text-left">
          <thead>
            <tr className="align-top text-foreground">
              <th className="w-1/4 pr-2 pb-1.5 font-normal" />
              <th className="pr-3 pb-1.5 font-medium">
                {t("remoteProject.mode.here")}
              </th>
              <th className="pb-1.5 font-medium">
                {t("remoteProject.mode.there")}
              </th>
            </tr>
          </thead>
          <tbody>
            {ROWS.map((row) => (
              <tr key={row} className="border-t border-border/70 align-top">
                <th className="py-1.5 pr-2 font-normal text-foreground">
                  {t(`remoteProject.mode.${row}`)}
                </th>
                <td className="py-1.5 pr-3">
                  {t(`remoteProject.mode.${row}.here`)}
                </td>
                <td className="py-1.5">
                  {t(`remoteProject.mode.${row}.there`)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </div>
  );
}

/** What trusting a server and project means. It informs and never has to be confirmed. */
export function TrustNotice() {
  const { t } = useTranslation();
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            aria-label={t("remoteProject.trust.label")}
            className="inline-flex rounded-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          />
        }
      >
        <IconInfoCircle className="size-4" aria-hidden="true" />
      </TooltipTrigger>
      <TooltipContent className="block max-w-80 space-y-1.5 text-left leading-5">
        <p>{t("remoteProject.trust.content")}</p>
        <p>{t("remoteProject.trust.dataFlow")}</p>
        <p>{t("remoteProject.trust.account")}</p>
      </TooltipContent>
    </Tooltip>
  );
}
