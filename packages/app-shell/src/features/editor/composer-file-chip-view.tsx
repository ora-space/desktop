import {
  composerFileAttrsFromUnknown,
  composerFileChipTitle,
  composerFileLabel,
} from "@ora/editor/composer";
import { IconX } from "@tabler/icons-react";
import { NodeViewWrapper, type NodeViewProps } from "@tiptap/react";
import { toast } from "@ora/ui";
import {
  isAbsoluteWorkspacePath,
  stripTaskCwdPrefix,
} from "../../lib/workspace-path";
import { useOptionalPlatform } from "../../platform";
import { useEffect, useRef } from "react";
import {
  useWorkspaceSelectionStore,
  type WorkspaceSelection,
} from "../../state/stores/workspace-selection-store";
import type {
  DragEvent as ReactDragEvent,
  MouseEvent as ReactMouseEvent,
} from "react";
import { useTranslation } from "react-i18next";
import { useTaskChangesNavigation } from "../diff/task-changes-navigation-context";
import { navigateToFileRef } from "../file-ref-chip-navigation";
import { FileRefChipContent } from "../file-ref-chip";

function workspaceReference(path: string, cwd: string): string | null {
  // The common diff matcher ignores case, even on case-sensitive checkouts.
  if (cwd.startsWith("/") && !path.startsWith(cwd.replace(/\/+$/, "") + "/"))
    return null;
  const relative = stripTaskCwdPrefix(path, cwd);
  if (
    !relative ||
    isAbsoluteWorkspacePath(relative) ||
    relative.split("/").includes("..")
  )
    return null;
  return relative;
}

/**
 * Inline path mention chip: type/folder icon + basename, Cursor-style (no pill).
 * Wired through `AppComposerFile` so the explorer and @ picker share one visual.
 *
 * A plain single click jumps to the reference's Files/Changes location, same
 * as the read-only history chip. Double-click and Ctrl/Cmd-click keep their
 * existing select behaviour (for delete/drag) instead of navigating: they
 * pin a TextSelection over the atom so the caret stays visible and the chip
 * paints `data-chip-selected`. Without a navigation context, a plain click
 * selects the same way.
 */
export function ComposerFileChipView({ node, editor, getPos }: NodeViewProps) {
  const { t } = useTranslation();
  const attrs = composerFileAttrsFromUnknown(node.attrs);
  const kind = attrs.kind === "directory" ? "directory" : "file";
  const title = composerFileChipTitle(attrs);
  const workspace = useTaskChangesNavigation();
  const locations = useOptionalPlatform()?.locationActions;
  const absolute = isAbsoluteWorkspacePath(attrs.path);
  const local =
    absolute && workspace?.workspaceCwd
      ? workspaceReference(attrs.path, workspace.workspaceCwd)
      : null;
  // Changes is scoped directly to the run, even if project Files is unavailable.
  const relativeDiff = !absolute && kind === "file" && attrs.origin === "diff";
  const waiting =
    (!relativeDiff && workspace?.filesScope === "pending") ||
    (absolute &&
      workspace?.filesScope !== "unavailable" &&
      workspace?.workspaceCwdPending);
  const navigation =
    (absolute && !local) ||
    (!relativeDiff && workspace?.filesScope === "unavailable")
      ? null
      : workspace;
  // Paste can also create chips. Only guarded reveal may handle external paths, and none of a
  // project on a server: such a path is of the server, whatever it names on this computer.
  const external =
    absolute &&
    !local &&
    workspace?.onServer !== true &&
    locations?.canRevealInFileManager !== false &&
    locations?.openDocument;
  // Armed by the select-only mousedown branch so the click completing that
  // same press does not also navigate.
  const suppressNextClickRef = useRef(false);
  const pending = useRef<{
    selection: WorkspaceSelection;
    workspaceId?: string;
    node: NodeViewProps["node"];
  } | null>(null);

  function openReference() {
    if (external) {
      void external(attrs.path, "explorer").catch(() =>
        toast.error(
          t("locationActions.openFailed", {
            app: t("locationActions.explorer"),
          }),
        ),
      );
    } else if (navigation) {
      navigateToFileRef(local ? { ...attrs, path: local } : attrs, navigation);
    }
  }

  // A retained editor can switch conversations while the host resolves its root.
  // Consume the click once, and only while the same reference is still mounted.
  useEffect(() => {
    const click = pending.current;
    if (!click) return;
    if (
      click.node !== node ||
      click.workspaceId !== workspace?.workspaceId ||
      click.selection !== useWorkspaceSelectionStore.getState().selection ||
      editor.isDestroyed
    ) {
      pending.current = null;
      return;
    }
    if (waiting) return;
    pending.current = null;
    openReference();
  });

  const selectOnlyThisChip = (event: ReactMouseEvent<HTMLElement>): void => {
    pending.current = null;
    const pos = getPos();
    // Bail before consuming the press: preventing the default on a stale
    // (destroyed) node would swallow the mousedown without focusing the
    // editor, so the caret would silently disappear.
    if (typeof pos !== "number") return;
    event.preventDefault();
    event.stopPropagation();
    editor
      .chain()
      .focus()
      .setTextSelection({ from: pos, to: pos + node.nodeSize })
      .run();
  };

  /** Drops this reference from the prompt; hover swaps the type icon for it. */
  const removeThisChip = (event: ReactMouseEvent<HTMLElement>): void => {
    event.preventDefault();
    event.stopPropagation();
    const pos = getPos();
    if (typeof pos !== "number") return;
    editor
      .chain()
      .focus()
      .deleteRange({ from: pos, to: pos + node.nodeSize })
      .run();
  };

  return (
    <NodeViewWrapper
      as="span"
      className="composer-file-ref"
      data-composer-file={attrs.path}
      data-kind={kind}
      aria-busy={waiting || undefined}
      {...(navigation === null && !external && !waiting
        ? {}
        : { "data-navigable": "true" })}
      {...(attrs.startLine === undefined
        ? {}
        : { "data-start-line": String(attrs.startLine) })}
      {...(attrs.endLine === undefined
        ? {}
        : { "data-end-line": String(attrs.endLine) })}
      contentEditable={false}
      title={title}
      draggable={false}
      onDragStart={(event: ReactDragEvent<HTMLElement>) => {
        event.preventDefault();
      }}
      onMouseDown={(event: ReactMouseEvent<HTMLElement>) => {
        if (event.button !== 0) return;
        if (event.detail >= 2 || event.ctrlKey || event.metaKey) {
          // Armed here rather than inside the shared handler: only a mousedown
          // is followed by a click that must not also navigate. `dblclick`
          // fires after its own click was already consumed, so arming there
          // would strand the flag and swallow the chip next genuine click.
          suppressNextClickRef.current = true;
          selectOnlyThisChip(event);
        }
      }}
      onDoubleClick={selectOnlyThisChip}
      onClick={(event: ReactMouseEvent<HTMLElement>) => {
        if (suppressNextClickRef.current) {
          suppressNextClickRef.current = false;
          return;
        }
        if (event.button !== 0) return;
        if (!waiting && !external && navigation === null) {
          // No Files/Changes jump: treat the click as a select so the chip
          // highlights and the caret is not swallowed by a NodeSelection.
          selectOnlyThisChip(event);
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        if (waiting) {
          pending.current = {
            node,
            workspaceId: workspace?.workspaceId,
            selection: useWorkspaceSelectionStore.getState().selection,
          };
          return;
        }
        pending.current = null;
        openReference();
      }}
    >
      {editor.isEditable && (
        <button
          type="button"
          // Chips sit in a contenteditable; a tab stop per chip would bury the
          // send button. Keyboard removal stays select-the-chip plus Backspace.
          tabIndex={-1}
          className="composer-file-ref-remove"
          aria-label={t("chat.removeFileReference", {
            name: composerFileLabel(attrs),
          })}
          onMouseDown={(event: ReactMouseEvent<HTMLElement>) => {
            // Claim the press so the editor cannot node-select the chip first.
            event.preventDefault();
            event.stopPropagation();
          }}
          onClick={removeThisChip}
        >
          <IconX className="composer-file-ref-remove-glyph" />
        </button>
      )}
      {/* Renders after the button so hover can swap them in the same slot. */}
      <FileRefChipContent attrs={attrs} />
    </NodeViewWrapper>
  );
}
