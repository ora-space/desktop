import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, rmdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { runInNewContext } from "node:vm";
import {
  assessRound,
  collectToNewReport,
  measureRound,
  parsePlan,
  renderedSessions,
  resolveRenderBinding,
  runRound,
  validatePlan,
} from "./product-release-acceptance.mjs";

const browser = {
  gaps: [16, 50, 51, 200],
  lostForeground: false,
  startedAtMs: 1000,
  finishedAtMs: 1350,
};

function sample(atMs, desktopWorkingSet, webviewWorkingSet) {
  return { atMs, foreground: true, webviewProcesses: 3, desktopWorkingSet, webviewWorkingSet };
}

const samples = [
  sample(950, 999, 999),
  sample(1050, 90, 25),
  sample(1150, 70, 60),
  sample(1400, 999, 999),
];

test("200 ms is inclusive, the long-frame count excludes 50 ms, and combined memory peaks at one sample", () => {
  assert.deepEqual(assessRound(browser, samples), {
    valid: true,
    passed: true,
    maxGapMs: 200,
    gapsOver50Ms: 2,
    desktopPeakBytes: 90,
    webviewPeakBytes: 60,
    combinedPeakBytes: 130,
  });
  assert.equal(assessRound({ ...browser, gaps: [201] }, samples).passed, false);
});

test("rejects browser blur, loss of native foreground, missing WebView2 processes and incomplete time coverage", () => {
  assert.equal(assessRound({ ...browser, lostForeground: true }, samples).valid, false);
  assert.equal(assessRound(browser, [{ ...samples[0], foreground: false }, ...samples.slice(1)]).valid, false);
  assert.equal(assessRound(browser, [{ ...samples[0], webviewProcesses: 0 }, ...samples.slice(1)]).valid, false);
  assert.equal(assessRound(browser, samples.slice(1)).valid, false);
  assert.equal(assessRound(browser, samples.slice(0, -1)).valid, false);
  assert.equal(assessRound(browser, [samples[0], samples[3]]).valid, false);
  assert.equal(assessRound({ ...browser, startedAtMs: 1200 }, samples.slice(2)).valid, false);
});

function planRound(round) {
  return {
    projectId: "fixture-project",
    runIds: Array.from({ length: 24 }, (_, run) => `${round}-${run}`),
    expectedOutputCount: 513,
    eventShape: "tool_updates",
    render: {
      runId: `${round}-0`,
      nodeId: "response-node",
      selector: "[data-turn-response] p",
      text: `fixture result-${round}`,
    },
  };
}

test("requires five rounds with at least 24 fresh runs and fixture expectations beyond initial credit", () => {
  const rounds = Array.from({ length: 5 }, (_, round) => planRound(round));
  assert.doesNotThrow(() => validatePlan({ rounds }));
  assert.throws(() => validatePlan({ rounds: rounds.slice(1) }), /five prepared rounds/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), { ...rounds[4], expectedOutputCount: 512 }],
  }), /exceed initial credit/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), {
      ...rounds[4], runIds: [...rounds[4].runIds.slice(0, -1), rounds[0].runIds[0]],
    }],
  }), /fresh runs/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), {
      ...rounds[4], render: { ...rounds[4].render, text: rounds[0].render.text },
    }],
  }), /distinct output marker/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), {
      ...rounds[4], render: { ...rounds[4].render, sessionId: "stale-session" },
    }],
  }), /sessionId is discovered/);
  assert.deepEqual(parsePlan("\uFEFF" + JSON.stringify({ rounds })), { rounds });
});

const targetNode = {
  runId: "1-0", nodeId: "response-node", id: "generated-at-start", status: "succeeded",
  sessionId: "bound-after-start",
};

test("resolves only the requested node execution and rejects ambiguous or missing bindings", () => {
  const { render } = planRound(1);
  const sibling = { ...targetNode, nodeId: "sibling", id: "other-node", sessionId: "other-session" };
  const oldRun = { ...targetNode, runId: "old-run", id: "old-node", sessionId: "old-session" };
  assert.deepEqual(resolveRenderBinding([sibling, oldRun, targetNode], render), {
    runId: "1-0", nodeRunId: "generated-at-start", sessionId: "bound-after-start",
  });
  assert.throws(() => resolveRenderBinding([sibling, oldRun], render), /exactly one/);
  assert.throws(() => resolveRenderBinding([targetNode, { ...targetNode, id: "retry" }], render), /exactly one/);
  assert.throws(() => resolveRenderBinding([{ ...targetNode, sessionId: null }], render), /bound session/);
  assert.throws(() => resolveRenderBinding([targetNode, { ...sibling, sessionId: targetNode.sessionId }], render),
    /shared/);
  assert.deepEqual(resolveRenderBinding([targetNode, { ...targetNode, id: "retry", sessionId: "retry" }], {
    runId: "1-0", nodeRunId: "generated-at-start",
  }), { runId: "1-0", nodeRunId: "generated-at-start", sessionId: "bound-after-start" });
});

test("a visible marker is attributed only to its nearest product transcript", () => {
  const outer = { getAttribute: () => "old-session" };
  const inner = { getAttribute: () => "bound-after-start" };
  const marker = {
    textContent: "real marker", getClientRects: () => [{}], closest: () => inner,
    checkVisibility: () => true,
  };
  outer.querySelectorAll = () => [marker];
  inner.querySelectorAll = () => [marker];
  const root = { querySelectorAll: () => [outer, inner] };
  assert.deepEqual(renderedSessions(root, { selector: "p", text: "real marker" }), [inner.getAttribute()]);
  marker.checkVisibility = () => false;
  assert.deepEqual(renderedSessions(root, { selector: "p", text: "real marker" }), []);
});

test("a failed round retains samples collected before the failure", async () => {
  const native = { samples: [samples[0]], latest: () => native.samples.at(-1) };
  const responses = [true, browser];
  const cdp = { eval: async () => responses.shift() };
  const attempt = await measureRound(cdp, native, async () => {
    native.samples.push(...samples.slice(1));
    throw new Error("workflow timed out");
  });
  assert.equal(attempt.passed, false);
  assert.equal(attempt.valid, false);
  assert.equal(attempt.error, "Error: workflow timed out");
  assert.deepEqual(attempt.browser, browser);
  assert.deepEqual(attempt.samples, samples);
});

test("CDP cleanup failure preserves the first error and the native samples", async () => {
  const native = { samples: [samples[0]], latest: () => native.samples.at(-1) };
  const cdp = { eval: async () => {
    if (native.samples.length === 1) return true;
    throw new Error("CDP disconnected");
  } };
  const attempt = await measureRound(cdp, native, async () => {
    native.samples.push(samples[1]);
    throw new Error("foreground lost");
  });
  assert.equal(attempt.valid, false);
  assert.equal(attempt.error, "Error: foreground lost");
  assert.equal(attempt.collectionError, "Error: CDP disconnected");
  assert.equal(attempt.samples.length, 2);
});

function fixtureRound({ renderedSession = targetNode.sessionId, initialStatus = "pending",
  terminalStatus = "succeeded", detailOverrides = {}, streamLoss = false } = {}) {
  const round = planRound(1);
  const native = { samples: [samples[0]], latest: () => native.samples.at(-1) };
  const trace = [];
  const started = new Set();
  let measuring = false;
  let receive;
  let packetIndex = 0;
  const event = (data) => receive({ index: packetIndex++, message: { type: "data", data } });
  const transcript = {
    getAttribute: () => renderedSession,
    querySelectorAll: () => [{
      closest: () => transcript, getClientRects: () => [{}], checkVisibility: () => true,
      textContent: round.render.text,
    }],
  };
  const context = {
    Date: { now: () => 1150 },
    document: { querySelectorAll: () => started.size ? [transcript] : [] },
    crypto: { randomUUID: () => "test-stream" },
    window: { __TAURI_INTERNALS__: {
      transformCallback(callback) { receive = callback; return 17; },
      unregisterCallback(id) { assert.equal(id, 17); trace.push("callback released"); },
      async invoke(command, { request, operationName, onEvent }) {
      if (command === "stream_contract") {
        assert.equal(measuring, false);
        assert.equal(operationName, "watchAppEvents");
        assert.equal(onEvent, "__CHANNEL__:17");
        trace.push("subscribe");
        event({ type: "ready" });
        return {};
      }
      if (command === "cancel_contract_stream") {
        assert.equal(measuring, false);
        trace.push("unsubscribe");
        return {};
      }
      if (command === "list_workflow_runs") {
        assert.equal(request.projectId, round.projectId);
        trace.push(measuring ? "measured summaries" : "preflight summaries");
        const runs = round.runIds.map((id) => ({
          id, projectId: request.projectId, status: started.has(id) ? terminalStatus : initialStatus,
          startedAt: started.has(id) ? 1010 : null, finishedAt: started.has(id) ? 1100 : null,
        }));
        return { runs: [...runs, { id: "outside-round", projectId: request.projectId, status: "failed" },
          { ...runs[0], projectId: "outside-project", status: "failed" }] };
      }
      if (command === "start_workflow_run") {
        assert.equal(measuring, true);
        started.add(request.runId);
        event({ type: "workflow_run_invalidated", run_id: request.runId });
        if (streamLoss && started.size === 24) receive({ index: packetIndex++, end: true });
        return {};
      }
      assert.equal(command, "get_workflow_run");
      assert.equal(measuring, false);
      assert.ok(native.latest().atMs >= browser.finishedAtMs);
      assert.equal(started.size, 24);
      trace.push(`post-window detail ${request.runId}`);
      return {
        run: { id: request.runId, status: terminalStatus },
        projectId: round.projectId,
        nodes: [{ ...targetNode, runId: request.runId }],
        failedAttempts: [],
        ...detailOverrides[request.runId],
      };
    } } },
  };
  const cdp = { eval: async (fn, ...args) => {
    if (fn.name === "startFrames") {
      measuring = true;
      trace.push("frames begin");
      return true;
    }
    if (fn.toString().includes("__oraReleaseBenchFinish")) {
      measuring = false;
      trace.push("frames end");
      native.samples.push(...samples.slice(1));
      return browser;
    }
    const encoded = args.map((arg) => typeof arg === "function" ? `(${arg})` : JSON.stringify(arg));
    const result = await runInNewContext(`(${fn})(${encoded.join(",")})`, context);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  } };
  return { round, native, cdp, trace };
}

test("coalesces invalidations into one measured summary and reads details after sampling", async () => {
  const { cdp, native, round, trace } = fixtureRound();
  const attempt = await runRound(cdp, native, round);
  assert.equal(attempt.error, undefined);
  assert.equal(attempt.passed, true);
  assert.equal(attempt.diagnosticOnly, false);
  assert.deepEqual(attempt.evidence.binding, {
    runId: "1-0", nodeRunId: "generated-at-start", sessionId: "bound-after-start",
  });
  assert.deepEqual(attempt.evidence.observedSessions, [{ sessionId: "bound-after-start", atMs: 1150 }]);
  assert.equal(attempt.evidence.runs.length, 24);
  assert.equal(attempt.evidence.workflowEvents.changes, 24);
  assert.deepEqual(attempt.evidence.runAttempts, round.runIds.map((runId) => ({
    runId, status: "succeeded", failedAttempts: [], automaticRetries: [], failedNodes: [],
  })));
  assert.deepEqual(trace, [
    "preflight summaries", "subscribe", "frames begin", "measured summaries", "frames end",
    "unsubscribe", "callback released",
    ...round.runIds.map((runId) => `post-window detail ${runId}`),
  ]);
});

test("event stream loss keeps the round diagnostic and releases the subscription", async () => {
  const { cdp, native, round, trace } = fixtureRound({ streamLoss: true });
  const attempt = await runRound(cdp, native, round);
  assert.match(attempt.error, /Contract stream ended/);
  assert.equal(attempt.diagnosticOnly, true);
  assert.ok(!trace.includes("measured summaries"));
  assert.ok(trace.includes("callback released"));
});

test("reports both automatic retries and unclassified failed attempts on other runs that succeed", async () => {
  const failure = { nodeRunId: "original", nodeId: targetNode.nodeId, attempt: 1,
    kind: "session_failed", message: "interrupted" };
  const { cdp, native, round } = fixtureRound({ detailOverrides: {
    "1-1": {
      failedAttempts: [failure],
      nodes: [{ ...targetNode, runId: "1-1", startedAt: 1120, payload: JSON.stringify({
        auto_retry: { retry: 1, max_retries: 2 }, retry_chain: ["original"],
      }) }],
    },
    "1-2": { failedAttempts: [{ ...failure, nodeRunId: "unclassified" }] },
  } });
  const attempt = await runRound(cdp, native, round);
  assert.equal(attempt.passed, true);
  assert.deepEqual(attempt.evidence.runAttempts[1], {
    runId: "1-1", status: "succeeded", failedAttempts: [failure], failedNodes: [],
    automaticRetries: [{ nodeRunId: targetNode.id, nodeId: targetNode.nodeId,
      retry: 1, maxRetries: 2, priorNodeRunIds: ["original"], startedAt: 1120 }],
  });
  assert.equal(attempt.evidence.runAttempts[2].failedAttempts.length, 1);
  assert.deepEqual(attempt.evidence.runAttempts[2].automaticRetries, []);
});

test("missing history is recorded as unavailable and other runs retain their evidence", async () => {
  const { cdp, native, round } = fixtureRound({ detailOverrides: {
    "1-1": { failedAttempts: undefined },
  } });
  const attempt = await runRound(cdp, native, round);
  assert.equal(attempt.diagnosticOnly, true);
  assert.equal(attempt.passed, false);
  assert.match(attempt.error, /1-1.*failure history unavailable/);
  assert.deepEqual(attempt.evidence.runAttempts[1], {
    runId: "1-1", error: "AssertionError [ERR_ASSERTION]: workflow failure history unavailable",
  });
  assert.deepEqual(attempt.evidence.runAttempts.at(-1).failedAttempts, []);
});

test("wrong-session output and failed workflows retain samples as diagnostic only", async () => {
  for (const options of [{ renderedSession: "wrong" }, { terminalStatus: "failed" }]) {
    const { cdp, native, round } = fixtureRound(options);
    const attempt = await runRound(cdp, native, round);
    assert.match(attempt.error, /bound session|workflow failed/);
    assert.equal(attempt.valid, false);
    assert.equal(attempt.passed, false);
    assert.equal(attempt.diagnosticOnly, true);
    assert.deepEqual(attempt.samples, samples);
    assert.equal(attempt.evidence.runAttempts.length, round.runIds.length);
  }
});

test("a warm run fails preflight before frames or workload start", async () => {
  const { cdp, native, round, trace } = fixtureRound({ initialStatus: "succeeded" });
  const attempt = await runRound(cdp, native, round);
  assert.match(attempt.error, /fresh and pending/);
  assert.equal(attempt.diagnosticOnly, true);
  assert.deepEqual(trace, ["preflight summaries"]);
});

async function temporaryReport(t) {
  const directory = await mkdtemp(join(tmpdir(), "ora-release-report-"));
  const output = join(directory, "samples.json");
  t.after(async () => {
    await rm(output, { force: true });
    await rmdir(directory);
  });
  return output;
}

test("an existing report prevents collection and retains its original bytes", async (t) => {
  const output = await temporaryReport(t);
  await writeFile(output, "prior evidence");
  await assert.rejects(collectToNewReport(output, () => assert.fail("collection started")), {
    code: "EEXIST",
  });
  assert.equal(await readFile(output, "utf8"), "prior evidence");
});

test("concurrent collections cannot claim the same report before it has been written", async (t) => {
  const output = await temporaryReport(t);
  const started = Promise.withResolvers();
  const finish = Promise.withResolvers();
  const first = collectToNewReport(output, () => {
    started.resolve();
    return finish.promise;
  });
  try {
    await Promise.race([started.promise, first]);
    await assert.rejects(collectToNewReport(output, () => assert.fail("second collection started")), {
      code: "EEXIST",
    });
  } finally {
    finish.resolve({ rounds: [1] });
    await first;
  }
  assert.deepEqual(JSON.parse(await readFile(output, "utf8")), { rounds: [1] });
});
