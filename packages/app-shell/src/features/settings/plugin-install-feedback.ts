import type {
  InstallOutcome,
  MarketplaceWorkflowOutcome,
} from "@ora/contracts";
import { toast } from "@ora/ui";
import type { TFunction } from "i18next";

type InstallSuccessKey =
  "settings.plugins.installSuccess" | "settings.plugins.importSuccess";

/**
 * Which marketplace operation produced the document outcomes.
 *
 * The operation changes what the same outcome means: an install or a card retry is the user asking
 * for the documents now, so a name conflict is news and opens the report, while an automatic
 * upgrade only has to speak up for a conflict it has not reported before.
 */
export type MarketplaceImportTrigger = "install" | "update" | "retry";

/** No member is skipped by anything other than a Pack install. */
const NO_SKIPPED_MEMBERS: ReadonlySet<string> = new Set();

/**
 * Returns the canonical ids of the members a Pack install skipped.
 *
 * Only a `pack_installed` outcome carries skipped members; every other install outcome has none,
 * so callers can apply the skipped-member presentation rules uniformly.
 */
export function packSkippedMemberIds(
  outcome: InstallOutcome,
): ReadonlySet<string> {
  return outcome.state === "pack_installed"
    ? new Set(outcome.skipped)
    : NO_SKIPPED_MEMBERS;
}

/**
 * Reduces an install response's document outcomes to the ones the install surfaces present.
 *
 * A Pack install re-evaluates its skipped marketplace workflow members inside their running cycle.
 * A surviving copy answers `skipped_processed`, which is not news on a reinstall: it stays out of
 * the document summary and report so a Pack with nothing new to say keeps its plain success toast.
 * Every other skipped-member outcome (imported, conflict, failed, deleted copy) keeps flowing
 * through the ordinary install rules.
 */
export function presentedWorkflowOutcomes(
  outcome: InstallOutcome,
  workflows: readonly MarketplaceWorkflowOutcome[],
): readonly MarketplaceWorkflowOutcome[] {
  const skippedMembers = packSkippedMemberIds(outcome);
  if (skippedMembers.size === 0) return workflows;
  return workflows.filter(
    (workflow) =>
      workflow.state !== "skipped_processed" ||
      !skippedMembers.has(workflow.pluginId),
  );
}

/**
 * Presents one install outcome consistently across every marketplace entry point.
 *
 * `successKey` selects the wording of the plain success toast, so a local import can say the
 * package arrived without repeating the marketplace install message. Outcomes that already own
 * their wording (a command conflict, a pack member journal) ignore it, so a caller never
 * overrides the message its own outcome requires.
 *
 * `workflows` carries the per-document results a Workflow package reported. They are summarised in
 * the same toast instead of a second one, because a document outcome and the installation outcome
 * are two facts about one operation; the details stay one click away in the workflow library. When
 * nothing was delivered the toast stops claiming a plain success, so the headline never contradicts
 * the documents the user is missing.
 */
export function showPluginInstallOutcome(
  outcome: InstallOutcome,
  t: TFunction,
  successKey: InstallSuccessKey = "settings.plugins.installSuccess",
  workflows: readonly MarketplaceWorkflowOutcome[] = [],
  trigger: MarketplaceImportTrigger = "install",
): void {
  const skippedMembers = packSkippedMemberIds(outcome);
  const presented = presentedWorkflowOutcomes(outcome, workflows);
  const undelivered = documentsUndelivered(presented, trigger);
  if (outcome.state !== "pack_installed") {
    const documentSummary = workflowDocumentSummary(presented, t, trigger);
    // A package that contributed no documents keeps the plain one-argument toast its callers
    // already match against; only a document report turns it into a described toast.
    if (documentSummary === "") {
      toast.success(t(successKey));
      return;
    }
    if (undelivered) {
      toast.warning(t("settings.plugins.installSuccessDocumentsNotImported"), {
        description: documentSummary,
      });
      return;
    }
    toast.success(t(successKey), { description: documentSummary });
    return;
  }

  const hasActionableDocument = presented.some(
    (workflow) =>
      workflow.state === "imported" ||
      workflow.state === "skipped_conflict" ||
      workflow.state === "failed",
  );
  const hasSkippedDeletedCopy = presented.some(
    (workflow) =>
      workflow.state === "skipped_deleted_copy" &&
      skippedMembers.has(workflow.pluginId),
  );
  // A deleted copy of a skipped member stays deleted inside its running cycle: retrying or
  // reinstalling the Pack will not bring it back, so the toast has to name the one recovery that
  // works — uninstall that member and install it again — instead of the generic reinstall hint.
  const onlySkippedDeletedCopies =
    !hasActionableDocument && hasSkippedDeletedCopy;
  const summarized = onlySkippedDeletedCopies
    ? presented.filter(
        (workflow) =>
          workflow.state !== "skipped_deleted_copy" ||
          !skippedMembers.has(workflow.pluginId),
      )
    : presented;
  const documentSummary = [
    workflowDocumentSummary(summarized, t, trigger, skippedMembers),
    onlySkippedDeletedCopies
      ? t("settings.plugins.packSkippedMemberWorkflowDeleted")
      : "",
  ]
    .filter((part) => part !== "")
    .join(" ");
  const parts = [packInstallDescription(outcome, t), documentSummary].filter(
    (part) => part !== "",
  );
  const description = parts.join(" ");
  if (outcome.failed !== null) {
    toast.error(t("settings.plugins.packInstallFailedTitle"), { description });
    return;
  }
  if (undelivered) {
    toast.warning(t("settings.plugins.packInstallDocumentsNotImported"), {
      description,
    });
    return;
  }
  toast.success(t("settings.plugins.packInstallTitle"), { description });
}

/**
 * Reports whether a document report means the operation delivered nothing usable.
 *
 * The rule is deliberately narrow: a document that arrived is worth a success headline even
 * beside failures, and an upgrade never turns a known conflict or a copy the user deleted into a
 * non-success style, because neither is news the upgrade created.
 */
export function documentsUndelivered(
  workflows: readonly MarketplaceWorkflowOutcome[],
  trigger: MarketplaceImportTrigger,
): boolean {
  if (workflows.some((outcome) => outcome.state === "imported")) return false;
  if (workflows.some((outcome) => outcome.state === "failed")) return true;
  const conflicts = workflows.filter(
    (outcome) => outcome.state === "skipped_conflict",
  );
  return trigger === "update"
    ? conflicts.some((outcome) => !outcome.knownConflict)
    : conflicts.length > 0;
}

/**
 * Summarises a marketplace document report as one line of counts.
 *
 * The states are reported separately because they mean different things to the user: imported
 * documents are new workflows, processed paths still have their copy, a deleted copy is the user's
 * own earlier choice with a recovery path, conflict skips name a workflow the user already had, and
 * failures are the part worth retrying. An upgrade states its known conflicts and deleted copies as
 * neutral counts instead of reopening the report, so a repeated upgrade does not look like a new
 * failure every time. An empty report produces no line at all, so an ordinary plugin install keeps
 * its plain toast.
 */
export function workflowDocumentSummary(
  workflows: readonly MarketplaceWorkflowOutcome[],
  t: TFunction,
  trigger: MarketplaceImportTrigger,
  skippedMembers: ReadonlySet<string> = NO_SKIPPED_MEMBERS,
): string {
  let imported = 0;
  let processed = 0;
  let deleted = 0;
  let skippedMemberDeleted = 0;
  let conflicts = 0;
  let knownConflicts = 0;
  let failed = 0;
  for (const outcome of workflows) {
    switch (outcome.state) {
      case "imported":
        imported += 1;
        break;
      case "skipped_processed":
        processed += 1;
        break;
      case "skipped_deleted_copy":
        // A Pack member this run skipped recovers its deleted copy only by uninstalling and
        // reinstalling that member; the ordinary "reinstall the package" wording does not apply.
        if (skippedMembers.has(outcome.pluginId)) {
          skippedMemberDeleted += 1;
        } else {
          deleted += 1;
        }
        break;
      case "skipped_conflict":
        // A known conflict is only neutral while an upgrade reports it; an install or a retry is
        // asking for the documents now, so the same conflict is the actionable count there.
        if (outcome.knownConflict && trigger === "update") {
          knownConflicts += 1;
        } else {
          conflicts += 1;
        }
        break;
      case "failed":
        failed += 1;
        break;
    }
  }
  const parts: string[] = [];
  if (imported > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsImported", { count: imported }),
    );
  }
  if (processed > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsProcessed", { count: processed }),
    );
  }
  if (deleted > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsDeleted", { count: deleted }),
    );
  }
  if (skippedMemberDeleted > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsSkippedMemberDeleted", {
        count: skippedMemberDeleted,
      }),
    );
  }
  if (conflicts > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsConflicts", { count: conflicts }),
    );
  }
  if (knownConflicts > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsKnownConflicts", {
        count: knownConflicts,
      }),
    );
  }
  if (failed > 0) {
    parts.push(
      t("settings.plugins.workflowDocumentsFailed", { count: failed }),
    );
  }
  return parts.join(" ");
}

/** Builds the journal-backed member summary shared by card and detail installs. */
function packInstallDescription(
  outcome: Extract<InstallOutcome, { state: "pack_installed" }>,
  t: TFunction,
): string {
  const parts: string[] = [];
  if (outcome.members.length > 0) {
    parts.push(
      t("settings.plugins.packInstalledMembers", {
        count: outcome.members.length,
      }),
    );
  }
  if (outcome.skipped.length > 0) {
    parts.push(
      t("settings.plugins.packSkippedMembers", {
        count: outcome.skipped.length,
      }),
    );
  }
  if (outcome.failed !== null) {
    parts.push(
      t("settings.plugins.packFailedMember", {
        pluginId: outcome.failed.pluginId,
      }),
    );
    const code = outcome.failed.errorCode;
    if (
      code === "plugin_package_unreadable" ||
      code === "plugin_resolver_unsupported" ||
      code === "plugin_version_already_installed" ||
      code === "plugin_operation_busy"
    ) {
      parts.push(t(`errors.${code}`));
    }
    for (const rollbackFailure of outcome.failed.rollbackFailures) {
      parts.push(
        t("settings.plugins.packRollbackFailedMember", {
          pluginId: rollbackFailure.pluginId,
        }),
      );
    }
  }
  return parts.join(" ");
}
