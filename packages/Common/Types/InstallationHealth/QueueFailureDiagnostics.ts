/*
 * Shared pure diagnostics helpers for failed BullMQ jobs (#13007).
 *
 * Used by both the server-side AdminHealth probes (to enrich failed-job
 * responses and support bundles) and the Admin Dashboard Background Queues UI
 * (so older snapshots and live responses render identically, with every
 * human-facing label localized in the UI).
 */

export type QueueJobFailureCategory = "timeout" | "stalled" | "error";

export interface QueueJobTimingSummary {
  waitDurationMs: number | null;
  runDurationMs: number | null;
  totalDurationMs: number | null;
}

export interface QueueJobRepeatInfo {
  pattern: string | null;
  everyMs: number | null;
  count: number | null;
  jobId: string | null;
}

export type ParsedCronSchedule =
  | { kind: "every_n_seconds"; value: number; raw: string }
  | { kind: "every_minute"; raw: string }
  | { kind: "every_n_minutes"; value: number; raw: string }
  | { kind: "hourly"; raw: string }
  | { kind: "every_n_hours"; value: number; raw: string }
  | { kind: "daily"; raw: string }
  | { kind: "weekly"; raw: string }
  | { kind: "raw"; raw: string };

const TIMEOUT_REASON_PATTERN: RegExp =
  /\bjob timeout\b|\btimed out\b|\btimeoutexception\b|\bexceeded its\b.+\blimit\b/i;

const STALLED_REASON_PATTERN: RegExp =
  /stalled more than allowable limit|\bjob stalled\b|\bmissing lock\b/i;

const TIMER_STACK_FRAME_PATTERN: RegExp =
  /(?:QueueWorker\.(?:ts|js)|node:internal\/timers|timers\.js|listOnTimeout|processTimers|_onTimeout)/i;

const WHOLE_INT_PATTERN: RegExp = /^\d+$/;

const STEP_PATTERN: RegExp = /^\*\/(\d+)$/;

const LOG_PREFIX_PATTERN: RegExp = /^\[[^\]]+\]\s*/;

const SYNTHETIC_TERMINAL_LOG_PATTERN: RegExp =
  /^(?:Job Timeout:|Time limit of .+ reached|Failed with error:|Started "|Additional log lines omitted)/i;

const TIMEOUT_STACK_PATTERN: RegExp = /TimeoutException|runJobWithTimeout/i;

const STALLED_HINT_PATTERN: RegExp = /stalled|lock/i;

const TIMEOUT_EXCEPTION_PATTERN: RegExp = /TimeoutException/i;

const LAST_STEP_IN_REASON_PATTERN: RegExp = /Last step:\s*(.+?)\.?\s*$/i;

function toEpochMs(
  value: Date | string | number | null | undefined,
): number | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  if (value instanceof Date) {
    const ms: number = value.getTime();
    return Number.isFinite(ms) ? ms : null;
  }

  if (typeof value === "number") {
    return Number.isFinite(value) && value > 0 ? value : null;
  }

  const parsed: number = new Date(value).getTime();
  return Number.isFinite(parsed) ? parsed : null;
}

export function classifyQueueJobFailure(data: {
  failedReason?: string | null | undefined;
  stackTrace?: string | ReadonlyArray<string> | null | undefined;
  stalledCounter?: number | null | undefined;
}): QueueJobFailureCategory {
  const reason: string = String(data.failedReason || "");
  const stackText: string = Array.isArray(data.stackTrace)
    ? data.stackTrace.join("\n")
    : String(data.stackTrace || "");

  if (
    TIMEOUT_REASON_PATTERN.test(reason) ||
    TIMEOUT_STACK_PATTERN.test(stackText)
  ) {
    return "timeout";
  }

  if (
    STALLED_REASON_PATTERN.test(reason) ||
    ((data.stalledCounter ?? 0) > 0 && STALLED_HINT_PATTERN.test(reason))
  ) {
    return "stalled";
  }

  return "error";
}

/*
 * True when a stack trace contains ONLY Node timer / QueueWorker timeout
 * frames (no application frames from the job itself), as happens when
 * QueueWorker.runJobWithTimeout rejects from setTimeout.
 */
export function isSyntheticTimerStackTrace(
  stackTrace: string | null | undefined,
): boolean {
  if (!stackTrace || !stackTrace.trim()) {
    return false;
  }

  const lines: Array<string> = stackTrace
    .split(/\r?\n/)
    .map((line: string): string => {
      return line.trim();
    })
    .filter((line: string): boolean => {
      return line.length > 0;
    });

  const frameLines: Array<string> = lines.filter((line: string): boolean => {
    return line.startsWith("at ");
  });

  if (frameLines.length === 0) {
    return false;
  }

  const headerLine: string = lines[0] || "";
  const isTimeoutHeader: boolean =
    TIMEOUT_REASON_PATTERN.test(headerLine) ||
    TIMEOUT_EXCEPTION_PATTERN.test(headerLine);

  if (!isTimeoutHeader) {
    return false;
  }

  return frameLines.every((frame: string): boolean => {
    return TIMER_STACK_FRAME_PATTERN.test(frame);
  });
}

export function computeQueueJobTimings(data: {
  createdAt?: Date | string | number | null | undefined;
  processedAt?: Date | string | number | null | undefined;
  finishedAt?: Date | string | number | null | undefined;
  delayMs?: number | null | undefined;
}): QueueJobTimingSummary {
  const createdMs: number | null = toEpochMs(data.createdAt);
  const processedMs: number | null = toEpochMs(data.processedAt);
  const finishedMs: number | null = toEpochMs(data.finishedAt);
  const delayMs: number =
    typeof data.delayMs === "number" && Number.isFinite(data.delayMs)
      ? Math.max(0, data.delayMs)
      : 0;

  const waitDurationMs: number | null =
    createdMs !== null && processedMs !== null
      ? Math.max(0, processedMs - (createdMs + delayMs))
      : null;

  const runDurationMs: number | null =
    processedMs !== null && finishedMs !== null
      ? Math.max(0, finishedMs - processedMs)
      : null;

  const totalDurationMs: number | null =
    createdMs !== null && finishedMs !== null
      ? Math.max(0, finishedMs - createdMs)
      : null;

  return {
    waitDurationMs,
    runDurationMs,
    totalDurationMs,
  };
}

export function extractQueueJobRepeatInfo(
  options: unknown,
): QueueJobRepeatInfo | null {
  if (!options || typeof options !== "object" || Array.isArray(options)) {
    return null;
  }

  const repeatValue: unknown = (options as Record<string, unknown>)["repeat"];

  if (
    !repeatValue ||
    typeof repeatValue !== "object" ||
    Array.isArray(repeatValue)
  ) {
    return null;
  }

  const repeat: Record<string, unknown> = repeatValue as Record<
    string,
    unknown
  >;

  const pattern: string | null =
    typeof repeat["pattern"] === "string" && repeat["pattern"].trim()
      ? repeat["pattern"].trim()
      : typeof repeat["cron"] === "string" && repeat["cron"].trim()
        ? repeat["cron"].trim()
        : null;

  const everyRaw: unknown = repeat["every"];
  const everyNum: number = Number(everyRaw);
  const everyMs: number | null =
    everyRaw !== null &&
    everyRaw !== undefined &&
    Number.isFinite(everyNum) &&
    everyNum > 0
      ? everyNum
      : null;

  const countRaw: unknown = repeat["count"];
  const countNum: number = Number(countRaw);
  const count: number | null =
    countRaw !== null &&
    countRaw !== undefined &&
    Number.isFinite(countNum) &&
    countNum >= 0
      ? Math.floor(countNum)
      : null;

  const jobId: string | null =
    typeof repeat["jobId"] === "string" && repeat["jobId"].trim()
      ? repeat["jobId"].trim()
      : null;

  if (!pattern && everyMs === null && count === null && !jobId) {
    return null;
  }

  return { pattern, everyMs, count, jobId };
}

function parseEvenMinuteListStep(minuteField: string): number | null {
  if (!minuteField.includes(",")) {
    return null;
  }

  const parts: Array<string> = minuteField.split(",");
  if (parts.length < 2) {
    return null;
  }

  const values: Array<number> = [];
  for (const part of parts) {
    if (!WHOLE_INT_PATTERN.test(part)) {
      return null;
    }
    const parsed: number = parseInt(part, 10);
    if (parsed < 0 || parsed > 59) {
      return null;
    }
    values.push(parsed);
  }

  const step: number = values[1]! - values[0]!;
  if (step <= 0 || 60 % step !== 0 || values.length !== 60 / step) {
    return null;
  }

  for (let i: number = 1; i < values.length; i++) {
    if (values[i]! - values[i - 1]! !== step) {
      return null;
    }
  }

  return step;
}

/*
 * Recognizes standard 5-field cron expressions AND OneUptime's 6-field
 * staggered cron schedules (e.g. "29 8,23,38,53 * * * *" -> every 15 minutes)
 * so the UI can display a clean localized interval label instead of raw cron.
 */
export function parseCronSchedule(data: {
  pattern?: string | null | undefined;
  everyMs?: number | null | undefined;
}): ParsedCronSchedule | null {
  if (
    typeof data.everyMs === "number" &&
    Number.isFinite(data.everyMs) &&
    data.everyMs > 0
  ) {
    const raw: string = `${data.everyMs}ms`;
    if (data.everyMs < 60_000) {
      return {
        kind: "every_n_seconds",
        value: Math.max(1, Math.round(data.everyMs / 1000)),
        raw,
      };
    }

    if (data.everyMs === 60_000) {
      return { kind: "every_minute", raw };
    }

    if (data.everyMs < 3_600_000) {
      return {
        kind: "every_n_minutes",
        value: Math.max(1, Math.round(data.everyMs / 60_000)),
        raw,
      };
    }

    if (data.everyMs === 3_600_000) {
      return { kind: "hourly", raw };
    }

    if (data.everyMs < 86_400_000) {
      return {
        kind: "every_n_hours",
        value: Math.max(1, Math.round(data.everyMs / 3_600_000)),
        raw,
      };
    }

    if (data.everyMs === 86_400_000) {
      return { kind: "daily", raw };
    }
  }

  const pattern: string = (data.pattern || "").trim();
  if (!pattern) {
    return null;
  }

  const fields: Array<string> = pattern.split(/\s+/);

  let minute: string;
  let hour: string;
  let dayOfMonth: string;
  let month: string;
  let dayOfWeek: string;

  if (fields.length === 5) {
    [minute, hour, dayOfMonth, month, dayOfWeek] = fields as [
      string,
      string,
      string,
      string,
      string,
    ];
  } else if (fields.length === 6) {
    const second: string = fields[0]!;
    if (!WHOLE_INT_PATTERN.test(second)) {
      const secStep: RegExpMatchArray | null = second.match(STEP_PATTERN);
      if (
        secStep &&
        fields[1] === "*" &&
        fields[2] === "*" &&
        fields[3] === "*" &&
        fields[4] === "*" &&
        fields[5] === "*"
      ) {
        return {
          kind: "every_n_seconds",
          value: parseInt(secStep[1]!, 10),
          raw: pattern,
        };
      }
      return { kind: "raw", raw: pattern };
    }

    [, minute, hour, dayOfMonth, month, dayOfWeek] = fields as [
      string,
      string,
      string,
      string,
      string,
      string,
    ];
  } else {
    return { kind: "raw", raw: pattern };
  }

  if (dayOfMonth === "*" && month === "*" && dayOfWeek === "*") {
    if ((minute === "*" || minute === "*/1") && hour === "*") {
      return { kind: "every_minute", raw: pattern };
    }

    if (hour === "*") {
      const stepMatch: RegExpMatchArray | null = minute.match(STEP_PATTERN);
      if (stepMatch) {
        const step: number = parseInt(stepMatch[1]!, 10);
        if (step > 1) {
          return { kind: "every_n_minutes", value: step, raw: pattern };
        }
      }

      const listStep: number | null = parseEvenMinuteListStep(minute);
      if (listStep !== null) {
        return { kind: "every_n_minutes", value: listStep, raw: pattern };
      }

      if (WHOLE_INT_PATTERN.test(minute)) {
        return { kind: "hourly", raw: pattern };
      }
    }

    if (WHOLE_INT_PATTERN.test(minute)) {
      const hourStep: RegExpMatchArray | null = hour.match(STEP_PATTERN);
      if (hourStep) {
        const step: number = parseInt(hourStep[1]!, 10);
        if (step === 1) {
          return { kind: "hourly", raw: pattern };
        }
        if (step > 1) {
          return { kind: "every_n_hours", value: step, raw: pattern };
        }
      }

      if (WHOLE_INT_PATTERN.test(hour)) {
        return { kind: "daily", raw: pattern };
      }
    }
  }

  if (
    WHOLE_INT_PATTERN.test(minute) &&
    WHOLE_INT_PATTERN.test(hour) &&
    dayOfMonth === "*" &&
    month === "*" &&
    WHOLE_INT_PATTERN.test(dayOfWeek)
  ) {
    return { kind: "weekly", raw: pattern };
  }

  return { kind: "raw", raw: pattern };
}

/*
 * Pulls out the last meaningful execution step from per-job logs (skipping
 * synthetic timeout/start lines) or falls back to "Last step: ..." embedded
 * in the failedReason string.
 */
export function extractLastExecutionStep(data: {
  logs?: ReadonlyArray<unknown> | null | undefined;
  failedReason?: string | null | undefined;
}): string | null {
  const logs: ReadonlyArray<unknown> = data.logs || [];

  for (let i: number = logs.length - 1; i >= 0; i--) {
    const rawLine: string = String(logs[i] || "").trim();
    if (!rawLine) {
      continue;
    }

    const body: string = rawLine.replace(LOG_PREFIX_PATTERN, "").trim();
    if (!body || SYNTHETIC_TERMINAL_LOG_PATTERN.test(body)) {
      continue;
    }

    return body;
  }

  const reason: string = String(data.failedReason || "");
  const match: RegExpMatchArray | null = reason.match(
    LAST_STEP_IN_REASON_PATTERN,
  );
  if (match && match[1]?.trim()) {
    return match[1].trim();
  }

  return null;
}

/*
 * Plain-text diagnostic summary for operators copying a failed job report into
 * an incident ticket or support issue (never includes raw unredacted secrets).
 */
export function formatQueueJobDiagnosticReport(data: {
  queueName: string;
  jobName: string;
  jobId: string;
  category: QueueJobFailureCategory;
  attemptsMade: number;
  failedReason?: string | null | undefined;
  lastStep?: string | null | undefined;
  createdAt?: string | null | undefined;
  processedAt?: string | null | undefined;
  finishedAt?: string | null | undefined;
  waitDurationMs?: number | null | undefined;
  runDurationMs?: number | null | undefined;
  configuredTimeoutMs?: number | null | undefined;
  repeatPattern?: string | null | undefined;
  logs?: ReadonlyArray<string> | null | undefined;
  stackTrace?: string | null | undefined;
}): string {
  const lines: Array<string> = [
    `Queue: ${data.queueName}`,
    `Job: ${data.jobName}`,
    `Job ID: ${data.jobId}`,
    `Category: ${data.category}`,
    `Attempts: ${data.attemptsMade}`,
    `Failed reason: ${data.failedReason || "No reason provided"}`,
  ];

  if (data.lastStep) {
    lines.push(`Last step: ${data.lastStep}`);
  }

  if (data.createdAt) {
    lines.push(`Created: ${data.createdAt}`);
  }

  if (data.processedAt) {
    lines.push(`Processed: ${data.processedAt}`);
  }

  if (data.finishedAt) {
    lines.push(`Finished: ${data.finishedAt}`);
  }

  if (data.waitDurationMs !== null && data.waitDurationMs !== undefined) {
    lines.push(`Queue wait (ms): ${data.waitDurationMs}`);
  }

  if (data.runDurationMs !== null && data.runDurationMs !== undefined) {
    lines.push(`Run time (ms): ${data.runDurationMs}`);
  }

  if (
    data.configuredTimeoutMs !== null &&
    data.configuredTimeoutMs !== undefined
  ) {
    lines.push(`Timeout limit (ms): ${data.configuredTimeoutMs}`);
  }

  if (data.repeatPattern) {
    lines.push(`Schedule: ${data.repeatPattern}`);
  }

  if (data.logs && data.logs.length > 0) {
    lines.push("", "Execution log:", ...data.logs);
  }

  if (data.stackTrace) {
    lines.push("", "Stack trace:", data.stackTrace);
  }

  return lines.join("\n");
}
