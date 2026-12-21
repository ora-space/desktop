import {
  isValidElement,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type ComponentPropsWithoutRef,
  type ReactNode,
  type RefObject,
} from "react";
import {
  IconCheck,
  IconChevronsDown,
  IconChevronsUp,
  IconCopy,
} from "@tabler/icons-react";
import { Button, cn } from "@ora/ui";
import type { Components, UrlTransform } from "react-markdown";
import type * as acp from "@agentclientprotocol/sdk";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import { useTranslation } from "react-i18next";
import remarkGfm from "remark-gfm";
import type { BundledLanguage, ThemedTokenWithVariants } from "shiki";
import {
  prepareAssistantMessageMarkdown,
  remarkSoftBreaks,
} from "./assistant-message-markdown";
import { ChatExternalLink } from "./chat-external-link";
import { unwrapMarkdownDocument } from "./markdown-document";
import { prepareStreamingMarkdown } from "./streaming-markdown";
import {
  ChatMarkdownAnchor,
  ChatMarkdownCode,
  ChatMarkdownListItem,
  ChatMarkdownParagraph,
  ChatMarkdownPre,
  ChatMarkdownTableCell,
} from "./chat-link/markdown-overrides";
import { useChatLinkContext } from "./chat-link/context";
import {
  prepareUserMessageMarkdown,
  remarkComposerHighlight,
} from "./user-message-markdown";
import {
  fileQuoteMarkdownComponents,
  remarkComposerFileQuote,
  remarkComposerFileReference,
} from "./user-message-file-quotes";
import {
  promptTokenMarkdownComponents,
  remarkComposerPromptTokens,
} from "./user-message-prompt-tokens";

interface MarkdownMessageProps {
  content: string;
  streaming?: boolean;
}

export type MarkdownDensity = "default" | "compact";

interface MarkdownDocumentProps {
  content: string;
  components?: Components;
  /** Compact fits secondary user bubbles without oversized headings/margins. */
  density?: MarkdownDensity;
  /** Commands the current Agent advertised; unknown slash tokens stay plain text. */
  availableCommands?: acp.AvailableCommand[];
  /** Optional URL sanitizer override; defaults to react-markdown's safe transform. */
  urlTransform?: UrlTransform;
}

const LANGUAGE_CLASS_PATTERN = /(?:^|\s)language-([^\s]+)/;
const markdownRemarkPlugins = [remarkGfm];
const messageRemarkPlugins = [remarkGfm, remarkSoftBreaks];
const highlightedCodeCache = new Map<
  string,
  Promise<ThemedTokenWithVariants[][] | null>
>();

/**
 * Shiki language ids are lowercase (`c++`, `c#`); fence labels like `C++`
 * are common in the composer and fail the highlighter if passed through.
 */
function resolveHighlightLanguage(language: string): string {
  return language.trim().toLowerCase();
}

interface ShikiTokenStyle extends CSSProperties {
  "--shiki-dark"?: string;
}

interface MarkdownAstPosition {
  start: { offset?: number };
  end: { offset?: number };
}

interface MarkdownAstNode {
  type: string;
  value?: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  children?: MarkdownAstNode[];
  position?: MarkdownAstPosition;
}

interface StreamingRevealState {
  renderedLength: number;
  revealStart: number;
  streaming: boolean;
}

interface StreamingRevealSpanProps extends ComponentPropsWithoutRef<"span"> {
  node?: MarkdownAstNode;
  registryRef: RefObject<Set<HTMLElement>>;
  "data-stream-text-reveal"?: boolean;
}

function createMarkdownComponents(density: MarkdownDensity): Components {
  const compact = density === "compact";
  return {
    a: ({ children, href, ...props }) =>
      href === undefined ? (
        // A URL transform can reject a destination and omit `href`; keep the anchor
        // attribute-less instead of turning it into `href=""` (the current page).
        <a
          className="font-medium text-primary underline decoration-primary/45 underline-offset-4 transition-colors hover:decoration-primary focus-visible:rounded-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          {...props}
        >
          {children}
        </a>
      ) : (
        <ChatExternalLink
          className="font-medium text-primary underline decoration-primary/45 underline-offset-4 transition-colors hover:decoration-primary focus-visible:rounded-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          href={href}
          {...props}
        >
          {children}
        </ChatExternalLink>
      ),
    blockquote: ({ children, ...props }) => (
      <blockquote
        className={
          compact
            ? "my-1.5 border-l-2 border-border pl-2.5 text-muted-foreground"
            : "my-3 border-l-2 border-border pl-3 text-muted-foreground"
        }
        {...props}
      >
        {children}
      </blockquote>
    ),
    code: ({ children, className, ...props }) => {
      const inlineClassName =
        className === undefined
          ? "rounded-sm border border-border/70 bg-muted/80 px-1.5 py-[0.15em] font-mono text-[0.85em] text-foreground"
          : className;
      return (
        <code className={inlineClassName} {...props}>
          {children}
        </code>
      );
    },
    h1: ({ children, ...props }) => (
      <h1
        className={
          compact
            ? "mb-2 mt-3 text-xl font-semibold leading-7 first:mt-0"
            : "mb-3 mt-6 text-2xl font-semibold leading-8 first:mt-0"
        }
        {...props}
      >
        {children}
      </h1>
    ),
    h2: ({ children, ...props }) => (
      <h2
        className={
          compact
            ? "mb-1 mt-2 text-[15px] font-semibold leading-6 first:mt-0"
            : "mb-2 mt-5 text-xl font-semibold leading-8 first:mt-0"
        }
        {...props}
      >
        {children}
      </h2>
    ),
    h3: ({ children, ...props }) => (
      <h3
        className={
          compact
            ? "mb-1 mt-1.5 text-sm font-semibold leading-5 first:mt-0"
            : "mb-2 mt-4 text-lg font-semibold leading-7 first:mt-0"
        }
        {...props}
      >
        {children}
      </h3>
    ),
    h4: ({ children, ...props }) => (
      <h4
        className={
          compact
            ? "mb-1 mt-1.5 text-sm font-semibold leading-5 first:mt-0"
            : "mb-2 mt-3 text-base font-semibold leading-6 first:mt-0"
        }
        {...props}
      >
        {children}
      </h4>
    ),
    h5: ({ children, ...props }) => (
      <h5
        className={
          compact
            ? "mb-0.5 mt-1 text-[13px] font-semibold leading-5 first:mt-0"
            : "mb-2 mt-3 text-sm font-semibold leading-5 first:mt-0"
        }
        {...props}
      >
        {children}
      </h5>
    ),
    h6: ({ children, ...props }) => (
      <h6
        className={
          compact
            ? "mb-0.5 mt-1 text-[12px] font-semibold leading-4 first:mt-0"
            : "mb-2 mt-3 text-sm font-semibold leading-5 first:mt-0"
        }
        {...props}
      >
        {children}
      </h6>
    ),
    hr: (props) => (
      <hr
        className={compact ? "my-2 border-border" : "my-4 border-border"}
        {...props}
      />
    ),
    del: ({ children, ...props }) => (
      <del className="text-muted-foreground line-through" {...props}>
        {children}
      </del>
    ),
    mark: ({ children, className, ...props }) => (
      <mark
        {...props}
        className={cn(
          "composer-user-highlight rounded-sm bg-[rgb(255,255,0)] px-0.5 text-foreground dark:bg-yellow-300/90",
          className,
        )}
      >
        {children}
      </mark>
    ),
    li: ({ children, ...props }) => (
      <li className={compact ? "my-0.5 pl-1" : "my-1 pl-1"} {...props}>
        {children}
      </li>
    ),
    ol: ({ children, ...props }) => (
      <ol
        className={
          compact
            ? "my-1.5 list-decimal space-y-0.5 pl-5 marker:text-muted-foreground"
            : "my-3 list-decimal space-y-1 pl-6 marker:text-muted-foreground"
        }
        {...props}
      >
        {children}
      </ol>
    ),
    p: ({ children, ...props }) => (
      <p
        className={
          compact ? "my-1.5 first:mt-0 last:mb-0" : "my-3 first:mt-0 last:mb-0"
        }
        {...props}
      >
        {children}
      </p>
    ),
    pre: ({ children }) => {
      if (
        isValidElement<{ children?: ReactNode; className?: string }>(children)
      ) {
        const language =
          children.props.className?.match(LANGUAGE_CLASS_PATTERN)?.[1] ??
          "text";
        return (
          <CodeBlock
            code={String(children.props.children).replace(/\n$/, "")}
            language={language}
            compact={compact}
          />
        );
      }
      return <pre>{children}</pre>;
    },
    table: ({ children, ...props }) => (
      <div
        className={
          compact
            ? "my-1.5 max-w-full overflow-x-auto rounded-md border border-border/70"
            : "my-3 max-w-full overflow-x-auto rounded-md border border-border/70"
        }
      >
        <table
          className="w-max min-w-full border-collapse text-left text-[13px] leading-5"
          {...props}
        >
          {children}
        </table>
      </div>
    ),
    td: ({ children, ...props }) => (
      <td className="border-t border-border/70 px-3 py-2 align-top" {...props}>
        {children}
      </td>
    ),
    th: ({ children, ...props }) => (
      <th className="bg-muted/55 px-3 py-2 font-medium" {...props}>
        {children}
      </th>
    ),
    ul: ({ children, ...props }) => (
      <ul
        className={
          compact
            ? "my-1.5 list-disc space-y-0.5 pl-5 marker:text-muted-foreground"
            : "my-3 list-disc space-y-1 pl-6 marker:text-muted-foreground"
        }
        {...props}
      >
        {children}
      </ul>
    ),
  };
}

const markdownComponents = createMarkdownComponents("default");
// Only the compact surface renders sent prompts, so only it turns quote fences
// and skill/command/role tokens back into chips.
const compactMarkdownComponents = {
  ...createMarkdownComponents("compact"),
  ...fileQuoteMarkdownComponents,
  ...promptTokenMarkdownComponents,
};
/**
 * Preserves assistant link destinations for chat-link while keeping media URLs
 * sanitized. A rejected media URL is dropped rather than emptied: `src=""` makes
 * React warn and the browser refetch the page.
 */
const assistantUrlTransform: UrlTransform = (url, key, node) => {
  if (node.tagName === "a" && key === "href") return url;
  const transformed = defaultUrlTransform(url);
  return transformed === "" ? undefined : transformed;
};

/** Stable `pre` override so index updates do not remount CodeBlock state. */
function ChatMarkdownPreOverride({
  children,
}: ComponentPropsWithoutRef<"pre">) {
  return (
    <ChatMarkdownPre renderCodeBlock={renderChatMarkdownCodeBlock}>
      {children}
    </ChatMarkdownPre>
  );
}

/** Module-level callback so ChatMarkdownPreOverride keeps a stable component type. */
function renderChatMarkdownCodeBlock(code: string, language: string) {
  return <CodeBlock code={code} language={language} />;
}

/** Renders raw, non-streaming Markdown on the same safe GFM and visual foundation as chat. */
export function MarkdownDocument({
  content,
  components,
  density = "default",
  availableCommands = [],
  urlTransform,
}: MarkdownDocumentProps) {
  const baseComponents =
    density === "compact" ? compactMarkdownComponents : markdownComponents;
  const mergedComponents = useMemo(
    () =>
      components === undefined
        ? baseComponents
        : { ...baseComponents, ...components },
    [baseComponents, components],
  );
  const remarkPlugins = useMemo(() => {
    if (density !== "compact") return markdownRemarkPlugins;
    return [
      ...markdownRemarkPlugins,
      remarkComposerHighlight,
      remarkComposerFileReference,
      [
        remarkComposerPromptTokens,
        {
          availableCommandNames: new Set(
            availableCommands.map(({ name }) => name),
          ),
        },
      ] as [
        typeof remarkComposerPromptTokens,
        { availableCommandNames: Set<string> },
      ],
      remarkComposerFileQuote,
    ];
  }, [availableCommands, density]);
  const parseable =
    density === "compact" ? prepareUserMessageMarkdown(content) : content;
  return (
    <div
      data-selectable
      className={
        density === "compact"
          ? "min-w-0 break-words text-[14px] leading-6 text-foreground [&_:first-child]:mt-0 [&_:last-child]:mb-0"
          : "min-w-0 break-words text-[15px] leading-[26px] text-foreground"
      }
    >
      <ReactMarkdown
        remarkPlugins={remarkPlugins}
        components={mergedComponents}
        urlTransform={urlTransform}
      >
        {parseable}
      </ReactMarkdown>
    </div>
  );
}

/** Renders untrusted assistant Markdown without enabling raw HTML execution. */
export function MarkdownMessage({
  content,
  streaming = false,
}: MarkdownMessageProps) {
  const markdown = unwrapMarkdownDocument(content);
  const chatLink = useChatLinkContext();
  const markdownWithLinks = useMemo(
    (): Components =>
      chatLink === null
        ? markdownComponents
        : {
            ...markdownComponents,
            a: ChatMarkdownAnchor,
            code: ChatMarkdownCode,
            p: ChatMarkdownParagraph,
            li: ChatMarkdownListItem,
            td: ChatMarkdownTableCell,
            pre: ChatMarkdownPreOverride,
          },
    [chatLink],
  );
  const renderedMarkdown = useFrameBatchedMarkdown(markdown, streaming);
  const parseableMarkdown = useMemo(() => {
    const completeMarkdown = streaming
      ? prepareStreamingMarkdown(renderedMarkdown)
      : renderedMarkdown;
    return prepareAssistantMessageMarkdown(completeMarkdown);
  }, [renderedMarkdown, streaming]);
  const [storedRevealState, setStoredRevealState] =
    useState<StreamingRevealState>(() => ({
      renderedLength: renderedMarkdown.length,
      revealStart: streaming ? 0 : renderedMarkdown.length,
      streaming,
    }));
  let revealState = storedRevealState;
  if (
    storedRevealState.renderedLength !== renderedMarkdown.length ||
    storedRevealState.streaming !== streaming
  ) {
    // Chat content is append-only while streaming. Length is therefore enough
    // to retain the prior boundary without rescanning an ever-growing string.
    revealState = {
      renderedLength: renderedMarkdown.length,
      revealStart:
        streaming && renderedMarkdown.length >= storedRevealState.renderedLength
          ? storedRevealState.renderedLength
          : renderedMarkdown.length,
      streaming,
    };
    setStoredRevealState(revealState);
  }
  const revealPlugin = useMemo(
    () => createStreamingRevealPlugin(revealState.revealStart),
    [revealState.revealStart],
  );
  const revealNodesRef = useRef(new Set<HTMLElement>());
  const streamingMarkdownComponents = useMemo<Components>(
    () => ({
      ...markdownWithLinks,
      span: (props) => (
        <StreamingRevealSpan {...props} registryRef={revealNodesRef} />
      ),
    }),
    [markdownWithLinks],
  );
  const rehypePlugins = useMemo(
    () => (streaming ? [revealPlugin] : []),
    [revealPlugin, streaming],
  );
  const markdownBody = useMemo(
    () => (
      <ReactMarkdown
        remarkPlugins={messageRemarkPlugins}
        rehypePlugins={rehypePlugins}
        components={streaming ? streamingMarkdownComponents : markdownWithLinks}
        urlTransform={chatLink === null ? undefined : assistantUrlTransform}
      >
        {parseableMarkdown}
      </ReactMarkdown>
    ),
    [
      parseableMarkdown,
      rehypePlugins,
      streaming,
      streamingMarkdownComponents,
      markdownWithLinks,
      chatLink,
    ],
  );

  useLayoutEffect(() => {
    if (streaming) animateStreamingReveal(revealNodesRef.current);
  }, [renderedMarkdown, streaming]);

  return (
    <div
      data-selectable
      className="min-w-0 break-words text-[15px] leading-[26px] text-foreground"
    >
      {markdownBody}
    </div>
  );
}

/** Coalesces stream chunks per frame while guaranteeing progress during continuous output. */
function useFrameBatchedMarkdown(markdown: string, streaming: boolean) {
  const [renderedMarkdown, setRenderedMarkdown] = useState(markdown);
  const latestMarkdownRef = useRef(markdown);
  const committedMarkdownRef = useRef(markdown);
  const frameRef = useRef<number | null>(null);

  useLayoutEffect(() => {
    latestMarkdownRef.current = markdown;
    if (committedMarkdownRef.current === markdown || frameRef.current !== null)
      return;

    const scheduleFrame =
      window.requestAnimationFrame ??
      ((callback: FrameRequestCallback) =>
        window.setTimeout(() => callback(performance.now()), 16));
    frameRef.current = scheduleFrame(() => {
      frameRef.current = null;
      const latestMarkdown = latestMarkdownRef.current;
      committedMarkdownRef.current = latestMarkdown;
      setRenderedMarkdown(latestMarkdown);
    });
  }, [markdown]);

  useEffect(
    () => () => {
      if (frameRef.current === null) return;
      if (window.cancelAnimationFrame)
        window.cancelAnimationFrame(frameRef.current);
      else window.clearTimeout(frameRef.current);
    },
    [],
  );

  return streaming ? renderedMarkdown : markdown;
}

/** Creates one Markdown transform that marks only newly streamed prose for reveal animation. */
function createStreamingRevealPlugin(revealStart: number) {
  return () => (tree: MarkdownAstNode) => {
    wrapStreamingText(tree, revealStart);
  };
}

/** Wraps text after the previous stream boundary while leaving code structures untouched. */
function wrapStreamingText(node: MarkdownAstNode, revealStart: number) {
  if (
    node.tagName === "code" ||
    node.tagName === "pre" ||
    node.children === undefined
  )
    return;
  for (let index = node.children.length - 1; index >= 0; index -= 1) {
    const child = node.children[index]!;
    const childEndOffset = child.position?.end.offset;
    // Source-ordered HAST lets us stop as soon as we reach stable content,
    // keeping reveal work proportional to the newest streamed suffix.
    if (childEndOffset !== undefined && childEndOffset <= revealStart) break;
    if (child.type !== "text" || child.value === undefined) {
      wrapStreamingText(child, revealStart);
      continue;
    }

    const startOffset = child.position?.start.offset;
    if (startOffset === undefined || childEndOffset === undefined) continue;

    const sourceLength = childEndOffset - startOffset;
    // Entities and escapes can make source offsets diverge from visible text.
    // Revealing the whole node is preferable to hiding freshly streamed text
    // behind an unsafe proportional offset.
    const splitIndex =
      revealStart <= startOffset || sourceLength !== child.value.length
        ? 0
        : Math.min(child.value.length, revealStart - startOffset);
    const stableText = child.value.slice(0, splitIndex);
    const revealedText = child.value.slice(splitIndex);
    if (revealedText === "") continue;
    const revealNode: MarkdownAstNode = {
      type: "element",
      tagName: "span",
      properties: { dataStreamTextReveal: true },
      children: [{ ...child, value: revealedText }],
    };
    node.children.splice(
      index,
      1,
      ...(stableText === ""
        ? [revealNode]
        : [{ ...child, value: stableText }, revealNode]),
    );
  }
}

/** Animates the latest prose batch and releases compositor resources when it settles. */
function animateStreamingReveal(nodes: ReadonlySet<HTMLElement>) {
  if (typeof HTMLElement.prototype.animate !== "function") return;
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  nodes.forEach((node) => {
    node.getAnimations().forEach((animation) => animation.cancel());
    const animation = node.animate([{ opacity: 0.2 }, { opacity: 1 }], {
      duration: 180,
      easing: "cubic-bezier(0.2, 0, 0, 1)",
    });
    animation.addEventListener("finish", () => animation.cancel(), {
      once: true,
    });
  });
}

/** Registers one animated Markdown span without rescanning the complete message DOM. */
function StreamingRevealSpan({
  node,
  registryRef,
  "data-stream-text-reveal": reveal,
  ...props
}: StreamingRevealSpanProps) {
  const spanRef = useRef<HTMLSpanElement>(null);
  const shouldReveal =
    reveal === true || node?.properties?.dataStreamTextReveal === true;

  useLayoutEffect(() => {
    const span = spanRef.current;
    if (!shouldReveal || span === null) return;
    const registry = registryRef.current;
    registry.add(span);
    return () => {
      registry.delete(span);
    };
  }, [registryRef, shouldReveal]);

  return (
    <span
      ref={spanRef}
      data-stream-text-reveal={shouldReveal || undefined}
      {...props}
    />
  );
}

/** Wraps fenced code with persistent copy and disclosure controls. */
function CodeBlock({
  code,
  language,
  compact = false,
}: {
  code: string;
  language: string;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(true);
  const [copied, setCopied] = useState(false);
  const lineCount = code === "" ? 0 : code.split(/\r?\n/).length;

  const copyCode = () => {
    navigator.clipboard.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <div
      data-expanded={expanded}
      className={`markdown-code-block max-w-full overflow-hidden rounded-r-md border-l-2 ${
        compact ? "my-1.5" : "my-3"
      } ${
        expanded
          ? "border-foreground/45 bg-white dark:border-border dark:bg-[var(--code-background)]"
          : "border-border bg-[var(--code-background)]"
      }`}
    >
      <div data-selection-control className="flex min-h-9 items-center px-3">
        <span className="font-mono text-[11px] font-medium text-muted-foreground">
          {language}
        </span>
        <span className="mx-2 h-3 w-px bg-border" aria-hidden="true" />
        <span className="text-[11px] text-muted-foreground" aria-live="polite">
          {expanded
            ? t("chat.codeLineCount", { count: lineCount })
            : t("chat.codeLinesCollapsed", { count: lineCount })}
        </span>
        <div className="ml-auto flex items-center gap-0.5">
          <Button
            variant="ghost"
            size="icon-xs"
            onClick={copyCode}
            aria-label={copied ? t("chat.codeCopied") : t("chat.copyCode")}
          >
            {copied ? (
              <IconCheck className="size-3.5 text-emerald-600" />
            ) : (
              <IconCopy className="size-3.5" />
            )}
          </Button>
          <Button
            variant="ghost"
            size="icon-xs"
            onClick={() => setExpanded((current) => !current)}
            aria-expanded={expanded}
            aria-label={
              expanded ? t("chat.collapseCode") : t("chat.expandCode")
            }
          >
            {expanded ? (
              <IconChevronsUp className="size-3.5" />
            ) : (
              <IconChevronsDown className="size-3.5" />
            )}
          </Button>
        </div>
      </div>
      {expanded && (
        <pre className="max-w-full overflow-x-auto px-4 pb-3 pt-2 font-mono text-[13px] leading-6">
          <HighlightedCode code={code} language={language} />
        </pre>
      )}
    </div>
  );
}

/** Highlights fenced code with VS Code's TextMate grammars and paired default themes. */
function HighlightedCode({
  code,
  language,
}: {
  code: string;
  language: string;
}) {
  const [tokens, setTokens] = useState<ThemedTokenWithVariants[][] | null>(
    null,
  );

  useEffect(() => {
    let active = true;
    const highlightLanguage = resolveHighlightLanguage(language);
    const cacheKey = `${highlightLanguage}\u0000${code}`;
    let pending = highlightedCodeCache.get(cacheKey);
    if (pending === undefined) {
      pending = import("shiki")
        .then(({ codeToTokensWithThemes }) =>
          codeToTokensWithThemes(code, {
            lang: highlightLanguage as BundledLanguage,
            themes: { light: "light-plus", dark: "dark-plus" },
          }),
        )
        .catch(() => null);
      highlightedCodeCache.set(cacheKey, pending);
    }
    pending.then((nextTokens) => {
      if (active) setTokens(nextTokens);
    });
    return () => {
      active = false;
    };
  }, [code, language]);

  if (tokens === null) return <code>{code}</code>;
  return (
    <code>
      {tokens.map((line, lineIndex) => (
        <span key={lineIndex} className="block min-h-6">
          {line.map((token, tokenIndex) => {
            const light = token.variants.light;
            const dark = token.variants.dark;
            const style: ShikiTokenStyle = {
              color: light?.color,
              "--shiki-dark": dark?.color,
            };
            return (
              <span
                key={`${tokenIndex}-${token.offset}`}
                className="shiki-token"
                style={style}
              >
                {token.content}
              </span>
            );
          })}
        </span>
      ))}
    </code>
  );
}
