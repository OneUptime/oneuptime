import { formatHealthDateTime } from "./HealthTime";
import { QueueFailedJobsActions } from "../../Components/FailedJobs/FailedJobActions";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import {
  parseQueueFailuresAnswer,
  QueueFailureReason,
  QueueFailures as QueueFailuresOfQueue,
  QueueFailuresAnswer,
} from "Common/Types/InstallationHealth/QueueFailures";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Why jobs failed, on the Background Queues page of every edition (#12785).
 *
 * OneUptime Health says when a queue's jobs pile up, and the reasons its
 * jobs failed often say why. Only the Enterprise Edition's queue table
 * showed them: on the Community Edition this page was only an upsell, and
 * the reasons were in the support bundle. This card lists each queue with
 * failed jobs, how many failed and wait, and the reasons its latest failed
 * jobs gave, the most frequent first (Common/Types/InstallationHealth/
 * QueueFailures). Never a job's data. Each queue's failed jobs are
 * retried or discarded from its row, as on Background Queues (#12802).
 */

export const QUEUE_FAILURES_API_ROUTE: string = "/admin/health/queue-failures";

export const QUEUE_FAILURES_COPY: {
  title: string;
  description: string;
  notChecked: string;
  loadError: string;
  loadFailed: string;
  none: string;
  unread: string;
  noReason: string;
  failed: { one: string; other: string };
  waiting: { one: string; other: string };
  jobs: { one: string; other: string };
  jobsLastOn: { one: string; other: string };
} = {
  title: translationKey("Why jobs failed"),
  description: translationKey(
    "Each queue with failed jobs, and the reasons its latest failed jobs gave, the most frequent first. The log of the server that ran a job has its full error.",
  ),
  notChecked: translationKey(
    "PostgreSQL does not answer, so the failed jobs could not be read.",
  ),
  // What a page that is not the server's answer (a proxy's, say) is said as.
  loadError: translationKey(
    "The failed jobs could not be read. Reload the page to try again.",
  ),
  // What failed, first, when the server's own answer explains why.
  loadFailed: translationKey("The failed jobs could not be read."),
  none: translationKey("No queue has failed jobs."),
  unread: translationKey(
    "The failed jobs of these queues could not be read: {{queues}}.",
  ),
  noReason: translationKey("No reason given"),
  failed: {
    one: "{{count}} failed job",
    other: "{{count}} failed jobs",
  },
  waiting: {
    one: "{{count}} job waiting",
    other: "{{count}} jobs waiting",
  },
  jobs: {
    one: "{{count}} job",
    other: "{{count}} jobs",
  },
  jobsLastOn: {
    one: "{{count}} job, on {{time}}",
    other: "{{count}} jobs, the last on {{time}}",
  },
};

type QueueFailuresState =
  | { kind: "loading" }
  | { kind: "answer"; answer: QueueFailuresAnswer }
  | { kind: "failed"; message: string };

export const readQueueFailuresState: () => Promise<QueueFailuresState> =
  async (): Promise<QueueFailuresState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            QUEUE_FAILURES_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const answer: QueueFailuresAnswer | null = parseQueueFailuresAnswer(
        response.data,
      );

      return answer
        ? { kind: "answer", answer: answer }
        : { kind: "failed", message: QUEUE_FAILURES_COPY.loadError };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

const ReasonRow: FunctionComponent<{
  reason: QueueFailureReason;
}> = (props: { reason: QueueFailureReason }): ReactElement => {
  const translator: Translator = useTranslator();
  const reason: QueueFailureReason = props.reason;

  return (
    <li className="space-y-0.5" data-testid="queue-failure-reason">
      {reason.reason ? (
        <p className="break-all font-mono text-xs text-gray-800">
          {reason.reason}
        </p>
      ) : (
        <p className="text-xs italic text-gray-500">
          {translator.translateTemplate(QUEUE_FAILURES_COPY.noReason)}
        </p>
      )}
      <p className="text-xs text-gray-500">
        {reason.lastFailedAt
          ? translator.translatePlural(
              QUEUE_FAILURES_COPY.jobsLastOn,
              reason.count,
              { time: formatHealthDateTime(reason.lastFailedAt) },
            )
          : translator.translatePlural(QUEUE_FAILURES_COPY.jobs, reason.count)}
      </p>
    </li>
  );
};

const QueueRow: FunctionComponent<{
  queue: QueueFailuresOfQueue;
  // Once its failed jobs were retried or discarded: the card reads them again.
  onActed?: (() => void) | undefined;
}> = (props: {
  queue: QueueFailuresOfQueue;
  onActed?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const queue: QueueFailuresOfQueue = props.queue;
  const counts: Array<string> = [
    queue.failed !== null
      ? translator.translatePlural(QUEUE_FAILURES_COPY.failed, queue.failed)
      : null,
    queue.waiting !== null
      ? translator.translatePlural(QUEUE_FAILURES_COPY.waiting, queue.waiting)
      : null,
  ].filter((count: string | null): count is string => {
    return count !== null;
  });

  return (
    <li
      className="space-y-2 px-4 py-3 text-sm"
      data-testid="queue-failures-queue"
    >
      <p className="flex flex-wrap items-baseline gap-x-3">
        <span
          className="font-medium text-gray-900"
          data-testid="queue-failures-queue-name"
        >
          {queue.queueName}
        </span>
        <span className="text-gray-600" data-testid="queue-failures-counts">
          {counts.join(" · ")}
        </span>
      </p>
      {queue.reasons.length > 0 ? (
        <ul className="space-y-2">
          {queue.reasons.map(
            (reason: QueueFailureReason, index: number): ReactElement => {
              return <ReasonRow key={index} reason={reason} />;
            },
          )}
        </ul>
      ) : (
        <></>
      )}
      {queue.failed !== null && queue.failed > 0 ? (
        <QueueFailedJobsActions
          queue={queue.queueName}
          count={queue.failed}
          onDone={props.onActed}
        />
      ) : (
        <></>
      )}
    </li>
  );
};

export const QueueFailuresBody: FunctionComponent<{
  answer: QueueFailuresAnswer;
  onActed?: (() => void) | undefined;
}> = (props: {
  answer: QueueFailuresAnswer;
  onActed?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const answer: QueueFailuresAnswer = props.answer;

  if (!answer.checked) {
    return (
      <p
        className="text-sm text-gray-600"
        data-testid="queue-failures-not-checked"
      >
        {translator.translateTemplate(QUEUE_FAILURES_COPY.notChecked)}
      </p>
    );
  }

  return (
    <div className="space-y-3" data-testid="queue-failures">
      {answer.queues.length > 0 ? (
        <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
          {answer.queues.map((queue: QueueFailuresOfQueue): ReactElement => {
            return (
              <QueueRow
                key={queue.queueName}
                queue={queue}
                onActed={props.onActed}
              />
            );
          })}
        </ul>
      ) : answer.unreadQueues.length === 0 ? (
        <p className="text-sm text-gray-600" data-testid="queue-failures-none">
          {translator.translateTemplate(QUEUE_FAILURES_COPY.none)}
        </p>
      ) : (
        <></>
      )}
      {answer.unreadQueues.length > 0 ? (
        <p
          className="text-sm text-amber-700"
          data-testid="queue-failures-unread"
        >
          {translator.translateTemplate(
            QUEUE_FAILURES_COPY.unread,
            { queues: answer.unreadQueues.join(", ") },
            { setsValuesApart: true },
          )}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

const QueueFailures: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<QueueFailuresState>({
    kind: "loading",
  });
  // Bumped by Try again: the card reads the failed jobs again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readQueueFailuresState()
      .then((next: QueueFailuresState): void => {
        if (isCurrent) {
          setState(next);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const renderBody: () => ReactElement = (): ReactElement => {
    if (state.kind === "loading") {
      return (
        <div data-testid="queue-failures-skeleton">
          <DetailListSkeleton fields={3} columns={1} />
        </div>
      );
    }

    if (state.kind === "failed") {
      return (
        <ErrorMessage
          message={state.message}
          whatFailed={translator.translateTemplate(
            QUEUE_FAILURES_COPY.loadFailed,
          )}
          onRefreshClick={() => {
            setState({ kind: "loading" });
            setAttempt((count: number): number => {
              return count + 1;
            });
          }}
        />
      );
    }

    return (
      <QueueFailuresBody
        answer={state.answer}
        onActed={() => {
          setAttempt((count: number): number => {
            return count + 1;
          });
        }}
      />
    );
  };

  return (
    <Card
      title={QUEUE_FAILURES_COPY.title}
      description={QUEUE_FAILURES_COPY.description}
    >
      {renderBody()}
    </Card>
  );
};

export default QueueFailures;
