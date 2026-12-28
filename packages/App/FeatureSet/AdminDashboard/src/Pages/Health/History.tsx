import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import {
  FINDINGS_HISTORY_COPY,
  FindingsHistoryState,
  formatHistoryMoment,
  readFindingsHistory,
} from "./FindingsHistoryData";
import FindingsTimeline from "./FindingsTimeline";
import { getFindingsTimelineLayout } from "./FindingsTimelineLayout";
import HealthPage from "./HealthPage";
import HistoryPeriodRow from "./HistoryPeriodRow";
import { getReaderValues } from "./InstallationHealthSummary";
import { ChangedShortlyBefore } from "./InstanceChangeWords";
import ReceivingHistorySummary from "./ReceivingHistorySummary";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import {
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
  INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { getInstanceChangesShortlyBefore } from "Common/Types/InstallationHealth/InstanceChanges";
import { translationKey } from "Common/Types/Translator";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import ChartSkeleton from "Common/UI/Components/Skeleton/ChartSkeleton";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * ONEUPTIME HEALTH > HISTORY (#12786), ON EVERY EDITION.
 *
 * What needed attention in the last 30 days, from the record the Workers
 * keep every 5 minutes: a timeline with a lane per kind of finding and a
 * score for each day, then each period in words - when it began, when it
 * cleared and how long it lasted - newest first. A Fix that came and went
 * at 02:10 is here in the morning.
 *
 * When the Workers stop recording, the page says since when: the timeline
 * draws the stretch since as not checked, never as healthy.
 *
 * Above the lanes, what changed on the server (#12800): each process that
 * started, with its version, each version change, each save of server
 * settings and each migration run. A period that began within 2 hours
 * after a version change, a settings change or a migration run says so.
 *
 * Under them, when OneUptime was not receiving data and the telemetry it
 * lost in the last 7 days (ReceivingHistorySummary, #12761): a record of
 * the past, like the rest of the page (#13558).
 */

export const HISTORY_PAGE_COPY: {
  loadFailed: string;
  noChecksTitle: string;
  noChecksDescription: string;
  noPeriodsTitle: string;
  noPeriodsDescription: string;
  showMore: { one: string; other: string };
} = {
  loadFailed: translationKey("The history could not be read."),
  noChecksTitle: translationKey("No checks yet"),
  noChecksDescription: translationKey(
    "The Workers check what needs attention every 5 minutes. The first check appears here a few minutes after they start.",
  ),
  noPeriodsTitle: translationKey("No findings in the last 30 days"),
  noPeriodsDescription: translationKey(
    "Each time a check finds something that needs attention, it is listed here with when it began and when it cleared.",
  ),
  showMore: { one: "Show 1 more", other: "Show {{count}} more" },
};

// How many periods the list shows at first, and adds each time.
export const HISTORY_PERIODS_PAGE_SIZE: number = 50;

const HealthHistory: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<FindingsHistoryState>({
    kind: "loading",
  });
  // Bumped by Try again: the page reads the record again.
  const [attempt, setAttempt] = useState<number>(0);
  const [shownCount, setShownCount] = useState<number>(
    HISTORY_PERIODS_PAGE_SIZE,
  );

  useEffect(() => {
    let isCurrent: boolean = true;

    readFindingsHistory(INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS)
      .then((next: FindingsHistoryState): void => {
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

  const history: InstallationHealthHistoryAnswer | null =
    state.kind === "answer" ? state.history : null;
  const now: Date = useMemo((): Date => {
    return history
      ? OneUptimeDate.fromString(history.to)
      : OneUptimeDate.getCurrentDate();
  }, [history]);

  const handleTryAgain: () => void = (): void => {
    setState({ kind: "loading" });
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  const hasNoChecks: boolean = Boolean(history && !history.firstCheckAt);
  // The Workers stopped recording: say since when.
  const notRecordedSince: string | null =
    history && !history.isRecording && history.lastCheckAt
      ? history.lastCheckAt
      : null;
  const periods: Array<InstallationHealthHistoryPeriod> = history
    ? history.periods
    : [];
  const hiddenCount: number = Math.max(0, periods.length - shownCount);

  return (
    <HealthPage
      title="History"
      currentRoute={RouteMap[PageMap.HEALTH_HISTORY] as Route}
    >
      <Card
        title="The last 30 days"
        description="One lane for each kind of finding, and above them what changed on the server. Under them, each day's score: the share of its 5-minute checks that found nothing to fix."
      >
        <div data-testid="findings-history">
          {state.kind === "loading" ? (
            <ChartSkeleton heightInPx={160} hasLegend={true} />
          ) : state.kind === "failed" ? (
            <ErrorMessage
              message={state.message}
              whatFailed={translator.translateTemplate(
                HISTORY_PAGE_COPY.loadFailed,
              )}
              onRefreshClick={handleTryAgain}
            />
          ) : hasNoChecks ? (
            <EmptyState
              id="findings-history-no-checks"
              icon={IconProp.Timeline}
              title={HISTORY_PAGE_COPY.noChecksTitle}
              description={HISTORY_PAGE_COPY.noChecksDescription}
            />
          ) : (
            <div className="space-y-4">
              {notRecordedSince ? (
                <p
                  className="text-sm text-amber-700"
                  data-testid="findings-history-not-recorded"
                >
                  {translator.translateTemplate(
                    FINDINGS_HISTORY_COPY.notRecordedSince,
                    { time: formatHistoryMoment(notRecordedSince) },
                  )}
                </p>
              ) : (
                <></>
              )}
              <FindingsTimeline
                layout={getFindingsTimelineLayout(state.history)}
                now={now}
              />
            </div>
          )}
        </div>
      </Card>
      <Card
        title="What needed attention"
        description="Each time a finding was there, newest first: when it began, when it cleared and how long it lasted."
      >
        <div data-testid="findings-history-periods">
          {state.kind === "loading" ? (
            <DetailListSkeleton fields={3} columns={1} />
          ) : state.kind === "failed" || hasNoChecks ? (
            // Said once, in the timeline's card above.
            <></>
          ) : periods.length === 0 ? (
            <EmptyState
              id="findings-history-no-periods"
              icon={IconProp.CheckCircle}
              title={HISTORY_PAGE_COPY.noPeriodsTitle}
              description={HISTORY_PAGE_COPY.noPeriodsDescription}
            />
          ) : (
            <div className="space-y-3">
              <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
                {periods
                  .slice(0, shownCount)
                  .map(
                    (period: InstallationHealthHistoryPeriod): ReactElement => {
                      return (
                        <HistoryPeriodRow
                          key={`${period.findingKey}-${period.openedAt}`}
                          period={period}
                          now={now}
                          words={translator.translateTemplate(
                            period.worstFinding.words,
                            getReaderValues(period.worstFinding),
                          )}
                          dataTestId="findings-history-period"
                        >
                          <ChangedShortlyBefore
                            changes={getInstanceChangesShortlyBefore({
                              changes: history ? history.changes : [],
                              at: period.openedAt,
                            })}
                          />
                        </HistoryPeriodRow>
                      );
                    },
                  )}
              </ul>
              {hiddenCount > 0 ? (
                <Button
                  title={translator.translatePlural(
                    HISTORY_PAGE_COPY.showMore,
                    Math.min(hiddenCount, HISTORY_PERIODS_PAGE_SIZE),
                  )}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  onClick={(): void => {
                    setShownCount((count: number): number => {
                      return count + HISTORY_PERIODS_PAGE_SIZE;
                    });
                  }}
                  dataTestId="findings-history-show-more"
                />
              ) : (
                <></>
              )}
            </div>
          )}
        </div>
      </Card>
      <ReceivingHistorySummary />
    </HealthPage>
  );
};

export default HealthHistory;
