import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import { EditorContent, useEditor, type Editor } from "@tiptap/react";
import type { EditorView } from "@tiptap/pm/view";
import {
  createComposerExtensions,
  documentPlainText,
  documentSkillPicks,
  type SkillPicks,
  markdownToComposerContent,
  resolveComposerEnter,
  resolveComposerLinkHref,
  composerPasteInsert,
  type ComposerFileAttrs,
  type PromptTokenKind,
} from "@ora/editor/composer";
import type { AnyExtension, JSONContent } from "@tiptap/core";
import { useOptionalPlatform } from "@ora/app-shell/platform";
import { cn } from "@ora/ui";
import {
  AT_TRIGGER_PATTERN,
  EMPTY_COMPOSER_QUERY,
  INLINE_SLASH_TRIGGER_PATTERN,
  SLASH_TRIGGER_PATTERN,
  queryStateFromText,
  queryStatesEqual,
  type ComposerQueryState,
  type SlashQueryMode,
} from "./composer-query";
import { AppComposerFile } from "./composer-file-extension";
import {
  readClipboardFiles,
  readClipboardText,
  TextEditContextMenu,
  writeClipboardText,
} from "./text-edit-context-menu";
import { UnsupportedCommandExtension } from "./unsupported-command-extension";
import "./composer-editor.css";

export interface ComposerEditorHandle {
  getText: () => string;
  /** TipTap JSON so chip attrs (path, kind, token name) survive park/restore. */
  getJSON: () => JSONContent;
  focus: (options?: {
    preventScroll?: boolean;
    /** Defaults to end; `keep` restores focus without moving the caret. */
    at?: "start" | "end" | "keep";
  }) => void;
  clear: () => void;
  replaceText: (text: string) => void;
  /** Restores a parked TipTap document without round-tripping through plain text. */
  replaceDocument: (doc: JSONContent) => void;
  insertPromptToken: (
    kind: PromptTokenKind,
    name: string,
    label?: string,
    meta?: string,
  ) => void;
  /** The exact Skills this message mentions, or `undefined` when none was picked. */
  getSkillPicks: () => SkillPicks | undefined;
  /** Like `insertPromptToken`, for a Skill whose identity must reach the send. */
  insertSkillToken: (skill: { id: string; name: string }) => void;
  /** Inserts plain text at a preserved editor selection or the live caret. */
  insertText: (text: string, selection?: { from: number; to: number }) => void;
  /** Captures the current ProseMirror selection before an external control takes focus. */
  getSelection: () => { from: number; to: number };
  insertFileChips: (files: ComposerFileAttrs[]) => void;
  appendFileChips: (files: ComposerFileAttrs[]) => void;
  appendText: (text: string) => void;
  /** Returns the viewport rectangle immediately below the current caret when layout is available. */
  getCaretRect: () => DOMRect | null;
  removeAtToken: () => void;
  /** Consumes a slash query after a successful file choice. */
  removeSlashToken: () => void;
  getDom: () => HTMLElement | null;
}

export interface ComposerEditorProps {
  placeholder?: string;
  disabled?: boolean;
  autoFocus?: boolean;
  /** Seed from `documentPlainText` so HITL drafts restore as the same nodes. */
  initialText?: string;
  /** Optional structured seed for callers that need labeled inline atoms. */
  initialDocument?: JSONContent;
  enterKey?: "submit" | "newline";
  className?: string;
  /** Optional DOM id so a `<label htmlFor>` can focus the contenteditable. */
  id?: string;
  ariaLabel?: string;
  ariaAutoComplete?: "list" | "none";
  ariaHasPopup?: "listbox";
  ariaExpanded?: boolean;
  ariaControls?: string;
  ariaActivedescendant?: string;
  /** Controls whether slash queries require a command boundary or may start inline. */
  slashQueryMode?: SlashQueryMode;
  /** Commands advertised by the current Agent; omission disables command warnings. */
  availableCommandNames?: ReadonlySet<string>;
  /** Builds the localized explanation shown when hovering an unknown command. */
  unsupportedCommandTitle?: (commandName: string) => string;
  /** Overrides the prompt-token slot, e.g. with a React NodeView for workflow variables. */
  promptTokenExtension?: AnyExtension;
  onSubmit: () => void;
  /**
   * Fires only when slash/@/blankness actually change so typing a normal
   * sentence does not re-render the surrounding composer chrome.
   */
  onQueryChange?: (query: ComposerQueryState) => void;
  /** Document edits only. Dismisses the plus menu without storing draft text. */
  onDocChange?: () => void;
  /** Draft text for HITL persistence. Chat omits this so typing does not re-render chrome. */
  onTextChange?: (text: string) => void;
  onPasteFiles?: (files: File[]) => void;
  /** Return true when the action menu consumed the key. */
  onMenuKeyDown?: (event: KeyboardEvent) => boolean;
}

/**
 * Uncontrolled Tiptap prompt field. The editor is the source of truth; React
 * is notified only for menu queries, optional draft sync, and submit.
 */
export const ComposerEditor = forwardRef<
  ComposerEditorHandle,
  ComposerEditorProps
>(function ComposerEditor(
  {
    placeholder = "",
    disabled = false,
    autoFocus = false,
    initialText = "",
    initialDocument,
    enterKey = "submit",
    className,
    id,
    ariaLabel,
    ariaAutoComplete,
    ariaHasPopup,
    ariaExpanded,
    ariaControls,
    ariaActivedescendant,
    slashQueryMode = "command",
    availableCommandNames,
    unsupportedCommandTitle,
    promptTokenExtension,
    onSubmit,
    onQueryChange,
    onDocChange,
    onTextChange,
    onPasteFiles,
    onMenuKeyDown,
  },
  ref,
) {
  const placeholderRef = useRef(placeholder);
  placeholderRef.current = placeholder;
  const onSubmitRef = useRef(onSubmit);
  onSubmitRef.current = onSubmit;
  const onQueryChangeRef = useRef(onQueryChange);
  onQueryChangeRef.current = onQueryChange;
  const onDocChangeRef = useRef(onDocChange);
  onDocChangeRef.current = onDocChange;
  const onTextChangeRef = useRef(onTextChange);
  onTextChangeRef.current = onTextChange;
  const onPasteFilesRef = useRef(onPasteFiles);
  onPasteFilesRef.current = onPasteFiles;
  const onMenuKeyDownRef = useRef(onMenuKeyDown);
  onMenuKeyDownRef.current = onMenuKeyDown;
  const enterKeyRef = useRef(enterKey);
  enterKeyRef.current = enterKey;
  const slashQueryModeRef = useRef(slashQueryMode);
  slashQueryModeRef.current = slashQueryMode;
  const availableCommandNamesRef = useRef(availableCommandNames);
  availableCommandNamesRef.current = availableCommandNames;
  const unsupportedCommandTitleRef = useRef(unsupportedCommandTitle);
  unsupportedCommandTitleRef.current = unsupportedCommandTitle;
  const lastQueryRef = useRef<ComposerQueryState>(EMPTY_COMPOSER_QUERY);
  const suppressNotifyRef = useRef(false);
  const parkedSelectionRef = useRef<{ from: number; to: number } | null>(null);
  const [menuHasSelection, setMenuHasSelection] = useState(false);
  const platform = useOptionalPlatform();
  const platformRef = useRef(platform);
  platformRef.current = platform;
  const promptTokenExtensionRef = useRef(promptTokenExtension);
  promptTokenExtensionRef.current = promptTokenExtension;

  const extensions = useMemo(
    () =>
      createComposerExtensions({
        placeholder: () => placeholderRef.current,
        features: {
          fileChip: AppComposerFile,
          ...(promptTokenExtensionRef.current === undefined
            ? {}
            : { promptToken: promptTokenExtensionRef.current }),
        },
        extraExtensions: [
          UnsupportedCommandExtension.configure({
            availableCommandNames: () => availableCommandNamesRef.current,
            commandTitle: (commandName) =>
              unsupportedCommandTitleRef.current?.(commandName),
          }),
        ],
      }),
    [],
  );

  const editor = useEditor({
    extensions,
    content: initialDocument ?? markdownToComposerContent(initialText),
    autofocus: autoFocus ? "end" : false,
    editable: !disabled,
    immediatelyRender: true,
    shouldRerenderOnTransaction: false,
    editorProps: {
      attributes: {
        class: "composer-editor-content px-2 py-1",
        role: "textbox",
        "aria-multiline": "true",
      },
      // Keep the caret inside the 200px clip without letting jsdom's missing
      // layout boxes fail tests (coordsAtPos throws without getClientRects).
      handleScrollToSelection: scrollComposerSelectionIntoView,
      handleKeyDown: (view, event) => {
        if (event.isComposing || event.keyCode === 229) {
          return false;
        }
        if (onMenuKeyDownRef.current?.(event) === true) {
          return true;
        }
        if (
          event.key === "Enter" &&
          !event.shiftKey &&
          !event.altKey &&
          !event.ctrlKey &&
          !event.metaKey
        ) {
          const action = resolveComposerEnter(view);
          if (action === "handled") {
            event.preventDefault();
            return true;
          }
          if (enterKeyRef.current === "submit") {
            event.preventDefault();
            onSubmitRef.current();
            return true;
          }
        }
        return false;
      },
    },
    onUpdate: ({ editor: current }) => {
      if (suppressNotifyRef.current) {
        syncComposerTextDataset(current, lastQueryRef);
        return;
      }
      emitQuery(
        current,
        lastQueryRef,
        onQueryChangeRef,
        slashQueryModeRef.current,
      );
      onDocChangeRef.current?.();
      onTextChangeRef.current?.(documentPlainText(current.state.doc));
    },
    onSelectionUpdate: ({ editor: current }) => {
      if (suppressNotifyRef.current) {
        syncComposerTextDataset(current, lastQueryRef);
        return;
      }
      emitQuery(
        current,
        lastQueryRef,
        onQueryChangeRef,
        slashQueryModeRef.current,
      );
    },
  });

  // TipTap schedules onCreate asynchronously. In Strict Mode a discarded
  // editor can report a blank query after the live one restored its draft.
  // Only initialize the query for the editor React actually committed.
  useEffect(() => {
    emitQuery(
      editor,
      lastQueryRef,
      onQueryChangeRef,
      slashQueryModeRef.current,
    );
  }, [editor]);

  // A catalog update does not edit the document, so explicitly ask ProseMirror
  // to re-evaluate decorations instead of leaving a stale warning in place.
  useEffect(() => {
    editor.view.dispatch(
      editor.state.tr.setMeta("commandCatalogChanged", true),
    );
  }, [availableCommandNames, editor, unsupportedCommandTitle]);

  useEffect(() => {
    editor.setEditable(!disabled);
  }, [disabled, editor]);

  useEffect(() => {
    const dom = editor.view.dom;
    setOptionalAttr(dom, "id", id);
    setOptionalAttr(dom, "aria-label", ariaLabel);
    setOptionalAttr(dom, "aria-autocomplete", ariaAutoComplete);
    setOptionalAttr(dom, "aria-haspopup", ariaHasPopup);
    setOptionalAttr(dom, "aria-controls", ariaControls);
    setOptionalAttr(dom, "aria-activedescendant", ariaActivedescendant);
    if (ariaExpanded === undefined) {
      dom.removeAttribute("aria-expanded");
    } else {
      dom.setAttribute("aria-expanded", ariaExpanded ? "true" : "false");
    }
    if (disabled) {
      dom.setAttribute("aria-disabled", "true");
    } else {
      dom.removeAttribute("aria-disabled");
    }
  }, [
    ariaActivedescendant,
    ariaAutoComplete,
    ariaControls,
    ariaExpanded,
    ariaHasPopup,
    ariaLabel,
    disabled,
    editor,
    id,
  ]);

  useImperativeHandle(
    ref,
    () => ({
      getText: () => documentPlainText(editor.state.doc),
      focus: (options) => {
        const at = options?.at ?? "end";
        if (at === "keep") {
          if (options?.preventScroll === true) {
            editor.view.dom.focus({ preventScroll: true });
            return;
          }
          editor.commands.focus();
          return;
        }
        if (options?.preventScroll === true) {
          editor.view.dom.focus({ preventScroll: true });
          if (at === "start") {
            editor.commands.focus("start");
          }
          return;
        }
        editor.commands.focus(at);
      },
      getJSON: () => editor.getJSON(),
      getSkillPicks: () => documentSkillPicks(editor.state.doc),
      clear: () => {
        withSuppressedNotify(suppressNotifyRef, () => {
          editor.commands.clearContent(true);
        });
      },
      replaceText: (text) => {
        withSuppressedNotify(suppressNotifyRef, () => {
          editor
            .chain()
            .setContent(markdownToComposerContent(text))
            .focus("end")
            .run();
        });
      },
      replaceDocument: (doc) => {
        withSuppressedNotify(suppressNotifyRef, () => {
          editor.chain().setContent(doc).focus("end").run();
        });
      },
      insertPromptToken: (kind, name, label, meta) => {
        deleteSlashTrigger(editor, slashQueryModeRef.current);
        editor.commands.setPromptToken(kind, name, label, meta);
      },
      insertSkillToken: (skill) => {
        deleteSlashTrigger(editor, slashQueryModeRef.current);
        editor.commands.setSkillToken(skill);
      },
      insertText: (text, selection) => {
        const chain = editor.chain().focus();
        if (selection === undefined) {
          chain.insertContent(text).run();
          return;
        }
        chain.insertContentAt(selection, text, { updateSelection: true }).run();
      },
      getSelection: () => ({
        from: editor.state.selection.from,
        to: editor.state.selection.to,
      }),
      insertFileChips: (files) => {
        // Mid-prompt @ mentions stay at the live caret.
        editor.commands.insertComposerFiles(files);
      },
      appendFileChips: (files) => {
        if (!files.length) return;
        // End selection can select a trailing rule. Target a text position
        // explicitly and append a paragraph for blocks that reject chips.
        const { doc, schema } = editor.state;
        const last = doc.lastChild;
        const end = doc.content.size;
        const chain = editor.chain();
        if (
          last?.canReplaceWith(
            last.childCount,
            last.childCount,
            schema.nodes.composerFile,
          )
        ) {
          chain.setTextSelection(end - 1);
        } else {
          chain
            .insertContentAt(end, { type: "paragraph" })
            .setTextSelection(end + 1);
        }
        chain.insertComposerFiles(files).focus().run();
      },
      appendText: (text) => {
        // Insert parsed blocks at the end so existing `/command` chips stay
        // nodes. A full documentPlainText round-trip cannot rebuild slash chips.
        const blocks = markdownToComposerContent(text).content ?? [];
        if (blocks.length === 0) {
          return;
        }
        const content = editor.isEmpty
          ? blocks
          : [{ type: "paragraph" }, ...blocks];
        editor.chain().focus("end").insertContent(content).run();
      },
      getCaretRect: () => {
        try {
          const coordinates = editor.view.coordsAtPos(
            editor.state.selection.head,
          );
          return new DOMRect(
            coordinates.left,
            coordinates.top,
            coordinates.right - coordinates.left,
            coordinates.bottom - coordinates.top,
          );
        } catch {
          return null;
        }
      },
      removeSlashToken: () =>
        deleteSlashTrigger(editor, slashQueryModeRef.current),
      removeAtToken: () => {
        deleteTriggerToken(editor, AT_TRIGGER_PATTERN);
      },
      getDom: () => editor.view.dom,
    }),
    [editor],
  );

  /** Menu focus collapses the caret; restore the range parked on right-click. */
  const restoreParkedSelection = () => {
    const parked = parkedSelectionRef.current;
    if (parked === null) {
      editor.commands.focus();
      return;
    }
    editor.chain().focus().setTextSelection(parked).run();
  };

  const copyParkedSelection = async () => {
    restoreParkedSelection();
    const { from, to, empty } = editor.state.selection;
    if (empty) {
      return;
    }
    await writeClipboardText(editor.state.doc.textBetween(from, to, "\n"));
  };

  return (
    <TextEditContextMenu
      editable={!disabled}
      hasSelection={menuHasSelection}
      trigger={
        <div
          data-slot="composer-editor"
          className={cn(
            "composer-editor-shell",
            disabled && "pointer-events-none opacity-50",
            className,
          )}
          onContextMenu={() => {
            const { from, to } = editor.state.selection;
            parkedSelectionRef.current = { from, to };
            setMenuHasSelection(from !== to);
          }}
          onPointerDownCapture={(event) => {
            const adapter = platformRef.current;
            if (adapter === null) {
              return;
            }
            const safe = resolveComposerLinkHref(event);
            if (safe === null) {
              return;
            }
            // Consume the press before ProseMirror places a caret or Tiptap waits
            // for mouseup; Desktop `openExternalUrl` is fire-and-forget from here.
            event.preventDefault();
            event.stopPropagation();
            void adapter.openExternalUrl(safe);
          }}
          onPasteCapture={(event) => {
            const files = [...(event.clipboardData?.files ?? [])];
            if (files.length === 0 || onPasteFilesRef.current === undefined) {
              return;
            }
            const text =
              typeof event.clipboardData?.getData === "function"
                ? event.clipboardData.getData("text/plain")
                : "";
            // Always own the paste when files are present so the image path runs;
            // still insert accompanying plain text so markdown+screenshot copies
            // do not lose the typed payload.
            event.preventDefault();
            event.stopPropagation();
            onPasteFilesRef.current(files);
            if (text.length > 0) {
              const insert = composerPasteInsert(text);
              if (typeof insert !== "string" || insert.length > 0) {
                editor.chain().focus().insertContent(insert).run();
              }
            }
          }}
        />
      }
      onCut={() => {
        void copyParkedSelection().then(() => {
          editor.commands.deleteSelection();
        });
      }}
      onCopy={() => {
        void copyParkedSelection();
      }}
      onPaste={() => {
        void (async () => {
          const files = await readClipboardFiles();
          const text = await readClipboardText();
          // Restore after the async clipboard read: the menu stole focus, and
          // file chips must land at the caret parked on right-click.
          restoreParkedSelection();
          if (files.length > 0) {
            onPasteFilesRef.current?.(files);
          }
          if (text.length === 0) {
            return;
          }
          // Chips may have shifted offsets; insert at the live caret, not parked.
          const insert = composerPasteInsert(text);
          if (typeof insert === "string" && insert.length === 0) {
            return;
          }
          editor.chain().focus().insertContent(insert).run();
        })();
      }}
      onSelectAll={() => {
        editor.chain().focus().selectAll().run();
      }}
    >
      <EditorContent editor={editor} />
    </TextEditContextMenu>
  );
});

ComposerEditor.displayName = "ComposerEditor";

/** Removes the `/query` a picked palette entry replaces. */
function deleteSlashTrigger(editor: Editor, mode: SlashQueryMode): void {
  deleteTriggerToken(
    editor,
    mode === "inline" ? INLINE_SLASH_TRIGGER_PATTERN : SLASH_TRIGGER_PATTERN,
  );
}

function deleteTriggerToken(editor: Editor, pattern: RegExp): void {
  const { $from } = editor.state.selection;
  const textBefore = $from.parent.textBetween(
    0,
    $from.parentOffset,
    undefined,
    "\n",
  );
  const match = textBefore.match(pattern);
  if (match?.index === undefined) {
    return;
  }
  editor
    .chain()
    .focus()
    .deleteRange({ from: $from.start() + match.index, to: $from.pos })
    .run();
}

/** Writes live query state to the DOM for tests without a React update. */
function syncComposerTextDataset(
  editor: Editor,
  lastQueryRef: { current: ComposerQueryState },
): void {
  const text = documentPlainText(editor.state.doc);
  const before = editor.state.doc.textBetween(
    0,
    editor.state.selection.from,
    "\n",
    "\n",
  );
  editor.view.dom.dataset.composerText = text;
  lastQueryRef.current = queryStateFromText(text, before);
}

/**
 * Programmatic setContent uses flushSync via React node views. Callers that
 * must run outside React's commit (session hydrate) wrap with this so those
 * transactions do not setState the parent composer.
 */
function withSuppressedNotify(
  suppressNotifyRef: { current: boolean },
  run: () => void,
): void {
  suppressNotifyRef.current = true;
  try {
    run();
  } finally {
    suppressNotifyRef.current = false;
  }
}

/** Writes live query state to the DOM for tests without a React update. */
function emitQuery(
  editor: Editor,
  lastQueryRef: { current: ComposerQueryState },
  onQueryChangeRef: { current: ComposerEditorProps["onQueryChange"] },
  slashQueryMode: SlashQueryMode,
): void {
  const text = documentPlainText(editor.state.doc);
  const before = editor.state.doc.textBetween(
    0,
    editor.state.selection.from,
    "\n",
    "\n",
  );
  editor.view.dom.dataset.composerText = text;
  const next = queryStateFromText(text, before, slashQueryMode);
  if (editor.state.selection.$from.parent.type.name === "codeBlock") {
    next.slashQuery = null;
    next.atQuery = null;
    next.atTriggerIndex = null;
  }
  if (queryStatesEqual(lastQueryRef.current, next)) {
    return;
  }
  lastQueryRef.current = next;
  onQueryChangeRef.current?.(next);
}

function setOptionalAttr(
  element: HTMLElement,
  name: string,
  value: string | undefined,
): void {
  if (value === undefined) {
    element.removeAttribute(name);
    return;
  }
  element.setAttribute(name, value);
}

/**
 * Scrolls the composer clip so the caret stays visible. Returns true so
 * ProseMirror does not fall back to its default coordsAtPos path.
 */
function scrollComposerSelectionIntoView(view: EditorView): boolean {
  try {
    const coords = view.coordsAtPos(view.state.selection.head);
    const scroller = view.dom;
    const rect = scroller.getBoundingClientRect();
    const pad = 8;
    if (coords.bottom > rect.bottom - pad) {
      scroller.scrollTop += coords.bottom - rect.bottom + pad;
    } else if (coords.top < rect.top + pad) {
      scroller.scrollTop -= rect.top - coords.top + pad;
    }
  } catch {
    // jsdom has no layout boxes for coordsAtPos.
  }
  return true;
}
