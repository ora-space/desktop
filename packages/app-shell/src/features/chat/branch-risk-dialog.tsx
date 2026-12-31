import { useTranslation } from "react-i18next";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@ora/ui";
import type { CheckSessionBranchRiskResponse } from "@ora/contracts";

interface BranchRiskDialogProps {
  editing?: boolean;
  open: boolean;
  risk: CheckSessionBranchRiskResponse | null;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * One-time acknowledgement shown when the workspace may already differ from the
 * fork point (dirty files, post-fork tool calls, or an unverified workspace).
 */
export function BranchRiskDialog({
  editing,
  open,
  risk,
  onConfirm,
  onCancel,
}: BranchRiskDialogProps) {
  const { t } = useTranslation();
  const unknownWorkspace = risk?.workspaceStatus === "unknown";
  const dirtyWorkspace = risk?.workspaceStatus === "dirty";
  const hasTools = risk?.hasToolsAfterFork === true;

  const detail = unknownWorkspace
    ? t("chat.branch.riskUnknownDetail")
    : dirtyWorkspace && hasTools
      ? t("chat.branch.riskDirtyAndToolsDetail")
      : dirtyWorkspace
        ? t("chat.branch.riskDirtyDetail")
        : hasTools
          ? t("chat.branch.riskToolsDetail")
          : t("chat.branch.riskDefaultDetail");

  return (
    <AlertDialog open={open} onOpenChange={(next) => !next && onCancel()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t(editing ? "chat.branch.editRiskTitle" : "chat.branch.riskTitle")}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {detail}{" "}
            {t(
              editing
                ? "chat.branch.editRiskNoRollbackNote"
                : "chat.branch.riskNoRollbackNote",
            )}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={onCancel}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <AlertDialogAction onClick={onConfirm}>
            {t(
              editing
                ? "chat.branch.editRiskConfirm"
                : "chat.branch.riskConfirm",
            )}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
