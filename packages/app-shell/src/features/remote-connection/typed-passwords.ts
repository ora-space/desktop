export interface TypedPassword {
  value: string;
  remember: boolean;
}

/** By connection. Only here in memory, and only until the login it was typed for asked or ended. */
const waiting = new Map<string, TypedPassword>();

/**
 * Keeps a password typed into a form for the login that follows, which then does not have to ask.
 * An empty one is none. Returns how to withdraw it; every caller has to, since a login need not
 * ask at all.
 */
export function offerPassword(
  connectionId: string,
  password: TypedPassword,
): () => void {
  if (password.value === "") return () => {};
  waiting.set(connectionId, password);
  return () => {
    if (waiting.get(connectionId) === password) waiting.delete(connectionId);
  };
}

export function hasTypedPassword(connectionId: string) {
  return waiting.has(connectionId);
}

/** Hands the password over once: a wrong one must not be sent again. */
export function takePassword(connectionId: string): TypedPassword | undefined {
  const password = waiting.get(connectionId);
  waiting.delete(connectionId);
  return password;
}
