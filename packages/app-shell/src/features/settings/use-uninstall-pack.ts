import { useMutation, useQueryClient } from "@tanstack/react-query";
import { RemoteContractError, type UninstallPackRequest } from "@ora/contracts";
import { useTranslation } from "react-i18next";
import { useContractsClient } from "../../contracts-client-context";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import {
  invalidatePluginQueries,
  invalidatePackUninstallPlan,
  invalidatePluginLogLevels,
} from "../../state/data/plugins";
import { usePluginOperationStore } from "../../state/stores/plugin-operation-store";
import { showPackUninstallOutcome } from "./pack-uninstall-feedback";

/** Owns pack-result presentation and refresh, including partially committed operations. */
export function useUninstallPack(onComplete: (packId: string) => void) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const client = useContractsClient();
  const showContractError = useContractErrorToast();
  return useMutation({
    mutationFn: (request: UninstallPackRequest) =>
      client.plugin.uninstallPack(request),
    onSuccess: (outcome) => {
      showPackUninstallOutcome(outcome, t);
      if (outcome.failed === null) onComplete(outcome.packId);
    },
    onError: (error) => {
      if (
        error instanceof RemoteContractError &&
        (error.code === "pack_uninstall_plan_changed" ||
          error.code === "plugin_operation_busy")
      ) {
        showContractError(error);
      } else {
        showContractError(error, t("settings.plugins.packUninstallRetry"));
      }
    },
    onSettled: async (_outcome, error, request) => {
      try {
        // Busy means admission was denied; the choices still correspond to the displayed plan.
        if (
          error instanceof RemoteContractError &&
          error.code === "plugin_operation_busy"
        )
          return;
        await invalidatePackUninstallPlan(queryClient, request.packId);
        await Promise.all([
          invalidatePluginQueries(queryClient),
          invalidatePluginLogLevels(queryClient),
        ]);
      } finally {
        usePluginOperationStore.getState().clear(request.packId);
      }
    },
  });
}
