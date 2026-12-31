export interface TypedPassword {
  value: string;
  remember: boolean;
}

/** One password that waits for its login. `offer` names it without being the secret. */
interface Waiting {
  password: TypedPassword;
  offer: symbol;
}

/** By connection. Only here in memory, and only until the login it was typed for asked or ended. */
const waiting = new Map<string, Waiting>();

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
  const offer = Symbol("typed password");
  waiting.set(connectionId, { password, offer });
  return withdrawal(connectionId, offer);
}

/**
 * Made apart from the password, so whoever keeps it for later, a timer for example, keeps no
 * secret alive once the login took it.
 */
function withdrawal(connectionId: string, offer: symbol) {
  return () => {
    if (waiting.get(connectionId)?.offer === offer) waiting.delete(connectionId);
  };
}

export function hasTypedPassword(connectionId: string) {
  return waiting.has(connectionId);
}

/** Hands the password over once: a wrong one must not be sent again. */
export function takePassword(connectionId: string): TypedPassword | undefined {
  const taken = waiting.get(connectionId);
  waiting.delete(connectionId);
  return taken?.password;
}
