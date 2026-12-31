import { useQuery } from "@tanstack/react-query";
import { Button, toast } from "@ora/ui";
import { useTranslation } from "react-i18next";
import { useContractsClient } from "../../contracts-client-context";
import { managedChatKey } from "../../state/hooks/use-managed-chats";
import { usePlatform } from "../../platform";

export function ManagedStorage() {
  const { t } = useTranslation();
  const client = useContractsClient();
  const { locationActions } = usePlatform();
  const list = useQuery({
    queryKey: [...managedChatKey, "measured"],
    queryFn: () => client.session.listManaged({ measure: true }),
    retry: false,
  });
  return (
    <section className="space-y-2">
      <h3 className="text-sm font-semibold">{t("managed.storage")}</h3>
      <p className="text-xs text-muted-foreground">{t("managed.keep")}</p>
      {list.isLoading && <p>{t("sidebar.loading")}</p>}
      {list.isError && (
        <Button variant="ghost" onClick={() => void list.refetch()}>
          {t("managed.retry")}
        </Button>
      )}
      {list.data?.chats.map((c) => (
        <div
          key={c.workspaceId}
          className="flex min-w-0 items-center gap-2 border-t py-2 text-xs"
        >
          <div className="min-w-0 flex-1">
            <p data-selectable className="break-all">
              {c.path ?? c.relativePath}
            </p>
            <p className="text-muted-foreground">
              {t("managed.created")} {new Date(c.createdAt).toLocaleString()} ·{" "}
              {t("managed.last")} {new Date(c.updatedAt).toLocaleString()} ·{" "}
              {c.size === null ? "—" : c.size.toLocaleString() + " B"}
            </p>
          </div>
          <Button
            variant="outline"
            size="sm"
            disabled={c.state !== "available" || !c.path}
            onClick={async () => {
              try {
                const path = await locationActions.resolveWorkspaceCwd(
                  c.workspaceId,
                );
                if (!path || path !== c.path) throw new Error();
                await locationActions.open("explorer", path);
              } catch {
                toast.error(t("managed.unavailable"));
              }
            }}
          >
            {t("surface.openDirectory")}
          </Button>
        </div>
      ))}
    </section>
  );
}
