import type { ManagedChatInfo, Session } from "@ora/contracts";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  toast,
} from "@ora/ui";
import { useTranslation } from "react-i18next";
import { useState } from "react";
import { useContractsClient } from "../../contracts-client-context";
import { useChatStore } from "../../chat-store-context";
import {
  managedChatKey,
  useManagedPermissions,
} from "../../state/hooks/use-managed-chats";
import { usePendingAgentStore } from "../../state/stores/pending-agent-store";
import { sessionKeys } from "../../state/data/sessions";
import { usePlatform } from "../../platform";

export function ManagedDirectory({
  info,
  sessions,
}: {
  info: ManagedChatInfo;
  sessions: Session[];
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const client = useContractsClient();
  const query = useQueryClient();
  const chatStore = useChatStore();
  const { locationActions } = usePlatform();
  const retry = () => query.invalidateQueries({ queryKey: managedChatKey });
  const recover = async () => {
    setBusy(true);
    setError(false);
    try {
      await client.session.recoverManaged({
        workspaceId: info.workspaceId,
        identity: info.state === "missing" ? null : info.identity,
      });
      for (const session of sessions) {
        useManagedPermissions.getState().set(session.id, false);
        usePendingAgentStore.getState().clearPendingSwitch(session.id);
        chatStore.getState().removeConversation(session.id);
      }
      query.removeQueries({ queryKey: ["managed-files", info.workspaceId] });
      await Promise.all([
        retry(),
        query.invalidateQueries({ queryKey: sessionKeys.sessions }),
      ]);
      setOpen(false);
    } catch {
      setError(true);
      void retry();
    } finally {
      setBusy(false);
    }
  };
  const canRecover =
    info.state === "missing" || (info.state === "changed" && !!info.identity);
  return (
    <div className="flex items-center gap-2 px-4 pb-2 text-xs text-muted-foreground">
      <span className="min-w-0 flex-1">
        {t(
          info.state === "available"
            ? "managed.scope"
            : info.state === "changed"
              ? "managed.changed"
              : info.state === "missing"
                ? "managed.lost"
                : "managed.unavailable",
        )}
      </span>
      {info.state !== "available" && (
        <Button
          variant="ghost"
          size="sm"
          disabled={busy}
          onClick={() => void retry()}
        >
          {t("managed.retry")}
        </Button>
      )}
      {(canRecover || info.state === "available") && (
        <Button variant="outline" size="sm" onClick={() => setOpen(true)}>
          {t(
            info.state === "available"
              ? "managed.storage"
              : info.state === "missing"
                ? "managed.recover"
                : "managed.reuse",
          )}
        </Button>
      )}
      <Dialog
        open={open}
        onOpenChange={(value) => {
          if (!busy) setOpen(value);
        }}
      >
        <DialogContent className="max-h-[85vh] overflow-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{t("managed.storage")}</DialogTitle>
          </DialogHeader>
          {canRecover ? (
            <>
              <p className="break-all text-sm">
                {t("managed.confirm")} {info.path ?? info.relativePath}
              </p>
              <ul className="max-h-40 overflow-auto">
                {sessions.map((s) => (
                  <li key={s.id} className="break-all">
                    {s.manualTitle ?? s.title ?? s.id}
                  </li>
                ))}
              </ul>
              {info.state === "changed" && info.path && (
                <Button
                  variant="outline"
                  onClick={() =>
                    void locationActions
                      .open("explorer", info.path!)
                      .catch(() => setError(true))
                  }
                >
                  {t("surface.openDirectory")}
                </Button>
              )}
              {error && <p role="alert">{t("managed.unavailable")}</p>}
              <Button disabled={busy} onClick={() => void recover()}>
                {t(
                  info.state === "missing"
                    ? "managed.recover"
                    : "managed.reuse",
                )}
              </Button>
            </>
          ) : (
            <ManagedFileBrowser workspaceId={info.workspaceId} />
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}

function ManagedFileBrowser({ workspaceId }: { workspaceId: string }) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const [path, setPath] = useState("");
  const [file, setFile] = useState<string | null>(null);
  const list = useQuery({
    queryKey: ["managed-files", workspaceId, "list", path],
    queryFn: () =>
      client.fileSystem.listManagedDirectory({
        workspaceId,
        ...(path ? { path } : {}),
      }),
    retry: false,
    gcTime: 0,
  });
  const preview = useQuery({
    queryKey: ["managed-files", workspaceId, "read", file],
    queryFn: () =>
      client.fileSystem.readManagedFile({ workspaceId, path: file! }),
    enabled: file !== null,
    retry: false,
    gcTime: 0,
  });
  function navigate(next: string) {
    setPath(next);
    setFile(null);
  }
  return (
    <div className="min-w-0 space-y-2">
      <div className="flex gap-1">
        <Button
          variant="ghost"
          disabled={!path}
          onClick={() => navigate(path.split("/").slice(0, -1).join("/"))}
        >
          ↑ {path || "/"}
        </Button>
        <Button
          variant="ghost"
          onClick={() => {
            void list.refetch();
            if (file) void preview.refetch();
          }}
        >
          {t("managed.retry")}
        </Button>
      </div>
      {list.isLoading && <p>{t("sidebar.loading")}</p>}
      {(list.isError || preview.isError) && (
        <p role="alert">{t("managed.unavailable")}</p>
      )}
      <ul className="max-h-48 overflow-auto">
        {list.data?.entries.map((item) => (
          <li key={item.path}>
            <Button
              variant="ghost"
              className="w-full justify-start"
              onClick={() =>
                item.kind === "directory"
                  ? navigate(item.path)
                  : setFile(item.path)
              }
            >
              <span className="truncate">
                {item.name}
                {item.kind === "directory" ? "/" : ""}
              </span>
            </Button>
          </li>
        ))}
      </ul>
      {file && (
        <>
          <Button
            variant="outline"
            onClick={() =>
              void client.fileSystem
                .saveManagedFileAs({ workspaceId, path: file })
                .catch(() => toast.error(t("managed.unavailable")))
            }
          >
            {t("managed.saveAs")}
          </Button>
          <p className="break-all">{file}</p>
          {preview.isLoading ? (
            <p>{t("sidebar.loading")}</p>
          ) : (
            <pre data-selectable className="max-h-64 overflow-auto text-xs">
              {preview.data?.content}
            </pre>
          )}
        </>
      )}
    </div>
  );
}
