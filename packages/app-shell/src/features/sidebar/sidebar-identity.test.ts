import { expect, it } from "vitest";
import type { TFunction } from "i18next";
import type { CloudConnection, CloudSession } from "@ora/contracts";
import { sidebarIdentity } from "./sidebar-identity";

const git = { name: "Ada Git", email: "ada@example.com" };
const alice = { id: "u-alice", displayName: "Alice" };
const t = ((key: string) => key) as unknown as TFunction;

function configured(session: CloudSession): CloudConnection {
  return { kind: "configured", server: "https://ora.example.com", session };
}

it("shows the Ora account and its server once signed in", () => {
  expect(
    sidebarIdentity(git, configured({ kind: "signedIn", account: alice }), t),
  ).toEqual({
    name: "Alice",
    detail: "ora.example.com",
    warning: false,
    cloud: true,
  });
  expect(
    sidebarIdentity(git, configured({ kind: "unreachable", account: alice }), t),
  ).toEqual({
    name: "Alice",
    detail: "account.cloudUnreachable",
    warning: false,
    cloud: true,
  });
});

it("keeps the Git name while Ora asks to sign in again or is signing in", () => {
  expect(sidebarIdentity(git, configured({ kind: "needsSignIn" }), t)).toEqual({
    name: "Ada Git",
    detail: "account.cloudNeedsSignIn",
    warning: true,
    cloud: true,
  });
  expect(sidebarIdentity(git, configured({ kind: "signingIn" }), t)).toEqual({
    name: "Ada Git",
    detail: "account.cloudSigningIn",
    warning: false,
    cloud: true,
  });
});

it("shows the Git identity whenever Ora is not signed in", () => {
  const gitIdentity = {
    name: "Ada Git",
    detail: "ada@example.com",
    warning: false,
    cloud: false,
  };
  for (const connection of [
    null,
    { kind: "notConfigured" } as const,
    configured({ kind: "signedOut", failure: null }),
    configured({ kind: "storageUnavailable", reason: "locked" }),
  ]) {
    expect(sidebarIdentity(git, connection, t)).toEqual(gitIdentity);
  }
});
