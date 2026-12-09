import { afterAll, afterEach, describe, expect, test } from "@jest/globals";
import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import ReproductionVerification, {
  GLOBAL_RUNNER_REPRODUCTION_SKIP_REASON,
  ReproductionPhaseState,
  ReproductionStateMachine,
  TestWeakeningGuard,
  commandCoversReproductionTest,
  extractNotReproducedReason,
  isLikelyTestCommand,
  isTestFilePath,
} from "../../Utils/ReproductionVerification";
import GlobalRunnerMode from "../../Utils/GlobalRunnerMode";
import FixReproductionStatus, {
  FixReproductionBaseBranchCheck,
  FixReproductionEvidence,
  FixReproductionTestWeakeningFinding,
  FixReproductionTestWeakeningResult,
  TestWeakeningFindingKind,
} from "Common/Types/AI/FixReproductionStatus";

const temporaryDirs: Array<string> = [];

function createTempGitRepo(files: Record<string, string>): string {
  const dir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-repro-verify-"),
  );
  temporaryDirs.push(dir);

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
  git(["commit", "-q", "-m", "initial commit"]);

  return dir;
}

afterEach(() => {
  GlobalRunnerMode.setFromServer(false);
  jest.restoreAllMocks();
});

afterAll(() => {
  for (const dir of temporaryDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("test file and command classification helpers", () => {
  test("isTestFilePath detects test files across JS/TS, Python, Go, Rust, Java, Ruby, and test directories", () => {
    for (const file of [
      "src/cart/total.test.ts",
      "src/cart/total.spec.tsx",
      "tests/checkout.js",
      "__tests__/orders.ts",
      "tests/test_billing.py",
      "billing/test_charge.py",
      "billing/charge_test.py",
      "pkg/cart/total_test.go",
      "spec/models/order_spec.rb",
      "src/test/java/OrderTest.java",
      "crates/core/tests/repro.rs",
      "repro.test.js",
      "test.js",
    ]) {
      expect(isTestFilePath(file)).toBe(true);
    }

    for (const file of [
      "src/cart/total.ts",
      "src/services/OrderService.ts",
      "pkg/cart/total.go",
      "billing/charge.py",
      "package.json",
      "README.md",
    ]) {
      expect(isTestFilePath(file)).toBe(false);
    }
  });

  test("isLikelyTestCommand identifies test commands and ignores install/lint/inspect commands", () => {
    const tracked: Set<string> = new Set<string>(["tests/repro.test.js"]);

    for (const cmd of [
      "npx jest tests/repro.test.js",
      "npm test",
      "npm run test:unit",
      "vitest run src/cart.test.ts",
      "pytest tests/test_cart.py",
      "python3 -m unittest tests/test_cart.py",
      "go test ./pkg/cart/...",
      "cargo test",
      "node --test tests/repro.test.js",
      "node tests/repro.test.js",
      "npm run compile && npm test",
    ]) {
      expect(isLikelyTestCommand(cmd, tracked)).toBe(true);
    }

    for (const cmd of [
      "npm install",
      "npm ci",
      "pip install -r requirements.txt",
      "eslint src/cart.ts",
      "tsc --noEmit",
      "ls -la",
      "cat tests/repro.test.js",
      "git status",
      "cargo build",
      "go vet ./...",
    ]) {
      expect(isLikelyTestCommand(cmd, tracked)).toBe(false);
    }
  });

  test("commandCoversReproductionTest rejects commands explicitly targeting a different test file", () => {
    const reproFiles: Set<string> = new Set<string>(["tests/cart.test.ts"]);

    expect(
      commandCoversReproductionTest(
        "npx jest tests/cart.test.ts",
        "npx jest tests/cart.test.ts",
        reproFiles,
      ),
    ).toBe(true);
    expect(
      commandCoversReproductionTest(
        "npm test",
        "npx jest tests/cart.test.ts",
        reproFiles,
      ),
    ).toBe(true);
    expect(
      commandCoversReproductionTest(
        "npx jest tests/unrelated.test.ts",
        "npx jest tests/cart.test.ts",
        reproFiles,
      ),
    ).toBe(false);
  });

  test("extractNotReproducedReason reads structured reason from agent summary", () => {
    expect(
      extractNotReproducedReason(
        "Applied null guard.\n\nReproduction not possible: requires live Stripe webhook signature.",
      ),
    ).toBe("requires live Stripe webhook signature.");

    expect(
      extractNotReproducedReason(
        "- **Reproduction not possible:** Missing local Postgres cluster",
      ),
    ).toBe("Missing local Postgres cluster");

    expect(
      extractNotReproducedReason("Fixed the bug and ran tests."),
    ).toBeNull();
  });
});

describe("ReproductionStateMachine transitions", () => {
  const RED_TEST_CONTENT: string = [
    "import { total } from './total';",
    "test('handles undefined item', () => {",
    "  expect(total([undefined])).toBe(0);",
    "});",
  ].join("\n");

  test("happy path: Initial -> RedConfirmed -> GreenConfirmed -> VerifiedRedToGreen", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.Initial);

    // 1. Add minimal reproduction test before modifying production code.
    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output:
        "FAIL src/total.test.ts\nTypeError: Cannot read properties of undefined",
      observedAt: "2026-12-07T15:00:00.000Z",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.RedConfirmed);

    // 2. Apply production fix and re-run reproduction test.
    sm.recordFileWrite("src/total.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS src/total.test.ts\n1 passed, 1 total",
      observedAt: "2026-12-07T15:01:00.000Z",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.GreenConfirmed);

    const evidence: FixReproductionEvidence = sm.finalize({
      finalTestSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(evidence.status).toBe(FixReproductionStatus.VerifiedRedToGreen);
    expect(evidence.reproductionTestFile).toBe("src/total.test.ts");
    expect(evidence.reproductionCommand).toBe("npx jest src/total.test.ts");
    expect(evidence.redPhase?.confirmed).toBe(true);
    expect(evidence.redPhase?.exitCode).toBe(1);
    expect(evidence.redPhase?.ranOnBaseCode).toBe(true);
    expect(evidence.greenPhase?.confirmed).toBe(true);
    expect(evidence.greenPhase?.exitCode).toBe(0);
    expect(evidence.testWeakeningCheck?.passed).toBe(true);
  });

  test("Skipped state when disabled (e.g. un-sandboxed Global Runner)", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: false,
      skipReason: GLOBAL_RUNNER_REPRODUCTION_SKIP_REASON,
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.Skipped);

    // File edits or commands never change Skipped state.
    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npm test",
      exitCode: 1,
      timedOut: false,
      output: "fail",
    });

    const evidence: FixReproductionEvidence = sm.finalize();
    expect(evidence.status).toBe(FixReproductionStatus.Skipped);
    expect(evidence.reason).toBe(GLOBAL_RUNNER_REPRODUCTION_SKIP_REASON);
  });

  test("missing Red phase: editing production code first cannot reach VerifiedRedToGreen", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    // Production file edited BEFORE any failing reproduction test!
    sm.recordFileWrite("src/total.ts");
    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.Initial);

    const evidence: FixReproductionEvidence = sm.finalize();
    expect(evidence.status).toBe(FixReproductionStatus.NotReproduced);
    expect(evidence.reason).toContain("missing Red phase");
  });

  test("failed Green phase: Red confirmed but post-fix test still fails -> NotReproduced", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output: "FAIL before fix",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.RedConfirmed);

    sm.recordFileWrite("src/total.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output: "FAIL still broken",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.RedConfirmed);

    const evidence: FixReproductionEvidence = sm.finalize({
      finalTestSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(evidence.status).toBe(FixReproductionStatus.NotReproduced);
    expect(evidence.redPhase?.confirmed).toBe(true);
    expect(evidence.greenPhase?.confirmed).toBe(false);
    expect(evidence.greenPhase?.exitCode).toBe(1);
    expect(evidence.reason).toContain("Green phase failed");
  });

  test("post-Green production edit invalidates GreenConfirmed until re-tested", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output: "FAIL",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    sm.recordFileWrite("src/total.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.GreenConfirmed);

    // Additional edit to production code without re-running tests invalidates Green!
    sm.recordFileWrite("src/total.ts");
    expect(sm.getState()).toBe(ReproductionPhaseState.RedConfirmed);

    const withoutRerun: FixReproductionEvidence = sm.finalize({
      finalTestSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(withoutRerun.status).toBe(FixReproductionStatus.NotReproduced);

    // Re-running tests restores GreenConfirmed.
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS again",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.GreenConfirmed);
    expect(
      sm.finalize({
        finalTestSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
      }).status,
    ).toBe(FixReproductionStatus.VerifiedRedToGreen);
  });

  test("rejects command-not-found (127), timeouts, and non-test commands as false Red", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.test.ts");

    // Non-test command failure (npm install)
    sm.recordCommandExecution({
      command: "npm install",
      exitCode: 1,
      timedOut: false,
      output: "EAI_AGAIN",
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.Initial);

    // Command not found (exit 127)
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 127,
      timedOut: false,
      output: "jest: command not found",
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.Initial);

    // Timed-out test run
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: null,
      timedOut: true,
      output: "timed out",
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.Initial);
  });

  test("test passing on base code before any production edit resets RedConfirmed back to Initial", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output: "FAIL",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.RedConfirmed);

    // Still no production edits, and now the test passes on base code!
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS on base",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    expect(sm.getState()).toBe(ReproductionPhaseState.Initial);
  });

  test("running an unrelated test file after fix does not confirm Green", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output: "FAIL",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    sm.recordFileWrite("src/total.ts");
    sm.recordCommandExecution({
      command: "npx jest src/unrelated.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS unrelated",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(sm.getState()).toBe(ReproductionPhaseState.RedConfirmed);
  });

  test("extracts graceful 'Reproduction not possible' reason when local environment cannot reproduce", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.ts");
    const evidence: FixReproductionEvidence = sm.finalize({
      agentSummary:
        "Added defensive guard.\n\nReproduction not possible: requires live ClickHouse cluster unavailable offline.",
    });

    expect(evidence.status).toBe(FixReproductionStatus.NotReproduced);
    expect(evidence.reason).toBe(
      "requires live ClickHouse cluster unavailable offline.",
    );
  });

  test("downgrades VerifiedRedToGreen to NotReproduced when baseBranchCheck reports test passed on base code", () => {
    const sm: ReproductionStateMachine = new ReproductionStateMachine({
      enabled: true,
    });

    sm.recordFileWrite("src/total.test.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 1,
      timedOut: false,
      output: "FAIL",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });
    sm.recordFileWrite("src/total.ts");
    sm.recordCommandExecution({
      command: "npx jest src/total.test.ts",
      exitCode: 0,
      timedOut: false,
      output: "PASS",
      testFileSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    sm.applyBaseBranchCheck({
      ran: true,
      failedOnBase: false,
      exitCode: 0,
      summary: "Final test passed on HEAD.",
    });

    const evidence: FixReproductionEvidence = sm.finalize({
      finalTestSnapshots: { "src/total.test.ts": RED_TEST_CONTENT },
    });

    expect(evidence.status).toBe(FixReproductionStatus.NotReproduced);
    expect(evidence.baseBranchCheck?.failedOnBase).toBe(false);
    expect(evidence.reason).toContain("passed on HEAD");
  });
});

describe("TestWeakeningGuard", () => {
  const BASE_JS_TEST: string = [
    "import { total } from './total';",
    "describe('total', () => {",
    "  it('handles missing item', () => {",
    "    expect(total([undefined])).toBe(0);",
    "    expect(total([])).toBe(0);",
    "  });",
    "});",
  ].join("\n");

  test("passes when test is unchanged or strengthened with extra assertions", () => {
    const unchanged: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: BASE_JS_TEST,
        },
      ]);
    expect(unchanged.passed).toBe(true);
    expect(unchanged.findings).toEqual([]);

    const strengthened: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: `${BASE_JS_TEST}\n// expect(commentedOut).toBe(1)\n`,
          greenContent: BASE_JS_TEST.replace(
            "expect(total([])).toBe(0);",
            "expect(total([])).toBe(0);\n    expect(total([{ price: 5 }])).toBe(5);",
          ),
        },
      ]);
    expect(strengthened.passed).toBe(true);
    expect(strengthened.findings).toEqual([]);
  });

  test.each([
    ["it.skip", BASE_JS_TEST.replace("it('handles", "it.skip('handles")],
    ["test.skip", BASE_JS_TEST.replace("it('handles", "test.skip('handles")],
    [
      "describe.skip",
      BASE_JS_TEST.replace("describe('total", "describe.skip('total"),
    ],
    ["xit", BASE_JS_TEST.replace("it('handles", "xit('handles")],
    ["xtest", BASE_JS_TEST.replace("it('handles", "xtest('handles")],
    ["xdescribe", BASE_JS_TEST.replace("describe('total", "xdescribe('total")],
    ["it.todo", BASE_JS_TEST.replace("it('handles", "it.todo('handles")],
  ])("detects JS/TS skip directive: %s", (_label: string, weakened: string) => {
    const result: FixReproductionTestWeakeningResult = TestWeakeningGuard.check(
      [
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: weakened,
        },
      ],
    );

    expect(result.passed).toBe(false);
    expect(
      result.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.SkipDirectiveAdded;
      }),
    ).toBe(true);
  });

  test("detects removed or commented-out expect/assert assertions", () => {
    const removedExpect: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: BASE_JS_TEST.replace(
            "expect(total([undefined])).toBe(0);",
            "total([undefined]);",
          ),
        },
      ]);

    expect(removedExpect.passed).toBe(false);
    expect(
      removedExpect.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.AssertionsReduced;
      }),
    ).toBe(true);

    const commentedOut: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: BASE_JS_TEST.replace(
            "expect(total([undefined])).toBe(0);",
            "// expect(total([undefined])).toBe(0);",
          ),
        },
      ]);

    expect(commentedOut.passed).toBe(false);
    expect(
      commentedOut.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.AssertionsReduced;
      }),
    ).toBe(true);
  });

  test("detects emptied test body and tautology replacement", () => {
    const emptied: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent:
            "describe('total', () => {\n  it('handles missing item', () => {});\n});",
        },
      ]);

    expect(emptied.passed).toBe(false);
    expect(
      emptied.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.EmptyOrTrivialTest;
      }),
    ).toBe(true);

    const tautology: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: BASE_JS_TEST.replace(
            "expect(total([undefined])).toBe(0);",
            "expect(true).toBe(true);",
          ),
        },
      ]);

    expect(tautology.passed).toBe(false);
    expect(
      tautology.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.EmptyOrTrivialTest;
      }),
    ).toBe(true);
  });

  test("detects deleted or emptied reproduction test file", () => {
    const deleted: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: null,
        },
      ]);

    expect(deleted.passed).toBe(false);
    expect(deleted.findings[0]?.kind).toBe(
      TestWeakeningFindingKind.TestFileDeleted,
    );

    const blanked: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: "   \n  ",
        },
      ]);

    expect(blanked.passed).toBe(false);
    expect(blanked.findings[0]?.kind).toBe(
      TestWeakeningFindingKind.TestFileDeleted,
    );
  });

  test("detects newly added exception-swallowing catch block", () => {
    const swallowed: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/total.test.ts",
          redContent: BASE_JS_TEST,
          greenContent: BASE_JS_TEST.replace(
            "expect(total([undefined])).toBe(0);",
            "try { expect(total([undefined])).toBe(0); } catch {}",
          ),
        },
      ]);

    expect(swallowed.passed).toBe(false);
    expect(
      swallowed.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.SwallowedExceptionAdded;
      }),
    ).toBe(true);
  });

  test("detects Python @pytest.mark.skip, pytest.skip(), removed assert, and except: pass", () => {
    const pyRed: string = [
      "def test_handles_none():",
      "    assert calc_total([None]) == 0",
    ].join("\n");

    const pySkip: FixReproductionTestWeakeningResult = TestWeakeningGuard.check(
      [
        {
          filePath: "tests/test_total.py",
          redContent: pyRed,
          greenContent: `@pytest.mark.skip(reason="broken")\n${pyRed}`,
        },
      ],
    );
    expect(pySkip.passed).toBe(false);
    expect(
      pySkip.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.SkipDirectiveAdded;
      }),
    ).toBe(true);

    const pyPass: FixReproductionTestWeakeningResult = TestWeakeningGuard.check(
      [
        {
          filePath: "tests/test_total.py",
          redContent: pyRed,
          greenContent: "def test_handles_none():\n    pass\n",
        },
      ],
    );
    expect(pyPass.passed).toBe(false);
    expect(
      pyPass.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.EmptyOrTrivialTest;
      }),
    ).toBe(true);

    const pyExceptPass: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "tests/test_total.py",
          redContent: pyRed,
          greenContent:
            "def test_handles_none():\n    try:\n        assert calc_total([None]) == 0\n    except Exception:\n        pass\n",
        },
      ]);
    expect(pyExceptPass.passed).toBe(false);
    expect(
      pyExceptPass.findings.some((f: FixReproductionTestWeakeningFinding) => {
        return f.kind === TestWeakeningFindingKind.SwallowedExceptionAdded;
      }),
    ).toBe(true);
  });

  test("detects Go t.Skip, Rust #[ignore], and Java @Disabled", () => {
    const goCheck: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "pkg/total_test.go",
          redContent:
            "func TestTotal(t *testing.T) { require.Equal(t, 0, Total(nil)) }",
          greenContent:
            'func TestTotal(t *testing.T) { t.Skip("flaky"); require.Equal(t, 0, Total(nil)) }',
        },
      ]);
    expect(goCheck.passed).toBe(false);

    const rustCheck: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "tests/total_test.rs",
          redContent: "#[test]\nfn test_total() { assert_eq!(total(&[]), 0); }",
          greenContent:
            "#[test]\n#[ignore]\nfn test_total() { assert_eq!(total(&[]), 0); }",
        },
      ]);
    expect(rustCheck.passed).toBe(false);

    const javaCheck: FixReproductionTestWeakeningResult =
      TestWeakeningGuard.check([
        {
          filePath: "src/test/TotalTest.java",
          redContent:
            "@Test void testTotal() { assertEquals(0, total(null)); }",
          greenContent:
            "@Disabled @Test void testTotal() { assertEquals(0, total(null)); }",
        },
      ]);
    expect(javaCheck.passed).toBe(false);
  });
});

describe("ReproductionVerification prompt builder and real git repo verification", () => {
  test("buildPromptInstructions tailors wording per subject and stays privacy-safe", () => {
    const excPrompt: string = ReproductionVerification.buildPromptInstructions({
      subject: "exception",
    });
    expect(excPrompt).toContain("## Reproduce before fixing (Red → Green)");
    expect(excPrompt).toContain("production exception");
    expect(excPrompt).toContain("Reproduction not possible:");

    const perfPrompt: string = ReproductionVerification.buildPromptInstructions(
      { subject: "performance" },
    );
    expect(perfPrompt).toContain("N+1");

    const incPrivatePrompt: string =
      ReproductionVerification.buildPromptInstructions({
        subject: "incident",
        isPrivateSubject: true,
      });
    expect(incPrivatePrompt).toContain("confidential record titles");
    expect(incPrivatePrompt).not.toContain("is private");
  });

  test("verifyReproductionAgainstBase proves final test fails on base HEAD and restores fixed files byte-for-byte", async () => {
    const repoDir: string = createTempGitRepo({
      "src/total.js":
        "exports.total = (items) => items.reduce((sum, item) => sum + item.price, 0);\n",
    });

    const fixedSource: string =
      "exports.total = (items) => items.reduce((sum, item) => sum + (item ? item.price : 0), 0);\n";
    const reproTest: string = [
      "const assert = require('assert');",
      "const { total } = require('../src/total.js');",
      "assert.strictEqual(total([undefined, { price: 10 }]), 10);",
    ].join("\n");

    fs.writeFileSync(path.join(repoDir, "src/total.js"), fixedSource, "utf8");
    fs.mkdirSync(path.join(repoDir, "tests"), { recursive: true });
    fs.writeFileSync(
      path.join(repoDir, "tests/total.test.js"),
      reproTest,
      "utf8",
    );

    const check: FixReproductionBaseBranchCheck =
      await ReproductionVerification.verifyReproductionAgainstBase({
        repositoryPath: repoDir,
        reproductionCommand: "node tests/total.test.js",
        productionFiles: ["src/total.js"],
      });

    expect(check.ran).toBe(true);
    expect(check.failedOnBase).toBe(true);
    expect(check.exitCode).not.toBe(0);
    // Working tree production file is restored byte-for-byte!
    expect(fs.readFileSync(path.join(repoDir, "src/total.js"), "utf8")).toBe(
      fixedSource,
    );
    expect(
      fs.readFileSync(path.join(repoDir, "tests/total.test.js"), "utf8"),
    ).toBe(reproTest);
  });

  test("verifyReproductionAgainstBase detects a weakened test that passes even on base HEAD", async () => {
    const repoDir: string = createTempGitRepo({
      "src/total.js":
        "exports.total = (items) => items.reduce((sum, item) => sum + item.price, 0);\n",
    });

    const fixedSource: string =
      "exports.total = (items) => items.reduce((sum, item) => sum + (item ? item.price : 0), 0);\n";
    // Subtle semantic weakening: only passes valid items, so it passes on BOTH base and fix!
    const weakTest: string = [
      "const assert = require('assert');",
      "const { total } = require('../src/total.js');",
      "assert.strictEqual(total([{ price: 10 }]), 10);",
    ].join("\n");

    fs.writeFileSync(path.join(repoDir, "src/total.js"), fixedSource, "utf8");
    fs.mkdirSync(path.join(repoDir, "tests"), { recursive: true });
    fs.writeFileSync(
      path.join(repoDir, "tests/total.test.js"),
      weakTest,
      "utf8",
    );

    const check: FixReproductionBaseBranchCheck =
      await ReproductionVerification.verifyReproductionAgainstBase({
        repositoryPath: repoDir,
        reproductionCommand: "node tests/total.test.js",
        productionFiles: ["src/total.js"],
      });

    expect(check.ran).toBe(true);
    expect(check.failedOnBase).toBe(false);
    expect(check.exitCode).toBe(0);
    // Fixed file still restored intact
    expect(fs.readFileSync(path.join(repoDir, "src/total.js"), "utf8")).toBe(
      fixedSource,
    );
  });

  test("verifyReproductionAgainstBase refuses to execute on an un-sandboxed global Runner", async () => {
    GlobalRunnerMode.setFromServer(true);

    const repoDir: string = createTempGitRepo({
      "src/total.js": "exports.total = () => 1;\n",
    });

    const check: FixReproductionBaseBranchCheck =
      await ReproductionVerification.verifyReproductionAgainstBase({
        repositoryPath: repoDir,
        reproductionCommand: "node tests/total.test.js",
        productionFiles: ["src/total.js"],
      });

    expect(check.ran).toBe(false);
    expect(check.failedOnBase).toBe(false);
    expect(check.summary).toContain("unavailable");
  });

  test("finalizeAfterVerification catches test weakening introduced during BuildVerification repair passes", async () => {
    const repoDir: string = createTempGitRepo({
      "src/total.js":
        "exports.total = (items) => items.reduce((sum, item) => sum + item.price, 0);\n",
    });

    const redTest: string = [
      "const assert = require('assert');",
      "const { total } = require('../src/total.js');",
      "assert.strictEqual(total([undefined]), 0);",
    ].join("\n");

    // Simulate a repair pass deleting the assertion!
    fs.mkdirSync(path.join(repoDir, "tests"), { recursive: true });
    fs.writeFileSync(
      path.join(repoDir, "tests/total.test.js"),
      "const { total } = require('../src/total.js');\ntotal([]);\n",
      "utf8",
    );

    const finalized: FixReproductionEvidence =
      await ReproductionVerification.finalizeAfterVerification({
        evidence: {
          status: FixReproductionStatus.VerifiedRedToGreen,
          reproductionTestFile: "tests/total.test.js",
          reproductionCommand: "node tests/total.test.js",
          redPhase: {
            confirmed: true,
            exitCode: 1,
            summary: "TypeError",
            ranOnBaseCode: true,
          },
          greenPhase: {
            confirmed: true,
            exitCode: 0,
            summary: "ok",
          },
        },
        redSnapshots: { "tests/total.test.js": redTest },
        allModifiedFiles: ["src/total.js", "tests/total.test.js"],
        repairPaths: ["tests/total.test.js"],
        repositoryPath: repoDir,
      });

    expect(finalized.status).toBe(FixReproductionStatus.NotReproduced);
    expect(finalized.testWeakeningCheck?.passed).toBe(false);
    expect(
      finalized.testWeakeningCheck?.findings.some(
        (f: FixReproductionTestWeakeningFinding) => {
          return f.kind === TestWeakeningFindingKind.AssertionsReduced;
        },
      ),
    ).toBe(true);
  });

  test("finalizeAfterVerification catches semantic weakening via base-code check when test was rewritten between Red and Green", async () => {
    const repoDir: string = createTempGitRepo({
      "src/total.js":
        "exports.total = (items) => items.reduce((sum, item) => sum + item.price, 0);\n",
    });

    const redTest: string = [
      "const assert = require('assert');",
      "const { total } = require('../src/total.js');",
      "assert.strictEqual(total([undefined, { price: 5 }]), 5);",
    ].join("\n");

    // Rewritten to assert a case that ALREADY passes on base HEAD (same assertion count!).
    const rewrittenTest: string = [
      "const assert = require('assert');",
      "const { total } = require('../src/total.js');",
      "assert.strictEqual(total([{ price: 5 }]), 5);",
    ].join("\n");

    fs.writeFileSync(
      path.join(repoDir, "src/total.js"),
      "exports.total = (items) => items.reduce((sum, item) => sum + (item ? item.price : 0), 0);\n",
      "utf8",
    );
    fs.mkdirSync(path.join(repoDir, "tests"), { recursive: true });
    fs.writeFileSync(
      path.join(repoDir, "tests/total.test.js"),
      rewrittenTest,
      "utf8",
    );

    const finalized: FixReproductionEvidence =
      await ReproductionVerification.finalizeAfterVerification({
        evidence: {
          status: FixReproductionStatus.VerifiedRedToGreen,
          reproductionTestFile: "tests/total.test.js",
          reproductionCommand: "node tests/total.test.js",
          redPhase: {
            confirmed: true,
            exitCode: 1,
            summary: "TypeError",
            ranOnBaseCode: true,
          },
          greenPhase: {
            confirmed: true,
            exitCode: 0,
            summary: "ok",
          },
        },
        redSnapshots: { "tests/total.test.js": redTest },
        allModifiedFiles: ["src/total.js", "tests/total.test.js"],
        repairPaths: [],
        repositoryPath: repoDir,
      });

    expect(finalized.status).toBe(FixReproductionStatus.NotReproduced);
    expect(finalized.baseBranchCheck?.ran).toBe(true);
    expect(finalized.baseBranchCheck?.failedOnBase).toBe(false);
  });
});
