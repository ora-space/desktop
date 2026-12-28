import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const MAX_FRAME_GAP_MS = 200;
const LONG_FRAME_MS = 50;
const ROUND_COUNT = 5;
const MIN_RUN_COUNT = 24;
const MAX_SAMPLE_INTERVAL_MS = 300;
const samplerPath = fileURLToPath(
  new URL("./product-release-sampler.ps1", import.meta.url),
);

export function assessRound(browser, samples) {
  const covered = samples.length >= 2 && samples[0].atMs <= browser.startedAtMs &&
    samples.at(-1).atMs >= browser.finishedAtMs && samples.every((sample, index) =>
      index === 0 || (sample.atMs > samples[index - 1].atMs &&
        sample.atMs - samples[index - 1].atMs <= MAX_SAMPLE_INTERVAL_MS)
    );
  const valid = browser.gaps.length > 0 && !browser.lostForeground &&
    covered && samples.every((sample) =>
      sample.foreground && sample.webviewProcesses > 0
    );
  const maxGapMs = Math.max(0, ...browser.gaps);
  const peak = (key) => Math.max(0, ...samples.map((sample) => sample[key]));
  return {
    valid,
    passed: valid && maxGapMs <= MAX_FRAME_GAP_MS,
    maxGapMs,
    gapsOver50Ms: browser.gaps.filter((gap) => gap > LONG_FRAME_MS).length,
    desktopPeakBytes: peak("desktopWorkingSet"),
    webviewPeakBytes: peak("webviewWorkingSet"),
    combinedPeakBytes: Math.max(
      0,
      ...samples.map((sample) => sample.desktopWorkingSet + sample.webviewWorkingSet),
    ),
  };
}

/** Reject plans that reuse a warm workflow run or omit a product rendering witness. */
export function validatePlan(plan) {
  assert.equal(plan.rounds.length, ROUND_COUNT, "exactly five prepared rounds required");
  const ids = new Set();
  const markers = new Set();
  for (const round of plan.rounds) {
    assert.ok(round.runIds.length >= MIN_RUN_COUNT, "at least 24 runs per round");
    assert.ok(round.expectedOutputCount > 512, "each fixture run must exceed initial credit");
    assert.ok(["independent_message_ids", "tool_updates"].includes(round.eventShape));
    const { render } = round;
    assert.ok(render?.selector && typeof render.text === "string" && render.text.trim() &&
      typeof render.sessionId === "string" && render.sessionId.length &&
      round.runIds.includes(render.runId), "a session and run bound rendering witness is required");
    assert.ok(!markers.has(render.text), "each round must use a distinct output marker");
    markers.add(render.text);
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

async function eventually(description, check, timeout = 45_000) {
  const deadline = Date.now() + timeout;
  do {
    const result = await check();
    if (result) return result;
    await delay(100);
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

async function connect(port) {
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
      }, 12_000);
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

export function hasRenderedWitness(root, states, render) {
  const state = states.find(({ run }) => run.id === render.runId);
  if (!state?.nodes.some((node) => node.sessionId === render.sessionId)) return false;
  const transcripts = root.querySelectorAll("[data-session-transcript]");
  return [...transcripts].some((transcript) =>
    transcript.getAttribute("data-session-transcript") === render.sessionId &&
    [...transcript.querySelectorAll(render.selector)].some((element) =>
      element.getClientRects().length > 0 && element.textContent.includes(render.text)
    )
  );
}

async function runRound(cdp, native, round) {
  return measureRound(cdp, native, async () => {
    // Production invocation starts the same prepared workflows used by the product sidebar.
    await cdp.eval((ids) => Promise.all(ids.map((runId) =>
      window.__TAURI_INTERNALS__.invoke("start_workflow_run", { request: { runId } })
    )), round.runIds);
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
    await eventually("actual rendered output and terminal workflow states", async () => {
      assert.ok(native.latest()?.foreground, "foreground lost during workflow measurement");
      return cdp.eval(async ({ runIds, render }, hasWitness) => {
        const states = await Promise.all(runIds.map((runId) =>
          window.__TAURI_INTERNALS__.invoke("get_workflow_run", { request: { runId } })
        ));
        const failures = states.filter((state) => state.run.status === "failed");
        if (failures.length) throw new Error(`${failures.length} fixture workflows failed`);
        return states.every((state) => state.run.status === "succeeded") &&
          hasWitness(document, states, render);
      }, round, hasRenderedWitness);
    });
  });
}

async function main() {
  const [pidText, portText, fixturePath, output] = process.argv.slice(2);
  const pid = Number(pidText);
  const port = Number(portText);
  assert.ok(process.platform === "win32", "Windows Release benchmark only");
  assert.ok(Number.isInteger(pid) && pid > 0);
  assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
  const plan = parsePlan(await readFile(fixturePath, "utf8"));
  const result = {
    baseline: plan.baseline,
    maxAllowedGapMs: MAX_FRAME_GAP_MS,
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
    await writeFile(output, JSON.stringify(result, null, 2) + "\n");
  }
  assert.ok(result.frameGatePassed, result.error ?? "one or more rounds failed the foreground/frame gate");
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
