import {
  decodeRemoteError,
  LocalTransportError,
  RemoteContractError,
  UnknownRemoteError,
  localTransportErrorKinds,
  publicErrorSchema,
  workflowDebugReasonSchema,
} from "@ora/contracts";
import { afterEach, describe, expect, it } from "vitest";
import { activeLocale, appI18n, translationResources } from "./i18n-instance";
import {
  describeChatError,
  hasDiagnosticRequestId,
  localizeContractError,
} from "./contract-error";

const interpolationFields = (text: string): string[] =>
  [...text.matchAll(/{{(\w+)}}/g)].map((match) => match[1]).sort();

afterEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

describe("contract error translations", () => {
  it.each([
    ["zh-CN", "「Review, publish」、「Check」"],
    ["en-US", "“Review, publish”, “Check”"],
  ] as const)(
    "keeps commas inside executor repair titles in %s",
    async (locale, expected) => {
      await appI18n.changeLanguage(locale);
      const error = new RemoteContractError(
        {
          code: "workflow_executor_required",
          params: { nodes: ["Review, publish", "Check"] },
          requestId: "00000000-0000-4000-8000-000000000001",
        },
        {},
      );
      expect(localizeContractError(error, appI18n.t)).toContain(expected);
    },
  );
  it("explains an installation admission rejection instead of presenting an occupied worktree", () => {
    const error = new RemoteContractError(
      {
        code: "workspace_busy",
        params: {
          holders: [
            {
              kind: "desktop_update",
              id: "desktop_update",
              name: "Ora",
              status: "installing",
            },
          ],
        },
        requestId: "00000000-0000-4000-8000-000000000001",
      },
      {},
    );
    expect(localizeContractError(error, appI18n.t)).toBe(
      "Ora 正在安装更新，请稍后重试。",
    );
  });
  it("covers every generated public code in Chinese and English with valid interpolation", () => {
    for (const option of publicErrorSchema.options) {
      const code = option.shape.code.value;
      const key = `errors.${code}`;
      const zh = (
        translationResources["zh-CN"] as Record<string, string | undefined>
      )[key];
      const en = (
        translationResources["en-US"] as Record<string, string | undefined>
      )[key];
      const paramsShape = (
        option.shape.params as unknown as {
          shape?: Record<string, unknown>;
        }
      ).shape;
      const allowedFields = new Set([
        ...Object.keys(paramsShape ?? {}),
        "requestId",
      ]);

      expect(zh, `missing zh-CN translation for ${code}`).toBeTypeOf("string");
      expect(en, `missing en-US translation for ${code}`).toBeTypeOf("string");
      if (typeof zh !== "string" || typeof en !== "string") continue;
      expect(interpolationFields(zh)).toEqual(interpolationFields(en));
      expect(
        interpolationFields(zh).every((field) => allowedFields.has(field)),
      ).toBe(true);
    }
  });

  it("covers every debug detail and its parameters in both languages", () => {
    for (const option of workflowDebugReasonSchema.options) {
      const key =
        `workflowRun.debug.reason.${option.shape.code.value}` as const;
      const fields = Object.keys(option.shape)
        .filter((field) => field !== "code")
        .sort();
      for (const locale of ["en-US", "zh-CN"] as const) {
        const message = translationResources[locale][key];
        expect(message, `${locale}: ${key}`).toBeTypeOf("string");
        expect(interpolationFields(message)).toEqual(fields);
      }
    }
  });

  it("covers unknown remote and every finite local transport failure", () => {
    expect(translationResources["zh-CN"]["errors.unknown"]).toBeTypeOf(
      "string",
    );
    expect(translationResources["en-US"]["errors.unknown"]).toBeTypeOf(
      "string",
    );

    for (const kind of localTransportErrorKinds) {
      const key = `errors.transport.${kind}`;
      expect(
        (translationResources["zh-CN"] as Record<string, string | undefined>)[
          key
        ],
      ).toBeTypeOf("string");
      expect(
        (translationResources["en-US"] as Record<string, string | undefined>)[
          key
        ],
      ).toBeTypeOf("string");
    }
  });
});

it.each([undefined, { code: "future_reason" }])(
  "shows the fallback when debug details are unavailable or unknown (%j)",
  (detail) => {
    const error = decodeRemoteError({
      code: "workflow_debug_target_rejected",
      params: { reason: "Select a reachable position.", detail },
      requestId: "00000000-0000-4000-8000-000000000001",
    });
    expect(localizeContractError(error, appI18n.t)).toContain(
      "Select a reachable position.",
    );
  },
);

describe("plugin package failures", () => {
  it.each([
    ["zh-CN", "另一个插件操作正在进行，请在操作完成后重试。"],
    [
      "en-US",
      "Another plugin operation is in progress. Try again when it finishes.",
    ],
  ])(
    "explains a competing plugin mutation in %s",
    async (language, message) => {
      await appI18n.changeLanguage(language);
      const error = new RemoteContractError(
        {
          code: "plugin_operation_busy",
          requestId: "00000000-0000-4000-8000-000000000004",
          params: {},
        },
        {},
      );
      expect(localizeContractError(error, appI18n.t)).toBe(message);
    },
  );

  it("renders the rejected field and reason instead of a bare request ID", () => {
    const error = new RemoteContractError(
      {
        code: "plugin_package_invalid",
        requestId: "00000000-0000-4000-8000-000000000004",
        params: {
          field: "description",
          message: "missing field `description`",
        },
      },
      {},
    );
    const expected =
      activeLocale() === "zh-CN"
        ? "插件包内容不合法（description）：missing field `description`"
        : "The plugin package is invalid at description: missing field `description`";

    expect(localizeContractError(error, appI18n.t)).toBe(expected);
    expect(hasDiagnosticRequestId(error)).toBe(false);
  });
});

describe("workflow archive deletion gate", () => {
  it.each([
    [
      "zh-CN",
      "该工作流有待启动、运行中或尚未停稳的执行。请在执行停稳或清除待启动的运行后重试。",
    ],
    [
      "en-US",
      "This workflow has runs waiting to start, still running, or still stopping. Try again once they have stopped or you have removed the runs waiting to start.",
    ],
  ] as const)(
    "explains the active run states in %s",
    async (locale, expected) => {
      await appI18n.changeLanguage(locale);
      const error = new RemoteContractError(
        {
          code: "workflow_active_runs",
          requestId: "00000000-0000-4000-8000-000000000112",
          params: {},
        },
        {},
      );
      expect(localizeContractError(error, appI18n.t)).toBe(expected);
    },
  );
});

describe("workflow dependency failures", () => {
  it("names the node and the dependency a start could not resolve", () => {
    const skill = new RemoteContractError(
      {
        code: "workflow_skill_not_found",
        requestId: "00000000-0000-4000-8000-000000000005",
        params: {
          nodeId: "reviewer",
          nodeTitle: "Code review",
          skillId: "code_review",
        },
      },
      {},
    );
    const mcp = new RemoteContractError(
      {
        code: "workflow_mcp_not_found",
        requestId: "00000000-0000-4000-8000-000000000006",
        params: {
          nodeId: "reviewer",
          nodeTitle: "Code review",
          mcpId: "local/github",
        },
      },
      {},
    );

    const ambiguous = new RemoteContractError(
      {
        code: "workflow_skill_ambiguous",
        requestId: "00000000-0000-4000-8000-000000000007",
        params: {
          nodeId: "reviewer",
          nodeTitle: "Code review",
          skillRef: "code_review",
          candidates: [
            "local-uuid (local)",
            "plugin:local/review-pack:code_review (local/review-pack)",
          ],
        },
      },
      {},
    );

    expect(localizeContractError(skill, appI18n.t)).toBe(
      activeLocale() === "zh-CN"
        ? "节点「Code review」需要的技能 code_review 不可用，请安装或恢复该技能后重试。"
        : "The skill code_review required by node 'Code review' is unavailable. Install or restore the skill, then retry.",
    );
    expect(localizeContractError(mcp, appI18n.t)).toBe(
      activeLocale() === "zh-CN"
        ? "节点「Code review」需要的 MCP local/github 不可用，请安装或修复该 MCP 插件后重试。"
        : "The MCP local/github required by node 'Code review' is unavailable. Install or repair the MCP plugin, then retry.",
    );
    expect(localizeContractError(ambiguous, appI18n.t)).toBe(
      activeLocale() === "zh-CN"
        ? "节点「Code review」引用的技能名 code_review 存在歧义，匹配到多个技能（local-uuid (local)、plugin:local/review-pack:code_review (local/review-pack)），请在节点中指定具体技能后重试。"
        : "The skill name 'code_review' referenced by node 'Code review' is ambiguous and matches multiple skills (local-uuid (local), plugin:local/review-pack:code_review (local/review-pack)). Select a specific skill for this node, then retry.",
    );
    expect(hasDiagnosticRequestId(ambiguous)).toBe(false);
  });

  it("names a missing local Skill instead of showing its file reference", () => {
    const error = new RemoteContractError(
      {
        code: "workflow_skill_not_found",
        requestId: "00000000-0000-4000-8000-000000000009",
        params: {
          nodeId: "reviewer",
          nodeTitle: "Code review",
          skillId: "local:review",
        },
      },
      {},
    );
    expect(localizeContractError(error, appI18n.t)).toBe(
      activeLocale() === "zh-CN"
        ? "节点「Code review」需要的技能 review（本地） 不可用，请安装或恢复该技能后重试。"
        : "The skill review (local) required by node 'Code review' is unavailable. Install or restore the skill, then retry.",
    );
  });

  it("names a retired local catalog ID without exposing its UUID", () => {
    const error = new RemoteContractError(
      {
        code: "workflow_skill_not_found",
        requestId: "00000000-0000-4000-8000-000000000010",
        params: {
          nodeId: "reviewer",
          nodeTitle: "Code review",
          skillId: "11111111-1111-4111-8111-111111111111",
          localSkillName: "review",
        },
      },
      {},
    );
    expect(localizeContractError(error, appI18n.t)).toBe(
      activeLocale() === "zh-CN"
        ? "节点「Code review」需要的技能 review（本地） 不可用，请安装或恢复该技能后重试。"
        : "The skill review (local) required by node 'Code review' is unavailable. Install or restore the skill, then retry.",
    );
  });

  it("joins ambiguous candidates with the English separator in en-US", async () => {
    const ambiguous = new RemoteContractError(
      {
        code: "workflow_skill_ambiguous",
        requestId: "00000000-0000-4000-8000-000000000008",
        params: {
          nodeId: "reviewer",
          nodeTitle: "Code review",
          skillRef: "code_review",
          candidates: [
            "local-uuid (local)",
            "plugin:local/review-pack:code_review (local/review-pack)",
          ],
        },
      },
      {},
    );

    await appI18n.changeLanguage("en-US");
    expect(localizeContractError(ambiguous, appI18n.t)).toBe(
      "The skill name 'code_review' referenced by node 'Code review' is ambiguous and matches multiple skills (local-uuid (local), plugin:local/review-pack:code_review (local/review-pack)). Select a specific skill for this node, then retry.",
    );
  });

  it("names the script node and missing runtime interpreter in Chinese and English", async () => {
    const missingPython = new RemoteContractError(
      {
        code: "workflow_script_interpreter_not_found",
        requestId: "00000000-0000-4000-8000-000000000009",
        params: {
          nodeId: "lint",
          nodeTitle: "Run linter",
          runtime: "python",
        },
      },
      {},
    );
    const missingPowerShell = new RemoteContractError(
      {
        code: "workflow_script_interpreter_not_found",
        requestId: "00000000-0000-4000-8000-000000000010",
        params: {
          nodeId: "deploy",
          nodeTitle: "deploy",
          runtime: "powershell",
        },
      },
      {},
    );
    const missingUnknownRuntime = new RemoteContractError(
      {
        code: "workflow_script_interpreter_not_found",
        requestId: "00000000-0000-4000-8000-000000000011",
        params: {
          nodeId: "custom",
          nodeTitle: "Custom script",
          runtime: "ruby",
        },
      },
      {},
    );

    await appI18n.changeLanguage("zh-CN");
    expect(localizeContractError(missingPython, appI18n.t)).toBe(
      "节点「Run linter」需要的 Python 脚本解释器未安装或不在 PATH 中，请安装并配置后再重试。",
    );
    expect(localizeContractError(missingPowerShell, appI18n.t)).toBe(
      "节点「deploy」需要的 PowerShell 脚本解释器未安装或不在 PATH 中，请安装并配置后再重试。",
    );
    expect(localizeContractError(missingUnknownRuntime, appI18n.t)).toBe(
      "节点「Custom script」需要的 ruby 脚本解释器未安装或不在 PATH 中，请安装并配置后再重试。",
    );
    expect(hasDiagnosticRequestId(missingPython)).toBe(false);

    await appI18n.changeLanguage("en-US");
    expect(localizeContractError(missingPython, appI18n.t)).toBe(
      "The Python script interpreter required by node 'Run linter' was not found in PATH. Install it and ensure it is on PATH, then retry.",
    );
    expect(localizeContractError(missingPowerShell, appI18n.t)).toBe(
      "The PowerShell script interpreter required by node 'deploy' was not found in PATH. Install it and ensure it is on PATH, then retry.",
    );
  });
});

describe("diagnostic request IDs", () => {
  it("offers logs only for remote failures whose message asks for a request ID", () => {
    const internal = new RemoteContractError(
      {
        code: "internal_error",
        requestId: "00000000-0000-4000-8000-000000000001",
        params: {},
      },
      {},
    );
    const invalid = new RemoteContractError(
      {
        code: "invalid_request",
        requestId: "00000000-0000-4000-8000-000000000002",
        params: {},
      },
      {},
    );
    const unknown = new UnknownRemoteError(
      "future_error",
      "00000000-0000-4000-8000-000000000003",
      {},
    );

    expect([
      hasDiagnosticRequestId(internal),
      hasDiagnosticRequestId(invalid),
      hasDiagnosticRequestId(unknown),
      hasDiagnosticRequestId(
        new LocalTransportError("tauri_invoke_failure", "failed"),
      ),
    ]).toEqual([true, false, true, false]);
  });
});

describe("chat error descriptions", () => {
  it("translates contract failures and keeps an agent's own wording", () => {
    const refusal = new RemoteContractError(
      {
        code: "workspace_unavailable",
        requestId: "00000000-0000-4000-8000-000000000004",
        params: {},
      },
      {},
    );

    expect([
      describeChatError(refusal, appI18n.t),
      describeChatError(new Error("model quota exceeded"), appI18n.t),
    ]).toEqual([
      appI18n.t("errors.workspace_unavailable"),
      "model quota exceeded",
    ]);
    expect(describeChatError(refusal, appI18n.t)).not.toContain(
      "Remote Ora request failed",
    );
  });
});
