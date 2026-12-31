import type { ChatToolCall } from "@ora/chat";
import { collectToolOutputArtifacts } from "./tool-output-paths";

export interface ToolOutputRequest {
  tool: ChatToolCall;
  matchCase: boolean;
}

self.onmessage = ({ data }: MessageEvent<ToolOutputRequest>) => {
  self.postMessage(collectToolOutputArtifacts(data.tool, data.matchCase));
};
