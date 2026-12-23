import { useTranslation } from "react-i18next";
import { ToggleGroup, ToggleGroupItem } from "@ora/ui";
import { IconDeviceLaptop, IconServer } from "@tabler/icons-react";
import { useUiStore } from "../../state/stores/ui-store";
import { SSH_CONNECTIONS_AVAILABLE } from "../remote-connection/availability";

/**
 * Switches a new project between a folder on this computer and a directory on a server. Absent
 * until servers can be added, so nothing about adding a local project changes before that.
 */
export function LocationSwitch({ location }: { location: "local" | "server" }) {
  const { t } = useTranslation();
  const setDialog = useUiStore((s) => s.setDialog);
  if (!SSH_CONNECTIONS_AVAILABLE) return null;
  return (
    <ToggleGroup
      aria-label={t("remoteProject.location.label")}
      variant="outline"
      size="sm"
      value={[location]}
      onValueChange={(value) => {
        const next = value[0];
        if (next === undefined || next === location) return;
        setDialog(
          next === "server"
            ? { kind: "remoteProject", from: "chooseServer" }
            : { kind: "project" },
        );
      }}
    >
      <ToggleGroupItem value="local">
        <IconDeviceLaptop />
        {t("remoteProject.location.local")}
      </ToggleGroupItem>
      <ToggleGroupItem value="server">
        <IconServer />
        {t("remoteProject.location.server")}
      </ToggleGroupItem>
    </ToggleGroup>
  );
}
