import { JSONObject } from "../JSON";

/*
 * REAL-TIME PROGRESS EVENTS FOR INTERACTIVE TELEMETRY AI ACTIONS.
 *
 * When a person clicks Explain with OneUptime AI, Summarize with OneUptime AI,
 * or Check with OneUptime AI, the server reads telemetry across PostgreSQL and
 * ClickHouse and then calls the project's LLM. Instead of holding a silent
 * HTTP connection for up to a minute, the route streams newline-delimited JSON
 * (application/x-ndjson) events as each real step starts and completes.
 *
 * Every step carries an id, its status and structured counts/names rather than
 * English prose, so the Dashboard renders every label, plural form and number
 * in the reader's own language.
 */

export const TELEMETRY_AI_STREAM_CONTENT_TYPE: string = "application/x-ndjson";

export enum TelemetryAiStepStatus {
  Pending = "pending",
  Running = "running",
  Done = "done",
  Skipped = "skipped",
  Failed = "failed",
}

export enum TelemetryAiStepId {
  // Exception "What happened" explanation (ExceptionExplainer)
  ReadException = "read_exception",
  ReadLatestOccurrence = "read_latest_occurrence",
  ReadDeploys = "read_deploys",
  ReadTrace = "read_trace",
  ReadLogs = "read_logs",
  WriteExplanation = "write_explanation",

  // Exceptions "What's new" digest (ExceptionDigester)
  ReadRecentExceptions = "read_recent_exceptions",
  CheckDigestCache = "check_digest_cache",
  WriteDigest = "write_digest",

  // Exception "Similar exceptions" duplicate check (ExceptionDuplicateChecker)
  ReadSimilarExceptions = "read_similar_exceptions",
  CheckDuplicateCache = "check_duplicate_cache",
  CompareExceptions = "compare_exceptions",
}

export interface TelemetryAiStepDetail {
  count?: number | undefined;
  regressedCount?: number | undefined;
  newCount?: number | undefined;
  errorSpanCount?: number | undefined;
  serviceName?: string | undefined;
  release?: string | undefined;
  hasTrace?: boolean | undefined;
  fromCache?: boolean | undefined;
}

export interface TelemetryAiProgressStep {
  id: TelemetryAiStepId;
  status: TelemetryAiStepStatus;
  detail?: TelemetryAiStepDetail | undefined;
}

export type TelemetryAiProgressCallback = (
  step: TelemetryAiProgressStep,
) => void;

export type TelemetryAiStreamEvent =
  | {
      type: "step";
      step: TelemetryAiProgressStep;
    }
  | {
      type: "result";
      data: JSONObject;
    }
  | {
      type: "error";
      message: string;
      statusCode?: number | undefined;
      reference?: string | undefined;
    };

export const EXCEPTION_EXPLAIN_STEP_ORDER: ReadonlyArray<TelemetryAiStepId> = [
  TelemetryAiStepId.ReadException,
  TelemetryAiStepId.ReadLatestOccurrence,
  TelemetryAiStepId.ReadDeploys,
  TelemetryAiStepId.ReadTrace,
  TelemetryAiStepId.ReadLogs,
  TelemetryAiStepId.WriteExplanation,
];

export const EXCEPTION_DIGEST_STEP_ORDER: ReadonlyArray<TelemetryAiStepId> = [
  TelemetryAiStepId.ReadRecentExceptions,
  TelemetryAiStepId.WriteDigest,
];

export const EXCEPTION_DUPLICATE_STEP_ORDER: ReadonlyArray<TelemetryAiStepId> =
  [TelemetryAiStepId.ReadSimilarExceptions, TelemetryAiStepId.CompareExceptions];

const VALID_STEP_IDS: ReadonlySet<string> = new Set<string>(
  Object.values(TelemetryAiStepId),
);

const VALID_STEP_STATUSES: ReadonlySet<string> = new Set<string>(
  Object.values(TelemetryAiStepStatus),
);

const MAX_DETAIL_TEXT_LENGTH: number = 200;

function readNonNegativeInt(value: unknown): number | undefined {
  if (
    typeof value === "number" &&
    Number.isFinite(value) &&
    Number.isInteger(value) &&
    value >= 0
  ) {
    return value;
  }

  return undefined;
}

function readShortString(value: unknown): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const trimmed: string = value.trim();

  if (!trimmed) {
    return undefined;
  }

  return trimmed.length > MAX_DETAIL_TEXT_LENGTH
    ? `${trimmed.slice(0, MAX_DETAIL_TEXT_LENGTH - 1).trimEnd()}…`
    : trimmed;
}

function readStepDetail(value: unknown): TelemetryAiStepDetail | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const detail: TelemetryAiStepDetail = {};
  let hasField: boolean = false;

  const count: number | undefined = readNonNegativeInt(record["count"]);

  if (count !== undefined) {
    detail.count = count;
    hasField = true;
  }

  const regressedCount: number | undefined = readNonNegativeInt(
    record["regressedCount"],
  );

  if (regressedCount !== undefined) {
    detail.regressedCount = regressedCount;
    hasField = true;
  }

  const newCount: number | undefined = readNonNegativeInt(record["newCount"]);

  if (newCount !== undefined) {
    detail.newCount = newCount;
    hasField = true;
  }

  const errorSpanCount: number | undefined = readNonNegativeInt(
    record["errorSpanCount"],
  );

  if (errorSpanCount !== undefined) {
    detail.errorSpanCount = errorSpanCount;
    hasField = true;
  }

  const serviceName: string | undefined = readShortString(
    record["serviceName"],
  );

  if (serviceName !== undefined) {
    detail.serviceName = serviceName;
    hasField = true;
  }

  const release: string | undefined = readShortString(record["release"]);

  if (release !== undefined) {
    detail.release = release;
    hasField = true;
  }

  if (typeof record["hasTrace"] === "boolean") {
    detail.hasTrace = record["hasTrace"];
    hasField = true;
  }

  if (typeof record["fromCache"] === "boolean") {
    detail.fromCache = record["fromCache"];
    hasField = true;
  }

  return hasField ? detail : undefined;
}

export function readTelemetryAiProgressStep(
  value: unknown,
): TelemetryAiProgressStep | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const id: unknown = record["id"];
  const status: unknown = record["status"];

  if (
    typeof id !== "string" ||
    !VALID_STEP_IDS.has(id) ||
    typeof status !== "string" ||
    !VALID_STEP_STATUSES.has(status)
  ) {
    return null;
  }

  const detail: TelemetryAiStepDetail | undefined = readStepDetail(
    record["detail"],
  );

  return {
    id: id as TelemetryAiStepId,
    status: status as TelemetryAiStepStatus,
    ...(detail ? { detail } : {}),
  };
}

export function readTelemetryAiProgressSteps(
  value: unknown,
): Array<TelemetryAiProgressStep> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .map(readTelemetryAiProgressStep)
    .filter(
      (step: TelemetryAiProgressStep | null): step is TelemetryAiProgressStep => {
        return step !== null;
      },
    );
}

export function readTelemetryAiStreamEvent(
  value: unknown,
): TelemetryAiStreamEvent | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const type: unknown = record["type"];

  if (type === "step") {
    const step: TelemetryAiProgressStep | null = readTelemetryAiProgressStep(
      record["step"],
    );

    return step ? { type: "step", step } : null;
  }

  if (type === "result") {
    const data: unknown = record["data"];

    if (!data || typeof data !== "object" || Array.isArray(data)) {
      return null;
    }

    return { type: "result", data: data as JSONObject };
  }

  if (type === "error") {
    const message: string =
      typeof record["message"] === "string" ? record["message"].trim() : "";
    const statusCode: unknown = record["statusCode"];
    const reference: unknown = record["reference"];

    return {
      type: "error",
      message,
      ...(typeof statusCode === "number" && Number.isInteger(statusCode)
        ? { statusCode }
        : {}),
      ...(typeof reference === "string" && reference.trim()
        ? { reference: reference.trim() }
        : {}),
    };
  }

  return null;
}

export function createInitialTelemetryAiSteps(
  order: ReadonlyArray<TelemetryAiStepId>,
): Array<TelemetryAiProgressStep> {
  return order.map((id: TelemetryAiStepId): TelemetryAiProgressStep => {
    return {
      id,
      status: TelemetryAiStepStatus.Pending,
    };
  });
}

export function upsertTelemetryAiProgressStep(
  steps: ReadonlyArray<TelemetryAiProgressStep>,
  next: TelemetryAiProgressStep,
): Array<TelemetryAiProgressStep> {
  const index: number = steps.findIndex(
    (step: TelemetryAiProgressStep): boolean => {
      return step.id === next.id;
    },
  );

  if (index === -1) {
    return [...steps, next];
  }

  const existing: TelemetryAiProgressStep = steps[index]!;
  const mergedDetail: TelemetryAiStepDetail | undefined =
    existing.detail || next.detail
      ? {
          ...(existing.detail || {}),
          ...(next.detail || {}),
        }
      : undefined;

  const updated: TelemetryAiProgressStep = {
    id: next.id,
    status: next.status,
    ...(mergedDetail ? { detail: mergedDetail } : {}),
  };

  return [...steps.slice(0, index), updated, ...steps.slice(index + 1)];
}

/*
 * Mark any step still Running as Failed when an error stops the run mid-way,
 * so the progress trail truthfully reflects where it stopped.
 */
export function markRunningStepsFailed(
  steps: ReadonlyArray<TelemetryAiProgressStep>,
): Array<TelemetryAiProgressStep> {
  return steps.map((step: TelemetryAiProgressStep): TelemetryAiProgressStep => {
    if (step.status === TelemetryAiStepStatus.Running) {
      return {
        ...step,
        status: TelemetryAiStepStatus.Failed,
      };
    }

    return step;
  });
}
