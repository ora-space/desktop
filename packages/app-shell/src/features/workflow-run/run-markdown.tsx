import { createContext, useContext } from "react";
import type { Components } from "react-markdown";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { cn } from "@ora/ui";

// Keep the scrollbars in layout: removing one can change the measured height
// across the fold threshold and make the expand button oscillate.
const FoldedPreview = createContext(false);
/**
 * Stage-scale Markdown for run content the reader actually reads: node instructions and
 * committed output. Links stay inert text on purpose — the desktop shell owns navigation, so a
 * stray href must never move the webview away from the run.
 */
const runMarkdownComponents: Components = {
  a: ({ children }) => (
    <span className="underline decoration-foreground/30 underline-offset-2">
      {children}
    </span>
  ),
  blockquote: ({ children }) => (
    <blockquote className="my-3 border-l-2 border-border pl-3 text-muted-foreground">
      {children}
    </blockquote>
  ),
  code: ({ className, children }) =>
    className === undefined ? (
      <code className="rounded bg-muted px-1 py-0.5 font-mono text-[0.9em] text-foreground">
        {children}
      </code>
    ) : (
      <code className="font-mono text-[13px] leading-5 text-foreground/90">
        {children}
      </code>
    ),
  h1: ({ children }) => (
    <h3 className="mt-4 mb-2 text-base font-semibold tracking-tight first:mt-0">
      {children}
    </h3>
  ),
  h2: ({ children }) => (
    <h3 className="mt-4 mb-2 text-base font-semibold tracking-tight first:mt-0">
      {children}
    </h3>
  ),
  h3: ({ children }) => (
    <h4 className="mt-3 mb-1.5 text-sm font-semibold first:mt-0">{children}</h4>
  ),
  h4: ({ children }) => (
    <h4 className="mt-3 mb-1.5 text-sm font-semibold first:mt-0">{children}</h4>
  ),
  h5: ({ children }) => (
    <h4 className="mt-3 mb-1.5 text-sm font-semibold first:mt-0">{children}</h4>
  ),
  h6: ({ children }) => (
    <h4 className="mt-3 mb-1.5 text-sm font-semibold first:mt-0">{children}</h4>
  ),
  hr: () => <hr className="my-3 border-border/60" />,
  img: ({ alt }) => <span>{alt}</span>,
  li: ({ children }) => <li className="pl-0.5">{children}</li>,
  ol: ({ children, start }) => (
    <ol start={start} className="my-2 list-decimal space-y-1 pl-5">
      {children}
    </ol>
  ),
  p: ({ children }) => <p className="my-2 first:mt-0 last:mb-0">{children}</p>,
  pre: function Pre({ children }) {
    return (
      <pre
        tabIndex={useContext(FoldedPreview) ? -1 : undefined}
        className="my-3 overflow-x-auto rounded-lg border border-border/70 bg-muted/40 px-3 py-2.5"
      >
        {children}
      </pre>
    );
  },
  table: function Table({ children }) {
    return (
      <div
        tabIndex={useContext(FoldedPreview) ? -1 : undefined}
        className="my-3 overflow-x-auto"
      >
        <table className="w-full border-collapse text-left text-xs">
          {children}
        </table>
      </div>
    );
  },
  td: ({ children, style }) => (
    <td
      style={style}
      className="border-b border-border/40 px-2 py-1.5 align-top"
    >
      {children}
    </td>
  ),
  th: ({ children, style }) => (
    <th
      style={style}
      className="border-b border-border/70 px-2 py-1.5 font-medium text-muted-foreground"
    >
      {children}
    </th>
  ),
  ul: ({ children }) => (
    <ul className="my-2 list-disc space-y-1 pl-5">{children}</ul>
  ),
};

interface RunMarkdownProps {
  folded?: boolean;
  text: string;
  className?: string;
}

/** Renders run text as Markdown; the caller owns selection, copy and surrounding chrome. */
export function RunMarkdown({
  text,
  className,
  folded = false,
}: RunMarkdownProps) {
  return (
    <div
      className={cn(
        "min-w-0 break-words text-sm leading-6 text-foreground/90 [overflow-wrap:anywhere]",
        className,
      )}
    >
      <FoldedPreview.Provider value={folded}>
        <ReactMarkdown
          remarkPlugins={[remarkGfm]}
          components={runMarkdownComponents}
        >
          {text}
        </ReactMarkdown>
      </FoldedPreview.Provider>
    </div>
  );
}
