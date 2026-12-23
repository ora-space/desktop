import type { ChatStore } from "@ora/chat";
import type { ContractsClient } from "@ora/contracts";
import { isWrittenByUser } from "../chat/latest-operations";

/**
 * Stops the turn of a session whose project is on a server.
 *
 * Only closing the stream would look like a lost window to the backend, and commands on the server
 * go on in that case. So the backend is told, and the stream ends by itself. It is closed as well
 * while there is nothing to tell the agent yet, because then it may still be starting.
 */
export async function stopRemoteTurn(
  client: ContractsClient,
  chatStore: ChatStore,
  sessionId: string,
): Promise<void> {
  const turn = chatStore.getState().conversations[sessionId]?.turns.at(-1);
  const isUnderWay =
    turn !== undefined && (turn.items.length > 0 || !isWrittenByUser(turn));
  try {
    await client.session.cancelPrompt({ sessionId });
    if (isUnderWay) return;
  } catch {
    // Closing the stream is the other way to end the turn.
  }
  chatStore.getState().stopGeneration(sessionId);
}
