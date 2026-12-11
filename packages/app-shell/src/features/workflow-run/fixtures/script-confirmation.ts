import {
  RemoteContractError,
  type PreviewWorkflowRunScriptConfirmationResponse,
} from "@ora/contracts";

export const PREVIEW_WITH_SCRIPTS: PreviewWorkflowRunScriptConfirmationResponse =
  {
    runId: "run-1",
    workflowId: "wf-1",
    workflowOrigin: "file_import",
    requiresConfirmation: true,
    scripts: [
      {
        nodeId: "s1",
        nodeTitle: "Transform Data",
        runtime: "javascript",
        sourceKind: "inline",
        inlineCode: "function main() { return { ok: true }; }",
        filePath: null,
        fileContent: null,
        fileContentTruncated: false,
        fileStatus: "inline",
        args: [],
        inputs: [{ name: "payload", selector: ["start", "input"] }],
        retry: { enabled: true, maxRetries: 2, initialDelaySeconds: 5 },
        executionProfile: { carrier: "local" },
        restrictedEnvironmentKey: null,
        workingDir: "src",
        env: [{ key: "NODE_ENV", value: "test" }],
        timeoutMs: 15000,
        fingerprint: "fp-s1-abc",
        confirmed: false,
      },
      {
        nodeId: "s2",
        nodeTitle: "Run Shell",
        runtime: "bash",
        sourceKind: "workspace_file",
        inlineCode: null,
        filePath: "scripts/build.sh",
        fileContent: "#!/usr/bin/env bash\necho hello",
        fileContentTruncated: false,
        fileStatus: "present",
        args: ["--fast", "two words"],
        inputs: [],
        retry: { enabled: false, maxRetries: 0, initialDelaySeconds: 1 },
        executionProfile: null,
        restrictedEnvironmentKey: null,
        workingDir: null,
        env: [],
        timeoutMs: 60000,
        fingerprint: "fp-s2-def",
        confirmed: false,
      },
    ],
  };

export function scriptConfirmationRequired() {
  return new RemoteContractError(
    {
      code: "workflow_script_origin_blocked",
      params: {},
      requestId: "550e8400-e29b-41d4-a716-446655440002",
    },
    null,
  );
}
