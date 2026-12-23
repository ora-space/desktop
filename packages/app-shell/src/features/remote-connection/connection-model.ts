import type {
  RemoteConnection,
  RemoteConnectionState,
  RemoteLoginMethod,
} from "@ora/contracts";

/** The address as people write it. */
export function connectionAddress(
  connection: Pick<RemoteConnection, "user" | "host" | "port">,
) {
  const port = connection.port === null ? "" : `:${connection.port}`;
  return `${connection.user}@${connection.host}${port}`;
}

/** Why the connection is not up, if there is a reason. */
export function stateFailure(state: RemoteConnectionState) {
  return "failure" in state ? state.failure : null;
}

/** How to log in, while it is being edited. */
export interface LoginDraft {
  kind: RemoteLoginMethod["kind"];
  keyPath: string;
  /** Not part of what is saved: it answers the login that follows. */
  password: string;
  remember: boolean;
  sshProgram: string;
}

export const NEW_LOGIN: LoginDraft = {
  kind: "automaticKey",
  keyPath: "",
  password: "",
  remember: false,
  sshProgram: "",
};

export function draftOf(
  login: RemoteLoginMethod,
  sshProgram: string | null,
): LoginDraft {
  return {
    kind: login.kind,
    keyPath: login.kind === "keyFile" ? login.path : "",
    password: "",
    remember: false,
    sshProgram: sshProgram ?? "",
  };
}

/** The draft as the host takes it. */
export function loginOf(draft: LoginDraft): {
  login: RemoteLoginMethod;
  sshProgram: string | null;
} {
  return {
    login:
      draft.kind === "keyFile"
        ? { kind: "keyFile", path: draft.keyPath.trim() }
        : { kind: draft.kind },
    sshProgram: draft.sshProgram.trim() === "" ? null : draft.sshProgram.trim(),
  };
}

/** The password for the login that follows; empty where the method takes none. */
export function passwordOf(draft: LoginDraft) {
  return {
    value: draft.kind === "password" ? draft.password : "",
    remember: draft.remember,
  };
}

export function isLoginComplete(draft: LoginDraft) {
  return draft.kind !== "keyFile" || draft.keyPath.trim() !== "";
}

/** `null` is the default port; `undefined` is not a port. */
export function parsePort(text: string): number | null | undefined {
  const trimmed = text.trim();
  if (trimmed === "") return null;
  const port = Number(trimmed);
  return /^\d+$/.test(trimmed) && port >= 1 && port <= 65535 ? port : undefined;
}

/** The one step that moves a connection on from its state. */
export function nextConnectionAction(state: RemoteConnectionState) {
  switch (state.kind) {
    case "disconnected":
      return "connect";
    case "connecting":
    case "awaitingInput":
    case "preparing":
      return "cancel";
    case "connected":
    case "reconnecting":
      return "disconnect";
    case "loginRequired":
      return "login";
    case "failed":
      return "retry";
  }
}
