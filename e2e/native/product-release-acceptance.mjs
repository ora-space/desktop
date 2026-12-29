import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { open, readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { openReleaseStream, startRunEvents } from "./product-release-stream.mjs";
import { captureSession, validateEvidencePlan, verifySessionCapture } from "./product-release-evidence.mjs";
import { fixtureChunkText } from "./product-release-fixture.mjs";

const MAX_FRAME_GAP_MS = 200;
const LONG_FRAME_MS = 50;
const ROUND_COUNT = 5;
const MIN_RUN_COUNT = 24;
const MAX_SAMPLE_INTERVAL_MS = 300;
const SUMMARY_INTERVAL_MS = 500;
const samplerPath = fileURLToPath(
  new URL("./product-release-sampler.ps1", import.meta.url),
);

export function assessRound(browser, samples) {
  const covered = samples.length >= 2 && samples[0].atMs <= browser.startedAtMs &&
    samples.at(-1).atMs >= browser.finishedAtMs && samples.every((sample, index) =>
      index === 0 || (sample.atMs > samples[index - 1].atMs &&
        sample.atMs - samples[index - 1].atMs <= MAX_SAMPLE_INTERVAL_MS)
    );
  const measured = samples.filter(({ atMs }) =>
    atMs >= browser.startedAtMs && atMs <= browser.finishedAtMs
  );
  const valid = browser.gaps.length > 0 && measured.length > 0 && !browser.lostForeground &&
    covered && samples.every((sample) =>
      sample.foreground && sample.webviewProcesses > 0
    );
  const maxGapMs = Math.max(0, ...browser.gaps);
  const peak = (key) => Math.max(0, ...measured.map((sample) => sample[key]));
  return {
    valid,
    passed: valid && maxGapMs <= MAX_FRAME_GAP_MS,
    maxGapMs,
    gapsOver50Ms: browser.gaps.filter((gap) => gap > LONG_FRAME_MS).length,
    desktopPeakBytes: peak("desktopWorkingSet"),
    webviewPeakBytes: peak("webviewWorkingSet"),
    combinedPeakBytes: Math.max(
      0,
      ...measured.map((sample) => sample.desktopWorkingSet + sample.webviewWorkingSet),
    ),
  };
}

/** Reject plans that reuse a warm workflow run or omit a product rendering witness. */
export function validatePlan(plan) {
  assert.equal(plan.rounds.length, ROUND_COUNT, "exactly five prepared rounds required");
  const ids = new Set();
  const markers = [];
  for (const round of plan.rounds) {
    assert.ok(round.runIds.length >= MIN_RUN_COUNT, "at least 24 runs per round");
    assert.ok(typeof round.projectId === "string" && round.projectId.trim(),
      "a dedicated fixture projectId is required");
    assert.ok(round.expectedOutputCount > 512, "each fixture run must exceed initial credit");
    assert.ok(["independent_message_ids", "tool_updates"].includes(round.eventShape));
    const { render } = round;
    assert.ok(typeof render?.selector === "string" && render.selector.trim() &&
      typeof render.text === "string" && render.text.trim() &&
      round.runIds.includes(render.runId), "a run bound rendering witness is required");
    const targetKeys = ["nodeId", "nodeRunId"].filter((key) => Object.hasOwn(render, key));
    assert.ok(targetKeys.length === 1 && typeof render[targetKeys[0]] === "string" &&
      render[targetKeys[0]].trim(), "specify exactly one target nodeId or nodeRunId");
    assert.ok(!Object.hasOwn(render, "sessionId"), "sessionId is discovered after starting");
    assert.ok(!markers.some((marker) => marker.includes(render.text) || render.text.includes(marker)),
      "each round must use a distinct output marker");
    markers.push(render.text);
    for (const id of round.runIds) {
      assert.equal(typeof id, "string");
      assert.ok(id.length && !ids.has(id), "each round must consume fresh runs");
      ids.add(id);
    }
  }
}

export function parsePlan(source) {
  const plan = JSON.parse(source.replace(/^\uFEFF/, ""));
  validatePlan(plan);
  return plan;
}

async function eventually(description, check, timeout = 45_000, interval = 100) {
  const deadline = Date.now() + timeout;
  do {
    const result = await check();
    if (result) return result;
    await delay(interval);
  } while (Date.now() < deadline);
  throw new Error(`Timed out: ${description}`);
}

function observeNative(pid, port) {
  const child = spawn("powershell.exe", [
    "-NoProfile", "-NonInteractive", "-File", samplerPath, "-DesktopPid", String(pid),
    "-DebugPort", String(port),
  ], { windowsHide: true, stdio: ["ignore", "pipe", "inherit"] });
  const samples = [];
  let error;
  child.on("error", (reason) => { error = reason; });
  const lines = createInterface({ input: child.stdout });
  lines.on("line", (line) => {
    try { samples.push(JSON.parse(line)); }
    catch (reason) { error = reason; }
  });
  return {
    samples,
    latest() {
      if (error) throw error;
      if (child.exitCode !== null) throw new Error("Native sampler exited");
      return samples.at(-1);
    },
    stop() { lines.close(); child.kill(); },
  };
}

async function connect(port, evaluateTimeoutMs = 12_000) {
  const tabs = await fetch(`http://127.0.0.1:${port}/json/list`, {
    signal: AbortSignal.timeout(2500),
  }).then((response) => response.json());
  const product = tabs.filter((tab) =>
    tab.type === "page" && /^https?:\/\/tauri\.localhost(?:\/|$)/.test(tab.url)
  );
  assert.equal(product.length, 1, "expected exactly one Release product page");
  const endpoint = new URL(product[0].webSocketDebuggerUrl);
  assert.equal(endpoint.protocol, "ws:");
  assert.ok(endpoint.hostname === "127.0.0.1" || endpoint.hostname === "localhost");
  assert.equal(endpoint.port, String(port));
  const socket = new WebSocket(endpoint);
  await once(socket, "open", { signal: AbortSignal.timeout(5000) });
  let id = 0;
  function send(method, params) {
    const request = ++id;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        socket.removeEventListener("message", receive);
        reject(new Error(`CDP request timed out: ${method}`));
      }, method === "Runtime.evaluate" ? evaluateTimeoutMs : 12_000);
      function receive({ data }) {
        const message = JSON.parse(data);
        if (message.id !== request) return;
        clearTimeout(timer);
        socket.removeEventListener("message", receive);
        if (message.error || message.result?.exceptionDetails) {
          reject(new Error(message.result?.exceptionDetails?.exception?.description ??
            message.error?.message ?? "Product JavaScript failed"));
        } else resolve(message.result);
      }
      socket.addEventListener("message", receive);
      socket.send(JSON.stringify({ id: request, method, params }));
    });
  }
  return {
    send,
    async eval(fn, ...args) {
      const encoded = args.map((arg) =>
        typeof arg === "function" ? `(${arg})` : JSON.stringify(arg)
      );
      const response = await send("Runtime.evaluate", {
        expression: `(${fn})(${encoded.join(",")})`,
        awaitPromise: true,
        returnByValue: true,
      });
      return response.result.value;
    },
    close() { socket.close(); },
  };
}

function startFrames() {
  const gaps = [];
  const visible = () => document.visibilityState === "visible" && document.hasFocus();
  let lostForeground = !visible();
  let prior;
  let handle;
  const startedAtMs = Date.now();
  const mark = () => { lostForeground ||= !visible(); };
  const blur = () => { lostForeground = true; };
  const tick = (at) => {
    mark();
    if (prior !== undefined) gaps.push(at - prior);
    prior = at;
    handle = requestAnimationFrame(tick);
  };
  addEventListener("blur", blur);
  document.addEventListener("visibilitychange", mark);
  handle = requestAnimationFrame(tick);
  window.__oraReleaseBenchFinish = () => {
    mark();
    cancelAnimationFrame(handle);
    removeEventListener("blur", blur);
    document.removeEventListener("visibilitychange", mark);
    delete window.__oraReleaseBenchFinish;
    return { gaps, lostForeground, startedAtMs, finishedAtMs: Date.now() };
  };
  return new Promise((resolve) => requestAnimationFrame(() => resolve(!lostForeground)));
}

export async function measureRound(cdp, native, run) {
  const sampleStart = Math.max(0, native.samples.length - 1);
  let browser;
  let error;
  let collectionError;
  try {
    const start = native.latest();
    assert.ok(start?.foreground && start.webviewProcesses > 0, "Release window must already be foreground");
    assert.ok(await cdp.eval(startFrames), "product document is not visible and focused");
    await run();
  } catch (reason) {
    error = String(reason);
  }
  try {
    browser = await cdp.eval(async () => {
      const finish = window.__oraReleaseBenchFinish;
      if (!finish) return null;
      // Keep a final paint when available without losing the samples after a blur.
      if (document.visibilityState === "visible" && document.hasFocus()) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
      }
      return finish();
    });
    if (browser) {
      await eventually("native sample at end of frame interval", () =>
        native.latest()?.atMs >= browser.finishedAtMs, 1000);
    }
  } catch (reason) {
    collectionError = String(reason);
  }
  const samples = native.samples.slice(sampleStart);
  if (browser) {
    while (samples.length > 2 && samples[1].atMs <= browser.startedAtMs) samples.shift();
    const endIndex = samples.findIndex((sample) => sample.atMs >= browser.finishedAtMs);
    if (endIndex >= 0) samples.length = endIndex + 1;
  }
  const metrics = assessRound(browser ?? { gaps: [], lostForeground: true }, samples);
  if (error || collectionError) {
    metrics.valid = false;
    metrics.passed = false;
  }
  return { ...metrics, browser, samples, error, collectionError };
}

export function renderedSessions(root, render) {
  return [...root.querySelectorAll("[data-session-transcript]")].flatMap((transcript) => {
    const sessionId = transcript.getAttribute("data-session-transcript");
    const rendered = [...transcript.querySelectorAll(render.selector)].some((element) =>
      element.closest("[data-session-transcript]") === transcript &&
      element.getClientRects().length > 0 &&
      element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) &&
      element.textContent.includes(render.text)
    );
    return sessionId && rendered ? [sessionId] : [];
  });
}

async function readRunSummaries({ projectId, runIds }) {
  const { runs } = await window.__TAURI_INTERNALS__.invoke("list_workflow_runs", {
    request: { projectId },
  });
  const expected = new Set(runIds);
  return runs.filter((run) => run.projectId === projectId && expected.has(run.id)).map(
    ({ id, status, startedAt, finishedAt }) => ({ id, status, startedAt, finishedAt }),
  );
}

export function resolveRenderBinding(nodes, render) {
  const matches = nodes.filter((node) => node.runId === render.runId &&
    (render.nodeRunId === undefined ? node.nodeId === render.nodeId : node.id === render.nodeRunId)
  );
  assert.equal(matches.length, 1, "expected exactly one target node execution in this run");
  const [node] = matches;
  assert.ok(node.id && node.status === "succeeded" && node.sessionId,
    "target node execution did not succeed with a bound session");
  assert.ok(!nodes.some((other) => other !== node && other.sessionId === node.sessionId),
    "target session is shared by multiple node executions");
  return { runId: node.runId, nodeRunId: node.id, sessionId: node.sessionId };
}

async function readRunDetail(runId) {
  const { run, projectId, nodes, failedAttempts } = await window.__TAURI_INTERNALS__.invoke(
    "get_workflow_run", { request: { runId } },
  );
  return { id: run.id, status: run.status, projectId, failedAttempts, nodes: nodes.map(
    ({ id, runId, nodeId, sessionId, status, error, startedAt, payload }) => {
      const { auto_retry, retry_chain } = payload == null ? {} : (JSON.parse(payload) ?? {});
      return { id, runId, nodeId, sessionId, status, error, startedAt,
        autoRetry: auto_retry, retryChain: retry_chain };
    },
  ) };
}

export async function runRound(cdp, native, round) {
  const { projectId, runIds, render } = round;
  const scope = { projectId, runIds };
  const evidence = { projectId, render, observedSessions: [], runs: [], runAttempts: [] };
  const observed = new Map();
  let subscribed = false;
  try {
    const prepared = await cdp.eval(readRunSummaries, scope);
    assert.ok(new Set(prepared.map(({ id }) => id)).size === runIds.length &&
      prepared.length === runIds.length && prepared.every(({ status, startedAt, finishedAt }) =>
        status === "pending" && startedAt === null && finishedAt === null
      ), "all fixture runs must be fresh and pending in the dedicated project");
    await cdp.eval(startRunEvents, runIds, openReleaseStream);
    subscribed = true;
    await eventually("ready workflow invalidation stream", () =>
      cdp.eval(() => window.__oraReleaseRunEvents.read().ready), 5000);
  } catch (reason) {
    if (subscribed) await stopRunEvents(cdp).catch(() => {});
    return { ...assessRound({ gaps: [], lostForeground: true }, []),
      samples: [], evidence, diagnosticOnly: true, error: String(reason) };
  }

  let workloadRequested = false;
  const attempt = await measureRound(cdp, native, async () => {
    workloadRequested = true;
    // Production invocation starts the same prepared workflows used by the product sidebar.
    await cdp.eval((ids) => Promise.all(ids.map((runId) =>
      window.__TAURI_INTERNALS__.invoke("start_workflow_run", { request: { runId } })
    )), runIds);
    for (const action of round.openConversation ?? []) {
      const point = await eventually("visible product conversation control", async () => {
        assert.ok(native.latest()?.foreground, "foreground lost before product input");
        return cdp.eval(({ selector, text }) => {
          if (!document.hasFocus() || document.visibilityState !== "visible") return null;
          const target = [...document.querySelectorAll(selector)].find((element) =>
            element.getClientRects().length && !element.disabled &&
            (text === undefined || element.textContent.trim() === text)
          );
          if (!target) return null;
          target.scrollIntoView({ block: "nearest" });
          const rect = target.getBoundingClientRect();
          return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
        }, action);
      });
      for (const type of ["mousePressed", "mouseReleased"]) {
        assert.ok(native.latest()?.foreground, "foreground lost before product input");
        await cdp.send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
      }
    }
    await eventually("rendered output and successful event-driven workflow summaries", async () => {
      assert.ok(native.latest()?.foreground, "foreground lost during workflow measurement");
      const observation = await cdp.eval(async function observeRound(scope, render, readRuns, findSessions) {
        const events = window.__oraReleaseRunEvents.read();
        const runs = events.refresh ? await readRuns(scope) : null;
        const sessions = findSessions(document, render);
        return { events, runs, sessions, atMs: Date.now() };
      }, scope, render, readRunSummaries, renderedSessions);
      evidence.workflowEvents = observation.events;
      if (observation.runs) evidence.runs = observation.runs;
      for (const sessionId of observation.sessions) {
        if (!observed.has(sessionId)) observed.set(sessionId, observation.atMs);
      }
      const failures = evidence.runs.filter(({ status }) => status === "failed" || status === "cancelled");
      assert.equal(failures.length, 0, "fixture workflow failed or was cancelled");
      return observed.size > 0 && evidence.runs.length === runIds.length &&
        new Set(evidence.runs.map(({ id }) => id)).size === runIds.length &&
        observation.events.invalidatedRunIds.length === runIds.length &&
        evidence.runs.every(({ status }) => status === "succeeded");
    }, 45_000, SUMMARY_INTERVAL_MS);
  });

  try {
    // Verify the subscription remained alive through the final browser/native samples.
    await stopRunEvents(cdp);
  } catch (reason) {
    attempt.error ??= String(reason);
  }
  evidence.observedSessions = [...observed].map(([sessionId, atMs]) => ({ sessionId, atMs }));
  let targetNodes;
  if (workloadRequested && attempt.browser && !attempt.collectionError) {
    const expectedSuccess = !attempt.error;
    // Detail reads can be expensive. The browser and native end samples must already be in hand.
    for (const runId of runIds) {
      try {
        const detail = await cdp.eval(readRunDetail, runId);
        assert.ok(detail.id === runId && detail.projectId === projectId &&
          detail.nodes.every((node) => node.runId === runId), "unexpected workflow detail identity");
        assert.ok(!expectedSuccess || detail.status === "succeeded",
          "workflow status changed after the sampling window");
        assert.ok(Array.isArray(detail.failedAttempts), "workflow failure history unavailable");
        const automaticRetries = detail.nodes.filter(({ autoRetry }) => autoRetry !== undefined)
          .map(({ id, nodeId, autoRetry, retryChain, startedAt }) => ({
            nodeRunId: id, nodeId, retry: autoRetry.retry, maxRetries: autoRetry.max_retries,
            priorNodeRunIds: retryChain, startedAt,
          }));
        const failedNodes = detail.nodes.filter(({ status }) =>
          status === "failed" || status === "failedHandled"
        ).map(({ id, nodeId, status, error }) => ({ nodeRunId: id, nodeId, status, error }));
        evidence.runAttempts.push({ runId, status: detail.status,
          failedAttempts: detail.failedAttempts, automaticRetries, failedNodes });
        if (runId === render.runId) targetNodes = detail.nodes;
      } catch (reason) {
        evidence.runAttempts.push({ runId, error: String(reason) });
        attempt.error ??= `Workflow attempt evidence unavailable for ${runId}: ${reason}`;
      }
    }
  }
  if (!attempt.error && !attempt.collectionError) {
    try {
      evidence.binding = resolveRenderBinding(targetNodes, render);
      const atMs = observed.get(evidence.binding.sessionId);
      assert.ok(observed.size === 1 && attempt.browser && atMs >= attempt.browser.startedAtMs &&
        atMs <= attempt.browser.finishedAtMs, "marker was not uniquely rendered in the bound session during measurement");
    } catch (reason) {
      attempt.error = String(reason);
    }
  }
  if (attempt.error) {
    attempt.valid = false;
    attempt.passed = false;
  }
  return { ...attempt, evidence, diagnosticOnly: !attempt.valid };
}

async function stopRunEvents(cdp) {
  await cdp.eval(async () => {
    const events = window.__oraReleaseRunEvents;
    if (!events) throw new Error("Workflow event subscription is missing");
    delete window.__oraReleaseRunEvents;
    try {
      events.read();
    } finally {
      await events.close();
    }
  });
}

// Reserve the destination before the callback starts the sampler or any fixture workloads.
export async function collectToNewReport(output, collect) {
  const report = await open(output, "wx");
  try {
    const result = await collect();
    await report.writeFile(JSON.stringify(result, null, 2) + "\n");
    return result;
  } finally {
    await report.close();
  }
}

async function collectReport(pid, port, plan, executableSha256) {
  const result = {
    baseline: plan.baseline,
    executableSha256,
    maxAllowedGapMs: MAX_FRAME_GAP_MS,
    workflowStatusSource: "workflow_run_invalidated",
    workflowObservationIntervalMs: SUMMARY_INTERVAL_MS,
    verifiesOutputCount: false,
    verifiesHistoryTransition: false,
    verifiesNodeRecovery: false,
    rounds: [],
  };
  const native = observeNative(pid, port);
  let cdp;
  try {
    await eventually("native window and WebView sampling", () => native.latest(), 8000);
    assert.ok(native.latest().foreground, "Release window is not currently foreground; no activation attempted");
    cdp = await connect(port);
    for (const round of plan.rounds) {
      const attempt = await runRound(cdp, native, round);
      result.rounds.push(attempt);
      if (attempt.error || attempt.collectionError) {
        result.error = attempt.error ?? attempt.collectionError;
        break;
      }
    }
  } catch (error) {
    result.error = String(error);
  } finally {
    result.frameGatePassed = result.rounds.length === ROUND_COUNT &&
      result.rounds.every((round) => round.passed);
    native.stop();
    cdp?.close();
  }
  return result;
}

async function collectSessionEvidence(pid, port, plan, executableSha256) {
  const result = { executableSha256, sessions: [], verified: false };
  const native = observeNative(pid, port);
  let cdp;
  try {
    // The sampler verifies the loopback listener's process ownership before emitting.
    await eventually("target WebView2 debug listener", () => native.latest(), 8000);
    cdp = await connect(port, 100_000);
    const captured = new Set();
    for (const entry of plan.sessions) {
      const row = { requested: entry };
      result.sessions.push(row);
      try {
        let { sessionId } = entry;
        if (!sessionId) {
          const detail = await cdp.eval(readRunDetail, entry.runId);
          assert.ok(detail.id === entry.runId && detail.projectId === entry.projectId,
            "unexpected fixture run identity");
          row.binding = resolveRenderBinding(detail.nodes, entry);
          sessionId = row.binding.sessionId;
        }
        assert.ok(!captured.has(sessionId), "more than one fixture entry resolves to this session");
        captured.add(sessionId);
        const request = { sessionId, phases: entry.phases };
        row.capture = await cdp.eval(captureSession, request, openReleaseStream, fixtureChunkText);
        row.counts = verifySessionCapture(request, row.capture);
      } catch (reason) {
        row.error = String(reason);
      }
    }
    result.verified = result.sessions.every((row) => row.counts);
  } catch (reason) {
    result.error = String(reason);
  } finally {
    native.stop();
    cdp?.close();
  }
  return result;
}

async function main() {
  const [pidText, portText, fixturePath, output, executableSha256, mode] = process.argv.slice(2);
  const pid = Number(pidText);
  const port = Number(portText);
  assert.ok(process.platform === "win32", "Windows Release benchmark only");
  assert.ok(Number.isInteger(pid) && pid > 0);
  assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
  assert.match(executableSha256 ?? "", /^[0-9a-f]{64}$/i,
    "the PowerShell entry point must supply the executable SHA-256");
  if (mode === "session-evidence") {
    const evidencePlan = JSON.parse((await readFile(fixturePath, "utf8")).replace(/^\uFEFF/, ""));
    validateEvidencePlan(evidencePlan);
    const result = await collectToNewReport(output, () =>
      collectSessionEvidence(pid, port, evidencePlan, executableSha256.toLowerCase()));
    assert.ok(result.verified, result.error ?? "one or more session captures did not verify");
    return;
  }
  const plan = parsePlan(await readFile(fixturePath, "utf8"));
  const result = await collectToNewReport(output, () =>
    collectReport(pid, port, plan, executableSha256.toLowerCase()));
  assert.ok(result.frameGatePassed, result.error ?? "one or more rounds failed the foreground/frame gate");
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
