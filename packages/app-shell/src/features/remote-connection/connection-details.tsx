import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { RemoteConnection } from "@ora/contracts";
import { useRemoteConnectionDependents } from "../../state/hooks/use-remote-connections";
import { DependentList, LogoutCleanupHint } from "./connection-text";

/** What Ora knows about the server, and what uses it. Server facts need a live connection. */
export function ConnectionDetails({
  connection,
}: {
  connection: RemoteConnection;
}) {
  const { t } = useTranslation();
  const dependents = useRemoteConnectionDependents(connection.id, true);
  const server =
    connection.state.kind === "connected" ? connection.state.server : null;
  return (
    <dl className="space-y-3 rounded-md bg-muted/40 p-3 text-sm">
      {server !== null && (
        <>
          <Fact label={t("remote.details.system")}>
            Linux {server.kernel} · {server.architecture}
            <LogoutCleanupHint server={server} />
          </Fact>
          <Fact label={t("remote.details.directory")}>
            <code className="break-all text-xs">{server.privateDirectory}</code>
          </Fact>
          {server.loginOutput.trim() !== "" && (
            <Fact label={t("remote.details.loginOutput")}>
              <pre className="max-h-32 overflow-auto whitespace-pre-wrap break-words text-xs">
                {server.loginOutput}
              </pre>
            </Fact>
          )}
        </>
      )}
      <Fact label={t("remote.details.dependents")}>
        {dependents.isError ? (
          <span className="text-destructive">
            {t("remote.details.dependentsError")}
          </span>
        ) : dependents.data === undefined ? (
          t("remote.loading")
        ) : dependents.data.length === 0 ? (
          t("remote.details.noDependents")
        ) : (
          <DependentList dependents={dependents.data} />
        )}
      </Fact>
    </dl>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="space-y-1">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd className="break-words">{children}</dd>
    </div>
  );
}
