import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import {
  AUDIT_LOG_WRITE_QUEUE_NAME,
  getQueueFailedJobsActionRoute,
  parseQueueFailedJobsActionAnswer,
  QUEUE_FAILED_JOBS_JOB_FIELD,
  QueueFailedJobsAction,
  QueueFailedJobsActionAnswer,
} from "Common/Types/InstallationHealth/QueueFailedJobsHealth";
import { QueueJobFailureGroup } from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import { JSONObject } from "Common/Types/JSON";
import { PluralTemplate } from "Common/Types/Translator";
import ActionButtonSchema, {
  RowActionConfirmation,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * RETRY OR DISCARD FAILED BACKGROUND JOBS, FROM ONEUPTIME HEALTH (#12933).
 *
 * The failed jobs a queue keeps go back to wait - each runs once more - or
 * are removed with their data (POST /admin/health/queues/<queue>/failed-jobs
 * /retry or /discard, QueueFailedJobsHealth). Offered where a failed job is
 * shown, on every edition:
 *
 *   - each job of the background jobs that failed in the last hour, when its
 *     queue keeps failed jobs of it (getFailedJobRowActions): Retry is the
 *     row's button, Discard in its menu;
 *   - the finding that says audit log entries could not be stored
 *     (AuditLogEntriesActions): their failed jobs are the only copy;
 *   - on the Enterprise Edition, a queue's failed jobs, from Background
 *     Queues (ee BackgroundQueues), with the same words;
 *   - each queue of the card that says why jobs failed, on every edition
 *     (QueueFailedJobsActions, #12802).
 *
 * A retry runs at once: it is what the person came for, and each job runs
 * once more as it ran before. A discard asks first - what it removes may be
 * stored nowhere else - and names how many jobs, of which job and queue.
 * Each says what it did in a toast; a failure says what failed. The server
 * records each use in OneUptime Health > Instance Logs.
 */

export const FAILED_JOB_ACTIONS_COPY: {
  retry: string;
  discard: string;
  retryAll: string;
  discardAll: string;
  discardTitle: string;
  discardJobs: PluralTemplate;
  discardQueue: PluralTemplate;
  retriedJobs: PluralTemplate;
  retriedQueue: PluralTemplate;
  discardedJobs: PluralTemplate;
  discardedQueue: PluralTemplate;
  nothingToRetry: string;
  nothingToDiscard: string;
  notRetried: string;
  notDiscarded: string;
  discardAuditTitle: string;
  discardAudit: PluralTemplate;
  retriedAudit: PluralTemplate;
  discardedAudit: PluralTemplate;
  notAnswered: string;
} = {
  retry: "Retry",
  discard: "Discard",
  retryAll: "Retry All",
  discardAll: "Discard All",
  discardTitle: "Discard Failed Jobs",
  discardJobs: {
    one: "Discard the failed {{job}} job the {{queue}} queue keeps? It is removed with its data, and never runs.",
    other:
      "Discard the {{count}} failed {{job}} jobs the {{queue}} queue keeps? They are removed with their data, and never run.",
  },
  discardQueue: {
    one: "Discard the failed job the {{queue}} queue keeps? It is removed with its data, and never runs.",
    other:
      "Discard the {{count}} failed jobs the {{queue}} queue keeps? They are removed with their data, and never run.",
  },
  retriedJobs: {
    one: "{{count}} failed {{job}} job runs again",
    other: "{{count}} failed {{job}} jobs run again",
  },
  retriedQueue: {
    one: "{{count}} failed job of the {{queue}} queue runs again",
    other: "{{count}} failed jobs of the {{queue}} queue run again",
  },
  discardedJobs: {
    one: "{{count}} failed {{job}} job discarded",
    other: "{{count}} failed {{job}} jobs discarded",
  },
  discardedQueue: {
    one: "{{count}} failed job of the {{queue}} queue discarded",
    other: "{{count}} failed jobs of the {{queue}} queue discarded",
  },
  nothingToRetry:
    "No failed jobs were left to retry: they ran or were discarded in the meantime.",
  nothingToDiscard:
    "No failed jobs were left to discard: they ran or were discarded in the meantime.",
  notRetried: "The failed jobs were not retried.",
  notDiscarded: "The failed jobs were not discarded.",
  discardAuditTitle: "Discard Audit Log Entries",
  discardAudit: {
    one: "Discard at least {{count}} audit log entry that ClickHouse did not store? It is lost: it is kept nowhere else.",
    other:
      "Discard at least {{count}} audit log entries that ClickHouse did not store? They are lost: they are kept nowhere else.",
  },
  retriedAudit: {
    one: "Retrying at least {{count}} audit log entry. It shows in the audit log once ClickHouse stores it.",
    other:
      "Retrying at least {{count}} audit log entries. They show in the audit log once ClickHouse stores them.",
  },
  discardedAudit: {
    one: "At least {{count}} audit log entry discarded",
    other: "At least {{count}} audit log entries discarded",
  },
  notAnswered: "The server did not say what it did with the failed jobs.",
};

/*
 * Retries or discards the failed jobs of `queue` - those of `job` only,
 * when named - and answers what the server did. Throws what refused it.
 */
export const postFailedJobsAction: (data: {
  queue: string;
  job: string | null;
  action: QueueFailedJobsAction;
}) => Promise<QueueFailedJobsActionAnswer> = async (data: {
  queue: string;
  job: string | null;
  action: QueueFailedJobsAction;
}): Promise<QueueFailedJobsActionAnswer> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        new Route(getQueueFailedJobsActionRoute(data.queue, data.action)),
      ),
      data: data.job ? { [QUEUE_FAILED_JOBS_JOB_FIELD]: data.job } : {},
    });

  if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
    throw response;
  }

  const answer: QueueFailedJobsActionAnswer | null =
    parseQueueFailedJobsActionAnswer(response.data);

  if (!answer) {
    throw new Error(
      translateText(FAILED_JOB_ACTIONS_COPY.notAnswered) as string,
    );
  }

  return answer;
};

// What a retry or a discard did, in a toast: how many, of which job and queue.
export const showFailedJobsActionToast: (data: {
  answer: QueueFailedJobsActionAnswer;
  translator: Translator;
}) => void = (data: {
  answer: QueueFailedJobsActionAnswer;
  translator: Translator;
}): void => {
  const answer: QueueFailedJobsActionAnswer = data.answer;
  const isRetry: boolean = answer.action === QueueFailedJobsAction.Retry;

  if (answer.count === 0) {
    Toast.info(
      data.translator.translateText(
        isRetry
          ? FAILED_JOB_ACTIONS_COPY.nothingToRetry
          : FAILED_JOB_ACTIONS_COPY.nothingToDiscard,
      ) || "",
    );
    return;
  }

  const template: PluralTemplate = answer.job
    ? isRetry
      ? FAILED_JOB_ACTIONS_COPY.retriedJobs
      : FAILED_JOB_ACTIONS_COPY.discardedJobs
    : isRetry
      ? FAILED_JOB_ACTIONS_COPY.retriedQueue
      : FAILED_JOB_ACTIONS_COPY.discardedQueue;

  Toast.success(
    data.translator.translatePlural(
      template,
      answer.count,
      { queue: answer.queue, job: answer.job || "" },
      { setsValuesApart: true },
    ),
  );
};

// What refused an action, as a row's error dialog says it.
const toError: (err: unknown) => Error = (err: unknown): Error => {
  return new Error(API.getFriendlyMessage(err));
};

// How many failed jobs of the row's job its queue keeps: none when unknown.
const keptOf: (job: QueueJobFailureGroup) => number = (
  job: QueueJobFailureGroup,
): number => {
  return typeof job.kept === "number" && job.kept > 0 ? job.kept : 0;
};

/*
 * Retry and Discard for each job of the failures card that its queue keeps
 * failed jobs of: none for a job that removes itself when done, or one
 * whose failed jobs could not be counted - never a click that does nothing.
 * `onDone` reads the card again.
 */
export const getFailedJobRowActions: (data: {
  translator: Translator;
  onDone: () => void;
}) => Array<ActionButtonSchema<QueueJobFailureGroup>> = (data: {
  translator: Translator;
  onDone: () => void;
}): Array<ActionButtonSchema<QueueJobFailureGroup>> => {
  const run: (
    job: QueueJobFailureGroup,
    action: QueueFailedJobsAction,
    onCompleteAction: VoidFunction,
    onError: ErrorFunction,
  ) => void = (
    job: QueueJobFailureGroup,
    action: QueueFailedJobsAction,
    onCompleteAction: VoidFunction,
    onError: ErrorFunction,
  ): void => {
    postFailedJobsAction({ queue: job.queue, job: job.job, action: action })
      .then((answer: QueueFailedJobsActionAnswer): void => {
        showFailedJobsActionToast({
          answer: answer,
          translator: data.translator,
        });
        onCompleteAction();
        data.onDone();
      })
      .catch((err: unknown): void => {
        onError(toError(err));
      });
  };

  const isKept: (job: QueueJobFailureGroup) => boolean = (
    job: QueueJobFailureGroup,
  ): boolean => {
    return keptOf(job) > 0;
  };

  return [
    {
      title: FAILED_JOB_ACTIONS_COPY.retry,
      icon: IconProp.Refresh,
      buttonStyleType: ButtonStyleType.NORMAL,
      isVisible: isKept,
      onClick: (
        job: QueueJobFailureGroup,
        onCompleteAction: VoidFunction,
        onError: ErrorFunction,
      ): void => {
        run(job, QueueFailedJobsAction.Retry, onCompleteAction, onError);
      },
    },
    {
      title: FAILED_JOB_ACTIONS_COPY.discard,
      icon: IconProp.Trash,
      buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
      isVisible: isKept,
      getConfirmation: (
        job: QueueJobFailureGroup,
      ): RowActionConfirmation | undefined => {
        return {
          title: FAILED_JOB_ACTIONS_COPY.discardTitle,
          description: data.translator.translatePlural(
            FAILED_JOB_ACTIONS_COPY.discardJobs,
            keptOf(job),
            { job: job.job, queue: job.queue },
            { setsValuesApart: true },
          ),
          submitButtonText: FAILED_JOB_ACTIONS_COPY.discard,
          submitButtonType: ButtonStyleType.DANGER,
        };
      },
      onClick: (
        job: QueueJobFailureGroup,
        onCompleteAction: VoidFunction,
        onError: ErrorFunction,
      ): void => {
        run(job, QueueFailedJobsAction.Discard, onCompleteAction, onError);
      },
    },
  ];
};

/*
 * Retry and Discard under the finding that says audit log entries could
 * not be stored (AuditLogEntriesNotStored): every failed job of the audit
 * log's queue, `count` of them, each with one entry or more. `onDone` checks
 * again, so the finding goes once ClickHouse took them.
 */
export const AuditLogEntriesActions: FunctionComponent<{
  count: number;
  onDone?: (() => void) | undefined;
}> = (props: {
  count: number;
  onDone?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const [running, setRunning] = useState<QueueFailedJobsAction | null>(null);
  const [isAskingToDiscard, setIsAskingToDiscard] = useState<boolean>(false);
  const [discardError, setDiscardError] = useState<string>("");

  const showDone: (answer: QueueFailedJobsActionAnswer) => void = (
    answer: QueueFailedJobsActionAnswer,
  ): void => {
    if (answer.count === 0) {
      showFailedJobsActionToast({ answer: answer, translator: translator });
      return;
    }

    Toast.success(
      translator.translatePlural(
        answer.action === QueueFailedJobsAction.Retry
          ? FAILED_JOB_ACTIONS_COPY.retriedAudit
          : FAILED_JOB_ACTIONS_COPY.discardedAudit,
        answer.count,
      ),
    );
  };

  const retry: () => void = (): void => {
    setRunning(QueueFailedJobsAction.Retry);

    postFailedJobsAction({
      queue: AUDIT_LOG_WRITE_QUEUE_NAME,
      job: null,
      action: QueueFailedJobsAction.Retry,
    })
      .then((answer: QueueFailedJobsActionAnswer): void => {
        showDone(answer);
        props.onDone?.();
      })
      .catch((err: unknown): void => {
        Toast.error(
          translator.translateText(FAILED_JOB_ACTIONS_COPY.notRetried) || "",
          { description: API.getFriendlyMessage(err) },
        );
      })
      .finally((): void => {
        setRunning(null);
      });
  };

  const discard: () => void = (): void => {
    setRunning(QueueFailedJobsAction.Discard);
    setDiscardError("");

    postFailedJobsAction({
      queue: AUDIT_LOG_WRITE_QUEUE_NAME,
      job: null,
      action: QueueFailedJobsAction.Discard,
    })
      .then((answer: QueueFailedJobsActionAnswer): void => {
        setIsAskingToDiscard(false);
        showDone(answer);
        props.onDone?.();
      })
      .catch((err: unknown): void => {
        setDiscardError(API.getFriendlyMessage(err));
      })
      .finally((): void => {
        setRunning(null);
      });
  };

  return (
    <div
      className="flex flex-wrap gap-2 pt-1"
      data-testid="audit-log-entries-actions"
    >
      <Button
        title={FAILED_JOB_ACTIONS_COPY.retry}
        icon={IconProp.Refresh}
        buttonStyle={ButtonStyleType.NORMAL}
        buttonSize={ButtonSize.Small}
        isLoading={running === QueueFailedJobsAction.Retry}
        disabled={running !== null}
        dataTestId="audit-log-entries-retry"
        onClick={retry}
      />
      <Button
        title={FAILED_JOB_ACTIONS_COPY.discard}
        icon={IconProp.Trash}
        buttonStyle={ButtonStyleType.DANGER_OUTLINE}
        buttonSize={ButtonSize.Small}
        disabled={running !== null}
        dataTestId="audit-log-entries-discard"
        onClick={(): void => {
          setDiscardError("");
          setIsAskingToDiscard(true);
        }}
      />
      {isAskingToDiscard ? (
        <ConfirmModal
          title={FAILED_JOB_ACTIONS_COPY.discardAuditTitle}
          description={translator.translatePlural(
            FAILED_JOB_ACTIONS_COPY.discardAudit,
            props.count,
          )}
          submitButtonText={FAILED_JOB_ACTIONS_COPY.discard}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={running === QueueFailedJobsAction.Discard}
          error={discardError || undefined}
          errorWhatFailed={translator.translateText(
            FAILED_JOB_ACTIONS_COPY.notDiscarded,
          )}
          onClose={(): void => {
            setIsAskingToDiscard(false);
          }}
          onSubmit={discard}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

/*
 * Retry and Discard for the failed jobs one queue keeps, `count` of them:
 * on each queue of the card that says why jobs failed (Pages/Health/
 * QueueFailures, #12802). As everywhere else, a retry runs at once and a
 * discard asks first, naming how many jobs of which queue. `onDone` reads
 * the card again.
 */
export const QueueFailedJobsActions: FunctionComponent<{
  queue: string;
  count: number;
  onDone?: (() => void) | undefined;
}> = (props: {
  queue: string;
  count: number;
  onDone?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const [running, setRunning] = useState<QueueFailedJobsAction | null>(null);
  const [isAskingToDiscard, setIsAskingToDiscard] = useState<boolean>(false);
  const [discardError, setDiscardError] = useState<string>("");

  const retry: () => void = (): void => {
    setRunning(QueueFailedJobsAction.Retry);

    postFailedJobsAction({
      queue: props.queue,
      job: null,
      action: QueueFailedJobsAction.Retry,
    })
      .then((answer: QueueFailedJobsActionAnswer): void => {
        showFailedJobsActionToast({ answer: answer, translator: translator });
        props.onDone?.();
      })
      .catch((err: unknown): void => {
        Toast.error(
          translator.translateText(FAILED_JOB_ACTIONS_COPY.notRetried) || "",
          { description: API.getFriendlyMessage(err) },
        );
      })
      .finally((): void => {
        setRunning(null);
      });
  };

  const discard: () => void = (): void => {
    setRunning(QueueFailedJobsAction.Discard);
    setDiscardError("");

    postFailedJobsAction({
      queue: props.queue,
      job: null,
      action: QueueFailedJobsAction.Discard,
    })
      .then((answer: QueueFailedJobsActionAnswer): void => {
        setIsAskingToDiscard(false);
        showFailedJobsActionToast({ answer: answer, translator: translator });
        props.onDone?.();
      })
      .catch((err: unknown): void => {
        setDiscardError(API.getFriendlyMessage(err));
      })
      .finally((): void => {
        setRunning(null);
      });
  };

  return (
    <div
      className="flex flex-wrap gap-2"
      data-testid="queue-failed-jobs-actions"
    >
      <Button
        title={FAILED_JOB_ACTIONS_COPY.retry}
        icon={IconProp.Refresh}
        buttonStyle={ButtonStyleType.NORMAL}
        buttonSize={ButtonSize.Small}
        isLoading={running === QueueFailedJobsAction.Retry}
        disabled={running !== null}
        dataTestId="queue-failed-jobs-retry"
        onClick={retry}
      />
      <Button
        title={FAILED_JOB_ACTIONS_COPY.discard}
        icon={IconProp.Trash}
        buttonStyle={ButtonStyleType.DANGER_OUTLINE}
        buttonSize={ButtonSize.Small}
        disabled={running !== null}
        dataTestId="queue-failed-jobs-discard"
        onClick={(): void => {
          setDiscardError("");
          setIsAskingToDiscard(true);
        }}
      />
      {isAskingToDiscard ? (
        <ConfirmModal
          title={FAILED_JOB_ACTIONS_COPY.discardTitle}
          description={translator.translatePlural(
            FAILED_JOB_ACTIONS_COPY.discardQueue,
            props.count,
            { queue: props.queue },
            { setsValuesApart: true },
          )}
          submitButtonText={FAILED_JOB_ACTIONS_COPY.discard}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={running === QueueFailedJobsAction.Discard}
          error={discardError || undefined}
          errorWhatFailed={translator.translateText(
            FAILED_JOB_ACTIONS_COPY.notDiscarded,
          )}
          onClose={(): void => {
            setIsAskingToDiscard(false);
          }}
          onSubmit={discard}
        />
      ) : (
        <></>
      )}
    </div>
  );
};
