import URL from "Common/Types/API/URL";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { Green, Red, Yellow } from "Common/Types/BrandColors";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import QueueJobFailuresHealthUtil, {
  InstallationHealthQueueFailures,
} from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import HealthLicenseRequired, {
  HealthRequestError,
  toHealthRequestError,
} from "./HealthLicenseRequired";
import { MetricInfo, MetricInfoTip } from "./HealthMetricTooltip";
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
  useState,
} from "react";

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

const countLabel: (value: unknown) => string = (value: unknown): string => {
  const parsed: number | null = toNumberOrNull(value);
  return parsed === null ? EMPTY_VALUE_MARK : parsed.toLocaleString();
};

/*
 * Pretty-print a failed job's finish time, on the clock the admin chose in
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

/*
 * Modal that lazily loads the most-recent failed jobs for a single queue and
 * shows, per job, the full debugging picture: failure reason, stack trace,
 * metadata (timings, attempts, priority, worker), and the collapsible job body,
 * options, return value and per-job logs. The body/options can contain customer
 * data (credentials are scrubbed server-side), so they are collapsed by default
 * with a warning. This is the "more information" an operator needs to act on a
 * failed count without dropping into the Bull Board inspector.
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

  // A labelled, collapsible code/log block for one job section.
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
          className="flex items-center gap-1 text-xs font-medium text-indigo-600 hover:text-indigo-700"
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
              <div className="mt-1 text-xs text-amber-600">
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

  const renderMetaChips: (jobObject: JSONObject) => ReactElement = (
    jobObject: JSONObject,
  ): ReactElement => {
    const fields: Array<{ label: string; value: string }> = [];

    const pushIf: (
      label: string,
      value: unknown,
      formatted?: string,
    ) => void = (label: string, value: unknown, formatted?: string): void => {
      if (value !== null && value !== undefined && value !== "") {
        fields.push({ label, value: formatted ?? String(value) });
      }
    };

    pushIf(
      translationKey("Created"),
      jobObject["createdAt"],
      formatTimestamp(jobObject["createdAt"]),
    );
    pushIf(
      translationKey("Processed"),
      jobObject["processedAt"],
      formatTimestamp(jobObject["processedAt"]),
    );
    pushIf(
      translationKey("Finished"),
      jobObject["finishedAt"],
      formatTimestamp(jobObject["finishedAt"]),
    );
    pushIf(translationKey("Attempts started"), jobObject["attemptsStarted"]);
    pushIf(translationKey("Stalled count"), jobObject["stalledCounter"]);
    pushIf(translationKey("Priority"), jobObject["priority"]);
    pushIf(translationKey("Delay (ms)"), jobObject["delayMs"]);
    pushIf(translationKey("Worker"), jobObject["processedBy"]);
    pushIf(translationKey("Queue"), jobObject["queueQualifiedName"]);
    pushIf(translationKey("Repeat key"), jobObject["repeatJobKey"]);
    pushIf(translationKey("Dedup id"), jobObject["deduplicationId"]);
    pushIf(translationKey("Parent"), jobObject["parentKey"]);

    if (fields.length === 0) {
      return <></>;
    }

    return (
      <div className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 sm:grid-cols-3">
        {fields.map(
          (
            field: { label: string; value: string },
            i: number,
          ): ReactElement => {
            return (
              <div key={i} className="text-xs">
                <span className="text-gray-500">
                  {translator.translateTemplate(LABEL_WITH_COLON, {
                    label: translatableTerm(field.label),
                  })}{" "}
                </span>
                <span className="font-medium text-gray-700">{field.value}</span>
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

    if (failedJobs.length === 0) {
      return (
        <div className="flex flex-col items-center justify-center py-10 text-center">
          <Icon
            icon={IconProp.CheckCircle}
            size={SizeProp.Large}
            className="h-10 w-10 text-green-500"
          />
          <div className="mt-3 text-sm font-medium text-gray-800">
            {translator.translateText("No failed jobs")}
          </div>
          <div className="mt-1 text-sm text-gray-500">
            {translator.translateText("This queue has no recent failures.")}
          </div>
        </div>
      );
    }

    return (
      <div className="max-h-[60vh] space-y-3 overflow-y-auto pr-1">
        <div className="text-xs text-gray-500">
          {translator.translatePlural(
            {
              one: "Showing the {{count}} most recent failed job with full detail.",
              other:
                "Showing the {{count}} most recent failed jobs with full detail.",
            },
            failedJobs.length,
          )}
        </div>
        {failedJobs.map((job: unknown, index: number): ReactElement => {
          const jobObject: JSONObject = job as JSONObject;
          const dataKeys: JSONArray = (jobObject["dataKeys"] ||
            []) as JSONArray;
          const stackTrace: string = String(jobObject["stackTrace"] || "");
          const logs: JSONArray = (jobObject["logs"] || []) as JSONArray;

          return (
            <div
              key={index}
              className="rounded-lg border border-gray-200 bg-white p-3"
            >
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                  <div className="text-sm font-semibold text-gray-900">
                    {String(jobObject["name"] || "unknown")}
                  </div>
                  <div className="mt-0.5 font-mono text-xs text-gray-500">
                    #{String(jobObject["id"] || "unknown")}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <span className="rounded-full bg-gray-100 px-2 py-0.5 text-xs font-medium text-gray-600">
                    {translator.translatePlural(
                      { one: "{{count}} attempt", other: "{{count}} attempts" },
                      toCount(jobObject["attemptsMade"]),
                    )}
                  </span>
                  <span className="text-xs text-gray-500">
                    {getValueOrQuietDash(
                      formatTimestamp(jobObject["finishedAt"]),
                      { isSmall: true },
                    )}
                  </span>
                </div>
              </div>

              <div className="mt-2 rounded-md bg-red-50 px-3 py-2 text-sm text-red-700">
                {String(jobObject["failedReason"] || "") ||
                  translator.translateText("No reason provided")}
              </div>

              {renderMetaChips(jobObject)}

              {dataKeys.length > 0 ? (
                <div className="mt-2 text-xs text-gray-500">
                  <span className="font-medium text-gray-600">
                    {translator.translateText("Payload keys:")}{" "}
                  </span>
                  <span className="font-mono">
                    {dataKeys
                      .map((key: unknown): string => {
                        return String(key);
                      })
                      .join(", ")}
                  </span>
                </div>
              ) : (
                <></>
              )}

              {stackTrace
                ? renderCollapsible(
                    `${index}:stack`,
                    translationKey("stack trace"),
                    <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-gray-900 p-3 text-xs leading-relaxed text-gray-100">
                      {stackTrace}
                    </pre>,
                    false,
                  )
                : null}

              {renderCollapsible(
                `${index}:body`,
                translationKey("job body"),
                <pre className="mt-2 max-h-72 overflow-auto rounded-md bg-gray-900 p-3 text-xs leading-relaxed text-gray-100">
                  {formatJson(jobObject["data"])}
                </pre>,
                true,
              )}

              {hasValue(jobObject["options"])
                ? renderCollapsible(
                    `${index}:options`,
                    translationKey("options"),
                    <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-gray-900 p-3 text-xs leading-relaxed text-gray-100">
                      {formatJson(jobObject["options"])}
                    </pre>,
                    true,
                  )
                : null}

              {hasValue(jobObject["returnValue"])
                ? renderCollapsible(
                    `${index}:return`,
                    translationKey("return value"),
                    <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-gray-900 p-3 text-xs leading-relaxed text-gray-100">
                      {formatJson(jobObject["returnValue"])}
                    </pre>,
                    true,
                  )
                : null}

              {logs.length > 0
                ? renderCollapsible(
                    `${index}:logs`,
                    translator.translateTemplate("job logs ({{count}})", {
                      count: translator.formatNumber(logs.length),
                    }),
                    <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-gray-900 p-3 text-xs leading-relaxed text-gray-100">
                      {logs
                        .map((line: unknown): string => {
                          return String(line);
                        })
                        .join("\n")}
                    </pre>,
                    false,
                  )
                : null}
            </div>
          );
        })}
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
 * summary, a per-queue breakdown with a health indicator, and a drill-in to the
 * recent failed jobs for any queue that is reporting failures.
 */
export interface ComponentProps {
  queues: JSONArray;
  isRefreshing: boolean;
  onRefresh: () => void;
}

const DELAYED_METRIC_INFO: MetricInfo = {
  title: translationKey("Delayed"),
  body: translationKey(
    "Jobs waiting for a future run time, including scheduled repeatable cron jobs and delayed retries. A count matching your scheduled repeatable jobs is normal.",
  ),
};

const BackgroundQueues: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [selectedQueue, setSelectedQueue] = useState<string | null>(null);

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
      { id: "completed", cellNumber: 6 },
      { id: "failed", cellNumber: 7 },
      { id: "delayed", cellNumber: 8 },
      { id: "total", cellNumber: 9 },
    ],
  });

  const queues: JSONArray = props.queues;

  // Cross-queue roll-ups for the summary tiles (errored queues contribute 0).
  const totals: {
    waiting: number;
    active: number;
    failed: number;
    delayed: number;
    repeatable: number;
  } = queues.reduce(
    (
      acc: {
        waiting: number;
        active: number;
        failed: number;
        delayed: number;
        repeatable: number;
      },
      queue: unknown,
    ): {
      waiting: number;
      active: number;
      failed: number;
      delayed: number;
      repeatable: number;
    } => {
      const queueObject: JSONObject = queue as JSONObject;

      if (queueObject["error"]) {
        return acc;
      }

      return {
        waiting: acc.waiting + toCount(queueObject["waiting"]),
        active: acc.active + toCount(queueObject["active"]),
        failed: acc.failed + toCount(queueObject["failed"]),
        delayed: acc.delayed + toCount(queueObject["delayed"]),
        repeatable: acc.repeatable + toCount(queueObject["repeatable"]),
      };
    },
    { waiting: 0, active: 0, failed: 0, delayed: 0, repeatable: 0 },
  );

  // The failed jobs kept are red only while a queue is failing now (#12932).
  const isAnyQueueFailing: boolean = queues.some((queue: unknown): boolean => {
    const queueObject: JSONObject = queue as JSONObject;

    return (
      !queueObject["error"] &&
      QueueJobFailuresHealthUtil.isQueueFailing({
        recentFailures: queueObject["recentFailures"],
        failedJobsKept: toCount(queueObject["failed"]),
      })
    );
  });

  const renderSummaryTile: (
    label: string,
    value: number,
    isAlert: boolean,
    options?: {
      info?: MetricInfo | undefined;
      subtitle?: string | undefined;
    },
  ) => ReactElement = (
    label: string,
    value: number,
    isAlert: boolean,
    options?: {
      info?: MetricInfo | undefined;
      subtitle?: string | undefined;
    },
  ): ReactElement => {
    return (
      <div
        className={`rounded-lg border p-3 ${
          isAlert && value > 0
            ? "border-red-200 bg-red-50"
            : "border-gray-200 bg-white"
        }`}
      >
        <div className="flex items-center text-xs font-medium uppercase tracking-wide text-gray-500">
          <span>{translator.translateText(label)}</span>
          {options?.info ? <MetricInfoTip info={options.info} /> : <></>}
        </div>
        <div
          className={`mt-1 text-2xl font-semibold tabular-nums ${
            isAlert && value > 0 ? "text-red-600" : "text-gray-900"
          }`}
        >
          {translator.formatNumber(value)}
        </div>
        {options?.subtitle ? (
          <div className="mt-1 text-xs text-gray-500">{options.subtitle}</div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const renderQueueStatus: (queueObject: JSONObject) => ReactElement = (
    queueObject: JSONObject,
  ): ReactElement => {
    if (queueObject["error"]) {
      return (
        <Statusbubble text="Unavailable" color={Red} shouldAnimate={false} />
      );
    }

    /*
     * No server takes its jobs - nothing fails then - or its scheduled jobs
     * are overdue: a worker that stopped taking them (#12927).
     */
    if (toNumberOrNull(queueObject["workers"]) === 0) {
      return (
        <Statusbubble text="No workers" color={Red} shouldAnimate={false} />
      );
    }

    const overdue: number = toCount(queueObject["overdue"]);

    if (overdue > 0) {
      return (
        <Statusbubble
          text={translator.translatePlural(
            { one: "{{count}} job overdue", other: "{{count}} jobs overdue" },
            overdue,
          )}
          isUserContent={true}
          color={Red}
          shouldAnimate={false}
        />
      );
    }

    const failed: number = toCount(queueObject["failed"]);
    const recentFailures: InstallationHealthQueueFailures | null =
      QueueJobFailuresHealthUtil.toQueueFailures(queueObject["recentFailures"]);

    /*
     * Failing by its failures now - ten or more in the last 15 minutes,
     * counted by job name - not by the failed jobs it keeps, however old
     * (#12932). Where those could not be counted, by the jobs it keeps.
     */
    if (
      QueueJobFailuresHealthUtil.isQueueFailing({
        recentFailures: queueObject["recentFailures"],
        failedJobsKept: failed,
      })
    ) {
      return (
        <Statusbubble
          text={translator.translatePlural(
            { one: "{{count}} failing", other: "{{count}} failing" },
            recentFailures ? recentFailures.lastFifteenMinutes : failed,
          )}
          isUserContent={true}
          color={Red}
          shouldAnimate={false}
        />
      );
    }

    // Jobs failed in the last hour, too few to call it failing: worth a look.
    if (recentFailures && recentFailures.lastHour > 0) {
      return (
        <Statusbubble
          text={translator.translatePlural(
            {
              one: "{{count}} failed in the last hour",
              other: "{{count}} failed in the last hour",
            },
            recentFailures.lastHour,
          )}
          isUserContent={true}
          color={Yellow}
          shouldAnimate={false}
        />
      );
    }

    return <Statusbubble text="Healthy" color={Green} shouldAnimate={true} />;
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
        <span className="italic text-gray-500">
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
            workers === 0 ? "font-semibold text-red-600" : "text-gray-700"
          }
        >
          {translator.formatNumber(workers)}
        </div>
        {releases.map((entry: unknown, index: number): ReactElement => {
          const releaseObject: JSONObject = (entry || {}) as JSONObject;
          const release: string = String(releaseObject["release"] || "");

          return (
            <div key={index} className="text-xs text-gray-500">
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
        <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
          {renderSummaryTile(translationKey("Waiting"), totals.waiting, false)}
          {renderSummaryTile(translationKey("Active"), totals.active, false)}
          {renderSummaryTile(translationKey("Delayed"), totals.delayed, false, {
            info: DELAYED_METRIC_INFO,
            subtitle:
              totals.repeatable > 0
                ? translator.translatePlural(
                    {
                      one: "{{count}} scheduled repeatable job",
                      other: "{{count}} scheduled repeatable jobs",
                    },
                    totals.repeatable,
                  )
                : undefined,
          })}
          {renderSummaryTile(
            translationKey("Failed"),
            totals.failed,
            isAnyQueueFailing,
          )}
        </div>

        {/* Per-queue breakdown */}
        <div className="mt-5 overflow-x-auto">
          {queueColumns.styles}
          <table
            className={`${queueColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-sm`}
            {...queueColumns.tableAttributes}
          >
            <thead>
              <tr className="text-left text-xs uppercase text-gray-500">
                <ResizableHeaderCell
                  className="py-2 pr-4 font-medium"
                  resize={queueColumns.getResize(
                    "queue",
                    translator.translateText("Queue") as string,
                    ColumnWidthKind.Name,
                  )}
                >
                  <span>{translator.translateText("Queue")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium"
                  resize={queueColumns.getResize(
                    "status",
                    translator.translateText("Status") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Status")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "workers",
                    translator.translateText("Workers") as string,
                    ColumnWidthKind.Text,
                  )}
                >
                  <span>{translator.translateText("Workers")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "waiting",
                    translator.translateText("Waiting") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Waiting")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "active",
                    translator.translateText("Active") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Active")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "completed",
                    translator.translateText("Completed") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Completed")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "failed",
                    translator.translateText("Failed") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Failed")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "delayed",
                    translator.translateText("Delayed") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span className="inline-flex items-center">
                    {translator.translateText("Delayed")}
                    <MetricInfoTip info={DELAYED_METRIC_INFO} />
                  </span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="py-2 px-4 font-medium tabular-nums"
                  resize={queueColumns.getResize(
                    "total",
                    translator.translateText("Total") as string,
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Total")}</span>
                </ResizableHeaderCell>
                <th className="py-2 pl-4 font-medium" />
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-100">
              {queues.map((queue: unknown, index: number): ReactElement => {
                const queueObject: JSONObject = queue as JSONObject;
                const queueName: string = String(queueObject["name"]);

                if (queueObject["error"]) {
                  return (
                    <tr key={index}>
                      <td className="py-3 pr-4 font-medium text-gray-800">
                        {queueName}
                      </td>
                      <td className="py-3 px-4">
                        {renderQueueStatus(queueObject)}
                      </td>
                      <td className="py-3 px-4 tabular-nums">
                        {renderWorkers(queueObject)}
                      </td>
                      <td
                        className="py-3 px-4 italic text-gray-500"
                        colSpan={7}
                      >
                        {translator.translateText(
                          "Stats unavailable — could not reach the queue.",
                        )}
                      </td>
                    </tr>
                  );
                }

                const failed: number = toCount(queueObject["failed"]);
                // Red for a queue failing now only, not for old failed jobs it keeps (#12932).
                const isFailing: boolean =
                  QueueJobFailuresHealthUtil.isQueueFailing({
                    recentFailures: queueObject["recentFailures"],
                    failedJobsKept: failed,
                  });
                const repeatable: number | null = toNumberOrNull(
                  queueObject["repeatable"],
                );

                return (
                  <tr key={index} className="hover:bg-gray-50">
                    <td className="py-3 pr-4 font-medium text-gray-800">
                      {queueName}
                    </td>
                    <td className="py-3 px-4">
                      {renderQueueStatus(queueObject)}
                    </td>
                    <td className="py-3 px-4 tabular-nums">
                      {renderWorkers(queueObject)}
                    </td>
                    <td className="py-3 px-4 tabular-nums text-gray-700">
                      {getValueOrQuietDash(countLabel(queueObject["waiting"]))}
                    </td>
                    <td className="py-3 px-4 tabular-nums text-gray-700">
                      {getValueOrQuietDash(countLabel(queueObject["active"]))}
                    </td>
                    <td className="py-3 px-4 tabular-nums text-gray-700">
                      {getValueOrQuietDash(
                        countLabel(queueObject["completed"]),
                      )}
                    </td>
                    <td
                      className={`py-3 px-4 tabular-nums ${
                        isFailing
                          ? "font-semibold text-red-600"
                          : "text-gray-700"
                      }`}
                    >
                      {getValueOrQuietDash(countLabel(queueObject["failed"]))}
                    </td>
                    <td className="py-3 px-4 tabular-nums text-gray-700">
                      <div>
                        {getValueOrQuietDash(
                          countLabel(queueObject["delayed"]),
                        )}
                      </div>
                      {repeatable !== null && repeatable > 0 ? (
                        <div className="text-xs text-gray-500">
                          {translator.translatePlural(
                            {
                              one: "{{count}} scheduled repeatable job",
                              other: "{{count}} scheduled repeatable jobs",
                            },
                            repeatable,
                          )}
                        </div>
                      ) : (
                        <></>
                      )}
                    </td>
                    <td className="py-3 px-4 tabular-nums font-medium text-gray-900">
                      {getValueOrQuietDash(countLabel(queueObject["total"]))}
                    </td>
                    <td className="py-3 pl-4 text-right">
                      {failed > 0 ? (
                        <button
                          type="button"
                          className="inline-flex items-center gap-1 rounded-md border border-gray-200 px-2 py-1 text-xs font-medium text-gray-700 hover:bg-gray-50"
                          onClick={() => {
                            setSelectedQueue(queueName);
                          }}
                        >
                          <Icon
                            icon={IconProp.Eye}
                            size={SizeProp.Small}
                            className="h-3.5 w-3.5"
                          />
                          {translator.translateText("View failures")}
                        </button>
                      ) : (
                        <></>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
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
