/*
 * Pre-PR Red-to-Green reproduction verification outcome for AI code fixes
 * (issue #13198).
 *
 * Distinct from FixVerificationStatus (which covers the repository's configured
 * setup/build/test pass after the agent finishes) and FixProductionStatus
 * (which watches production telemetry after the pull request merges):
 *
 *   - VerifiedRedToGreen: a minimal reproduction test was confirmed failing
 *     against base code (Red), passed after the production fix (Green), and
 *     passed the deterministic test-weakening check (and base-code check when
 *     applicable).
 *   - NotReproduced: the Runner could execute commands, but a clean Red-to-Green
 *     cycle could not be verified (missing Red phase, failing Green phase,
 *     environment unable to reproduce locally, test weakening detected, or the
 *     final test passed on unmodified base code).
 *   - Skipped: command execution was unavailable on this Runner (for example,
 *     an un-sandboxed Global Runner) or this recipe does not use reproduction
 *     verification.
 */
enum FixReproductionStatus {
  VerifiedRedToGreen = "VerifiedRedToGreen",
  NotReproduced = "NotReproduced",
  Skipped = "Skipped",
}

export default FixReproductionStatus;

export const MAX_REPRODUCTION_TEST_FILE_LENGTH: number = 500;
export const MAX_REPRODUCTION_COMMAND_LENGTH: number = 500;
export const MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH: number = 1000;
export const MAX_REPRODUCTION_REASON_LENGTH: number = 1000;
export const MAX_TEST_WEAKENING_FINDINGS: number = 20;
export const MAX_TEST_WEAKENING_DETAIL_LENGTH: number = 300;
export const MAX_TEST_WEAKENING_SUMMARY_LENGTH: number = 500;
export const MAX_BASE_BRANCH_SUMMARY_LENGTH: number = 500;
export const MAX_OBSERVED_AT_LENGTH: number = 64;

export interface FixReproductionPhaseResult {
  confirmed: boolean;
  exitCode: number | null;
  summary: string;
  observedAt?: string | undefined;
  /*
   * Red phase only: true when the failing reproduction command ran before
   * any non-test (production) source file was modified.
   */
  ranOnBaseCode?: boolean | undefined;
}

export enum TestWeakeningFindingKind {
  TestFileDeleted = "TestFileDeleted",
  SkipDirectiveAdded = "SkipDirectiveAdded",
  AssertionsReduced = "AssertionsReduced",
  TestCaseRemoved = "TestCaseRemoved",
  EmptyOrTrivialTest = "EmptyOrTrivialTest",
  SwallowedExceptionAdded = "SwallowedExceptionAdded",
}

export interface FixReproductionTestWeakeningFinding {
  kind: TestWeakeningFindingKind;
  filePath: string;
  detail: string;
}

export interface FixReproductionTestWeakeningResult {
  passed: boolean;
  findings: Array<FixReproductionTestWeakeningFinding>;
  summary?: string | undefined;
}

export interface FixReproductionBaseBranchCheck {
  ran: boolean;
  failedOnBase: boolean;
  exitCode?: number | null | undefined;
  summary?: string | undefined;
}

export interface FixReproductionEvidence {
  status: FixReproductionStatus;
  reproductionTestFile?: string | undefined;
  reproductionCommand?: string | undefined;
  redPhase?: FixReproductionPhaseResult | undefined;
  greenPhase?: FixReproductionPhaseResult | undefined;
  reason?: string | undefined;
  testWeakeningCheck?: FixReproductionTestWeakeningResult | undefined;
  baseBranchCheck?: FixReproductionBaseBranchCheck | undefined;
}

export interface RenderFixReproductionOptions {
  /*
   * Optional secret redactor supplied by the Runner (SecretRedactor.redact).
   * A built-in fallback redactor for common token patterns also runs as
   * defense-in-depth.
   */
  redact?: ((text: string) => string) | undefined;
  /*
   * When true (private record subject), omit raw command output excerpts so no
   * private record text from test stdout/stderr can reach the code host.
   */
  isPrivateSubject?: boolean | undefined;
}

const VALID_REPRODUCTION_STATUSES: ReadonlySet<string> = new Set<string>(
  Object.values(FixReproductionStatus),
);

const VALID_WEAKENING_KINDS: ReadonlySet<string> = new Set<string>(
  Object.values(TestWeakeningFindingKind),
);

// Defense-in-depth patterns scrubbed even when no external redactor is passed.
const FALLBACK_SECRET_PATTERNS: ReadonlyArray<{
  pattern: RegExp;
  replacement: string;
}> = [
  {
    pattern:
      /-----BEGIN [A-Z0-9 ]+ PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]+ PRIVATE KEY-----/g,
    replacement: "[REDACTED_PRIVATE_KEY]",
  },
  {
    pattern: /\b(Bearer\s+)[A-Za-z0-9._~+/-]{12,}=*/gi,
    replacement: "$1[REDACTED]",
  },
  {
    pattern: /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{16,}\b/g,
    replacement: "[REDACTED_TOKEN]",
  },
  {
    pattern: /\bgithub_pat_[A-Za-z0-9_]{20,}\b/g,
    replacement: "[REDACTED_TOKEN]",
  },
  {
    pattern: /\bglpat-[A-Za-z0-9_-]{16,}\b/g,
    replacement: "[REDACTED_TOKEN]",
  },
  {
    pattern: /\bxox[baprs]-[A-Za-z0-9-]{12,}\b/g,
    replacement: "[REDACTED_TOKEN]",
  },
  {
    pattern: /\bsk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{20,}\b/g,
    replacement: "[REDACTED_TOKEN]",
  },
  {
    pattern: /\bAKIA[0-9A-Z]{16}\b/g,
    replacement: "[REDACTED_KEY]",
  },
  {
    pattern:
      /\b((?:api[_-]?key|secret|token|password|passwd|auth)\s*[:=]\s*["']?)(?!\[)[^\s"'`&;]{8,}/gi,
    replacement: "$1[REDACTED]",
  },
];

export function isValidFixReproductionStatus(
  value: unknown,
): value is FixReproductionStatus {
  return typeof value === "string" && VALID_REPRODUCTION_STATUSES.has(value);
}

export function isValidTestWeakeningFindingKind(
  value: unknown,
): value is TestWeakeningFindingKind {
  return typeof value === "string" && VALID_WEAKENING_KINDS.has(value);
}

function stripControlChars(text: string, allowNewlines: boolean): string {
  let result: string = "";

  for (let i: number = 0; i < text.length; i++) {
    const code: number = text.charCodeAt(i);

    if (code === 0 || code === 127) {
      continue;
    }

    if (code < 32) {
      if (allowNewlines && (code === 10 || code === 13 || code === 9)) {
        result += text[i];
      } else {
        result += " ";
      }
      continue;
    }

    result += text[i];
  }

  return result;
}

export function sanitizeReproductionSingleLine(
  value: string,
  maxLength: number,
): string {
  const cleaned: string = stripControlChars(value, false)
    .replace(/\s+/g, " ")
    .trim();

  if (cleaned.length <= maxLength) {
    return cleaned;
  }

  if (maxLength <= 3) {
    return cleaned.substring(0, Math.max(0, maxLength));
  }

  return `${cleaned.substring(0, maxLength - 3)}...`;
}

export function sanitizeReproductionMultiline(
  value: string,
  maxLength: number,
): string {
  const cleaned: string = stripControlChars(value, true)
    .replace(/\r\n/g, "\n")
    .replace(/\r/g, "\n")
    .trim();

  if (cleaned.length <= maxLength) {
    return cleaned;
  }

  if (maxLength <= 3) {
    return cleaned.substring(0, Math.max(0, maxLength));
  }

  return `${cleaned.substring(0, maxLength - 3)}...`;
}

export function redactReproductionText(
  text: string,
  customRedactor?: ((value: string) => string) | undefined,
): string {
  let output: string = customRedactor ? customRedactor(text) : text;

  for (const rule of FALLBACK_SECRET_PATTERNS) {
    output = output.replace(rule.pattern, rule.replacement);
  }

  return output;
}

function readOptionalExitCode(value: unknown): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    return Math.trunc(value);
  }

  return null;
}

function readOptionalFilePath(value: unknown): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const normalized: string = stripControlChars(value, false)
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\\/g, "/")
    .replace(/^\.\//, "");

  if (
    !normalized ||
    normalized.startsWith("/") ||
    normalized.split("/").includes("..")
  ) {
    return undefined;
  }

  return normalized.length <= MAX_REPRODUCTION_TEST_FILE_LENGTH
    ? normalized
    : normalized.substring(0, MAX_REPRODUCTION_TEST_FILE_LENGTH);
}

function parsePhaseResult(
  raw: unknown,
): FixReproductionPhaseResult | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return undefined;
  }

  const obj: Record<string, unknown> = raw as Record<string, unknown>;

  if (typeof obj["confirmed"] !== "boolean") {
    return undefined;
  }

  const summary: string =
    typeof obj["summary"] === "string"
      ? sanitizeReproductionMultiline(
          obj["summary"],
          MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
        )
      : "";

  const observedAt: string | undefined =
    typeof obj["observedAt"] === "string"
      ? sanitizeReproductionSingleLine(
          obj["observedAt"],
          MAX_OBSERVED_AT_LENGTH,
        ) || undefined
      : undefined;

  const ranOnBaseCode: boolean | undefined =
    typeof obj["ranOnBaseCode"] === "boolean"
      ? obj["ranOnBaseCode"]
      : undefined;

  return {
    confirmed: obj["confirmed"],
    exitCode: readOptionalExitCode(obj["exitCode"]),
    summary,
    ...(observedAt ? { observedAt } : {}),
    ...(ranOnBaseCode !== undefined ? { ranOnBaseCode } : {}),
  };
}

function parseTestWeakeningResult(
  raw: unknown,
): FixReproductionTestWeakeningResult | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return undefined;
  }

  const obj: Record<string, unknown> = raw as Record<string, unknown>;

  if (typeof obj["passed"] !== "boolean") {
    return undefined;
  }

  const rawFindings: unknown = obj["findings"];
  const findings: Array<FixReproductionTestWeakeningFinding> = [];

  if (Array.isArray(rawFindings)) {
    for (const entry of rawFindings.slice(0, MAX_TEST_WEAKENING_FINDINGS)) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const item: Record<string, unknown> = entry as Record<string, unknown>;

      if (!isValidTestWeakeningFindingKind(item["kind"])) {
        continue;
      }

      const filePath: string = readOptionalFilePath(item["filePath"]) || "";
      const detail: string =
        typeof item["detail"] === "string"
          ? sanitizeReproductionSingleLine(
              item["detail"],
              MAX_TEST_WEAKENING_DETAIL_LENGTH,
            )
          : "";

      if (!detail) {
        continue;
      }

      findings.push({
        kind: item["kind"],
        filePath,
        detail,
      });
    }
  }

  const summary: string | undefined =
    typeof obj["summary"] === "string"
      ? sanitizeReproductionSingleLine(
          obj["summary"],
          MAX_TEST_WEAKENING_SUMMARY_LENGTH,
        ) || undefined
      : undefined;

  return {
    passed: obj["passed"] && findings.length === 0,
    findings,
    ...(summary ? { summary } : {}),
  };
}

function parseBaseBranchCheck(
  raw: unknown,
): FixReproductionBaseBranchCheck | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return undefined;
  }

  const obj: Record<string, unknown> = raw as Record<string, unknown>;

  if (
    typeof obj["ran"] !== "boolean" ||
    typeof obj["failedOnBase"] !== "boolean"
  ) {
    return undefined;
  }

  const summary: string | undefined =
    typeof obj["summary"] === "string"
      ? sanitizeReproductionSingleLine(
          obj["summary"],
          MAX_BASE_BRANCH_SUMMARY_LENGTH,
        ) || undefined
      : undefined;

  return {
    ran: obj["ran"],
    failedOnBase: obj["failedOnBase"],
    ...(obj["exitCode"] !== undefined
      ? { exitCode: readOptionalExitCode(obj["exitCode"]) }
      : {}),
    ...(summary ? { summary } : {}),
  };
}

/*
 * Parse, validate, bound and fail-close an untrusted FixReproductionEvidence
 * payload (for example arriving from a Runner over /open-pull-request or
 * /record-pull-request). Returns null when the input is absent, malformed, or
 * carries an unknown status.
 *
 * Fail-closed integrity: a payload claiming VerifiedRedToGreen without both a
 * confirmed Red phase and a confirmed Green phase, or with a failed
 * test-weakening check or failed base-branch check, is downgraded to
 * NotReproduced so unverified claims are never persisted as verified.
 */
export function parseFixReproductionEvidence(
  raw: unknown,
): FixReproductionEvidence | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }

  const obj: Record<string, unknown> = raw as Record<string, unknown>;

  if (!isValidFixReproductionStatus(obj["status"])) {
    return null;
  }

  let status: FixReproductionStatus = obj["status"];
  const reproductionTestFile: string | undefined = readOptionalFilePath(
    obj["reproductionTestFile"],
  );
  const reproductionCommand: string | undefined =
    typeof obj["reproductionCommand"] === "string"
      ? sanitizeReproductionSingleLine(
          obj["reproductionCommand"],
          MAX_REPRODUCTION_COMMAND_LENGTH,
        ) || undefined
      : undefined;

  const redPhase: FixReproductionPhaseResult | undefined = parsePhaseResult(
    obj["redPhase"],
  );
  const greenPhase: FixReproductionPhaseResult | undefined = parsePhaseResult(
    obj["greenPhase"],
  );
  const testWeakeningCheck: FixReproductionTestWeakeningResult | undefined =
    parseTestWeakeningResult(obj["testWeakeningCheck"]);
  const baseBranchCheck: FixReproductionBaseBranchCheck | undefined =
    parseBaseBranchCheck(obj["baseBranchCheck"]);

  let reason: string | undefined =
    typeof obj["reason"] === "string"
      ? sanitizeReproductionSingleLine(
          obj["reason"],
          MAX_REPRODUCTION_REASON_LENGTH,
        ) || undefined
      : undefined;

  if (status === FixReproductionStatus.VerifiedRedToGreen) {
    if (!redPhase?.confirmed || !greenPhase?.confirmed) {
      status = FixReproductionStatus.NotReproduced;
      reason =
        reason ||
        "Both confirmed Red (failing before fix) and Green (passing after fix) phases are required for VerifiedRedToGreen.";
    } else if (testWeakeningCheck && !testWeakeningCheck.passed) {
      status = FixReproductionStatus.NotReproduced;
      reason =
        reason ||
        testWeakeningCheck.summary ||
        "Test-weakening check failed between Red and Green.";
    } else if (
      baseBranchCheck &&
      baseBranchCheck.ran &&
      !baseBranchCheck.failedOnBase
    ) {
      status = FixReproductionStatus.NotReproduced;
      reason =
        reason ||
        baseBranchCheck.summary ||
        "Final reproduction test passed on unmodified base code.";
    }
  }

  return {
    status,
    ...(reproductionTestFile ? { reproductionTestFile } : {}),
    ...(reproductionCommand ? { reproductionCommand } : {}),
    ...(redPhase ? { redPhase } : {}),
    ...(greenPhase ? { greenPhase } : {}),
    ...(reason ? { reason } : {}),
    ...(testWeakeningCheck ? { testWeakeningCheck } : {}),
    ...(baseBranchCheck ? { baseBranchCheck } : {}),
  };
}

// Escape Markdown syntax in untrusted single-line prose so it stays plain text.
function escapeMarkdownProse(text: string): string {
  return text.replace(/([\\`*_{}[\]()#+\-.!<>|])/g, "\\$1");
}

// Wrap a value in an inline code span using a fence longer than any internal backticks.
function formatInlineCode(value: string): string {
  let maxBackticks: number = 0;
  let current: number = 0;

  for (let i: number = 0; i < value.length; i++) {
    if (value[i] === "`") {
      current++;
      if (current > maxBackticks) {
        maxBackticks = current;
      }
    } else {
      current = 0;
    }
  }

  const fence: string = "`".repeat(maxBackticks + 1);
  const needsPadding: boolean =
    value.startsWith("`") ||
    value.endsWith("`") ||
    (value.startsWith(" ") && value.endsWith(" ") && value.trim().length > 0);

  return needsPadding
    ? `${fence} ${value} ${fence}`
    : `${fence}${value}${fence}`;
}

// Wrap multiline output in a fenced block safe against embedded triple backticks or </details>.
function formatFencedCodeBlock(value: string): string {
  const safeValue: string = value.replace(/<\/details/gi, "<\\/details");
  let maxBackticks: number = 2;
  let current: number = 0;

  for (let i: number = 0; i < safeValue.length; i++) {
    if (safeValue[i] === "`") {
      current++;
      if (current > maxBackticks) {
        maxBackticks = current;
      }
    } else {
      current = 0;
    }
  }

  const fence: string = "`".repeat(maxBackticks + 1);
  return `${fence}text\n${safeValue}\n${fence}`;
}

function formatExitCode(exitCode: number | null): string {
  return exitCode !== null ? `exit code \`${exitCode}\`` : "no exit code";
}

/*
 * Render a clean, sanitized, redacted PR-body Markdown section describing the
 * Red-to-Green reproduction verification outcome for all three statuses.
 *
 * Wording deliberately stays neutral about the triggering record type (never
 * naming "incident", "alert", or "Root Cause") so pull requests opened from
 * private records never leak what kind of record started the fix.
 */
export function renderFixReproductionPullRequestSection(
  evidence: FixReproductionEvidence,
  options: RenderFixReproductionOptions = {},
): string {
  const redact: (text: string) => string = (text: string): string => {
    return redactReproductionText(text, options.redact);
  };
  const isPrivateSubject: boolean = options.isPrivateSubject === true;

  const safeSingleLine: (text: string, maxLength: number) => string = (
    text: string,
    maxLength: number,
  ): string => {
    return sanitizeReproductionSingleLine(redact(text), maxLength);
  };

  const safeProse: (text: string, maxLength: number) => string = (
    text: string,
    maxLength: number,
  ): string => {
    return escapeMarkdownProse(safeSingleLine(text, maxLength));
  };

  const safeBlock: (text: string, maxLength: number) => string = (
    text: string,
    maxLength: number,
  ): string => {
    return sanitizeReproductionMultiline(redact(text), maxLength);
  };

  const testFileLine: string | null = evidence.reproductionTestFile
    ? `- **Reproduction test:** ${formatInlineCode(
        safeSingleLine(
          evidence.reproductionTestFile,
          MAX_REPRODUCTION_TEST_FILE_LENGTH,
        ),
      )}`
    : null;

  const commandLine: string | null = evidence.reproductionCommand
    ? `- **Command:** ${formatInlineCode(
        safeSingleLine(
          evidence.reproductionCommand,
          MAX_REPRODUCTION_COMMAND_LENGTH,
        ),
      )}`
    : null;

  const redPhaseLine: string | null = evidence.redPhase
    ? `- **Red (before fix):** ${
        evidence.redPhase.confirmed
          ? `failed (${formatExitCode(evidence.redPhase.exitCode)})${
              evidence.redPhase.ranOnBaseCode === true ? " on base code" : ""
            }`
          : `not confirmed (${formatExitCode(evidence.redPhase.exitCode)})`
      }`
    : null;

  const greenPhaseLine: string | null = evidence.greenPhase
    ? `- **Green (after fix):** ${
        evidence.greenPhase.confirmed
          ? `passed (${formatExitCode(evidence.greenPhase.exitCode)})`
          : `failed (${formatExitCode(evidence.greenPhase.exitCode)})`
      }`
    : null;

  let weakeningLine: string | null = null;

  if (evidence.testWeakeningCheck) {
    if (evidence.testWeakeningCheck.passed) {
      weakeningLine =
        "- **Test-weakening check:** Passed (no assertions removed, no skip directives added, reproduction test intact)";
    } else {
      const details: string = evidence.testWeakeningCheck.findings
        .slice(0, 5)
        .map((finding: FixReproductionTestWeakeningFinding): string => {
          const prefix: string = finding.filePath
            ? `${safeProse(finding.filePath, 120)}: `
            : "";
          return `${prefix}${safeProse(finding.detail, MAX_TEST_WEAKENING_DETAIL_LENGTH)}`;
        })
        .join("; ");

      weakeningLine = `- **Test-weakening check:** Failed — ${
        details ||
        safeProse(
          evidence.testWeakeningCheck.summary ||
            "reproduction test was weakened between Red and Green",
          MAX_TEST_WEAKENING_SUMMARY_LENGTH,
        )
      }`;
    }
  }

  let baseCheckLine: string | null = null;

  if (evidence.baseBranchCheck && evidence.baseBranchCheck.ran) {
    baseCheckLine = evidence.baseBranchCheck.failedOnBase
      ? `- **Base-code check:** Confirmed — final reproduction test fails on unmodified base code (${formatExitCode(
          evidence.baseBranchCheck.exitCode ?? null,
        )})`
      : `- **Base-code check:** Failed — final reproduction test passed on unmodified base code (${formatExitCode(
          evidence.baseBranchCheck.exitCode ?? null,
        )})`;
  }

  if (evidence.status === FixReproductionStatus.Skipped) {
    const reasonText: string = safeProse(
      evidence.reason ||
        "Command execution is unavailable on this Runner, so Red-to-Green reproduction verification was skipped.",
      MAX_REPRODUCTION_REASON_LENGTH,
    );

    return [
      "",
      "",
      "## ℹ️ Reproduction verification (Skipped)",
      "",
      `- **Status:** \`${FixReproductionStatus.Skipped}\``,
      `- **Reason:** ${reasonText}`,
    ].join("\n");
  }

  if (evidence.status === FixReproductionStatus.VerifiedRedToGreen) {
    const bullets: Array<string> = [
      `- **Status:** \`${FixReproductionStatus.VerifiedRedToGreen}\``,
      ...(testFileLine ? [testFileLine] : []),
      ...(commandLine ? [commandLine] : []),
      ...(redPhaseLine ? [redPhaseLine] : []),
      ...(greenPhaseLine ? [greenPhaseLine] : []),
      ...(weakeningLine ? [weakeningLine] : []),
      ...(baseCheckLine ? [baseCheckLine] : []),
    ];

    const parts: Array<string> = [
      "",
      "",
      "## ✅ Reproduction verification (Red → Green)",
      "",
      "A minimal reproduction test failed against base code (**Red**) and passed after applying the fix (**Green**).",
      "",
      bullets.join("\n"),
    ];

    if (!isPrivateSubject && evidence.redPhase?.summary) {
      const redSummary: string = safeBlock(
        evidence.redPhase.summary,
        MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
      );

      if (redSummary) {
        parts.push(
          "",
          "<details><summary>Reproduction failure output (Red)</summary>",
          "",
          formatFencedCodeBlock(redSummary),
          "",
          "</details>",
        );
      }
    }

    return parts.join("\n");
  }

  // FixReproductionStatus.NotReproduced
  const reasonText: string = safeProse(
    evidence.reason ||
      "A failing reproduction test could not be verified on base code before applying the fix.",
    MAX_REPRODUCTION_REASON_LENGTH,
  );

  const bullets: Array<string> = [
    `- **Status:** \`${FixReproductionStatus.NotReproduced}\``,
    `- **Reason:** ${reasonText}`,
    ...(testFileLine ? [testFileLine] : []),
    ...(commandLine ? [commandLine] : []),
    ...(redPhaseLine ? [redPhaseLine] : []),
    ...(greenPhaseLine ? [greenPhaseLine] : []),
    ...(weakeningLine ? [weakeningLine] : []),
    ...(baseCheckLine ? [baseCheckLine] : []),
  ];

  const parts: Array<string> = [
    "",
    "",
    "## ⚠️ Reproduction verification (Not reproduced)",
    "",
    "A Red-to-Green reproduction cycle could not be verified before opening this pull request. Review the diff carefully before merging.",
    "",
    bullets.join("\n"),
  ];

  if (
    !isPrivateSubject &&
    evidence.greenPhase &&
    !evidence.greenPhase.confirmed &&
    evidence.greenPhase.summary
  ) {
    const greenFailureSummary: string = safeBlock(
      evidence.greenPhase.summary,
      MAX_REPRODUCTION_PHASE_SUMMARY_LENGTH,
    );

    if (greenFailureSummary) {
      parts.push(
        "",
        "<details><summary>Post-fix reproduction output (Green failed)</summary>",
        "",
        formatFencedCodeBlock(greenFailureSummary),
        "",
        "</details>",
      );
    }
  }

  return parts.join("\n");
}
