import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { INSTALLATION_HEALTH_BEHIND_BY } from "Common/Types/InstallationHealth/InstallationHealth";
import ReceivingHistoryUtil, {
  RECEIVING_HISTORY_API_ROUTE,
  RECEIVING_HISTORY_GUIDE,
  ReceivingHistory,
  ReceivingHistoryAnswer,
  ReceivingHistoryLoss,
  ReceivingHistoryOutage,
} from "Common/Types/InstallationHealth/ReceivingHistory";
import { JSONObject } from "Common/Types/JSON";
import ProbeBehindUtil, { ProbeBehindBy } from "Common/Types/Probe/ProbeBehind";
import {
  TelemetryIngestLossReason,
  describeLostQueueJobs,
} from "Common/Types/Telemetry/TelemetryIngestLossReason";
import { translationKey } from "Common/Types/Translator";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * DOWNTIME AND LOST TELEMETRY, ON THE HISTORY PAGE OF EVERY EDITION (#12761),
 * under what needed attention in the last 30 days. It was on the landing
 * page, where the not-receiving and lost-telemetry findings say what is
 * happening now (#13558).
 *
 * When a user asks why an hour of their logs is missing, or why a heartbeat
 * monitor paged at 02:00, the answer is in two records OneUptime keeps of
 * itself: when no process could take in data (a restart, an upgrade, a
 * datastore down), and the telemetry it accepted and then lost, with why.
 * This card reads them from GET /admin/health/receiving
 * (Common/Types/InstallationHealth/ReceivingHistory) for the last week: a
 * strip of the week with a lane for each, then each time, newest first,
 * with its start, end, length and cause.
 *
 * It never says "none" unless it read the records: while they load it
 * draws their shape, and a record it could not read, or that OneUptime has
 * not begun keeping, is said as such.
 */

export const RECEIVING_HISTORY_COPY: {
  title: string;
  description: string;
  guide: string;
  none: string;
  notChecked: string;
  noRecord: string;
  recordSince: string;
  loadError: string;
  loadFailed: string;
  notReceiving: string;
  lostTelemetry: string;
  range: string;
  ongoing: string;
  now: string;
  batches: { one: string; other: string };
  more: { one: string; other: string };
  notReceivingCause: string;
  unknownCause: string;
  causes: Record<TelemetryIngestLossReason, string>;
  lostQueues: string;
} = {
  title: translationKey("Downtime and lost telemetry"),
  description: translationKey(
    "When OneUptime was not receiving data, and the telemetry it accepted and then lost, over the last 7 days.",
  ),
  guide: translationKey("Read the guide"),
  none: translationKey("None in the last 7 days."),
  notChecked: translationKey(
    "OneUptime could not read when it was not receiving: PostgreSQL, which keeps that record, does not answer.",
  ),
  noRecord: translationKey(
    "OneUptime has not recorded when it receives data yet, so it cannot say when it did not.",
  ),
  recordSince: translationKey("OneUptime has kept this record since {{time}}."),
  // What a page that is not the server's answer (a proxy's, say) is said as.
  loadError: translationKey(
    "Downtime and lost telemetry could not be read. Reload the page to try again.",
  ),
  // What failed, first, when the server's own answer explains why.
  loadFailed: translationKey("Downtime and lost telemetry could not be read."),
  notReceiving: translationKey("Not receiving"),
  lostTelemetry: translationKey("Lost telemetry"),
  range: translationKey("{{from}} to {{to}}"),
  ongoing: translationKey("{{from}} until now"),
  now: translationKey("Now"),
  batches: { one: "{{count}} batch lost", other: "{{count}} batches lost" },
  // The folded lists' own words, which every locale has.
  more: { one: "{{count}} more", other: "{{count}} more" },
  notReceivingCause: translationKey(
    "No process could take in and store data: a restart, an upgrade, or a datastore that did not answer.",
  ),
  unknownCause: translationKey("Why was not recorded."),
  causes: {
    [TelemetryIngestLossReason.StorageRefused]: translationKey(
      "ClickHouse refused it until OneUptime gave up.",
    ),
    [TelemetryIngestLossReason.QueueLost]: translationKey(
      "It waited in Valkey, which lost what it held.",
    ),
    [TelemetryIngestLossReason.BodyExpired]: translationKey(
      "It waited in the queue longer than OneUptime keeps it.",
    ),
    [TelemetryIngestLossReason.ScrubRulesUnreadable]: translationKey(
      "Its project's scrub rules could not be read.",
    ),
  },
  // The queues the queue's Valkey held jobs in when it lost them (#12773).
  lostQueues: translationKey(
    "The jobs waiting then were lost too, by queue: {{queues}}.",
  ),
};

// The newest this many are listed; the rest open with "N more".
export const RECEIVING_HISTORY_LISTED: number = 10;

export type ReceivingHistoryState =
  | { kind: "loading" }
  | { kind: "answer"; answer: ReceivingHistoryAnswer }
  | { kind: "failed"; message: string };

// One line of the list: a time OneUptime was not receiving, or a loss.
export type ReceivingHistoryItem =
  | { kind: "outage"; outage: ReceivingHistoryOutage }
  | { kind: "loss"; loss: ReceivingHistoryLoss };

export const readReceivingHistoryState: () => Promise<ReceivingHistoryState> =
  async (): Promise<ReceivingHistoryState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            RECEIVING_HISTORY_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const answer: ReceivingHistoryAnswer | null =
        ReceivingHistoryUtil.parseAnswer(response.data);

      return answer
        ? { kind: "answer", answer: answer }
        : { kind: "failed", message: RECEIVING_HISTORY_COPY.loadError };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

// Every time and every loss, the latest first; one still going on before all.
export const getReceivingHistoryItems: (
  history: ReceivingHistory,
) => Array<ReceivingHistoryItem> = (
  history: ReceivingHistory,
): Array<ReceivingHistoryItem> => {
  const items: Array<ReceivingHistoryItem> = [
    ...history.outages.map(
      (outage: ReceivingHistoryOutage): ReceivingHistoryItem => {
        return { kind: "outage", outage: outage };
      },
    ),
    ...history.losses.map(
      (loss: ReceivingHistoryLoss): ReceivingHistoryItem => {
        return { kind: "loss", loss: loss };
      },
    ),
  ];

  const endOf: (item: ReceivingHistoryItem) => number = (
    item: ReceivingHistoryItem,
  ): number => {
    return (item.kind === "outage" ? item.outage : item.loss).endsAt.getTime();
  };

  const startOf: (item: ReceivingHistoryItem) => number = (
    item: ReceivingHistoryItem,
  ): number => {
    return (
      item.kind === "outage" ? item.outage : item.loss
    ).startsAt.getTime();
  };

  return items.sort(
    (a: ReceivingHistoryItem, b: ReceivingHistoryItem): number => {
      return endOf(b) - endOf(a) || startOf(b) - startOf(a);
    },
  );
};

// A length of time in the reader's words: "10 minutes", "2 hours", "3 days".
export const formatReceivingDuration: (
  milliseconds: number,
  translator: Translator,
) => string = (milliseconds: number, translator: Translator): string => {
  const amount: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
    Math.max(0, milliseconds),
  );

  return translator.translatePlural(
    INSTALLATION_HEALTH_BEHIND_BY[amount.unit],
    amount.count,
  );
};

const formatTime: (date: Date) => string = (date: Date): string => {
  return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(date);
};

/*
 * A stretch's place on the strip, as shares of the window from its start
 * (the inline start: the right in a right-to-left language), never thinner
 * than can be seen.
 */
export const placeOnStrip: (
  history: ReceivingHistory,
  startsAt: Date,
  endsAt: Date,
) => { start: string; width: string } | null = (
  history: ReceivingHistory,
  startsAt: Date,
  endsAt: Date,
): { start: string; width: string } | null => {
  const windowStartMs: number = history.startsAt.getTime();
  const windowMs: number = history.readAt.getTime() - windowStartMs;

  if (!(windowMs > 0)) {
    return null;
  }

  const startMs: number = Math.max(startsAt.getTime(), windowStartMs);
  const endMs: number = Math.min(endsAt.getTime(), history.readAt.getTime());

  if (endMs < startMs) {
    return null;
  }

  const start: number = Math.min(
    ((startMs - windowStartMs) / windowMs) * 100,
    99.6,
  );
  const width: number = Math.max(((endMs - startMs) / windowMs) * 100, 0.4);

  return {
    start: `${start}%`,
    width: `${Math.min(width, 100 - start)}%`,
  };
};

const Lane: FunctionComponent<{
  label: string;
  colorClassName: string;
  history: ReceivingHistory;
  stretches: Array<{ startsAt: Date; endsAt: Date }>;
  testId: string;
}> = (props: {
  label: string;
  colorClassName: string;
  history: ReceivingHistory;
  stretches: Array<{ startsAt: Date; endsAt: Date }>;
  testId: string;
}): ReactElement => {
  return (
    <div className="flex items-center gap-3">
      <div className="flex w-32 shrink-0 items-center gap-2 text-xs text-gray-600">
        <span
          className={`h-2.5 w-2.5 shrink-0 rounded-sm ${props.colorClassName}`}
        />
        {props.label}
      </div>
      <div
        className="relative h-4 min-w-0 flex-1 overflow-hidden rounded bg-gray-100"
        data-testid={props.testId}
      >
        {Array.from({ length: Math.max(0, props.history.days - 1) }).map(
          (_: unknown, index: number): ReactElement => {
            return (
              <span
                key={`day-${index}`}
                className="absolute inset-y-0 border-s border-white"
                style={{
                  insetInlineStart: `${((index + 1) / props.history.days) * 100}%`,
                }}
              />
            );
          },
        )}
        {props.stretches.map(
          (
            stretch: { startsAt: Date; endsAt: Date },
            index: number,
          ): ReactElement => {
            const place: { start: string; width: string } | null = placeOnStrip(
              props.history,
              stretch.startsAt,
              stretch.endsAt,
            );

            if (!place) {
              return <React.Fragment key={`stretch-${index}`} />;
            }

            return (
              <span
                key={`stretch-${index}`}
                className={`absolute inset-y-0 rounded-sm ${props.colorClassName}`}
                style={{ insetInlineStart: place.start, width: place.width }}
                data-testid={`${props.testId}-stretch`}
              />
            );
          },
        )}
      </div>
    </div>
  );
};

const ItemRow: FunctionComponent<{ item: ReceivingHistoryItem }> = (props: {
  item: ReceivingHistoryItem;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const item: ReceivingHistoryItem = props.item;
  const stretch: { startsAt: Date; endsAt: Date } =
    item.kind === "outage" ? item.outage : item.loss;
  const isOngoing: boolean = item.kind === "outage" && item.outage.isOngoing;

  const when: string = isOngoing
    ? translator.translateTemplate(RECEIVING_HISTORY_COPY.ongoing, {
        from: formatTime(stretch.startsAt),
      })
    : translator.translateTemplate(RECEIVING_HISTORY_COPY.range, {
        from: formatTime(stretch.startsAt),
        to: formatTime(stretch.endsAt),
      });

  const facts: Array<string> = [
    when,
    formatReceivingDuration(
      stretch.endsAt.getTime() - stretch.startsAt.getTime(),
      translator,
    ),
  ];

  if (item.kind === "loss" && item.loss.lostBatches !== null) {
    facts.push(
      translator.translatePlural(
        RECEIVING_HISTORY_COPY.batches,
        item.loss.lostBatches,
      ),
    );
  }

  const causes: Array<string> =
    item.kind === "outage"
      ? [RECEIVING_HISTORY_COPY.notReceivingCause]
      : ReceivingHistoryUtil.getReasons(item.loss).map(
          (reason: TelemetryIngestLossReason): string => {
            return RECEIVING_HISTORY_COPY.causes[reason];
          },
        );
  // The queues the queue's Valkey took jobs from, after the causes (#12773).
  const lostQueues: string | null =
    item.kind === "loss" && item.loss.lostQueues
      ? translator.translateTemplate(RECEIVING_HISTORY_COPY.lostQueues, {
          queues: describeLostQueueJobs(item.loss.lostQueues),
        })
      : null;

  return (
    <li
      className="flex items-start gap-3 px-4 py-3"
      data-testid={`receiving-history-${item.kind}`}
      data-ongoing={isOngoing ? "true" : "false"}
    >
      <span
        className={`mt-1.5 h-2.5 w-2.5 shrink-0 rounded-sm ${item.kind === "outage" ? "bg-amber-400" : "bg-red-500"}`}
      />
      <div className="min-w-0 flex-1 space-y-1 break-words text-sm">
        <p className="font-semibold text-gray-900">
          {translator.translateTemplate(
            item.kind === "outage"
              ? RECEIVING_HISTORY_COPY.notReceiving
              : RECEIVING_HISTORY_COPY.lostTelemetry,
          )}
        </p>
        <p className="text-gray-700" data-testid="receiving-history-when">
          {formatInline(facts, translator)}
        </p>
        <p className="text-gray-600" data-testid="receiving-history-cause">
          {(causes.length > 0 ? causes : [RECEIVING_HISTORY_COPY.unknownCause])
            .map((cause: string): string => {
              return translator.translateTemplate(cause);
            })
            .concat(lostQueues ? [lostQueues] : [])
            .join(" ")}
        </p>
      </div>
    </li>
  );
};

const HistoryBody: FunctionComponent<{ history: ReceivingHistory }> = (props: {
  history: ReceivingHistory;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const [isShowingAll, setIsShowingAll] = useState<boolean>(false);
  const history: ReceivingHistory = props.history;
  const items: Array<ReceivingHistoryItem> = getReceivingHistoryItems(history);
  const listed: Array<ReceivingHistoryItem> = isShowingAll
    ? items
    : items.slice(0, RECEIVING_HISTORY_LISTED);
  const unlisted: number = items.length - listed.length;
  const recordStartsLater: boolean = Boolean(
    history.recordStartsAt &&
      history.recordStartsAt.getTime() > history.startsAt.getTime(),
  );

  return (
    <div className="space-y-4">
      {/* The week at a glance; the list below says each time in words. */}
      <div className="space-y-2" aria-hidden="true">
        <Lane
          label={translator.translateTemplate(
            RECEIVING_HISTORY_COPY.notReceiving,
          )}
          colorClassName="bg-amber-400"
          history={history}
          stretches={history.outages}
          testId="receiving-history-outage-lane"
        />
        <Lane
          label={translator.translateTemplate(
            RECEIVING_HISTORY_COPY.lostTelemetry,
          )}
          colorClassName="bg-red-500"
          history={history}
          stretches={history.losses}
          testId="receiving-history-loss-lane"
        />
        <div className="flex items-center gap-3 text-xs text-gray-500">
          <span className="w-32 shrink-0" />
          <div className="flex min-w-0 flex-1 justify-between gap-2">
            <span>{formatTime(history.startsAt)}</span>
            <span>
              {translator.translateTemplate(RECEIVING_HISTORY_COPY.now)}
            </span>
          </div>
        </div>
      </div>

      {recordStartsLater && history.recordStartsAt ? (
        <p
          className="text-sm text-gray-600"
          data-testid="receiving-history-record-since"
        >
          {translator.translateTemplate(RECEIVING_HISTORY_COPY.recordSince, {
            time: formatTime(history.recordStartsAt),
          })}
        </p>
      ) : (
        <></>
      )}

      {items.length === 0 ? (
        <div
          className="flex items-center gap-2 text-sm text-gray-700"
          data-testid="receiving-history-none"
        >
          <Icon
            icon={IconProp.CheckCircle}
            size={SizeProp.Regular}
            className="h-5 w-5 flex-shrink-0 text-green-500"
          />
          {translator.translateTemplate(RECEIVING_HISTORY_COPY.none)}
        </div>
      ) : (
        <ul
          className="divide-y divide-gray-100 rounded-md border border-gray-200"
          data-testid="receiving-history-list"
        >
          {listed.map((item: ReceivingHistoryItem, index: number) => {
            return <ItemRow key={`${item.kind}-${index}`} item={item} />;
          })}
          {unlisted > 0 ? (
            <li className="px-4 py-2">
              <button
                type="button"
                className="text-sm text-indigo-600 hover:underline"
                data-testid="receiving-history-more"
                onClick={() => {
                  setIsShowingAll(true);
                }}
              >
                {translator.translatePlural(
                  RECEIVING_HISTORY_COPY.more,
                  unlisted,
                )}
              </button>
            </li>
          ) : (
            <></>
          )}
        </ul>
      )}
    </div>
  );
};

const ReceivingHistorySummary: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<ReceivingHistoryState>({
    kind: "loading",
  });
  // Bumped by Try again: the card reads the records again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readReceivingHistoryState()
      .then((next: ReceivingHistoryState): void => {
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
        <div data-testid="receiving-history-skeleton">
          <DetailListSkeleton fields={3} columns={1} />
        </div>
      );
    }

    if (state.kind === "failed") {
      return (
        <ErrorMessage
          message={state.message}
          whatFailed={translator.translateTemplate(
            RECEIVING_HISTORY_COPY.loadFailed,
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

    if (!state.answer.checked) {
      return (
        <p
          className="text-sm text-gray-600"
          data-testid="receiving-history-not-checked"
        >
          {translator.translateTemplate(RECEIVING_HISTORY_COPY.notChecked)}
        </p>
      );
    }

    if (!state.answer.history.recordStartsAt) {
      return (
        <p
          className="text-sm text-gray-600"
          data-testid="receiving-history-no-record"
        >
          {translator.translateTemplate(RECEIVING_HISTORY_COPY.noRecord)}
        </p>
      );
    }

    return <HistoryBody history={state.answer.history} />;
  };

  return (
    <Card
      title={RECEIVING_HISTORY_COPY.title}
      description={RECEIVING_HISTORY_COPY.description}
      rightElement={
        <Link
          to={new Route(RECEIVING_HISTORY_GUIDE)}
          openInNewTab={true}
          className="text-sm text-indigo-600 hover:underline"
        >
          {translator.translateTemplate(RECEIVING_HISTORY_COPY.guide)}
        </Link>
      }
    >
      <div data-testid="receiving-history">{renderBody()}</div>
    </Card>
  );
};

export default ReceivingHistorySummary;
