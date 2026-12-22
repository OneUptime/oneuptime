import { describe, expect, test } from "@jest/globals";
import FixReproductionStatus, {
  FixReproductionEvidence,
  MAX_REPRODUCTION_COMMAND_LENGTH,
  MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
  MAX_REPRODUCTION_REASON_LENGTH,
  MAX_REPRODUCTION_TEST_FILE_LENGTH,
  MAX_TEST_WEAKENING_FINDINGS,
  TestWeakeningFindingKind,
  isValidFixReproductionStatus,
  parseFixReproductionEvidence,
  redactReproductionText,
  renderFixReproductionPullRequestSection,
} from "../../../Types/AI/FixReproductionStatus";

describe("FixReproductionStatus enum and validation", () => {
  test("recognizes only the three valid statuses", () => {
    expect(isValidFixReproductionStatus("VerifiedRedToGreen")).toBe(true);
    expect(isValidFixReproductionStatus("NotReproduced")).toBe(true);
    expect(isValidFixReproductionStatus("Skipped")).toBe(true);
    expect(isValidFixReproductionStatus("Passed")).toBe(false);
    expect(isValidFixReproductionStatus("")).toBe(false);
    expect(isValidFixReproductionStatus(null)).toBe(false);
    expect(isValidFixReproductionStatus(42)).toBe(false);
  });

  test("parseFixReproductionEvidence rejects non-objects and unknown statuses", () => {
    expect(parseFixReproductionEvidence(null)).toBeNull();
    expect(parseFixReproductionEvidence(undefined)).toBeNull();
    expect(parseFixReproductionEvidence("VerifiedRedToGreen")).toBeNull();
    expect(parseFixReproductionEvidence([])).toBeNull();
    expect(parseFixReproductionEvidence({})).toBeNull();
    expect(parseFixReproductionEvidence({ status: "Unknown" })).toBeNull();
  });

  test("parseFixReproductionEvidence parses a valid VerifiedRedToGreen payload cleanly", () => {
    const parsed: FixReproductionEvidence | null = parseFixReproductionEvidence(
      {
        status: FixReproductionStatus.VerifiedRedToGreen,
        reproductionTestFile: "./src\\cart\\total.test.ts",
        reproductionCommand: "npx jest src/cart/total.test.ts",
        redPhase: {
          confirmed: true,
          exitCode: 1,
          summary: "TypeError: Cannot read properties of undefined",
          observedAt: "2026-12-07T15:00:00.000Z",
          ranOnBaseCode: true,
        },
        greenPhase: {
          confirmed: true,
          exitCode: 0,
          summary: "1 passed, 1 total",
          observedAt: "2026-12-07T15:01:00.000Z",
        },
        testWeakeningCheck: {
          passed: true,
          findings: [],
          summary: "Passed",
        },
        baseBranchCheck: {
          ran: true,
          failedOnBase: true,
          exitCode: 1,
          summary: "Failed on HEAD as expected",
        },
      },
    );

    expect(parsed).toEqual({
      status: FixReproductionStatus.VerifiedRedToGreen,
      reproductionTestFile: "src/cart/total.test.ts",
      reproductionCommand: "npx jest src/cart/total.test.ts",
      redPhase: {
        confirmed: true,
        exitCode: 1,
        summary: "TypeError: Cannot read properties of undefined",
        observedAt: "2026-12-07T15:00:00.000Z",
        ranOnBaseCode: true,
      },
      greenPhase: {
        confirmed: true,
        exitCode: 0,
        summary: "1 passed, 1 total",
        observedAt: "2026-12-07T15:01:00.000Z",
      },
      testWeakeningCheck: {
        passed: true,
        findings: [],
        summary: "Passed",
      },
      baseBranchCheck: {
        ran: true,
        failedOnBase: true,
        exitCode: 1,
        summary: "Failed on HEAD as expected",
      },
    });
  });

  test("fail-closed: downgrades VerifiedRedToGreen to NotReproduced when Red or Green phase is missing or unconfirmed", () => {
    const missingBoth: FixReproductionEvidence | null =
      parseFixReproductionEvidence({
        status: FixReproductionStatus.VerifiedRedToGreen,
      });

    expect(missingBoth?.status).toBe(FixReproductionStatus.NotReproduced);
    expect(missingBoth?.reason).toContain("confirmed Red");

    const missingGreen: FixReproductionEvidence | null =
      parseFixReproductionEvidence({
        status: FixReproductionStatus.VerifiedRedToGreen,
        redPhase: { confirmed: true, exitCode: 1, summary: "failed" },
        greenPhase: { confirmed: false, exitCode: 1, summary: "still failed" },
      });

    expect(missingGreen?.status).toBe(FixReproductionStatus.NotReproduced);
  });

  test("fail-closed: downgrades VerifiedRedToGreen when testWeakeningCheck failed or has findings", () => {
    const parsed: FixReproductionEvidence | null = parseFixReproductionEvidence(
      {
        status: FixReproductionStatus.VerifiedRedToGreen,
        redPhase: { confirmed: true, exitCode: 1, summary: "failed" },
        greenPhase: { confirmed: true, exitCode: 0, summary: "passed" },
        testWeakeningCheck: {
          // Even a forged passed:true with non-empty findings is forced false.
          passed: true,
          findings: [
            {
              kind: TestWeakeningFindingKind.SkipDirectiveAdded,
              filePath: "src/cart.test.ts",
              detail: "Added it.skip",
            },
          ],
        },
      },
    );

    expect(parsed?.status).toBe(FixReproductionStatus.NotReproduced);
    expect(parsed?.testWeakeningCheck?.passed).toBe(false);
    expect(parsed?.testWeakeningCheck?.findings).toHaveLength(1);
  });

  test("fail-closed: downgrades VerifiedRedToGreen when baseBranchCheck ran and passed on base code", () => {
    const parsed: FixReproductionEvidence | null = parseFixReproductionEvidence(
      {
        status: FixReproductionStatus.VerifiedRedToGreen,
        redPhase: { confirmed: true, exitCode: 1, summary: "failed" },
        greenPhase: { confirmed: true, exitCode: 0, summary: "passed" },
        baseBranchCheck: {
          ran: true,
          failedOnBase: false,
          exitCode: 0,
          summary: "Test passed on unmodified HEAD",
        },
      },
    );

    expect(parsed?.status).toBe(FixReproductionStatus.NotReproduced);
    expect(parsed?.reason).toContain("unmodified HEAD");
  });

  test("caps overly long fields, strips control characters, rejects path traversal, and caps findings", () => {
    const manyFindings: Array<Record<string, unknown>> = Array.from(
      { length: MAX_TEST_WEAKENING_FINDINGS + 10 },
      (_unused: unknown, index: number) => {
        return {
          kind: TestWeakeningFindingKind.AssertionsReduced,
          filePath: `tests/t${index}.test.ts`,
          detail: `finding ${index}`,
        };
      },
    );

    const parsed: FixReproductionEvidence | null = parseFixReproductionEvidence(
      {
        status: FixReproductionStatus.NotReproduced,
        reproductionTestFile: "../../etc/passwd",
        reproductionCommand: `${"c".repeat(MAX_REPRODUCTION_COMMAND_LENGTH + 50)}\u0000\nnext`,
        reason: "r".repeat(MAX_REPRODUCTION_REASON_LENGTH + 50),
        redPhase: {
          confirmed: true,
          exitCode: 1.9,
          summary: "s".repeat(MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH + 50),
        },
        testWeakeningCheck: {
          passed: false,
          findings: [
            { kind: "NotARealKind", filePath: "a.ts", detail: "ignored" },
            ...manyFindings,
          ],
        },
      },
    );

    expect(parsed).not.toBeNull();
    // Path traversal dropped
    expect(parsed?.reproductionTestFile).toBeUndefined();
    expect(parsed?.reproductionCommand).toHaveLength(
      MAX_REPRODUCTION_COMMAND_LENGTH,
    );
    expect(parsed?.reproductionCommand).not.toContain("\u0000");
    expect(parsed?.reproductionCommand).not.toContain("\n");
    expect(parsed?.reason).toHaveLength(MAX_REPRODUCTION_REASON_LENGTH);
    expect(parsed?.redPhase?.exitCode).toBe(1);
    expect(parsed?.redPhase?.summary).toHaveLength(
      MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
    );
    expect(parsed?.testWeakeningCheck?.findings.length).toBeLessThanOrEqual(
      MAX_TEST_WEAKENING_FINDINGS,
    );

    // Valid long file path is capped to MAX_REPRODUCTION_TEST_FILE_LENGTH
    const longPath: FixReproductionEvidence | null =
      parseFixReproductionEvidence({
        status: FixReproductionStatus.Skipped,
        reproductionTestFile: `tests/${"a".repeat(MAX_REPRODUCTION_TEST_FILE_LENGTH + 40)}.test.ts`,
      });
    expect(longPath?.reproductionTestFile).toHaveLength(
      MAX_REPRODUCTION_TEST_FILE_LENGTH,
    );
  });
});

describe("renderFixReproductionPullRequestSection", () => {
  test("renders VerifiedRedToGreen with test file, command, Red/Green exit codes, checks, and collapsed Red output", () => {
    const markdown: string = renderFixReproductionPullRequestSection({
      status: FixReproductionStatus.VerifiedRedToGreen,
      reproductionTestFile: "src/cart/total.test.ts",
      reproductionCommand: "npx jest src/cart/total.test.ts",
      redPhase: {
        confirmed: true,
        exitCode: 1,
        summary: "FAIL src/cart/total.test.ts\nTypeError: cannot read price",
        ranOnBaseCode: true,
      },
      greenPhase: {
        confirmed: true,
        exitCode: 0,
        summary: "PASS src/cart/total.test.ts",
      },
      testWeakeningCheck: {
        passed: true,
        findings: [],
      },
      baseBranchCheck: {
        ran: true,
        failedOnBase: true,
        exitCode: 1,
      },
    });

    expect(markdown).toContain("## ✅ Reproduction verification (Red → Green)");
    expect(markdown).toContain("`VerifiedRedToGreen`");
    expect(markdown).toContain("`src/cart/total.test.ts`");
    expect(markdown).toContain("`npx jest src/cart/total.test.ts`");
    expect(markdown).toContain("failed (exit code `1`) on base code");
    expect(markdown).toContain("passed (exit code `0`)");
    expect(markdown).toContain("**Test-weakening check:** Passed");
    expect(markdown).toContain("**Base-code check:** Confirmed");
    expect(markdown).toContain(
      "<details><summary>Reproduction failure output (Red)</summary>",
    );
    expect(markdown).toContain("TypeError: cannot read price");
  });

  test("renders NotReproduced with reason, test-weakening findings, and post-fix failure output", () => {
    const markdown: string = renderFixReproductionPullRequestSection({
      status: FixReproductionStatus.NotReproduced,
      reproductionTestFile: "src/cart/total.test.ts",
      reproductionCommand: "npx jest src/cart/total.test.ts",
      reason: "Test weakening detected between Red and Green.",
      redPhase: {
        confirmed: true,
        exitCode: 1,
        summary: "Red failure",
      },
      greenPhase: {
        confirmed: false,
        exitCode: 1,
        summary: "Still failing after fix",
      },
      testWeakeningCheck: {
        passed: false,
        findings: [
          {
            kind: TestWeakeningFindingKind.SkipDirectiveAdded,
            filePath: "src/cart/total.test.ts",
            detail: "Added .skip directive",
          },
        ],
      },
      baseBranchCheck: {
        ran: true,
        failedOnBase: false,
        exitCode: 0,
      },
    });

    expect(markdown).toContain(
      "## ⚠️ Reproduction verification (Not reproduced)",
    );
    expect(markdown).toContain("`NotReproduced`");
    expect(markdown).toContain("Test weakening detected");
    expect(markdown).toContain("**Test-weakening check:** Failed");
    expect(markdown).toContain("Added \\.skip directive");
    expect(markdown).toContain(
      "**Base-code check:** Failed — final reproduction test passed on unmodified base code",
    );
    expect(markdown).toContain(
      "<details><summary>Post-fix reproduction output (Green failed)</summary>",
    );
    expect(markdown).toContain("Still failing after fix");
  });

  test("renders Skipped cleanly with status and reason", () => {
    const markdown: string = renderFixReproductionPullRequestSection({
      status: FixReproductionStatus.Skipped,
      reason:
        "Command execution is unavailable on an un-sandboxed global Runner.",
    });

    expect(markdown).toContain("## ℹ️ Reproduction verification (Skipped)");
    expect(markdown).toContain("`Skipped`");
    expect(markdown).toContain("un\\-sandboxed global Runner");
    expect(markdown).not.toContain("<details>");
  });

  test("sanitizes Markdown injection, backticks, </details> breakout, and redacts secrets", () => {
    const secretToken: string = "ghp_1234567890abcdef1234567890abcdef1234";
    const bearerSecret: string =
      "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload";

    const markdown: string = renderFixReproductionPullRequestSection({
      status: FixReproductionStatus.VerifiedRedToGreen,
      reproductionTestFile: "tests/repro`evil`.test.ts",
      reproductionCommand: `TOKEN=${secretToken} jest tests/repro.test.ts --grep "\`cmd\`"`,
      redPhase: {
        confirmed: true,
        exitCode: 1,
        summary: `Authorization: ${bearerSecret}\n\`\`\`\n</details><script>alert(1)</script>`,
        ranOnBaseCode: true,
      },
      greenPhase: {
        confirmed: true,
        exitCode: 0,
        summary: "ok",
      },
    });

    expect(markdown).not.toContain(secretToken);
    expect(markdown).not.toContain("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9");
    expect(markdown).toContain("[REDACTED");
    // Embedded backticks use a longer fence so inline code stays intact
    expect(markdown).toContain("``tests/repro`evil`.test.ts``");
    // Embedded triple backticks use a 4-backtick fence and </details is neutralized
    expect(markdown).toContain("````text");
    expect(markdown).toContain("<\\/details>");
    expect(markdown).not.toContain("</details><script>");

    // Markdown injection in reason is escaped
    const injected: string = renderFixReproductionPullRequestSection({
      status: FixReproductionStatus.NotReproduced,
      reason: "[click](https://evil.example)\n# Fake Heading",
    });
    expect(injected).not.toContain("[click](https://evil.example)");
    expect(injected).not.toContain("\n# Fake Heading");
    expect(injected).toContain("\\[click\\]\\(https://evil\\.example\\)");
  });

  test("supports custom redactor and hides raw command output for private subjects without mentioning incident/alert", () => {
    const customRedacted: string = redactReproductionText(
      "secret=my-custom-val",
      (text: string): string => {
        return text.replace("my-custom-val", "[CUSTOM_REDACTED]");
      },
    );
    expect(customRedacted).toContain("[CUSTOM_REDACTED]");

    for (const status of [
      FixReproductionStatus.VerifiedRedToGreen,
      FixReproductionStatus.NotReproduced,
      FixReproductionStatus.Skipped,
    ]) {
      const rendered: string = renderFixReproductionPullRequestSection(
        {
          status,
          reproductionTestFile: "src/pool.test.ts",
          reproductionCommand: "npx jest src/pool.test.ts",
          redPhase: {
            confirmed: status === FixReproductionStatus.VerifiedRedToGreen,
            exitCode: 1,
            summary: "Private customer Acme Bank outage details",
          },
          greenPhase: {
            confirmed: status === FixReproductionStatus.VerifiedRedToGreen,
            exitCode:
              status === FixReproductionStatus.VerifiedRedToGreen ? 0 : 1,
            summary: "Private customer Acme Bank failure output",
          },
          reason: "Could not reproduce locally.",
        },
        { isPrivateSubject: true },
      );

      expect(rendered).not.toContain("Acme Bank");
      expect(rendered).not.toContain("<details>");
      expect(rendered.toLowerCase()).not.toContain("incident");
      expect(rendered.toLowerCase()).not.toContain("alert");
      expect(rendered.toLowerCase()).not.toContain("draft");
      expect(rendered).not.toContain("Root Cause");
    }
  });
});
