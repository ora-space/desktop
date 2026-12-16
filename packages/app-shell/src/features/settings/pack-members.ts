import type { AvailablePlugin, PackInstallationStatus } from "@ora/contracts";
import { pluginIdentifier } from "../../state/hooks/use-installed-plugins";

/** Names a pack by its listing, or by its identifier once its marketplace no longer lists it. */
export function packTitle(
  packId: string,
  availableById: ReadonlyMap<string, AvailablePlugin> | undefined,
): string {
  return availableById?.get(packId)?.title || pluginIdentifier(packId);
}

/**
 * Names one pack member by its plugin's display name, keeping the identifier beside it.
 *
 * Members of one pack share a marketplace, so the identifier alone separates two members that
 * chose the same display name. A member that is gone has no display name left to show.
 */
export function packMemberLabel(
  memberId: string,
  displayName: (pluginId: string) => string,
): string {
  const name = displayName(memberId);
  const identifier = pluginIdentifier(memberId);
  return name === identifier ? identifier : `${name} (${identifier})`;
}

/**
 * Finds the packs that brought a plugin in.
 *
 * Ownership comes from the backend's journal: a plugin the pack found already installed was not
 * brought in by it, so it is not attributed to that pack.
 */
export function packsProviding(
  pluginId: string,
  packs: readonly PackInstallationStatus[],
): PackInstallationStatus[] {
  return packs.filter((pack) =>
    pack.members.some(
      (member) =>
        member.memberId === pluginId && member.ownership === "managed_by_pack",
    ),
  );
}
