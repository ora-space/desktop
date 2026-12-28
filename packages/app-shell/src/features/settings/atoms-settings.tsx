import {
  useCatalogNavigation,
  useCatalogScroll,
} from "./use-catalog-navigation";
import { Catalog, CatalogSearch, CatalogToggle } from "./catalog";
import {
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import {
  type Agent,
  type AgentImportCandidate,
  type AgentImportDecision,
  type Skill,
  type SkillImportConflictDecision,
  type SkillImportDecision,
  type SkillImportSession,
} from "@ora/contracts";
import { useQueryClient } from "@tanstack/react-query";
import { usePlatform } from "../../platform";
import { usePluginSourceName } from "../../state/hooks/use-installed-plugins";
import { skillOriginDisplay } from "./origin-display";
import { OriginTag } from "./origin-tag";
import { OverflowText } from "../../components/overflow-text";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Alert,
  AlertDescription,
  Badge,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Label,
  Progress,
  Textarea,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from "@ora/ui";
import {
  IconAlertTriangle,
  IconCheck,
  IconLoader2,
  IconPencil,
  IconPlus,
  IconRefresh,
  IconRobot,
  IconSparkles,
  IconTrash,
  IconUpload,
} from "@tabler/icons-react";
import { useContractsClient } from "../../contracts-client-context";
import { localizeContractError } from "../../i18n/contract-error";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import {
  localizeSkillImportReason,
  localizeSkillImportResultReason,
  localizeSkillImportStatus,
} from "../../i18n/skill-import-reason";
import { useAgents } from "../../state/hooks/use-agents";
import { usePluginMutations } from "../../state/hooks/use-plugin-mutations";
import { usePluginOperationConflict } from "../../state/stores/plugin-operation-store";
import { useSkills } from "../../state/hooks/use-skills";
import {
  useCreateAgent,
  useUpdateAgent,
  useDeleteAgent,
  useCreateSkill,
  useUpdateSkill,
  useDeleteSkill,
} from "../../state/hooks/use-atom-mutations";
import { SettingsHeading } from "./settings-heading";
import { useWorkflowUninstallImpact } from "./use-workflow-uninstall-impact";
import { WorkflowUninstallImpact } from "./workflow-uninstall-impact";
import { RemovalDialogBody, RemovalDialogContent } from "./removal-dialog-body";
import { invalidateAgents } from "../../state/data/agents";
import { invalidateSkills } from "../../state/data/skills";

type AtomRecord = Agent | Skill;
type TablerIcon = typeof IconRobot;

/** The i18n namespace and behaviour that distinguish the two atom panes. */
interface AtomManagerConfig {
  /** Translation key prefix, e.g. `settings.roles`. */
  tPrefix: string;
  /** Neutral mark drawn beside each row. */
  icon: TablerIcon;
  /** Loads persisted Markdown only while an existing item is open for editing. */
  loadContent: (item: AtomRecord) => Promise<string>;
  items: AtomRecord[];
  loading: boolean;
  error: boolean;
  onCreate: (
    name: string,
    description: string,
    content: string,
  ) => Promise<AtomRecord>;
  onUpdate: (
    item: AtomRecord,
    name: string,
    description: string,
    content: string,
  ) => Promise<void>;
  onDelete: (item: AtomRecord) => Promise<void>;
  extraAction?: ReactNode;
  /** Optional banner shown under the heading, owned by the pane (e.g. unavailable skills). */
  notice?: ReactNode;
  /** Marks rows that cannot be edited and should open recovery instead. */
  isItemUnavailable?: (item: AtomRecord) => boolean;
  /** Marks rows supplied by immutable sources such as installed plugins. */
  isItemReadOnly?: (item: AtomRecord) => boolean;

  /** Renders where the item comes from on a line of its own below the name. */
  getItemSource?: (item: AtomRecord) => ReactNode;
  /** Renders source-specific actions in the row's top-right action area. */
  getItemActions?: (item: AtomRecord) => ReactNode;
  /** Opens pane-owned recovery when an unavailable row is activated. */
  onActivateUnavailable?: (item: AtomRecord) => void;
  /** Marks rows whose source could not be read; they offer a retry instead of editing. */
  isItemUnknown?: (item: AtomRecord) => boolean;
  /** Re-reads source state after a read failure. */
  onRetryUnknown?: (item: AtomRecord) => void;
  /** Chooses between compact rows and the wider card grid used by Skills. */
  presentation?: "list" | "grid";
}

/** The Roles pane manages the configurable agents surfaced to Ora sessions. */
export function RolesSettings() {
  const { t } = useTranslation();
  const client = useContractsClient();
  const agentsQuery = useAgents();
  const createAgent = useCreateAgent();
  const updateAgent = useUpdateAgent();
  const deleteAgent = useDeleteAgent();
  const queryClient = useQueryClient();
  const [importOpen, setImportOpen] = useState(false);

  return (
    <>
      <AtomManager
        tPrefix="settings.roles"
        icon={IconRobot}
        loadContent={(item) =>
          client.agent
            .get({ agentId: item.id })
            .then((response) => response.agent.content)
        }
        items={agentsQuery.data ?? []}
        loading={agentsQuery.isPending}
        error={agentsQuery.error !== null}
        extraAction={
          <Button
            variant="outline"
            size="sm"
            onClick={() => setImportOpen(true)}
          >
            <IconUpload />
            {t("settings.roles.import")}
          </Button>
        }
        onCreate={(name, description, content) =>
          createAgent.mutateAsync({ name, description, content })
        }
        onUpdate={(item, name, description, content) =>
          updateAgent
            .mutateAsync({ agent: item as Agent, name, description, content })
            .then(() => undefined)
        }
        onDelete={(item) =>
          deleteAgent.mutateAsync({ agentId: item.id }).then(() => undefined)
        }
      />
      <AgentImportDialog
        open={importOpen}
        onOpenChange={setImportOpen}
        onCompleted={() => void invalidateAgents(queryClient)}
      />
    </>
  );
}

/** The Skills pane manages the reusable skills surfaced to Ora sessions. */
const EMPTY_SKILLS: Skill[] = [];

export function SkillsSettings({
  onOpenPlugin,
}: {
  onOpenPlugin?: (pluginId: string) => void;
}) {
  const { t } = useTranslation();
  const skillsQuery = useSkills();
  const pluginSourceName = usePluginSourceName();
  const createSkill = useCreateSkill();
  const updateSkill = useUpdateSkill();
  const deleteSkill = useDeleteSkill();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const [importOpen, setImportOpen] = useState(false);
  const [restoreName, setRestoreName] = useState<string | null>(null);
  const [recoverTarget, setRecoverTarget] = useState<Skill | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Skill | null>(null);
  const [pluginDeleteTarget, setPluginDeleteTarget] = useState<string | null>(
    null,
  );
  const skills = skillsQuery.data ?? EMPTY_SKILLS;
  const storageRootReachable = skillsQuery.storageRootReachable;
  const unavailableLocalCount = skills.filter(
    (skill) =>
      skill.availability === "unavailable" && skill.source.kind === "local",
  ).length;
  const unavailablePluginCount = skills.filter(
    (skill) =>
      skill.availability === "unavailable" && skill.source.kind === "plugin",
  ).length;
  const unknownCount = skills.filter(
    (skill) =>
      skill.availability === "unknown" &&
      (storageRootReachable || skill.source.kind === "plugin"),
  ).length;
  const items = useMemo(
    () =>
      [...skills].sort((left, right) => {
        // Problem rows sink to the bottom; confirmed deletions sort after read failures.
        const rank = (skill: Skill) =>
          skill.availability === "unavailable"
            ? 2
            : skill.availability === "unknown"
              ? 1
              : 0;
        return rank(left) - rank(right);
      }),
    [skills],
  );

  useEffect(() => {
    // Re-read disk-backed availability whenever this pane opens, so a package
    // lost or restored while Ora stayed running is not stuck behind staleTime.
    void invalidateSkills(queryClient);
  }, [queryClient]);

  return (
    <>
      <AtomManager
        tPrefix="settings.skills"
        icon={IconSparkles}
        loadContent={(item) =>
          client.skill
            .get({ skillId: item.id })
            .then((response) => response.skill.content)
        }
        items={items}
        loading={skillsQuery.isPending}
        error={skillsQuery.error !== null}
        extraAction={
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              setRestoreName(null);
              setImportOpen(true);
            }}
          >
            <IconUpload />
            {t("settings.skills.import")}
          </Button>
        }
        presentation="grid"
        notice={
          <>
            {(unavailableLocalCount > 0 || unavailablePluginCount > 0) && (
              <Alert>
                <IconAlertTriangle />
                <AlertDescription>
                  {unavailableLocalCount > 0 && unavailablePluginCount > 0
                    ? t("settings.skills.unavailableMixedBanner", {
                        localCount: unavailableLocalCount,
                        pluginCount: unavailablePluginCount,
                      })
                    : unavailablePluginCount > 0
                      ? t("settings.skills.unavailablePluginBanner", {
                          count: unavailablePluginCount,
                        })
                      : t("settings.skills.unavailableBanner", {
                          count: unavailableLocalCount,
                        })}
                </AlertDescription>
              </Alert>
            )}
            {!storageRootReachable && (
              <Alert>
                <IconAlertTriangle />
                <AlertDescription>
                  {t("settings.skills.storageRootUnreachableBanner")}
                  {skillsQuery.isRefetchError && (
                    <Button
                      variant="outline"
                      size="sm"
                      className="mt-2 w-fit"
                      disabled={skillsQuery.isFetching}
                      onClick={() => void invalidateSkills(queryClient)}
                    >
                      {t("settings.skills.unknownAction")}
                    </Button>
                  )}
                </AlertDescription>
              </Alert>
            )}
            {unknownCount > 0 && (
              <Alert>
                <IconAlertTriangle />
                <AlertDescription>
                  {t("settings.skills.unknownBanner", {
                    count: unknownCount,
                  })}
                  {skillsQuery.isRefetchError && (
                    <Button
                      variant="outline"
                      size="sm"
                      className="mt-2 w-fit"
                      disabled={skillsQuery.isFetching}
                      onClick={() => void invalidateSkills(queryClient)}
                    >
                      {t("settings.skills.unknownAction")}
                    </Button>
                  )}
                </AlertDescription>
              </Alert>
            )}
          </>
        }
        isItemUnavailable={(item) =>
          "availability" in item && item.availability === "unavailable"
        }
        isItemUnknown={(item) =>
          "availability" in item && item.availability === "unknown"
        }
        onRetryUnknown={() => void invalidateSkills(queryClient)}
        isItemReadOnly={(item) =>
          "source" in item && item.source.kind === "plugin"
        }

        getItemSource={(item) => {
          if (!("source" in item)) return undefined;
          const origin = skillOriginDisplay(item.source, pluginSourceName);
          if (item.source.kind !== "plugin") return <OriginTag {...origin} />;
          const pluginId = item.source.pluginId;
          return (
            <OriginTag
              {...origin}
              action={{
                label: t("settings.skills.viewSourcePlugin"),
                onActivate: () => onOpenPlugin?.(pluginId),
              }}
            />
          );
        }}
        getItemActions={(item) => {
          if (!("source" in item) || item.source.kind !== "plugin") {
            return undefined;
          }
          const pluginId = item.source.pluginId;
          return (
            <DeletePluginSkillsButton
              onDelete={() => setPluginDeleteTarget(pluginId)}
            />
          );
        }}
        onActivateUnavailable={(item) => {
          if ("availability" in item) setRecoverTarget(item);
        }}
        onCreate={(name, description, content) =>
          createSkill.mutateAsync({ name, description, content })
        }
        onUpdate={(item, name, description, content) =>
          updateSkill
            .mutateAsync({ skill: item as Skill, name, description, content })
            .then(() => undefined)
        }
        onDelete={(item) =>
          deleteSkill.mutateAsync({ skillId: item.id }).then(() => undefined)
        }
      />
      <UnavailableSkillDialog
        target={recoverTarget}
        pluginSourceName={pluginSourceName}
        onOpenChange={(open) => !open && setRecoverTarget(null)}
        onDelete={(skill) => {
          setRecoverTarget(null);
          setDeleteTarget(skill);
        }}
        onRestore={() => {
          setRestoreName(recoverTarget?.name ?? null);
          setRecoverTarget(null);
          setImportOpen(true);
        }}
        onOpenPlugin={
          onOpenPlugin
            ? (pluginId) => {
                setRecoverTarget(null);
                onOpenPlugin(pluginId);
              }
            : undefined
        }
        onUninstallPlugin={(pluginId) => {
          setRecoverTarget(null);
          setPluginDeleteTarget(pluginId);
        }}
      />
      <DeleteAtomDialog
        tPrefix="settings.skills"
        target={deleteTarget}
        checkWorkflowImpact
        onOpenChange={(open) => !open && setDeleteTarget(null)}
        onDelete={(item) =>
          deleteSkill.mutateAsync({ skillId: item.id }).then(() => undefined)
        }
      />
      <DeletePluginSkillsDialog
        pluginId={pluginDeleteTarget}
        onOpenChange={(open) => !open && setPluginDeleteTarget(null)}
      />
      <SkillImportDialog
        open={importOpen}
        restoreName={restoreName}
        onClearRestore={() => setRestoreName(null)}
        onOpenChange={(open) => {
          setImportOpen(open);
          if (!open) setRestoreName(null);
        }}
        onCompleted={() => void invalidateSkills(queryClient)}
      />
    </>
  );
}

/** Offers package-wide removal, since a plugin's Skills cannot be deleted one by one. */
function DeletePluginSkillsButton({ onDelete }: { onDelete: () => void }) {
  const { t } = useTranslation();

  return (
    <Tooltip>
      <TooltipTrigger
        aria-label={t("settings.skills.deletePluginSkills")}
        className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-destructive outline-none transition-colors hover:bg-destructive/10 hover:text-destructive focus-visible:ring-2 focus-visible:ring-ring"
        onClick={(event) => {
          event.stopPropagation();
          onDelete();
        }}
      >
        <IconTrash className="size-3.5" />
      </TooltipTrigger>
      <TooltipContent>{t("settings.skills.deletePluginSkills")}</TooltipContent>
    </Tooltip>
  );
}

/** Confirms package removal because plugin-provided skills cannot be deleted independently. */
function DeletePluginSkillsDialog({
  pluginId,
  onOpenChange,
}: {
  pluginId: string | null;
  onOpenChange: (open: boolean) => void;
}) {
  const { t } = useTranslation();
  const showContractError = useContractErrorToast();
  const queryClient = useQueryClient();
  const mutations = usePluginMutations(pluginId ?? "");
  const uninstalling = mutations.uninstall.isPending;
  const conflictingOperation = usePluginOperationConflict(pluginId ?? "");
  const uninstallImpact = useWorkflowUninstallImpact(
    pluginId === null ? [] : [pluginId],
    pluginId !== null,
  );

  return (
    <AlertDialog open={pluginId !== null} onOpenChange={onOpenChange}>
      <RemovalDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("settings.skills.deletePluginTitle", {
              pluginId: pluginId ?? "",
            })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("settings.skills.deletePluginDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {/* Plugin-provided Skills cannot be deleted on their own, so the removal has to name
            the workflows that would lose the Skill before the user confirms it. */}
        <RemovalDialogBody>
          <WorkflowUninstallImpact state={uninstallImpact} />
        </RemovalDialogBody>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={uninstalling}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <Button
            variant="destructive"
            disabled={conflictingOperation || uninstallImpact.checking}
            onClick={() =>
              mutations.uninstall.mutate(
                { dataDisposition: "delete" },
                {
                  onError: (cause) =>
                    showContractError(
                      cause,
                      t("settings.plugins.uninstallFailed"),
                    ),
                  onSuccess: () => {
                    void invalidateSkills(queryClient);
                    onOpenChange(false);
                  },
                },
              )
            }
          >
            {uninstalling ? (
              <IconLoader2 className="animate-spin" />
            ) : (
              <IconTrash />
            )}
            {t("settings.skills.deletePluginConfirm")}
          </Button>
        </AlertDialogFooter>
      </RemovalDialogContent>
    </AlertDialog>
  );
}

/**
 * The list-and-editor surface shared by both panes. While creating or editing, the toolbar and
 * list are replaced entirely by {@link AtomEditor}; leaving the editor brings the list back.
 */
function AtomManager(config: AtomManagerConfig) {
  const {
    tPrefix,
    loadContent,
    items,
    loading,
    error,
    onCreate,
    onUpdate,
    onDelete,
    extraAction,
    notice,
    presentation = "list",
  } = config;
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  // `null` = list view; `{ item: null }` = creating; `{ item }` = editing that record.
  const [editing, setEditing] = useState<{ item: AtomRecord | null } | null>(
    null,
  );
  const [deleteTarget, setDeleteTarget] = useState<AtomRecord | null>(null);

  const needle = query.trim().toLowerCase();
  const navigation = useCatalogNavigation(needle);
  const [createdId, setCreatedId] = useState<string>();
  const contentRef = useCatalogScroll(needle, createdId);
  const visibleItems = useMemo(() => {
    const filtered = items.filter(
      (item) =>
        !needle ||
        item.name.toLowerCase().includes(needle) ||
        item.description.toLowerCase().includes(needle),
    );
    // Keep a newly saved item in view even when the refreshed catalog sorts it last.
    const index = createdId
      ? filtered.findIndex((item) => item.id === createdId)
      : -1;
    if (index > 0) filtered.unshift(...filtered.splice(index, 1));
    return filtered;
  }, [needle, items, createdId]);

  const save = async (name: string, description: string, content: string) => {
    if (editing?.item) await onUpdate(editing.item, name, description, content);
    else {
      const created = await onCreate(name, description, content);
      setCreatedId(created.id);
      setQuery("");
    }
    setEditing(null);
  };

  if (editing !== null) {
    return (
      <div className="space-y-5">
        <SettingsHeading title={t(`${tPrefix}.title`)} />
        <AtomEditor
          key={editing.item?.id ?? "new"}
          tPrefix={tPrefix}
          loadContent={loadContent}
          validatesSkill={tPrefix === "settings.skills"}
          item={editing.item}
          onCancel={() => setEditing(null)}
          onSave={save}
        />
      </div>
    );
  }

  return (
    <div ref={contentRef} className="space-y-3">
      <div className="flex items-center gap-2">
        <SettingsHeading title={t(`${tPrefix}.title`)} />
        {!loading && !error && (
          <span
            aria-live="polite"
            className="rounded-md bg-muted px-1.5 py-0.5 text-xs tabular-nums text-muted-foreground"
          >
            {visibleItems.length}
          </span>
        )}
      </div>

      {notice}

      <div className="sticky top-0 z-10 flex flex-wrap items-center gap-2 bg-popover py-2 sm:pr-4">
        <CatalogSearch
          wide
          label={t(`${tPrefix}.search`)}
          value={query}
          onChange={(text) => {
            setCreatedId(undefined);
            setQuery(text);
          }}
        />
        <CatalogToggle navigation={navigation()} count={visibleItems.length} />
        <div className="flex shrink-0 gap-2">
          {extraAction}
          <Button
            variant="outline"
            size="sm"
            onClick={() => setEditing({ item: null })}
          >
            <IconPlus />
            {t(`${tPrefix}.new`)}
          </Button>
        </div>
      </div>

      <Catalog
        hideHeader
        navigation={navigation()}
        items={visibleItems}
        label={t(`${tPrefix}.sectionLabel`)}
      >
        {(visible) => (
          <div
            role="list"
            aria-label={t(`${tPrefix}.sectionLabel`)}
            className={cn(
              presentation === "list" &&
                "overflow-hidden rounded-lg border border-border",
              presentation === "grid" &&
                "grid grid-cols-[repeat(auto-fill,minmax(min(100%,18rem),1fr))] gap-3",
            )}
          >
            {loading && (
              <p
                className={cn(
                  "px-4 py-10 text-center text-sm text-muted-foreground",
                  presentation === "grid" &&
                    "col-span-full rounded-lg border border-border",
                )}
              >
                {t(`${tPrefix}.loading`)}
              </p>
            )}
            {!loading && error && (
              <p
                className={cn(
                  "px-4 py-10 text-center text-sm text-muted-foreground",
                  presentation === "grid" &&
                    "col-span-full rounded-lg border border-border",
                )}
              >
                {t(`${tPrefix}.loadError`)}
              </p>
            )}
            {!loading && !error && visibleItems.length === 0 && (
              <p
                className={cn(
                  "px-4 py-10 text-center text-sm text-muted-foreground",
                  presentation === "grid" &&
                    "col-span-full rounded-lg border border-border",
                )}
              >
                {needle
                  ? t("settings.catalog.noResults")
                  : t(`${tPrefix}.empty`)}
              </p>
            )}
            {!loading &&
              !error &&
              visible.map((item) => (
                <AtomRow
                  key={item.id}
                  item={item}
                  config={config}
                  createdId={createdId}
                  setEditing={setEditing}
                  setDeleteTarget={setDeleteTarget}
                />
              ))}
          </div>
        )}
      </Catalog>

      <DeleteAtomDialog
        tPrefix={tPrefix}
        target={deleteTarget}
        checkWorkflowImpact={tPrefix === "settings.skills"}
        onOpenChange={(open) => !open && setDeleteTarget(null)}
        onDelete={onDelete}
      />
    </div>
  );
}

// Extending the visible range should mount only the new rows and their tooltips.
const AtomRow = memo(function AtomRow({
  item,
  config,
  createdId,
  setEditing,
  setDeleteTarget,
}: {
  item: AtomRecord;
  config: AtomManagerConfig;
  createdId: string | undefined;
  setEditing: (editing: { item: AtomRecord }) => void;
  setDeleteTarget: (item: AtomRecord) => void;
}) {
  const { t } = useTranslation();
  const {
    tPrefix,
    icon,
    isItemUnavailable,
    isItemReadOnly,
    getItemSource,
    getItemActions,
    onActivateUnavailable,
    isItemUnknown,
    onRetryUnknown,
    presentation = "list",
  } = config;

  const Icon = icon;
  const unavailable = isItemUnavailable?.(item) === true;
  const unknown = isItemUnknown?.(item) === true;
  const readOnly = isItemReadOnly?.(item) === true;

  const itemSource = getItemSource?.(item);
  return (
    <div
      role="listitem"
      className={cn(
        "group/atom grid grid-cols-[minmax(0,1fr)_auto] gap-2 px-3 py-2 transition-colors hover:bg-muted/40 focus-within:bg-muted/40",
        presentation === "list"
          ? "min-h-16 items-center border-b border-border last:border-b-0"
          : "items-start rounded-xl border bg-background p-3 hover:border-foreground/20",
        unavailable || unknown
          ? "cursor-pointer border-amber-300/80 dark:border-amber-700/80"
          : "border-border",
      )}
      onClick={() => unavailable && onActivateUnavailable?.(item)}
    >
      <div className="flex min-w-0 items-start gap-3">
        <div className="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-md border border-border bg-muted/40 text-muted-foreground">
          <Icon className="size-4" />
        </div>
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            <OverflowText text={item.name} className="text-sm font-medium" />
            {createdId === item.id && (
              <Badge variant="secondary">{t("settings.catalog.created")}</Badge>
            )}
            {unavailable && (
              <Badge
                variant="outline"
                className="border-amber-300 text-amber-800 dark:border-amber-700 dark:text-amber-300"
              >
                {t(`${tPrefix}.unavailable`)}
              </Badge>
            )}
            {unknown && (
              <Badge
                variant="outline"
                className="border-amber-300 text-amber-800 dark:border-amber-700 dark:text-amber-300"
              >
                {t(`${tPrefix}.unknown`)}
              </Badge>
            )}
          </div>
          {itemSource !== undefined && (
            <div className="mt-1 flex min-w-0">{itemSource}</div>
          )}
          <p
            className={cn(
              "mt-0.5 text-xs leading-5 text-muted-foreground",
              presentation === "grid" ? "line-clamp-3" : "line-clamp-2",
            )}
          >
            {item.description}
          </p>
        </div>
      </div>
      <div
        className={cn(
          "flex items-start justify-end gap-1 transition-opacity",
          !unavailable &&
            !unknown &&
            !readOnly &&
            "opacity-70 group-hover/atom:opacity-100 group-focus-within/atom:opacity-100",
        )}
      >
        {unavailable && !unknown && (
          <Button
            variant="ghost"
            size="icon-sm"
            className="text-muted-foreground"
            aria-label={t(`${tPrefix}.unavailableAction`)}
            onClick={(event) => {
              event.stopPropagation();
              onActivateUnavailable?.(item);
            }}
          >
            <IconAlertTriangle />
          </Button>
        )}
        {getItemActions?.(item)}
        {unknown && (
          <Button
            variant="ghost"
            size="icon-sm"
            className="text-muted-foreground"
            aria-label={t(`${tPrefix}.unknownAction`)}
            onClick={(event) => {
              event.stopPropagation();
              onRetryUnknown?.(item);
            }}
          >
            <IconRefresh />
          </Button>
        )}
        {!readOnly && (
          <>
            {!unknown && !unavailable && (
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground"
                aria-label={t("common.edit")}
                onClick={(event) => {
                  event.stopPropagation();
                  setEditing({ item });
                }}
              >
                <IconPencil />
              </Button>
            )}
            <Button
              variant="ghost"
              size="icon-sm"
              className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive focus-visible:text-destructive"
              aria-label={t("common.delete")}
              onClick={(event) => {
                event.stopPropagation();
                setDeleteTarget(item);
              }}
            >
              <IconTrash />
            </Button>
          </>
        )}
      </div>
    </div>
  );
});

/** Borderless field styling so name and description read as inline text inside the card. */
const INLINE_FIELD =
  "border-transparent bg-transparent px-0 shadow-none focus-visible:border-transparent focus-visible:ring-0 dark:bg-transparent";

/** The full-surface create/edit form for metadata and Markdown body. */
function AtomEditor({
  tPrefix,
  loadContent,
  validatesSkill,
  item,
  onCancel,
  onSave,
}: {
  tPrefix: string;
  loadContent: (item: AtomRecord) => Promise<string>;
  validatesSkill: boolean;
  item: AtomRecord | null;
  onCancel: () => void;
  onSave: (name: string, description: string, content: string) => Promise<void>;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState(() => item?.name ?? "");
  const [description, setDescription] = useState(() => item?.description ?? "");
  const [content, setContent] = useState<string | null>(() =>
    item ? null : "",
  );
  const [contentError, setContentError] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (item === null) return undefined;
    let active = true;
    void loadContent(item)
      .then((nextContent) => {
        if (active) setContent(nextContent);
      })
      .catch(() => {
        if (active) setContentError(true);
      });
    return () => {
      active = false;
    };
  }, [item, loadContent]);

  const normalizedName = name.trim();
  const normalizedDescription = description.trim();
  const nameIsValid = !validatesSkill || SKILL_NAME.test(normalizedName);
  const descriptionIsValid =
    !validatesSkill ||
    (normalizedDescription.length > 0 &&
      new TextEncoder().encode(normalizedDescription).length <= 4096);
  const contentReady = content !== null && !contentError;

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (
      !normalizedName ||
      !normalizedDescription ||
      !nameIsValid ||
      !descriptionIsValid ||
      !contentReady ||
      saving
    )
      return;
    setSaving(true);
    setError(null);
    try {
      await onSave(normalizedName, normalizedDescription, content);
    } catch (cause) {
      setError(localizeContractError(cause, t));
      setSaving(false);
    }
  };

  return (
    <form onSubmit={(event) => void submit(event)} className="space-y-5">
      <div className="flex items-center justify-between">
        <h3 className="text-sm font-medium">
          {item ? t(`${tPrefix}.editTitle`) : t(`${tPrefix}.createTitle`)}
        </h3>
        <div className="flex items-center gap-2">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={saving}
            onClick={onCancel}
          >
            {t("common.cancel")}
          </Button>
          <Button
            type="submit"
            variant="secondary"
            size="sm"
            disabled={
              saving ||
              !normalizedName ||
              !normalizedDescription ||
              !nameIsValid ||
              !descriptionIsValid ||
              !contentReady
            }
          >
            {saving ? t("common.saving") : t("common.save")}
          </Button>
        </div>
      </div>

      <div className="rounded-xl border border-border bg-muted/20 p-5">
        <div className="divide-y divide-border/60">
          <div className="grid grid-cols-[72px_minmax(0,1fr)] items-center gap-4 pb-3">
            <Label htmlFor="atom-name" className="text-muted-foreground">
              {t(`${tPrefix}.nameLabel`)}
            </Label>
            <Input
              id="atom-name"
              value={name}
              onChange={(event) => setName(event.target.value)}
              placeholder={t(`${tPrefix}.namePlaceholder`)}
              autoFocus
              className={INLINE_FIELD}
            />
          </div>
          {validatesSkill && !nameIsValid && (
            <p className="pb-3 text-xs text-destructive">
              {t("settings.skills.nameInvalid")}
            </p>
          )}
          <div className="grid grid-cols-[72px_minmax(0,1fr)] items-start gap-4 pt-3">
            <Label
              htmlFor="atom-description"
              className="pt-1.5 text-muted-foreground"
            >
              {t(`${tPrefix}.descriptionLabel`)}
            </Label>
            <Textarea
              id="atom-description"
              value={description}
              onChange={(event) => setDescription(event.target.value)}
              placeholder={t(`${tPrefix}.descriptionPlaceholder`)}
              className={cn(INLINE_FIELD, "min-h-9 resize-none py-1.5")}
            />
          </div>
          {validatesSkill && !descriptionIsValid && (
            <p className="pt-2 text-xs text-destructive">
              {t("settings.skills.descriptionInvalid")}
            </p>
          )}
        </div>
      </div>

      <div className="space-y-1.5">
        <Label htmlFor="atom-content" className="px-1 text-muted-foreground">
          {t(`${tPrefix}.contentLabel`)}
        </Label>
        <Textarea
          id="atom-content"
          value={content ?? ""}
          onChange={(event) => setContent(event.target.value)}
          disabled={!contentReady}
          placeholder={
            content === null ? t(`${tPrefix}.contentLoading`) : undefined
          }
          className="min-h-56 resize-y font-mono text-sm"
        />
        <p className="px-1 text-[11px] leading-4 text-muted-foreground">
          {t(`${tPrefix}.contentHint`)}
        </p>
        {contentError && (
          <p className="px-1 text-xs text-destructive">
            {t(`${tPrefix}.contentLoadError`)}
          </p>
        )}
      </div>

      {error && <p className="text-xs text-destructive">{error}</p>}
    </form>
  );
}

interface AgentImportPreview {
  fileName: string;
  content: string;
  candidate: AgentImportCandidate;
}

/** Imports one local Agent Markdown file through preview and frozen conflict decisions. */
function AgentImportDialog({
  open,
  onOpenChange,
  onCompleted,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCompleted: () => void;
}) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const input = useRef<HTMLInputElement>(null);
  const [preview, setPreview] = useState<AgentImportPreview | null>(null);
  const [decision, setDecision] = useState<AgentImportDecision | null>(null);
  const [preparing, setPreparing] = useState(false);
  const [committing, setCommitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const reset = () => {
    setPreview(null);
    setDecision(null);
    setError(null);
  };

  const close = () => {
    if (preparing || committing) return;
    reset();
    onOpenChange(false);
  };

  const prepare = async (file: File) => {
    if (!file.name.toLowerCase().endsWith(".md")) {
      setError(t("settings.roles.importInvalidFile"));
      return;
    }
    setPreparing(true);
    setError(null);
    try {
      const content = await file.text();
      const response = await client.agentImport.prepare({ content });
      setPreview({
        fileName: file.name,
        content,
        candidate: response.candidate,
      });
      setDecision(null);
    } catch (cause) {
      setError(localizeContractError(cause, t));
    } finally {
      setPreparing(false);
    }
  };

  const commit = async () => {
    if (
      preview === null ||
      (preview.candidate.status === "conflict" && decision === null)
    )
      return;
    setCommitting(true);
    setError(null);
    try {
      const existing = preview.candidate.existingAgent;
      const response = await client.agentImport.commit({
        content: preview.content,
        decision: preview.candidate.status === "conflict" ? decision : null,
        expectedAgentId: existing?.agentId ?? null,
        expectedUpdatedAt: existing?.updatedAt ?? null,
      });
      if (response.status === "stale_conflict") {
        const refreshed = await client.agentImport.prepare({
          content: preview.content,
        });
        setPreview((current) =>
          current === null
            ? current
            : { ...current, candidate: refreshed.candidate },
        );
        setDecision(null);
        setError(t("settings.roles.importStale"));
        return;
      }
      onCompleted();
      reset();
      onOpenChange(false);
    } catch (cause) {
      setError(localizeContractError(cause, t));
    } finally {
      setCommitting(false);
    }
  };

  const conflict = preview?.candidate.status === "conflict";
  const canCommit =
    preview !== null && (!conflict || decision !== null) && !committing;

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => nextOpen || close()}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("settings.roles.importTitle")}</DialogTitle>
          <DialogDescription>
            {t("settings.roles.importDescription")}
          </DialogDescription>
        </DialogHeader>
        <input
          ref={input}
          className="hidden"
          type="file"
          accept=".md,text/markdown"
          onChange={(event) => {
            const file = event.currentTarget.files?.item(0);
            if (file) void prepare(file);
            event.currentTarget.value = "";
          }}
        />
        {preview === null ? (
          <Button
            variant="outline"
            disabled={preparing}
            onClick={() => input.current?.click()}
          >
            <IconUpload />
            {preparing
              ? t("settings.roles.importPreparing")
              : t("settings.roles.importChoose")}
          </Button>
        ) : (
          <div className="space-y-3 rounded-lg border border-border p-4">
            <div>
              <p className="text-sm font-medium">{preview.candidate.name}</p>
              <p className="text-xs text-muted-foreground">
                {preview.fileName}
              </p>
            </div>
            <p className="text-sm text-muted-foreground">
              {preview.candidate.description}
            </p>
            {conflict && (
              <div className="space-y-2">
                <p className="text-xs text-muted-foreground">
                  {t("settings.roles.importExisting", {
                    description: preview.candidate.existingAgent?.description,
                  })}
                </p>
                <div className="flex gap-2">
                  <Button
                    size="sm"
                    variant={decision === "skip" ? "secondary" : "outline"}
                    onClick={() => setDecision("skip")}
                  >
                    {t("settings.roles.importSkip")}
                  </Button>
                  <Button
                    size="sm"
                    variant={decision === "overwrite" ? "secondary" : "outline"}
                    onClick={() => setDecision("overwrite")}
                  >
                    {t("settings.roles.importOverwrite")}
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}
        {error && <p className="text-sm text-destructive">{error}</p>}
        <DialogFooter>
          {preview !== null && (
            <Button variant="outline" disabled={committing} onClick={reset}>
              {t("settings.roles.importChooseAnother")}
            </Button>
          )}
          <Button
            variant="ghost"
            disabled={preparing || committing}
            onClick={close}
          >
            {t("common.cancel")}
          </Button>
          {preview !== null && (
            <Button disabled={!canCommit} onClick={() => void commit()}>
              {committing
                ? t("settings.roles.importCommitting")
                : t("settings.roles.importCommit")}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

const SKILL_NAME = /^[A-Za-z0-9._-]+$/;

/** One choice between conflict decisions; the chosen one is filled so it stands out in a long list. */
function ImportDecisionButton({
  selected,
  onSelect,
  children,
}: {
  selected: boolean;
  onSelect: () => void;
  children: ReactNode;
}) {
  return (
    <Button
      size="sm"
      variant={selected ? "default" : "outline"}
      aria-pressed={selected}
      onClick={onSelect}
    >
      {children}
    </Button>
  );
}

/** Guides one source through preparation, conflict decisions, and background import progress. */
export function SkillImportDialog({
  open,
  onOpenChange,
  onCompleted,
  initialSession = null,
  restoreName = null,
  onClearRestore,
  onSessionEnded,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCompleted: () => void;
  initialSession?: SkillImportSession | null;
  /** When restoring an unavailable skill, the catalog name the uploaded package should declare. */
  restoreName?: string | null;
  /** Drops the restore-name constraint after success or when the user starts a generic import. */
  onClearRestore?: () => void;
  /**
   * Runs when the user dismisses the reviewed session without closing the dialog
   * (re-choosing another source, or continuing with the next import), for callers
   * whose dialog should close so the import origin (e.g. a plugin marketplace)
   * can come back up. Without it the dialog stays open on the source chooser.
   */
  onSessionEnded?: () => void;
}) {
  const { t } = useTranslation();
  const platform = usePlatform();
  const client = useContractsClient();
  const pluginSourceName = usePluginSourceName();
  const [session, setSession] = useState<SkillImportSession | null>(
    () => initialSession,
  );
  const [decisions, setDecisions] = useState<
    Record<string, SkillImportDecision>
  >({});
  const [preparing, setPreparing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const conflictCandidates =
    session?.candidates.filter(
      (candidate) => candidate.status === "conflict",
    ) ?? [];
  const pluginCandidates =
    session?.candidates.filter(
      (candidate) => candidate.status === "plugin_conflict",
    ) ?? [];
  const knownSkills = useSkills(
    open && session?.status === "prepared" && pluginCandidates.length > 0,
  );
  const pluginDecision = (id: string): SkillImportDecision =>
    decisions[id] ?? "skip";
  const renameNames = pluginCandidates.flatMap((candidate) => {
    const decision = pluginDecision(candidate.candidateId);
    return typeof decision === "object" ? [decision.rename.newName] : [];
  });
  const invalidRename = (name: string) =>
    !/^[a-zA-Z0-9_-][a-zA-Z0-9._-]{0,254}$/.test(name) ||
    session?.candidates.some(
      (candidate) =>
        candidate.status !== "invalid" &&
        candidate.name.toLowerCase() === name.toLowerCase(),
    ) ||
    knownSkills.data?.some(
      (skill) => skill.name.toLowerCase() === name.toLowerCase(),
    ) ||
    renameNames.filter((other) => other.toLowerCase() === name.toLowerCase())
      .length > 1;
  const hasInvalidRenames = renameNames.some(invalidRename);
  const decidedConflictCount = conflictCandidates.filter(
    (candidate) => decisions[candidate.candidateId] !== undefined,
  ).length;
  const needsDecisions = decidedConflictCount < conflictCandidates.length;
  const conflictProgressText = t(
    needsDecisions
      ? "settings.skills.importConflictProgress"
      : "settings.skills.importConflictsResolved",
    { resolved: decidedConflictCount, total: conflictCandidates.length },
  );
  const isCommitting = session?.status === "committing";
  const isPrepared = session?.status === "prepared";
  const isCompleted = session?.status === "completed";
  const failedResultCount =
    session?.progress.results.filter(
      (result) => localizeSkillImportResultReason(result, t) !== null,
    ).length ?? 0;
  const restoreCandidate =
    restoreName === null || session === null
      ? undefined
      : session.candidates.find(
          (candidate) =>
            candidate.name.toLowerCase() === restoreName.toLowerCase(),
        );
  const restoreMissing = restoreName !== null && restoreCandidate === undefined;
  const restoreBlocked =
    restoreMissing ||
    restoreCandidate?.status === "invalid" ||
    restoreCandidate?.status === "unreadable";

  useEffect(() => {
    if (!open || session?.status !== "committing") return undefined;

    const refresh = () =>
      client.skillImport
        .get({ sessionId: session.sessionId })
        .then((response) => {
          setSession(response.session);
          if (response.session.status === "completed") onCompleted();
        })
        .catch((cause: unknown) => setError(localizeContractError(cause, t)));
    const timer = window.setInterval(refresh, 3_000);
    void refresh();
    return () => window.clearInterval(timer);
  }, [client, onCompleted, open, session?.sessionId, session?.status, t]);

  useEffect(() => {
    if (restoreName === null || session?.status !== "completed") return;
    const restored = session.progress.results.some(
      (result) =>
        result.name.toLowerCase() === restoreName.toLowerCase() &&
        (result.status === "imported" || result.status === "overwritten"),
    );
    if (restored) onClearRestore?.();
  }, [onClearRestore, restoreName, session]);

  const clearSession = () => {
    setSession(null);
    setDecisions({});
    setError(null);
  };

  const close = () => {
    if (isCommitting) return;
    if (session?.status === "prepared") {
      void client.skillImport.cancel({ sessionId: session.sessionId });
    }
    clearSession();
    onOpenChange(false);
  };

  /** Keeps a restore-name constraint so the user can pick a different package for the same skill. */
  const chooseAnother = () => {
    if (session?.status === "prepared") {
      void client.skillImport.cancel({ sessionId: session.sessionId });
    }
    clearSession();
    onSessionEnded?.();
  };

  /** Starts a fresh generic import after the current session is finished. */
  const importAnother = () => {
    clearSession();
    onClearRestore?.();
    onSessionEnded?.();
  };

  const chooseSource = async (kind: "folder" | "archive") => {
    setPreparing(true);
    setError(null);
    try {
      const path = await platform.selectPath({
        kind: kind === "folder" ? "directory" : "file",
      });
      if (path === null) return;
      const response = await client.skillImport.prepare({
        source:
          kind === "folder" ? { kind, path } : { kind, path, fileName: path },
      });
      setSession(response.session);
    } catch (cause) {
      setError(localizeContractError(cause, t));
    } finally {
      setPreparing(false);
    }
  };

  /** Reads the actual choices, so deciding every conflict by hand also counts as the bulk choice. */
  const allConflictsDecidedAs = (decision: SkillImportDecision) =>
    conflictCandidates.every(
      (candidate) => decisions[candidate.candidateId] === decision,
    );

  /** Gives every local name conflict the same decision; each one stays individually editable. */
  const decideAllConflicts = (decision: SkillImportDecision) => {
    setDecisions((current) => ({
      ...current,
      ...Object.fromEntries(
        conflictCandidates.map((candidate) => [
          candidate.candidateId,
          decision,
        ]),
      ),
    }));
  };

  const commit = async () => {
    if (
      session === null ||
      needsDecisions ||
      restoreBlocked ||
      hasInvalidRenames
    )
      return;
    const frozenDecisions: Array<SkillImportConflictDecision> = [
      ...conflictCandidates.map((candidate) => ({
        candidateId: candidate.candidateId,
        decision: decisions[candidate.candidateId],
      })),
      ...pluginCandidates.map((candidate) => ({
        candidateId: candidate.candidateId,
        decision: pluginDecision(candidate.candidateId),
      })),
    ];
    setError(null);
    try {
      const response = await client.skillImport.commit({
        sessionId: session.sessionId,
        decisions: frozenDecisions,
      });
      setSession((current) =>
        current === null
          ? current
          : {
              ...current,
              status: response.status,
              progress: response.progress,
            },
      );
    } catch (cause) {
      setError(localizeContractError(cause, t));
    }
  };

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => nextOpen || close()}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{t("settings.skills.importTitle")}</DialogTitle>
          <DialogDescription>
            {restoreName
              ? t("settings.skills.importRestoreHint", { name: restoreName })
              : t("settings.skills.importDescription")}
          </DialogDescription>
        </DialogHeader>
        {session === null && (
          <div className="grid gap-3 sm:grid-cols-2">
            <Button
              variant="secondary"
              disabled={preparing}
              onClick={() => void chooseSource("folder")}
            >
              {preparing
                ? t("settings.skills.importing")
                : t("settings.skills.importFolder")}
            </Button>
            <Button
              variant="secondary"
              disabled={preparing}
              onClick={() => void chooseSource("archive")}
            >
              {preparing
                ? t("settings.skills.importing")
                : t("settings.skills.importArchive")}
            </Button>
          </div>
        )}
        {session !== null && (
          <div className="min-w-0 space-y-3">
            {isPrepared && (
              <p className="text-sm text-muted-foreground">
                {t("settings.skills.importDiscovered", {
                  count: session.candidates.length,
                })}
              </p>
            )}
            {isCommitting && (
              <p className="text-sm font-medium">
                {session.progress.total === 0
                  ? t("settings.skills.importNoImportableCandidates")
                  : t("settings.skills.importProgress", {
                      processed: session.progress.processed,
                      total: session.progress.total,
                    })}
              </p>
            )}
            {restoreMissing && (
              <p className="text-sm text-destructive">
                {t("settings.skills.importRestoreMissing", {
                  name: restoreName ?? "",
                })}
              </p>
            )}
            {isPrepared && conflictCandidates.length > 1 && (
              <div className="space-y-2">
                <div className="flex items-center gap-2 text-xs">
                  <span
                    role="status"
                    className="mr-auto flex min-w-0 items-center gap-1 tabular-nums"
                  >
                    {!needsDecisions && (
                      <IconCheck className="size-3.5 shrink-0 text-emerald-600" />
                    )}
                    {conflictProgressText}
                  </span>
                  <ImportDecisionButton
                    selected={allConflictsDecidedAs("skip")}
                    onSelect={() => decideAllConflicts("skip")}
                  >
                    {t("settings.skills.importSkipAll")}
                  </ImportDecisionButton>
                  <ImportDecisionButton
                    selected={allConflictsDecidedAs("overwrite")}
                    onSelect={() => decideAllConflicts("overwrite")}
                  >
                    {t("settings.skills.importOverwriteAll")}
                  </ImportDecisionButton>
                </div>
                <Progress
                  aria-label={conflictProgressText}
                  value={decidedConflictCount}
                  max={conflictCandidates.length}
                  getAriaValueText={() =>
                    `${decidedConflictCount} / ${conflictCandidates.length}`
                  }
                />
              </div>
            )}
            <div className="max-h-72 space-y-2 overflow-y-auto rounded-md border p-3">
              {[
                ...session.candidates.filter(
                  (candidate) => candidate.status !== "plugin_conflict",
                ),
                ...pluginCandidates,
              ].map((candidate) => {
                const result = session.progress.results.find(
                  (entry) => entry.candidateId === candidate.candidateId,
                );
                // After commit starts, preview statuses like "ready" would contradict live results.
                const status =
                  result?.status ??
                  (isPrepared ? candidate.status : "committing");
                const previewFailure =
                  candidate.status === "invalid" ||
                  candidate.status === "unreadable";
                const reason =
                  result !== undefined
                    ? localizeSkillImportResultReason(result, t)
                    : previewFailure
                      ? localizeSkillImportReason(candidate.errorCode, t)
                      : null;
                const offersDecision =
                  isPrepared && candidate.status === "conflict";
                const offersPluginDecision =
                  isPrepared && candidate.status === "plugin_conflict";
                const pluginChoice = pluginDecision(candidate.candidateId);
                const matchingPlugins = candidate.pluginMatches
                  .filter((plugin) => plugin.contentMatches)
                  .map((plugin) => pluginSourceName(plugin.pluginId));
                const firstPlugin = candidate === pluginCandidates[0];
                return (
                  <div
                    key={candidate.candidateId}
                    className="space-y-1 border-b pb-2 last:border-0 last:pb-0"
                  >
                    {firstPlugin && isPrepared && (
                      <div className="flex flex-wrap items-center gap-2 border-t pt-2">
                        <span className="mr-auto text-sm font-medium">
                          {t("settings.skills.importPluginSection")}
                        </span>
                        {pluginCandidates.length > 1 &&
                          (["skip", "import_local"] as const).map(
                            (decision) => (
                              <ImportDecisionButton
                                key={decision}
                                selected={pluginCandidates.every(
                                  (item) =>
                                    pluginDecision(item.candidateId) ===
                                    decision,
                                )}
                                onSelect={() =>
                                  setDecisions((current) => ({
                                    ...current,
                                    ...Object.fromEntries(
                                      pluginCandidates.map((item) => [
                                        item.candidateId,
                                        decision,
                                      ]),
                                    ),
                                  }))
                                }
                              >
                                {t(
                                  decision === "skip"
                                    ? "settings.skills.importPluginSkipAll"
                                    : "settings.skills.importPluginLocalAll",
                                )}
                              </ImportDecisionButton>
                            ),
                          )}
                      </div>
                    )}
                    <div className="flex items-center justify-between gap-3">
                      <OverflowText
                        keyboardReachable
                        text={
                          result?.name || candidate.name || candidate.sourcePath
                        }
                        className="font-medium"
                      />
                      <span
                        className={cn(
                          "shrink-0 text-xs",
                          reason !== null || previewFailure
                            ? "text-destructive"
                            : "text-muted-foreground",
                        )}
                      >
                        {localizeSkillImportStatus(status, t)}
                      </span>
                    </div>
                    <div className="flex items-center gap-2 text-xs">
                      <div className="min-w-0 flex-1 space-y-0.5">
                        <OverflowText
                          keyboardReachable
                          text={`${candidate.sourcePath} · ${candidate.fileCount} ${t("settings.skills.importFiles")}`}
                          className="text-muted-foreground"
                        />
                        {offersDecision && (
                          <OverflowText
                            keyboardReachable
                            text={t("settings.skills.importExisting", {
                              description: candidate.existingSkill?.description,
                            })}
                          />
                        )}
                      </div>
                      {offersDecision && (
                        <>
                          <ImportDecisionButton
                            selected={
                              decisions[candidate.candidateId] === "skip"
                            }
                            onSelect={() =>
                              setDecisions((current) => ({
                                ...current,
                                [candidate.candidateId]: "skip",
                              }))
                            }
                          >
                            {t("settings.skills.importSkip")}
                          </ImportDecisionButton>
                          <ImportDecisionButton
                            selected={
                              decisions[candidate.candidateId] === "overwrite"
                            }
                            onSelect={() =>
                              setDecisions((current) => ({
                                ...current,
                                [candidate.candidateId]: "overwrite",
                              }))
                            }
                          >
                            {t("settings.skills.importOverwrite")}
                          </ImportDecisionButton>
                        </>
                      )}
                    </div>
                    {isPrepared && candidate.pluginMatches.length > 0 && (
                      <p className="text-xs text-muted-foreground">
                        {offersDecision || candidate.status === "unreadable"
                          ? t("settings.skills.importAlsoPlugin", {
                              plugins: candidate.pluginMatches
                                .map((plugin) =>
                                  pluginSourceName(plugin.pluginId),
                                )
                                .join("、"),
                            })
                          : matchingPlugins.length > 0
                            ? t("settings.skills.importPluginSame", {
                                plugins: matchingPlugins.join("、"),
                              })
                            : t("settings.skills.importPluginDifferent", {
                                plugins: candidate.pluginMatches
                                  .map((plugin) =>
                                    pluginSourceName(plugin.pluginId),
                                  )
                                  .join("、"),
                              })}
                      </p>
                    )}
                    {offersPluginDecision && (
                      <div className="space-y-1.5">
                        <div className="flex flex-wrap gap-1">
                          {(["skip", "import_local", "rename"] as const).map(
                            (choice) => (
                              <ImportDecisionButton
                                key={choice}
                                selected={
                                  choice === "rename"
                                    ? typeof pluginChoice === "object"
                                    : pluginChoice === choice
                                }
                                onSelect={() =>
                                  setDecisions((current) => ({
                                    ...current,
                                    [candidate.candidateId]:
                                      choice === "rename"
                                        ? {
                                            rename: {
                                              newName:
                                                typeof pluginChoice === "object"
                                                  ? pluginChoice.rename.newName
                                                  : "",
                                            },
                                          }
                                        : choice,
                                  }))
                                }
                              >
                                {t(
                                  choice === "skip"
                                    ? "settings.skills.importPluginSkip"
                                    : choice === "import_local"
                                      ? "settings.skills.importPluginLocal"
                                      : "settings.skills.importPluginRename",
                                )}
                              </ImportDecisionButton>
                            ),
                          )}
                        </div>
                        {pluginChoice === "import_local" && (
                          <p className="text-xs text-muted-foreground">
                            {t("settings.skills.importPluginLocalHint")}
                          </p>
                        )}
                        {typeof pluginChoice === "object" && (
                          <>
                            <Input
                              aria-label={t(
                                "settings.skills.importPluginNewName",
                                { name: candidate.name },
                              )}
                              value={pluginChoice.rename.newName}
                              aria-invalid={invalidRename(
                                pluginChoice.rename.newName,
                              )}
                              onChange={(event) =>
                                setDecisions((current) => ({
                                  ...current,
                                  [candidate.candidateId]: {
                                    rename: { newName: event.target.value },
                                  },
                                }))
                              }
                            />
                            <p className="text-xs text-muted-foreground">
                              {t("settings.skills.importPluginRenameHint")}
                            </p>
                            {invalidRename(pluginChoice.rename.newName) && (
                              <p className="text-xs text-destructive">
                                {t("settings.skills.importPluginNameInvalid")}
                              </p>
                            )}
                          </>
                        )}
                      </div>
                    )}
                    {reason !== null && (
                      <p className="text-xs text-destructive">{reason}</p>
                    )}
                  </div>
                );
              })}
            </div>
            {isCompleted && (
              <p
                className={
                  failedResultCount > 0
                    ? "text-sm text-destructive"
                    : "text-sm text-muted-foreground"
                }
              >
                {failedResultCount > 0
                  ? t("settings.skills.importCompletedWithFailures", {
                      count: failedResultCount,
                    })
                  : t("settings.skills.importCompleted")}
              </p>
            )}
          </div>
        )}
        {error && <p className="text-sm text-destructive">{error}</p>}
        <DialogFooter>
          {isPrepared && (
            <Button variant="outline" onClick={chooseAnother}>
              {t("settings.skills.importChooseAnother")}
            </Button>
          )}
          {isCompleted && (
            <Button variant="secondary" onClick={importAnother}>
              {t("settings.skills.importAnother")}
            </Button>
          )}
          <Button variant="ghost" disabled={isCommitting} onClick={close}>
            {t("common.cancel")}
          </Button>
          {isCommitting && (
            <Button disabled>{t("settings.skills.importing")}</Button>
          )}
          {isPrepared && (
            <Button
              disabled={needsDecisions || restoreBlocked || hasInvalidRenames}
              onClick={() => void commit()}
            >
              {t("settings.skills.importCommit")}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Offers source-appropriate recovery when a previously visible skill lost its package. */
function UnavailableSkillDialog({
  target,
  pluginSourceName,
  onOpenChange,
  onDelete,
  onRestore,
  onOpenPlugin,
  onUninstallPlugin,
}: {
  target: Skill | null;
  pluginSourceName: (pluginId: string) => string;
  onOpenChange: (open: boolean) => void;
  onDelete: (target: Skill) => void;
  onRestore: () => void;
  onOpenPlugin?: (pluginId: string) => void;
  onUninstallPlugin: (pluginId: string) => void;
}) {
  const { t } = useTranslation();
  const pluginId =
    target?.source.kind === "plugin" ? target.source.pluginId : null;

  return (
    <Dialog open={target !== null} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>
            {t("settings.skills.unavailableTitle", {
              name: target?.name ?? "",
            })}
          </DialogTitle>
          <DialogDescription>
            {pluginId !== null
              ? t("settings.skills.unavailablePluginDescription", {
                  plugin: pluginSourceName(pluginId),
                })
              : t("settings.skills.unavailableDescription")}
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            {t("common.cancel")}
          </Button>
          {pluginId !== null ? (
            <>
              <Button
                variant="destructive"
                onClick={() => onUninstallPlugin(pluginId)}
              >
                <IconTrash />
                {t("settings.skills.unavailablePluginUninstall")}
              </Button>
              {onOpenPlugin && (
                <Button onClick={() => onOpenPlugin(pluginId)}>
                  {t("settings.skills.unavailablePluginOpen")}
                </Button>
              )}
            </>
          ) : (
            <>
              <Button
                variant="destructive"
                onClick={() => target && onDelete(target)}
              >
                <IconTrash />
                {t("common.delete")}
              </Button>
              <Button onClick={onRestore}>
                <IconUpload />
                {t("settings.skills.unavailableRestore")}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Confirms destructive removal before it touches shared state. */
function DeleteAtomDialog({
  tPrefix,
  target,
  onOpenChange,
  onDelete,
  checkWorkflowImpact = false,
}: {
  tPrefix: string;
  target: AtomRecord | null;
  onOpenChange: (open: boolean) => void;
  onDelete: (target: AtomRecord) => Promise<void>;
  checkWorkflowImpact?: boolean;
}) {
  const { t } = useTranslation();
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const impact = useWorkflowUninstallImpact(
    [],
    checkWorkflowImpact && target !== null,
    checkWorkflowImpact ? target?.id : undefined,
  );

  const confirm = async () => {
    if (!target || deleting || impact.checking) return;
    setDeleting(true);
    setError(null);
    try {
      await onDelete(target);
      onOpenChange(false);
    } catch {
      setError(t(`${tPrefix}.deleteError`));
    } finally {
      setDeleting(false);
    }
  };

  return (
    <AlertDialog
      open={target !== null}
      onOpenChange={(open) => !deleting && onOpenChange(open)}
    >
      <RemovalDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t(`${tPrefix}.deleteTitle`, { name: target?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t(`${tPrefix}.deleteDescription`)}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <RemovalDialogBody>
          <WorkflowUninstallImpact state={impact} />
        </RemovalDialogBody>
        {error && <p className="text-xs text-destructive">{error}</p>}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={deleting}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={deleting || impact.checking}
            onClick={() => void confirm()}
          >
            <IconTrash />
            {deleting ? t("delete.deleting") : t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </RemovalDialogContent>
    </AlertDialog>
  );
}
