import {
  useState,
  startTransition,
  useRef,
  useEffect,
  type ReactNode,
} from "react";
import type { CatalogNavigation } from "./use-catalog-navigation";
import { useTranslation } from "react-i18next";
import { Button, Input } from "@ora/ui";
import {
  IconSearch,
  IconX,
  IconChevronDown,
  IconChevronRight,
} from "@tabler/icons-react";

export function CatalogSearch({
  label,
  value,
  wide = false,
  onChange,
}: {
  label: string;
  value: string;
  wide?: boolean;
  onChange: (text: string) => void;
}) {
  const { t } = useTranslation();
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const element = input.current;
    if (!element) return;
    const onKey = (event: KeyboardEvent) => {
      if (
        !(event.ctrlKey || event.metaKey) ||
        event.key.toLowerCase() !== "f" ||
        event.altKey ||
        event.shiftKey ||
        event.defaultPrevented
      )
        return;
      if (
        document.activeElement !== document.body &&
        element.closest('[role="dialog"]') !==
          document.activeElement?.closest('[role="dialog"]')
      )
        return;
      event.preventDefault();
      element.focus();
      element.select();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);
  return (
    <div
      className={
        wide ? "relative min-w-0 grow basis-48" : "relative min-w-0 flex-1"
      }
    >
      <IconSearch className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
      <Input
        ref={input}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (
            event.key === "Escape" &&
            value &&
            !event.nativeEvent.isComposing
          ) {
            event.preventDefault();
            event.stopPropagation();
            onChange("");
          }
        }}
        placeholder={label}
        aria-label={label}
        className="px-8 placeholder:truncate"
      />
      {value === "" && (
        <kbd
          aria-hidden="true"
          className="pointer-events-none absolute right-2 top-1/2 hidden -translate-y-1/2 rounded border border-border px-1.5 py-0.5 font-sans text-[10px] text-muted-foreground lg:block"
        >
          Ctrl F
        </kbd>
      )}
      {value !== "" && (
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          className="absolute right-1 top-1/2 -translate-y-1/2"
          aria-label={t("settings.catalog.clear")}
          onClick={() => {
            onChange("");
            input.current?.focus();
          }}
        >
          <IconX />
        </Button>
      )}
    </div>
  );
}

const batch = 12;
const initialRows = 6;

// Single lists keep the same control in the sticky toolbar, including when
// keyboard focus would otherwise disappear with a "show more" footer.
export function CatalogToggle({
  navigation,
  count,
}: {
  navigation: CatalogNavigation;
  count: number;
}) {
  const { t } = useTranslation();
  if (count <= initialRows) return null;
  const expanded = navigation.limit > 0;
  return (
    <button
      type="button"
      aria-expanded={expanded}
      className="flex h-8 shrink-0 items-center gap-1 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
      onClick={(event) => {
        const viewport = event.currentTarget.closest(
          '[data-slot="scroll-area-viewport"]',
        );
        if (expanded && viewport) viewport.scrollTop = 0;
        navigation.change({ limit: expanded ? 0 : batch });
      }}
    >
      {expanded
        ? t("settings.catalog.preview", { count: initialRows })
        : t("settings.catalog.expand", { count })}
      <IconChevronDown
        className={expanded ? "size-3.5 rotate-180" : "size-3.5"}
      />
    </button>
  );
}

// Measure whole batches so varying descriptions and responsive grids need no
// guessed row height. Keep focused controls mounted during keyboard navigation.
function CatalogBlock({
  offset,
  heights,
  children,
}: {
  offset: number;
  heights: Map<number, number>;
  children: () => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [height, setHeight] = useState(() => heights.get(offset));
  useEffect(() => {
    const element = ref.current;
    if (!element || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(
      ([entry]) => {
        if (!entry || !element.isConnected) return;
        if (entry.isIntersecting) {
          heights.delete(offset);
          setHeight(undefined);
        } else if (
          !element.contains(document.activeElement) &&
          entry.boundingClientRect.height > 0
        ) {
          heights.set(offset, entry.boundingClientRect.height);
          setHeight(entry.boundingClientRect.height);
        }
      },
      {
        root: element.closest('[data-slot="scroll-area-viewport"]'),
        rootMargin: "640px 0px",
      },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [offset, heights]);
  return (
    <div ref={ref} style={{ height }}>
      {height === undefined && children()}
    </div>
  );
}

export function Catalog<T>({
  navigation,
  items,
  label,
  preview,
  hideHeader,
  children,
}: {
  navigation: CatalogNavigation;
  items: readonly T[];
  label: string;
  preview?: number;
  hideHeader?: boolean;
  children: (visible: readonly T[]) => ReactNode;
}) {
  const { t } = useTranslation();
  const { collapsed, change, limit } = navigation;
  const count = items.length;
  const threshold = hideHeader ? initialRows : preview;
  const compact = threshold !== undefined && count > threshold && limit === 0;
  const shown = compact ? threshold : Math.max(limit, batch);
  const [browseHeights] = useState(() => new Map<number, number>());
  const [searchHeights] = useState(() => new Map<number, number>());
  useEffect(() => {
    if (!navigation.query && (compact || collapsed)) browseHeights.clear();
    searchHeights.clear();
  }, [navigation.query, compact, collapsed, browseHeights, searchHeights]);
  const section = useRef<HTMLElement>(null);
  const sentinel = useRef<HTMLButtonElement>(null);

  // Load ahead inside the settings viewport. The button also works for keyboard
  // navigation and in environments without intersection observation.
  useEffect(() => {
    const target = sentinel.current;
    if (!target || typeof IntersectionObserver === "undefined") return;
    let active = true;
    const observer = new IntersectionObserver(
      (entries) => {
        if (active && entries.some((entry) => entry.isIntersecting)) {
          observer.disconnect();
          startTransition(() => change({ limit: shown + batch }));
        }
      },
      {
        root: target.closest('[data-slot="scroll-area-viewport"]'),
        rootMargin: "0px 0px 440px",
      },
    );
    observer.observe(target);
    return () => {
      active = false;
      observer.disconnect();
    };
  }, [change, shown]);
  const Chevron = collapsed ? IconChevronRight : IconChevronDown;
  const fold = (
    patch: Partial<Pick<CatalogNavigation, "collapsed" | "limit">>,
  ) => {
    const element = section.current;
    const viewport = element?.closest('[data-slot="scroll-area-viewport"]');
    if (
      viewport &&
      element &&
      !hideHeader &&
      element.getBoundingClientRect().top < viewport.getBoundingClientRect().top
    ) {
      viewport.scrollTop +=
        element.getBoundingClientRect().top -
        viewport.getBoundingClientRect().top;
    }
    if (viewport && hideHeader) viewport.scrollTop = 0;
    change(patch);
  };
  return (
    <section ref={section} aria-label={label}>
      {!hideHeader && (
        <div
          className={
            preview
              ? "sticky top-0 z-10 flex min-h-10 items-center gap-2 bg-popover py-1"
              : "mb-2 flex items-center gap-2 text-muted-foreground"
          }
        >
          <h3 className="min-w-0 text-sm font-medium">
            {preview ? (
              <button
                type="button"
                aria-expanded={!collapsed}
                className="flex items-center gap-1 rounded-md py-1 pr-1 hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => fold({ collapsed: !collapsed })}
              >
                <Chevron className="size-4 text-muted-foreground" />
                {label}
              </button>
            ) : (
              label
            )}
          </h3>
          <span className="rounded-md bg-muted px-1.5 py-0.5 text-xs tabular-nums text-muted-foreground">
            {count}
          </span>
          {preview && !collapsed && count > preview && (
            <button
              type="button"
              className="ml-auto flex items-center gap-1 rounded-md px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
              onClick={() => fold({ limit: compact ? batch : 0 })}
            >
              {compact
                ? t("settings.catalog.expand", { count })
                : t("settings.catalog.preview", { count: preview })}
              <IconChevronDown
                className={compact ? "size-3.5" : "size-3.5 rotate-180"}
              />
            </button>
          )}
        </div>
      )}
      {!collapsed &&
        (compact || count <= batch ? (
          children(items.slice(0, shown))
        ) : (
          <div className="space-y-3">
            {Array.from(
              { length: Math.ceil(Math.min(count, shown) / batch) },
              (_, index) => {
                const offset = index * batch;
                return (
                  <CatalogBlock
                    key={JSON.stringify([navigation.query, offset])}
                    offset={offset}
                    heights={navigation.query ? searchHeights : browseHeights}
                  >
                    {() => children(items.slice(offset, offset + batch))}
                  </CatalogBlock>
                );
              },
            )}
          </div>
        ))}
      {!collapsed && !compact && count > shown && (
        <button
          type="button"
          ref={sentinel}
          className="mt-2 w-full rounded-md py-2 text-xs text-muted-foreground hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
          onClick={() => change({ limit: shown + batch })}
        >
          {t("settings.catalog.more")}
        </button>
      )}
      {!collapsed && threshold !== undefined && count > threshold && (
        <button
          type="button"
          aria-expanded={!compact}
          className="mx-auto mt-2 flex items-center justify-center gap-1 rounded-lg px-3 py-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          onClick={() =>
            compact ? change({ limit: batch }) : fold({ limit: 0 })
          }
        >
          {compact
            ? t("settings.catalog.remaining", { count: count - threshold })
            : t("settings.catalog.collapse")}
          <IconChevronDown
            className={compact ? "size-3.5" : "size-3.5 rotate-180"}
          />
        </button>
      )}
    </section>
  );
}
