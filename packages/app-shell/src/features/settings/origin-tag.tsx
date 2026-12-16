import { useTranslation } from "react-i18next";
import {
  badgeVariants,
  cn,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@ora/ui";
import { SourceParts } from "../../components/source-parts";
import {
  itemOriginParts,
  itemOriginText,
  originCopy,
  type ItemOrigin,
} from "./origin-display";

/**
 * The visible origin text: the providing plugin, then the marketplace.
 *
 * Use it alone where the surrounding row already explains the origin.
 */
export function OriginLabel({
  origin,
  pluginName,
  className,
}: ItemOrigin & { className?: string }) {
  const { t } = useTranslation();
  const item: ItemOrigin =
    pluginName === undefined ? { origin } : { origin, pluginName };
  return (
    <SourceParts
      data-slot="origin-label"
      parts={itemOriginParts(item, t)}
      className={className}
    />
  );
}

/** Spells out a possibly truncated origin and what it means for the item. */
export function OriginExplanation({ origin, pluginName }: ItemOrigin) {
  const { t } = useTranslation();
  return (
    <>
      <span className="block break-words font-medium">
        {itemOriginText(
          pluginName === undefined ? { origin } : { origin, pluginName },
          t,
        )}
      </span>
      <span className="mt-0.5 block text-muted-foreground">
        {originCopy(origin, t).description}
      </span>
    </>
  );
}

/**
 * A small badge naming an origin, with a tooltip giving it in full and explaining what it means.
 *
 * The badge shrinks with its container rather than claiming a fixed width, so give it a line of
 * its own instead of placing it beside a name it would squeeze. With `action` the badge becomes a
 * button, which the Skills page uses to open the owning plugin.
 */
export function OriginTag({
  origin,
  pluginName,
  className,
  action,
}: ItemOrigin & {
  className?: string;
  /** Makes the badge a button; `label` names what activating it does. */
  action?: { label: string; onActivate: () => void };
}) {
  const { t } = useTranslation();
  const item: ItemOrigin =
    pluginName === undefined ? { origin } : { origin, pluginName };
  const badgeClassName = cn(
    badgeVariants({ variant: "outline" }),
    "min-w-0 max-w-full shrink justify-start font-normal text-muted-foreground",
    className,
  );

  return (
    <Tooltip>
      {action === undefined ? (
        <TooltipTrigger
          render={<span data-slot="origin-tag" className={badgeClassName} />}
        >
          <OriginLabel {...item} />
        </TooltipTrigger>
      ) : (
        <TooltipTrigger
          data-slot="origin-tag"
          aria-label={`${itemOriginText(item, t)} · ${action.label}`}
          className={cn(
            badgeClassName,
            "cursor-pointer outline-none hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring",
          )}
          onClick={(event) => {
            event.stopPropagation();
            action.onActivate();
          }}
        >
          <OriginLabel {...item} />
        </TooltipTrigger>
      )}
      <TooltipContent className="block max-w-72 text-left">
        <OriginExplanation {...item} />
      </TooltipContent>
    </Tooltip>
  );
}
