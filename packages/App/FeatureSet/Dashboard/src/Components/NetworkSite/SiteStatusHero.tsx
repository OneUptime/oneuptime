import { formatUptimePercent } from "./SiteMapViewModel";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import DeviceStatusUtil, {
  DEVICE_STATUS_SELECT,
  NetworkDeviceStatus,
} from "../NetworkDevice/DeviceStatusUtil";
import { Gray500 } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SiteUptimeUtil, {
  SiteMaintenanceWindow,
  SiteStatusTimelineRow,
  SiteUptimeMeasurement,
} from "Common/Utils/NetworkSite/SiteUptimeUtil";
import fetchSiteMaintenanceWindows from "./SiteMaintenanceWindows";
import { fetchSiteMonitorHealth } from "../Network/NetworkSummaryApi";
import { describeHealthCount } from "./SiteHealth";
import {
  SiteMonitorHealthResponse,
  parseSiteMonitorHealthResponse,
} from "./SiteHierarchyTypes";
import { NETWORK_SITE_METRIC_DESCRIPTIONS } from "../MetricDescriptions/NetworkSiteMetricDescriptions";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkEndpoint from "Common/Models/DatabaseModels/NetworkEndpoint";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkSiteStatusTimeline from "Common/Models/DatabaseModels/NetworkSiteStatusTimeline";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import {
  isRecordNameAsWritten,
  recordNameInSentence,
  translateRecordName,
} from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator, formatInline } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getNetworkSiteTypeName } from "Common/Utils/NetworkSite/SiteTypeName";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import Route from "Common/Types/API/Route";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  ResourceAttentionItem,
  sortResourceAttention,
} from "../ResourcePart/ResourceAttention";
import { ResourceAttentionDialogRead } from "../ResourcePart/ResourceAttentionDialog";
import ResourceAttentionPill from "../ResourcePart/ResourceAttentionPill";
import {
  SITE_CHILD_SITES_LIMIT,
  SITE_DEVICE_NAME_SELECT,
  SITE_DOWN_DEVICES_DESCRIPTION,
  SITE_DOWN_DEVICES_EMPTY,
  SITE_DOWN_DEVICES_HINT,
  SITE_HEALTH_DESCRIPTION,
  SITE_HEALTH_EMPTY,
  SITE_HEALTH_HINT,
  SITE_HEALTH_KINDS,
  SITE_HEALTH_LOAD_FAILED,
  SITE_HEALTH_TITLE,
  SiteChildRow,
  getSiteChildItems,
  getSiteDownDeviceItems,
} from "./SiteDownDevices";
import {
  SITE_DOWN_MONITORS_DESCRIPTION,
  SITE_DOWN_MONITORS_EMPTY,
  SITE_DOWN_MONITORS_TITLE,
  loadSiteDownMonitors,
} from "./SiteDownMonitors";
import { MONITOR_GROUP_STATUS_HINT } from "../MonitorGroup/MonitorGroupStatusReason";

export interface ComponentProps {
  modelId: ObjectID;
}

export interface SiteHeroTileTitleProps {
  title: string;
  // What the tile's value means, in the (i) beside the title.
  description?: string | undefined;
}

/*
 * A hero tile's title, with the (i) that says what the value under it means
 * — what the health is rolled up from, what counts as downtime, and that
 * Devices, Monitors and Endpoints are this site's own while Health covers
 * everything beneath it. Site Type only names something, so it passes no
 * description and gets no (i). The loading skeleton draws no titles, so this
 * is the only branch that needs one.
 *
 * The (i) follows the title's last word on whichever line it ends
 * (WordsWithInfoTooltip, issue #7348), as on a device's hero.
 */
export const SiteHeroTileTitle: FunctionComponent<SiteHeroTileTitleProps> = (
  props: SiteHeroTileTitleProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // A word longer than its tile ("Untergeordnete") is hyphenated in the page's language.
  return (
    <div
      className="hyphens-auto break-words text-sm font-medium text-gray-500"
      data-testid="site-hero-tile-title"
    >
      <WordsWithInfoTooltip
        text={translator.translateText(props.title) || props.title}
        label={props.title}
        description={props.description}
      />
    </div>
  );
};

interface SiteHeroCountsProps {
  // "2 up", "3 operational".
  healthy: string;
  // Those that are not, as a pill that opens which ones; undefined: words say it.
  pill?: ReactElement | undefined;
  // "0 down", drawn while there is no pill.
  words: ReactElement;
}

/*
 * The line under the number of a site's devices, or of its monitors: how
 * many are well, and how many are not. A dot stands between two counts in
 * words. A pill has a frame of its own and no dot before it: where it takes
 * the next line, as "1 offline" does on a phone, the dot was left alone at
 * the end of the first.
 */
const SiteHeroCounts: FunctionComponent<SiteHeroCountsProps> = (
  props: SiteHeroCountsProps,
): ReactElement => {
  const healthy: ReactElement = (
    <span className="font-medium text-emerald-600">{props.healthy}</span>
  );

  if (props.pill) {
    return (
      <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
        {healthy}
        {props.pill}
      </div>
    );
  }

  return (
    <div className="mt-1.5 text-xs">
      {healthy}
      <span className="text-gray-400">
        <InlineSeparator />
      </span>
      {props.words}
    </div>
  );
};

const UPTIME_WINDOW_DAYS: number = 30;
const DAILY_UPTIME_WINDOW_DAYS: number = 1;

/*
 * Status hero for the site Overview: rolled-up health, uptime over the last
 * 24 hours AND the last 30 days from the site's status timeline (same math
 * the map uses — SiteUptimeUtil), device fleet counts, its monitors where it
 * has any (#22009), child sites, and endpoints, all in one strip.
 *
 * Both uptime figures exclude any scheduled maintenance window covering this
 * site. The health chip deliberately does NOT — a unit that is off for a
 * planned cutover still reads Offline, with a badge next to it saying the
 * outage was on the calendar.
 */
const SiteStatusHero: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  interface HeroData {
    site: NetworkSite | null;
    devicesTotal: number;
    devicesUp: number;
    devicesDown: number;
    // The devices that are down, and why: what "N down" opens.
    downDeviceItems: Array<ResourceAttentionItem>;
    // How the monitors at the site are, and which are not operational.
    monitorHealth: SiteMonitorHealthResponse;
    childSiteCount: number;
    endpointCount: number;
    uptimePercent: number | null;
    dailyUptimePercent: number | null;
    isUnderMaintenance: boolean;
  }

  const [data, setData] = useState<HeroData | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchHeroData: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const windowEnd: Date = OneUptimeDate.getCurrentDate();
      const windowStart: Date =
        OneUptimeDate.getSomeDaysAgo(UPTIME_WINDOW_DAYS);

      const [
        site,
        deviceResult,
        childSiteCount,
        endpointCount,
        timeline,
        maintenanceWindows,
        monitorHealth,
      ]: [
        NetworkSite | null,
        ListResult<NetworkDevice>,
        number,
        number,
        ListResult<NetworkSiteStatusTimeline>,
        Array<SiteMaintenanceWindow>,
        SiteMonitorHealthResponse,
      ] = await Promise.all([
        ModelAPI.getItem<NetworkSite>({
          modelType: NetworkSite,
          id: props.modelId,
          select: {
            currentMonitorStatus: {
              name: true,
              color: true,
              // Whether its health needs explaining, and how bad it is.
              isOperationalState: true,
              isOfflineState: true,
            },
            lastRollupAt: true,
            // The type's name: the relation, and the old column as its fallback.
            networkSiteType: {
              name: true,
            },
            siteType: true,
          },
        }),
        ModelAPI.getList<NetworkDevice>({
          modelType: NetworkDevice,
          query: {
            siteId: props.modelId.toString(),
            isArchived: false,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            ...DEVICE_STATUS_SELECT,
            // Which ones are down, by name, when "N down" is pressed.
            ...SITE_DEVICE_NAME_SELECT,
          },
          sort: {},
        }),
        ModelAPI.count<NetworkSite>({
          modelType: NetworkSite,
          query: {
            parentSiteId: props.modelId.toString(),
          },
        }),
        ModelAPI.count<NetworkEndpoint>({
          modelType: NetworkEndpoint,
          query: {
            siteId: props.modelId.toString(),
          },
        }),
        ModelAPI.getList<NetworkSiteStatusTimeline>({
          modelType: NetworkSiteStatusTimeline,
          query: {
            siteId: props.modelId.toString(),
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
         * Resolved server-side, so this needs nothing from the site row and
         * rides in the same batch. A failure must not blank the whole strip
         * — it degrades to "no windows", which is what the hero showed
         * before maintenance could be attached to a site at all.
         */
        fetchSiteMaintenanceWindows({
          siteId: props.modelId,
          windowStart: windowStart,
          windowEnd: windowEnd,
        }).catch((): Array<SiteMaintenanceWindow> => {
          return [];
        }),
        // Nor must this one: without it the site is drawn as one without monitors.
        fetchSiteMonitorHealth(props.modelId).catch(
          (): SiteMonitorHealthResponse => {
            return parseSiteMonitorHealthResponse(undefined);
          },
        ),
      ]);

      let devicesUp: number = 0;
      let devicesDown: number = 0;

      for (const device of deviceResult.data) {
        const status: NetworkDeviceStatus = DeviceStatusUtil.getStatus(device);
        if (status === NetworkDeviceStatus.Up) {
          devicesUp++;
        } else if (status === NetworkDeviceStatus.Down) {
          devicesDown++;
        }
      }

      /*
       * Uptime only means something once the site has rollup history.
       * With zero timeline rows SiteUptimeUtil reports 100%, which would
       * paint an unmonitored site as perfect — show "—" instead.
       */
      let uptimePercent: number | null = null;
      let dailyUptimePercent: number | null = null;
      if (timeline.data.length > 0) {
        const rows: Array<SiteStatusTimelineRow> = timeline.data.map(
          (row: NetworkSiteStatusTimeline): SiteStatusTimelineRow => {
            return {
              monitorStatusId: row.monitorStatus?._id?.toString() || "",
              startsAt: row.startsAt as Date,
              endsAt: (row.endsAt as Date | undefined) || null,
              priority: (row.monitorStatus?.priority as number) || 0,
              isOperationalState: Boolean(
                row.monitorStatus?.isOperationalState,
              ),
            };
          },
        );

        /*
         * measureUptime rather than the scalar form: a period spent entirely
         * inside a maintenance window has nothing to measure, and the scalar
         * has to answer 100 — "100% uptime" on a site that was switched off
         * for the whole month being exactly the misreading this feature
         * exists to remove. Null renders as a dash.
         */
        const monthly: SiteUptimeMeasurement = SiteUptimeUtil.measureUptime(
          rows,
          windowStart,
          windowEnd,
          maintenanceWindows,
        );
        uptimePercent = monthly.measuredInMs > 0 ? monthly.uptimePercent : null;

        /*
         * Exactly 24 hours, not a calendar day — the strip on the Status
         * Timeline page uses fixed buckets and the two must agree.
         */
        const daily: SiteUptimeMeasurement = SiteUptimeUtil.measureUptime(
          rows,
          SiteUptimeUtil.trailingWindowStart(
            windowEnd,
            DAILY_UPTIME_WINDOW_DAYS,
          ),
          windowEnd,
          maintenanceWindows,
        );
        dailyUptimePercent =
          daily.measuredInMs > 0 ? daily.uptimePercent : null;
      }

      setData({
        site: site,
        devicesTotal: deviceResult.count,
        devicesUp: devicesUp,
        devicesDown: devicesDown,
        downDeviceItems: getSiteDownDeviceItems({
          devices: deviceResult.data,
          translator: translator,
          getDeviceRoute: (deviceId: string): Route => {
            return RouteUtil.populateRouteParams(
              RouteMap[PageMap.NETWORK_DEVICE_VIEW] as Route,
              { modelId: new ObjectID(deviceId) },
            );
          },
        }),
        monitorHealth: monitorHealth,
        childSiteCount: childSiteCount,
        endpointCount: endpointCount,
        uptimePercent: uptimePercent,
        dailyUptimePercent: dailyUptimePercent,
        isUnderMaintenance: SiteUptimeUtil.isUnderMaintenanceAt(
          maintenanceWindows,
          windowEnd,
        ),
      });
      setError("");
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    fetchHeroData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    });
  }, []);

  if (isLoading) {
    return (
      <div
        data-testid="site-status-hero-skeleton"
        className="mb-5 rounded-lg bg-white p-6 shadow"
      >
        <div className="grid grid-cols-2 gap-6 sm:grid-cols-3 xl:grid-cols-7">
          {[0, 1, 2, 3, 4, 5, 6].map((index: number) => {
            return (
              <div key={index} className="space-y-2">
                <div className="h-4 w-20 animate-pulse rounded bg-gray-100"></div>
                <div className="h-6 w-24 animate-pulse rounded bg-gray-100"></div>
              </div>
            );
          })}
        </div>
      </div>
    );
  }

  if (error || !data) {
    // The hero is supplementary — the details card below still renders.
    return <></>;
  }

  const lastRollupAt: Date | null = data.site?.lastRollupAt
    ? OneUptimeDate.fromString(data.site.lastRollupAt)
    : null;

  const downDeviceItems: Array<ResourceAttentionItem> = data.downDeviceItems;
  const monitorHealth: SiteMonitorHealthResponse = data.monitorHealth;
  const monitorCount: number = monitorHealth.monitorStats.total;

  // Which monitors are not operational, with why, read when it is asked.
  const loadDownMonitorItems: () => Promise<ResourceAttentionDialogRead> =
    async (): Promise<ResourceAttentionDialogRead> => {
      return await loadSiteDownMonitors({
        health: monitorHealth,
        translator: translator,
        getMonitorRoute: (monitorId: string): Route => {
          return RouteUtil.populateRouteParams(
            RouteMap[PageMap.MONITOR_VIEW] as Route,
            { modelId: new ObjectID(monitorId) },
          );
        },
      });
    };

  // "1 offline", "1 offline · 1 degraded", or none.
  const notOperationalCounts: Array<string> = [
    ...(monitorHealth.monitorStats.down > 0
      ? [
          describeHealthCount(
            "offline",
            monitorHealth.monitorStats.down,
            translator,
          ),
        ]
      : []),
    ...(monitorHealth.monitorStats.degraded > 0
      ? [
          describeHealthCount(
            "degraded",
            monitorHealth.monitorStats.degraded,
            translator,
          ),
        ]
      : []),
  ];

  /*
   * What the health pill opens: the devices the hero holds, its monitors
   * that are not operational and the child sites, read when it is pressed -
   * most urgent first, devices before monitors before sites of the same
   * urgency.
   */
  const loadSiteHealthItems: () => Promise<ResourceAttentionDialogRead> =
    async (): Promise<ResourceAttentionDialogRead> => {
      const [children, downMonitors]: [
        ListResult<NetworkSite>,
        ResourceAttentionDialogRead,
      ] = await Promise.all([
        ModelAPI.getList<NetworkSite>({
          modelType: NetworkSite,
          query: {
            parentSiteId: props.modelId.toString(),
          },
          limit: SITE_CHILD_SITES_LIMIT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            currentMonitorStatus: {
              name: true,
              isOperationalState: true,
              isOfflineState: true,
            },
          },
          sort: {},
        }),
        loadDownMonitorItems(),
      ]);

      const childItems: Array<ResourceAttentionItem> = getSiteChildItems({
        children: children.data.map((child: NetworkSite): SiteChildRow => {
          return {
            id: child._id?.toString() || "",
            name: child.name || "",
            statusName: child.currentMonitorStatus?.name || "",
            isOperationalState: Boolean(
              child.currentMonitorStatus?.isOperationalState,
            ),
            isOfflineState: Boolean(child.currentMonitorStatus?.isOfflineState),
          };
        }),
        translator: translator,
        getSiteRoute: (siteId: string): Route => {
          return RouteUtil.populateRouteParams(
            RouteMap[PageMap.NETWORK_SITE_VIEW] as Route,
            { modelId: new ObjectID(siteId) },
          );
        },
      });

      return {
        items: sortResourceAttention(
          [...downDeviceItems, ...downMonitors.items, ...childItems],
          SITE_HEALTH_KINDS,
        ),
        isTruncated:
          children.count > children.data.length ||
          Boolean(downMonitors.isTruncated),
      };
    };

  return (
    <div
      data-testid="site-status-hero"
      className="mb-5 rounded-lg bg-white p-6 shadow"
    >
      {/* Seven in one row; with its monitors, two even rows of four. */}
      <div
        className={
          monitorCount > 0
            ? "grid grid-cols-2 gap-x-6 gap-y-5 sm:grid-cols-3 xl:grid-cols-4"
            : "grid grid-cols-2 gap-x-6 gap-y-5 sm:grid-cols-3 xl:grid-cols-7"
        }
      >
        <div>
          <SiteHeroTileTitle
            title="Health"
            description={NETWORK_SITE_METRIC_DESCRIPTIONS.health}
          />
          <div className="mt-1.5">
            {data.site?.currentMonitorStatus?.name &&
            data.site.currentMonitorStatus.isOperationalState === false ? (
              /*
               * An Offline or Degraded site opens what is not operational
               * under it (#9596): its devices that are down, its monitors
               * and its child sites that are not operational, read when it is
               * pressed.
               */
              <ResourceAttentionPill
                label={translateRecordName(
                  translator,
                  StateListType.MonitorStatus,
                  data.site.currentMonitorStatus.name,
                )}
                tone={
                  data.site.currentMonitorStatus.isOfflineState
                    ? "danger"
                    : "warning"
                }
                testId="site-hero-health-why"
                hint={SITE_HEALTH_HINT}
                dialog={{
                  title: translator.translateTemplate(SITE_HEALTH_TITLE, {
                    status: recordNameInSentence(
                      StateListType.MonitorStatus,
                      data.site.currentMonitorStatus.name,
                      { inSentence: true },
                    ),
                  }),
                  description: SITE_HEALTH_DESCRIPTION,
                  load: loadSiteHealthItems,
                  emptyMessage: SITE_HEALTH_EMPTY,
                  whatFailed: SITE_HEALTH_LOAD_FAILED,
                }}
              />
            ) : data.site?.currentMonitorStatus?.name ? (
              <Pill
                text={data.site.currentMonitorStatus.name}
                isUserContent={isRecordNameAsWritten(
                  StateListType.MonitorStatus,
                  data.site.currentMonitorStatus.name,
                )}
                color={data.site.currentMonitorStatus.color || Gray500}
                size={PillSize.Normal}
              />
            ) : (
              <span className="text-sm text-gray-500">
                {translator.translateText("No data yet")}
              </span>
            )}
            {/*
             * The chip above still reads whatever the rollup says, planned
             * work included, because someone looking at this page needs to
             * know the site is off right now. This badge is what says the
             * outage was scheduled — and that the uptime figures beside it
             * have already discounted it.
             */}
            {data.isUnderMaintenance && (
              <Pill
                text="In maintenance"
                tone={PillTone.Warning}
                tooltip="A scheduled maintenance window covers this site right now. Its downtime is excluded from the uptime percentages."
                className="ml-2"
              />
            )}
          </div>
          {lastRollupAt && (
            <div
              className="mt-1.5 text-xs text-gray-500"
              title={OneUptimeDate.getDateAsLocalFormattedString(lastRollupAt)}
            >
              {translator.translateTemplate("Rolled up {{time}}", {
                time: OneUptimeDate.fromNow(lastRollupAt),
              })}
            </div>
          )}
        </div>

        <div>
          <SiteHeroTileTitle
            title={translator.translateTemplate("Uptime ({{hours}}h)", {
              hours: translator.formatNumber(DAILY_UPTIME_WINDOW_DAYS * 24),
            })}
            description={NETWORK_SITE_METRIC_DESCRIPTIONS.uptime24h}
          />
          <div
            className="mt-1.5 text-2xl font-semibold text-gray-900"
            data-testid="site-hero-daily-uptime"
          >
            {getFigure(formatUptimePercent(data.dailyUptimePercent))}
          </div>
          <div className="mt-1.5 text-xs text-gray-500">
            {translator.translateText("Last 24 hours")}
          </div>
        </div>

        <div>
          <SiteHeroTileTitle
            title={translator.translateTemplate("Uptime ({{days}}d)", {
              days: translator.formatNumber(UPTIME_WINDOW_DAYS),
            })}
            description={NETWORK_SITE_METRIC_DESCRIPTIONS.uptime30d}
          />
          <div className="mt-1.5 text-2xl font-semibold text-gray-900">
            {getFigure(formatUptimePercent(data.uptimePercent))}
          </div>
          <div className="mt-1.5 text-xs text-gray-500">
            {translator.translateText("Maintenance excluded")}
          </div>
        </div>

        <div>
          <SiteHeroTileTitle
            title="Devices"
            description={NETWORK_SITE_METRIC_DESCRIPTIONS.devices}
          />
          <div className="mt-1.5 text-2xl font-semibold text-gray-900">
            {translator.formatNumber(data.devicesTotal)}
          </div>
          {data.devicesTotal > 0 && (
            <SiteHeroCounts
              healthy={translator.translateTemplate("{{count}} up", {
                count: translator.formatNumber(data.devicesUp),
              })}
              pill={
                /*
                 * "2 down" opens which two and why (#9596): the devices the
                 * hero has read already, each a step from its page.
                 */
                data.devicesDown > 0 && data.downDeviceItems.length > 0 ? (
                  <ResourceAttentionPill
                    label={translator.translateTemplate("{{count}} down", {
                      count: translator.formatNumber(data.devicesDown),
                    })}
                    tone="danger"
                    testId="site-hero-devices-down"
                    hint={SITE_DOWN_DEVICES_HINT}
                    dialog={{
                      title: translator.translatePlural(
                        {
                          one: "{{count}} device down",
                          other: "{{count}} devices down",
                        },
                        data.downDeviceItems.length,
                      ),
                      description: SITE_DOWN_DEVICES_DESCRIPTION,
                      items: data.downDeviceItems,
                      emptyMessage: SITE_DOWN_DEVICES_EMPTY,
                      showKind: false,
                    }}
                  />
                ) : undefined
              }
              words={
                <span
                  className={
                    data.devicesDown > 0
                      ? "font-medium text-red-600"
                      : "text-gray-500"
                  }
                >
                  {translator.translateTemplate("{{count}} down", {
                    count: translator.formatNumber(data.devicesDown),
                  })}
                </span>
              }
            />
          )}
        </div>

        {monitorCount > 0 ? (
          <div data-testid="site-hero-monitors">
            <SiteHeroTileTitle
              title="Monitors"
              description={NETWORK_SITE_METRIC_DESCRIPTIONS.monitors}
            />
            <div className="mt-1.5 text-2xl font-semibold text-gray-900">
              {translator.formatNumber(monitorCount)}
            </div>
            <SiteHeroCounts
              healthy={describeHealthCount(
                "operational",
                monitorHealth.monitorStats.healthy,
                translator,
              )}
              pill={
                // "1 offline" opens which one and why, as "2 down" does.
                notOperationalCounts.length > 0 ? (
                  <ResourceAttentionPill
                    label={formatInline(notOperationalCounts, translator)}
                    tone={
                      monitorHealth.monitorStats.down > 0 ? "danger" : "warning"
                    }
                    testId="site-hero-monitors-down"
                    hint={MONITOR_GROUP_STATUS_HINT}
                    dialog={{
                      title: translator.translateTemplate(
                        SITE_DOWN_MONITORS_TITLE,
                      ),
                      description: SITE_DOWN_MONITORS_DESCRIPTION,
                      load: loadDownMonitorItems,
                      emptyMessage: SITE_DOWN_MONITORS_EMPTY,
                      showKind: false,
                    }}
                  />
                ) : undefined
              }
              words={
                <span className="text-gray-500">
                  {describeHealthCount("offline", 0, translator)}
                </span>
              }
            />
          </div>
        ) : (
          <></>
        )}

        <div>
          <SiteHeroTileTitle
            title="Child Sites"
            description={NETWORK_SITE_METRIC_DESCRIPTIONS.childSites}
          />
          <div className="mt-1.5 text-2xl font-semibold text-gray-900">
            {translator.formatNumber(data.childSiteCount)}
          </div>
        </div>

        <div>
          <SiteHeroTileTitle
            title="Discovered Devices"
            description={NETWORK_SITE_METRIC_DESCRIPTIONS.endpoints}
          />
          <div className="mt-1.5 text-2xl font-semibold text-gray-900">
            {translator.formatNumber(data.endpointCount)}
          </div>
        </div>

        <div>
          <SiteHeroTileTitle title="Site Type" />
          <div className="mt-1.5 text-sm text-gray-900">
            {data.site ? getNetworkSiteTypeName(data.site) : <EmptyValue />}
          </div>
        </div>
      </div>
    </div>
  );
};

export default SiteStatusHero;
