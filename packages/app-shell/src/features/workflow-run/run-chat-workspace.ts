import { createContext } from "react";
import type { WorkspaceReviewContext } from "../workspace/workspace-review-layout";

/** Bind the node transcript to the run's Files panel, never the sidebar selection. */
export const RunChatWorkspace = createContext<WorkspaceReviewContext>({
  kind: "none",
});
