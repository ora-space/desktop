import { describe, expect, it } from "vitest";
import type { PackInstallationStatus } from "@ora/contracts";
import { packMemberLabel, packsProviding, packTitle } from "./pack-members";

const pack: PackInstallationStatus = {
  packId: "marketplace.22222222/python-pack",
  sourceUrl: "https://github.com/obsismc/marketplace",
  members: [
    {
      memberId: "marketplace.22222222/python-core",
      versionAtInstall: "1.0.0",
      ownership: "managed_by_pack",
      state: { state: "expected_and_present" },
    },
    {
      memberId: "marketplace.22222222/python-lint",
      versionAtInstall: "1.0.0",
      ownership: "pre_existing",
      state: { state: "expected_and_present" },
    },
  ],
};

describe("pack members", () => {
  it("attributes a plugin only to a pack that brought it in", () => {
    expect([
      packsProviding("marketplace.22222222/python-core", [pack]),
      packsProviding("marketplace.22222222/python-lint", [pack]),
      packsProviding("official/python-core", [pack]),
    ]).toEqual([[pack], [], []]);
  });

  it("names a member by its plugin and never by its namespace", () => {
    const id = "marketplace.22222222/python-core";
    expect([
      packMemberLabel(id, () => "Python Core"),
      packMemberLabel(id, () => "python-core"),
      packTitle(pack.packId, new Map()),
    ]).toEqual(["Python Core (python-core)", "python-core", "python-pack"]);
  });
});
