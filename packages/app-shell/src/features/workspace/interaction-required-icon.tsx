import { IconAlertTriangleFilled } from "@tabler/icons-react";
import { useTranslation } from "react-i18next";

export function InteractionRequiredIcon() {
  const { t } = useTranslation();
  return (
    <IconAlertTriangleFilled
      role="img"
      aria-label={t("sidebar.interactionRequired")}
      className="size-[18px] text-amber-500"
    />
  );
}
