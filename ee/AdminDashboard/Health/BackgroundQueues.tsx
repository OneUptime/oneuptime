import URL from "Common/Types/API/URL";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import QueueJobFailuresHealthUtil, {
  InstallationHealthQueueFailures,
} from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  classifyQueueJobFailure,
  computeQueueJobTimings,
  extractLastExecutionStep,
  extractQueueJobRepeatInfo,
  formatQueueJobDiagnosticReport,
  isSyntheticTimerStackTrace,
  parseCronSchedule,
  ParsedCronSchedule,
  QueueJobFailureCategory,
  QueueJobRepeatInfo,
  QueueJobTimingSummary,
} from "Common/Types/InstallationHealth/QueueFailureDiagnostics";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import useClipboardCopy, {
  ClipboardCopy,
  ClipboardCopyStatus,
} from "Common/UI/Utils/UseClipboardCopy";
import { formatCompactDuration } from "Common/Utils/Milliseconds";
import HealthLicenseRequired, {
  HealthRequestError,
  toHealthRequestError,
} from "./HealthLicenseRequired";
import { MetricInfo, MetricInfoTip } from "./HealthMetricTooltip";
import { formatMillisecondsIn } from "./HealthUnits";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import { translatableTerm, translationKey } from "Common/Types/Translator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { LABEL_WITH_COLON } from "Common/UI/Utils/LabelWithColon";
import {
  QueueFailedJobsAction,
  QueueFailedJobsActionAnswer,
} from "Common/Types/InstallationHealth/QueueFailedJobsHealth";
import {
  FAILED_JOB_ACTIONS_COPY,
  postFailedJobsAction,
  showFailedJobsActionToast,
} from "@oneuptime/admin-dashboard/Components/FailedJobs/FailedJobActions";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";

const QUEUE_WAIT_WARNING_MS: number = 60 * 1000;
const EXECUTION_LOG_PREVIEW_LINES: number = 4;

type QueueFilterMode = "all" | "attention" | "delayed";
type SummaryTileTone = "neutral" | "warning" | "danger";
type FailedJobCategoryFilter = "all" | QueueJobFailureCategory;

const toNumberOrNull: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined) {
    return null;
  }

  const parsed: number = Number(value);
  return isNaN(parsed) ? null : parsed;
};

// Coerce a (possibly missing) JSON count to a number for arithmetic / totals.
const toCount: (value: unknown) => number = (value: unknown): number => {
  const parsed: number | null = toNumberOrNull(value);
  return parsed === null ? 0 : parsed;
};

const countLabel: (value: unknown, translator: Translator) => string = (
  value: unknown,
  translator: Translator,
): string => {
  const parsed: number | null = toNumberOrNull(value);
  return parsed === null ? EMPTY_VALUE_MARK : translator.formatNumber(parsed);
};

/*
 * Pretty-print a failed job's timestamp, on the clock the admin chose in
 * User Settings (else 24-hour); falls back to a dash when unknown.
 */
const formatTimestamp: (value: unknown) => string = (
  value: unknown,
): string => {
  if (!value || typeof value !== "string") {
    return EMPTY_VALUE_MARK;
  }

  try {
    return OneUptimeDate.getDateAsLocalFormattedString(value, false);
  } catch {
    return EMPTY_VALUE_MARK;
  }
};

// Format a duration in milliseconds into a compact, localized duration string.
const formatJobDuration: (
  durationMs: number | null | undefined,
  translator: Translator,
) => string = (
  durationMs: number | null | undefined,
  translator: Translator,
): string => {
  if (
    durationMs === null ||
    durationMs === undefined ||
    !Number.isFinite(durationMs) ||
    durationMs < 0
  ) {
    return EMPTY_VALUE_MARK;
  }

  if (durationMs < 1000) {
    return formatMillisecondsIn(Math.round(durationMs), translator);
  }

  const totalSeconds: number = Math.round(durationMs / 1000);

  if (totalSeconds < 60) {
    return formatCompactDuration(translator, { seconds: totalSeconds });
  }

  const totalMinutes: number = Math.floor(totalSeconds / 60);
  const remainingSeconds: number = totalSeconds % 60;

  if (totalMinutes < 60) {
    return remainingSeconds === 0
      ? formatCompactDuration(translator, { minutes: totalMinutes })
      : formatCompactDuration(translator, {
          minutes: totalMinutes,
          seconds: remainingSeconds,
        });
  }

  const hours: number = Math.floor(totalMinutes / 60);
  const remainingMinutes: number = totalMinutes % 60;

  return remainingMinutes === 0
    ? formatCompactDuration(translator, { hours })
    : formatCompactDuration(translator, { hours, minutes: remainingMinutes });
};

// Format a parsed cron/repeat schedule into a concise localized label.
const formatScheduleLabel: (
  schedule: ParsedCronSchedule,
  translator: Translator,
) => string = (
  schedule: ParsedCronSchedule,
  translator: Translator,
): string => {
  switch (schedule.kind) {
    case "every_n_seconds":
      return translator.translateTemplate("Every {{interval}}", {
        interval: formatCompactDuration(translator, {
          seconds: schedule.value,
        }),
      });
    case "every_minute":
      return translator.translateText("Every minute") || schedule.raw;
    case "every_n_minutes":
      return translator.translateTemplate("Every {{interval}}", {
        interval: formatCompactDuration(translator, {
          minutes: schedule.value,
        }),
      });
    case "hourly":
      return translator.translateText("Hourly") || schedule.raw;
    case "every_n_hours":
      return translator.translateTemplate("Every {{interval}}", {
        interval: formatCompactDuration(translator, { hours: schedule.value }),
      });
    case "daily":
      return translator.translateText("Daily") || schedule.raw;
    case "weekly":
      return translator.translateText("Weekly") || schedule.raw;
    default:
      return schedule.raw;
  }
};

// Pretty-print a value as JSON for a collapsible code block.
const formatJson: (value: unknown) => string = (value: unknown): string => {
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
};

// True when a value is worth showing (not null/undefined/empty object).
const hasValue: (value: unknown) => boolean = (value: unknown): boolean => {
  if (value === null || value === undefined) {
    return false;
  }

  if (typeof value === "object" && !Array.isArray(value)) {
    return Object.keys(value as Record<string, unknown>).length > 0;
  }

  if (Array.isArray(value)) {
    return value.length > 0;
  }

  return true;
};

interface NormalizedFailedJob {
  index: number;
  raw: JSONObject;
  id: string;
  name: string;
  failedReason: string;
  category: QueueJobFailureCategory;
  stackTrace: string;
  isTimerOnlyStack: boolean;
  logs: Array<string>;
  lastStep: string | null;
  timings: QueueJobTimingSummary;
  configuredTimeoutMs: number | null;
  repeatInfo: QueueJobRepeatInfo | null;
  parsedSchedule: ParsedCronSchedule | null;
  attemptsMade: number;
  dataKeys: Array<string>;
  hasBody: boolean;
  hasOptions: boolean;
  hasReturnValue: boolean;
}

const normalizeFailedJob: (
  jobObject: JSONObject,
  index: number,
) => NormalizedFailedJob = (
  jobObject: JSONObject,
  index: number,
): NormalizedFailedJob => {
  const id: string = String(jobObject["id"] || "unknown");
  const name: string = String(jobObject["name"] || "unknown");
  const failedReason: string = String(jobObject["failedReason"] || "");
  const stackTrace: string = String(jobObject["stackTrace"] || "");
  const rawLogs: JSONArray = (jobObject["logs"] || []) as JSONArray;
  const logs: Array<string> = rawLogs.map((line: unknown): string => {
    return String(line);
  });

  const serverCategory: unknown = jobObject["failureCategory"];
  const category: QueueJobFailureCategory =
    serverCategory === "timeout" ||
    serverCategory === "stalled" ||
    serverCategory === "error"
      ? serverCategory
      : classifyQueueJobFailure({
          failedReason,
          stackTrace,
          stalledCounter: toNumberOrNull(jobObject["stalledCounter"]),
        });

  const isTimerOnlyStack: boolean =
    typeof jobObject["isSyntheticTimerStackTrace"] === "boolean"
      ? (jobObject["isSyntheticTimerStackTrace"] as boolean)
      : isSyntheticTimerStackTrace(stackTrace);

  const computedTimings: QueueJobTimingSummary = computeQueueJobTimings({
    createdAt:
      typeof jobObject["createdAt"] === "string"
        ? (jobObject["createdAt"] as string)
        : null,
    processedAt:
      typeof jobObject["processedAt"] === "string"
        ? (jobObject["processedAt"] as string)
        : null,
    finishedAt:
      typeof jobObject["finishedAt"] === "string"
        ? (jobObject["finishedAt"] as string)
        : null,
    delayMs: toNumberOrNull(jobObject["delayMs"]),
  });

  const timings: QueueJobTimingSummary = {
    waitDurationMs:
      toNumberOrNull(jobObject["waitDurationMs"]) ??
      computedTimings.waitDurationMs,
    runDurationMs:
      toNumberOrNull(jobObject["runDurationMs"]) ??
      computedTimings.runDurationMs,
    totalDurationMs:
      toNumberOrNull(jobObject["totalDurationMs"]) ??
      computedTimings.totalDurationMs,
  };

  const serverLastStep: unknown = jobObject["lastStep"];
  const lastStep: string | null =
    typeof serverLastStep === "string" && serverLastStep.trim()
      ? serverLastStep.trim()
      : extractLastExecutionStep({ logs, failedReason });

  const extractedRepeat: QueueJobRepeatInfo | null = extractQueueJobRepeatInfo(
    jobObject["options"],
  );
  const repeatPattern: string | null =
    typeof jobObject["repeatPattern"] === "string" &&
    (jobObject["repeatPattern"] as string).trim()
      ? (jobObject["repeatPattern"] as string).trim()
      : extractedRepeat?.pattern ?? null;
  const repeatEveryMs: number | null =
    toNumberOrNull(jobObject["repeatEveryMs"]) ??
    extractedRepeat?.everyMs ??
    null;
  const repeatCount: number | null =
    toNumberOrNull(jobObject["repeatCount"]) ?? extractedRepeat?.count ?? null;

  const repeatInfo: QueueJobRepeatInfo | null =
    repeatPattern || repeatEveryMs !== null || repeatCount !== null
      ? {
          pattern: repeatPattern,
          everyMs: repeatEveryMs,
          count: repeatCount,
          jobId: extractedRepeat?.jobId ?? null,
        }
      : null;

  const parsedSchedule: ParsedCronSchedule | null = repeatInfo
    ? parseCronSchedule({
        pattern: repeatInfo.pattern,
        everyMs: repeatInfo.everyMs,
      })
    : null;

  const dataKeys: Array<string> = ((jobObject["dataKeys"] || []) as JSONArray)
    .map((key: unknown): string => {
      return String(key);
    })
    .filter((key: string): boolean => {
      return key.length > 0;
    });

  return {
    index,
    raw: jobObject,
    id,
    name,
    failedReason,
    category,
    stackTrace,
    isTimerOnlyStack,
    logs,
    lastStep,
    timings,
    configuredTimeoutMs: toNumberOrNull(jobObject["configuredTimeoutMs"]),
    repeatInfo,
    parsedSchedule,
    attemptsMade: toCount(jobObject["attemptsMade"]),
    dataKeys,
    hasBody: hasValue(jobObject["data"]) || dataKeys.length > 0,
    hasOptions: hasValue(jobObject["options"]),
    hasReturnValue: hasValue(jobObject["returnValue"]),
  };
};

// Build a clean plain-text diagnostic summary for the Copy diagnostics action.
const buildDiagnosticClipboardText: (
  queueName: string,
  job: NormalizedFailedJob,
) => string = (queueName: string, job: NormalizedFailedJob): string => {
  return formatQueueJobDiagnosticReport({
    queueName,
    jobName: job.name,
    jobId: job.id,
    category: job.category,
    attemptsMade: job.attemptsMade,
    failedReason: job.failedReason,
    lastStep: job.lastStep,
    createdAt:
      typeof job.raw["createdAt"] === "string"
        ? (job.raw["createdAt"] as string)
        : null,
    processedAt:
      typeof job.raw["processedAt"] === "string"
        ? (job.raw["processedAt"] as string)
        : null,
    finishedAt:
      typeof job.raw["finishedAt"] === "string"
        ? (job.raw["finishedAt"] as string)
        : null,
    waitDurationMs: job.timings.waitDurationMs,
    runDurationMs: job.timings.runDurationMs,
    configuredTimeoutMs: job.configuredTimeoutMs,
    repeatPattern: job.repeatInfo?.pattern ?? null,
    logs: job.logs,
    stackTrace: job.stackTrace || null,
  });
};

/*
 * Modal that lazily loads the most-recent failed jobs for a single queue and
 * gives operators an immediate diagnostic view: failure category (timeout vs
 * stalled vs error), queue-wait vs run-time timeline, last recorded step,
 * per-job execution logs, human-readable repeat schedule, and collapsible raw
 * payloads/traces with one-click diagnostic copy.
 *
 * And what to do with them (#12933): Retry All runs each failed job the
 * queue keeps once more - the dialog's one primary action - and Discard All,
 * beside Refresh, removes them with their data once asked, in a question
 * that takes the dialog's place until it is answered.
 */
export interface FailedJobsModalProps {
  queueName: string;
  onClose: () => void;
}

const QueueFailedJobsModal: FunctionComponent<FailedJobsModalProps> = (
  props: FailedJobsModalProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const clipboard: ClipboardCopy = useClipboardCopy();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<HealthRequestError | null>(null);
  const [failedJobs, setFailedJobs] = useState<JSONArray>([]);
  // How many failed jobs the queue keeps: more than the latest shown.
  const [keptCount, setKeptCount] = useState<number>(0);
  const [running, setRunning] = useState<QueueFailedJobsAction | null>(null);
  const [isAskingToDiscard, setIsAskingToDiscard] = useState<boolean>(false);
  const [actionError, setActionError] = useState<string>("");
  const [expandedSections, setExpandedSections] = useState<Set<string>>(
    new Set<string>(),
  );
  const [categoryFilter, setCategoryFilter] =
    useState<FailedJobCategoryFilter>("all");
  const [searchQuery, setSearchQuery] = useState<string>("");

  const loadFailedJobs: () => Promise<void> = async (): Promise<void> => {
    setError(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            `/admin/health/queues/${props.queueName}/failed-jobs`,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const jobs: JSONArray = (response.data["failedJobs"] || []) as JSONArray;
      const stats: JSONObject = (response.data["stats"] || {}) as JSONObject;

      setFailedJobs(jobs);
      setKeptCount(Math.max(toCount(stats["failed"]), jobs.length));
    } catch (err) {
      setError(toHealthRequestError(err));
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    loadFailedJobs().catch(() => {
      // handled via setError
    });
  }, []);

  // Retry or discard every failed job the queue keeps, then read them again.
  const runAction: (action: QueueFailedJobsAction) => void = (
    action: QueueFailedJobsAction,
  ): void => {
    setRunning(action);
    setActionError("");

    postFailedJobsAction({ queue: props.queueName, job: null, action: action })
      .then((answer: QueueFailedJobsActionAnswer): Promise<void> => {
        showFailedJobsActionToast({ answer: answer, translator: translator });
        setIsAskingToDiscard(false);
        setIsLoading(true);

        return loadFailedJobs();
      })
      .catch((err: unknown): void => {
        setActionError(API.getFriendlyMessage(err));
      })
      .finally((): void => {
        setRunning(null);
      });
  };

  const hasFailedJobs: boolean = !error && failedJobs.length > 0;

  const normalizedJobs: Array<NormalizedFailedJob> =
    useMemo((): Array<NormalizedFailedJob> => {
      return failedJobs.map(
        (job: unknown, index: number): NormalizedFailedJob => {
          return normalizeFailedJob(job as JSONObject, index);
        },
      );
    }, [failedJobs]);

  const categoryCounts: {
    timeout: number;
    stalled: number;
    error: number;
  } = useMemo((): { timeout: number; stalled: number; error: number } => {
    let timeout: number = 0;
    let stalled: number = 0;
    let errorCount: number = 0;

    for (const job of normalizedJobs) {
      if (job.category === "timeout") {
        timeout += 1;
      } else if (job.category === "stalled") {
        stalled += 1;
      } else {
        errorCount += 1;
      }
    }

    return { timeout, stalled, error: errorCount };
  }, [normalizedJobs]);

  const filteredJobs: Array<NormalizedFailedJob> =
    useMemo((): Array<NormalizedFailedJob> => {
      const trimmedSearch: string = searchQuery.trim().toLowerCase();

      return normalizedJobs.filter((job: NormalizedFailedJob): boolean => {
        if (categoryFilter !== "all" && job.category !== categoryFilter) {
          return false;
        }

        if (!trimmedSearch) {
          return true;
        }

        return (
          job.name.toLowerCase().includes(trimmedSearch) ||
          job.id.toLowerCase().includes(trimmedSearch) ||
          job.failedReason.toLowerCase().includes(trimmedSearch) ||
          (job.lastStep || "").toLowerCase().includes(trimmedSearch)
        );
      });
    }, [normalizedJobs, categoryFilter, searchQuery]);

  const toggleSection: (key: string) => void = (key: string): void => {
    setExpandedSections((previous: Set<string>): Set<string> => {
      const next: Set<string> = new Set<string>(previous);

      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }

      return next;
    });
  };

  // A labelled, collapsible code/detail block with proper aria-expanded state.
  const renderCollapsible: (
    sectionKey: string,
    label: string,
    content: ReactElement,
    isSensitive: boolean,
  ) => ReactElement = (
    sectionKey: string,
    label: string,
    content: ReactElement,
    isSensitive: boolean,
  ): ReactElement => {
    const isOpen: boolean = expandedSections.has(sectionKey);

    return (
      <div className="mt-2">
        <button
          type="button"
          aria-expanded={isOpen}
          className="inline-flex items-center gap-1 text-xs font-medium text-indigo-600 hover:text-indigo-700 dark:text-indigo-400 dark:hover:text-indigo-300"
          onClick={() => {
            toggleSection(sectionKey);
          }}
        >
          <Icon
            icon={isOpen ? IconProp.ChevronDown : IconProp.ChevronRight}
            size={SizeProp.Small}
            className="h-3.5 w-3.5"
          />
          {translator.translateTemplate(
            isOpen ? "Hide {{section}}" : "Show {{section}}",
            { section: translatableTerm(label, { inSentence: true }) },
          )}
        </button>
        {isOpen ? (
          <div>
            {isSensitive ? (
              <div className="mt-1.5 text-xs text-amber-700 dark:text-amber-300">
                {translator.translateText(
                  "May contain customer data — credentials are scrubbed, but review before sharing.",
                )}
              </div>
            ) : (
              <></>
            )}
            {content}
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderCategoryPill: (
    category: QueueJobFailureCategory,
  ) => ReactElement = (category: QueueJobFailureCategory): ReactElement => {
    if (category === "timeout") {
      return (
        <Pill
          text={translationKey("Timed out")}
          tone={PillTone.Warning}
          icon={IconProp.Clock}
          size={PillSize.Small}
        />
      );
    }

    if (category === "stalled") {
      return (
        <Pill
          text={translationKey("Stalled")}
          tone={PillTone.Warning}
          icon={IconProp.PauseCircle}
          size={PillSize.Small}
        />
      );
    }

    return (
      <Pill
        text={translationKey("Failed")}
        tone={PillTone.Danger}
        icon={IconProp.Alert}
        size={PillSize.Small}
      />
    );
  };

  const renderTimingStrip: (job: NormalizedFailedJob) => ReactElement = (
    job: NormalizedFailedJob,
  ): ReactElement => {
    const createdLabel: string = formatTimestamp(job.raw["createdAt"]);
    const waitMs: number | null = job.timings.waitDurationMs;
    const runMs: number | null = job.timings.runDurationMs;

    if (
      createdLabel === EMPTY_VALUE_MARK &&
      waitMs === null &&
      runMs === null
    ) {
      return <></>;
    }

    const totalSegmentMs: number = (waitMs ?? 0) + (runMs ?? 0);
    const waitSharePercent: number =
      totalSegmentMs > 0 && waitMs !== null
        ? Math.min(
            100,
            Math.max(0, Math.round((waitMs / totalSegmentMs) * 100)),
          )
        : 0;
    const runSharePercent: number =
      totalSegmentMs > 0 && runMs !== null
        ? Math.max(0, 100 - waitSharePercent)
        : 0;

    const isHighWait: boolean =
      waitMs !== null && waitMs >= QUEUE_WAIT_WARNING_MS;

    return (
      <div
        className="mt-3 rounded-lg border border-gray-200/80 bg-gray-50/80 p-3 dark:border-slate-700/80 dark:bg-slate-800/50"
        data-testid="failed-job-timing-strip"
      >
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2 text-xs">
          <div className="min-w-0">
            <div className="text-gray-500 dark:text-slate-400">
              {translator.translateText("Queued")}
            </div>
            <div className="mt-0.5 font-medium text-gray-800 dark:text-slate-200">
              {getValueOrQuietDash(createdLabel, { isSmall: true })}
            </div>
          </div>

          <DirectionArrow
            isDecorative={true}
            className="text-gray-400 dark:text-slate-500"
          />

          <div className="min-w-0">
            <div className="text-gray-500 dark:text-slate-400">
              {translator.translateText("Queue wait")}
            </div>
            <div
              className={`mt-0.5 font-semibold tabular-nums ${
                isHighWait
                  ? "text-amber-700 dark:text-amber-300"
                  : "text-gray-800 dark:text-slate-200"
              }`}
            >
              {getValueOrQuietDash(formatJobDuration(waitMs, translator), {
                isSmall: true,
              })}
            </div>
          </div>

          <DirectionArrow
            isDecorative={true}
            className="text-gray-400 dark:text-slate-500"
          />

          <div className="min-w-0">
            <div className="text-gray-500 dark:text-slate-400">
              {translator.translateText("Run time")}
            </div>
            <div className="mt-0.5 flex flex-wrap items-center gap-1.5">
              <span
                className={`font-semibold tabular-nums ${
                  job.category === "timeout"
                    ? "text-red-700 dark:text-red-300"
                    : "text-gray-800 dark:text-slate-200"
                }`}
              >
                {getValueOrQuietDash(formatJobDuration(runMs, translator), {
                  isSmall: true,
                })}
              </span>
              {job.configuredTimeoutMs !== null ? (
                <span className="text-gray-500 dark:text-slate-400">
                  {translator.translateTemplate("Limit: {{duration}}", {
                    duration: formatJobDuration(
                      job.configuredTimeoutMs,
                      translator,
                    ),
                  })}
                </span>
              ) : (
                <></>
              )}
            </div>
          </div>
        </div>

        {totalSegmentMs > 0 ? (
          <div
            className="mt-2.5 flex h-1.5 w-full overflow-hidden rounded-full bg-gray-200 dark:bg-slate-700"
            aria-hidden="true"
          >
            {waitSharePercent > 0 ? (
              <div
                className={
                  isHighWait
                    ? "bg-amber-400 dark:bg-amber-500"
                    : "bg-indigo-300 dark:bg-indigo-500"
                }
                style={{ width: `${waitSharePercent}%` }}
              />
            ) : (
              <></>
            )}
            {runSharePercent > 0 ? (
              <div
                className={
                  job.category === "timeout"
                    ? "bg-red-500 dark:bg-red-400"
                    : "bg-slate-500 dark:bg-slate-400"
                }
                style={{ width: `${runSharePercent}%` }}
              />
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderDiagnosticHint: (
    job: NormalizedFailedJob,
  ) => ReactElement | null = (
    job: NormalizedFailedJob,
  ): ReactElement | null => {
    if (job.category === "timeout") {
      const isHighWait: boolean =
        job.timings.waitDurationMs !== null &&
        job.timings.waitDurationMs >= QUEUE_WAIT_WARNING_MS;

      const hintKey: string = isHighWait
        ? translationKey(
            "This job waited in the queue before starting and then hit its execution limit. Check for slow sibling jobs or increase worker concurrency.",
          )
        : job.lastStep
          ? translationKey(
              "Execution hit its configured timeout while running the step above. Review the execution log below to see where time was spent.",
            )
          : translationKey(
              "This job ran until its worker timeout fired. Newer runs record step-by-step execution logs here to pinpoint where time was spent.",
            );

      return (
        <div className="mt-2 flex items-start gap-1.5 text-xs text-amber-800 dark:text-amber-200">
          <Icon
            icon={IconProp.InformationCircle}
            size={SizeProp.Small}
            className="mt-0.5 h-3.5 w-3.5 flex-shrink-0"
          />
          <span>{translator.translateText(hintKey)}</span>
        </div>
      );
    }

    if (job.category === "stalled") {
      return (
        <div className="mt-2 flex items-start gap-1.5 text-xs text-amber-800 dark:text-amber-200">
          <Icon
            icon={IconProp.InformationCircle}
            size={SizeProp.Small}
            className="mt-0.5 h-3.5 w-3.5 flex-shrink-0"
          />
          <span>
            {translator.translateText(
              "The worker lost its lock before the job finished (pod restart, memory limit, or blocked event loop).",
            )}
          </span>
        </div>
      );
    }

    return null;
  };

  const renderExecutionLogs: (
    job: NormalizedFailedJob,
  ) => ReactElement | null = (
    job: NormalizedFailedJob,
  ): ReactElement | null => {
    if (job.logs.length === 0) {
      return null;
    }

    const sectionKey: string = `${job.index}:logs-all`;
    const isExpanded: boolean = expandedSections.has(sectionKey);
    const hasMore: boolean = job.logs.length > EXECUTION_LOG_PREVIEW_LINES;
    const visibleLogs: Array<string> =
      hasMore && !isExpanded
        ? job.logs.slice(-EXECUTION_LOG_PREVIEW_LINES)
        : job.logs;

    return (
      <div
        className="mt-3 rounded-lg border border-gray-200 bg-slate-950 p-3 dark:border-slate-700"
        data-testid="failed-job-execution-log"
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 pb-2">
          <div className="flex items-center gap-1.5 text-xs font-medium text-slate-200">
            <Icon
              icon={IconProp.Terminal}
              size={SizeProp.Small}
              className="h-3.5 w-3.5 text-slate-400"
            />
            <span>
              {translator.translateTemplate("Execution log ({{count}})", {
                count: translator.formatNumber(job.logs.length),
              })}
            </span>
          </div>
          {hasMore ? (
            <button
              type="button"
              aria-expanded={isExpanded}
              className="text-xs font-medium text-indigo-300 hover:text-indigo-200"
              onClick={() => {
                toggleSection(sectionKey);
              }}
            >
              {isExpanded
                ? translator.translateText("Show fewer log lines")
                : translator.translateTemplate("Show all {{count}} log lines", {
                    count: translator.formatNumber(job.logs.length),
                  })}
            </button>
          ) : (
            <></>
          )}
        </div>
        <pre className="mt-2 max-h-60 overflow-y-auto whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-slate-100">
          {visibleLogs.join("\n")}
        </pre>
      </div>
    );
  };

  const renderSecondaryMeta: (job: NormalizedFailedJob) => ReactElement = (
    job: NormalizedFailedJob,
  ): ReactElement => {
    const jobObject: JSONObject = job.raw;
    const fields: Array<{ label: string; value: string }> = [];

    const pushIfMeaningful: (
      label: string,
      value: unknown,
      formatted?: string,
    ) => void = (label: string, value: unknown, formatted?: string): void => {
      if (value !== null && value !== undefined && value !== "") {
        fields.push({ label, value: formatted ?? String(value) });
      }
    };

    pushIfMeaningful(
      translationKey("Processed"),
      jobObject["processedAt"],
      formatTimestamp(jobObject["processedAt"]),
    );
    pushIfMeaningful(
      translationKey("Finished"),
      jobObject["finishedAt"],
      formatTimestamp(jobObject["finishedAt"]),
    );

    const stalledCount: number = toCount(jobObject["stalledCounter"]);
    if (stalledCount > 0) {
      pushIfMeaningful(
        translationKey("Stalled count"),
        stalledCount,
        translator.formatNumber(stalledCount),
      );
    }

    const priority: number = toCount(jobObject["priority"]);
    if (priority !== 0) {
      pushIfMeaningful(
        translationKey("Priority"),
        priority,
        translator.formatNumber(priority),
      );
    }

    const delayMs: number = toCount(jobObject["delayMs"]);
    if (delayMs > 0) {
      pushIfMeaningful(
        translationKey("Delay"),
        delayMs,
        formatJobDuration(delayMs, translator),
      );
    }

    pushIfMeaningful(translationKey("Worker"), jobObject["processedBy"]);
    pushIfMeaningful(translationKey("Queue"), jobObject["queueQualifiedName"]);
    pushIfMeaningful(translationKey("Dedup id"), jobObject["deduplicationId"]);
    pushIfMeaningful(translationKey("Parent"), jobObject["parentKey"]);

    if (fields.length === 0) {
      return <></>;
    }

    return (
      <div className="mt-3 grid grid-cols-2 gap-x-4 gap-y-1.5 border-t border-gray-100 pt-2.5 sm:grid-cols-3 dark:border-slate-800">
        {fields.map(
          (
            field: { label: string; value: string },
            i: number,
          ): ReactElement => {
            return (
              <div key={i} className="min-w-0 truncate text-xs">
                <span className="text-gray-500 dark:text-slate-400">
                  {translator.translateTemplate(LABEL_WITH_COLON, {
                    label: translatableTerm(field.label),
                  })}{" "}
                </span>
                <span
                  className="font-medium text-gray-700 dark:text-slate-200"
                  title={field.value}
                >
                  {field.value}
                </span>
              </div>
            );
          },
        )}
      </div>
    );
  };

  const renderBody: () => ReactElement = (): ReactElement => {
    if (error?.isLicenseRequired) {
      return <HealthLicenseRequired />;
    }

    if (error) {
      return <Alert type={AlertType.DANGER} title={error.message} />;
    }

    if (normalizedJobs.length === 0) {
      return (
        <div className="flex flex-col items-center justify-center py-10 text-center">
          <Icon
            icon={IconProp.CheckCircle}
            size={SizeProp.Large}
            className="h-10 w-10 text-green-500"
          />
          <div className="mt-3 text-sm font-medium text-gray-800 dark:text-slate-100">
            {translator.translateText("No failed jobs")}
          </div>
          <div className="mt-1 text-sm text-gray-500 dark:text-slate-400">
            {translator.translateText("This queue has no recent failures.")}
          </div>
        </div>
      );
    }

    const showFilterToolbar: boolean = normalizedJobs.length > 1;
    const activeFilterButtonClass: string =
      "rounded-md border border-indigo-600 bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white dark:border-indigo-500 dark:bg-indigo-500 dark:text-white";
    const inactiveFilterButtonClass: string =
      "rounded-md border border-gray-200 bg-white px-2.5 py-1 text-xs font-medium text-gray-700 hover:bg-gray-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700";

    return (
      <div className="space-y-3">
        {/* Top summary & filter bar */}
        <div className="flex flex-col gap-2.5 border-b border-gray-100 pb-3 dark:border-slate-800">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="text-xs text-gray-500 dark:text-slate-400">
              {translator.translatePlural(
                {
                  one: "Showing the {{count}} most recent failed job with full detail.",
                  other:
                    "Showing the {{count}} most recent failed jobs with full detail.",
                },
                normalizedJobs.length,
              )}
            </div>
            {!showFilterToolbar ? (
              <div className="flex flex-wrap items-center gap-1.5">
                {categoryCounts.timeout > 0 ? (
                  <Pill
                    text={translator.translateTemplate(
                      "Timed out ({{count}})",
                      {
                        count: translator.formatNumber(categoryCounts.timeout),
                      },
                    )}
                    isUserContent={true}
                    tone={PillTone.Warning}
                    icon={IconProp.Clock}
                    size={PillSize.Small}
                  />
                ) : (
                  <></>
                )}
                {categoryCounts.stalled > 0 ? (
                  <Pill
                    text={translator.translateTemplate("Stalled ({{count}})", {
                      count: translator.formatNumber(categoryCounts.stalled),
                    })}
                    isUserContent={true}
                    tone={PillTone.Warning}
                    icon={IconProp.PauseCircle}
                    size={PillSize.Small}
                  />
                ) : (
                  <></>
                )}
                {categoryCounts.error > 0 ? (
                  <Pill
                    text={translator.translateTemplate("Errors ({{count}})", {
                      count: translator.formatNumber(categoryCounts.error),
                    })}
                    isUserContent={true}
                    tone={PillTone.Danger}
                    icon={IconProp.Alert}
                    size={PillSize.Small}
                  />
                ) : (
                  <></>
                )}
              </div>
            ) : (
              <></>
            )}
          </div>

          {showFilterToolbar ? (
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
              <div className="flex flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  aria-pressed={categoryFilter === "all"}
                  className={
                    categoryFilter === "all"
                      ? activeFilterButtonClass
                      : inactiveFilterButtonClass
                  }
                  onClick={() => {
                    setCategoryFilter("all");
                  }}
                >
                  {translator.translateTemplate("All ({{count}})", {
                    count: translator.formatNumber(normalizedJobs.length),
                  })}
                </button>
                {categoryCounts.timeout > 0 ? (
                  <button
                    type="button"
                    aria-pressed={categoryFilter === "timeout"}
                    className={
                      categoryFilter === "timeout"
                        ? activeFilterButtonClass
                        : inactiveFilterButtonClass
                    }
                    onClick={() => {
                      setCategoryFilter("timeout");
                    }}
                  >
                    {translator.translateTemplate("Timed out ({{count}})", {
                      count: translator.formatNumber(categoryCounts.timeout),
                    })}
                  </button>
                ) : (
                  <></>
                )}
                {categoryCounts.error > 0 ? (
                  <button
                    type="button"
                    aria-pressed={categoryFilter === "error"}
                    className={
                      categoryFilter === "error"
                        ? activeFilterButtonClass
                        : inactiveFilterButtonClass
                    }
                    onClick={() => {
                      setCategoryFilter("error");
                    }}
                  >
                    {translator.translateTemplate("Errors ({{count}})", {
                      count: translator.formatNumber(categoryCounts.error),
                    })}
                  </button>
                ) : (
                  <></>
                )}
                {categoryCounts.stalled > 0 ? (
                  <button
                    type="button"
                    aria-pressed={categoryFilter === "stalled"}
                    className={
                      categoryFilter === "stalled"
                        ? activeFilterButtonClass
                        : inactiveFilterButtonClass
                    }
                    onClick={() => {
                      setCategoryFilter("stalled");
                    }}
                  >
                    {translator.translateTemplate("Stalled ({{count}})", {
                      count: translator.formatNumber(categoryCounts.stalled),
                    })}
                  </button>
                ) : (
                  <></>
                )}
              </div>

              <div className="relative w-full sm:w-64">
                <span
                  aria-hidden="true"
                  className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-2.5 text-gray-400 dark:text-slate-500"
                >
                  <Icon
                    icon={IconProp.Search}
                    size={SizeProp.Small}
                    className="h-3.5 w-3.5"
                  />
                </span>
                <input
                  type="search"
                  value={searchQuery}
                  onChange={(
                    event: React.ChangeEvent<HTMLInputElement>,
                  ): void => {
                    setSearchQuery(event.target.value);
                  }}
                  placeholder={translator.translateText(
                    "Filter by job name or error...",
                  )}
                  aria-label={translator.translateText(
                    "Filter by job name or error...",
                  )}
                  className="w-full rounded-md border border-gray-200 bg-white py-1.5 pe-3 ps-8 text-xs text-gray-800 placeholder-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100 dark:placeholder-slate-400"
                />
              </div>
            </div>
          ) : (
            <></>
          )}
        </div>

        {/* Scrollable job cards list */}
        <div className="max-h-[58vh] space-y-3 overflow-y-auto pe-1">
          {filteredJobs.length === 0 ? (
            <div className="rounded-lg border border-dashed border-gray-200 py-8 text-center dark:border-slate-700">
              <div className="text-sm text-gray-600 dark:text-slate-300">
                {translator.translateText("No failed jobs match your filter.")}
              </div>
              <div className="mt-3">
                <Button
                  title="Reset filters"
                  buttonStyle={ButtonStyleType.OUTLINE}
                  buttonSize={ButtonSize.Small}
                  onClick={() => {
                    setCategoryFilter("all");
                    setSearchQuery("");
                  }}
                />
              </div>
            </div>
          ) : (
            filteredJobs.map((job: NormalizedFailedJob): ReactElement => {
              const copyKey: string = `copy-${job.index}`;
              const copyStatus: ClipboardCopyStatus =
                clipboard.statusOf(copyKey);
              const copyTitle: string =
                copyStatus === ClipboardCopyStatus.Copied
                  ? translationKey("Copied")
                  : copyStatus === ClipboardCopyStatus.Failed
                    ? translationKey("Copy failed")
                    : translationKey("Copy diagnostics");

              const scheduleTooltip: string | undefined =
                job.repeatInfo?.pattern && job.repeatInfo.count !== null
                  ? translator.translateTemplate(
                      "Schedule: {{pattern}} · Run #{{count}}",
                      {
                        pattern: job.repeatInfo.pattern,
                        count: translator.formatNumber(job.repeatInfo.count),
                      },
                    )
                  : job.repeatInfo?.pattern
                    ? translator.translateTemplate("Schedule: {{pattern}}", {
                        pattern: job.repeatInfo.pattern,
                      })
                    : undefined;

              const isTimeoutOrStalled: boolean =
                job.category === "timeout" || job.category === "stalled";

              return (
                <div
                  key={job.index}
                  className="rounded-xl border border-gray-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-900/70"
                  data-testid="failed-job-card"
                >
                  {/* Card header */}
                  <div className="flex flex-col gap-2.5 sm:flex-row sm:items-start sm:justify-between">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <div className="break-words text-sm font-semibold text-gray-900 dark:text-slate-50">
                          {job.name}
                        </div>
                        {renderCategoryPill(job.category)}
                        {job.parsedSchedule ? (
                          <Pill
                            text={formatScheduleLabel(
                              job.parsedSchedule,
                              translator,
                            )}
                            isUserContent={true}
                            tooltip={scheduleTooltip}
                            isTooltipUserContent={true}
                            tone={PillTone.Info}
                            icon={IconProp.Refresh}
                            size={PillSize.Small}
                          />
                        ) : (
                          <></>
                        )}
                        <Pill
                          text={translator.translatePlural(
                            {
                              one: "{{count}} attempt",
                              other: "{{count}} attempts",
                            },
                            job.attemptsMade,
                          )}
                          isUserContent={true}
                          tone={PillTone.Neutral}
                          isDotHidden={true}
                          size={PillSize.Small}
                        />
                      </div>
                      <div
                        className="mt-1 truncate font-mono text-xs text-gray-500 dark:text-slate-400"
                        title={`#${job.id}`}
                      >
                        #{job.id}
                      </div>
                    </div>

                    <div className="flex flex-shrink-0 flex-wrap items-center gap-2 sm:justify-end">
                      <span className="text-xs text-gray-500 dark:text-slate-400">
                        {getValueOrQuietDash(
                          formatTimestamp(job.raw["finishedAt"]),
                          { isSmall: true },
                        )}
                      </span>
                      <Button
                        title={copyTitle}
                        icon={
                          copyStatus === ClipboardCopyStatus.Copied
                            ? IconProp.Check
                            : IconProp.Copy
                        }
                        buttonStyle={ButtonStyleType.OUTLINE}
                        buttonSize={ButtonSize.Small}
                        onClick={() => {
                          clipboard
                            .copy(
                              buildDiagnosticClipboardText(
                                props.queueName,
                                job,
                              ),
                              copyKey,
                            )
                            .catch(() => {
                              // handled by useClipboardCopy
                            });
                        }}
                      />
                    </div>
                  </div>

                  {/* Error diagnostic callout */}
                  <div
                    className={`mt-3 rounded-lg border-s-4 px-3 py-2.5 ${
                      isTimeoutOrStalled
                        ? "border-amber-400 bg-amber-50/75 text-amber-950 dark:border-amber-500 dark:bg-amber-950/35 dark:text-amber-100"
                        : "border-red-400 bg-red-50/75 text-red-900 dark:border-red-500 dark:bg-red-950/35 dark:text-red-100"
                    }`}
                  >
                    <div className="break-words text-sm font-medium">
                      {job.failedReason ||
                        translator.translateText("No reason provided")}
                    </div>

                    {job.lastStep ? (
                      <div className="mt-2 rounded-md bg-white/75 px-2.5 py-1.5 text-xs dark:bg-slate-900/60">
                        <span className="font-medium text-gray-600 dark:text-slate-300">
                          {translator.translateTemplate(LABEL_WITH_COLON, {
                            label: translatableTerm(
                              translationKey("Last recorded step"),
                            ),
                          })}{" "}
                        </span>
                        <span className="font-mono text-gray-900 dark:text-slate-100">
                          {job.lastStep}
                        </span>
                      </div>
                    ) : (
                      <></>
                    )}

                    {renderDiagnosticHint(job)}
                  </div>

                  {/* Queue wait vs run duration strip */}
                  {renderTimingStrip(job)}

                  {/* Per-job execution logs surfaced directly when present */}
                  {renderExecutionLogs(job)}

                  {/* Compact secondary metadata */}
                  {renderSecondaryMeta(job)}

                  {/* Payload keys or Empty payload pill */}
                  <div className="mt-2.5 flex flex-wrap items-center gap-2 text-xs">
                    {!job.hasBody ? (
                      <Pill
                        text={translationKey("Empty payload")}
                        tone={PillTone.Neutral}
                        isDotHidden={true}
                        size={PillSize.Small}
                      />
                    ) : job.dataKeys.length > 0 ? (
                      <div className="text-gray-500 dark:text-slate-400">
                        <span className="font-medium text-gray-600 dark:text-slate-300">
                          {translator.translateText("Payload keys:")}{" "}
                        </span>
                        <span className="font-mono">
                          {job.dataKeys.join(", ")}
                        </span>
                      </div>
                    ) : (
                      <></>
                    )}
                    {job.repeatInfo?.count !== null &&
                    job.repeatInfo?.count !== undefined ? (
                      <Pill
                        text={translator.translateTemplate("Run #{{count}}", {
                          count: translator.formatNumber(job.repeatInfo.count),
                        })}
                        isUserContent={true}
                        tone={PillTone.Neutral}
                        isDotHidden={true}
                        size={PillSize.Small}
                      />
                    ) : (
                      <></>
                    )}
                  </div>

                  {/* Smart collapsible sections */}
                  {job.stackTrace
                    ? renderCollapsible(
                        `${job.index}:stack`,
                        job.isTimerOnlyStack
                          ? translationKey("timer stack trace")
                          : translationKey("stack trace"),
                        <div>
                          {job.isTimerOnlyStack ? (
                            <div className="mt-1.5 text-xs text-gray-600 dark:text-slate-400">
                              {translator.translateText(
                                "Timeout errors fire from Node's timer callback, so this trace does not include the job's own call stack. Check the execution log above for where it stopped.",
                              )}
                            </div>
                          ) : (
                            <></>
                          )}
                          <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-slate-950 p-3 text-xs leading-relaxed text-slate-100">
                            {job.stackTrace}
                          </pre>
                        </div>,
                        false,
                      )
                    : null}

                  {job.hasBody
                    ? renderCollapsible(
                        `${job.index}:body`,
                        translationKey("job body"),
                        <pre className="mt-2 max-h-72 overflow-auto rounded-md bg-slate-950 p-3 text-xs leading-relaxed text-slate-100">
                          {formatJson(job.raw["data"])}
                        </pre>,
                        true,
                      )
                    : null}

                  {job.hasOptions
                    ? renderCollapsible(
                        `${job.index}:options`,
                        translationKey("raw options"),
                        <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-slate-950 p-3 text-xs leading-relaxed text-slate-100">
                          {formatJson(job.raw["options"])}
                        </pre>,
                        true,
                      )
                    : null}

                  {job.hasReturnValue
                    ? renderCollapsible(
                        `${job.index}:return`,
                        translationKey("return value"),
                        <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-slate-950 p-3 text-xs leading-relaxed text-slate-100">
                          {formatJson(job.raw["returnValue"])}
                        </pre>,
                        true,
                      )
                    : null}
                </div>
              );
            })
          )}
        </div>
      </div>
    );
  };

  if (isAskingToDiscard) {
    return (
      <ConfirmModal
        title={FAILED_JOB_ACTIONS_COPY.discardTitle}
        description={translator.translatePlural(
          FAILED_JOB_ACTIONS_COPY.discardQueue,
          keptCount,
          { queue: props.queueName },
          { setsValuesApart: true },
        )}
        submitButtonText={FAILED_JOB_ACTIONS_COPY.discardAll}
        submitButtonType={ButtonStyleType.DANGER}
        isLoading={running === QueueFailedJobsAction.Discard}
        error={actionError || undefined}
        errorWhatFailed={translator.translateText(
          FAILED_JOB_ACTIONS_COPY.notDiscarded,
        )}
        onClose={() => {
          setActionError("");
          setIsAskingToDiscard(false);
        }}
        onSubmit={() => {
          runAction(QueueFailedJobsAction.Discard);
        }}
      />
    );
  }

  return (
    <Modal
      title={translator.translateTemplate("Failed jobs · {{queue}} queue", {
        queue: props.queueName,
      })}
      isTitleTranslated={true}
      description="The latest jobs this queue failed to process, with the reason, stack trace, job body and logs of each."
      modalWidth={ModalWidth.Large}
      isBodyLoading={isLoading}
      /*
       * Refresh is a utility rather than what this viewer is for, so it sits
       * on the footer's left as a plain button, with Discard All, outlined
       * red, beside it. Retry All is the dialog's one primary action, while
       * the queue keeps failed jobs; its way out, Close, is beside it.
       */
      leftFooterElement={
        <div className="flex flex-wrap gap-2">
          <Button
            title="Refresh"
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.NORMAL}
            disabled={isLoading || running !== null}
            dataTestId="failed-jobs-refresh"
            onClick={() => {
              setIsLoading(true);
              loadFailedJobs().catch(() => {
                // handled via setError
              });
            }}
          />
          {hasFailedJobs ? (
            <Button
              title={FAILED_JOB_ACTIONS_COPY.discardAll}
              icon={IconProp.Trash}
              buttonStyle={ButtonStyleType.DANGER_OUTLINE}
              disabled={isLoading || running !== null}
              dataTestId="failed-jobs-discard-all"
              onClick={() => {
                setActionError("");
                setIsAskingToDiscard(true);
              }}
            />
          ) : (
            <></>
          )}
        </div>
      }
      submitButtonText={
        hasFailedJobs ? FAILED_JOB_ACTIONS_COPY.retryAll : undefined
      }
      onSubmit={
        hasFailedJobs
          ? () => {
              runAction(QueueFailedJobsAction.Retry);
            }
          : undefined
      }
      isLoading={running === QueueFailedJobsAction.Retry}
      disableSubmitButton={isLoading || running !== null}
      error={actionError || undefined}
      errorWhatFailed={translator.translateText(
        FAILED_JOB_ACTIONS_COPY.notRetried,
      )}
      onClose={props.onClose}
      closeButtonText="Close"
    >
      {renderBody()}
    </Modal>
  );
};

/*
 * The "Background queues" section of the OneUptime Health page: a cross-queue
 * summary, problems-first per-queue table with quick filtering/search, and a
 * diagnostic drill-in to the recent failed jobs for any queue reporting
 * failures.
 */
export interface ComponentProps {
  queues: JSONArray;
  isRefreshing: boolean;
  onRefresh: () => void;
}

export interface ResolvedQueueDelayedAndScheduled {
  delayed: number | null;
  scheduled: number | null;
}

/*
 * Resolve separate Delayed (retries/backoff & one-off deferred) and Scheduled
 * (recurring cron/repeatable) counts from a queue row. New API responses send
 * both fields already separated; older API responses during a rolling upgrade
 * only send raw `delayed` (which included `repeatable`) and `repeatable`, so
 * we fall back to subtracting `repeatable` out of `delayed` clamped at 0.
 */
export const resolveQueueDelayedAndScheduled: (
  queueObject: JSONObject,
) => ResolvedQueueDelayedAndScheduled = (
  queueObject: JSONObject,
): ResolvedQueueDelayedAndScheduled => {
  const rawDelayed: number | null = toNumberOrNull(queueObject["delayed"]);
  const explicitScheduled: number | null = toNumberOrNull(
    queueObject["scheduled"],
  );

  if (explicitScheduled !== null) {
    return {
      delayed: rawDelayed === null ? null : Math.max(0, rawDelayed),
      scheduled: Math.max(0, explicitScheduled),
    };
  }

  const repeatable: number | null = toNumberOrNull(queueObject["repeatable"]);
  const scheduled: number | null =
    repeatable === null ? null : Math.max(0, repeatable);
  const delayed: number | null =
    rawDelayed === null ? null : Math.max(0, rawDelayed - (scheduled ?? 0));

  return { delayed, scheduled };
};

export const DELAYED_METRIC_INFO: MetricInfo = {
  title: translationKey("Delayed"),
  body: translationKey(
    "Jobs waiting for a future run time, such as retry backoffs or one-off deferred tasks. Recurring cron schedules are counted separately under Scheduled.",
  ),
};

export const SCHEDULED_METRIC_INFO: MetricInfo = {
  title: translationKey("Scheduled"),
  body: translationKey(
    "Recurring cron and repeatable job schedules waiting for their next run. A steady non-zero count here is normal.",
  ),
};

/*
 * Where a queue stands, worst first: what its status says, and what
 * "Needs attention", the problems-first order and the red rows follow.
 * No server takes its jobs - nothing fails then - or its scheduled jobs are
 * overdue: a worker that stopped taking them (#12927). Failing by its
 * failures now - ten or more in the last 15 minutes, counted by job name -
 * not by the failed jobs it keeps, however old; where those could not be
 * counted, by the jobs it keeps (#12932). Jobs failed in the last hour, too
 * few to call it failing, are worth a look.
 */
type QueueCondition =
  | "unavailable"
  | "noWorkers"
  | "overdue"
  | "failing"
  | "failedLastHour"
  | "healthy";

const QUEUE_CONDITION_RANK: Record<QueueCondition, number> = {
  unavailable: 5,
  noWorkers: 4,
  overdue: 3,
  failing: 2,
  failedLastHour: 1,
  healthy: 0,
};

const getQueueCondition: (queueObject: JSONObject) => QueueCondition = (
  queueObject: JSONObject,
): QueueCondition => {
  if (queueObject["error"]) {
    return "unavailable";
  }

  if (toNumberOrNull(queueObject["workers"]) === 0) {
    return "noWorkers";
  }

  if (toCount(queueObject["overdue"]) > 0) {
    return "overdue";
  }

  if (
    QueueJobFailuresHealthUtil.isQueueFailing({
      recentFailures: queueObject["recentFailures"],
      failedJobsKept: toCount(queueObject["failed"]),
    })
  ) {
    return "failing";
  }

  const recentFailures: InstallationHealthQueueFailures | null =
    QueueJobFailuresHealthUtil.toQueueFailures(queueObject["recentFailures"]);

  if (recentFailures && recentFailures.lastHour > 0) {
    return "failedLastHour";
  }

  return "healthy";
};

// Red: the queue's jobs are not getting done, or keep failing now.
const isQueueInTrouble: (condition: QueueCondition) => boolean = (
  condition: QueueCondition,
): boolean => {
  return QUEUE_CONDITION_RANK[condition] >= QUEUE_CONDITION_RANK.failing;
};

const COMPACT_VIEWPORT_QUERY: string = "(max-width: 639px)";

function useIsCompactViewport(): boolean {
  const [isCompact, setIsCompact] = useState<boolean>((): boolean => {
    if (
      typeof window === "undefined" ||
      typeof window.matchMedia !== "function"
    ) {
      return false;
    }

    return window.matchMedia(COMPACT_VIEWPORT_QUERY).matches;
  });

  useEffect(() => {
    if (
      typeof window === "undefined" ||
      typeof window.matchMedia !== "function"
    ) {
      return undefined;
    }

    const mediaQuery: MediaQueryList = window.matchMedia(
      COMPACT_VIEWPORT_QUERY,
    );

    const handleChange: (event: MediaQueryListEvent) => void = (
      event: MediaQueryListEvent,
    ): void => {
      setIsCompact(event.matches);
    };

    setIsCompact(mediaQuery.matches);

    if (typeof mediaQuery.addEventListener === "function") {
      mediaQuery.addEventListener("change", handleChange);

      return () => {
        mediaQuery.removeEventListener("change", handleChange);
      };
    }

    return undefined;
  }, []);

  return isCompact;
}

const BackgroundQueues: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isCompactViewport: boolean = useIsCompactViewport();
  const [selectedQueue, setSelectedQueue] = useState<string | null>(null);
  const [filterMode, setFilterMode] = useState<QueueFilterMode>("all");
  const [queueSearch, setQueueSearch] = useState<string>("");

  /*
   * The queues' columns as wide as a person makes them (Common's
   * Table/ColumnResize): a queue's name gives way, a count never. The
   * View failures column is as wide as its button.
   */
  const queueColumns: ResizableColumns = useResizableColumns({
    tableKey: "admin-background-queues-table",
    columns: [
      { id: "queue", cellNumber: 1 },
      { id: "status", cellNumber: 2 },
      { id: "workers", cellNumber: 3 },
      { id: "waiting", cellNumber: 4 },
      { id: "active", cellNumber: 5 },
      { id: "delayed", cellNumber: 6 },
      { id: "scheduled", cellNumber: 7 },
      { id: "failed", cellNumber: 8 },
      { id: "completed", cellNumber: 9 },
    ],
  });

  const queues: JSONArray = props.queues;

  // Cross-queue roll-ups for the summary tiles and filter counts.
  const summary: {
    waiting: number;
    active: number;
    activeQueues: number;
    failed: number;
    delayed: number;
    delayedQueues: number;
    scheduled: number;
    scheduledQueues: number;
    healthyQueues: number;
    attentionQueues: number;
    isAnyQueueFailing: boolean;
  } = useMemo(() => {
    let waiting: number = 0;
    let active: number = 0;
    let activeQueues: number = 0;
    let failed: number = 0;
    let delayed: number = 0;
    let delayedQueues: number = 0;
    let scheduled: number = 0;
    let scheduledQueues: number = 0;
    let healthyQueues: number = 0;
    let attentionQueues: number = 0;
    // The failed jobs kept are red only while a queue is failing now (#12932).
    let isAnyQueueFailing: boolean = false;

    for (const queue of queues) {
      const queueObject: JSONObject = queue as JSONObject;
      const condition: QueueCondition = getQueueCondition(queueObject);

      if (condition === "unavailable") {
        attentionQueues += 1;
        continue;
      }

      const queueWaiting: number = toCount(queueObject["waiting"]);
      const queueActive: number = toCount(queueObject["active"]);
      const queueFailed: number = toCount(queueObject["failed"]);
      const resolved: ResolvedQueueDelayedAndScheduled =
        resolveQueueDelayedAndScheduled(queueObject);
      const queueDelayed: number = resolved.delayed ?? 0;
      const queueScheduled: number = resolved.scheduled ?? 0;

      waiting += queueWaiting;
      active += queueActive;
      if (queueActive > 0) {
        activeQueues += 1;
      }
      failed += queueFailed;
      delayed += queueDelayed;
      if (queueDelayed > 0) {
        delayedQueues += 1;
      }
      scheduled += queueScheduled;
      if (queueScheduled > 0) {
        scheduledQueues += 1;
      }

      if (condition === "failing") {
        isAnyQueueFailing = true;
      }

      if (condition === "healthy") {
        healthyQueues += 1;
      } else {
        attentionQueues += 1;
      }
    }

    return {
      waiting,
      active,
      activeQueues,
      failed,
      delayed,
      delayedQueues,
      scheduled,
      scheduledQueues,
      healthyQueues,
      attentionQueues,
      isAnyQueueFailing,
    };
  }, [queues]);

  // Sort problems first (the worst condition, highest failed, then highest delayed), then filter.
  const visibleQueues: Array<JSONObject> = useMemo((): Array<JSONObject> => {
    const trimmedSearch: string = queueSearch.trim().toLowerCase();

    const indexed: Array<{
      queue: JSONObject;
      delayed: number;
      originalIndex: number;
    }> = queues.map((queue: unknown, originalIndex: number) => {
      const queueObject: JSONObject = queue as JSONObject;
      const resolved: ResolvedQueueDelayedAndScheduled =
        resolveQueueDelayedAndScheduled(queueObject);

      return {
        queue: queueObject,
        delayed: resolved.delayed ?? 0,
        originalIndex,
      };
    });

    indexed.sort(
      (
        a: { queue: JSONObject; delayed: number; originalIndex: number },
        b: { queue: JSONObject; delayed: number; originalIndex: number },
      ): number => {
        const aRank: number = QUEUE_CONDITION_RANK[getQueueCondition(a.queue)];
        const bRank: number = QUEUE_CONDITION_RANK[getQueueCondition(b.queue)];
        if (aRank !== bRank) {
          return bRank - aRank;
        }

        const aFailed: number = toCount(a.queue["failed"]);
        const bFailed: number = toCount(b.queue["failed"]);
        if (aFailed !== bFailed) {
          return bFailed - aFailed;
        }

        if (a.delayed !== b.delayed) {
          return b.delayed - a.delayed;
        }

        return a.originalIndex - b.originalIndex;
      },
    );

    return indexed
      .filter((entry: { queue: JSONObject; delayed: number }): boolean => {
        const queueObject: JSONObject = entry.queue;
        const needsAttention: boolean =
          getQueueCondition(queueObject) !== "healthy";

        if (filterMode === "attention" && !needsAttention) {
          return false;
        }

        if (
          filterMode === "delayed" &&
          (Boolean(queueObject["error"]) || entry.delayed <= 0)
        ) {
          return false;
        }

        if (trimmedSearch) {
          const name: string = String(queueObject["name"] || "").toLowerCase();
          return name.includes(trimmedSearch);
        }

        return true;
      })
      .map((entry: { queue: JSONObject }): JSONObject => {
        return entry.queue;
      });
  }, [queues, filterMode, queueSearch]);

  const renderSummaryTile: (
    label: string,
    value: number,
    tone: SummaryTileTone,
    options?: {
      info?: MetricInfo | undefined;
      subtitle?: string | undefined;
      className?: string | undefined;
    },
  ) => ReactElement = (
    label: string,
    value: number,
    tone: SummaryTileTone,
    options?: {
      info?: MetricInfo | undefined;
      subtitle?: string | undefined;
      className?: string | undefined;
    },
  ): ReactElement => {
    const isDanger: boolean = tone === "danger" && value > 0;
    const isWarning: boolean = tone === "warning" && value > 0;

    const tileClass: string = isDanger
      ? "border-red-200 bg-red-50/75 dark:border-red-900/70 dark:bg-red-950/30"
      : isWarning
        ? "border-amber-200 bg-amber-50/70 dark:border-amber-800/70 dark:bg-amber-950/25"
        : "border-gray-200 bg-white dark:border-slate-700 dark:bg-slate-800/60";

    const valueClass: string = isDanger
      ? "text-red-600 dark:text-red-400"
      : isWarning
        ? "text-amber-700 dark:text-amber-300"
        : "text-gray-900 dark:text-slate-50";

    return (
      <div
        className={`flex flex-col rounded-lg border p-3.5 transition-colors ${tileClass} ${options?.className || ""}`}
      >
        <div className="flex items-center text-xs font-medium uppercase tracking-wide text-gray-500 dark:text-slate-400">
          <span>{translator.translateText(label)}</span>
          {options?.info ? <MetricInfoTip info={options.info} /> : <></>}
        </div>
        <div
          className={`mt-1 text-2xl font-semibold tabular-nums ${valueClass}`}
        >
          {translator.formatNumber(value)}
        </div>
        {options?.subtitle ? (
          <div className="mt-1 text-xs text-gray-500 dark:text-slate-400">
            {options.subtitle}
          </div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderQueueStatus: (queueObject: JSONObject) => ReactElement = (
    queueObject: JSONObject,
  ): ReactElement => {
    const condition: QueueCondition = getQueueCondition(queueObject);

    if (condition === "unavailable") {
      return (
        <Pill
          text={translationKey("Unavailable")}
          tone={PillTone.Danger}
          size={PillSize.Small}
        />
      );
    }

    if (condition === "noWorkers") {
      return (
        <Pill
          text={translationKey("No workers")}
          tone={PillTone.Danger}
          size={PillSize.Small}
        />
      );
    }

    if (condition === "overdue") {
      return (
        <Pill
          text={translator.translatePlural(
            { one: "{{count}} job overdue", other: "{{count}} jobs overdue" },
            toCount(queueObject["overdue"]),
          )}
          isUserContent={true}
          tone={PillTone.Danger}
          size={PillSize.Small}
        />
      );
    }

    const failed: number = toCount(queueObject["failed"]);
    const recentFailures: InstallationHealthQueueFailures | null =
      QueueJobFailuresHealthUtil.toQueueFailures(queueObject["recentFailures"]);

    if (condition === "failing") {
      return (
        <Pill
          text={translator.translatePlural(
            { one: "{{count}} failing", other: "{{count}} failing" },
            recentFailures ? recentFailures.lastFifteenMinutes : failed,
          )}
          isUserContent={true}
          tone={PillTone.Danger}
          size={PillSize.Small}
        />
      );
    }

    if (condition === "failedLastHour" && recentFailures) {
      return (
        <Pill
          text={translator.translatePlural(
            {
              one: "{{count}} failed in the last hour",
              other: "{{count}} failed in the last hour",
            },
            recentFailures.lastHour,
          )}
          isUserContent={true}
          tone={PillTone.Warning}
          size={PillSize.Small}
        />
      );
    }

    return (
      <Pill
        text={translationKey("Healthy")}
        tone={PillTone.Success}
        isPulsing={toCount(queueObject["active"]) > 0}
        size={PillSize.Small}
      />
    );
  };

  /*
   * How many workers take the queue's jobs, and the release each runs, so
   * a rollout stuck halfway shows two (#12927). Unknown where Valkey would
   * not say (CLIENT LIST refused): never read as none.
   */
  const renderWorkers: (queueObject: JSONObject) => ReactElement = (
    queueObject: JSONObject,
  ): ReactElement => {
    const workers: number | null = toNumberOrNull(queueObject["workers"]);

    if (workers === null) {
      return (
        <span className="italic text-gray-500 dark:text-slate-400">
          {translator.translateText("Unknown")}
        </span>
      );
    }

    const releases: JSONArray = Array.isArray(queueObject["workerReleases"])
      ? (queueObject["workerReleases"] as JSONArray)
      : [];

    return (
      <>
        <div
          className={
            workers === 0
              ? "font-semibold text-red-600 dark:text-red-400"
              : "text-gray-700 dark:text-slate-300"
          }
        >
          {translator.formatNumber(workers)}
        </div>
        {releases.map((entry: unknown, index: number): ReactElement => {
          const releaseObject: JSONObject = (entry || {}) as JSONObject;
          const release: string = String(releaseObject["release"] || "");

          return (
            <div
              key={index}
              className="text-xs text-gray-500 dark:text-slate-400"
            >
              {translator.translatePlural(
                {
                  one: "{{count}} on {{release}}",
                  other: "{{count}} on {{release}}",
                },
                toCount(releaseObject["workers"]),
                {
                  release:
                    release ||
                    (translator.translateText("an unnamed release") as string),
                },
              )}
            </div>
          );
        })}
      </>
    );
  };

  const activeTabClass: string =
    "rounded-md border border-indigo-600 bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white dark:border-indigo-500 dark:bg-indigo-500 dark:text-white";
  const inactiveTabClass: string =
    "rounded-md border border-gray-200 bg-white px-3 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700";

  return (
    <Card
      title="Background queues"
      description="Job backlog and failures across the queue workers. A growing backlog, or 10 or more failed jobs in a queue in the last 15 minutes, means workers are unhealthy — drill into a queue to read its failed job logs."
      buttons={[
        {
          title: "Refresh",
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.NORMAL,
          buttonSize: ButtonSize.Small,
          isLoading: props.isRefreshing,
          onClick: () => {
            props.onRefresh();
          },
        },
      ]}
    >
      <div>
        {/* Cross-queue summary */}
        <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
          {renderSummaryTile(
            translationKey("Waiting"),
            summary.waiting,
            "neutral",
            {
              subtitle:
                queues.length > 0
                  ? translator.translateTemplate(
                      "{{healthy}}/{{count}} queues healthy",
                      {
                        healthy: translator.formatNumber(summary.healthyQueues),
                        count: translator.formatNumber(queues.length),
                      },
                    )
                  : undefined,
            },
          )}
          {renderSummaryTile(
            translationKey("Active"),
            summary.active,
            "neutral",
            {
              subtitle:
                summary.activeQueues > 0
                  ? translator.translatePlural(
                      {
                        one: "Across {{count}} active queue",
                        other: "Across {{count}} active queues",
                      },
                      summary.activeQueues,
                    )
                  : (translator.translateText("No jobs running") as string),
            },
          )}
          {renderSummaryTile(
            translationKey("Delayed"),
            summary.delayed,
            "warning",
            {
              info: DELAYED_METRIC_INFO,
              subtitle:
                summary.delayedQueues > 0
                  ? translator.translatePlural(
                      {
                        one: "Retries & deferred in {{count}} queue",
                        other: "Retries & deferred in {{count}} queues",
                      },
                      summary.delayedQueues,
                    )
                  : (translator.translateText(
                      "No retries or deferred jobs",
                    ) as string),
            },
          )}
          {renderSummaryTile(
            translationKey("Scheduled"),
            summary.scheduled,
            "neutral",
            {
              info: SCHEDULED_METRIC_INFO,
              subtitle:
                summary.scheduledQueues > 0
                  ? translator.translatePlural(
                      {
                        one: "Cron schedules in {{count}} queue",
                        other: "Cron schedules in {{count}} queues",
                      },
                      summary.scheduledQueues,
                    )
                  : (translator.translateText(
                      "No recurring schedules",
                    ) as string),
            },
          )}
          {renderSummaryTile(
            translationKey("Failed"),
            summary.failed,
            // Red while a queue is failing now, not for the failed jobs it keeps (#12932).
            summary.isAnyQueueFailing ? "danger" : "neutral",
            {
              className: "col-span-2 lg:col-span-1",
              subtitle:
                summary.attentionQueues > 0
                  ? translator.translatePlural(
                      {
                        one: "{{count}} queue needs attention",
                        other: "{{count}} queues need attention",
                      },
                      summary.attentionQueues,
                    )
                  : (translator.translateText("No failing queues") as string),
            },
          )}
        </div>

        {/* Filter & search toolbar */}
        {queues.length > 0 ? (
          <div className="mt-5 flex flex-col gap-2.5 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                aria-pressed={filterMode === "all"}
                className={
                  filterMode === "all" ? activeTabClass : inactiveTabClass
                }
                onClick={() => {
                  setFilterMode("all");
                }}
              >
                {translator.translateTemplate("All queues ({{count}})", {
                  count: translator.formatNumber(queues.length),
                })}
              </button>
              <button
                type="button"
                aria-pressed={filterMode === "attention"}
                className={
                  filterMode === "attention" ? activeTabClass : inactiveTabClass
                }
                onClick={() => {
                  setFilterMode("attention");
                }}
              >
                {translator.translateTemplate("Needs attention ({{count}})", {
                  count: translator.formatNumber(summary.attentionQueues),
                })}
              </button>
              {summary.delayedQueues > 0 || filterMode === "delayed" ? (
                <button
                  type="button"
                  aria-pressed={filterMode === "delayed"}
                  className={
                    filterMode === "delayed" ? activeTabClass : inactiveTabClass
                  }
                  onClick={() => {
                    setFilterMode("delayed");
                  }}
                >
                  {translator.translateTemplate("Delayed ({{count}})", {
                    count: translator.formatNumber(summary.delayedQueues),
                  })}
                </button>
              ) : (
                <></>
              )}
            </div>

            <div className="relative w-full sm:w-64">
              <span
                aria-hidden="true"
                className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-2.5 text-gray-400 dark:text-slate-500"
              >
                <Icon
                  icon={IconProp.Search}
                  size={SizeProp.Small}
                  className="h-3.5 w-3.5"
                />
              </span>
              <input
                type="search"
                value={queueSearch}
                onChange={(
                  event: React.ChangeEvent<HTMLInputElement>,
                ): void => {
                  setQueueSearch(event.target.value);
                }}
                placeholder={translator.translateText(
                  "Filter queues by name...",
                )}
                aria-label={translator.translateText(
                  "Filter queues by name...",
                )}
                className="w-full rounded-md border border-gray-200 bg-white py-1.5 pe-3 ps-8 text-xs text-gray-800 placeholder-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100 dark:placeholder-slate-400"
              />
            </div>
          </div>
        ) : (
          <></>
        )}

        {isCompactViewport ? (
          /* Mobile per-queue cards (avoids horizontal clipping on narrow screens) */
          <div className="mt-4 space-y-2.5">
            {visibleQueues.length === 0 ? (
              <div className="rounded-lg border border-dashed border-gray-200 py-8 text-center text-sm text-gray-500 dark:border-slate-700 dark:text-slate-400">
                <div>
                  {translator.translateText("No queues match your filter.")}
                </div>
                <div className="mt-3">
                  <Button
                    title="Reset filters"
                    buttonStyle={ButtonStyleType.OUTLINE}
                    buttonSize={ButtonSize.Small}
                    onClick={() => {
                      setFilterMode("all");
                      setQueueSearch("");
                    }}
                  />
                </div>
              </div>
            ) : (
              visibleQueues.map(
                (queueObject: JSONObject, index: number): ReactElement => {
                  const queueName: string = String(queueObject["name"]);
                  const waiting: number = toCount(queueObject["waiting"]);
                  const active: number = toCount(queueObject["active"]);
                  const failed: number = toCount(queueObject["failed"]);
                  const condition: QueueCondition =
                    getQueueCondition(queueObject);
                  const resolved: ResolvedQueueDelayedAndScheduled =
                    resolveQueueDelayedAndScheduled(queueObject);
                  const delayed: number = resolved.delayed ?? 0;
                  const scheduled: number = resolved.scheduled ?? 0;

                  // Red for a queue in trouble now only, not for old failed jobs it keeps (#12932).
                  const mobileCardClass: string = isQueueInTrouble(condition)
                    ? "border-red-200 bg-red-50/40 dark:border-red-900/60 dark:bg-red-950/20"
                    : delayed > 0
                      ? "border-amber-200 bg-amber-50/30 dark:border-amber-800/60 dark:bg-amber-950/15"
                      : "border-gray-200 bg-white dark:border-slate-700 dark:bg-slate-800/50";

                  return (
                    <div
                      key={queueName || index}
                      className={`rounded-lg border p-3.5 ${mobileCardClass}`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span
                          className="truncate text-sm font-semibold text-gray-900 dark:text-slate-100"
                          title={queueName}
                        >
                          {queueName}
                        </span>
                        {renderQueueStatus(queueObject)}
                      </div>

                      {queueObject["error"] ? (
                        <div className="mt-2 text-xs italic text-gray-500 dark:text-slate-400">
                          {translator.translateText(
                            "Stats unavailable — could not reach the queue.",
                          )}
                        </div>
                      ) : (
                        <>
                          <div className="mt-3 grid grid-cols-2 gap-x-4 gap-y-2.5 text-xs">
                            <div className="col-span-2">
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Workers")}
                              </div>
                              <div className="font-medium tabular-nums">
                                {renderWorkers(queueObject)}
                              </div>
                            </div>
                            <div>
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Waiting")}
                              </div>
                              <div
                                className={`tabular-nums ${
                                  waiting > 0
                                    ? "font-medium text-gray-900 dark:text-slate-100"
                                    : "text-gray-500 dark:text-slate-400"
                                }`}
                              >
                                {getValueOrQuietDash(
                                  countLabel(
                                    queueObject["waiting"],
                                    translator,
                                  ),
                                  { isSmall: true },
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Active")}
                              </div>
                              <div
                                className={`tabular-nums ${
                                  active > 0
                                    ? "font-medium text-indigo-700 dark:text-indigo-300"
                                    : "text-gray-500 dark:text-slate-400"
                                }`}
                              >
                                {getValueOrQuietDash(
                                  countLabel(queueObject["active"], translator),
                                  { isSmall: true },
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Delayed")}
                              </div>
                              <div
                                className={`tabular-nums ${
                                  delayed > 0
                                    ? "font-semibold text-amber-700 dark:text-amber-300"
                                    : "text-gray-500 dark:text-slate-400"
                                }`}
                              >
                                {getValueOrQuietDash(
                                  countLabel(resolved.delayed, translator),
                                  { isSmall: true },
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Scheduled")}
                              </div>
                              <div
                                className={`tabular-nums ${
                                  scheduled > 0
                                    ? "font-medium text-gray-700 dark:text-slate-200"
                                    : "text-gray-500 dark:text-slate-400"
                                }`}
                              >
                                {getValueOrQuietDash(
                                  countLabel(resolved.scheduled, translator),
                                  { isSmall: true },
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Failed")}
                              </div>
                              <div
                                className={`tabular-nums ${
                                  condition === "failing"
                                    ? "font-semibold text-red-600 dark:text-red-400"
                                    : failed > 0
                                      ? "font-medium text-gray-900 dark:text-slate-100"
                                      : "text-gray-500 dark:text-slate-400"
                                }`}
                              >
                                {getValueOrQuietDash(
                                  countLabel(queueObject["failed"], translator),
                                  { isSmall: true },
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="text-gray-500 dark:text-slate-400">
                                {translator.translateText("Completed")}
                              </div>
                              <div className="tabular-nums text-gray-600 dark:text-slate-400">
                                {getValueOrQuietDash(
                                  countLabel(
                                    queueObject["completed"],
                                    translator,
                                  ),
                                  { isSmall: true },
                                )}
                              </div>
                            </div>
                          </div>

                          {failed > 0 ? (
                            <div
                              className={`mt-3 border-t pt-2.5 ${
                                isQueueInTrouble(condition)
                                  ? "border-red-200/60 dark:border-red-900/50"
                                  : "border-gray-200 dark:border-slate-700"
                              }`}
                            >
                              <Button
                                title="View failures"
                                icon={IconProp.Eye}
                                buttonStyle={
                                  condition === "failing"
                                    ? ButtonStyleType.DANGER_OUTLINE
                                    : ButtonStyleType.OUTLINE
                                }
                                buttonSize={ButtonSize.Small}
                                onClick={() => {
                                  setSelectedQueue(queueName);
                                }}
                              />
                            </div>
                          ) : (
                            <></>
                          )}
                        </>
                      )}
                    </div>
                  );
                },
              )
            )}
          </div>
        ) : (
          /* Desktop per-queue breakdown */
          <div className="mt-4 overflow-x-auto rounded-lg border border-gray-200 dark:border-slate-700">
            {queueColumns.styles}
            <table
              className={`${queueColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-sm dark:divide-slate-700`}
              {...queueColumns.tableAttributes}
            >
              <thead>
                <tr className="bg-gray-50/80 text-xs uppercase tracking-wide text-gray-500 dark:bg-slate-800/70 dark:text-slate-400">
                  <ResizableHeaderCell
                    className="py-2.5 pe-3 ps-4 text-start font-medium"
                    resize={queueColumns.getResize(
                      "queue",
                      translator.translateText("Queue") as string,
                      ColumnWidthKind.Name,
                    )}
                  >
                    <span>{translator.translateText("Queue")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-start font-medium"
                    resize={queueColumns.getResize(
                      "status",
                      translator.translateText("Status") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{translator.translateText("Status")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-start font-medium"
                    resize={queueColumns.getResize(
                      "workers",
                      translator.translateText("Workers") as string,
                      ColumnWidthKind.Text,
                    )}
                  >
                    <span>{translator.translateText("Workers")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-end font-medium tabular-nums"
                    resize={queueColumns.getResize(
                      "waiting",
                      translator.translateText("Waiting") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{translator.translateText("Waiting")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-end font-medium tabular-nums"
                    resize={queueColumns.getResize(
                      "active",
                      translator.translateText("Active") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{translator.translateText("Active")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-end font-medium tabular-nums"
                    resize={queueColumns.getResize(
                      "delayed",
                      translator.translateText("Delayed") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span className="inline-flex items-center justify-end whitespace-nowrap">
                      {translator.translateText("Delayed")}
                      <MetricInfoTip info={DELAYED_METRIC_INFO} />
                    </span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-end font-medium tabular-nums"
                    resize={queueColumns.getResize(
                      "scheduled",
                      translator.translateText("Scheduled") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span className="inline-flex items-center justify-end whitespace-nowrap">
                      {translator.translateText("Scheduled")}
                      <MetricInfoTip info={SCHEDULED_METRIC_INFO} />
                    </span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-end font-medium tabular-nums"
                    resize={queueColumns.getResize(
                      "failed",
                      translator.translateText("Failed") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{translator.translateText("Failed")}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="px-3 py-2.5 text-end font-medium tabular-nums"
                    resize={queueColumns.getResize(
                      "completed",
                      translator.translateText("Completed") as string,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{translator.translateText("Completed")}</span>
                  </ResizableHeaderCell>
                  <th className="py-2.5 pe-4 ps-3 font-medium" />
                </tr>
              </thead>
              <tbody className="divide-y divide-gray-100 bg-white dark:divide-slate-800 dark:bg-slate-900/40">
                {visibleQueues.length === 0 ? (
                  <tr>
                    <td
                      colSpan={10}
                      className="py-8 text-center text-sm text-gray-500 dark:text-slate-400"
                    >
                      <div>
                        {translator.translateText(
                          "No queues match your filter.",
                        )}
                      </div>
                      <div className="mt-3">
                        <Button
                          title="Reset filters"
                          buttonStyle={ButtonStyleType.OUTLINE}
                          buttonSize={ButtonSize.Small}
                          onClick={() => {
                            setFilterMode("all");
                            setQueueSearch("");
                          }}
                        />
                      </div>
                    </td>
                  </tr>
                ) : (
                  visibleQueues.map(
                    (queueObject: JSONObject, index: number): ReactElement => {
                      const queueName: string = String(queueObject["name"]);

                      if (queueObject["error"]) {
                        return (
                          <tr
                            key={queueName || index}
                            className="bg-red-50/40 dark:bg-red-950/20"
                          >
                            <td className="py-3 pe-3 ps-4 font-medium text-gray-900 dark:text-slate-100">
                              {queueName}
                            </td>
                            <td className="px-3 py-3">
                              {renderQueueStatus(queueObject)}
                            </td>
                            <td className="px-3 py-3 tabular-nums">
                              {renderWorkers(queueObject)}
                            </td>
                            <td
                              className="px-3 py-3 italic text-gray-500 dark:text-slate-400"
                              colSpan={7}
                            >
                              {translator.translateText(
                                "Stats unavailable — could not reach the queue.",
                              )}
                            </td>
                          </tr>
                        );
                      }

                      const waiting: number = toCount(queueObject["waiting"]);
                      const active: number = toCount(queueObject["active"]);
                      const failed: number = toCount(queueObject["failed"]);
                      const condition: QueueCondition =
                        getQueueCondition(queueObject);
                      const resolved: ResolvedQueueDelayedAndScheduled =
                        resolveQueueDelayedAndScheduled(queueObject);
                      const delayed: number = resolved.delayed ?? 0;
                      const scheduled: number = resolved.scheduled ?? 0;

                      // Red for a queue in trouble now only, not for old failed jobs it keeps (#12932).
                      const rowClass: string = isQueueInTrouble(condition)
                        ? "bg-red-50/35 hover:bg-red-50/65 dark:bg-red-950/15 dark:hover:bg-red-950/30"
                        : delayed > 0
                          ? "bg-amber-50/25 hover:bg-amber-50/55 dark:bg-amber-950/10 dark:hover:bg-amber-950/20"
                          : "hover:bg-gray-50 dark:hover:bg-slate-800/50";

                      return (
                        <tr key={queueName || index} className={rowClass}>
                          <td className="py-3 pe-3 ps-4 font-medium text-gray-900 dark:text-slate-100">
                            {queueName}
                          </td>
                          <td className="whitespace-nowrap px-3 py-3">
                            {renderQueueStatus(queueObject)}
                          </td>
                          <td className="px-3 py-3 tabular-nums">
                            {renderWorkers(queueObject)}
                          </td>
                          <td
                            className={`whitespace-nowrap px-3 py-3 text-end tabular-nums ${
                              waiting > 0
                                ? "font-medium text-gray-900 dark:text-slate-100"
                                : "text-gray-500 dark:text-slate-400"
                            }`}
                          >
                            {getValueOrQuietDash(
                              countLabel(queueObject["waiting"], translator),
                            )}
                          </td>
                          <td
                            className={`whitespace-nowrap px-3 py-3 text-end tabular-nums ${
                              active > 0
                                ? "font-medium text-indigo-700 dark:text-indigo-300"
                                : "text-gray-500 dark:text-slate-400"
                            }`}
                          >
                            {getValueOrQuietDash(
                              countLabel(queueObject["active"], translator),
                            )}
                          </td>
                          <td
                            className={`whitespace-nowrap px-3 py-3 text-end tabular-nums ${
                              delayed > 0
                                ? "font-semibold text-amber-700 dark:text-amber-300"
                                : "text-gray-500 dark:text-slate-400"
                            }`}
                          >
                            {getValueOrQuietDash(
                              countLabel(resolved.delayed, translator),
                            )}
                          </td>
                          <td
                            className={`whitespace-nowrap px-3 py-3 text-end tabular-nums ${
                              scheduled > 0
                                ? "font-medium text-gray-700 dark:text-slate-200"
                                : "text-gray-500 dark:text-slate-400"
                            }`}
                          >
                            {getValueOrQuietDash(
                              countLabel(resolved.scheduled, translator),
                            )}
                          </td>
                          <td className="whitespace-nowrap px-3 py-3 text-end tabular-nums">
                            {failed > 0 ? (
                              <button
                                type="button"
                                aria-label={translator.translatePlural(
                                  {
                                    one: "Inspect {{count}} failed job in {{queue}}",
                                    other:
                                      "Inspect {{count}} failed jobs in {{queue}}",
                                  },
                                  failed,
                                  { queue: queueName },
                                )}
                                className={
                                  condition === "failing"
                                    ? "font-semibold text-red-600 underline decoration-red-300 underline-offset-2 hover:text-red-700 dark:text-red-400 dark:decoration-red-700 dark:hover:text-red-300"
                                    : "text-gray-700 underline decoration-gray-300 underline-offset-2 hover:text-gray-900 dark:text-slate-300 dark:decoration-slate-600 dark:hover:text-slate-100"
                                }
                                onClick={() => {
                                  setSelectedQueue(queueName);
                                }}
                              >
                                {translator.formatNumber(failed)}
                              </button>
                            ) : (
                              <span className="text-gray-500 dark:text-slate-400">
                                {getValueOrQuietDash(
                                  countLabel(queueObject["failed"], translator),
                                )}
                              </span>
                            )}
                          </td>
                          <td className="whitespace-nowrap px-3 py-3 text-end tabular-nums text-gray-600 dark:text-slate-400">
                            {getValueOrQuietDash(
                              countLabel(queueObject["completed"], translator),
                            )}
                          </td>
                          <td className="whitespace-nowrap py-3 pe-4 ps-3 text-end">
                            {failed > 0 ? (
                              <Button
                                title="View failures"
                                icon={IconProp.Eye}
                                buttonStyle={
                                  condition === "failing"
                                    ? ButtonStyleType.DANGER_OUTLINE
                                    : ButtonStyleType.OUTLINE
                                }
                                buttonSize={ButtonSize.Small}
                                onClick={() => {
                                  setSelectedQueue(queueName);
                                }}
                              />
                            ) : (
                              <></>
                            )}
                          </td>
                        </tr>
                      );
                    },
                  )
                )}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {selectedQueue ? (
        <QueueFailedJobsModal
          queueName={selectedQueue}
          onClose={() => {
            setSelectedQueue(null);
          }}
        />
      ) : (
        <></>
      )}
    </Card>
  );
};

export default BackgroundQueues;
