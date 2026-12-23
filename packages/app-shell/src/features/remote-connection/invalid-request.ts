import type { TFunction } from "i18next";
import { RemoteContractError } from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";

/** Says which fields to look at when the host refuses an address, a user name or a key path. */
export function localizeFormError(error: unknown, t: TFunction) {
  return error instanceof RemoteContractError &&
    error.payload.code === "invalid_request"
    ? t("remote.add.invalid")
    : localizeContractError(error, t);
}
