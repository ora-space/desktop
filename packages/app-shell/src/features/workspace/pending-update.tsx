import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { RemoteContractError } from "@ora/contracts";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
} from "@ora/ui";
import { appVersion } from "../../lib/app-version";
import { ReleaseNoteList } from "../release-notes/release-note-list";
import { useDesktopUpdate } from "./use-desktop-update";
import type {
  DesktopUpdateConfirmation,
  DesktopUpdateImpact,
} from "../../platform";
import { deferDesktopUpdate } from "./ignored-desktop-update";
import { UpdateImpactList } from "./desktop-update-impact";

/**
 * Presents the release an update would bring, with its notes, before the user installs it, and why an
 * update failed. Nothing is rendered unless a release is ready or must be installed by other means, or
 * the last attempt failed.
 */
export function PendingUpdate({
  reviewRequest,
}: {
  reviewRequest?: { confirmVersion?: string };
}) {
  const { t } = useTranslation();
  const { updates, status } = useDesktopUpdate();
  const sectionRef = useRef<HTMLElement>(null);
  const actionRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const handledReview = useRef<typeof reviewRequest>(undefined);
  const installable = status.kind === "ready" ? status.version : null;

  useEffect(() => {
    if (
      reviewRequest === undefined ||
      handledReview.current === reviewRequest
    ) {
      return;
    }
    const action = actionRef.current;
    const target = action && !action.disabled ? action : sectionRef.current;
    if (target === null) return;
    handledReview.current = reviewRequest;
    target.focus();
    // Reuse the visible action so the shortcut opens the same version-bound confirmation.
    if (target === action && installable === reviewRequest.confirmVersion) {
      action.click();
    }
  }, [installable, reviewRequest, status.kind]);
  const [confirming, setConfirming] = useState(false);
  const [confirmation, setConfirmation] =
    useState<DesktopUpdateConfirmation | null>(null);
  const [manualImpact, setManualImpact] = useState<DesktopUpdateImpact | null>(
    null,
  );
  const [impactChanged, setImpactChanged] = useState(false);
  const [queryRevision, setQueryRevision] = useState(0);
  const manualVersion = status.kind === "manual_update" ? status.version : null;
  useEffect(() => {
    if (!confirming || installable === null || updates === undefined) return;
    let active = true;
    void updates
      .prepareConfirmation(installable)
      .then((next) => {
        if (active) setConfirmation(next);
      })
      .catch(() => {
        if (active)
          setConfirmation({ impact: { kind: "unknown" }, token: null });
      });
    return () => {
      active = false;
    };
  }, [confirming, installable, updates, queryRevision]);
  useEffect(() => {
    if (!confirming || confirmation === null || updates === undefined) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      const impact = await updates
        .getImpact()
        .catch((): DesktopUpdateImpact => ({ kind: "unknown" }));
      if (!active) return;
      const previous = confirmation.impact;
      const changed =
        impact.kind !== previous.kind ||
        (impact.kind === "known" &&
          previous.kind === "known" &&
          (impact.work.length !== previous.work.length ||
            impact.work.some(
              (item) =>
                !previous.work.some((old) => old.identity === item.identity),
            )));
      if (changed) {
        setConfirmation(null);
        setImpactChanged(true);
        setQueryRevision((value) => value + 1);
      } else if (JSON.stringify(impact) !== JSON.stringify(previous)) {
        // A display-only change must not discard the host's generation-bound token.
        setConfirmation({ ...confirmation, impact });
      } else {
        timer = setTimeout(() => void refresh(), 1500);
      }
    };
    timer = setTimeout(() => void refresh(), 1500);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [confirming, confirmation, updates]);
  useEffect(() => {
    if (manualVersion === null || updates === undefined) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      const impact = await updates
        .getImpact()
        .catch((): DesktopUpdateImpact => ({ kind: "unknown" }));
      if (active) {
        setManualImpact(impact);
        timer = setTimeout(() => void refresh(), 1500);
      }
    };
    void refresh();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [manualVersion, updates]);
  // Until the host answers, a check can still hold its update lock and leave the release ready, and
  // a second confirmation would queue an installation the user never saw fail.
  const [requested, setRequested] = useState(false);
  // An installer that refuses a package rejects and leaves the release ready, so its status alone
  // looks as if nothing happened; a package discarded before that is the host's own failed status.
  const [failedInstall, setFailedInstall] = useState<string | null>(null);
  const [lastInstallable, setLastInstallable] = useState(installable);
  // A confirmation is for the release the user was reading; a background check can replace it.
  if (lastInstallable !== installable) {
    setLastInstallable(installable);
    setConfirming(false);
    setConfirmation(null);
    setImpactChanged(false);
  }
  // The notice belongs to the release it was for while that release is still offered. Its
  // rejection can arrive before the event that ends the installation, so that does not clear it.
  if (
    failedInstall !== null &&
    installable !== failedInstall &&
    !(status.kind === "installing" && status.version === failedInstall)
  ) {
    setFailedInstall(null);
  }
  if (updates === undefined) return null;
  if (status.kind === "failed") {
    // The host's own status text, as in the version control's tooltip; it is not a thrown error.
    const { message: reason } = status;
    const title =
      status.operation === "install"
        ? t("update.installFailed", { version: status.version })
        : t("update.failedTitle");
    return (
      <section
        ref={sectionRef}
        tabIndex={-1}
        aria-label={title}
        className="flex items-start justify-between gap-4 rounded-xl border border-border bg-muted/30 p-5"
      >
        <div role="alert" className="min-w-0">
          <h3 className="text-sm font-semibold">{title}</h3>
          <p className="mt-1 text-xs leading-5 wrap-anywhere text-muted-foreground">
            {t("update.failedReason", { reason })}
          </p>
        </div>
        <Button
          ref={actionRef}
          type="button"
          size="sm"
          variant="outline"
          className="shrink-0"
          onClick={() => void updates.check()}
        >
          {t("common.retry")}
        </Button>
      </section>
    );
  }
  if (status.kind !== "ready" && status.kind !== "manual_update") {
    return null;
  }
  const { version, notes } = status;
  const title = t("update.available", { version });
  const impact = confirmation?.impact;
  const busy = impact?.kind === "known" && impact.work.length > 0;
  const restoring =
    impact?.kind === "known" &&
    impact.work.some((work) => work.status === "recovering");
  const token = confirmation?.token ?? null;
  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-label={title}
      className="rounded-xl border border-border bg-muted/30 p-5"
    >
      <div className="flex items-start justify-between gap-4">
        <div className="min-w-0">
          <h3 className="text-sm font-semibold">{title}</h3>
          <p className="mt-1 text-xs leading-5 text-muted-foreground">
            {status.kind === "ready"
              ? t("update.availableDescription", {
                  currentVersion: appVersion,
                  version,
                })
              : t(`update.manual.${status.reason}`, { version })}
          </p>
        </div>
        {status.kind === "ready" && (
          <Button
            ref={actionRef}
            type="button"
            size="sm"
            className="shrink-0"
            disabled={requested}
            onClick={() => {
              setConfirmation(null);
              setImpactChanged(false);
              setConfirming(true);
            }}
          >
            {t("update.confirmAction")}
          </Button>
        )}
      </div>
      {status.kind === "manual_update" && manualImpact !== null && (
        <div className="mt-3 text-sm">
          {manualImpact.kind === "known" &&
          manualImpact.work.length === 0 ? null : (
            <>
              <p className="mb-2 text-muted-foreground">
                {t("update.activeWarning", { version })}
              </p>
              <UpdateImpactList impact={manualImpact} />
            </>
          )}
        </div>
      )}
      {failedInstall !== null && (
        <p role="alert" className="mt-3 text-xs leading-5 text-destructive">
          {t("update.installFailedRetry", { version: failedInstall })}
        </p>
      )}
      {notes.length > 0 && (
        <div className="mt-4 border-t border-border/70 pt-4">
          <ReleaseNoteList notes={notes} />
        </div>
      )}
      <AlertDialog open={confirming} onOpenChange={setConfirming}>
        <AlertDialogContent initialFocus={cancelRef}>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t(busy ? "update.activeTitle" : "update.confirmTitle", {
                version,
              })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t(busy ? "update.activeWarning" : "update.confirmDescription", {
                currentVersion: appVersion,
                version,
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          {impactChanged && (
            <p role="status" className="text-sm text-muted-foreground">
              {t("update.impactChanged")}
            </p>
          )}
          {restoring && (
            <p role="status" className="text-sm text-muted-foreground">
              {t("update.waitForRecovery")}
            </p>
          )}
          {busy && (
            <p className="text-xs text-muted-foreground">
              {t("update.deferExplanation")}
            </p>
          )}
          {confirmation === null ? (
            <p role="status" className="text-sm text-muted-foreground">
              {t("update.impactChecking")}
            </p>
          ) : (
            <UpdateImpactList
              impact={confirmation.impact}
              onOpened={() => setConfirming(false)}
            />
          )}
          <AlertDialogFooter>
            <AlertDialogCancel
              ref={cancelRef}
              variant={busy ? "default" : "outline"}
              onClick={busy ? () => deferDesktopUpdate(version) : undefined}
            >
              {t(busy ? "update.defer" : "common.cancel")}
            </AlertDialogCancel>
            {impact?.kind === "unknown" && (
              <Button
                type="button"
                onClick={() => {
                  setConfirmation(null);
                  setQueryRevision((value) => value + 1);
                }}
              >
                {t("common.retry")}
              </Button>
            )}
            {token !== null && !restoring && (
              <AlertDialogAction
                variant={busy ? "outline" : "default"}
                onClick={() => {
                  setConfirming(false);
                  setFailedInstall(null);
                  setRequested(true);
                  updates
                    .install(version, token)
                    .then((accepted) => {
                      if (accepted === false) {
                        return updates.getStatus().then((current) => {
                          if (
                            current.kind !== "ready" ||
                            current.version !== version
                          )
                            return;
                          setImpactChanged(true);
                          setConfirmation(null);
                          setConfirming(true);
                        });
                      }
                    })
                    .catch((error: unknown) => {
                      // The host has already published what replaced this confirmation.
                      if (isStaleConfirmation(error)) return;
                      setFailedInstall(version);
                    })
                    .finally(() => setRequested(false));
                }}
              >
                {t(busy ? "update.forceInstall" : "update.confirmAction")}
              </AlertDialogAction>
            )}
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

/**
 * Recognizes the refusal of a confirmation that went stale: a newer release replaced it, or nothing
 * was ready any more by the time the host took it.
 */
function isStaleConfirmation(error: unknown): boolean {
  return (
    error instanceof RemoteContractError &&
    (error.code === "desktop_update_release_replaced" ||
      error.code === "desktop_update_no_pending_update")
  );
}
