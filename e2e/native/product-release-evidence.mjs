import assert from "node:assert/strict";

export function validateEvidencePlan(plan) {
  assert.ok(Array.isArray(plan.sessions) && plan.sessions.length, "specify synthetic sessions");
  const selections = new Set();
  for (const { sessionId, projectId, runId, nodeId, phases } of plan.sessions) {
    const hasText = (value) => typeof value === "string" && value.length > 0;
    if (sessionId === undefined) {
      assert.ok([projectId, runId, nodeId].every(hasText), "specify project, run and node IDs");
    }
    const selection = sessionId === undefined ? JSON.stringify([projectId, runId, nodeId]) : sessionId;
    assert.ok(hasText(selection) && !selections.has(selection), "use distinct synthetic sessions");
    selections.add(selection);
    assert.ok(phases?.length && phases.length <= 2, "specify one or two ordered phases");
    const prefixes = new Set();
    for (const { prefix, count, source } of phases) {
      assert.match(prefix, /^[a-zA-Z0-9-]+$/);
      assert.ok(!prefixes.has(prefix), "phase prefixes must be distinct");
      prefixes.add(prefix);
      assert.ok(Number.isInteger(count) && count > 512 && count <= 10_240);
      assert.ok(source === "history" || source === "live");
    }
    if (phases.length === 2) {
      assert.deepEqual(phases.map(({ source }) => source), ["history", "live"]);
      assert.ok(phases[0].count >= 10_000, "history-to-live requires at least 10,000 history IDs");
    }
  }
}

// In the page, capture only identifiers and synthetic counters, never chat text.
export async function captureSession({ sessionId, phases }, openStream, chunkText) {
  const records = [];
  const limit = phases.reduce((sum, { count }) => sum + count * 4, 100);
  const subscription = await openStream("loadSession", { sessionId }, (event) => {
    const atMs = Date.now();
    if (records.length >= limit) throw new Error("Synthetic session exceeded the capture limit");
    if (event.type === "session_update" && event.update.sessionUpdate === "agent_message_chunk") {
      const { messageId: id, content } = event.update;
      const first = chunkText(id, "first");
      const second = chunkText(id, "second");
      const text = content.type === "text" ? content.text : undefined;
      const part = text === first ? "first" : text === second ? "second" :
        text === first + second ? "merged" : "other";
      records.push({ atMs, id: id ?? null, part,
        recorded: event.recordedAt !== undefined, seq: event.seq ?? null });
    } else if (event.type === "turn_ended" || event.type === "completed" ||
               event.type === "history_notice") {
      records.push({ atMs, type: event.type, stopReason: event.stopReason,
        recorded: event.recordedAt !== undefined, seq: event.seq ?? null });
    }
  });
  let error;
  try {
    const deadline = Date.now() + 90_000;
    while (!subscription.ended && !subscription.error && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    error = subscription.error ?? (subscription.ended ? undefined : "Session capture timed out");
  } finally {
    try { await subscription.close(); } catch (reason) { error ??= String(reason); }
  }
  return { sessionId, records, error };
}

export function verifySessionCapture({ phases, sessionId }, capture) {
  assert.equal(capture.sessionId, sessionId, "capture session mismatch");
  assert.ok(!capture.error, capture.error);
  assert.ok(!capture.records.some(({ type }) => type === "history_notice"), "history produced a notice");
  assert.equal(capture.records.filter(({ type }) => type === "completed").length, 1);
  assert.equal(capture.records.at(-1)?.type, "completed", "capture did not reach completion");
  const terminalIndex = capture.records.findLastIndex(({ type }) => type === "turn_ended");
  const terminal = capture.records[terminalIndex];
  assert.ok(terminal?.stopReason === "end_turn" &&
    terminalIndex > capture.records.findLastIndex(({ id }) => id !== undefined),
    "expected a successful turn terminal after the last message ID");
  if (phases.at(-1).source === "live") {
    assert.ok(!terminal.recorded && terminal.seq == null, "expected a live turn terminal");
  }

  const counts = phases.map(({ source }) => ({ source, ids: 0, chunks: 0 }));
  const seen = new Set();
  const partsById = new Map();
  let phaseIndex = 0;
  let previous;
  let lastSeq = -1;
  for (const record of capture.records) {
    if (record.seq != null) {
      assert.ok(record.seq > lastSeq, "session sequence repeated or reversed");
      lastSeq = record.seq;
    }
    if (record.id === undefined) continue;
    assert.ok(record.id, "synthetic update has no message ID");
    if (counts[phaseIndex].ids === phases[phaseIndex].count && previous !== record.id) phaseIndex++;
    const phase = phases[phaseIndex];
    const history = phase?.source === "history";
    // Pending replay records have a sequence even though their wall-clock stamp is absent.
    assert.ok(phase && record.recorded === history && (record.seq != null) === history,
      "unexpected event source");
    const parts = partsById.get(record.id) ?? { history, parts: [] };
    parts.parts.push(record.part);
    partsById.set(record.id, parts);
    const count = counts[phaseIndex];
    count.chunks++;
    if (previous === record.id) continue;
    assert.ok(!seen.has(record.id), "message ID repeated after a different message");
    assert.equal(record.id, `${phase.prefix}-${++count.ids}`, "message ID missing or out of order");
    seen.add(record.id);
    previous = record.id;
  }
  assert.deepEqual(counts.map(({ ids }) => ids), phases.map(({ count }) => count));
  for (const [id, { history, parts }] of partsById) {
    if (history && parts.length === 1 && parts[0] === "merged") continue;
    if (!history) assert.equal(parts.length, 2, `unexpected live chunk count for ${id}`);
    assert.deepEqual(parts, ["first", "second"], `unexpected fixture content for ${id}`);
  }
  return counts;
}
