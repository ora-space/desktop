import { decodeFrames, encodeFrame } from "./transport.ts";
import type { JsonValue } from "./json.ts";

const out = Deno.stdout.writable.getWriter();
const send = (frame: Record<string, JsonValue>) =>
  out.write(encodeFrame({ jsonrpc: "2.0", ...frame }));
const acp = (frame: Record<string, JsonValue>) =>
  send({ method: "agent/acp", params: { jsonrpc: "2.0", ...frame } });

await send({
  method: "ora/register",
  params: {
    methods: ["agent/start", "agent/stop", "agent/list_models"],
    emits: ["agent/acp"],
  },
});

let held: JsonValue;
for await (const input of decodeFrames(Deno.stdin.readable)) {
  const message = input as Record<string, JsonValue>;
  if (message.method === "ora/shutdown") break;
  if (message.method !== "agent/acp") {
    if (message.id === undefined) continue;
    const result =
      message.method === "agent/start"
        ? { protocol: "acp", acpVersion: 1 }
        : message.method === "agent/list_models"
          ? { models: [] }
          : {};
    await send({ id: message.id, result });
    continue;
  }
  const request = message.params as Record<string, JsonValue>;
  const params = request.params as Record<string, JsonValue>;
  if (request.method === "initialize") {
    await acp({ id: request.id, result: { protocolVersion: 1 } });
  } else if (request.method === "session/new") {
    await acp({ id: request.id, result: { sessionId: "prompt-fixture" } });
  } else if (request.method === "session/prompt") {
    const prompt = JSON.stringify(params.prompt);
    const slow = prompt.includes("slow consumer");
    const hold = prompt.includes("hold");
    const updates = slow ? 5000 : hold ? 1 : 1024;
    for (let index = 0; index < updates; index += 1) {
      await acp({
        method: "session/update",
        params: {
          sessionId: params.sessionId,
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: String(index) },
          },
        },
      });
      // Pace the ACP input burst while the test keeps WebView acknowledgements paused.
      if ((index + 1) % 32 === 0) {
        await new Promise<void>((resolve) => setTimeout(resolve, 10));
      }
    }
    if (hold) held = request.id;
    else await acp({ id: request.id, result: { stopReason: "end_turn" } });
  } else if (request.method === "session/cancel" && held !== undefined) {
    await acp({ id: held, result: { stopReason: "cancelled" } });
    held = undefined;
  }
}
