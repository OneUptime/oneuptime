import PageComponentProps from "../../PageComponentProps";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import { formatUptimePercent } from "../../../Components/NetworkSite/SiteMapViewModel";
import { Gray500 } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SiteUptimeUtil, {
  DailyUptimeEntry,
  SiteMaintenanceWindow,
  SiteStatusTimelineRow,
  SiteUptimeMeasurement,
} from "Common/Utils/NetworkSite/SiteUptimeUtil";
import fetchSiteMaintenanceWindows from "../../../Components/NetworkSite/SiteMaintenanceWindows";
import SiteDailyUptimeStrip from "../../../Components/NetworkSite/SiteDailyUptimeStrip";
import { NETWORK_SITE_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/NetworkSiteMetricDescriptions";
import NetworkSiteStatusTimeline from "Common/Models/DatabaseModels/NetworkSiteStatusTimeline";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import ModelStatusTimeline from "Common/UI/Components/StatusTimeline/ModelStatusTimeline";
import StatusTimelineViewSwitch, {
  StatusTimelineView,
  useStatusTimelineView,
} from "Common/UI/Components/StatusTimeline/StatusTimelineView";
import TimeRange from "Common/Types/Time/TimeRange";
import { JSONObject } from "Common/Types/JSON";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import {
  getStateTimelineDurationColumn,
  getStateTimelineEndsAtColumn,
} from "Common/UI/Components/StateTimeline/StateTimelineColumns";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import FieldType from "Common/UI/Components/Types/FieldType";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

const UPTIME_WINDOWS_IN_DAYS: Array<number> = [1, 7, 30, 90];

/*
 * How serious a site's status is, for its timeline: its priority (higher is
 * worse), so a cluster of short changes shows the worst of them.
 */
const getSiteStatusRank: (state: JSONObject) => number | undefined = (
  state: JSONObject,
): number | undefined => {
  return typeof state["priority"] === "number" ? state["priority"] : undefined;
};
const DAILY_STRIP_DAYS: number = 30;

/*
 * Status history for one site: uptime percentages over four windows
 * (computed with the same SiteUptimeUtil the rollup engine's consumers
 * use), a day-by-day strip for the last thirty, then every status change the
 * rollup engine recorded.
 *
 * The one-day window and the strip exist for the same reason: a 30-day
 * average cannot show a bad day. A whole day of outage moves it by 3.3
 * points, which reads as noise next to a genuinely healthy month.
 *
 * Every figure here excludes scheduled maintenance covering this site,
 * whether the window was attached to the site itself or to one of its
 * ancestors.
 */
const NetworkSiteStatusTimelinePage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [uptimeByWindow, setUptimeByWindow] = useState<Record<
    number,
    number
  > | null>(null);
  const [dailyEntries, setDailyEntries] = useState<Array<DailyUptimeEntry>>([]);

  const fetchUptime: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const windowEnd: Date = OneUptimeDate.getCurrentDate();
      /*
       * The longest window any figure on this page measures. Both the
       * timeline rows and the maintenance windows are fetched over it once,
       * then each shorter window is computed from the same rows.
       */
      const longestWindowInDays: number = Math.max(
        ...UPTIME_WINDOWS_IN_DAYS,
        DAILY_STRIP_DAYS,
      );
      const windowStart: Date =
        OneUptimeDate.getSomeDaysAgo(longestWindowInDays);

      const [timeline, maintenanceWindows]: [
        ListResult<NetworkSiteStatusTimeline>,
        Array<SiteMaintenanceWindow>,
      ] = await Promise.all([
        ModelAPI.getList<NetworkSiteStatusTimeline>({
          modelType: NetworkSiteStatusTimeline,
          query: {
            siteId: modelId.toString(),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            startsAt: true,
            endsAt: true,
            monitorStatus: {
              _id: true,
              priority: true,
              isOperationalState: true,
            },
          },
          sort: {
            startsAt: SortOrder.Descending,
          },
        }),
        /*
         * Ancestry is resolved server-side (a window on this site's Region
         * covers it too), so this needs nothing else from the site row. A
         * failure must not take the uptime figures with it — it degrades to
         * "no windows", exactly what this page showed before maintenance
         * could be attached to a site.
         */
        fetchSiteMaintenanceWindows({
          siteId: modelId,
          windowStart: windowStart,
          windowEnd: windowEnd,
        }).catch((): Array<SiteMaintenanceWindow> => {
          return [];
        }),
      ]);

      if (timeline.data.length === 0) {
        // No history yet — leave the stat row and the strip hidden.
        setUptimeByWindow(null);
        setDailyEntries([]);
        return;
      }

      const rows: Array<SiteStatusTimelineRow> = timeline.data.map(
        (row: NetworkSiteStatusTimeline): SiteStatusTimelineRow => {
          return {
            monitorStatusId: row.monitorStatus?._id?.toString() || "",
            startsAt: row.startsAt as Date,
            endsAt: (row.endsAt as Date | undefined) || null,
            priority: (row.monitorStatus?.priority as number) || 0,
            isOperationalState: Boolean(row.monitorStatus?.isOperationalState),
          };
        },
      );

      const computed: Record<number, number> = {};

      for (const days of UPTIME_WINDOWS_IN_DAYS) {
        /*
         * Trailing 24-hour multiples rather than calendar days, so the
         * "Last 24 Hours" card and the fixed-bucket strip below it cannot
         * disagree by an hour when the clocks move.
         */
        const measurement: SiteUptimeMeasurement = SiteUptimeUtil.measureUptime(
          rows,
          SiteUptimeUtil.trailingWindowStart(windowEnd, days),
          windowEnd,
          maintenanceWindows,
        );
        /*
         * A window with nothing left to measure (all maintenance) is left
         * out of the record entirely, so the card renders a dash instead of
         * claiming a perfect period.
         */
        if (measurement.measuredInMs > 0) {
          computed[days] = measurement.uptimePercent;
        }
      }

      setUptimeByWindow(computed);
      setDailyEntries(
        SiteUptimeUtil.calculateDailyUptime({
          rows: rows,
          days: DAILY_STRIP_DAYS,
          endDate: windowEnd,
          maintenanceWindows: maintenanceWindows,
        }),
      );
    } catch {
      // The stat row is supplementary — the timeline table still renders.
      setUptimeByWindow(null);
      setDailyEntries([]);
    }
  };

  useEffect(() => {
    fetchUptime().catch(() => {
      // handled in fetchUptime.
    });
  }, []);

  /*
   * Every health change as a timeline over a period - the last month first
   * - with the table it used to be one click away.
   */
  const [view, setView] = useStatusTimelineView();

  const viewSwitch: ReactElement = (
    <StatusTimelineViewSwitch
      key="status-timeline-view-switch"
      value={view}
      onChange={setView}
    />
  );

  const dailyUptimeTitle: string = translator.translatePlural(
    {
      one: "Daily Uptime — Last {{count}} Day",
      other: "Daily Uptime — Last {{count}} Days",
    },
    DAILY_STRIP_DAYS,
  );

  return (
    <Fragment>
      {uptimeByWindow && (
        <div className="mb-5 grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
          {UPTIME_WINDOWS_IN_DAYS.map((days: number): ReactElement => {
            const uptime: number | undefined = uptimeByWindow[days];
            return (
              <InfoCard
                key={days}
                title={
                  days === 1
                    ? "Uptime — Last 24 Hours"
                    : translator.translatePlural(
                        {
                          one: "Uptime — Last {{count}} Day",
                          other: "Uptime — Last {{count}} Days",
                        },
                        days,
                      )
                }
                /*
                 * One text for all four windows: it points at "the period
                 * in the title", so it cannot disagree with the card it
                 * sits on.
                 */
                tooltip={NETWORK_SITE_METRIC_DESCRIPTIONS.uptimeWindow}
                value={
                  <div
                    className={`mt-1 text-3xl font-semibold ${
                      uptime !== undefined && uptime < 99
                        ? "text-red-600"
                        : "text-gray-900"
                    }`}
                  >
                    {getFigure(formatUptimePercent(uptime))}
                  </div>
                }
              />
            );
          })}
        </div>
      )}
      {dailyEntries.length > 0 && (
        <div className="mb-5 rounded-lg bg-white p-6 shadow">
          {/*
           * The paragraph below says why the strip exists; the (i) is the
           * legend — what each colour, and the hollow outline, means.
           */}
          <div className="mb-1 flex text-base font-medium text-gray-900">
            <WordsWithInfoTooltip
              className="min-w-0"
              text={dailyUptimeTitle}
              label={dailyUptimeTitle}
              description={NETWORK_SITE_METRIC_DESCRIPTIONS.dailyUptime}
            />
          </div>
          <p className="mb-4 text-sm text-gray-500">
            {translator.translateText(
              "One bar per 24 hours, oldest first. A whole day of downtime only moves the 30-day figure by 3.3 points, so a bad day is easy to miss in the averages above and hard to miss here. Time inside a scheduled maintenance window is excluded from every bar.",
            )}
          </p>
          <SiteDailyUptimeStrip entries={dailyEntries} />
        </div>
      )}
      {view === StatusTimelineView.Timeline ? (
        <ModelStatusTimeline<NetworkSiteStatusTimeline>
          modelType={NetworkSiteStatusTimeline}
          id="network-site-status-timeline"
          name="Site Status Timeline"
          title="Status Timeline"
          description="Every health change this site's rollup recorded — when it entered each status and for how long."
          headerElement={viewSwitch}
          query={{ siteId: modelId }}
          stateColumn="monitorStatus"
          stateSelect={{ priority: true }}
          getStateRank={getSiteStatusRank}
          defaultRange={TimeRange.PAST_ONE_MONTH}
          showShare={true}
          ariaLabel="Status timeline of this site"
          emptyMessage="No status history yet. The timeline fills in as the site's health rollup records changes."
        />
      ) : (
        <></>
      )}
      {view === StatusTimelineView.Table ? (
        <ModelTable<NetworkSiteStatusTimeline>
          modelType={NetworkSiteStatusTimeline}
          id="network-site-status-timeline-table"
          userPreferencesKey="network-site-status-timeline-table"
          query={{ siteId: modelId }}
          isDeleteable={false}
          isEditable={false}
          isCreateable={false}
          isViewable={false}
          showRefreshButton={true}
          name="Site Status Timeline"
          sortBy="startsAt"
          sortOrder={SortOrder.Descending}
          cardProps={{
            title: "Status Timeline",
            description:
              "Every health change this site's rollup recorded — when it entered each status and for how long.",
            rightElement: viewSwitch,
          }}
          noItemsMessage="No status history yet. The timeline fills in as the site's health rollup records changes."
          filters={[
            {
              field: {
                startsAt: true,
              },
              // When a status began, never a message's sender (#8201).
              title: "From (range start)",
              type: FieldType.Date,
            },
          ]}
          selectMoreFields={{
            endsAt: true,
          }}
          columns={[
            {
              field: {
                monitorStatus: {
                  name: true,
                  color: true,
                },
              },
              title: "Status",
              type: FieldType.Entity,
              getElement: (item: NetworkSiteStatusTimeline): ReactElement => {
                if (!item.monitorStatus?.name) {
                  return <TableEmptyValue />;
                }
                return (
                  <Pill
                    text={item.monitorStatus.name}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.MonitorStatus,
                      item.monitorStatus.name,
                    )}
                    color={item.monitorStatus.color || Gray500}
                    size={PillSize.Small}
                  />
                );
              },
            },
            {
              field: {
                startsAt: true,
              },
              title: "From (range start)",
              type: FieldType.DateTime,
            },
            /*
             * The same two columns as every other status timeline - the
             * pulsing "Currently Active" marker and a live duration - in this
             * page's own words, with the marker sized to the status pill.
             */
            getStateTimelineEndsAtColumn<NetworkSiteStatusTimeline>({
              title: "Until",
              indicatorSize: PillSize.Small,
            }),
            getStateTimelineDurationColumn<NetworkSiteStatusTimeline>(),
          ]}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default NetworkSiteStatusTimelinePage;
