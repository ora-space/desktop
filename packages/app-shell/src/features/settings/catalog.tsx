import { useRef, type ReactNode } from "react";
import type { CatalogNavigation } from "./use-catalog-navigation";
import { useTranslation } from "react-i18next";
import { Button, Input } from "@ora/ui";
import {
  IconSearch,
  IconX,
  IconChevronDown,
  IconChevronRight,
  IconChevronLeft,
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
  return (
    <div
      className={
        wide ? "relative min-w-0 grow basis-64" : "relative min-w-0 flex-1"
      }
    >
      <IconSearch className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
      <Input
        ref={input}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        placeholder={label}
        aria-label={label}
        className="px-8"
      />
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

export function Catalog<T>({
  navigation,
  items,
  label,
  size = 8,
  collapsible = false,
  children,
}: {
  navigation: CatalogNavigation;
  items: readonly T[];
  label: string;
  size?: number;
  collapsible?: boolean;
  children: (page: readonly T[]) => ReactNode;
}) {
  const { t } = useTranslation();
  const { collapsed, change } = navigation;
  const count = items.length;
  const last = Math.max(0, Math.ceil(count / size) - 1);
  // Deleting the last item of a page must leave the previous page accessible.
  const page = Math.min(navigation.page, last);
  const start = page * size;
  const Chevron = collapsed ? IconChevronRight : IconChevronDown;
  return (
    <section aria-label={label}>
      <div className="mb-2 flex min-h-7 flex-wrap items-center gap-2">
        <h3 className="min-w-0 text-sm font-medium">
          {collapsible ? (
            <button
              type="button"
              aria-expanded={!collapsed}
              className="flex items-center gap-1 rounded-md py-1 pr-2 text-foreground hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
              onClick={() => change({ collapsed: !collapsed })}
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
        {!collapsed && last > 0 && (
          <div className="ml-auto flex items-center gap-1 text-muted-foreground">
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={page === 0}
              aria-label={t("settings.catalog.previous", { label })}
              onClick={() => change({ page: page - 1 })}
            >
              <IconChevronLeft />
            </Button>
            <select
              className="h-7 cursor-pointer rounded-md border border-border bg-background px-1 text-xs tabular-nums hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
              aria-label={t("settings.catalog.range", { label })}
              value={page}
              onChange={(event) => change({ page: Number(event.target.value) })}
            >
              {Array.from({ length: last + 1 }, (_, index) => (
                <option key={index} value={index}>
                  {index * size + 1}–{Math.min(count, (index + 1) * size)}
                </option>
              ))}
            </select>
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={page === last}
              aria-label={t("settings.catalog.next", { label })}
              onClick={() => change({ page: page + 1 })}
            >
              <IconChevronRight />
            </Button>
          </div>
        )}
      </div>
      {!collapsed && children(items.slice(start, start + size))}
    </section>
  );
}
