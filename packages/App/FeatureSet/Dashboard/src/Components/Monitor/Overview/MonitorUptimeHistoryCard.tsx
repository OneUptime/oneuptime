import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { OverviewSection } from "../../../Utils/OverviewSection";
import RelativeTime from "../../EpisodeView/RelativeTime";
import SloOverviewEmptyState from "../../Slo/SloOverviewEmptyState";
import MonitorStatusDot from "./MonitorStatusDot";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import Route from "Common/Types/API/Route";
import { writeFigureInLanguage } from "Common/Types/DateLanguage";
import { Green } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import {
  MonitorUptimeSummary,
  MonitorUptimeSummaryStatus,
  MonitorUptimeWindowKey,
  MonitorUptimeWindowTotal,
} from "Common/Types/Monitor/MonitorUptimeSummary";
import UptimeBarTooltipIncident from "Common/Types/Monitor/UptimeBarTooltipIncident";
import UptimeBarTooltipMaintenance from "Common/Types/Monitor/UptimeBarTooltipMaintenance";
import UptimeHistoryLabels, {
  getUptimeHistoryLabels,
} from "Common/Types/Monitor/UptimeHistoryLabels";
import ObjectID from "Common/Types/ObjectID";
import {
  UptimeDayBucket,
  UptimeStatusDuration,
} from "Common/Types/StatusPage/UptimeDailyAggregate";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import { DayBarsColumn } from "Common/UI/Components/Graphs/DayBars";
import {
  MONITORING_OFF_BAR_CLASS_NAME,
  MONITORING_OFF_BAR_COLOR,
  NO_DATA_BAR_COLOR,
  UptimeBarDaySummary,
} from "Common/UI/Components/Graphs/DayUptimeGraph";
import DayUptimeGraphUtil from "Common/Utils/Uptime/DayUptimeGraphUtil";
import MonitorUptimeGraph from "Common/UI/Components/MonitorGraphs/Uptime";
import UptimeBarDayModal from "Common/UI/Components/MonitorGraphs/UptimeBarDayModal";
import Navigation from "Common/UI/Utils/Navigation";
import MonitorUptimeSummaryUtil, {
  UptimeWindowPresentation,
} from "Common/Utils/Monitor/MonitorUptimeSummaryUtil";
import { MAINTENANCE_BAR_CLASS_NAME } from "Common/Utils/StatusPage/HistoryChartBarColors";
import { formatDurationCompactInLanguage } from "Common/Utils/Slo/SloDuration";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ErrorSentence, {
  ErrorInSentence,
} from "Common/UI/Components/ErrorMessage/ErrorSentence";

export interface ComponentProps {
  summary: OverviewSection<MonitorUptimeSummary>;
  incidents: OverviewSection<Array<UptimeBarTooltipIncident>>;
  /*
   * The monitor's scheduled maintenance over the strip's window, banding the
   * days it touched and listed in their tooltips and dialogs beside the
   * incidents. None drawn while it loads, or when it cannot be read.
   */
  maintenance?: OverviewSection<Array<UptimeBarTooltipMaintenance>> | undefined;
  monitorCreatedAt?: Date | undefined;
  onRetry: () => void;
}

const CARD_TITLE: string = translationKey("Uptime history");
/*
 * Grey bars are days nothing was measured: no data, or monitoring off or
 * paused, which is drawn in a lighter grey with stripes and named in the
 * legend (issues #7112, #11433).
 */
const CARD_DESCRIPTION: string = translationKey(
  "One bar per day for the last 90 days, in your time zone. Grey bars are days with no data, or with monitoring off or paused.",
);

/*
 * The legend's name for the striped grey, for what the strip's days were
 * (#11433): left out because monitoring was turned off, because an
 * incident or scheduled maintenance paused the checks, or both.
 */
export const LEFT_OUT_LEGEND_NAMES: {
  monitoringOff: string;
  paused: string;
  monitoringOffOrPaused: string;
} = {
  monitoringOff: translationKey("Monitoring off"),
  paused: translationKey("Paused"),
  monitoringOffOrPaused: translationKey("Monitoring off or paused"),
};

interface StatusModels {
  all: Array<MonitorStatus>;
  downtime: Array<MonitorStatus>;
  byId: Dictionary<MonitorUptimeSummaryStatus>;
}

interface SelectedDay {
  date: Date;
  incidents: Array<UptimeBarTooltipIncident>;
  summary: UptimeBarDaySummary;
}

interface LegendItem {
  key: string;
  name: string;
  color: string;
}

/*
 * The summary ships the project's statuses as plain values; the graph wants
 * MonitorStatus models to name and colour each bucket's durations.
 */
export const toStatusModels: (
  statuses: Array<MonitorUptimeSummaryStatus>,
) => StatusModels = (
  statuses: Array<MonitorUptimeSummaryStatus>,
): StatusModels => {
  const all: Array<MonitorStatus> = [];
  const byId: Dictionary<MonitorUptimeSummaryStatus> = {};

  for (const status of statuses || []) {
    const model: MonitorStatus = new MonitorStatus();
    model._id = status.id.toString();
    model.name = status.name;
    model.isOperationalState = status.isOperationalState;
    model.isOfflineState = status.isOfflineState;

    if (status.priority !== null) {
      model.priority = status.priority;
    }

    // A status with no colour takes the graph's default bar colour.
    if (status.color) {
      model.color = new Color(status.color);
    }

    all.push(model);
    byId[status.id.toString()] = status;
  }

  return {
    all: all,
    downtime: all.filter((status: MonitorStatus) => {
      return !status.isOperationalState;
    }),
    byId: byId,
  };
};

/*
 * The 90-day strip, from the server's per-day aggregate. Days nothing was
 * recorded for are grey and say "No data"; they are never counted as up.
 */
const MonitorUptimeHistoryCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * The strip's names, its tooltip and its day dialog in the reader's
   * language: they read English in every language until #11433.
   */
  const uptimeHistoryLabels: UptimeHistoryLabels = useMemo(() => {
    return getUptimeHistoryLabels(translator);
  }, [translator]);
  const summary: MonitorUptimeSummary | null = props.summary.value;
  const [selectedDay, setSelectedDay] = useState<SelectedDay | null>(null);
  const stripRef: MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);

  /*
   * Memoised on the summary itself, so the graph's day memo is not thrown
   * away every time this card re-renders (opening the day dialog, a poll
   * that did not reload uptime).
   */
  const statusModels: StatusModels = useMemo(() => {
    return toStatusModels(summary?.statuses || []);
  }, [summary]);

  const window90: MonitorUptimeWindowTotal | undefined = useMemo(() => {
    if (!summary) {
      return undefined;
    }

    return (
      MonitorUptimeSummaryUtil.getWindow(
        summary,
        MonitorUptimeWindowKey.Last90Days,
      ) ||
      MonitorUptimeSummaryUtil.sumBuckets({
        key: MonitorUptimeWindowKey.Last90Days,
        buckets: summary.buckets,
        startDate: summary.startDate,
        endDate: summary.endDate,
      })
    );
  }, [summary]);

  const stripKey: string = summary ? summary.monitorId.toString() : "";

  /*
   * Whether the strip should stay at today, and the scrollLeft this card
   * last set itself, so the scroll event that setting fires is not taken
   * for the reader scrolling away.
   */
  const isPinnedToTodayRef: MutableRefObject<boolean> = useRef<boolean>(true);
  const ownScrollLeftRef: MutableRefObject<number | null> = useRef<
    number | null
  >(null);

  /*
   * On a phone the strip scrolls sideways inside the card. Start it at the
   * right-hand end, so the first thing visible is today, not three months
   * ago.
   *
   * Setting it once on mount is not enough. The dashboard compiles Tailwind
   * classes in the browser, after React's layout effects, so on the first
   * overview after a page load the strip's min-w-[36rem] has no CSS yet: the
   * bars fit, there is nothing to scroll, and the strip then widens and
   * stays at the oldest day. So it is observed, and kept at today whenever
   * the strip or its content changes size, until the reader scrolls it.
   */
  useLayoutEffect(() => {
    const strip: HTMLDivElement | null = stripRef.current;

    if (!strip) {
      return undefined;
    }

    isPinnedToTodayRef.current = true;

    const scrollToToday: () => void = (): void => {
      if (!isPinnedToTodayRef.current) {
        return;
      }

      strip.scrollLeft = strip.scrollWidth;
      ownScrollLeftRef.current = strip.scrollLeft;
    };

    scrollToToday();

    if (typeof ResizeObserver === "undefined") {
      return undefined;
    }

    const observer: ResizeObserver = new ResizeObserver(() => {
      scrollToToday();
    });

    observer.observe(strip);

    if (strip.firstElementChild) {
      observer.observe(strip.firstElementChild);
    }

    return () => {
      observer.disconnect();
    };
  }, [stripKey]);

  const onStripScroll: () => void = (): void => {
    const strip: HTMLDivElement | null = stripRef.current;

    // The echo of the card's own scroll, not the reader.
    if (!strip || strip.scrollLeft === ownScrollLeftRef.current) {
      return;
    }

    ownScrollLeftRef.current = null;

    // Scrolling back to the end pins it to today again.
    isPinnedToTodayRef.current =
      strip.scrollLeft >= strip.scrollWidth - strip.clientWidth - 1;
  };

  const navigateToIncident: (incidentId: string) => void = (
    incidentId: string,
  ): void => {
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.INCIDENT_VIEW] as Route, {
        modelId: new ObjectID(incidentId),
      }),
    );
  };

  const navigateToMaintenance: (maintenanceId: string) => void = (
    maintenanceId: string,
  ): void => {
    Navigation.navigate(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW] as Route,
        {
          modelId: new ObjectID(maintenanceId),
        },
      ),
    );
  };

  const maintenanceEvents: Array<UptimeBarTooltipMaintenance> =
    props.maintenance?.value || [];

  if (!summary) {
    if (props.summary.status === "forbidden") {
      return (
        <Card title={CARD_TITLE} description={CARD_DESCRIPTION}>
          <SloOverviewEmptyState
            dataTestId="monitor-uptime-forbidden"
            icon={IconProp.Lock}
            title="Uptime history is hidden"
            description="You need permission to read this monitor's status timeline."
          />
        </Card>
      );
    }

    if (props.summary.status === "error") {
      return (
        <Card title={CARD_TITLE} description={CARD_DESCRIPTION}>
          <SloOverviewEmptyState
            dataTestId="monitor-uptime-error"
            icon={IconProp.Alert}
            tone="warning"
            title="Couldn't load uptime history"
            description={
              /*
               * Why it failed and what to do next in the reader's language,
               * as the card's refresh line says it: a gateway's 502 never
               * reads "Error connecting to server.", and a server failure's
               * reference has its copy button (#7307).
               */
              <ErrorInSentence
                message={props.summary.error}
                showWhereToLook={true}
              />
            }
            actions={
              <Button
                title="Try again"
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                onClick={props.onRetry}
              />
            }
          />
        </Card>
      );
    }

    return (
      <Card title={CARD_TITLE} description={CARD_DESCRIPTION}>
        <div
          data-testid="monitor-uptime-skeleton"
          className="h-20 animate-pulse rounded bg-gray-200"
        />
      </Card>
    );
  }

  const presentation90: UptimeWindowPresentation | null =
    MonitorUptimeSummaryUtil.getWindowPresentation({
      window: window90,
      downtimeStatusIds: MonitorUptimeSummaryUtil.getDowntimeStatusIds(
        summary.statuses,
      ),
      isPausedNow: false,
      translator: translator,
    });

  let rightElement: ReactElement | undefined = undefined;

  if (presentation90 && presentation90.kind === "NoData") {
    rightElement = (
      <p
        data-testid="monitor-uptime-90d"
        className="text-sm font-medium text-gray-500"
      >
        {translator.translateText("No data yet")}
      </p>
    );
  } else if (presentation90) {
    /*
     * The figure describes the time that was recorded. A monitor created
     * twelve days ago has twelve days of it, so naming 90 days would claim
     * a period the percentage never covered.
     */
    rightElement = (
      <p
        data-testid="monitor-uptime-90d"
        className="text-sm font-semibold tabular-nums text-gray-900"
      >
        {writeFigureInLanguage(presentation90.valueText, translator.language)}{" "}
        <span className="font-normal text-gray-500">
          {presentation90.isPartial
            ? translator.translateTemplate("measured over {{duration}}", {
                duration: formatDurationCompactInLanguage(
                  presentation90.coveredSeconds,
                  translator.language,
                ),
              })
            : translator.translateText("over 90 days")}
        </span>
      </p>
    );
  }

  // Only statuses the monitor actually spent time in belong in the legend.
  const legendItems: Array<LegendItem> = [];

  const durations: Array<UptimeStatusDuration> =
    window90?.statusDurations || [];

  for (const duration of durations) {
    if (!(duration.seconds > 0)) {
      continue;
    }

    const statusId: string = duration.monitorStatusId.toString();
    const status: MonitorUptimeSummaryStatus | undefined =
      statusModels.byId[statusId];

    legendItems.push({
      key: statusId,
      name: status?.name || translator.translateTemplate("Unknown status"),
      color: status?.color || Green.toString(),
    });
  }

  /*
   * A day nothing was checked on because monitoring was off (issue #7112),
   * or because a pause left it out (#11433): its bar is the monitoring-off
   * grey, and the legend names it for what those days were.
   */
  const leftOutDays: Array<UptimeDayBucket> = summary.buckets.filter(
    (bucket: UptimeDayBucket): boolean => {
      return DayUptimeGraphUtil.isMonitoringOffDay({
        hasEvents: bucket.coveredSeconds > 0,
        monitoringOffSeconds: bucket.monitoringOffSeconds,
      });
    },
  );
  const hasMonitoringOffDay: boolean = leftOutDays.length > 0;
  const pausedDayCount: number = leftOutDays.filter(
    (bucket: UptimeDayBucket): boolean => {
      return DayUptimeGraphUtil.readLeftOutTime(bucket).isNamedPaused;
    },
  ).length;
  const leftOutLegendName: string =
    pausedDayCount === 0
      ? LEFT_OUT_LEGEND_NAMES.monitoringOff
      : pausedDayCount === leftOutDays.length
        ? LEFT_OUT_LEGEND_NAMES.paused
        : LEFT_OUT_LEGEND_NAMES.monitoringOffOrPaused;

  const monitorCreatedAt: Date | undefined = props.monitorCreatedAt
    ? OneUptimeDate.fromString(props.monitorCreatedAt)
    : undefined;
  const isYoungMonitor: boolean = Boolean(
    monitorCreatedAt &&
      monitorCreatedAt.getTime() > summary.startDate.getTime(),
  );
  const areIncidentMarkersUnavailable: boolean =
    !props.incidents.value &&
    (props.incidents.status === "error" ||
      props.incidents.status === "forbidden");
  const areMaintenanceMarkersUnavailable: boolean = Boolean(
    props.maintenance &&
      !props.maintenance.value &&
      (props.maintenance.status === "error" ||
        props.maintenance.status === "forbidden"),
  );

  return (
    <Card
      title={CARD_TITLE}
      description={CARD_DESCRIPTION}
      rightElement={rightElement}
    >
      <div>
        {/*
         * Left to right in every language, as every chart's time runs, and
         * so the strip's scroll position keeps today in sight on a phone.
         */}
        <div
          ref={stripRef}
          data-testid="monitor-uptime-strip"
          className="overflow-x-auto pb-1"
          dir="ltr"
          onScroll={onStripScroll}
        >
          <div className="min-w-[36rem] sm:min-w-0">
            <DayBarsColumn
              barCount={
                DayUptimeGraphUtil.getDays({
                  startDate: summary.startDate,
                  endDate: summary.endDate,
                  timezone: summary.timezone,
                }).length
              }
            >
              <MonitorUptimeGraph
                items={[]}
                labels={uptimeHistoryLabels}
                uptimeBuckets={summary.buckets}
                monitorStatuses={statusModels.all}
                downtimeMonitorStatuses={statusModels.downtime}
                defaultBarColor={Green}
                startDate={summary.startDate}
                endDate={summary.endDate}
                /*
                 * The zone the days were cut in, the reader's own from their
                 * settings: cut again in the browser's, a bar paired with a
                 * piece of two days, and one was left with none.
                 */
                uptimeTimezone={summary.timezone}
                incidents={props.incidents.value || []}
                onIncidentClick={navigateToIncident}
                maintenanceEvents={maintenanceEvents}
                onMaintenanceClick={navigateToMaintenance}
                onBarClick={(
                  date: Date,
                  incidents: Array<UptimeBarTooltipIncident>,
                  daySummary: UptimeBarDaySummary,
                ) => {
                  setSelectedDay({
                    date: date,
                    incidents: incidents,
                    summary: daySummary,
                  });
                }}
              />
              {/*
               * The dates scroll with the bars. On a phone the strip starts at
               * today, so a first-day label outside it would sit under a bar
               * from weeks later.
               */}
              <div className="mt-2 flex justify-between text-xs text-gray-500">
                {/*
                 * In the reader's language and digits ("۳۰ ژوئیه"), as every
                 * other date on the page, read from that language's side, and
                 * on the clock the day bars were cut by.
                 */}
                <span dir="auto">
                  {OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
                    date: summary.startDate,
                    format: "MMM D",
                    timezone: summary.timezone,
                  })}
                </span>
                <span>{translator.translateText("Today")}</span>
              </div>
            </DayBarsColumn>
          </div>
        </div>

        <ul
          aria-label={translator.translateText("Legend")}
          className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-gray-600"
        >
          {legendItems.map((item: LegendItem) => {
            return (
              <li key={item.key} className="inline-flex items-center gap-1.5">
                <MonitorStatusDot color={item.color} />
                {item.name}
              </li>
            );
          })}
          <li className="inline-flex items-center gap-1.5">
            <MonitorStatusDot color={NO_DATA_BAR_COLOR.toString()} />
            {translator.translateText("No data")}
          </li>
          {hasMonitoringOffDay ? (
            <li
              className="inline-flex items-center gap-1.5"
              data-testid="monitor-uptime-legend-monitoring-off"
            >
              {/*
               * A small bar drawn by the strip's own class over its own
               * grey, so the key and the days it names never drift apart.
               */}
              <span
                aria-hidden="true"
                className={`${MONITORING_OFF_BAR_CLASS_NAME} inline-block h-3 w-2 rounded-sm`}
                style={{
                  backgroundColor: MONITORING_OFF_BAR_COLOR.toString(),
                }}
              />
              {/*
               * The Status Timeline's word for the same time on this page,
               * in the reader's language: monitoring off, paused, or both.
               */}
              {translator.translateText(leftOutLegendName)}
            </li>
          ) : (
            <></>
          )}
          {maintenanceEvents.length > 0 ? (
            <li
              className="inline-flex items-center gap-1.5"
              data-testid="monitor-uptime-legend-maintenance"
            >
              {/*
               * A small bar wearing the band, drawn by the strip's own class,
               * so the key and the bars it names can never drift apart.
               */}
              <span
                aria-hidden="true"
                className={`${MAINTENANCE_BAR_CLASS_NAME} relative inline-block h-3 w-2 overflow-hidden rounded-sm`}
                style={{
                  backgroundColor: "var(--ou-border-strong, #d1d5db)",
                }}
              />
              {translator.translateText("Scheduled maintenance")}
            </li>
          ) : (
            <></>
          )}
        </ul>

        <div
          data-testid="monitor-uptime-footnote"
          className="mt-3 border-t border-gray-100 pt-3 text-xs text-gray-500"
        >
          <p>
            {translator.translateText(
              "Downtime counts time in every status that isn't marked operational.",
            )}
          </p>
          {isYoungMonitor && monitorCreatedAt ? (
            <p className="mt-1">
              <TranslatedSentence
                template="This monitor was created {{time}}; earlier days have no data."
                slots={{ time: <RelativeTime date={monitorCreatedAt} /> }}
              />
            </p>
          ) : (
            <></>
          )}
          {areIncidentMarkersUnavailable ? (
            <p className="mt-1">
              {translator.translateText("Incident markers are unavailable.")}
            </p>
          ) : (
            <></>
          )}
          {areMaintenanceMarkersUnavailable ? (
            <p
              className="mt-1"
              data-testid="monitor-uptime-maintenance-unavailable"
            >
              {translator.translateText("Maintenance markers are unavailable.")}
            </p>
          ) : (
            <></>
          )}
          {summary.isComplete === false ? (
            <p className="mt-1">
              {summary.completeFrom
                ? translator.translateTemplate(
                    "History before {{date}} is incomplete.",
                    {
                      date: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                        summary.completeFrom,
                        true,
                      ),
                    },
                  )
                : translator.translateText(
                    "Part of this history is incomplete.",
                  )}
            </p>
          ) : (
            <></>
          )}
          {props.summary.refreshError ? (
            <p className="mt-1">
              <ErrorSentence
                template="Couldn't refresh the uptime history. {{error}}"
                error={props.summary.refreshError || ""}
              />
            </p>
          ) : (
            <></>
          )}
        </div>

        {selectedDay ? (
          <UptimeBarDayModal
            date={selectedDay.date}
            incidents={selectedDay.incidents}
            uptimePercent={selectedDay.summary.uptimePercent}
            hasEvents={selectedDay.summary.hasEvents}
            statusDurations={selectedDay.summary.statusDurations}
            monitoringOffSeconds={selectedDay.summary.monitoringOffSeconds}
            pausedSeconds={selectedDay.summary.pausedSeconds}
            pausedBy={selectedDay.summary.pausedBy}
            labels={uptimeHistoryLabels}
            maintenanceEvents={selectedDay.summary.maintenanceEvents}
            onMaintenanceClick={navigateToMaintenance}
            onIncidentClick={navigateToIncident}
            onClose={() => {
              setSelectedDay(null);
            }}
          />
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

export default MonitorUptimeHistoryCard;
