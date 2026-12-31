import type { Session } from "@ora/contracts";
import type { TFunction } from "i18next";

/** Use the displayed entry, including its manual title, for both search and rendering. */
export function sidebarSessionTitle(row: Session, t: TFunction) {
  return (
    row.title ??
    (row.forkKind === "after_turn" && row.forkTurn && !row.editAccepted
      ? t("chat.branch.fromTurn", { turn: row.forkTurn })
      : t("sidebar.newSession"))
  );
}
