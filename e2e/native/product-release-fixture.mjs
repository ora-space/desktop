import assert from "node:assert/strict";
import { createWriteStream } from "node:fs";
import { resolve } from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { fileURLToPath } from "node:url";

const COUNTS = { throughput: 544, history: 10_240, live: 544, recovery: 544 };

export function fixtureChunkText(id, part) {
  return `${id}:${part} `;
}

// The stdio fixture provider can wrap these native ACP notifications in agent/acp.
// Paired chunks make a rendered message merge independently verifiable.
export function* fixtureNotifications(mode, prefix, sessionId) {
  assert.ok(Object.hasOwn(COUNTS, mode), "choose throughput, history, live or recovery");
  assert.match(prefix, /^[a-zA-Z0-9-]+$/);
  assert.ok(sessionId, "an isolated ACP session ID is required");
  for (let index = 1; index <= COUNTS[mode]; index++) {
    const messageId = `${prefix}-${index}`;
    for (const part of ["first", "second"]) {
      yield {
        jsonrpc: "2.0", method: "session/update",
        params: {
          sessionId,
          update: {
            sessionUpdate: "agent_message_chunk", messageId,
            content: { type: "text", text: fixtureChunkText(messageId, part) },
          },
        },
      };
    }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [mode, prefix, sessionId, destination] = process.argv.slice(2);
  assert.ok(destination, "usage: product-release-fixture.mjs MODE PREFIX ACP_SESSION OUTPUT.jsonl");
  const notifications = fixtureNotifications(mode, prefix, sessionId);
  const first = notifications.next().value;
  const lines = (function* () {
    yield JSON.stringify(first) + "\n";
    for (const notification of notifications) yield JSON.stringify(notification) + "\n";
  })();
  await pipeline(Readable.from(lines), createWriteStream(destination, { flags: "wx" }));
}
