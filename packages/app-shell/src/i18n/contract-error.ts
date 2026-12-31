import {
  LocalTransportError,
  RemoteContractError,
  UnknownRemoteError,
} from "@ora/contracts";
import type { TFunction } from "i18next";
import {
  activeLocale,
  type Locale,
  type TranslationKey,
  translationResources,
} from "./i18n-instance";

const SCRIPT_RUNTIME_LABELS: Record<string, string> = {
  python: "Python",
  javascript: "JavaScript",
  bash: "Bash",
  powershell: "PowerShell",
};

function formatInterpolationParams(
  params: Record<string, unknown>,
  lng: Locale,
): Record<string, unknown> {
  const separator = lng === "zh-CN" ? "、" : ", ";
  return Object.fromEntries(
    Object.entries(params).map(([key, value]) => [
      key,
      Array.isArray(value) && value.every((item) => typeof item === "string")
        ? value.join(separator)
        : value,
    ]),
  );
}

/** Localizes every remote or local transport failure without displaying technical Error.message. */
export function localizeContractError(error: unknown, t: TFunction): string {
  const lng = activeLocale();
  if (error instanceof RemoteContractError) {
    const payload = error.payload;
    const params = formatInterpolationParams(payload.params, lng);
    if (payload.code === "workflow_executor_required") {
      params.nodes = payload.params.nodes
        .map((name) =>
          lng === "zh-CN" ? "「" + name + "」" : "“" + name + "”",
        )
        .join(lng === "zh-CN" ? "、" : ", ");
    }
    if (payload.code === "workspace_busy") {
      if (
        payload.params.holders.some(
          (holder) => holder.kind === "desktop_update",
        )
      ) {
        return t("workspace.busy.desktopUpdate", { lng });
      }
      const label = (category: "kind" | "status", value: string) => {
        const key = `workspace.busy.${category}.${value}`;
        return key in translationResources[lng]
          ? t(key as TranslationKey, { lng })
          : value;
      };
      params.holders = payload.params.holders
        .map((holder) =>
          t("workspace.busy.holder", {
            kind: label("kind", holder.kind),
            name: holder.name,
            id: holder.id,
            status: label("status", holder.status),
            lng,
          }),
        )
        .join(lng === "zh-CN" ? "、" : "; ");
    }
    if (
      (payload.code === "workflow_debug_target_rejected" ||
        payload.code === "workflow_debug_patch_invalid") &&
      payload.params.detail
    ) {
      const detail = payload.params.detail;
      const reasonKey = `workflowRun.debug.reason.${detail.code}` as const;
      params.reason = t(reasonKey, {
        ...formatInterpolationParams(detail, lng),
        lng,
      });
    }
    if (payload.code === "script_invalid_config") {
      const separator = lng === "zh-CN" ? "、" : ", ";
      params.keys = payload.params.keys
        .map((key) => JSON.stringify(key))
        .join(separator);
    }
    if (payload.code === "workflow_skill_not_found") {
      // `local:<name>` is how a workflow file spells a local Skill, and a retired local catalog
      // ID carries its name in params; neither spelling is something users know the Skill by.
      const name =
        payload.params.localSkillName ??
        /^local:([\w.-]+)$/.exec(payload.params.skillId)?.[1];
      if (name !== undefined) {
        params.skillId = t("workflowRun.localSkillName", { name, lng });
      }
    }
    if (payload.code === "workflow_script_interpreter_not_found") {
      const runtime = payload.params.runtime;
      params.runtime = SCRIPT_RUNTIME_LABELS[runtime] ?? runtime;
    }
    if (payload.code === "workflow_recovery_git_unsupported") {
      const message = t("errors.workflow_recovery_git_unsupported", {
        ...params,
        lng,
      });
      return payload.params.path
        ? `${message} ${t("workflowRun.recovery.gitUnsupportedPath", {
            path: payload.params.path,
            lng,
          })}`
        : message;
    }
    if (
      payload.code === "workflow_run_workflow_deleted" &&
      payload.params.preRollbackCheckpoint
    ) {
      const message = t("errors.workflow_run_workflow_deleted", { lng });
      const checkpoint = t("workflowRun.archiveCheckpoint", {
        checkpoint: payload.params.preRollbackCheckpoint,
        lng,
      });
      return `${message} ${checkpoint}`;
    }
    const key = `errors.${error.code}`;
    if (key in translationResources[lng]) {
      return t(key as TranslationKey, {
        ...params,
        requestId: error.requestId,
        lng,
      });
    }
    return t("errors.unknown", { requestId: error.requestId, lng });
  }
  if (error instanceof UnknownRemoteError) {
    return t("errors.unknown", { requestId: error.requestId, lng });
  }
  if (error instanceof LocalTransportError) {
    const key = `errors.transport.${error.kind}`;
    if (key in translationResources[lng]) {
      return t(key as TranslationKey, { lng });
    }
    return t("errors.transport.malformed_response", { lng });
  }
  return t("errors.transport.malformed_response", { lng });
}

/**
 * Describes a failed chat request in the active locale for the conversation transcript.
 *
 * Contract and transport failures carry a code the user can act on, so they are translated
 * instead of showing "Remote Ora request failed with <code> (<request id>)". Any other error
 * (an agent's own failure text, for instance) already reads as a sentence and is kept as is.
 */
export function describeChatError(error: unknown, t: TFunction): string {
  if (
    error instanceof RemoteContractError ||
    error instanceof UnknownRemoteError ||
    error instanceof LocalTransportError
  ) {
    return localizeContractError(error, t);
  }
  return error instanceof Error ? error.message : String(error);
}

/** Identifies failures whose request ID is useful only together with backend diagnostics. */
export function hasDiagnosticRequestId(error: unknown): boolean {
  return (
    (error instanceof RemoteContractError && error.code === "internal_error") ||
    error instanceof UnknownRemoteError
  );
}
