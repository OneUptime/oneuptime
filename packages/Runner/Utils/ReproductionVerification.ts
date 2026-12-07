import { execFile } from "child_process";
import fs from "fs";
import path from "path";
import { runsProjectAuthoredCommands } from "../Config";
import {
  RunnerSandboxDriver,
  RunnerSandboxManager,
  SandboxExecutionResult,
  SandboxNetworkPolicy,
} from "../Sandbox/RunnerSandboxDriver";
import GlobalRunnerMode from "./GlobalRunnerMode";
import {
  getCodeFixCommandEnvironment,
  withoutRunnerOwnEnvironment,
} from "./RunnerOwnEnvironment";
import SecretRedactor from "./SecretRedactor";
import WorkspaceFileAccess, { WorkspaceTarget } from "./WorkspaceFileAccess";
import CodeAgentWorkspaceGuard, {
  CommandGuardDecision,
} from "Common/Server/Utils/AI/CodeFix/CodeAgentWorkspaceGuard";
import logger from "Common/Server/Utils/Logger";
import FixReproductionStatus, {
  FixReproductionBaseBranchCheck,
  FixReproductionEvidence,
  FixReproductionPhaseResult,
  FixReproductionTestWeakeningFinding,
  FixReproductionTestWeakeningResult,
  MAX_REPRODUCTION_COMMAND_LENGTH,
  MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
  MAX_REPRODUCTION_REASON_LENGTH,
  MAX_TEST_WEAKENING_FINDINGS,
  TestWeakeningFindingKind,
  renderFixReproductionPullRequestSection,
  sanitizeReproductionMultiline,
  sanitizeReproductionSingleLine,
} from "Common/Types/AI/FixReproductionStatus";

/*
 * Reproduce-before-fixing (Red-to-Green) protocol for AI code fixes
 * (issue #13198).
 *
 * Pure state machine + deterministic test-weakening guard + Runner-side
 * workspace verification:
 *   1. Prompt instructions tell FixException, FixFromIncident, and
 *      FixPerformance runs (on Runners that can execute commands) to write a
 *      minimal reproduction test first, run it to confirm Red on base code,
 *      apply the fix, and re-run it to confirm Green.
 *   2. ReproductionStateMachine observes actual file edits and run_command
 *      executions inside InHouseCodeAgent (never trusting LLM self-claims
 *      alone), tracking Initial -> RedConfirmed -> GreenConfirmed ->
 *      VerifiedRedToGreen | NotReproduced | Skipped.
 *   3. TestWeakeningGuard compares Red and Green test file snapshots to detect
 *      deleted test files, added skip/ignore directives, removed assertions,
 *      removed test cases, emptied/tautological tests, or newly added
 *      exception-swallowing catch blocks.
 *   4. Runner post-fix verification re-checks disk snapshots after any
 *      BuildVerification repair passes and can verify the final reproduction
 *      test against unmodified base code (HEAD) in a sandboxed, atomic
 *      try/finally check.
 */

export type ReproductionSubject =
  | "exception"
  | "incident"
  | "performance"
  | "llm-quality";

export enum ReproductionPhaseState {
  Initial = "Initial",
  RedConfirmed = "RedConfirmed",
  GreenConfirmed = "GreenConfirmed",
  Skipped = "Skipped",
}

export const GLOBAL_RUNNER_REPRODUCTION_SKIP_REASON: string =
  "Command execution is unavailable on this Runner (un-sandboxed global Runner). Red-to-Green reproduction verification was skipped; your repository's CI checks the pull request.";

export const REPRODUCTION_BASE_CHECK_TIMEOUT_MS: number = 2 * 60 * 1000;
const MAX_SNAPSHOT_FILE_BYTES: number = 512 * 1024;
const MAX_TRACKED_TEST_FILES: number = 20;
const STDIO_DRAIN_GRACE_MS: number = 500;
const GIT_SHOW_MAX_BUFFER_BYTES: number = 16 * 1024 * 1024;

export interface ReproductionCommandEvent {
  command: string;
  exitCode: number | null;
  timedOut: boolean;
  output: string;
  observedAt?: string | undefined;
  /*
   * On-disk content of tracked test files captured right after the command
   * completed (null when a file no longer exists on disk).
   */
  testFileSnapshots?: Record<string, string | null> | undefined;
}

export interface TestWeakeningFileSnapshot {
  filePath: string;
  redContent: string;
  // Null indicates the file was deleted or moved out of tests before Green.
  greenContent: string | null;
}

export interface ReproductionStateMachineOptions {
  enabled: boolean;
  skipReason?: string | undefined;
}

export interface FinalizeReproductionOptions {
  finalTestSnapshots?: Record<string, string | null> | undefined;
  agentSummary?: string | undefined;
}

export interface SandboxedTestRunResult {
  exitCode: number | null;
  timedOut: boolean;
  output: string;
  refused: boolean;
  refusalReason?: string | undefined;
  spawnError?: string | undefined;
}

interface BackedUpFile {
  relativePath: string;
  absolutePath: string;
  existedInWorkingTree: boolean;
  workingTreeBytes: Buffer | null;
  existedInHead: boolean;
  headBytes: Buffer | null;
}

// Normalize a repository-relative path to POSIX separators without leading "./".
export function normalizeRepoRelativePath(filePath: string): string {
  return filePath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^\.\/+/, "")
    .replace(/\/+/g, "/");
}

// Recognize test files across JS/TS, Python, Go, Rust, Java, Ruby, PHP, C#, Elixir.
export function isTestFilePath(filePath: string): boolean {
  const normalized: string = normalizeRepoRelativePath(filePath);

  if (!normalized) {
    return false;
  }

  const lower: string = normalized.toLowerCase();

  // Standard test directories
  const testDirPattern: RegExp =
    /(?:^|\/)(?:__tests__|tests?|specs?|e2e|integration)(?:\/|$)/;
  if (testDirPattern.test(lower)) {
    return true;
  }

  const baseName: string = lower.split("/").pop() || lower;

  // Common filename patterns across languages
  const testFilePatterns: ReadonlyArray<RegExp> = [
    /(?:\.|_)(?:test|spec)\.[cm]?[jt]sx?$/,
    /^test_[^/]+\.py$/,
    /_test\.py$/,
    /_test\.go$/,
    /(?:_spec|_test)\.rb$/,
    /(?:test|tests|spec|it)\.(?:java|kt|scala)$/,
    /_test\.rs$/,
    /test\.php$/,
    /(?:test|tests)\.cs$/,
    /_test\.exs$/,
    /^(?:test|repro|reproduction)\.[cm]?[jt]sx?$/,
    /^repro[^/]*\.(?:js|ts|mjs|cjs|py|go|rb|rs)$/,
  ];

  return testFilePatterns.some((pattern: RegExp): boolean => {
    return pattern.test(baseName);
  });
}

// Pure install/lint/inspect commands that are not test executions on their own.
const NON_TEST_ONLY_COMMAND_PATTERNS: ReadonlyArray<RegExp> = [
  /^\s*(?:npm|yarn|pnpm|bun)\s+(?:ci|install|i|add|remove|uninstall|audit|outdated|ls|list)\b/i,
  /^\s*(?:pip|pip3|uv\s+pip|poetry)\s+(?:install|add|lock|show)\b/i,
  /^\s*(?:eslint|prettier|tsc|mypy|flake8|ruff|black|isort|pylint|rubocop|gofmt|golangci-lint|clippy)\b/i,
  /^\s*(?:ls|cat|head|tail|grep|rg|find|wc|pwd|echo|mkdir|rm|cp|mv|chmod|touch|git)\b/i,
  /^\s*cargo\s+(?:build|check|clippy|fmt)\b/i,
  /^\s*go\s+(?:build|vet|mod)\b/i,
];

const TEST_RUNNER_COMMAND_PATTERNS: ReadonlyArray<RegExp> = [
  /\b(?:jest|vitest|mocha|ava|tap|jasmine|karma|playwright|cypress)\b/i,
  /\b(?:npm|yarn|pnpm)\s+(?:run\s+)?test(?::[\w:-]+)?\b/i,
  /\b(?:npm|yarn|pnpm)\s+t\b/i,
  /\b(?:bun|deno)\s+test\b/i,
  /\bnode\s+[^\n]*--test\b/i,
  /\b(?:pytest|py\.test|nosetests|tox)\b/i,
  /\bpython3?\s+-m\s+(?:pytest|unittest)\b/i,
  /\bgo\s+test\b/i,
  /\bcargo\s+test\b/i,
  /\b(?:\.\/)?(?:mvn|mvnw|gradle|gradlew|sbt)\s+[^\n]*test\b/i,
  /\b(?:rspec|minitest)\b/i,
  /\b(?:rake|rails)\s+test\b/i,
  /\b(?:phpunit|pest)\b/i,
  /\bdotnet\s+test\b/i,
  /\bmix\s+test\b/i,
  /\bctest\b/i,
];

// Decide whether a shell command is executing tests (or directly running a modified test file).
export function isLikelyTestCommand(
  command: string,
  testFiles?: Iterable<string> | undefined,
): boolean {
  const trimmed: string = command.trim();

  if (!trimmed) {
    return false;
  }

  const hasTestRunner: boolean = TEST_RUNNER_COMMAND_PATTERNS.some(
    (pattern: RegExp): boolean => {
      return pattern.test(trimmed);
    },
  );

  if (hasTestRunner) {
    return true;
  }

  // Reject pure install/lint/inspect commands that contain no test runner.
  if (
    NON_TEST_ONLY_COMMAND_PATTERNS.some((pattern: RegExp): boolean => {
      return pattern.test(trimmed);
    })
  ) {
    return false;
  }

  // Check if the command directly invokes one of the tracked test files (e.g. `node tests/repro.js`).
  if (testFiles) {
    const lowerCommand: string = trimmed.toLowerCase();
    const directRuntimePattern: RegExp =
      /\b(?:node|tsx|ts-node|python|python3|ruby|php|bash|sh)\b/i;

    for (const file of testFiles) {
      const normalized: string = normalizeRepoRelativePath(file).toLowerCase();
      const baseName: string = normalized.split("/").pop() || normalized;

      if (
        (normalized && lowerCommand.includes(normalized)) ||
        (baseName &&
          directRuntimePattern.test(trimmed) &&
          lowerCommand.includes(baseName))
      ) {
        return true;
      }
    }
  }

  return false;
}

// Extract explicit test file arguments mentioned in a shell command.
function extractMentionedTestFileTokens(command: string): Array<string> {
  const tokens: Array<string> = command
    .split(/\s+/)
    .map((token: string): string => {
      return token.replace(/^["'`]+|["'`;,&|()]+$/g, "");
    })
    .filter((token: string): boolean => {
      return Boolean(token) && !token.startsWith("-");
    });

  const fileExtensionPattern: RegExp = /\.[a-z0-9]{1,5}$/i;

  return tokens.filter((token: string): boolean => {
    return (
      fileExtensionPattern.test(token) &&
      isTestFilePath(normalizeRepoRelativePath(token))
    );
  });
}

/*
 * Check whether a post-fix test command actually covers the reproduction test
 * (matching command, naming one of the reproduction test files, or running a
 * broader suite without targeting a different single test file).
 */
export function commandCoversReproductionTest(
  command: string,
  reproductionCommand: string | null,
  reproductionTestFiles: ReadonlySet<string>,
): boolean {
  const trimmed: string = command.trim();

  if (!trimmed) {
    return false;
  }

  if (reproductionCommand && trimmed === reproductionCommand.trim()) {
    return true;
  }

  const lowerCommand: string = trimmed.toLowerCase();

  for (const file of reproductionTestFiles) {
    const normalized: string = normalizeRepoRelativePath(file).toLowerCase();
    const baseName: string = normalized.split("/").pop() || normalized;

    if (
      (normalized && lowerCommand.includes(normalized)) ||
      (baseName && lowerCommand.includes(baseName))
    ) {
      return true;
    }
  }

  // If the command explicitly targets other test file(s) and none of ours, it does not cover our repro test.
  const mentionedTestFiles: Array<string> =
    extractMentionedTestFileTokens(trimmed);

  if (mentionedTestFiles.length > 0) {
    return false;
  }

  return isLikelyTestCommand(trimmed, reproductionTestFiles);
}

/*
 * Extract a structured "Reproduction not possible: <reason>" line from the
 * code agent's final summary, if the agent explicitly reported that local
 * reproduction was impossible in this environment.
 */
export function extractNotReproducedReason(summary: string): string | null {
  if (!summary) {
    return null;
  }

  const match: RegExpMatchArray | null = summary.match(
    /^\s*(?:[-*]\s*)?(?:\*\*)?reproduction\s+not\s+possible(?:\*\*)?\s*:\s*(?:\*\*)?\s*(.+)$/im,
  );

  if (!match || !match[1]) {
    return null;
  }

  const cleaned: string = sanitizeReproductionSingleLine(
    match[1],
    MAX_REPRODUCTION_REASON_LENGTH,
  );

  return cleaned || null;
}

// Keep the tail of command output (where assertion errors live), sanitized and bounded.
function summarizeCommandOutput(output: string): string {
  const redacted: string = SecretRedactor.redact(output || "");
  const trimmed: string = redacted.trim();

  if (!trimmed) {
    return "";
  }

  const tail: string =
    trimmed.length > MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH
      ? `...${trimmed.slice(-(MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH - 3))}`
      : trimmed;

  return sanitizeReproductionMultiline(
    tail,
    MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
  );
}

/*
 * Strip comments from source code while preserving string literals so
 * commenting out an assertion reduces the active assertion count, while URLs
 * like "https://..." inside strings stay intact.
 */
export function stripCommentsForAssertionCheck(
  source: string,
  filePath: string,
): string {
  const lower: string = filePath.toLowerCase();
  const usesHashComments: boolean =
    lower.endsWith(".py") ||
    lower.endsWith(".rb") ||
    lower.endsWith(".ex") ||
    lower.endsWith(".exs") ||
    lower.endsWith(".sh");

  let result: string = "";
  let i: number = 0;
  let quote: string | null = null;
  let inBlockComment: boolean = false;
  let inLineComment: boolean = false;

  while (i < source.length) {
    const ch: string = source[i]!;
    const next: string = source[i + 1] || "";

    if (inLineComment) {
      if (ch === "\n") {
        inLineComment = false;
        result += ch;
      }
      i++;
      continue;
    }

    if (inBlockComment) {
      if (ch === "*" && next === "/") {
        inBlockComment = false;
        i += 2;
        continue;
      }
      if (ch === "\n") {
        result += "\n";
      }
      i++;
      continue;
    }

    if (quote) {
      result += ch;
      if (ch === "\\" && i + 1 < source.length) {
        result += next;
        i += 2;
        continue;
      }
      if (ch === quote) {
        quote = null;
      }
      i++;
      continue;
    }

    if (ch === "'" || ch === '"' || ch === "`") {
      quote = ch;
      result += ch;
      i++;
      continue;
    }

    if (usesHashComments && ch === "#") {
      inLineComment = true;
      i++;
      continue;
    }

    if (!usesHashComments && ch === "/" && next === "/") {
      inLineComment = true;
      i += 2;
      continue;
    }

    if (!usesHashComments && ch === "/" && next === "*") {
      inBlockComment = true;
      i += 2;
      continue;
    }

    result += ch;
    i++;
  }

  return result;
}

function countMatches(text: string, pattern: RegExp): number {
  const flags: string = pattern.flags.includes("g")
    ? pattern.flags
    : `${pattern.flags}g`;
  const globalRegex: RegExp = new RegExp(pattern.source, flags);
  const matches: RegExpMatchArray | null = text.match(globalRegex);
  return matches ? matches.length : 0;
}

interface WeakeningPatternRule {
  label: string;
  pattern: RegExp;
}

const SKIP_DIRECTIVE_RULES: ReadonlyArray<WeakeningPatternRule> = [
  {
    label: ".skip / .todo directive",
    pattern: /\b(?:it|test|describe|context|suite)\.(?:skip|todo|fixme)\s*\(/,
  },
  {
    label: "xit / xtest / xdescribe directive",
    pattern: /\b(?:xit|xtest|xdescribe|xcontext|pending)\s*\(/,
  },
  {
    label: "pytest skip/xfail directive",
    pattern:
      /@pytest\.mark\.(?:skip|skipif|xfail)\b|\bpytest\.(?:skip|xfail)\s*\(/,
  },
  {
    label: "unittest skip directive",
    pattern: /@unittest\.skip(?:If|Unless)?\b|\bself\.skipTest\s*\(/,
  },
  {
    label: "Go t.Skip directive",
    pattern: /\bt\.Skip(?:f|Now)?\s*\(/,
  },
  {
    label: "Rust #[ignore] directive",
    pattern: /#\s*\[\s*ignore\b/,
  },
  {
    label: "Java/C# @Disabled/@Ignore directive",
    pattern: /@(?:Disabled|Ignore)\b|\[Ignore\b/,
  },
  {
    label: "Ruby skip directive",
    pattern: /\bskip\s*(?:\(|["'])/,
  },
];

const ASSERTION_PATTERNS: ReadonlyArray<RegExp> = [
  /\bexpect\s*\(/,
  /\bexpectTypeOf\s*\(/,
  /\bassert(?:\.\w+)?\s*\(/,
  /\bassert(?:_eq|_ne)?!\s*\(/,
  /\bdebug_assert(?:_eq|_ne)?!\s*\(/,
  /\bself\.assert\w+\s*\(/,
  /\b(?:Assertions\.)?assert[A-Z]\w*\s*\(/,
  /\bassertThat\s*\(/,
  /\bpytest\.raises\s*\(/,
  /(?:^|[;\n])[ \t]*assert\s+(?!=)/m,
  /\b(?:require|assert)\.[A-Z]\w*\s*\(/,
  /\bt\.(?:Error|Errorf|Fatal|Fatalf|Fail|FailNow)\s*\(/,
  /\.should\b/,
];

const TEST_CASE_DECLARATION_PATTERNS: ReadonlyArray<RegExp> = [
  /\b(?:it|test)\s*\(/,
  /^\s*(?:async\s+)?def\s+test_\w+\s*\(/m,
  /^\s*func\s+Test\w+\s*\(/m,
  /#\s*\[\s*(?:tokio::)?test\b/,
  /@Test\b/,
];

const EMPTY_OR_TAUTOLOGY_RULES: ReadonlyArray<WeakeningPatternRule> = [
  {
    label: "empty test body",
    pattern:
      /\b(?:it|test)\s*\([^)]*,\s*(?:async\s*)?(?:\([^)]*\)\s*=>|function\s*\([^)]*\))\s*\{\s*\}\s*\)/,
  },
  {
    label: "empty Python test body",
    pattern:
      /def\s+test_\w+\s*\([^)]*\)\s*:\s*\n[ \t]*(?:pass|\.\.\.)[ \t]*(?:\n|$)/,
  },
  {
    label: "empty Go test body",
    pattern: /func\s+Test\w+\s*\([^)]*\)\s*\{\s*\}/,
  },
  {
    label: "trivial tautology assertion",
    pattern:
      /\bexpect\s*\(\s*(?:true|1|"ok"|'ok')\s*\)\s*\.\s*(?:toBe|toEqual|toStrictEqual)\s*\(\s*(?:true|1|"ok"|'ok')\s*\)|\bexpect\s*\(\s*true\s*\)\s*\.\s*toBeTruthy\s*\(\s*\)|(?:^|[;\n])[ \t]*assert\s+True\b|\bassert\s*\(\s*true\s*\)|\bassert_eq!\s*\(\s*true\s*,\s*true\s*\)/m,
  },
];

const SWALLOWED_EXCEPTION_RULES: ReadonlyArray<WeakeningPatternRule> = [
  {
    label: "empty catch block",
    pattern: /\bcatch\s*(?:\([^)]*\))?\s*\{\s*\}/,
  },
  {
    label: "empty Python except block",
    pattern: /\bexcept(?:\s+[^:\n]+)?\s*:\s*\n[ \t]*(?:pass|\.\.\.)\b/,
  },
];

function countAssertions(activeSource: string): number {
  let total: number = 0;

  for (const pattern of ASSERTION_PATTERNS) {
    total += countMatches(activeSource, pattern);
  }

  return total;
}

function countTestCases(activeSource: string): number {
  let total: number = 0;

  for (const pattern of TEST_CASE_DECLARATION_PATTERNS) {
    total += countMatches(activeSource, pattern);
  }

  return total;
}

/*
 * Deterministic guard that compares each reproduction test file between Red
 * (when it failed on base code) and Green (when it passed after the fix).
 */
export class TestWeakeningGuard {
  public static check(
    snapshots: Array<TestWeakeningFileSnapshot>,
  ): FixReproductionTestWeakeningResult {
    const findings: Array<FixReproductionTestWeakeningFinding> = [];
    const seenKeys: Set<string> = new Set<string>();

    const addFinding: (finding: FixReproductionTestWeakeningFinding) => void = (
      finding: FixReproductionTestWeakeningFinding,
    ): void => {
      if (findings.length >= MAX_TEST_WEAKENING_FINDINGS) {
        return;
      }

      const key: string = `${finding.kind}:${finding.filePath}:${finding.detail}`;

      if (seenKeys.has(key)) {
        return;
      }

      seenKeys.add(key);
      findings.push(finding);
    };

    for (const snapshot of snapshots) {
      const filePath: string = normalizeRepoRelativePath(snapshot.filePath);

      if (
        snapshot.greenContent === null ||
        snapshot.greenContent.trim().length === 0
      ) {
        addFinding({
          kind: TestWeakeningFindingKind.TestFileDeleted,
          filePath,
          detail:
            "Reproduction test file was deleted or emptied between Red and Green.",
        });
        continue;
      }

      // Fast path: byte-for-byte identical test file cannot have been weakened.
      if (snapshot.redContent === snapshot.greenContent) {
        continue;
      }

      const redActive: string = stripCommentsForAssertionCheck(
        snapshot.redContent,
        filePath,
      );
      const greenActive: string = stripCommentsForAssertionCheck(
        snapshot.greenContent,
        filePath,
      );

      // 1. Newly introduced skip / ignore / todo directives.
      for (const rule of SKIP_DIRECTIVE_RULES) {
        const redCount: number = countMatches(redActive, rule.pattern);
        const greenCount: number = countMatches(greenActive, rule.pattern);

        if (greenCount > redCount) {
          addFinding({
            kind: TestWeakeningFindingKind.SkipDirectiveAdded,
            filePath,
            detail: `Added ${rule.label} (${redCount} -> ${greenCount}) between Red and Green.`,
          });
        }
      }

      // 2. Removed assertions in active code.
      const redAssertions: number = countAssertions(redActive);
      const greenAssertions: number = countAssertions(greenActive);

      if (redAssertions > 0 && greenAssertions < redAssertions) {
        addFinding({
          kind: TestWeakeningFindingKind.AssertionsReduced,
          filePath,
          detail: `Assertion count dropped from ${redAssertions} (Red) to ${greenAssertions} (Green).`,
        });
      }

      // 3. Removed test case declarations.
      const redTestCases: number = countTestCases(redActive);
      const greenTestCases: number = countTestCases(greenActive);

      if (redTestCases > 0 && greenTestCases < redTestCases) {
        addFinding({
          kind: TestWeakeningFindingKind.TestCaseRemoved,
          filePath,
          detail: `Test case count dropped from ${redTestCases} (Red) to ${greenTestCases} (Green).`,
        });
      }

      // 4. Newly introduced empty test bodies or trivial tautology assertions.
      for (const rule of EMPTY_OR_TAUTOLOGY_RULES) {
        const redCount: number = countMatches(redActive, rule.pattern);
        const greenCount: number = countMatches(greenActive, rule.pattern);

        if (greenCount > redCount) {
          addFinding({
            kind: TestWeakeningFindingKind.EmptyOrTrivialTest,
            filePath,
            detail: `Introduced ${rule.label} (${redCount} -> ${greenCount}) between Red and Green.`,
          });
        }
      }

      // 5. Newly introduced exception-swallowing catch/except blocks.
      for (const rule of SWALLOWED_EXCEPTION_RULES) {
        const redCount: number = countMatches(redActive, rule.pattern);
        const greenCount: number = countMatches(greenActive, rule.pattern);

        if (greenCount > redCount) {
          addFinding({
            kind: TestWeakeningFindingKind.SwallowedExceptionAdded,
            filePath,
            detail: `Introduced ${rule.label} (${redCount} -> ${greenCount}) between Red and Green.`,
          });
        }
      }
    }

    if (findings.length === 0) {
      return {
        passed: true,
        findings: [],
        summary:
          "Passed: reproduction test was not weakened between Red and Green.",
      };
    }

    return {
      passed: false,
      findings,
      summary: `Test weakening detected: ${findings
        .map((f: FixReproductionTestWeakeningFinding): string => {
          return f.filePath ? `${f.filePath}: ${f.detail}` : f.detail;
        })
        .join("; ")}`,
    };
  }
}

/*
 * Pure Red-to-Green state machine tracking transitions:
 *   Initial -> RedConfirmed -> GreenConfirmed -> VerifiedRedToGreen | NotReproduced
 *   Skipped -> Skipped
 */
export class ReproductionStateMachine {
  private state: ReproductionPhaseState;
  private readonly skipReason: string | undefined;

  private readonly modifiedTestFiles: Set<string> = new Set<string>();
  private readonly modifiedProductionFiles: Set<string> = new Set<string>();
  private readonly deletedTestFiles: Set<string> = new Set<string>();
  private readonly redPathToCurrentPath: Map<string, string> = new Map<
    string,
    string
  >();

  private reproductionTestFile: string | null = null;
  private reproductionTestFilesAtRed: Set<string> = new Set<string>();
  private reproductionCommand: string | null = null;

  private redSnapshots: Map<string, string> = new Map<string, string>();
  private greenSnapshots: Map<string, string | null> = new Map<
    string,
    string | null
  >();

  private redPhase: FixReproductionPhaseResult | null = null;
  private greenPhase: FixReproductionPhaseResult | null = null;
  private baseBranchCheck: FixReproductionBaseBranchCheck | null = null;
  private explicitNotReproducedReason: string | null = null;
  private productionModifiedBeforeRed: boolean = false;

  public constructor(options: ReproductionStateMachineOptions) {
    this.state = options.enabled
      ? ReproductionPhaseState.Initial
      : ReproductionPhaseState.Skipped;
    this.skipReason = options.skipReason;
  }

  public getState(): ReproductionPhaseState {
    return this.state;
  }

  public getReproductionTestFile(): string | null {
    return this.reproductionTestFile;
  }

  public getReproductionCommand(): string | null {
    return this.reproductionCommand;
  }

  public getTrackedTestFiles(): Array<string> {
    const tracked: Set<string> = new Set<string>();

    for (const file of this.modifiedTestFiles) {
      tracked.add(file);
    }

    for (const redPath of this.reproductionTestFilesAtRed) {
      tracked.add(this.redPathToCurrentPath.get(redPath) || redPath);
    }

    return Array.from(tracked).slice(0, MAX_TRACKED_TEST_FILES);
  }

  public getRedSnapshots(): Record<string, string> {
    const record: Record<string, string> = {};

    for (const [redPath, content] of this.redSnapshots.entries()) {
      const currentPath: string =
        this.redPathToCurrentPath.get(redPath) || redPath;
      record[currentPath] = content;
    }

    return record;
  }

  public recordFileWrite(filePath: string): void {
    if (this.state === ReproductionPhaseState.Skipped) {
      return;
    }

    const normalized: string = normalizeRepoRelativePath(filePath);

    if (!normalized) {
      return;
    }

    if (isTestFilePath(normalized)) {
      if (this.modifiedTestFiles.size < MAX_TRACKED_TEST_FILES) {
        this.modifiedTestFiles.add(normalized);
      }
      this.deletedTestFiles.delete(normalized);

      // Editing a reproduction test after Green requires re-confirming Green.
      if (
        this.state === ReproductionPhaseState.GreenConfirmed &&
        this.isCurrentReproductionTestFile(normalized)
      ) {
        this.state = ReproductionPhaseState.RedConfirmed;
      }

      return;
    }

    this.modifiedProductionFiles.add(normalized);

    if (this.state === ReproductionPhaseState.Initial) {
      this.productionModifiedBeforeRed = true;
    }

    // Editing production code after Green requires re-confirming Green on the final code.
    if (this.state === ReproductionPhaseState.GreenConfirmed) {
      this.state = ReproductionPhaseState.RedConfirmed;
    }
  }

  public recordFileDelete(filePath: string): void {
    if (this.state === ReproductionPhaseState.Skipped) {
      return;
    }

    const normalized: string = normalizeRepoRelativePath(filePath);

    if (!normalized) {
      return;
    }

    if (
      isTestFilePath(normalized) ||
      this.isCurrentReproductionTestFile(normalized)
    ) {
      this.deletedTestFiles.add(normalized);
      this.modifiedTestFiles.delete(normalized);

      if (
        this.state === ReproductionPhaseState.GreenConfirmed &&
        this.isCurrentReproductionTestFile(normalized)
      ) {
        this.state = ReproductionPhaseState.RedConfirmed;
      }
    }
  }

  public recordFileMove(fromPath: string, toPath: string): void {
    if (this.state === ReproductionPhaseState.Skipped) {
      return;
    }

    const fromNormalized: string = normalizeRepoRelativePath(fromPath);
    const toNormalized: string = normalizeRepoRelativePath(toPath);

    if (!fromNormalized || !toNormalized) {
      return;
    }

    const trackedRedKey: string | null =
      this.findRedKeyForCurrentPath(fromNormalized);

    if (trackedRedKey) {
      if (isTestFilePath(toNormalized)) {
        this.redPathToCurrentPath.set(trackedRedKey, toNormalized);
        this.modifiedTestFiles.delete(fromNormalized);
        this.modifiedTestFiles.add(toNormalized);

        if (this.reproductionTestFile === fromNormalized) {
          this.reproductionTestFile = toNormalized;
        }
      } else {
        // Moved out of tests: treat the reproduction test as deleted.
        this.deletedTestFiles.add(fromNormalized);
        this.modifiedProductionFiles.add(toNormalized);
      }

      if (this.state === ReproductionPhaseState.GreenConfirmed) {
        this.state = ReproductionPhaseState.RedConfirmed;
      }

      return;
    }

    this.recordFileDelete(fromNormalized);
    this.recordFileWrite(toNormalized);
  }

  public recordCommandExecution(event: ReproductionCommandEvent): void {
    if (this.state === ReproductionPhaseState.Skipped) {
      return;
    }

    const command: string = sanitizeReproductionSingleLine(
      event.command,
      MAX_REPRODUCTION_COMMAND_LENGTH,
    );

    if (!command) {
      return;
    }

    const trackedTests: Set<string> = new Set<string>(
      this.getTrackedTestFiles(),
    );

    if (!isLikelyTestCommand(command, trackedTests)) {
      return;
    }

    const observedAt: string = event.observedAt || new Date().toISOString();
    const isSpawnOrNotFoundExit: boolean =
      event.exitCode === 126 || event.exitCode === 127;

    if (this.state === ReproductionPhaseState.Initial) {
      /*
       * Red requires:
       *   1. At least one test file has been created/edited
       *   2. No production code has been modified yet (runs on base code)
       *   3. The test command actually failed (non-zero, not timed out, not 126/127)
       */
      if (
        this.modifiedTestFiles.size > 0 &&
        this.modifiedProductionFiles.size === 0 &&
        !event.timedOut &&
        event.exitCode !== null &&
        event.exitCode !== 0 &&
        !isSpawnOrNotFoundExit
      ) {
        this.captureRedPhase(command, event, observedAt);
      }

      return;
    }

    if (this.state === ReproductionPhaseState.RedConfirmed) {
      // Still on base code (no production edits yet): allow refining Red or detect false Red.
      if (this.modifiedProductionFiles.size === 0) {
        if (!event.timedOut && event.exitCode === 0) {
          // Test now passes on unmodified base code — no longer Red!
          if (
            commandCoversReproductionTest(
              command,
              this.reproductionCommand,
              this.getCurrentReproductionTestFileSet(),
            )
          ) {
            this.resetRedPhase();
          }
          return;
        }

        if (
          !event.timedOut &&
          event.exitCode !== null &&
          event.exitCode !== 0 &&
          !isSpawnOrNotFoundExit
        ) {
          this.captureRedPhase(command, event, observedAt);
        }

        return;
      }

      // Production code has been modified: check if this command covers the reproduction test.
      if (
        !commandCoversReproductionTest(
          command,
          this.reproductionCommand,
          this.getCurrentReproductionTestFileSet(),
        )
      ) {
        return;
      }

      if (!event.timedOut && event.exitCode === 0) {
        this.state = ReproductionPhaseState.GreenConfirmed;
        this.greenPhase = {
          confirmed: true,
          exitCode: 0,
          summary: summarizeCommandOutput(event.output),
          observedAt,
        };
        this.captureGreenSnapshots(event.testFileSnapshots);
      } else {
        this.greenPhase = {
          confirmed: false,
          exitCode: event.exitCode,
          summary: summarizeCommandOutput(event.output),
          observedAt,
        };
      }

      return;
    }

    if (this.state === ReproductionPhaseState.GreenConfirmed) {
      if (
        !commandCoversReproductionTest(
          command,
          this.reproductionCommand,
          this.getCurrentReproductionTestFileSet(),
        )
      ) {
        return;
      }

      if (!event.timedOut && event.exitCode === 0) {
        this.greenPhase = {
          confirmed: true,
          exitCode: 0,
          summary: summarizeCommandOutput(event.output),
          observedAt,
        };
        this.captureGreenSnapshots(event.testFileSnapshots);
      } else {
        // Regressed back to Red!
        this.state = ReproductionPhaseState.RedConfirmed;
        this.greenPhase = {
          confirmed: false,
          exitCode: event.exitCode,
          summary: summarizeCommandOutput(event.output),
          observedAt,
        };
      }
    }
  }

  public markNotReproduced(reason: string): void {
    const cleaned: string = sanitizeReproductionSingleLine(
      reason,
      MAX_REPRODUCTION_REASON_LENGTH,
    );

    if (cleaned) {
      this.explicitNotReproducedReason = cleaned;
    }
  }

  public applyBaseBranchCheck(check: FixReproductionBaseBranchCheck): void {
    this.baseBranchCheck = check;
  }

  public finalize(
    options: FinalizeReproductionOptions = {},
  ): FixReproductionEvidence {
    if (this.state === ReproductionPhaseState.Skipped) {
      return {
        status: FixReproductionStatus.Skipped,
        reason: this.skipReason || GLOBAL_RUNNER_REPRODUCTION_SKIP_REASON,
      };
    }

    const summaryReason: string | null = options.agentSummary
      ? extractNotReproducedReason(options.agentSummary)
      : null;
    const notedReason: string | null =
      this.explicitNotReproducedReason || summaryReason;

    if (this.state === ReproductionPhaseState.Initial) {
      const defaultReason: string = this.productionModifiedBeforeRed
        ? "Production code was modified before confirming a failing reproduction test on base code (missing Red phase)."
        : this.modifiedTestFiles.size === 0
          ? "No reproduction test was added and confirmed failing on base code before applying the fix."
          : "No failing reproduction test run was confirmed on base code (missing Red phase).";

      return {
        status: FixReproductionStatus.NotReproduced,
        ...(this.reproductionTestFile
          ? { reproductionTestFile: this.reproductionTestFile }
          : {}),
        ...(this.reproductionCommand
          ? { reproductionCommand: this.reproductionCommand }
          : {}),
        reason: notedReason || defaultReason,
      };
    }

    const weakeningCheck: FixReproductionTestWeakeningResult | undefined =
      this.evaluateWeakening(options.finalTestSnapshots);

    if (this.state === ReproductionPhaseState.RedConfirmed) {
      const reason: string =
        weakeningCheck && !weakeningCheck.passed
          ? weakeningCheck.summary ||
            "Reproduction test was weakened or removed after Red confirmation."
          : this.greenPhase && !this.greenPhase.confirmed
            ? "Reproduction test failed on base code (Red), but did not pass after applying the fix (Green phase failed)."
            : notedReason ||
              "Reproduction test failed on base code (Red), but was not confirmed passing on the final fix (missing Green phase).";

      return {
        status: FixReproductionStatus.NotReproduced,
        ...(this.reproductionTestFile
          ? { reproductionTestFile: this.reproductionTestFile }
          : {}),
        ...(this.reproductionCommand
          ? { reproductionCommand: this.reproductionCommand }
          : {}),
        ...(this.redPhase ? { redPhase: this.redPhase } : {}),
        ...(this.greenPhase ? { greenPhase: this.greenPhase } : {}),
        ...(weakeningCheck ? { testWeakeningCheck: weakeningCheck } : {}),
        ...(this.baseBranchCheck
          ? { baseBranchCheck: this.baseBranchCheck }
          : {}),
        reason,
      };
    }

    // GreenConfirmed: enforce test-weakening guard and base-code check fail-closed.
    if (weakeningCheck && !weakeningCheck.passed) {
      return {
        status: FixReproductionStatus.NotReproduced,
        ...(this.reproductionTestFile
          ? { reproductionTestFile: this.reproductionTestFile }
          : {}),
        ...(this.reproductionCommand
          ? { reproductionCommand: this.reproductionCommand }
          : {}),
        ...(this.redPhase ? { redPhase: this.redPhase } : {}),
        ...(this.greenPhase ? { greenPhase: this.greenPhase } : {}),
        testWeakeningCheck: weakeningCheck,
        ...(this.baseBranchCheck
          ? { baseBranchCheck: this.baseBranchCheck }
          : {}),
        reason:
          weakeningCheck.summary ||
          "Reproduction test was weakened or removed between Red and Green.",
      };
    }

    if (
      this.baseBranchCheck &&
      this.baseBranchCheck.ran &&
      !this.baseBranchCheck.failedOnBase
    ) {
      return {
        status: FixReproductionStatus.NotReproduced,
        ...(this.reproductionTestFile
          ? { reproductionTestFile: this.reproductionTestFile }
          : {}),
        ...(this.reproductionCommand
          ? { reproductionCommand: this.reproductionCommand }
          : {}),
        ...(this.redPhase ? { redPhase: this.redPhase } : {}),
        ...(this.greenPhase ? { greenPhase: this.greenPhase } : {}),
        ...(weakeningCheck ? { testWeakeningCheck: weakeningCheck } : {}),
        baseBranchCheck: this.baseBranchCheck,
        reason:
          this.baseBranchCheck.summary ||
          "Post-fix verification showed the final reproduction test passed on unmodified base code.",
      };
    }

    return {
      status: FixReproductionStatus.VerifiedRedToGreen,
      ...(this.reproductionTestFile
        ? { reproductionTestFile: this.reproductionTestFile }
        : {}),
      ...(this.reproductionCommand
        ? { reproductionCommand: this.reproductionCommand }
        : {}),
      ...(this.redPhase ? { redPhase: this.redPhase } : {}),
      ...(this.greenPhase ? { greenPhase: this.greenPhase } : {}),
      ...(weakeningCheck ? { testWeakeningCheck: weakeningCheck } : {}),
      ...(this.baseBranchCheck
        ? { baseBranchCheck: this.baseBranchCheck }
        : {}),
    };
  }

  private captureRedPhase(
    command: string,
    event: ReproductionCommandEvent,
    observedAt: string,
  ): void {
    this.state = ReproductionPhaseState.RedConfirmed;
    this.reproductionCommand = command;
    this.reproductionTestFilesAtRed = new Set<string>(this.modifiedTestFiles);
    this.redPathToCurrentPath.clear();
    this.reproductionTestFile = this.pickPrimaryTestFile(
      command,
      this.reproductionTestFilesAtRed,
    );
    this.redPhase = {
      confirmed: true,
      exitCode: event.exitCode,
      summary: summarizeCommandOutput(event.output),
      observedAt,
      ranOnBaseCode: true,
    };

    this.redSnapshots = new Map<string, string>();
    const snapshots: Record<string, string | null> =
      event.testFileSnapshots || {};

    for (const file of this.reproductionTestFilesAtRed) {
      const content: string | null | undefined = snapshots[file];

      if (typeof content === "string") {
        this.redSnapshots.set(file, content);
      }
    }
  }

  private resetRedPhase(): void {
    this.state = ReproductionPhaseState.Initial;
    this.reproductionCommand = null;
    this.reproductionTestFile = null;
    this.reproductionTestFilesAtRed.clear();
    this.redPathToCurrentPath.clear();
    this.redSnapshots.clear();
    this.greenSnapshots.clear();
    this.redPhase = null;
    this.greenPhase = null;
  }

  private captureGreenSnapshots(
    snapshots?: Record<string, string | null> | undefined,
  ): void {
    if (!snapshots) {
      return;
    }

    for (const redPath of this.reproductionTestFilesAtRed) {
      const currentPath: string =
        this.redPathToCurrentPath.get(redPath) || redPath;

      if (this.deletedTestFiles.has(currentPath)) {
        this.greenSnapshots.set(redPath, null);
      } else if (Object.prototype.hasOwnProperty.call(snapshots, currentPath)) {
        this.greenSnapshots.set(redPath, snapshots[currentPath] ?? null);
      } else if (Object.prototype.hasOwnProperty.call(snapshots, redPath)) {
        this.greenSnapshots.set(redPath, snapshots[redPath] ?? null);
      }
    }
  }

  private evaluateWeakening(
    finalTestSnapshots?: Record<string, string | null> | undefined,
  ): FixReproductionTestWeakeningResult | undefined {
    const fileSnapshots: Array<TestWeakeningFileSnapshot> = [];

    for (const [redPath, redContent] of this.redSnapshots.entries()) {
      const currentPath: string =
        this.redPathToCurrentPath.get(redPath) || redPath;
      let greenContent: string | null;

      if (
        this.deletedTestFiles.has(currentPath) ||
        this.deletedTestFiles.has(redPath)
      ) {
        greenContent = null;
      } else if (
        finalTestSnapshots &&
        Object.prototype.hasOwnProperty.call(finalTestSnapshots, currentPath)
      ) {
        greenContent = finalTestSnapshots[currentPath] ?? null;
      } else if (
        finalTestSnapshots &&
        Object.prototype.hasOwnProperty.call(finalTestSnapshots, redPath)
      ) {
        greenContent = finalTestSnapshots[redPath] ?? null;
      } else if (this.greenSnapshots.has(redPath)) {
        greenContent = this.greenSnapshots.get(redPath) ?? null;
      } else {
        greenContent = redContent;
      }

      fileSnapshots.push({
        filePath: currentPath,
        redContent,
        greenContent,
      });
    }

    if (fileSnapshots.length === 0) {
      // Even without text snapshots, catch deletion of a tracked reproduction test file.
      const deletedReproFiles: Array<string> = Array.from(
        this.reproductionTestFilesAtRed,
      ).filter((redPath: string): boolean => {
        const currentPath: string =
          this.redPathToCurrentPath.get(redPath) || redPath;
        return (
          this.deletedTestFiles.has(redPath) ||
          this.deletedTestFiles.has(currentPath)
        );
      });

      if (deletedReproFiles.length > 0) {
        return TestWeakeningGuard.check(
          deletedReproFiles.map(
            (filePath: string): TestWeakeningFileSnapshot => {
              return { filePath, redContent: "", greenContent: null };
            },
          ),
        );
      }

      return undefined;
    }

    return TestWeakeningGuard.check(fileSnapshots);
  }

  private pickPrimaryTestFile(
    command: string,
    candidates: ReadonlySet<string>,
  ): string | null {
    const lowerCommand: string = command.toLowerCase();
    let fallback: string | null = null;

    for (const file of candidates) {
      fallback = file;
      const lowerFile: string = file.toLowerCase();
      const baseName: string = lowerFile.split("/").pop() || lowerFile;

      if (lowerCommand.includes(lowerFile) || lowerCommand.includes(baseName)) {
        return file;
      }
    }

    return fallback;
  }

  private getCurrentReproductionTestFileSet(): Set<string> {
    const current: Set<string> = new Set<string>();

    for (const redPath of this.reproductionTestFilesAtRed) {
      current.add(this.redPathToCurrentPath.get(redPath) || redPath);
    }

    return current;
  }

  private isCurrentReproductionTestFile(filePath: string): boolean {
    return this.findRedKeyForCurrentPath(filePath) !== null;
  }

  private findRedKeyForCurrentPath(filePath: string): string | null {
    for (const redPath of this.reproductionTestFilesAtRed) {
      const currentPath: string =
        this.redPathToCurrentPath.get(redPath) || redPath;

      if (currentPath === filePath) {
        return redPath;
      }
    }

    return null;
  }
}

function readGitHeadFileBytes(
  repositoryPath: string,
  relativePath: string,
): Promise<Buffer | null> {
  return new Promise<Buffer | null>((resolve: (val: Buffer | null) => void) => {
    execFile(
      "git",
      ["show", `HEAD:${relativePath}`],
      {
        cwd: repositoryPath,
        encoding: "buffer",
        maxBuffer: GIT_SHOW_MAX_BUFFER_BYTES,
        timeout: 30_000,
        env: withoutRunnerOwnEnvironment(),
      },
      (error: Error | null, stdout: Buffer) => {
        if (error) {
          resolve(null);
          return;
        }

        resolve(stdout);
      },
    );
  });
}

export default class ReproductionVerification {
  /*
   * Build the prompt section instructing the code agent to follow the
   * Reproduce-before-Fixing (Red -> Green) protocol. Only inject this when
   * `runsProjectAuthoredCommands()` is true.
   */
  public static buildPromptInstructions(options: {
    subject: ReproductionSubject;
    isPrivateSubject?: boolean | undefined;
  }): string {
    let targetDescription: string;

    if (options.subject === "exception") {
      targetDescription =
        "the production exception (matching the failing condition, inputs, or edge case from the stack trace)";
    } else if (options.subject === "performance") {
      targetDescription =
        "the measured performance defect (for example, asserting bounded query/call counts instead of an N+1 loop, or confirming independent operations execute concurrently rather than sequentially)";
    } else if (options.subject === "llm-quality") {
      targetDescription =
        "the clustered production LLM failure mode via a deterministic offline golden eval regression test (using synthetic, privacy-safe fixtures with mocked/stubbed LLM responses and zero live API calls or end-user PII)";
    } else {
      targetDescription =
        "the defective behavior identified by the analysis above";
    }

    const privacyRule: string = options.isPrivateSubject
      ? "\n- Do NOT include confidential record titles, customer names, or investigation prose in test names or comments."
      : "";

    return `## Reproduce before fixing (Red → Green)

You have \`run_command\` available on this Runner. Follow a strict Red-to-Green workflow instead of editing production code blindly:

1. **Reproduce (Red):** Before editing any production source file, add a minimal, focused test (following this repository's existing test conventions and framework) that captures ${targetDescription}. Run that test with \`run_command\` and confirm it **fails (non-zero exit code)** against the unmodified base code.
2. **Fix:** Implement the minimal production fix for the root cause.
3. **Verify (Green):** Re-run the exact same reproduction test (plus the relevant existing test suite) with \`run_command\` and confirm it **passes (exit code 0)**.

Rules for reproduction verification:
- Do NOT edit production source files until your reproduction test has failed on the base code.
- NEVER weaken, skip (\`.skip\`, \`xit\`, \`xtest\`, \`@pytest.mark.skip\`, \`t.Skip\`, etc.), empty, or delete your reproduction test to make it pass — the Runner checks the test diff between Red and Green automatically.
- Keep the reproduction test fast, deterministic, and free of external network calls.${privacyRule}
- If the issue genuinely cannot be reproduced locally in this environment (for example, it requires external infrastructure, live credentials, or a production-only race), state why on a single line starting with \`Reproduction not possible: <brief reason>\` in your final summary and still apply the best minimal fix you can.`;
  }

  public static createSkippedEvidence(
    reason: string = GLOBAL_RUNNER_REPRODUCTION_SKIP_REASON,
  ): FixReproductionEvidence {
    return {
      status: FixReproductionStatus.Skipped,
      reason: sanitizeReproductionSingleLine(
        reason,
        MAX_REPRODUCTION_REASON_LENGTH,
      ),
    };
  }

  public static createNotReproducedEvidence(
    reason: string,
  ): FixReproductionEvidence {
    return {
      status: FixReproductionStatus.NotReproduced,
      reason: sanitizeReproductionSingleLine(
        reason,
        MAX_REPRODUCTION_REASON_LENGTH,
      ),
    };
  }

  /*
   * Safely read on-disk snapshots of tracked test files inside the workspace.
   * Uses WorkspaceFileAccess so symlinks escaping the repository are never
   * followed. Missing files map to null (detects deleted reproduction tests).
   */
  public static async readWorkspaceTestSnapshots(
    repositoryPath: string,
    testFilePaths: Iterable<string>,
  ): Promise<Record<string, string | null>> {
    const snapshots: Record<string, string | null> = {};
    let count: number = 0;

    for (const rawPath of testFilePaths) {
      if (count >= MAX_TRACKED_TEST_FILES) {
        break;
      }

      const normalized: string = normalizeRepoRelativePath(rawPath);

      if (
        !normalized ||
        Object.prototype.hasOwnProperty.call(snapshots, normalized)
      ) {
        continue;
      }

      count++;

      try {
        const target: WorkspaceTarget =
          await WorkspaceFileAccess.resolveForRead(repositoryPath, normalized);
        const stats: fs.Stats = await fs.promises.stat(target.absolutePath);

        if (!stats.isFile() || stats.size > MAX_SNAPSHOT_FILE_BYTES) {
          snapshots[normalized] = null;
          continue;
        }

        snapshots[normalized] = await fs.promises.readFile(
          target.absolutePath,
          "utf8",
        );
      } catch {
        snapshots[normalized] = null;
      }
    }

    return snapshots;
  }

  /*
   * Run a sandboxed reproduction command in the workspace, obeying all
   * Global Runner / sandbox / secret-redaction / command-guard rules.
   */
  public static async runSandboxedTestCommand(data: {
    repositoryPath: string;
    command: string;
    timeoutMs?: number | undefined;
    sandboxDriver?: RunnerSandboxDriver | undefined;
  }): Promise<SandboxedTestRunResult> {
    if (!runsProjectAuthoredCommands()) {
      return {
        exitCode: null,
        timedOut: false,
        output:
          "Command execution is unavailable on this Runner (un-sandboxed global Runner).",
        refused: true,
        refusalReason:
          "Command execution is unavailable on this Runner (un-sandboxed global Runner).",
      };
    }

    const decision: CommandGuardDecision =
      CodeAgentWorkspaceGuard.evaluateCommand(data.command);

    if (!decision.allowed) {
      return {
        exitCode: null,
        timedOut: false,
        output: decision.reason || "Command refused by workspace guard.",
        refused: true,
        refusalReason: decision.reason || "Command refused by workspace guard.",
      };
    }

    const execution: SandboxExecutionResult =
      await RunnerSandboxManager.executeCodeFixCommand(
        {
          command: data.command,
          workspacePath: data.repositoryPath,
          timeoutMs: data.timeoutMs ?? REPRODUCTION_BASE_CHECK_TIMEOUT_MS,
          env: getCodeFixCommandEnvironment(),
          networkPolicy: SandboxNetworkPolicy.None,
          requireIsolatedSandbox: GlobalRunnerMode.isActive(),
          redactSecrets: true,
          stdioDrainGraceMs: STDIO_DRAIN_GRACE_MS,
          keepStartChars: 0,
          keepEndChars: 4000,
        },
        {
          isGlobalRunner: GlobalRunnerMode.isActive(),
          driverOverride: data.sandboxDriver,
        },
      );

    return {
      exitCode: execution.exitCode,
      timedOut: execution.timedOut,
      output: execution.output,
      refused: execution.refused,
      ...(execution.refusalReason
        ? { refusalReason: execution.refusalReason }
        : {}),
      ...(execution.spawnError ? { spawnError: execution.spawnError } : {}),
    };
  }

  /*
   * Post-fix verification against unmodified base code (HEAD):
   * temporarily swaps only the modified production files back to HEAD while
   * keeping the final reproduction test intact, runs the reproduction command
   * inside the sandbox, and unconditionally restores every production file
   * byte-for-byte in `finally`.
   *
   * Proves deterministically that the FINAL reproduction test fails without
   * the fix (catching subtle semantic weakening where a test was rewritten to
   * pass on both base and fixed code).
   */
  public static async verifyReproductionAgainstBase(data: {
    repositoryPath: string;
    reproductionCommand: string;
    productionFiles: Array<string>;
    buildCommand?: string | null | undefined;
    sandboxDriver?: RunnerSandboxDriver | undefined;
    log?: ((message: string) => Promise<void>) | undefined;
  }): Promise<FixReproductionBaseBranchCheck> {
    if (!runsProjectAuthoredCommands()) {
      return {
        ran: false,
        failedOnBase: false,
        summary:
          "Skipped base-code check: command execution is unavailable on this Runner.",
      };
    }

    if (!data.reproductionCommand.trim() || data.productionFiles.length === 0) {
      return {
        ran: false,
        failedOnBase: false,
        summary:
          "Skipped base-code check: no modified production files or reproduction command to check.",
      };
    }

    const repoExists: boolean = await fs.promises
      .stat(data.repositoryPath)
      .then((stats: fs.Stats): boolean => {
        return stats.isDirectory();
      })
      .catch((): boolean => {
        return false;
      });

    if (!repoExists) {
      return {
        ran: false,
        failedOnBase: false,
        summary: "Skipped base-code check: workspace directory does not exist.",
      };
    }

    // Back up every modified production file in memory before touching disk.
    const backups: Array<BackedUpFile> = [];
    const seen: Set<string> = new Set<string>();

    for (const rawPath of data.productionFiles) {
      const relativePath: string = normalizeRepoRelativePath(rawPath);

      if (
        !relativePath ||
        seen.has(relativePath) ||
        isTestFilePath(relativePath)
      ) {
        continue;
      }

      seen.add(relativePath);

      try {
        const target: WorkspaceTarget =
          await WorkspaceFileAccess.resolveForWrite(
            data.repositoryPath,
            relativePath,
          );
        const workingTreeBytes: Buffer | null = await fs.promises
          .readFile(target.absolutePath)
          .catch((): null => {
            return null;
          });
        const headBytes: Buffer | null = await readGitHeadFileBytes(
          data.repositoryPath,
          relativePath,
        );

        backups.push({
          relativePath,
          absolutePath: target.absolutePath,
          existedInWorkingTree: workingTreeBytes !== null,
          workingTreeBytes,
          existedInHead: headBytes !== null,
          headBytes,
        });
      } catch (error) {
        logger.debug(
          `Base-code reproduction check skipped path ${relativePath}: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    if (backups.length === 0) {
      return {
        ran: false,
        failedOnBase: false,
        summary:
          "Skipped base-code check: no restorable production files in workspace.",
      };
    }

    try {
      if (data.log) {
        await data.log(
          "Verifying final reproduction test against unmodified base code (HEAD)...",
        );
      }

      // Swap modified production files to HEAD state; keep reproduction test intact.
      for (const file of backups) {
        if (file.existedInHead && file.headBytes !== null) {
          await fs.promises.mkdir(path.dirname(file.absolutePath), {
            recursive: true,
          });
          await fs.promises.writeFile(file.absolutePath, file.headBytes);
        } else if (file.existedInWorkingTree) {
          await fs.promises.unlink(file.absolutePath).catch(() => {
            // Already absent.
          });
        }
      }

      // If the repo requires a build step, rebuild base code before running the test.
      if (data.buildCommand && data.buildCommand.trim()) {
        const buildExec: SandboxedTestRunResult =
          await ReproductionVerification.runSandboxedTestCommand({
            repositoryPath: data.repositoryPath,
            command: data.buildCommand.trim(),
            sandboxDriver: data.sandboxDriver,
          });

        if (buildExec.refused || buildExec.spawnError || buildExec.timedOut) {
          return {
            ran: false,
            failedOnBase: false,
            exitCode: buildExec.exitCode,
            summary:
              "Base-code check could not complete because the base build did not finish cleanly.",
          };
        }
      }

      const execution: SandboxedTestRunResult =
        await ReproductionVerification.runSandboxedTestCommand({
          repositoryPath: data.repositoryPath,
          command: data.reproductionCommand,
          sandboxDriver: data.sandboxDriver,
        });

      if (execution.refused || execution.spawnError || execution.timedOut) {
        return {
          ran: false,
          failedOnBase: false,
          exitCode: execution.exitCode,
          summary: execution.timedOut
            ? "Base-code check timed out while running the reproduction test."
            : execution.refusalReason ||
              "Base-code check could not execute the reproduction command.",
        };
      }

      if (execution.exitCode === 0) {
        return {
          ran: true,
          failedOnBase: false,
          exitCode: 0,
          summary:
            "Final reproduction test passed on unmodified base code (exit code 0) — it does not reproduce the defect.",
        };
      }

      if (
        execution.exitCode !== null &&
        execution.exitCode !== 126 &&
        execution.exitCode !== 127
      ) {
        return {
          ran: true,
          failedOnBase: true,
          exitCode: execution.exitCode,
          summary: `Confirmed: final reproduction test failed on unmodified base code (exit code ${execution.exitCode}).`,
        };
      }

      return {
        ran: false,
        failedOnBase: false,
        exitCode: execution.exitCode,
        summary: `Base-code check exited with code ${execution.exitCode ?? "unknown"} and could not confirm a test failure.`,
      };
    } finally {
      // Unconditionally restore every production file to its exact working-tree bytes.
      for (const file of backups) {
        try {
          if (file.existedInWorkingTree && file.workingTreeBytes !== null) {
            await fs.promises.mkdir(path.dirname(file.absolutePath), {
              recursive: true,
            });
            await fs.promises.writeFile(
              file.absolutePath,
              file.workingTreeBytes,
            );
          } else {
            await fs.promises.unlink(file.absolutePath).catch(() => {
              // File did not exist in working tree.
            });
          }
        } catch (restoreError) {
          logger.error(
            `Failed to restore ${file.relativePath} after base-code reproduction check: ${
              restoreError instanceof Error
                ? restoreError.message
                : String(restoreError)
            }`,
          );
        }
      }
    }
  }

  /*
   * Post-verification finalizer invoked by task handlers AFTER
   * BuildVerification.verifyWithRepairs completes and BEFORE committing:
   *   1. Re-reads reproduction test files on disk and re-runs
   *      TestWeakeningGuard against Red snapshots (catches any weakening
   *      introduced during BuildVerification repair passes).
   *   2. If BuildVerification ran repair passes that modified files, re-runs
   *      the reproduction command on the final tree to confirm it is still Green.
   *   3. If any reproduction test file changed between Red and the final tree,
   *      runs verifyReproductionAgainstBase to prove the final test still fails
   *      on unmodified base code.
   */
  public static async finalizeAfterVerification(data: {
    evidence: FixReproductionEvidence;
    redSnapshots?: Record<string, string> | undefined;
    allModifiedFiles: Array<string>;
    repairPaths: Array<string>;
    repositoryPath: string;
    buildCommand?: string | null | undefined;
    sandboxDriver?: RunnerSandboxDriver | undefined;
    log?: ((message: string) => Promise<void>) | undefined;
  }): Promise<FixReproductionEvidence> {
    if (data.evidence.status !== FixReproductionStatus.VerifiedRedToGreen) {
      return data.evidence;
    }

    const repoExists: boolean = await fs.promises
      .stat(data.repositoryPath)
      .then((stats: fs.Stats): boolean => {
        return stats.isDirectory();
      })
      .catch((): boolean => {
        return false;
      });

    if (!repoExists) {
      return data.evidence;
    }

    let currentEvidence: FixReproductionEvidence = { ...data.evidence };
    let testContentChangedAfterRed: boolean = false;

    const redSnapshotEntries: Array<[string, string]> = Object.entries(
      data.redSnapshots || {},
    );

    if (redSnapshotEntries.length > 0) {
      const trackedPaths: Array<string> = redSnapshotEntries.map(
        ([filePath]: [string, string]): string => {
          return filePath;
        },
      );
      const finalSnapshots: Record<string, string | null> =
        await ReproductionVerification.readWorkspaceTestSnapshots(
          data.repositoryPath,
          trackedPaths,
        );

      const guardInputs: Array<TestWeakeningFileSnapshot> =
        redSnapshotEntries.map(
          ([filePath, redContent]: [
            string,
            string,
          ]): TestWeakeningFileSnapshot => {
            const greenContent: string | null =
              finalSnapshots[filePath] ?? null;

            if (greenContent !== redContent) {
              testContentChangedAfterRed = true;
            }

            return {
              filePath,
              redContent,
              greenContent,
            };
          },
        );

      const weakeningCheck: FixReproductionTestWeakeningResult =
        TestWeakeningGuard.check(guardInputs);
      currentEvidence = {
        ...currentEvidence,
        testWeakeningCheck: weakeningCheck,
      };

      if (!weakeningCheck.passed) {
        if (data.log) {
          await data.log(
            `Reproduction verification downgraded to NotReproduced: ${weakeningCheck.summary}`,
          );
        }

        return {
          ...currentEvidence,
          status: FixReproductionStatus.NotReproduced,
          reason:
            weakeningCheck.summary ||
            "Reproduction test was weakened or deleted before commit.",
        };
      }
    }

    // If repair passes edited files after the agent's Green phase, re-confirm Green on the final tree.
    if (
      data.repairPaths.length > 0 &&
      currentEvidence.reproductionCommand &&
      runsProjectAuthoredCommands()
    ) {
      const postRepairRun: SandboxedTestRunResult =
        await ReproductionVerification.runSandboxedTestCommand({
          repositoryPath: data.repositoryPath,
          command: currentEvidence.reproductionCommand,
          sandboxDriver: data.sandboxDriver,
        });

      if (
        postRepairRun.refused ||
        postRepairRun.spawnError ||
        postRepairRun.timedOut ||
        postRepairRun.exitCode !== 0
      ) {
        if (data.log) {
          await data.log(
            `Reproduction test failed after build verification repair pass (exit ${postRepairRun.exitCode ?? "unknown"}).`,
          );
        }

        return {
          ...currentEvidence,
          status: FixReproductionStatus.NotReproduced,
          greenPhase: {
            confirmed: false,
            exitCode: postRepairRun.exitCode,
            summary: summarizeCommandOutput(postRepairRun.output),
            observedAt: new Date().toISOString(),
          },
          reason:
            "Reproduction test no longer passed after build verification repair edits.",
        };
      }
    }

    /*
     * If the reproduction test file was edited after Red confirmation, verify
     * the final test against unmodified base code (HEAD) so subtle semantic
     * weakening cannot slip past the static guard.
     */
    if (
      testContentChangedAfterRed &&
      currentEvidence.reproductionCommand &&
      runsProjectAuthoredCommands()
    ) {
      const productionFiles: Array<string> = data.allModifiedFiles.filter(
        (filePath: string): boolean => {
          return !isTestFilePath(filePath);
        },
      );

      if (productionFiles.length > 0) {
        const baseCheck: FixReproductionBaseBranchCheck =
          await ReproductionVerification.verifyReproductionAgainstBase({
            repositoryPath: data.repositoryPath,
            reproductionCommand: currentEvidence.reproductionCommand,
            productionFiles,
            buildCommand: data.buildCommand,
            sandboxDriver: data.sandboxDriver,
            log: data.log,
          });

        currentEvidence = {
          ...currentEvidence,
          baseBranchCheck: baseCheck,
        };

        if (baseCheck.ran && !baseCheck.failedOnBase) {
          if (data.log) {
            await data.log(
              "Reproduction verification downgraded to NotReproduced: final reproduction test passed on unmodified base code.",
            );
          }

          return {
            ...currentEvidence,
            status: FixReproductionStatus.NotReproduced,
            reason:
              baseCheck.summary ||
              "Post-fix verification showed the final reproduction test passed on unmodified base code.",
          };
        }
      }
    }

    return currentEvidence;
  }

  public static buildPullRequestBodySection(
    evidence: FixReproductionEvidence,
    options?: { isPrivateSubject?: boolean | undefined },
  ): string {
    return renderFixReproductionPullRequestSection(evidence, {
      redact: (text: string): string => {
        return SecretRedactor.redact(text);
      },
      isPrivateSubject: options?.isPrivateSubject,
    });
  }
}
