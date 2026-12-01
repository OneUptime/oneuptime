import { Green } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import MonitorUptimeGraph from "Common/UI/Components/MonitorGraphs/Uptime";
import UptimeUtil from "Common/UI/Components/MonitorGraphs/UptimeUtil";
import UptimeBarDayModal from "Common/UI/Components/MonitorGraphs/UptimeBarDayModal";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import { UptimeDayBucket } from "Common/Types/StatusPage/UptimeDailyAggregate";
import { MergedDowntimeTotals } from "Common/Types/StatusPage/MergedDowntimeTotals";
import UptimeDailyAggregateUtil from "Common/Utils/StatusPage/UptimeDailyAggregateUtil";
import MonitorStatusTimelne from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import StatusPageHistoryChartBarColorRule from "Common/Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import UptimePrecision from "Common/Types/StatusPage/UptimePrecision";
import UptimeBarTooltipIncident from "Common/Types/Monitor/UptimeBarTooltipIncident";
import UptimeBarTooltipMaintenance from "Common/Types/Monitor/UptimeBarTooltipMaintenance";
import UptimeHistoryLabels from "Common/Types/Monitor/UptimeHistoryLabels";
import { UptimeBarDaySummary } from "Common/UI/Components/Graphs/DayUptimeGraph";
import Pill from "Common/UI/Components/Pill/Pill";
import UptimeMaintenanceUtil from "Common/Utils/Uptime/UptimeMaintenanceUtil";
import { MAINTENANCE_MARK_COLOR } from "Common/Utils/StatusPage/HistoryChartBarColors";
import StatusPageGroupNestingLayoutUtil from "Common/Utils/StatusPage/GroupNestingLayout";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatUptimePercentFigure } from "../../Utils/UptimeFigure";
import { translateStatusName } from "../../Utils/StatusTranslation";
import { StateListType } from "Common/Utils/StateOrder";
import { getStatusTextProps } from "Common/UI/Utils/StatusColorStyle";
import { NOT_MONITORED_STATUS_COLOR } from "Common/Utils/StatusPage/FrozenMonitorResources";

export interface ComponentProps {
  monitorName: string;
  description?: string | undefined;
  tooltip?: string | undefined;
  currentStatus: MonitorStatus;
  monitorStatusTimeline: Array<MonitorStatusTimelne>;
  startDate: Date;
  endDate: Date;
  showHistoryChart?: boolean | undefined;
  showCurrentStatus?: boolean | undefined;
  uptimeGraphHeight?: number | undefined;
  className?: string | undefined;
  showUptimePercent: boolean;
  uptimePrecision?: UptimePrecision | undefined;
  statusPageHistoryChartBarColorRules: Array<StatusPageHistoryChartBarColorRule>;
  downtimeMonitorStatuses: Array<MonitorStatus>;
  /*
   * Server-measured per-day coverage for this resource's monitor. Without it
   * the bars cannot tell a quiet day from one whose timeline rows the fetch
   * cap dropped, and paint both with defaultBarColor.
   */
  uptimeBuckets?: Array<UptimeDayBucket> | undefined;
  /*
   * A monitor group's merged downtime from the server: the time at least one
   * of its monitors was down, over the time any of them was recorded, from
   * every row. What the uptime percentage of a monitor-group resource is
   * read from - a group has no buckets of its own. It does not paint the
   * bars.
   */
  mergedDowntime?: MergedDowntimeTotals | undefined;
  /*
   * The zone uptimeBuckets were cut in (UptimeDailyAggregate.timezone). The
   * bars are drawn on that zone's days so each bar is exactly one bucket.
   */
  uptimeTimezone?: string | undefined;
  monitorStatuses?: Array<MonitorStatus> | undefined;
  defaultBarColor: Color;
  uptimeHistoryDays?: number | undefined;
  incidents?: Array<UptimeBarTooltipIncident> | undefined;
  onIncidentClick?: ((incidentId: string) => void) | undefined;
  /*
   * The scheduled maintenance that holds this resource's monitors, as the
   * page shows it (UptimeMaintenanceUtil): listed on the days of its window
   * in the bars' tooltips and dialogs, marking those bars, and while one is
   * in progress, "Under maintenance" beside the resource's name.
   */
  maintenanceEvents?: Array<UptimeBarTooltipMaintenance> | undefined;
  onMaintenanceClick?: ((maintenanceId: string) => void) | undefined;
  /*
   * "90 days ago ... Today" under the bars. Every bar in a block is drawn over
   * the same window, so the overview turns this off and draws the axis once for
   * the whole block instead of once per resource per nesting level. Defaults to
   * on for anything that renders a resource on its own.
   */
  showTimeAxisLabels?: boolean | undefined;
  /*
   * Nothing checks this resource right now: its monitor's monitoring is
   * off, or every monitor of its monitor group has it off (the overview's
   * notMonitoredResourceIds). The status it holds is only what the last
   * check saw, so where the status or the uptime would go, it says Not
   * monitored, in gray.
   */
  isNotMonitored?: boolean | undefined;
  /*
   * One of those that nothing has checked yet (the overview's
   * notMonitoredYetResourceIds, issue #8899): its Operational is only the
   * status every monitor is created in. It says Not monitored yet.
   */
  isNotMonitoredYet?: boolean | undefined;
}

const MonitorOverview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t, i18n } = useTranslation();
  const [selectedDay, setSelectedDay] = useState<Date | null>(null);
  const [selectedDayIncidents, setSelectedDayIncidents] = useState<
    Array<UptimeBarTooltipIncident>
  >([]);
  const [selectedDaySummary, setSelectedDaySummary] =
    useState<UptimeBarDaySummary | null>(null);

  /*
   * Handed to both the strip and the dialog it opens, so a visitor reading a
   * German status page is not read an English date summary by their screen
   * reader.
   */
  const uptimeHistoryLabels: UptimeHistoryLabels = {
    /*
     * Interpolated here rather than from the bar count, and deliberately so.
     * A rolling window of N times 24 hours touches N+1 calendar days, so the
     * strip draws one more bar than the window it covers - and the axis under
     * it already says "N days ago ... Today". The name a screen reader reads
     * out has to agree with the one the page shows, not with the bar count.
     */
    graphLabel: t("uptimeHistory.graphLabel", {
      total: props.uptimeHistoryDays || 90,
    }),
    dayLabel: t("uptimeHistory.dayLabel"),
    dayLabelWithIncidents: t("uptimeHistory.dayLabelWithIncidents"),
    dayLabelNoData: t("uptimeHistory.dayLabelNoData"),
    dayLabelNoDataWithIncidents: t("uptimeHistory.dayLabelNoDataWithIncidents"),
    /*
     * A day nothing checked the resource because monitoring was off (issue
     * #7112), in the page's word for it beside a resource: Not monitored.
     */
    dayLabelMonitoringOff: t("uptimeHistory.dayLabelMonitoringOff"),
    dayLabelMonitoringOffWithIncidents: t(
      "uptimeHistory.dayLabelMonitoringOffWithIncidents",
    ),
    /*
     * A day an incident or scheduled maintenance paused the resource's
     * checks, with no status set for it (#11433): paused, and why, never
     * "not monitored".
     */
    dayLabelPausedByIncident: t("uptimeHistory.dayLabelPausedByIncident"),
    dayLabelPausedByIncidentWithIncidents: t(
      "uptimeHistory.dayLabelPausedByIncidentWithIncidents",
    ),
    dayLabelPausedForMaintenance: t(
      "uptimeHistory.dayLabelPausedForMaintenance",
    ),
    dayLabelPausedForMaintenanceWithIncidents: t(
      "uptimeHistory.dayLabelPausedForMaintenanceWithIncidents",
    ),
    dayLabelPausedByIncidentAndMaintenance: t(
      "uptimeHistory.dayLabelPausedByIncidentAndMaintenance",
    ),
    dayLabelPausedByIncidentAndMaintenanceWithIncidents: t(
      "uptimeHistory.dayLabelPausedByIncidentAndMaintenanceWithIncidents",
    ),
    uptime: t("uptimeHistory.uptime"),
    noMonitoringData: t("uptimeHistory.noMonitoringData"),
    monitoringOffOnThisDay: t("uptimeHistory.monitoringOffOnThisDay"),
    monitoringOffFor: t("uptimeHistory.monitoringOffFor"),
    pausedByIncidentOnThisDay: t("uptimeHistory.pausedByIncidentOnThisDay"),
    pausedForMaintenanceOnThisDay: t(
      "uptimeHistory.pausedForMaintenanceOnThisDay",
    ),
    pausedByIncidentAndMaintenanceOnThisDay: t(
      "uptimeHistory.pausedByIncidentAndMaintenanceOnThisDay",
    ),
    pausedByIncidentFor: t("uptimeHistory.pausedByIncidentFor"),
    pausedForMaintenanceFor: t("uptimeHistory.pausedForMaintenanceFor"),
    pausedByIncidentAndMaintenanceFor: t(
      "uptimeHistory.pausedByIncidentAndMaintenanceFor",
    ),
    incidents: t("uptimeHistory.incidents"),
    noIncidents: t("uptimeHistory.noIncidents"),
    noIncidentsDescription: t("uptimeHistory.noIncidentsDescription"),
    declared: t("uptimeHistory.declared"),
    oneIncidentOnThisDay: t("uptimeHistory.oneIncidentOnThisDay"),
    incidentsOnThisDay: t("uptimeHistory.incidentsOnThisDay"),
    close: t("common.close"),
    scheduledMaintenance: t("uptimeHistory.scheduledMaintenance"),
    dayLabelWithMaintenance: t("uptimeHistory.dayLabelWithMaintenance"),
    oneMaintenanceEvent: t("uptimeHistory.oneMaintenanceEvent"),
    maintenanceEvents: t("uptimeHistory.maintenanceEvents"),
    moreMaintenance: t("uptimeHistory.moreMaintenance"),
  };

  /*
   * Planned work going on right now on this resource. Its status may say
   * Degraded or Offline - whatever the event's Change Monitor Status to put
   * its monitors in - so the name says why.
   */
  const isUnderMaintenance: boolean =
    UptimeMaintenanceUtil.getEventsInProgress(props.maintenanceEvents || [])
      .length > 0;

  const getCurrentStatus: GetReactElementFunction = (): ReactElement => {
    if (
      props.isNotMonitored &&
      (props.showCurrentStatus || props.showUptimePercent)
    ) {
      return (
        <div
          data-testid="resource-not-monitored"
          {...getStatusTextProps(NOT_MONITORED_STATUS_COLOR.toString())}
        >
          {props.isNotMonitoredYet
            ? t("overview.notMonitoredYet")
            : t("overview.notMonitored")}
        </div>
      );
    }

    // if the current status is operational then show uptime Percent.

    let precision: UptimePrecision = UptimePrecision.ONE_DECIMAL;

    if (props.uptimePrecision) {
      precision = props.uptimePrecision;
    }

    if (
      !props.downtimeMonitorStatuses.find((downtimeStatus: MonitorStatus) => {
        return (
          props.currentStatus.id?.toString() === downtimeStatus.id?.toString()
        );
      }) &&
      props.showUptimePercent
    ) {
      /*
       * From the same buckets the bars are painted from, when there are any.
       *
       * monitorStatusTimeline arrives under a 10,000 row cap across every
       * monitor on the page, so on a page with a flapping monitor it holds a
       * few days of the window and a percentage computed from it only sees
       * those days - it read 99.876% for a monitor that was up 99.667% of
       * its sixty days. The buckets are measured from every row.
       */
      /*
       * The server's reading - its buckets have a bucket for every day of
       * the window - is the figure, and one that covers nothing is no
       * figure: the rows would read the time it leaves out (before the
       * monitor's first check, issue #8960, or with monitoring off) as 100%.
       */
      const hasBuckets: boolean = Boolean(
        props.uptimeBuckets && props.uptimeBuckets.length > 0,
      );

      let uptimePercent: number | null = hasBuckets
        ? UptimeDailyAggregateUtil.getUptimePercent({
            buckets: props.uptimeBuckets!,
            downtimeMonitorStatusIds: props.downtimeMonitorStatuses
              .map((status: MonitorStatus) => {
                return status.id?.toString() || "";
              })
              .filter(Boolean),
            precision: precision,
          })
        : null;

      /*
       * A monitor group, from the server's merged figure, for the same
       * reason: it too is measured from every row. A group's rows here are
       * also merged by priority, which lets a later-starting, longer-running
       * row of one monitor cut another monitor's outage short.
       */
      if (!hasBuckets && props.mergedDowntime) {
        uptimePercent = UptimeUtil.calculateUptimePercentOfCoveredSeconds({
          coveredSeconds: props.mergedDowntime.coveredSeconds,
          downtimeSeconds: props.mergedDowntime.downtimeSeconds,
          precision: precision,
        });
      }

      /*
       * Otherwise (no reading from the server at all: one that predates it,
       * or a monitor added after the page's aggregate was cut) measure
       * uptime over the same window the history chart is drawn for.
       * Without this an open (endsAt = null) row that started before the
       * window contributes its whole duration, and the denominator becomes
       * "first event -> now" rather than the window.
       */
      if (!hasBuckets && !props.mergedDowntime) {
        uptimePercent = UptimeUtil.calculateUptimePercentage(
          props.monitorStatusTimeline,
          precision,
          props.downtimeMonitorStatuses,
          {
            startDate: props.startDate,
            endDate: props.endDate,
          },
        );
      }

      const statusColor: string =
        props.currentStatus?.color?.toString() || Green.toString();

      return (
        <div
          className="inline-flex items-center gap-1.5 font-medium tabular-nums"
          {...getStatusTextProps(statusColor)}
        >
          <span
            aria-hidden="true"
            className="h-1.5 w-1.5 flex-shrink-0 rounded-full"
            style={{ backgroundColor: statusColor }}
          />
          <span>
            {/* One phrase, the figure where the reader's language puts it (#8076). */}
            {t("overview.uptimePercent", {
              /*
               * In the page's digits and percent sign (#8292); a dash when
               * nothing was measured, as a group's rollup writes it.
               */
              percent:
                uptimePercent === null
                  ? EMPTY_VALUE_MARK
                  : formatUptimePercentFigure(
                      uptimePercent,
                      i18n.resolvedLanguage || i18n.language || "en",
                    ),
            })}
          </span>
        </div>
      );
    }

    if (props.showCurrentStatus) {
      const statusLabel: string =
        translateStatusName(
          StateListType.MonitorStatus,
          props.currentStatus?.name,
        ) || t("overview.operational");
      const statusColorObj: Color = props.currentStatus?.color || Green;

      if (!props.currentStatus?.isOperationalState) {
        return (
          <Pill
            text={statusLabel}
            isUserContent={true}
            color={statusColorObj}
            style={{ fontSize: "12px" }}
          />
        );
      }

      return (
        <div
          className="inline-flex items-center gap-1.5 font-medium"
          {...getStatusTextProps(statusColorObj.toString())}
        >
          <span
            aria-hidden="true"
            className="h-1.5 w-1.5 flex-shrink-0 rounded-full"
            style={{ backgroundColor: statusColorObj.toString() }}
          />
          <span>{statusLabel}</span>
        </div>
      );
    }

    return <></>;
  };

  return (
    <div className={`status-page-resource-row ${props.className || ""}`}>
      <div>
        {/* Monitor header: keeps resource name and status aligned on one row on phones too */}
        <div
          data-testid="status-page-resource-header"
          className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1"
        >
          {/*
           * The name and its help stay together on their line; the gap, not
           * a margin on the label, spaces "Under maintenance" from them, so
           * when a long name leaves it no room it wraps to the next line
           * flush with the name, not indented under it - and never takes the
           * help's "?" with it, away from the name it explains.
           */}
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <div className="flex min-w-0 items-center">
              {/*
               * Deliberately not larger than a group title: a resource is a leaf
               * of the group hierarchy and must not out-weigh the group heading
               * above it. The class lives in the layout util so that floor is
               * checked against the string that actually renders here.
               */}
              <div
                className={`${StatusPageGroupNestingLayoutUtil.getResourceTitleClassName()} text-gray-900`}
              >
                {props.monitorName}
              </div>
              {props.tooltip && (
                <Tooltip
                  key={1}
                  /*
                   * The status page owner's own words for the resource,
                   * drawn as they wrote them: never looked up (#8226).
                   */
                  text={props.tooltip}
                  isTextUserContent={true}
                >
                  <div className="ml-1">
                    <Icon
                      className="cursor-pointer w-4 h-4 mt-0.5 text-gray-400"
                      icon={IconProp.Help}
                    />
                  </div>
                </Tooltip>
              )}
            </div>
            {/*
             * The product's Pill, in the maintenance blue of the bars'
             * band, with the wrench: its text is a deeper shade of that
             * blue that reads at 4.5:1 on its wash, in both themes.
             */}
            {isUnderMaintenance && (
              <span
                data-testid="resource-under-maintenance"
                className="inline-flex min-w-0 max-w-full"
              >
                <Pill
                  text={t("monitorOverview.underMaintenance")}
                  isUserContent={true}
                  color={MAINTENANCE_MARK_COLOR}
                  icon={IconProp.Wrench}
                  style={{ fontSize: "12px" }}
                />
              </span>
            )}
          </div>
          {/* Status / uptime reading */}
          <div className="shrink-0 text-sm font-medium">
            {getCurrentStatus()}
          </div>
        </div>

        {/* Description: rendered only when present to avoid dead vertical gap */}
        {props.description ? (
          <div className="mt-1 text-xs text-gray-500 sm:text-sm">
            <MarkdownViewer text={props.description} />
          </div>
        ) : null}
      </div>

      {/*
       * Uptime graph: Scrollable on mobile if needed, full width on larger screens.
       * Left to right in every language, oldest day first, as the dates
       * under it read.
       */}
      {props.showHistoryChart && (
        <div className="mt-2.5 w-full overflow-x-auto" dir="ltr">
          <MonitorUptimeGraph
            error={undefined}
            barColorRules={props.statusPageHistoryChartBarColorRules}
            defaultBarColor={props.defaultBarColor}
            downtimeMonitorStatuses={props.downtimeMonitorStatuses}
            uptimeBuckets={props.uptimeBuckets}
            uptimeTimezone={props.uptimeTimezone}
            monitorStatuses={props.monitorStatuses}
            items={props.monitorStatusTimeline || []}
            startDate={props.startDate}
            endDate={props.endDate}
            isLoading={false}
            height={props.uptimeGraphHeight}
            incidents={props.incidents}
            onIncidentClick={props.onIncidentClick}
            maintenanceEvents={props.maintenanceEvents}
            onMaintenanceClick={props.onMaintenanceClick}
            labels={uptimeHistoryLabels}
            onBarClick={(
              date: Date,
              incidents: Array<UptimeBarTooltipIncident>,
              summary: UptimeBarDaySummary,
            ) => {
              setSelectedDay(date);
              setSelectedDayIncidents(incidents);
              setSelectedDaySummary(summary);
            }}
          />
        </div>
      )}

      {/* Time labels: Visible on all screen sizes */}
      {props.showHistoryChart && props.showTimeAxisLabels !== false && (
        <div
          className="status-page-uptime-axis mt-1.5 flex items-center justify-between gap-3 text-xs font-medium text-gray-500"
          dir="ltr"
        >
          <span className="shrink-0">
            {t("monitorOverview.daysAgo", {
              days: props.uptimeHistoryDays || 90,
            })}
          </span>
          <span aria-hidden="true" className="h-px flex-1 bg-gray-200" />
          <span className="shrink-0">{t("monitorOverview.today")}</span>
        </div>
      )}

      {/* Incident detail modal */}
      {selectedDay && (
        <UptimeBarDayModal
          date={selectedDay}
          incidents={selectedDayIncidents}
          uptimePercent={selectedDaySummary?.uptimePercent}
          hasEvents={selectedDaySummary?.hasEvents}
          statusDurations={selectedDaySummary?.statusDurations}
          monitoringOffSeconds={selectedDaySummary?.monitoringOffSeconds}
          pausedSeconds={selectedDaySummary?.pausedSeconds}
          pausedBy={selectedDaySummary?.pausedBy}
          maintenanceEvents={selectedDaySummary?.maintenanceEvents}
          onMaintenanceClick={props.onMaintenanceClick}
          labels={uptimeHistoryLabels}
          timezone={props.uptimeTimezone}
          onIncidentClick={props.onIncidentClick}
          onClose={() => {
            setSelectedDay(null);
            setSelectedDayIncidents([]);
            setSelectedDaySummary(null);
          }}
        />
      )}
    </div>
  );
};

export default MonitorOverview;
