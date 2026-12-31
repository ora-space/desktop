import { DraftTargetDialog } from "./composer-context-bar";
import { stripTaskCwdPrefix } from "../../lib/workspace-path";
import { type NativeChatDrop, useOptionalPlatform } from "../../platform";
import { usePdfDelivery } from "./use-pdf-delivery";
import { unknownTarget } from "./pdf-vision";
import { DocumentList } from "./document-attachments";
import {
  addDocument,
  exceedsBudget,
  useDocuments,
  setDocuments,
} from "./attachment-queue";
import {
  attachmentPayload,
  documentExtensions,
  extensionOf,
  MAX_BYTES,
} from "./attachment-content";
import type * as acp from "@agentclientprotocol/sdk";
import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  IconArrowUp,
  IconLoader2,
  IconPhoto,
  IconPlayerStop,
  IconPlus,
  IconX,
} from "@tabler/icons-react";
import { Button, cn, Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";
import type { AgentDiscoveryScope } from "../../state/data/agent-runtime";
import {
  ComposerEditor,
  type ComposerEditorHandle,
} from "../editor/composer-editor";
import { TextEditContextMenu } from "../editor/text-edit-context-menu";
import type { PromptTokenKind, SkillPicks } from "@ora/editor/composer";
import {
  EMPTY_COMPOSER_QUERY,
  queryStateFromText,
  queryStatesEqual,
  type ComposerQueryState,
} from "../editor/composer-query";
import type { JSONContent } from "@tiptap/core";
import type { Agent, Skill } from "@ora/contracts";
import { useTranslation } from "react-i18next";
import { ModelSelector } from "./model-selector";
import { isSelectedSkillRefusal } from "./selected-skill-refusal";
import { ThoughtLevelSelector } from "./thought-level-selector";
import { PermissionSelector } from "./permission-selector";
import { type DiscoveredCommands, presentableCommands } from "./agent-commands";
import { ComposerActionMenu } from "./composer-action-menu";
import { ImagePreviewDialog } from "./image-preview-dialog";
import {
  buildComposerActions,
  buildComposerFileActions,
  filterComposerActions,
  searchQuickActions,
  visibleComposerActions,
  type ComposerAction,
  type ComposerActionGroup,
  isExcludedAction,
  type SkillExclusions,
} from "./composer-actions";
import { SelectedPluginsButton } from "./selected-plugins-button";
import {
  fileMentionMenuStatus,
  fileMentionStatusMessageKey,
  useComposerFileMentions,
} from "./use-composer-file-mentions";
import { useComposerFileContextStore } from "../../state/stores/composer-file-context-store";
import { usePluginInstallStore } from "../../state/stores/plugin-install-store";
import { useComposerPluginSelectionStore } from "../../state/stores/composer-plugin-selection-store";
import {
  composerInputHasContent,
  useComposerInputStore,
} from "../../state/stores/composer-input-store";
import { conversationKeyFor } from "../../state/stores/conversation-key";
import {
  activeModelReviewSession,
  useDraftSessionsStore,
} from "../../state/stores/draft-sessions-store";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import {
  DraftSendAbandonedError,
  failedSendSession,
  firstSendRecoveryScope,
} from "../../state/session-drafts";
import {
  PLUGIN_CATALOG,
  findPlugin,
  type PluginEntry,
} from "../settings/plugin-catalog";
/** Stable empty array so the store selector below doesn't return a fresh reference every render. */
const EMPTY_PLUGIN_IDS: string[] = [];

interface ComposerProps {
  managed?: boolean;
  allowDocuments?: boolean;
  taskId?: string;
  /** Project checkout used for @ mentions when no task is selected yet. */
  projectId?: string;
  workspaceId?: string;
  /** `skillPicks` is present only when the message mentions Skills picked from the menu. */
  onSend: (
    text: string,
    images?: acp.ImageContent[],
    skillPicks?: SkillPicks,
    files?: { summary: string; payload: string; userImageCount?: number },
  ) => void | Promise<void>;
  onSteer?: (text: string) => boolean;
  onQueue?: (text: string) => boolean;
  onStop?: () => void;
  isResponding: boolean;
  /**
   * True once the agent has produced visible output for the live turn. While the
   * turn is still spinning up (session starting or awaiting the first token) this
   * stays false, which is what splits the send button's stop affordance into a
   * loading spinner and the actual stop icon. The click action is the same in
   * both — only the glyph changes.
   */
  isStreaming?: boolean;
  disabled?: boolean;
  /**
   * Why the send button alone is unavailable while the composer stays typable:
   * the state is fixable from the agent/model picker next to the button, so
   * typing and picking must keep working. Surfaced as a tooltip on the button.
   */
  sendDisabledHint?: string;
  /** Allows the agent/model picker to remain actionable while message composition is blocked. */
  modelSelectorDisabled?: boolean;
  /** Session whose model configuration the selector should display. */
  modelSelectorSessionId?: string;
  /** Keeps the selector from waiting for commands this surface never shows. */
  discoveryScope?: AgentDiscoveryScope;
  placeholder?: string;
  autoFocus?: boolean;
  skills?: Skill[];
  /** Only given for a project on a server, where some Skills cannot be used. */
  skillExclusions?: SkillExclusions;
  roles?: Agent[];
  /** What the session's Agent reported; `null` while it has not. */
  availableCommands?: acp.AvailableCommand[] | null;
  /** Shown instead while no report describes the Agent the next message goes to. */
  discoveredCommands?: DiscoveredCommands;
  /**
   * Content docked to the top of the composer shell, inside the same rounded card. Surfaces that
   * own a pending decision for the next message (the workflow step bar) put it here so the state
   * and its actions read as part of the input rather than as a floating panel over the thread.
   */
  banner?: ReactNode;
}

interface ImageAttachment {
  id: string;
  name: string;
  size: number;
  content: acp.ImageContent;
}

const ACCEPTED_IMAGE_TYPES = new Set([
  "image/avif",
  "image/bmp",
  "image/gif",
  "image/jpeg",
  "image/png",
  "image/webp",
]);
const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_TOTAL_IMAGE_BYTES = 10 * 1024 * 1024;
/** How long a refused send attempt keeps the hint bubble open before fading. */
const SEND_HINT_PINNED_MS = 2_400;

/**
 * The chat composer: a rounded input shell wrapping ComposerEditor with an
 * inline send button. Enter sends, Shift+Enter inserts a newline, and the
 * editor auto-grows up to a max height.
 */
export function Composer({
  allowDocuments = false,
  managed,
  taskId,
  projectId,
  workspaceId,
  onSend,
  onSteer,
  onQueue,
  onStop,
  isResponding,
  isStreaming = false,
  disabled = false,
  sendDisabledHint,
  modelSelectorDisabled = disabled,
  modelSelectorSessionId,
  discoveryScope = "modelsAndCommands",
  placeholder,
  autoFocus = false,
  skills = [],
  skillExclusions,
  roles = [],
  availableCommands = [],
  discoveredCommands,
  banner,
}: ComposerProps) {
  const { t } = useTranslation();
  const [query, setQuery] = useState<ComposerQueryState>(EMPTY_COMPOSER_QUERY);
  const [selectedActionIndex, setSelectedActionIndex] = useState(0);
  const actionHighlightSourceRef = useRef<"keyboard" | "pointer">("keyboard");
  const [choosing, setChoosing] = useState(false);
  const [menuDismissed, setMenuDismissed] = useState(false);
  const [plusQuery, setPlusQuery] = useState<string | null>(null);
  const plusMenuOpen = plusQuery !== null;
  const [expandedGroups, setExpandedGroups] = useState<
    ReadonlySet<ComposerActionGroup>
  >(new Set());
  const [attachments, setAttachmentsState] = useState<ImageAttachment[]>([]);
  const attachmentsRef = useRef<ImageAttachment[]>([]);
  const [attachmentError, setAttachmentError] = useState<string | null>(null);
  const installedPluginIds = usePluginInstallStore(
    (state) => state.installedIds,
  );
  // Keyed by conversation, not by task: sibling sessions under one task each keep their own
  // applied plugins, and the composer instance is reused across session switches rather than
  // remounted, so this cannot live in component state. `dispatchSend` rekeys a pre-session
  // conversation onto its real session id, which is what carries the picks across a first send.
  const conversationKey = useWorkspaceSelectionStore((state) =>
    conversationKeyFor(state.selection),
  );
  const parkedDocumentsExpired = useComposerInputStore(
    (state) =>
      allowDocuments && state.byKey[conversationKey]?.documentsExpired === true,
  );
  const documents = useDocuments(conversationKey, allowDocuments);
  const [readingImages, setReadingImages] = useState(false);
  const imagesBusy = useRef(false);
  const draftId = useWorkspaceSelectionStore(
    (state) => state.selection.draftId,
  );
  const selectedSessionId = useWorkspaceSelectionStore(
    (state) => state.selection.sessionId,
  );
  // During model review the session owns the picker, while the original
  // unaccepted draft still owns the input and attachment markers.
  const reviewDraftId = useDraftSessionsStore((state) =>
    selectedSessionId === null
      ? undefined
      : state.drafts.find(
          (d) => activeModelReviewSession(d) === selectedSessionId,
        )?.id,
  );
  const contentDraftId = draftId ?? reviewDraftId;
  // The composer park is cleared on submit. A crash before acceptance still
  // leaves the durable intent, including its document marker.
  const missingDraftDocuments = useDraftSessionsStore(
    (state) =>
      contentDraftId !== undefined &&
      documents.length === 0 &&
      state.drafts.some(
        (draft) =>
          draft.id === contentDraftId &&
          !draft.sendInFlight &&
          draft.retainedDocuments,
      ),
  );
  const expired = parkedDocumentsExpired || missingDraftDocuments;
  const selectedPluginIds = useComposerPluginSelectionStore(
    (state) =>
      state.selectedIdsByConversation[conversationKey] ?? EMPTY_PLUGIN_IDS,
  );
  const addSelectedPlugin = useComposerPluginSelectionStore(
    (state) => state.addPlugin,
  );
  const removeSelectedPlugin = useComposerPluginSelectionStore(
    (state) => state.removePlugin,
  );
  const selectedPlugins = useMemo(
    () =>
      selectedPluginIds
        .map(findPlugin)
        .filter((plugin): plugin is PluginEntry => plugin !== undefined),
    [selectedPluginIds],
  );
  // Only plugins the user actually installed and hasn't already applied
  // show up in "+" — picking one removes it from the menu until it is removed below.
  const composerPlugins = useMemo(
    () =>
      PLUGIN_CATALOG.filter(
        (plugin) =>
          installedPluginIds.includes(plugin.id) &&
          !selectedPluginIds.includes(plugin.id),
      ),
    [installedPluginIds, selectedPluginIds],
  );
  const [previewedAttachment, setPreviewedAttachment] =
    useState<ImageAttachment | null>(null);
  const composerRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<ComposerEditorHandle>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const pickerTrigger = useRef<{ key: string; query: string | null } | null>(
    null,
  );
  const footerRef = useRef<HTMLDivElement>(null);
  const leftControlsRef = useRef<HTMLDivElement>(null);
  const rightControlsRef = useRef<HTMLDivElement>(null);
  const fullRightControlsWidthRef = useRef<number | null>(null);
  const [showModelSelector, setShowModelSelector] = useState(true);
  const [visionTarget, setVisionTarget] = useState(unknownTarget);
  const delivery = usePdfDelivery(documents, visionTarget, attachments);
  const actionOptionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const actionMenuId = useId();
  // Bumped on every submit so an older send's reject cannot restore text over a
  // newer attempt (Stop during handshake, then type and send again).
  const submitGenerationRef = useRef(0);
  /** Newest submit from each conversation, so a refusal only yields to one sent after it there. */
  const lastSubmitByConversationRef = useRef(new Map<string, number>());
  const bindFileContextDelivery = useComposerFileContextStore(
    (state) => state.bindDelivery,
  );

  /** Keeps async attachment work and React state on the same latest array. */
  const replaceAttachments = useCallback((next: ImageAttachment[]) => {
    const current = attachmentsRef.current;
    if (
      current.length === next.length &&
      current.every((item, index) => item.id === next[index]?.id)
    ) {
      attachmentsRef.current = next;
      return;
    }
    attachmentsRef.current = next;
    setAttachmentsState(next);
  }, []);

  /**
   * Parks unsent text/images/doc on the current conversation key so switching
   * sessions (or drafts) can restore them. TipTap `doc` stays in memory so
   * chips round-trip with their kind. Also mirrors typed text onto the draft
   * store while the surface is still a client-only draft (sidebar title).
   */
  const persistComposerInput = useCallback(
    (text: string, nextImages?: ImageAttachment[], doc?: JSONContent) => {
      const images = nextImages ?? attachmentsRef.current;
      const parkedDoc = doc ?? editorRef.current?.getJSON();
      useComposerInputStore.getState().setInput(conversationKey, {
        text,
        images,
        ...(parkedDoc !== undefined ? { doc: parkedDoc } : {}),
      });
      if (contentDraftId === undefined) return;
      useDraftSessionsStore.getState().updateContent(contentDraftId, {
        text,
        ...(nextImages === undefined ? {} : { images: nextImages }),
      });
    },
    [conversationKey, contentDraftId],
  );

  // TipTap's replaceText/clear emit onTextChange; skipping park writes there keeps
  // attachmentsRef and the store aligned during hydrate and send-failure restore.
  const suppressPersistRef = useRef(false);
  /**
   * Blocks slash/@ menus after programmatic hydrate without calling setState in
   * the conversation layout effect (react-hooks/set-state-in-effect). Cleared on
   * the next user-driven doc change.
   */
  const suppressQueryMenuRef = useRef(false);

  /**
   * Conversation-keyed React state is adjusted during render so it stays inside
   * the same `act()` as the selection store update. TipTap `setContent` still
   * waits for a microtask (flushSync), but must not call setState from there.
   */
  const syncedSurfaceRef = useRef<string | null>(null);
  if (syncedSurfaceRef.current !== conversationKey) {
    const previousKey = syncedSurfaceRef.current;
    // Park the surface we are leaving before adopting the new key. The editor
    // still shows the old session until hydrate's microtask runs; without this,
    // onTextChange would write that stale document onto the new session id.
    if (previousKey !== null) {
      const editor = editorRef.current;
      if (editor !== null) {
        useComposerInputStore.getState().setInput(previousKey, {
          text: editor.getText(),
          images: [...attachmentsRef.current],
          doc: editor.getJSON(),
        });
      }
    }
    suppressPersistRef.current = true;
    syncedSurfaceRef.current = conversationKey;
    const parked = useComposerInputStore.getState().byKey[conversationKey];
    const draft =
      contentDraftId !== undefined
        ? useDraftSessionsStore
            .getState()
            .drafts.find((candidate) => candidate.id === contentDraftId)
        : undefined;
    const text = parked !== undefined ? parked.text : (draft?.text ?? "");
    const images = parked !== undefined ? parked.images : (draft?.images ?? []);
    replaceAttachments(images);
    const nextQuery = queryStateFromText(text, text);
    setQuery((current) =>
      queryStatesEqual(current, nextQuery) ? current : nextQuery,
    );
    setPlusQuery(null);
    setMenuDismissed(false);
    setAttachmentError(null);
    suppressQueryMenuRef.current = true;
    setExpandedGroups((current) => (current.size === 0 ? current : new Set()));
    setSelectedActionIndex(0);
  }

  /** Sets editor content and attachments without re-entering persistComposerInput. */
  const applyComposerContent = useCallback(
    (text: string, images: ImageAttachment[], doc?: JSONContent) => {
      suppressPersistRef.current = true;
      // Parked `@…` / `/…` suffixes must not pop the palette on session restore.
      suppressQueryMenuRef.current = true;
      try {
        replaceAttachments(images);
        if (doc !== undefined) {
          try {
            editorRef.current?.replaceDocument(doc);
          } catch {
            // A stale or hand-edited parked doc (schema drift) must not break
            // hydration: fall back to the text-only markdown restore so the
            // composer still comes up with the typed message.
            editorRef.current?.replaceText(text);
          }
        } else if (text.length === 0) {
          editorRef.current?.clear();
        } else {
          editorRef.current?.replaceText(text);
        }
      } finally {
        suppressPersistRef.current = false;
      }
    },
    [replaceAttachments],
  );

  const conversationKeyRef = useRef(conversationKey);
  conversationKeyRef.current = conversationKey;

  const hydratedConversationKey = useRef<string | null>(null);
  const pendingHydrateKeyRef = useRef<string | null>(null);
  const hydrateGenerationRef = useRef(0);
  // Passive effect + microtask: TipTap setContent uses flushSync; calling it inside
  // useLayoutEffect nests flushSync in React's lifecycle and fails the stderr gate.
  useEffect(() => {
    if (hydratedConversationKey.current === conversationKey) return;
    if (pendingHydrateKeyRef.current === conversationKey) return;

    const previousKey = hydratedConversationKey.current;
    const key = conversationKey;
    const parked = useComposerInputStore.getState().byKey[key];
    const draft =
      contentDraftId !== undefined
        ? useDraftSessionsStore
            .getState()
            .drafts.find((candidate) => candidate.id === contentDraftId)
        : undefined;
    const text =
      parked !== undefined
        ? parked.text
        : draft !== undefined
          ? (draft.text ?? "")
          : "";
    const images =
      parked !== undefined
        ? parked.images
        : draft !== undefined
          ? (draft.images ?? [])
          : [];
    const doc = parked?.doc;
    const emptyPayload =
      text.length === 0 && images.length === 0 && doc === undefined;
    // First mount onto an empty conversation: the editor is already blank.
    // Scheduling a deferred clear races pastes/typing that land before the
    // microtask and would wipe them.
    if (emptyPayload && previousKey === null) {
      hydratedConversationKey.current = key;
      suppressPersistRef.current = false;
      return;
    }

    const generation = (hydrateGenerationRef.current += 1);
    pendingHydrateKeyRef.current = key;
    queueMicrotask(() => {
      try {
        if (pendingHydrateKeyRef.current === key) {
          pendingHydrateKeyRef.current = null;
        }
        if (hydrateGenerationRef.current !== generation) return;
        if (conversationKeyRef.current !== key) return;
        hydratedConversationKey.current = key;
        applyComposerContent(text, images, doc);
      } finally {
        if (conversationKeyRef.current === key) {
          suppressPersistRef.current = false;
        }
      }
    });
  }, [applyComposerContent, conversationKey, contentDraftId]);

  // Quotes insert here directly. A pending store that the composer re-read on
  // session switch / Strict Mode replayed chips the user had already deleted.
  useEffect(() => {
    let active = true;
    const unbind = bindFileContextDelivery(conversationKey, (selections) => {
      if (!active) return;
      const editor = editorRef.current;
      // The child editor can remount while this Composer stays mounted, so the
      // handle is not guaranteed here. Either way the quote has nowhere to go
      // and is not re-queued (that is what replayed deleted chips before), so
      // the user has to be told rather than left staring at an unchanged box.
      if (editor === null) {
        setAttachmentError(t("chat.fileContext.injectFailed"));
        return;
      }
      try {
        editor.appendFileChips(selections);
      } catch {
        setAttachmentError(t("chat.fileContext.injectFailed"));
      }
    });
    return () => {
      active = false;
      unbind();
    };
  }, [bindFileContextDelivery, conversationKey, t]);
  const slashQuery = query.slashQuery;
  const atQuery = query.atQuery;
  const fileMentionEnabled =
    !plusMenuOpen && !menuDismissed && !disabled && !isResponding;
  const fileMentions = useComposerFileMentions({
    taskId,
    projectId,
    atQuery,
    enabled: fileMentionEnabled,
  });
  const fileMentionActive = fileMentions.active;

  const shownCommands =
    discoveredCommands === undefined
      ? availableCommands
      : discoveredCommands.commands;
  const allActions = useMemo(
    () =>
      buildComposerActions({
        skills,
        skillExclusions,
        commands: presentableCommands(shownCommands ?? []),
        roles,
        plugins: composerPlugins,
        translatePluginSummary: (summaryKey) => t(summaryKey),
        includeAttachments: true,
        allowDocuments,
        attachmentLabel: t(
          allowDocuments ? "chat.documents.add" : "chat.actionMenu.addImages",
        ),
        attachmentDescription: t(
          allowDocuments
            ? "chat.documents.description"
            : "chat.actionMenu.addImagesDescription",
        ),
      }),
    [
      allowDocuments,
      shownCommands,
      composerPlugins,
      roles,
      skillExclusions,
      skills,
      t,
    ],
  );
  const filteredActions = useMemo(() => {
    if (plusQuery !== null)
      return searchQuickActions(
        draftId !== null && selectedSessionId === null
          ? [
              ...allActions,
              {
                group: "actions",
                id: "action:choose-target",
                label: t("chat.managed.chooseTarget"),
                description: "",
              },
            ]
          : allActions,
        plusQuery,
      );
    if (atQuery !== null) {
      // Loading/error/debounce clears paths so the menu never offers stale hits.
      return buildComposerFileActions(fileMentions.entries);
    }
    // Slash is for skills and commands only; plugins are reached through the "+" menu.
    return filterComposerActions(
      allActions.filter((action) => action.group !== "plugins"),
      slashQuery ?? "",
    );
  }, [
    allActions,
    atQuery,
    fileMentions.entries,
    plusQuery,
    slashQuery,
    draftId,
    selectedSessionId,
    t,
  ]);
  const visibleActions = useMemo(
    () => visibleComposerActions(filteredActions, expandedGroups),
    [expandedGroups, filteredActions],
  );
  const fileMenuStatus = fileMentionMenuStatus(fileMentions.status);
  const fileMenuStatusMessageKey = fileMentionStatusMessageKey(
    fileMentions.status,
    fileMentions.debouncedQuery,
  );
  const fileMenuStatusMessage =
    fileMenuStatusMessageKey === undefined
      ? undefined
      : t(fileMenuStatusMessageKey);
  const availableCommandNames = useMemo(
    () =>
      // Only the report of the session the next message goes to can call a command unsupported,
      // and all of it: a command the menu leaves out is still one the Agent offers.
      availableCommands === null || discoveredCommands !== undefined
        ? undefined
        : new Set(availableCommands.map(({ name }) => name)),
    [availableCommands, discoveredCommands],
  );
  const unsupportedCommandTitle = useCallback(
    (commandName: string) =>
      t("chat.unsupportedCommand", { command: `/${commandName}` }),
    [t],
  );
  // A second slash or a leading dot makes the token a path, which no command list would answer.
  const commandsPendingNotice =
    shownCommands === null &&
    discoveredCommands?.isLoading !== true &&
    (plusMenuOpen ||
      (slashQuery !== null &&
        !slashQuery.startsWith(".") &&
        !slashQuery.includes("/")))
      ? t("chat.actionMenu.commandsPending")
      : undefined;
  const menuNotices = [
    // What the user is used to from work on the server itself is not in this list.
    skillExclusions !== undefined && (plusMenuOpen || slashQuery !== null)
      ? t("chat.actionMenu.serverSkills")
      : undefined,
    commandsPendingNotice,
  ].filter((notice) => notice !== undefined);
  const showActionMenu =
    (plusMenuOpen ||
      (slashQuery !== null &&
        !menuDismissed &&
        !suppressQueryMenuRef.current) ||
      (atQuery !== null && !menuDismissed && !suppressQueryMenuRef.current)) &&
    !disabled &&
    !isResponding &&
    (plusMenuOpen ||
      visibleActions.length > 0 ||
      fileMentionActive ||
      commandsPendingNotice !== undefined);

  const showEditorMenu = showActionMenu && !plusMenuOpen;
  const hasText = !query.isBlank;
  // While a turn is live the button is the stop control, so a send hint must
  // never attach to it even when the agent dropped out mid-turn.
  const sendBlocked = !isResponding && sendDisabledHint !== undefined;
  const canQueue =
    onQueue && !disabled && hasText && !readingImages && !sendDisabledHint;
  const canSend =
    (hasText || attachments.length > 0 || documents.length > 0) &&
    !expired &&
    !readingImages &&
    !delivery.status &&
    !exceedsBudget(delivery.documents) &&
    delivery.documents.every(
      (item) =>
        item.result &&
        (item.result.text || item.result.imagePages?.length) &&
        (!item.result.warnings.length || item.confirmed),
    ) &&
    !isResponding &&
    !disabled &&
    !sendBlocked;

  // A gated send attempt must say why instead of refusing silently — a keyboard
  // send has no hover to fall back on. The bubble is either held by the pointer
  // or keyboard sitting on the control, or pinned briefly by the refusal itself.
  const [sendHintEngaged, setSendHintEngaged] = useState(false);
  const [sendHintPinned, setSendHintPinned] = useState(false);
  const sendHintPinTimerRef = useRef<ReturnType<typeof setTimeout> | null>(
    null,
  );
  // The pin belongs to a blocked button, so it dies the moment the gate lifts —
  // otherwise a stale bubble could greet a re-blocked button with no new
  // refusal. Settled in render rather than an effect (setState-in-effect), the
  // same way the conversation-key sync above resets its per-surface state.
  if (!sendBlocked && sendHintPinned) {
    setSendHintPinned(false);
    if (sendHintPinTimerRef.current !== null) {
      clearTimeout(sendHintPinTimerRef.current);
      sendHintPinTimerRef.current = null;
    }
  }
  useEffect(
    // Unmount only: a lingering pin timer must not set state on a removed
    // composer. The gate-lift clear above handles every live transition.
    () => () => {
      if (sendHintPinTimerRef.current !== null) {
        clearTimeout(sendHintPinTimerRef.current);
        sendHintPinTimerRef.current = null;
      }
    },
    [],
  );

  /** Pins the refusal hint open briefly, restarting on every refused attempt. */
  const pinSendHint = () => {
    setSendHintPinned(true);
    if (sendHintPinTimerRef.current !== null) {
      clearTimeout(sendHintPinTimerRef.current);
    }
    sendHintPinTimerRef.current = setTimeout(() => {
      sendHintPinTimerRef.current = null;
      setSendHintPinned(false);
    }, SEND_HINT_PINNED_MS);
  };

  function containsFile(node?: JSONContent): boolean {
    return node?.type === "composerFile" || !!node?.content?.some(containsFile);
  }

  const submit = () => sendInput(false);
  const sendInput = (steer: boolean) => {
    if (onQueue) {
      if (!hasText && !attachments.length && !documents.length) return;
      const text = editorRef.current?.getText().trim() ?? "";
      if (
        !canQueue ||
        selectedPlugins.length ||
        containsFile(editorRef.current?.getJSON()) ||
        attachments.length ||
        documents.length ||
        editorRef.current?.getSkillPicks() ||
        !(steer ? onSteer?.(text) : onQueue(text))
      ) {
        setAttachmentError(sendDisabledHint ?? t("chat.queueInvalid"));
        return;
      }
      submitGenerationRef.current += 1;
      lastSubmitByConversationRef.current.set(
        conversationKey,
        submitGenerationRef.current,
      );
      applyComposerContent("", []);
      setQuery(EMPTY_COMPOSER_QUERY);
      setAttachmentError(null);
      useComposerInputStore.getState().clear(conversationKey);
      closeActionMenu();
      editorRef.current?.focus();
      return;
    }
    // One gate for button and Enter alike: the editor forwards Enter even on an
    // empty document, which previously reached onSend("") and spent a fresh
    // handshake on a message nothing could deliver.
    if (!canSend) {
      if (sendBlocked) pinSendHint();
      return;
    }
    const text = (editorRef.current?.getText() ?? "").trim();
    const sentAttachments = attachments;
    const sentDoc = editorRef.current?.getJSON();
    const contents: acp.ImageContent[] = [
      ...sentAttachments.map((item) => item.content),
      ...delivery.pictures.map(({ data }) => ({
        type: "image" as const,
        mimeType: "image/jpeg",
        data,
      })),
    ];
    const sentImages = contents.length ? contents : undefined;
    const skillPicks = editorRef.current?.getSkillPicks();
    // Capture the surface this send left so a reject after navigation cannot
    // paint the abandoned message onto a different conversation's composer.
    const sendConversationKey = conversationKey;
    const sendDraftId = draftId;
    const sendSessionId = selectedSessionId;
    const submitGeneration = (submitGenerationRef.current += 1);
    lastSubmitByConversationRef.current.set(
      sendConversationKey,
      submitGeneration,
    );
    // Async wrapping turns a synchronous callback throw into the same rejected
    // promise path used by transport failures, so restoration always runs.
    const sendResult = (async () => {
      const payload = attachmentPayload(delivery.documents);
      if (payload)
        await onSend(text, sentImages, skillPicks, {
          payload,
          userImageCount: sentAttachments.length,
          summary: delivery.documents
            .map((item) => {
              const pdf = item.result?.pdf;
              return (
                "📎 " +
                item.name.replace(/[\r\n]/g, " ") +
                (pdf
                  ? " · PDF p." +
                    pdf.start +
                    "–" +
                    pdf.end +
                    "/" +
                    pdf.pages.length +
                    (item.result?.imagePages?.length
                      ? " · JPEG p." +
                        item.result.imagePages.map((x) => x.page).join(",")
                      : "")
                  : "")
              );
            })
            .join("\n"),
        });
      else if (skillPicks !== undefined)
        await onSend(text, sentImages, skillPicks);
      else if (sentImages === undefined) await onSend(text);
      else await onSend(text, sentImages);
    })();
    applyComposerContent("", []);
    setQuery(EMPTY_COMPOSER_QUERY);
    setAttachmentError(null);
    // Drop the conversation-keyed park so a later return cannot resurrect the
    // message that was just sent. Draft-store text is left alone so the muted
    // sidebar title survives until attach replaces the row.
    useComposerInputStore.getState().clear(conversationKey);
    closeActionMenu();
    editorRef.current?.focus();
    // If the send rejects while still on this surface, put the message back.
    // Abandoned sends (Stop / navigated away) already repark stores — restore the
    // reused composer UI only when we never left, so a later surface is not
    // contaminated. Hard failures restore only on the send surface, the
    // recovered draft, or the session that first-send adopted — never an
    // unrelated chat the user opened mid-attach. A newer submit supersedes
    // this catch entirely (Stop → retype → send).
    //
    // Use async/await (not Promise.resolve().then) so reject handlers attach
    // directly to the send promise; tests can await the same promise inside
    // act() and CI's stderr gate will not see stray setState warnings.
    void (async () => {
      try {
        await sendResult;
      } catch (error: unknown) {
        const restoredDocuments = documents.map((item) =>
          item.result?.pdf
            ? {
                ...item,
                confirmed: false,
                approvedTarget: undefined,
              }
            : item,
        );
        const failedKey = failedSendSession(error) ?? sendConversationKey;
        const existing = useComposerInputStore.getState().byKey[failedKey];
        const scope = firstSendRecoveryScope(error);
        // A later submission can consume the managed intent and remove its
        // draft. Keep the rejected input independent of that cleanup.
        const recoveryId =
          error instanceof DraftSendAbandonedError
            ? error.recoveredDraftId
            : scope && existing && composerInputHasContent(existing)
              ? useDraftSessionsStore.getState().createRecoveryDraft(scope)
              : undefined;
        if (recoveryId) {
          const key = "draft:" + recoveryId;
          useDraftSessionsStore.getState().updateContent(recoveryId, {
            text,
            images: sentAttachments,
            retainedDocuments: documents.length > 0,
          });
          const inputs = useComposerInputStore.getState();
          const recovered = scope ? undefined : inputs.byKey[key];
          inputs.setInput(key, {
            ...(recovered ?? { text, images: sentAttachments }),
            ...(sentDoc ? { doc: sentDoc } : {}),
            ...(documents.length ? { documents: restoredDocuments } : {}),
          });
          if (scope?.projectId === null && sendDraftId) {
            const original = inputs.byKey["draft:" + sendDraftId];
            const drafts = useDraftSessionsStore.getState();
            const row = drafts.drafts.find((d) => d.id === sendDraftId);
            // The created session owns the next input. Remove only the stale
            // first-send placeholder, never a draft reopened in the meantime.
            if (
              row &&
              !row.modelReviewSessionId &&
              !row.sendInFlight &&
              useWorkspaceSelectionStore.getState().selection.draftId !==
                sendDraftId &&
              (!original || !composerInputHasContent(original))
            )
              drafts.remove(sendDraftId);
          }
          return;
        }
        // A background handshake can create a real version but require a
        // different model. Restore only to that version, never the active chat.
        if (
          managed &&
          failedKey !== sendConversationKey &&
          !existing &&
          useWorkspaceSelectionStore.getState().selection.sessionId !==
            failedKey
        ) {
          useComposerInputStore.getState().setInput(failedKey, {
            text,
            images: sentAttachments,
            ...(sentDoc === undefined ? {} : { doc: sentDoc }),
          });
        }
        // Check for newer input before restoring documents creates a fresh array.
        if (
          (sendSessionId !== null ||
            failedKey !== sendConversationKey ||
            isSelectedSkillRefusal(error)) &&
          existing &&
          composerInputHasContent(existing)
        )
          return;
        if (
          documents.length &&
          lastSubmitByConversationRef.current.get(sendConversationKey) ===
            submitGeneration
        ) {
          const key = failedKey;
          const parked = existing;
          if (!parked?.documents?.length) {
            useComposerInputStore.getState().setInput(key, {
              ...(parked ?? { text, images: sentAttachments, doc: sentDoc }),
              documents: restoredDocuments,
            });
          }
        }
        const selection = useWorkspaceSelectionStore.getState().selection;
        let superseded = submitGeneration !== submitGenerationRef.current;
        // Preserve unacknowledged input without sending it again, including
        // when they have moved on: park it where they will find it. What they typed there since,
        // whether they left or not, is newer and wins.
        if (scope || isSelectedSkillRefusal(error)) {
          const refusedKey = failedSendSession(error) ?? sendConversationKey;
          const inputs = useComposerInputStore.getState();
          if (conversationKeyFor(selection) !== refusedKey) {
            inputs.setInput(refusedKey, {
              text,
              images: sentAttachments,
              ...(sentDoc !== undefined ? { doc: sentDoc } : {}),
            });
            return;
          }
          // A message sent from another conversation meanwhile does not replace this one.
          const newestHere =
            lastSubmitByConversationRef.current.get(refusedKey) ?? 0;
          superseded = newestHere > submitGeneration;
        }
        if (superseded) return;
        const onSendSurface =
          conversationKeyFor(selection) === sendConversationKey &&
          selection.draftId === sendDraftId &&
          selection.sessionId === sendSessionId;
        let adoptedSession: string | undefined;
        if (error instanceof DraftSendAbandonedError) {
          // Workspace already reparked text/images onto the draft; attach the
          // TipTap tree so / and directory chips survive when the user returns
          // (including after they navigated away mid-handshake).
          if (sendDraftId !== null && sentDoc !== undefined) {
            const draftKey = `draft:${sendDraftId}`;
            const parked = useComposerInputStore.getState().byKey[draftKey];
            useComposerInputStore.getState().setInput(draftKey, {
              text: parked?.text ?? text,
              images: parked?.images ?? sentAttachments,
              doc: sentDoc,
            });
          } else if (sentDoc !== undefined) {
            persistComposerInput(text, sentAttachments, sentDoc);
          }
          if (!onSendSurface) return;
        } else {
          adoptedSession = failedSendSession(error);
          const onSendDraft =
            sendDraftId !== null && selection.draftId === sendDraftId;
          const onAdoptedSession =
            adoptedSession !== undefined &&
            selection.sessionId === adoptedSession;
          if (!onSendSurface && !onSendDraft && !onAdoptedSession) return;
        }
        if (
          adoptedSession !== undefined &&
          selection.sessionId === adoptedSession
        ) {
          useComposerInputStore.getState().setInput(adoptedSession, {
            text,
            images: sentAttachments,
            ...(sentDoc !== undefined ? { doc: sentDoc } : {}),
          });
        } else {
          persistComposerInput(text, sentAttachments, sentDoc);
        }
        applyComposerContent(text, sentAttachments, sentDoc);
        setQuery(queryStateFromText(text, text));
      }
    })();
  };

  /** Inserts a command or role mention so the token stays distinct from body text. */
  const insertPromptToken = (kind: PromptTokenKind, name: string) => {
    editorRef.current?.insertPromptToken(kind, name);
    closeActionMenu();
    requestAnimationFrame(() => editorRef.current?.focus());
  };

  /** Inserts a mention of exactly this Skill, which a namesake in the menu must not replace. */
  const insertSkillMention = (skill: { id: string; name: string }) => {
    editorRef.current?.insertSkillToken(skill);
    closeActionMenu();
    requestAnimationFrame(() => editorRef.current?.focus());
  };

  /** Adds a plugin to this message's applied set (reached from the "+" menu). */
  const applyPlugin = (plugin: PluginEntry) => {
    addSelectedPlugin(conversationKey, plugin.id);
    closeActionMenu();
    requestAnimationFrame(() => editorRef.current?.focus());
  };

  /** Inserts a workspace path chip (file or folder) and clears the `@…` token. */
  const insertFileMention = (path: string, entryKind: "file" | "directory") => {
    editorRef.current?.removeAtToken();
    editorRef.current?.insertFileChips([{ path, kind: entryKind }]);
    closeActionMenu();
    requestAnimationFrame(() => editorRef.current?.focus({ at: "keep" }));
  };

  /** Executes the selected palette action through its existing product data path. */
  const selectAction = (action: ComposerAction) => {
    if (isExcludedAction(action)) return;
    switch (action.group) {
      case "files":
        insertFileMention(action.path, action.entryKind);
        return;
      case "skills":
        insertSkillMention(action.skill);
        return;
      case "commands":
        insertPromptToken("command", action.command.name);
        return;
      case "roles":
        insertPromptToken("role", action.role.name);
        return;
      case "plugins":
        applyPlugin(action.plugin);
        return;
      case "actions":
        if (action.id === "action:choose-target") {
          closeActionMenu();
          setChoosing(true);
          return;
        }
        // Only a bare slash is a trigger. A typed command belongs to the draft.
        pickerTrigger.current = {
          key: conversationKey,
          query: !plusMenuOpen && slashQuery === "" ? "" : null,
        };
        closeActionMenu();
        if (plusMenuOpen)
          editorRef.current?.focus({ at: "keep", preventScroll: true });
        fileInputRef.current?.click();
    }
  };

  /** Closes both menu triggers and restores the collapsed section state. */
  function closeActionMenu() {
    setPlusQuery(null);
    setMenuDismissed(true);
    setExpandedGroups(new Set());
  }

  /** Converts selected files into ACP images while enforcing a bounded prompt payload. */
  const addImages = async (files: Iterable<File> | null) => {
    if (files === null) return;
    const selectedFiles = [...files];
    if (selectedFiles.length === 0) return;
    const totalBytes =
      attachmentsRef.current.reduce(
        (sum, attachment) => sum + attachment.size,
        0,
      ) + selectedFiles.reduce((sum, file) => sum + file.size, 0);
    if (selectedFiles.some((file) => !ACCEPTED_IMAGE_TYPES.has(file.type))) {
      setAttachmentError(t("chat.attachments.unsupported"));
      return;
    }
    if (
      selectedFiles.some((file) => file.size > MAX_IMAGE_BYTES) ||
      totalBytes > MAX_TOTAL_IMAGE_BYTES
    ) {
      setAttachmentError(t("chat.attachments.tooLarge"));
      return;
    }
    const next = await Promise.all(selectedFiles.map(readImageAttachment));
    if (conversationKeyRef.current !== conversationKey) return;
    const combined = [...attachmentsRef.current, ...next];
    replaceAttachments(combined);
    persistComposerInput(editorRef.current?.getText() ?? "", combined);
    setAttachmentError(null);
  };

  const platform = useOptionalPlatform();
  const [dragOver, setDragOver] = useState(false);
  const acceptsDrop = (point: { x: number; y: number } | null) =>
    Boolean(
      point &&
      !disabled &&
      !isResponding &&
      allowDocuments &&
      composerRef.current?.contains(
        document.elementFromPoint(point.x, point.y),
      ),
    );
  const handleNativeHover = useEffectEvent(
    (point: { x: number; y: number } | null) => {
      setDragOver(acceptsDrop(point));
    },
  );
  const handleNativeDrop = useEffectEvent(async (drop: NativeChatDrop) => {
    setDragOver(false);
    if (!acceptsDrop(drop)) return;
    closeActionMenu();
    const key = conversationKey;
    if (imagesBusy.current) {
      setAttachmentError(t("chat.documents.busy"));
      return;
    }
    imagesBusy.current = true;
    setReadingImages(true);
    const files: File[] = [];
    const references: { path: string; kind: "file" | "directory" }[] = [];
    const types: Record<string, string> = {
      png: "image/png",
      jpg: "image/jpeg",
      jpeg: "image/jpeg",
      bmp: "image/bmp",
      webp: "image/webp",
      avif: "image/avif",
      gif: "image/gif",
    };
    try {
      for (const [index, name] of drop.names.entries()) {
        const ext = extensionOf(name);
        const type = Object.hasOwn(types, ext) ? types[ext] : "";
        try {
          const referenceOnly = !type && !documentExtensions.includes(ext);
          const data = await drop.read(index, referenceOnly);
          if (conversationKeyRef.current !== key) return;
          if ("path" in data) references.push(data);
          else files.push(new File([data], name, { type }));
        } catch (error) {
          if (conversationKeyRef.current !== key) return;
          addDocument(
            key,
            new File([], name),
            error === "limit" ? "limit" : "unreadable",
          );
        }
      }
      if (references.length) {
        const locations = platform?.locationActions;
        const root = await (
          taskId
            ? locations?.resolveTaskCwd(taskId)
            : workspaceId
              ? locations?.resolveWorkspaceCwd(workspaceId)
              : undefined
        )?.catch(() => undefined);
        if (conversationKeyRef.current !== key) return;
        const editor = editorRef.current;
        if (editor) {
          editor.appendFileChips(
            references.map(({ path, kind }) => {
              const relative = root && stripTaskCwdPrefix(path, root);
              return { path: relative || path, kind };
            }),
          );
        } else setAttachmentError(t("chat.fileContext.injectFailed"));
      }
      if (drop.overflow) addDocument(key, new File([], "…"), "count");
    } finally {
      imagesBusy.current = false;
      setReadingImages(false);
    }
    await pickFiles(files);
  });
  useEffect(() => {
    if (allowDocuments)
      return platform?.subscribeChatDrop?.(
        (drop) => void handleNativeDrop(drop),
        (point) => handleNativeHover(point),
      );
  }, [allowDocuments, platform]);

  async function pickFiles(files: File[]) {
    if (!files.length || disabled) return;
    if (showActionMenu) closeActionMenu();
    if (imagesBusy.current) {
      setAttachmentError(t("chat.documents.busy"));
      return;
    }
    const key = conversationKey;
    imagesBusy.current = true;
    setReadingImages(true);
    try {
      if (!allowDocuments) {
        await addImages(files);
        return;
      }
      const latest =
        useComposerInputStore.getState().byKey[key]?.documents ?? [];
      let count =
        attachmentsRef.current.length + latest.filter((d) => !d.error).length;
      let total = [
        ...attachmentsRef.current,
        ...latest.filter((d) => !d.error),
      ].reduce((n, item) => n + item.size, 0);
      for (const file of files) {
        if (conversationKeyRef.current !== key) return;
        if (count >= 10) {
          addDocument(key, file, "count");
          break;
        }
        if (file.size > MAX_BYTES && !ACCEPTED_IMAGE_TYPES.has(file.type)) {
          addDocument(key, file, "fileSize");
          continue;
        }
        if (
          !ACCEPTED_IMAGE_TYPES.has(file.type) &&
          !documentExtensions.includes(extensionOf(file.name))
        ) {
          addDocument(key, file, "unsupported");
          continue;
        }
        if (
          ACCEPTED_IMAGE_TYPES.has(file.type) &&
          (file.size > MAX_IMAGE_BYTES ||
            attachmentsRef.current.reduce(
              (sum, item) => sum + item.size,
              file.size,
            ) > MAX_TOTAL_IMAGE_BYTES)
        ) {
          addDocument(
            key,
            file,
            file.size > MAX_IMAGE_BYTES ? "imageSize" : "imageTotal",
            file.size > MAX_IMAGE_BYTES
              ? file.size
              : attachmentsRef.current.reduce((n, i) => n + i.size, file.size),
          );
          continue;
        }
        if (total + file.size > 2 * MAX_BYTES) {
          addDocument(key, file, "batchSize", total + file.size);
          continue;
        }
        count++;
        total += file.size;
        if (!ACCEPTED_IMAGE_TYPES.has(file.type)) {
          addDocument(key, file);
          continue;
        }

        try {
          await addImages([file]);
        } catch {
          if (conversationKeyRef.current === key)
            addDocument(key, file, "unreadable");
        }
      }
    } catch {
      setAttachmentError(t("chat.attachments.readFailed"));
    } finally {
      imagesBusy.current = false;
      setReadingImages(false);
    }
  }

  /** Adds clipboard files through the same validation path as the attachment picker. */
  const handlePasteFiles = (files: File[]) => {
    if (files.length === 0) return;
    void pickFiles(files);
  };

  const handleMenuKeyDown = (event: KeyboardEvent): boolean => {
    if (!showActionMenu) return false;
    if (visibleActions.length === 0) {
      if (event.key === "Escape") {
        event.preventDefault();
        closeActionMenu();
        return true;
      }
      // Keep Enter/Tab from sending while the @ file palette is open without hits.
      if (
        fileMentionActive &&
        (event.key === "Enter" || event.key === "Tab") &&
        !event.isComposing
      ) {
        event.preventDefault();
        return true;
      }
      return false;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const direction = event.key === "ArrowDown" ? 1 : -1;
      actionHighlightSourceRef.current = "keyboard";
      setSelectedActionIndex(
        (current) =>
          (current + direction + visibleActions.length) % visibleActions.length,
      );
      return true;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      closeActionMenu();
      return true;
    }
    if ((event.key === "Enter" || event.key === "Tab") && !event.isComposing) {
      event.preventDefault();
      // Debounce / in-flight: keep highlighting but do not commit a stale path.
      if (fileMentionActive && fileMentions.selectionLocked) {
        return true;
      }
      const action = visibleActions[selectedActionIndex];
      if (action !== undefined) selectAction(action);
      return true;
    }
    return false;
  };

  const handleDocChange = () => {
    // Programmatic hydrate/clear must not reopen @ / menus from a parked `@…`
    // or `/…` suffix at the caret.
    if (suppressPersistRef.current) return;
    suppressQueryMenuRef.current = false;
    setPlusQuery(null);
    setMenuDismissed(false);
    setExpandedGroups((current) => (current.size === 0 ? current : new Set()));
    actionHighlightSourceRef.current = "keyboard";
    setSelectedActionIndex(0);
  };

  // Render-phase highlight sync (avoid setState-in-effect): reset when the
  // settled @ query changes, and clamp when the visible list shrinks.
  const [highlightQueryKey, setHighlightQueryKey] = useState(
    fileMentions.debouncedQuery,
  );
  if (fileMentionActive && fileMentions.debouncedQuery !== highlightQueryKey) {
    setHighlightQueryKey(fileMentions.debouncedQuery);
    actionHighlightSourceRef.current = "keyboard";
    setSelectedActionIndex(0);
  }
  if (
    visibleActions.length > 0 &&
    selectedActionIndex >= visibleActions.length
  ) {
    setSelectedActionIndex(visibleActions.length - 1);
  }

  // Hide the model picker only when the footer cannot fit both control groups.
  // The stored width lets the check continue to work after the picker is hidden.
  useLayoutEffect(() => {
    const footer = footerRef.current;
    const leftControls = leftControlsRef.current;
    const rightControls = rightControlsRef.current;
    if (!footer || !leftControls || !rightControls) return;

    const updateModelVisibility = () => {
      const footerWidth = footer.clientWidth;
      // The theater scales the card on entry. Visual bounds shrink during
      // that animation, but flex layout and scrollWidth stay unscaled.
      const rightControlsWidth = rightControls.offsetWidth;
      if (footerWidth === 0 || rightControlsWidth === 0) return;

      if (showModelSelector) {
        fullRightControlsWidthRef.current = rightControlsWidth;
      }

      const requiredRightWidth = showModelSelector
        ? rightControlsWidth
        : fullRightControlsWidthRef.current;
      if (requiredRightWidth === null) return;

      const footerGap =
        Number.parseFloat(getComputedStyle(footer).columnGap) || 0;
      // Use the same fit test in both states. Hiding the picker releases
      // the left group's flex constraint, so its current clipping is transient.
      // Allow one pixel for independently rounded DOM widths.
      const nextVisibility =
        leftControls.scrollWidth + footerGap + requiredRightWidth <=
        footerWidth + 1;

      setShowModelSelector((current) =>
        current === nextVisibility ? current : nextVisibility,
      );
    };

    updateModelVisibility();
    if (typeof ResizeObserver === "undefined") return;

    const observer = new ResizeObserver(updateModelVisibility);
    observer.observe(footer);
    observer.observe(leftControls);
    observer.observe(rightControls);
    return () => observer.disconnect();
  }, [showModelSelector]);

  useEffect(() => {
    if (!showActionMenu || visibleActions.length === 0) return;
    // Pointer highlight already follows the cursor; scrolling that row into view
    // fights the wheel and snaps the list back toward the active item.
    if (actionHighlightSourceRef.current !== "keyboard") return;
    const safeIndex = Math.min(selectedActionIndex, visibleActions.length - 1);
    actionOptionRefs.current[safeIndex]?.scrollIntoView?.({ block: "nearest" });
  }, [plusQuery, selectedActionIndex, showActionMenu, visibleActions.length]);

  useEffect(() => {
    if (!showActionMenu) return;
    const dismissOutside = (event: PointerEvent) => {
      if (!composerRef.current?.contains(event.target as Node))
        closeActionMenu();
    };
    document.addEventListener("pointerdown", dismissOutside);
    return () => document.removeEventListener("pointerdown", dismissOutside);
  }, [showActionMenu]);

  return (
    <div
      ref={composerRef}
      onDragOver={(event) => {
        if (allowDocuments && event.dataTransfer.types.includes("Files"))
          event.preventDefault();
      }}
      onDropCapture={(event) => {
        if (!allowDocuments || !event.dataTransfer.files.length) return;
        event.preventDefault();
        event.stopPropagation();
        if (!disabled && !isResponding)
          void pickFiles([...event.dataTransfer.files]);
      }}
      data-slot="composer"
      data-drag-over={
        (dragOver && allowDocuments && !disabled && !isResponding) || undefined
      }
      className="data-[drag-over]:ring-2 data-[drag-over]:ring-primary/50 data-[drag-over]:border-primary/60 data-[drag-over]:bg-accent/40 relative flex flex-col rounded-xl border border-border bg-card shadow-[0_1px_3px_rgba(0,0,0,0.06),0_8px_24px_rgba(0,0,0,0.04)] transition-[border-color,box-shadow] duration-200 hover:border-foreground/20 hover:shadow-[0_2px_4px_rgba(0,0,0,0.06),0_10px_28px_rgba(0,0,0,0.06)] focus-within:border-foreground/30 focus-within:shadow-[0_2px_4px_rgba(0,0,0,0.07),0_12px_32px_rgba(0,0,0,0.07)] focus-within:ring-2 focus-within:ring-ring/25 dark:shadow-[0_1px_3px_rgba(0,0,0,0.28),0_10px_28px_rgba(0,0,0,0.18)]"
    >
      {banner !== undefined && (
        <div data-slot="composer-banner" className="shrink-0">
          {banner}
        </div>
      )}
      {choosing && draftId && (
        <DraftTargetDialog
          key={draftId}
          draftId={draftId}
          onClose={() => {
            setChoosing(false);
            requestAnimationFrame(() =>
              editorRef.current?.focus({ at: "keep" }),
            );
          }}
        />
      )}
      {showActionMenu && (
        <ComposerActionMenu
          id={actionMenuId}
          search={
            plusQuery === null
              ? undefined
              : {
                  value: plusQuery,
                  onDismiss: closeActionMenu,
                  onPasteFiles: (files) => {
                    handlePasteFiles(files);
                    editorRef.current?.focus({
                      at: "keep",
                      preventScroll: true,
                    });
                  },
                  onChange: (value) => {
                    setPlusQuery(value);
                    actionHighlightSourceRef.current = "keyboard";
                    setSelectedActionIndex(0);
                  },
                  onKeyDown: (event) => {
                    if (event.isComposing || event.keyCode === 229) return;
                    if (event.key === "Tab") return;
                    if (event.key === "Enter" && visibleActions.length === 0) {
                      event.preventDefault();
                      event.stopPropagation();
                      return;
                    }
                    if (handleMenuKeyDown(event)) {
                      event.stopPropagation();
                      if (event.key === "Escape") {
                        // Restore focus synchronously so it cannot steal focus on a quick reopen.
                        editorRef.current?.focus({
                          at: "keep",
                          preventScroll: true,
                        });
                      }
                    }
                  },
                }
          }
          attachment={
            fileMentionActive
              ? undefined
              : allActions.find((action) => action.group === "actions")
          }
          actions={filteredActions}
          activeIndex={selectedActionIndex}
          expandedGroups={expandedGroups}
          optionRefs={actionOptionRefs}
          status={fileMentionActive ? fileMenuStatus : "ready"}
          statusMessage={fileMentionActive ? fileMenuStatusMessage : undefined}
          notices={menuNotices}
          truncated={fileMentions.truncated}
          tellsMachines={skillExclusions !== undefined}
          filesPalette={fileMentionActive}
          selectionLocked={fileMentionActive && fileMentions.selectionLocked}
          onActiveIndexChange={(index) => {
            actionHighlightSourceRef.current = "pointer";
            setSelectedActionIndex(index);
          }}
          onToggleGroup={(group) => {
            setExpandedGroups((current) => {
              const next = new Set(current);
              if (next.has(group)) next.delete(group);
              else next.add(group);
              return next;
            });
            setSelectedActionIndex(0);
          }}
          onSelect={selectAction}
        />
      )}
      <div className="flex flex-col p-2">
        {expired && (
          <button
            className="text-left text-xs text-amber-700 dark:text-amber-400"
            type="button"
            onClick={() => setDocuments(conversationKey, [])}
          >
            {t("chat.documents.expired")}
          </button>
        )}
        {documents.length > 0 && (
          <DocumentList delivery={delivery} chatKey={conversationKey} />
        )}
        {attachments.length > 0 && (
          <TextEditContextMenu
            editable={false}
            hasSelection={false}
            trigger={
              <div
                className="flex gap-2 overflow-x-auto px-2 pb-2 pt-1"
                aria-label={t("chat.attachments.selected")}
              />
            }
            onCut={() => undefined}
            onCopy={() => undefined}
            onPaste={() => undefined}
            onSelectAll={() => undefined}
          >
            {attachments.map((attachment) => (
              <figure
                key={attachment.id}
                data-copyable-image
                className="group/attachment relative size-16 shrink-0 overflow-hidden rounded-md border border-border bg-muted"
              >
                <button
                  type="button"
                  onClick={() => setPreviewedAttachment(attachment)}
                  aria-label={t("chat.content.previewImage", {
                    name: attachment.name,
                  })}
                  className="size-full cursor-zoom-in outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                >
                  <img
                    src={`data:${attachment.content.mimeType};base64,${attachment.content.data}`}
                    alt={attachment.name}
                    className="size-full object-cover"
                  />
                </button>
                <button
                  type="button"
                  onClick={() => {
                    const next = attachmentsRef.current.filter(
                      (item) => item.id !== attachment.id,
                    );
                    replaceAttachments(next);
                    persistComposerInput(
                      editorRef.current?.getText() ?? "",
                      next,
                    );
                  }}
                  aria-label={t("chat.attachments.remove", {
                    name: attachment.name,
                  })}
                  className="absolute right-1 top-1 flex size-6 cursor-pointer items-center justify-center rounded-md bg-black/70 text-white opacity-0 outline-none transition-opacity duration-150 hover:bg-black focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-white group-hover/attachment:opacity-100"
                >
                  <IconX className="size-3.5" />
                </button>
              </figure>
            ))}
          </TextEditContextMenu>
        )}
        {attachmentError && (
          <p role="alert" className="px-2 pb-1 text-[11px] text-destructive">
            {attachmentError}
          </p>
        )}
        <ComposerEditor
          ref={editorRef}
          autoFocus={autoFocus}
          placeholder={placeholder ?? t("chat.placeholder")}
          disabled={disabled}
          ariaLabel={t("chat.messageLabel")}
          ariaAutoComplete="list"
          ariaHasPopup="listbox"
          ariaExpanded={showEditorMenu}
          ariaControls={showEditorMenu ? actionMenuId : undefined}
          ariaActivedescendant={
            showEditorMenu && visibleActions.length > 0
              ? `${actionMenuId}-option-${selectedActionIndex}`
              : undefined
          }
          onSubmit={submit}
          availableCommandNames={availableCommandNames}
          unsupportedCommandTitle={unsupportedCommandTitle}
          onQueryChange={setQuery}
          onDocChange={handleDocChange}
          onTextChange={(text) => {
            if (suppressPersistRef.current) return;
            persistComposerInput(text);
          }}
          onPasteFiles={handlePasteFiles}
          onMenuKeyDown={handleMenuKeyDown}
        />
        <div
          ref={footerRef}
          className="flex min-h-8 items-center justify-between gap-2 pt-0.5"
        >
          <div
            ref={leftControlsRef}
            className="flex min-w-0 items-center gap-1"
          >
            <input
              ref={fileInputRef}
              type="file"
              accept={[
                ...ACCEPTED_IMAGE_TYPES,
                ...(allowDocuments
                  ? documentExtensions.map((ext) => "." + ext)
                  : []),
              ].join(",")}
              multiple
              className="sr-only"
              tabIndex={-1}
              onChange={(event) => {
                const files = Array.from(event.target.files ?? []);
                const trigger = pickerTrigger.current;
                pickerTrigger.current = null;
                event.target.value = "";
                if (
                  !files.length ||
                  disabled ||
                  isResponding ||
                  (trigger && trigger.key !== conversationKey)
                )
                  return;
                if (
                  !imagesBusy.current &&
                  slashQuery !== null &&
                  trigger?.query === slashQuery
                ) {
                  editorRef.current?.removeSlashToken();
                }
                void pickFiles(files);
              }}
            />
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              disabled={disabled || isResponding}
              aria-label={t("chat.actionMenu.open")}
              onMouseDown={(event) => {
                if (plusMenuOpen) event.preventDefault();
              }}
              aria-haspopup="listbox"
              aria-expanded={showActionMenu && plusMenuOpen}
              aria-controls={
                showActionMenu && plusMenuOpen ? actionMenuId : undefined
              }
              onClick={() => {
                if (plusMenuOpen) {
                  closeActionMenu();
                  editorRef.current?.focus({ at: "keep", preventScroll: true });
                  return;
                }
                setPlusQuery("");
                setMenuDismissed(false);
                setExpandedGroups(new Set());
                setSelectedActionIndex(0);
              }}
              className="rounded-full text-muted-foreground"
            >
              <IconPlus
                className={`size-4 transition-transform duration-150 motion-reduce:transition-none ${plusMenuOpen ? "rotate-45" : ""}`}
              />
            </Button>
            {attachments.length > 0 && (
              <IconPhoto
                className="size-3.5 text-sky-600 dark:text-sky-400"
                aria-hidden="true"
              />
            )}
            <PermissionSelector
              managed={managed}
              disabled={disabled || isResponding}
            />
            {selectedPlugins.length > 0 && (
              <SelectedPluginsButton
                selected={selectedPlugins}
                disabled={disabled}
                onRemove={(plugin) =>
                  removeSelectedPlugin(conversationKey, plugin.id)
                }
              />
            )}
          </div>
          <div
            ref={rightControlsRef}
            className="flex shrink-0 items-center gap-2"
          >
            {(allowDocuments || showModelSelector) && (
              <ModelSelector
                managed={managed}
                hidden={!showModelSelector}
                onVisionTarget={allowDocuments ? setVisionTarget : undefined}
                disabled={modelSelectorDisabled}
                discoveryScope={discoveryScope}
                sessionId={modelSelectorSessionId}
              />
            )}
            {showModelSelector && (
              <>
                {/* Shares the model picker's overflow gate: both describe the
                    session's provider configuration and collapse together. */}
                <ThoughtLevelSelector
                  disabled={modelSelectorDisabled}
                  sessionId={modelSelectorSessionId}
                />
              </>
            )}
            {onSteer && onQueue && (
              <Button
                type="button"
                size="sm"
                variant="secondary"
                className="h-8 rounded-full px-3"
                disabled={!canQueue}
                onClick={() => sendInput(true)}
              >
                {t("chat.steer")}
              </Button>
            )}
            {onQueue && (
              <Button
                type="button"
                size="sm"
                variant="secondary"
                className="h-8 rounded-full px-3"
                disabled={!canQueue}
                onClick={submit}
              >
                {t("chat.queue")}
              </Button>
            )}
            {(!onQueue || isResponding) && (
              <Tooltip
                // Controlled so the refusal can pin it open. `onOpenChange` is
                // required for the `open` prop to take effect: without it Base UI
                // keeps running on its internal hover/focus state and ignores it.
                open={sendBlocked && (sendHintEngaged || sendHintPinned)}
                onOpenChange={(nextOpen) => {
                  if (nextOpen) setSendHintEngaged(true);
                  else if (!sendHintPinned) setSendHintEngaged(false);
                }}
              >
                <TooltipTrigger
                  render={
                    <Button
                      size="icon"
                      onMouseEnter={() => setSendHintEngaged(true)}
                      onMouseLeave={() => setSendHintEngaged(false)}
                      onFocus={() => setSendHintEngaged(true)}
                      onBlur={() => setSendHintEngaged(false)}
                      // A live turn always stops on click, whether it is still starting up
                      // (spinner) or already streaming (stop icon); only idle sends.
                      aria-label={
                        isResponding
                          ? isStreaming
                            ? t("common.stop")
                            : t("chat.starting")
                          : t("chat.send")
                      }
                      // The gate dims the control instead of disabling it so it
                      // stays tabbable: focus is the only way a keyboard user can
                      // ask why the send refuses, and the tooltip opens on
                      // keyboard focus. submit's canSend guard absorbs activation,
                      // so the enabled control is still inert while gated.
                      aria-disabled={sendBlocked || undefined}
                      disabled={
                        isResponding
                          ? onStop === undefined
                          : !sendBlocked && !canSend
                      }
                      onClick={isResponding ? onStop : submit}
                      className={cn(
                        "size-8 rounded-full bg-foreground text-background shadow-sm transition-[background-color,color,box-shadow] duration-200 hover:bg-foreground/85 hover:shadow-md disabled:bg-muted disabled:text-muted-foreground disabled:shadow-none",
                        sendBlocked &&
                          "bg-muted text-muted-foreground shadow-none hover:bg-muted hover:shadow-none",
                      )}
                    >
                      {isResponding ? (
                        isStreaming ? (
                          <IconPlayerStop className="size-[18px]" />
                        ) : (
                          <IconLoader2 className="size-[18px] animate-spin" />
                        )
                      ) : (
                        <IconArrowUp className="size-[18px]" />
                      )}
                    </Button>
                  }
                />
                {sendBlocked && (
                  <TooltipContent side="top" sideOffset={8}>
                    {sendDisabledHint}
                  </TooltipContent>
                )}
              </Tooltip>
            )}
          </div>
        </div>
      </div>
      {previewedAttachment && (
        <ImagePreviewDialog
          open
          src={`data:${previewedAttachment.content.mimeType};base64,${previewedAttachment.content.data}`}
          name={previewedAttachment.name}
          onOpenChange={(open) => !open && setPreviewedAttachment(null)}
        />
      )}
    </div>
  );
}

/** Reads one browser image into the base64 payload required by ACP. */
function readImageAttachment(file: File): Promise<ImageAttachment> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () =>
      reject(reader.error ?? new Error("failed to read image"));
    reader.onload = () => {
      const result = reader.result;
      if (typeof result !== "string") {
        reject(new Error("failed to read image"));
        return;
      }
      const separator = result.indexOf(",");
      if (separator === -1) {
        reject(new Error("invalid image data"));
        return;
      }
      resolve({
        id: crypto.randomUUID(),
        name: file.name,
        size: file.size,
        content: {
          data: result.slice(separator + 1),
          mimeType: file.type,
          uri: file.name,
        },
      });
    };
    reader.readAsDataURL(file);
  });
}
