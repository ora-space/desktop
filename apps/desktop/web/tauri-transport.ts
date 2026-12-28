import {
  tauriCommands,
  isTauriStreamOperation,
} from "./tauri-bindings.generated";
import { Channel, invoke } from "@tauri-apps/api/core";
import {
  LocalTransportError,
  RemoteContractError,
  UnknownRemoteError,
  decodeRemoteError,
  type ContractCallOptions,
  type ContractStreamFrame,
  type ContractTransport,
  type ContractTransportRequest,
  type EndpointOperation,
} from "@ora/contracts";

type TauriInvoke = <TResponse>(
  command: string,
  args: Record<string, unknown>,
) => Promise<TResponse>;
type ChannelLike<TEvent> = { onmessage: (event: TEvent) => void };
type ChannelFactory = <TEvent>() => ChannelLike<TEvent>;

type TauriStreamFrame<TEvent> =
  ContractStreamFrame<TEvent> | { type: "batch"; items: TEvent[] };

/**
 * Safety ceiling on queued events if a producer ignores credit backpressure.
 * Set well above the backend's 512-event credit window so normal credit-controlled
 * streams never overflow while still bounding memory against runaway producers.
 */
const MAX_QUEUED_EVENTS = 4096;

/** Replenish backend stream credits after this many events have been consumed. */
const CREDIT_REFILL_THRESHOLD = 128;

function frameEventCount<TEvent>(frame: TauriStreamFrame<TEvent>): number {
  if (frame.type === "batch") return frame.items.length;
  if (frame.type === "data") return 1;
  return 0;
}

/** Creates the Desktop contracts transport backed by unary commands and Tauri IPC channels. */
export function createTauriTransport(
  invokeCommand: TauriInvoke = invoke,
  createChannel: ChannelFactory = () => new Channel(),
): ContractTransport {
  return {
    async send<TResponse>(
      request: ContractTransportRequest,
      options?: ContractCallOptions,
    ): Promise<TResponse> {
      const operation = request.operationName as EndpointOperation;
      if (isTauriStreamOperation(operation)) {
        throw transportError(
          "tauri_invoke_failure",
          `Stream operation ${operation} must use stream()`,
        );
      }
      const command = tauriCommands[operation];
      if (!Object.hasOwn(tauriCommands, operation)) {
        throw transportError(
          "tauri_invoke_failure",
          `Unknown unary operation ${operation}`,
        );
      }

      try {
        return await abortable(
          invokeCommand<TResponse>(command, { request: request.request }),
          options?.signal,
        );
      } catch (error) {
        if (
          error instanceof RemoteContractError ||
          error instanceof UnknownRemoteError ||
          error instanceof LocalTransportError
        )
          throw error;
        if (isAbortError(error))
          throw transportError("cancelled", "Desktop command was cancelled");
        throw normalizeInvokeError(error);
      }
    },
    stream<TEvent>(
      request: ContractTransportRequest,
      options?: ContractCallOptions,
    ): AsyncIterable<TEvent> {
      let consumed = false;
      return {
        [Symbol.asyncIterator](): AsyncIterator<TEvent> {
          if (consumed)
            throw transportError(
              "stream_already_consumed",
              "contract streams can only be consumed once",
            );
          consumed = true;
          return streamFromChannel<TEvent>(
            invokeCommand,
            createChannel,
            request,
            options,
          );
        },
      };
    },
  };
}

/** Starts one private channel stream and cancels its backend registration on every early exit. */
async function* streamFromChannel<TEvent>(
  invokeCommand: TauriInvoke,
  createChannel: ChannelFactory,
  request: ContractTransportRequest,
  options?: ContractCallOptions,
): AsyncGenerator<TEvent> {
  if (options?.signal?.aborted === true)
    throw transportError("cancelled", "Desktop stream was cancelled");
  if (!isTauriStreamOperation(request.operationName))
    throw transportError(
      "tauri_invoke_failure",
      `Unknown stream operation ${request.operationName}`,
    );
  const streamCallId = crypto.randomUUID();
  const channel = createChannel<TauriStreamFrame<TEvent>>();
  // Native file watchers forward their own debounced batches without credits.
  const usesCredits =
    request.operationName === "promptSession" ||
    request.operationName === "loadSession" ||
    request.operationName === "watchAppEvents";
  // Head-pointer queue keeps dequeue amortized O(1) under high-throughput bursts.
  const queue: TauriStreamFrame<TEvent>[] = [];
  let head = 0;
  let queuedEvents = 0;
  let consumedEvents = 0;
  let overflowed = false;
  let ackFailure: { error: unknown } | undefined;
  let wake: (() => void) | undefined;
  const dequeue = (): TauriStreamFrame<TEvent> | undefined => {
    if (head >= queue.length) return undefined;
    const frame = queue[head]!;
    head += 1;
    if (head >= 64 && head * 2 >= queue.length) {
      queue.splice(0, head);
      head = 0;
    }
    return frame;
  };
  const ackConsumed = (count: number) => {
    if (!usesCredits || ackFailure !== undefined) return;
    consumedEvents += count;
    if (consumedEvents < CREDIT_REFILL_THRESHOLD) return;
    const credits = consumedEvents;
    consumedEvents = 0;
    void invokeCommand<void>("ack_contract_stream", {
      streamCallId,
      credits,
    }).catch((error: unknown) => {
      ackFailure ??= { error };
      wake?.();
      wake = undefined;
    });
  };
  channel.onmessage = (frame) => {
    const incoming = frameEventCount(frame);
    if (incoming > 0 && queuedEvents + incoming > MAX_QUEUED_EVENTS) {
      overflowed = true;
      wake?.();
      wake = undefined;
      return;
    }
    queue.push(frame);
    queuedEvents += incoming;
    wake?.();
    wake = undefined;
  };
  const abort = () => {
    // Signal creation too; finally repeats this after startup settles in case IPC delivery raced.
    void invokeCommand<void>("cancel_contract_stream", { streamCallId }).catch(
      () => undefined,
    );
    wake?.();
    wake = undefined;
  };
  options?.signal?.addEventListener("abort", abort, { once: true });

  try {
    await invokeCommand<void>("stream_contract", {
      operationName: request.operationName,
      request: request.request,
      streamCallId,
      onEvent: channel,
    });
    while (true) {
      if (isSignalAborted(options?.signal))
        throw abortError(options?.signal?.reason);
      if (overflowed) {
        throw transportError(
          "stream_queue_overflow",
          "contract stream consumer could not keep up with the backend",
        );
      }
      const frame = dequeue();
      if (frame === undefined) {
        if (ackFailure !== undefined) throw ackFailure.error;
        await new Promise<void>((resolve) => {
          wake = resolve;
        });
        continue;
      }
      if (frame.type === "data") {
        queuedEvents = Math.max(0, queuedEvents - 1);
        yield frame.data;
        ackConsumed(1);
      } else if (frame.type === "batch") {
        queuedEvents = Math.max(0, queuedEvents - frame.items.length);
        for (const item of frame.items) {
          if (isSignalAborted(options?.signal))
            throw abortError(options?.signal?.reason);
          yield item;
          ackConsumed(1);
        }
      } else if (frame.type === "error") {
        throw decodeRemoteError(frame.error);
      } else if (frame.type === "end") {
        return;
      }
    }
  } catch (error) {
    if (
      error instanceof RemoteContractError ||
      error instanceof UnknownRemoteError ||
      error instanceof LocalTransportError
    )
      throw error;
    if (isAbortError(error))
      throw transportError("cancelled", "Desktop stream was cancelled");
    throw normalizeInvokeError(error);
  } finally {
    options?.signal?.removeEventListener("abort", abort);
    channel.onmessage = () => undefined;
    await invokeCommand<void>("cancel_contract_stream", { streamCallId }).catch(
      () => undefined,
    );
  }
}

/** Rejects only the caller wait when a unary call is aborted; backend work is not rolled back. */
function abortable<T>(operation: Promise<T>, signal?: AbortSignal): Promise<T> {
  if (signal === undefined) return operation;
  if (signal.aborted) return Promise.reject(abortError(signal.reason));
  return new Promise<T>((resolve, reject) => {
    const abort = () => reject(abortError(signal.reason));
    signal.addEventListener("abort", abort, { once: true });
    operation
      .then(resolve, reject)
      .finally(() => signal.removeEventListener("abort", abort));
  });
}

function abortError(reason: unknown): DOMException {
  return new DOMException(
    typeof reason === "string" ? reason : "The operation was aborted",
    "AbortError",
  );
}

function isAbortError(error: unknown): boolean {
  return error instanceof DOMException && error.name === "AbortError";
}

function isSignalAborted(signal: AbortSignal | undefined): boolean {
  return signal?.aborted === true;
}

function transportError(
  kind: ConstructorParameters<typeof LocalTransportError>[0],
  message: string,
): LocalTransportError {
  return new LocalTransportError(kind, message);
}

/** Normalizes serialized Rust command errors and opaque Tauri invocation failures. */
export function normalizeInvokeError(error: unknown): Error {
  const decoded = decodeRemoteError(error);
  if (
    !(decoded instanceof LocalTransportError) ||
    decoded.kind !== "malformed_response"
  ) {
    return decoded;
  }
  return new LocalTransportError(
    "tauri_invoke_failure",
    "Desktop command invocation failed",
    error,
  );
}
