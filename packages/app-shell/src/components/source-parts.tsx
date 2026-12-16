import { Fragment, type ComponentProps } from "react";
import { cn } from "@ora/ui";

/**
 * A source written as one line of parts, such as a plugin and its marketplace.
 *
 * Each part truncates on its own, so a long plugin name cannot push the marketplace out of sight
 * or the other way round.
 */
export function SourceParts({
  parts,
  className,
  ...props
}: Omit<ComponentProps<"span">, "children"> & { parts: readonly string[] }) {
  return (
    <span
      className={cn("grid min-w-0 max-w-full justify-start", className)}
      style={{
        // Equal tracks that stop at their content: a short part stays whole and only the long one
        // gives way, which flex shrinking would not guarantee.
        gridTemplateColumns: parts.map(() => "minmax(0,auto)").join(" auto "),
      }}
      {...props}
    >
      {parts.map((part, index) => (
        // Parts are positional and may repeat, so the position is their identity.
        <Fragment key={index}>
          {index > 0 && <span className="whitespace-pre"> · </span>}
          <span className="truncate">{part}</span>
        </Fragment>
      ))}
    </span>
  );
}
