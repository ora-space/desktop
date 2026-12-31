// Runs inside the dedicated product page through CDP. Mirrors Tauri Channel's indexed
// delivery and the Desktop contract transport's credit and cancellation protocol.
export async function openReleaseStream(operationName, request, onData) {
  const ipc = window.__TAURI_INTERNALS__;
  const streamCallId = crypto.randomUUID();
  const pending = new Map();
  let nextIndex = 0;
  let consumed = 0;
  let error = null;
  let stopped = false;
  let ended = false;
  const fail = (reason) => { error ??= String(reason); };
  const callbackId = ipc.transformCallback((packet) => {
    if (stopped || ended || error || packet.index < nextIndex) return;
    pending.set(packet.index, packet);
    if (pending.size > 512) {
      fail("Tauri channel exceeded its pending packet limit");
      return;
    }
    while (pending.has(nextIndex) && !error) {
      const { end, message } = pending.get(nextIndex);
      pending.delete(nextIndex++);
      if (end || message.type === "end") {
        ended = true;
        break;
      }
      if (message.type === "error") {
        fail(JSON.stringify(message.error));
        continue;
      }
      if (message.type !== "batch" && message.type !== "data") {
        fail("Unexpected contract stream frame");
        break;
      }
      const items = message.type === "batch" ? message.items : [message.data];
      try {
        for (const item of items) onData(item);
      } catch (reason) {
        fail(reason);
      }
      consumed += items.length;
      if (consumed >= 128 && !error) {
        const credits = consumed;
        consumed = 0;
        void ipc.invoke("ack_contract_stream", { streamCallId, credits }).catch(fail);
      }
    }
  });
  const close = async () => {
    stopped = true;
    pending.clear();
    try {
      await ipc.invoke("cancel_contract_stream", { streamCallId });
    } finally {
      ipc.unregisterCallback(callbackId);
    }
  };
  try {
    await ipc.invoke("stream_contract", {
      operationName, request, streamCallId, onEvent: `__CHANNEL__:${callbackId}`,
    });
  } catch (reason) {
    await close().catch(() => {});
    throw reason;
  }
  return { get error() { return error; }, get ended() { return ended; }, close };
}

export async function startRunEvents(runIds, openStream) {
  const expected = new Set(runIds);
  const dirty = new Set();
  const invalidated = new Set();
  let ready = false;
  let changes = 0;
  const subscription = await openStream("watchAppEvents", {}, (event) => {
    if (event.type === "ready") ready = true;
    if (event.type === "workflow_run_invalidated" && expected.has(event.run_id)) {
      dirty.add(event.run_id);
      invalidated.add(event.run_id);
      changes++;
    }
  });
  window.__oraReleaseRunEvents = {
    close: subscription.close,
    read() {
      if (subscription.error) throw new Error(subscription.error);
      if (subscription.ended) throw new Error("Contract stream ended");
      const snapshot = { ready, refresh: dirty.size > 0, changes,
        invalidatedRunIds: [...invalidated] };
      dirty.clear();
      return snapshot;
    },
  };
}
