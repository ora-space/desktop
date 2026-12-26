import { useEffect, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { cn } from "@ora/ui";
import type { SelectionAlignMode } from "./selection-align";

interface WorkflowSelectionMenuProps {
  point: { x: number; y: number };
  selectedCount: number;
  canCopy: boolean;
  canCut: boolean;
  canPaste: boolean;
  canDelete: boolean;
  canAlign: boolean;
  canDistribute: boolean;
  onCopy: () => void;
  onCut: () => void;
  onPaste: () => void;
  onDuplicate: () => void;
  onAlign: (mode: SelectionAlignMode) => void;
  onDelete: () => void;
  onClose: () => void;
}

/** Right-click actions for the selected workflow nodes. */
export function WorkflowSelectionMenu({
  point,
  selectedCount,
  canCopy,
  canCut,
  canPaste,
  canDelete,
  canAlign,
  canDistribute,
  onCopy,
  onCut,
  onPaste,
  onDuplicate,
  onAlign,
  onDelete,
  onClose,
}: WorkflowSelectionMenuProps) {
  const { t } = useTranslation();
  const menuRef = useRef<HTMLDivElement>(null);
  const modifier = /Mac/i.test(navigator.platform) ? "⌘" : "Ctrl+";
  useLayoutEffect(() => {
    const menu = menuRef.current!;
    function placeMenu(): void {
      const { width, height } = menu.getBoundingClientRect();
      menu.style.left = `${Math.max(0, Math.min(point.x, window.innerWidth - width))}px`;
      menu.style.top = `${Math.max(0, Math.min(point.y, window.innerHeight - height))}px`;
    }
    placeMenu();
    const observer = new ResizeObserver(placeMenu);
    observer.observe(menu);
    window.addEventListener("resize", placeMenu);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", placeMenu);
    };
  }, [point.x, point.y]);
  useEffect(() => {
    function onPointerDown(event: PointerEvent): void {
      if (
        event.target instanceof Element &&
        event.target.closest("[data-workflow-selection-menu]") !== null
      ) {
        return;
      }
      onClose();
    }
    function onKeyDown(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        onClose();
      }
    }
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [onClose]);

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      data-workflow-selection-menu=""
      className="fixed z-[80] max-h-screen min-w-[min(10.5rem,100vw)] max-w-[100vw] overflow-auto rounded-[10px] border border-[color:var(--wf-border-subtle)] bg-popover p-1 text-popover-foreground shadow-[var(--wf-shadow-floating)]"
    >
      <SelectionMenuItem
        label={t("chat.cut")}
        shortcut={`${modifier}X`}
        disabled={!canCut}
        onSelect={() => {
          onCut();
          onClose();
        }}
      />
      <SelectionMenuItem
        label={t("chat.copy")}
        shortcut={`${modifier}C`}
        disabled={!canCopy}
        onSelect={() => {
          onCopy();
          onClose();
        }}
      />
      <SelectionMenuItem
        label={t("chat.paste")}
        shortcut={`${modifier}V`}
        disabled={!canPaste}
        onSelect={() => {
          onPaste();
          onClose();
        }}
      />
      <SelectionMenuItem
        label={t("settings.workflow.duplicateNodes")}
        shortcut={`${modifier}D`}
        disabled={!canCopy}
        onSelect={() => {
          onDuplicate();
          onClose();
        }}
      />
      {(canAlign || canDistribute) && (
        <>
          <div className="-mx-1 my-1 h-px bg-border" role="separator" />
          <SelectionMenuItem
            label={t("settings.workflow.alignLeft")}
            disabled={!canAlign}
            onSelect={() => {
              onAlign("left");
              onClose();
            }}
          />
          <SelectionMenuItem
            label={t("settings.workflow.alignTop")}
            disabled={!canAlign}
            onSelect={() => {
              onAlign("top");
              onClose();
            }}
          />
          <SelectionMenuItem
            label={t("settings.workflow.distributeHorizontal")}
            disabled={!canDistribute}
            onSelect={() => {
              onAlign("distribute-x");
              onClose();
            }}
          />
        </>
      )}
      <div className="-mx-1 my-1 h-px bg-border" role="separator" />
      <SelectionMenuItem
        label={
          selectedCount > 1
            ? t("settings.workflow.deleteNodesCount", { count: selectedCount })
            : t("settings.workflow.deleteNodes")
        }
        shortcut="Delete"
        disabled={!canDelete}
        destructive
        onSelect={() => {
          onDelete();
          onClose();
        }}
      />
    </div>,
    document.body,
  );
}

function SelectionMenuItem({
  label,
  shortcut,
  disabled,
  destructive = false,
  onSelect,
}: {
  label: string;
  shortcut?: string;
  disabled: boolean;
  destructive?: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      className={cn(
        "flex min-h-[30px] w-full items-center gap-3 rounded-[6px] px-2.5 py-1.5 text-left text-[13px] outline-hidden select-none transition-colors hover:bg-accent hover:text-accent-foreground focus:bg-accent focus:text-accent-foreground disabled:pointer-events-none disabled:opacity-50",
        destructive &&
          "text-destructive hover:bg-destructive/10 hover:text-destructive focus:bg-destructive/10 focus:text-destructive",
      )}
      disabled={disabled}
      onClick={onSelect}
    >
      <span>{label}</span>
      {shortcut !== undefined && (
        <span className="ml-auto text-xs tracking-widest text-muted-foreground">
          {shortcut}
        </span>
      )}
    </button>
  );
}
