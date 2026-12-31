import type { ChatToolCall } from "@ora/chat";
import { collectToolOutputArtifacts } from "./tool-output-paths";

self.onmessage = ({ data }: MessageEvent<ChatToolCall>) => {
  self.postMessage(collectToolOutputArtifacts(data));
};
