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

it("shows the Ora account and its server once signed in, with nothing to do", () => {
  expect(
    sidebarIdentity(git, configured({ kind: "signedIn", account: alice }), t),
  ).toEqual({
    name: "Alice",
    detail: "ora.example.com",
    warning: false,
    cloud: true,
    action: null,
  });
  expect(
    sidebarIdentity(
      git,
      configured({ kind: "unreachable", account: alice }),
      t,
    ),
  ).toEqual({
    name: "Alice",
    detail: "account.cloudUnreachable",
    warning: false,
    cloud: true,
    action: null,
  });
});

it("invites the sign-in whenever Ora is not signed in", () => {
  const signIn = { kind: "signIn", label: "account.signIn" };
  expect(
    sidebarIdentity(git, configured({ kind: "signedOut", failure: null }), t),
  ).toEqual({
    name: "Ada Git",
    detail: "account.notSignedIn",
    warning: false,
    cloud: true,
    action: signIn,
  });
  // Declining in the browser is the person's choice, not a failure.
  expect(
    sidebarIdentity(
      git,
      configured({ kind: "signedOut", failure: "denied" }),
      t,
    ),
  ).toMatchObject({
    detail: "account.notSignedIn",
    warning: false,
    action: signIn,
  });
  expect(
    sidebarIdentity(
      git,
      configured({ kind: "signedOut", failure: "unreachable" }),
      t,
    ),
  ).toMatchObject({
    detail: "account.signInIncomplete",
    warning: true,
    action: signIn,
  });
  expect(sidebarIdentity(git, configured({ kind: "needsSignIn" }), t)).toEqual({
    name: "Ada Git",
    detail: "account.cloudNeedsSignIn",
    warning: true,
    cloud: true,
    action: { kind: "signIn", label: "account.signInAgain" },
  });
  // Without an address the button opens the Cloud settings, where it is entered.
  expect(sidebarIdentity(git, { kind: "notConfigured" }, t)).toEqual({
    name: "Ada Git",
    detail: "account.notSignedIn",
    warning: false,
    cloud: true,
    action: { kind: "openCloud", label: "account.signIn" },
  });
});

it("offers to cancel a sign-in in progress, and explains one that cannot be kept", () => {
  expect(sidebarIdentity(git, configured({ kind: "signingIn" }), t)).toEqual({
    name: "Ada Git",
    detail: "account.cloudSigningIn",
    warning: false,
    cloud: true,
    action: { kind: "cancel", label: "account.cancelSignIn" },
  });
  expect(
    sidebarIdentity(
      git,
      configured({ kind: "storageUnavailable", reason: "locked" }),
      t,
    ),
  ).toEqual({
    name: "Ada Git",
    detail: "account.cloudStorageUnavailable",
    warning: true,
    cloud: true,
    action: null,
  });
});

it("shows the plain Git identity without a host connection", () => {
  expect(sidebarIdentity(git, null, t)).toEqual({
    name: "Ada Git",
    detail: "ada@example.com",
    warning: false,
    cloud: false,
    action: null,
  });
});
