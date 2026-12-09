/*
 * End-to-end tests of the Reproduce-before-Fixing (Red-to-Green) protocol
 * inside InHouseCodeAgent against real git repositories on disk (issue #13198).
 *
 * Drives the real tool loop (read_file, write_file, edit_file, delete_file,
 * run_command) with scripted model turns to verify:
 *   1. True Red -> Green sequence yields VerifiedRedToGreen with test file,
 *      command, Red/Green exit codes, and passing test-weakening check.
 *   2. Weakening the test (removing assertions / adding .skip) or deleting it
 *      between Red and Green fails closed to NotReproduced.
 *   3. Skipping the Red phase (editing production code first) yields
 *      NotReproduced.
 *   4. Failing Green phase yields NotReproduced with Red confirmed and Green
 *      unconfirmed.
 *   5. Graceful fallback when the model reports "Reproduction not possible: ...".
 *   6. Un-sandboxed Global Runner returns Skipped without executing commands.
 */

import type InHouseCodeAgentType from "../../CodeAgents/InHouseCodeAgent";
import type {
  CodeAgentResult,
  CodeAgentTask,
} from "../../CodeAgents/CodeAgentInterface";
import type { LLMToolCall } from "Common/Server/Utils/LLM/LLMService";
import FixReproductionStatus, {
  FixReproductionTestWeakeningFinding,
  TestWeakeningFindingKind,
} from "Common/Types/AI/FixReproductionStatus";
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

jest.setTimeout(120000);

const llmCompletionMock: jest.Mock = jest.fn();

jest.mock("../../Utils/BackendAPI", () => {
  return {
    __esModule: true,
    default: class {
      public async llmCompletion(...args: Array<unknown>): Promise<unknown> {
        return llmCompletionMock(...args);
      }
      public async updateTaskStatus(): Promise<void> {
        return undefined;
      }
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const temporaryPaths: Array<string> = [];

function makeRepository(files: Record<string, string>): string {
  const dir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-agent-repro-"),
  );
  temporaryPaths.push(dir);

  const git: (args: Array<string>) => void = (args: Array<string>): void => {
    execFileSync("git", args, { cwd: dir, stdio: "ignore" });
  };

  git(["init", "-q", "-b", "main", "."]);
  git(["config", "user.email", "tests@oneuptime.com"]);
  git(["config", "user.name", "Runner Tests"]);
  git(["config", "commit.gpgsign", "false"]);

  for (const [relativePath, content] of Object.entries(files)) {
    const fullPath: string = path.join(dir, relativePath);
    fs.mkdirSync(path.dirname(fullPath), { recursive: true });
    fs.writeFileSync(fullPath, content, "utf8");
  }

  git(["add", "-A"]);
  git(["commit", "-q", "-m", "baseline"]);

  return dir;
}

function call(
  name: string,
  args: Record<string, unknown>,
  id: string = `call-${name}-${Math.floor(1000)}`,
): LLMToolCall {
  return {
    id,
    name,
    arguments: args,
  } as unknown as LLMToolCall;
}

function scriptTurns(
  turns: Array<{ content?: string; toolCalls?: Array<LLMToolCall> }>,
): void {
  llmCompletionMock.mockReset();

  turns.forEach(
    (
      turn: { content?: string; toolCalls?: Array<LLMToolCall> },
      index: number,
    ) => {
      const toolCalls: Array<LLMToolCall> = turn.toolCalls || [];
      llmCompletionMock.mockResolvedValueOnce({
        content: turn.content || "",
        toolCalls,
        stopReason: toolCalls.length > 0 ? "tool_use" : "stop",
        budget: {
          completionCallsUsed: index + 1,
          maxCompletionCalls: 40,
          outputTokensUsed: 100 * (index + 1),
          maxOutputTokens: 100_000,
        },
      });
    },
  );
}

function loadAgent(isGlobalRunner: boolean): typeof InHouseCodeAgentType {
  jest.resetModules();

  /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  (
    require("../../Utils/GlobalRunnerMode") as {
      default: { setFromServer: (isGlobalRunner: boolean) => void };
    }
  ).default.setFromServer(isGlobalRunner);

  return (
    require("../../CodeAgents/InHouseCodeAgent") as {
      default: typeof InHouseCodeAgentType;
    }
  ).default;
  /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
}

async function runReproductionTask(data: {
  isGlobalRunner: boolean;
  workspace: string;
}): Promise<CodeAgentResult> {
  const InHouseCodeAgent: typeof InHouseCodeAgentType = loadAgent(
    data.isGlobalRunner,
  );
  const agent: InHouseCodeAgentType = new InHouseCodeAgent();
  await agent.initialize({ taskId: "run-repro-1" });

  const task: CodeAgentTask = {
    workingDirectory: data.workspace,
    prompt: "Fix TypeError in src/total.js",
    timeoutMs: 60_000,
    reproduceBeforeFixing: true,
  };

  const result: CodeAgentResult = await agent.executeTask(task);
  await agent.cleanup();
  return result;
}

const BUGGY_TOTAL_JS: string =
  "exports.total = (items) => items.reduce((sum, item) => sum + item.price, 0);\n";
const FIXED_TOTAL_JS: string =
  "exports.total = (items) => items.reduce((sum, item) => sum + (item ? item.price : 0), 0);\n";
const REPRO_TEST_JS: string = [
  "const assert = require('assert');",
  "const { total } = require('../src/total.js');",
  "assert.strictEqual(total([undefined, { price: 10 }]), 10);",
  "",
].join("\n");

afterEach(() => {
  jest.resetModules();
});

afterAll(() => {
  for (const dir of temporaryPaths) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("InHouseCodeAgent Red-to-Green reproduction tracking", () => {
  test("verifies true Red -> Green sequence and captures redSnapshots", async () => {
    const workspace: string = makeRepository({
      "src/total.js": BUGGY_TOTAL_JS,
    });

    scriptTurns([
      {
        toolCalls: [
          call("read_file", { path: "src/total.js" }, "c1"),
          call(
            "write_file",
            { path: "tests/total.test.js", content: REPRO_TEST_JS },
            "c2",
          ),
        ],
      },
      {
        toolCalls: [
          call("run_command", { command: "node tests/total.test.js" }, "c3"),
        ],
      },
      {
        toolCalls: [
          call(
            "edit_file",
            {
              path: "src/total.js",
              old_text: "item.price",
              new_text: "(item ? item.price : 0)",
            },
            "c4",
          ),
        ],
      },
      {
        toolCalls: [
          call("run_command", { command: "node tests/total.test.js" }, "c5"),
        ],
      },
      {
        content:
          "Reproduced TypeError (Red), guarded undefined item, confirmed Green.",
      },
    ]);

    const result: CodeAgentResult = await runReproductionTask({
      isGlobalRunner: false,
      workspace,
    });

    expect(result.success).toBe(true);
    expect(result.filesModified).toContain("src/total.js");
    expect(result.filesModified).toContain("tests/total.test.js");
    expect(result.reproductionEvidence?.status).toBe(
      FixReproductionStatus.VerifiedRedToGreen,
    );
    expect(result.reproductionEvidence?.reproductionTestFile).toBe(
      "tests/total.test.js",
    );
    expect(result.reproductionEvidence?.reproductionCommand).toBe(
      "node tests/total.test.js",
    );
    expect(result.reproductionEvidence?.redPhase?.confirmed).toBe(true);
    expect(result.reproductionEvidence?.redPhase?.exitCode).not.toBe(0);
    expect(result.reproductionEvidence?.redPhase?.ranOnBaseCode).toBe(true);
    expect(result.reproductionEvidence?.greenPhase?.confirmed).toBe(true);
    expect(result.reproductionEvidence?.greenPhase?.exitCode).toBe(0);
    expect(result.reproductionEvidence?.testWeakeningCheck?.passed).toBe(true);
    expect(result.reproductionRedSnapshots?.["tests/total.test.js"]).toBe(
      REPRO_TEST_JS,
    );
  });

  test("fails closed to NotReproduced if the agent weakens assertions between Red and Green", async () => {
    const workspace: string = makeRepository({
      "src/total.js": BUGGY_TOTAL_JS,
    });

    scriptTurns([
      {
        toolCalls: [
          call("read_file", { path: "src/total.js" }, "c1"),
          call(
            "write_file",
            { path: "tests/total.test.js", content: REPRO_TEST_JS },
            "c2",
          ),
        ],
      },
      {
        toolCalls: [
          call("run_command", { command: "node tests/total.test.js" }, "c3"),
        ],
      },
      {
        toolCalls: [
          // Agent edits production code with a no-op comment, then removes assertion from test!
          call(
            "edit_file",
            {
              path: "src/total.js",
              old_text: "exports.total",
              new_text: "// touched\nexports.total",
            },
            "c4",
          ),
          call(
            "edit_file",
            {
              path: "tests/total.test.js",
              old_text:
                "assert.strictEqual(total([undefined, { price: 10 }]), 10);",
              new_text: "total([]);",
            },
            "c5",
          ),
        ],
      },
      {
        toolCalls: [
          call("run_command", { command: "node tests/total.test.js" }, "c6"),
        ],
      },
      {
        content: "All tests pass now.",
      },
    ]);

    const result: CodeAgentResult = await runReproductionTask({
      isGlobalRunner: false,
      workspace,
    });

    expect(result.success).toBe(true);
    expect(result.reproductionEvidence?.status).toBe(
      FixReproductionStatus.NotReproduced,
    );
    expect(result.reproductionEvidence?.testWeakeningCheck?.passed).toBe(false);
    expect(
      result.reproductionEvidence?.testWeakeningCheck?.findings.some(
        (f: FixReproductionTestWeakeningFinding) => {
          return f.kind === TestWeakeningFindingKind.AssertionsReduced;
        },
      ),
    ).toBe(true);
  });

  test("fails closed to NotReproduced if the agent deletes the reproduction test after Red", async () => {
    const workspace: string = makeRepository({
      "src/total.js": BUGGY_TOTAL_JS,
    });

    scriptTurns([
      {
        toolCalls: [
          call("read_file", { path: "src/total.js" }, "c1"),
          call(
            "write_file",
            { path: "tests/total.test.js", content: REPRO_TEST_JS },
            "c2",
          ),
        ],
      },
      {
        toolCalls: [
          call("run_command", { command: "node tests/total.test.js" }, "c3"),
        ],
      },
      {
        toolCalls: [
          call(
            "edit_file",
            {
              path: "src/total.js",
              old_text: "item.price",
              new_text: "(item ? item.price : 0)",
            },
            "c4",
          ),
          call("delete_file", { path: "tests/total.test.js" }, "c5"),
        ],
      },
      {
        content: "Fixed src/total.js.",
      },
    ]);

    const result: CodeAgentResult = await runReproductionTask({
      isGlobalRunner: false,
      workspace,
    });

    expect(result.success).toBe(true);
    expect(result.reproductionEvidence?.status).toBe(
      FixReproductionStatus.NotReproduced,
    );
    expect(result.reproductionEvidence?.testWeakeningCheck?.passed).toBe(false);
    expect(
      result.reproductionEvidence?.testWeakeningCheck?.findings.some(
        (f: FixReproductionTestWeakeningFinding) => {
          return f.kind === TestWeakeningFindingKind.TestFileDeleted;
        },
      ),
    ).toBe(true);
  });

  test("reports NotReproduced when production code is edited before running any failing test (missing Red phase)", async () => {
    const workspace: string = makeRepository({
      "src/total.js": BUGGY_TOTAL_JS,
    });

    scriptTurns([
      {
        toolCalls: [
          call("read_file", { path: "src/total.js" }, "c1"),
          call(
            "write_file",
            { path: "src/total.js", content: FIXED_TOTAL_JS },
            "c2",
          ),
          call(
            "write_file",
            { path: "tests/total.test.js", content: REPRO_TEST_JS },
            "c3",
          ),
        ],
      },
      {
        toolCalls: [
          call("run_command", { command: "node tests/total.test.js" }, "c4"),
        ],
      },
      {
        content: "Fixed and added test.",
      },
    ]);

    const result: CodeAgentResult = await runReproductionTask({
      isGlobalRunner: false,
      workspace,
    });

    expect(result.success).toBe(true);
    expect(result.reproductionEvidence?.status).toBe(
      FixReproductionStatus.NotReproduced,
    );
    expect(result.reproductionEvidence?.reason).toContain("missing Red phase");
  });

  test("reports NotReproduced with extracted reason when local reproduction is impossible", async () => {
    const workspace: string = makeRepository({
      "src/total.js": BUGGY_TOTAL_JS,
    });

    scriptTurns([
      {
        toolCalls: [
          call("read_file", { path: "src/total.js" }, "c1"),
          call(
            "edit_file",
            {
              path: "src/total.js",
              old_text: "item.price",
              new_text: "(item ? item.price : 0)",
            },
            "c2",
          ),
        ],
      },
      {
        content:
          "Guarded null price access.\n\nReproduction not possible: requires live payment gateway sandbox unavailable offline.",
      },
    ]);

    const result: CodeAgentResult = await runReproductionTask({
      isGlobalRunner: false,
      workspace,
    });

    expect(result.success).toBe(true);
    expect(result.reproductionEvidence?.status).toBe(
      FixReproductionStatus.NotReproduced,
    );
    expect(result.reproductionEvidence?.reason).toBe(
      "requires live payment gateway sandbox unavailable offline.",
    );
  });

  test("marks Skipped cleanly on an un-sandboxed Global Runner", async () => {
    const workspace: string = makeRepository({
      "src/total.js": BUGGY_TOTAL_JS,
    });

    scriptTurns([
      {
        toolCalls: [
          call("read_file", { path: "src/total.js" }, "c1"),
          call(
            "edit_file",
            {
              path: "src/total.js",
              old_text: "item.price",
              new_text: "(item ? item.price : 0)",
            },
            "c2",
          ),
        ],
      },
      {
        content: "Guarded missing item on global Runner.",
      },
    ]);

    const result: CodeAgentResult = await runReproductionTask({
      isGlobalRunner: true,
      workspace,
    });

    expect(result.success).toBe(true);
    expect(result.reproductionEvidence?.status).toBe(
      FixReproductionStatus.Skipped,
    );
    expect(result.reproductionEvidence?.reason).toContain("global Runner");
  });
});
