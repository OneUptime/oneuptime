import PageComponentProps from "../../PageComponentProps";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import IoTDeviceModel from "Common/Models/DatabaseModels/IoTDevice";
import Card from "Common/UI/Components/Card/Card";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import PageMap from "../../../Utils/PageMap";
import AgentVersion from "../../../Components/AgentVersion/AgentVersion";
import { AgentKind } from "../../../Components/AgentVersion/AgentKind";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import ResourceConnectionGuideCard from "../../../Components/ResourceConnection/ResourceConnectionGuideCard";
import { getIoTFleetConnectionGuide } from "../../../Components/ResourceConnection/ResourceConnectionGuides";
import Route from "Common/Types/API/Route";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import OneUptimeDate from "Common/Types/Date";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import IconProp from "Common/Types/Icon/IconProp";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import Metric from "Common/Models/AnalyticsModels/Metric";
import ProjectUtil from "Common/UI/Utils/Project";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import AggregateBy from "Common/Types/BaseDatabase/AggregateBy";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import AutoRefreshControl from "../../../Components/TelemetryResource/AutoRefreshControl";
import useAutoRefresh from "../../../Components/TelemetryResource/useAutoRefresh";
import ResourceHeroDescription from "../../../Components/TelemetryResource/ResourceHeroDescription";
import {
  RESOURCE_HERO_CONTROLS_CLASS_NAME,
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_CLASS_NAME,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_CLASS_NAME,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../Components/TelemetryResource/ResourceHeroLayout";
import { getResourceConnectionLabel } from "../../../Components/TelemetryResource/ResourceHeroStatus";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import GoldenMetricTile from "../../../Components/Infrastructure/GoldenMetricTile";
import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import { IOT_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/IoTMetricDescriptions";
import {
  fetchIoTInventoryRows,
  routeParamFromExternalId,
} from "../Utils/IoTDeviceUtils";
// One rule for the Overview, the Devices list, a device's page and the Fleets list.
import { isIoTFleetConnected } from "../Utils/IoTFleetConnection";
import {
  IOT_LOW_BATTERY_PERCENT,
  IoTAtRiskDevice,
  IoTAtRiskReason,
  getIoTAtRiskDevices,
  getIoTOfflineDeviceItems,
} from "../Utils/IoTDeviceAttention";
import { ResourceAttentionItem } from "../../../Components/ResourcePart/ResourceAttention";
import ResourceAttentionPill, {
  ComponentProps as ResourceAttentionPillProps,
} from "../../../Components/ResourcePart/ResourceAttentionPill";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Link from "Common/UI/Components/Link/Link";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

interface GoldenStats {
  /* Latest-window aggregates across the device series in the fleet. */
  onlineDevices: number | null;
  totalDevices: number | null;
  avgBatteryPercent: number | null;
  avgSignalDbm: number | null;
}

/*
 * What the devices-online chip and the Online Devices tile open (#9594):
 * the devices offline, each with when it last reported.
 */
export const IOT_DEVICES_OFFLINE: PluralTemplate = {
  one: "{{count}} offline",
  other: "{{count}} offline",
};
export const IOT_DEVICES_HINT: string = translationKey(
  "Show which devices and why",
);
export const IOT_DEVICES_OFFLINE_TITLE: PluralTemplate = {
  one: "{{count}} device offline",
  other: "{{count}} devices offline",
};
export const IOT_NO_DEVICE_OFFLINE: string = translationKey(
  "Every device is online now.",
);

/*
 * What the Online Devices tile says while the fleet itself is disconnected
 * (#9730): the fleet, not its devices, is what stopped reporting.
 */
export const IOT_FLEET_DISCONNECTED: string =
  translationKey("fleet disconnected");

/*
 * The pill that opens the devices offline, or none while every device the
 * inventory holds is online. A count of offline devices is red: an offline
 * device is critical.
 */
export function getIoTOfflineDevicesPill(data: {
  testId: string;
  items: Array<ResourceAttentionItem>;
  translator: Translator;
}): ResourceAttentionPillProps | undefined {
  if (data.items.length === 0) {
    return undefined;
  }
  return {
    testId: data.testId,
    label: data.translator.translatePlural(
      IOT_DEVICES_OFFLINE,
      data.items.length,
    ),
    tone: "danger",
    hint: IOT_DEVICES_HINT,
    dialog: {
      title: data.translator.translatePlural(
        IOT_DEVICES_OFFLINE_TITLE,
        data.items.length,
      ),
      description: IOT_METRIC_DESCRIPTIONS.onlineDevices,
      items: data.items,
      emptyMessage: IOT_NO_DEVICE_OFFLINE,
      showKind: false,
    },
  };
}

const formatPercent: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || !isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return `${value.toFixed(1)}%`;
};

const formatDbm: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || !isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return `${value.toFixed(0)}\u00A0dBm`;
};

const DEFAULT_TIME_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_THIRTY_MINS,
};

const REFRESH_STORAGE_KEY: string = "iot-overview-auto-refresh-interval";

/*
 * What tells a device's series apart, and all the overview reads of its
 * attributes (getDeviceId): the server groups by these alone (#12428).
 */
const IOT_DEVICE_SERIES_KEYS: Array<string> = ["device.id", "device_id"];

const ATTENTION_TITLE: string = translationKey("Devices needing attention");

const AT_RISK_DEVICE_LINE_CLASS_NAME: string =
  "flex items-start gap-3 px-5 py-3.5 transition-colors";

/*
 * A line of the attention list: a link to the device's page when the device
 * has an ID to open it by, so Tab reaches it and Enter opens it, and plain
 * text when it has none (#9222).
 */
const AtRiskDeviceLine: FunctionComponent<{
  to: Route | undefined;
  children: ReactElement | Array<ReactElement>;
}> = (props: {
  to: Route | undefined;
  children: ReactElement | Array<ReactElement>;
}): ReactElement => {
  if (!props.to) {
    return (
      <div className={AT_RISK_DEVICE_LINE_CLASS_NAME}>{props.children}</div>
    );
  }

  return (
    <Link
      to={props.to}
      dataTestId="iot-at-risk-device-link"
      className={`${AT_RISK_DEVICE_LINE_CLASS_NAME} hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500`}
    >
      {props.children}
    </Link>
  );
};

const IoTFleetOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [fleet, setFleet] = useState<IoTFleet | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  // Golden metrics state — aggregated from ClickHouse.
  const [goldenStats, setGoldenStats] = useState<GoldenStats | null>(null);
  const [isGoldenLoading, setIsGoldenLoading] = useState<boolean>(true);
  const [goldenError, setGoldenError] = useState<string>("");

  // At-risk device list — derived from the Postgres inventory (instant).
  const [atRiskDevices, setAtRiskDevices] = useState<Array<IoTAtRiskDevice>>(
    [],
  );
  const [isInventoryLoading, setIsInventoryLoading] = useState<boolean>(true);

  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(DEFAULT_TIME_RANGE);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);

  /*
   * At-risk devices come from the IoTDevice Postgres inventory — the
   * same rows the sidebar badge counts, so the page never drifts from
   * the badges. Offline devices are critical (red); low battery / weak
   * signal are warnings (amber). Stale metric values are ignored so a
   * device that has fallen off the stream isn't flagged on old numbers.
   */
  const loadInventory: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const rows: Array<IoTDeviceModel> = await fetchIoTInventoryRows({
        iotFleetId: modelId,
      });

      // One rule for the card, the chip and the tile (IoTDeviceAttention).
      setAtRiskDevices(getIoTAtRiskDevices({ rows: rows, now: Date.now() }));
    } catch {
      // At-risk list is supplementary — keep it empty on failure.
    } finally {
      setIsInventoryLoading(false);
    }
  };

  /*
   * Golden fleet metrics — aggregated across the device series for the
   * selected time range, grouped by device.id. iot_device_up is a 0/1
   * gauge per device (online = latest value >= 1); battery/signal tiles
   * average the latest value of each reporting device.
   *
   * The picker, Refresh and the auto-refresh can each start a load while
   * another is in flight; only the most recently started one may commit, or
   * a slow answer for the range the reader just left would paint the tiles
   * under the range in the picker (#12476).
   */
  const goldenLoadSeqRef: React.MutableRefObject<number> = useRef<number>(0);

  const loadGoldenMetrics: (fleetName: string) => Promise<void> = async (
    fleetName: string,
  ): Promise<void> => {
    const seq: number = ++goldenLoadSeqRef.current;
    const isStale: () => boolean = (): boolean => {
      return seq !== goldenLoadSeqRef.current;
    };

    setIsRefreshing(true);
    setGoldenError("");
    try {
      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const startDate: Date = dateRange.startValue;
      const endDate: Date = dateRange.endValue;
      const projectId: string = ProjectUtil.getCurrentProjectId()!.toString();

      const baseAttributes: Record<string, string> = {
        "resource.iot.fleet.name": fleetName,
      };

      const buildAggregateBy: (
        metricName: string,
        aggType: AggregationType,
      ) => AggregateBy<Metric> = (
        metricName: string,
        aggType: AggregationType,
      ): AggregateBy<Metric> => {
        return {
          query: {
            projectId: projectId,
            time: new InBetween<Date>(startDate, endDate),
            name: metricName,
            attributes: { ...baseAttributes },
          } as AggregateBy<Metric>["query"],
          aggregationType: aggType,
          aggregateColumnName: "value",
          aggregationTimestampColumnName: "time",
          startTimestamp: startDate,
          endTimestamp: endDate,
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {
            time: SortOrder.Descending,
          },
          /*
           * One series a device: the attributes getDeviceId reads, not
           * each series' whole attribute map (#12428).
           */
          groupByAttributeKeys: IOT_DEVICE_SERIES_KEYS,
        };
      };

      const [upResult, batteryResult, signalResult]: [
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
      ] = await Promise.all([
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy("iot_device_up", AggregationType.Max),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "iot_battery_percent",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "iot_signal_strength_dbm",
            AggregationType.Avg,
          ),
        }),
      ]);

      if (isStale()) {
        return;
      }

      const getBucketTimestamp: (p: AggregatedModel) => number = (
        p: AggregatedModel,
      ): number => {
        const raw: unknown =
          p["timestamp"] !== undefined ? p["timestamp"] : p["time"];
        if (raw instanceof Date) {
          return raw.getTime();
        }
        if (typeof raw === "string" || typeof raw === "number") {
          return new Date(raw).getTime();
        }
        return NaN;
      };

      const getDeviceId: (p: AggregatedModel) => string = (
        p: AggregatedModel,
      ): string => {
        const attrs: Record<string, unknown> =
          (p["attributes"] as Record<string, unknown>) || {};
        return (
          (attrs["device.id"] as string) || (attrs["device_id"] as string) || ""
        );
      };

      /*
       * For each device.id, keep the value at the latest bucket within
       * the window — the "current" reading we tile.
       */
      const latestPerDevice: (
        result: AggregatedResult,
      ) => Map<string, number> = (
        result: AggregatedResult,
      ): Map<string, number> => {
        const latestTs: Map<string, number> = new Map();
        const out: Map<string, number> = new Map();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const id: string = getDeviceId(p);
          if (!id) {
            continue;
          }
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          const prev: number | undefined = latestTs.get(id);
          if (prev === undefined || t > prev) {
            latestTs.set(id, t);
            out.set(id, v);
          }
        }
        return out;
      };

      const mean: (values: Iterable<number>) => number | null = (
        values: Iterable<number>,
      ): number | null => {
        let sum: number = 0;
        let count: number = 0;
        for (const v of values) {
          sum += v;
          count++;
        }
        return count > 0 ? sum / count : null;
      };

      const upByDevice: Map<string, number> = latestPerDevice(upResult);
      const totalDevices: number = upByDevice.size;
      let onlineDevices: number = 0;
      for (const v of upByDevice.values()) {
        if (v >= 1) {
          onlineDevices++;
        }
      }

      const batteryByDevice: Map<string, number> =
        latestPerDevice(batteryResult);
      const signalByDevice: Map<string, number> = latestPerDevice(signalResult);

      setGoldenStats({
        onlineDevices: totalDevices > 0 ? onlineDevices : null,
        totalDevices: totalDevices > 0 ? totalDevices : null,
        avgBatteryPercent: mean(batteryByDevice.values()),
        avgSignalDbm: mean(signalByDevice.values()),
      });

      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
    } catch (err) {
      if (!isStale()) {
        setGoldenError(API.getFriendlyMessage(err));
      }
    } finally {
      // A superseded load leaves the spinner to the load that replaced it.
      if (!isStale()) {
        setIsRefreshing(false);
        setIsGoldenLoading(false);
      }
    }
  };

  /*
   * Ref pattern so the refresh interval picks up the latest closure
   * (timeRange / fleet name) without tearing the timer down on every
   * render.
   */
  const loadGoldenMetricsRef: React.MutableRefObject<
    (fleetName: string) => Promise<void>
  > = useRef<(fleetName: string) => Promise<void>>(loadGoldenMetrics);
  loadGoldenMetricsRef.current = loadGoldenMetrics;

  const fetchFleet: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: IoTFleet | null = await ModelAPI.getItem({
        modelType: IoTFleet,
        id: modelId,
        select: {
          name: true,
          description: true,
          otelCollectorStatus: true,
          lastSeenAt: true,
          agentVersion: true,
          deviceCount: true,
          onlineDeviceCount: true,
        },
      });
      setFleet(item);
      setIsLoading(false);

      if (item?.name) {
        void loadInventory();
        void loadGoldenMetricsRef.current(item.name);
      } else {
        setIsInventoryLoading(false);
        setIsGoldenLoading(false);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
      setIsInventoryLoading(false);
      setIsGoldenLoading(false);
    }
  };

  useEffect(() => {
    fetchFleet().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  // Re-fetch golden metrics whenever the user picks a different range.
  useEffect(() => {
    if (fleet?.name) {
      void loadGoldenMetricsRef.current(fleet.name);
    }
  }, [timeRange]);

  /*
   * Pauses while the tab is hidden and catches up with one round when it is
   * shown again; the reader's interval is kept under REFRESH_STORAGE_KEY.
   * The round is one promise, so a tick that comes while it is still running
   * waits for it instead of starting a second one on top.
   */
  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: REFRESH_STORAGE_KEY,
    onRefresh: async (): Promise<void> => {
      if (!fleet?.name) {
        return;
      }
      await Promise.all([
        loadGoldenMetricsRef.current(fleet.name),
        loadInventory(),
      ]);
    },
  });

  const onManualRefresh: () => void = (): void => {
    if (fleet?.name) {
      void loadGoldenMetricsRef.current(fleet.name);
      void loadInventory();
    }
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!fleet) {
    return <ErrorMessage message="Fleet not found." />;
  }

  const totalDevices: number =
    goldenStats?.totalDevices ?? fleet.deviceCount ?? 0;
  const onlineDevices: number =
    goldenStats?.onlineDevices ?? fleet.onlineDeviceCount ?? 0;
  const onlinePct: number | null =
    totalDevices > 0 ? (onlineDevices / totalDevices) * 100 : null;

  // A device's own page, which its line in the attention list links to.
  const getDeviceRoute: (externalId: string) => Route = (
    externalId: string,
  ): Route => {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.IOT_FLEET_VIEW_DEVICE_DETAIL] as Route,
      {
        modelId: modelId,
        subModelId: routeParamFromExternalId(externalId),
      },
    );
  };

  /*
   * While the fleet itself is disconnected (#9730), its offline-device
   * counts say so and blame no device. Its collector stopped, or never
   * started: every device's last state is from before, and when the
   * collector is what went away every device can read offline then. So
   * the devices chip says how many devices the fleet has, the Online
   * Devices tile says the fleet is disconnected, and no device is listed
   * as offline or needing attention - as every other product's counts of
   * what is wrong wait for its agent. The hero's connection pill and the
   * card under it say why, and what to check.
   */
  const isFleetConnected: boolean = isIoTFleetConnected(
    fleet.otelCollectorStatus as string | undefined,
  );

  /*
   * The devices the online count leaves out, by the same rule as the
   * attention card: each offline device, when it last reported and why.
   */
  const offlineDeviceItems: Array<ResourceAttentionItem> =
    isInventoryLoading || !isFleetConnected
      ? []
      : getIoTOfflineDeviceItems({
          devices: atRiskDevices,
          routeFor: getDeviceRoute,
        });
  const offlineDevicesPill: ResourceAttentionPillProps | undefined =
    getIoTOfflineDevicesPill({
      testId: "iot-hero-devices-offline",
      items: offlineDeviceItems,
      translator: translator,
    });

  const renderRefreshControl: () => ReactElement = (): ReactElement => {
    return (
      <AutoRefreshControl
        autoRefreshInterval={autoRefreshInterval}
        onAutoRefreshIntervalChange={setAutoRefreshInterval}
        onManualRefresh={onManualRefresh}
        isRefreshing={isRefreshing}
        lastRefreshedAt={lastRefreshedAt}
        timeRangePicker={
          <TelemetryTimeRangePicker
            value={timeRange}
            onChange={(value: RangeStartAndEndDateTime): void => {
              setTimeRange(value);
            }}
          />
        }
      />
    );
  };

  const renderHero: () => ReactElement = (): ReactElement => {
    const status: string = (fleet.otelCollectorStatus as string) || "";
    const lastSeenAt: Date | undefined = fleet.lastSeenAt;
    /*
     * One whole sentence either way: an English "never" in a translated
     * "Last seen {{time}}" would read in two languages at once.
     */
    const lastSeenText: string = lastSeenAt
      ? translator.translateTemplate("Last seen {{time}}", {
          time: OneUptimeDate.fromNow(lastSeenAt),
        })
      : translator.translateText("Never seen") || "Never seen";

    const isConnected: boolean = isFleetConnected;

    const displayName: string =
      (fleet.name as string | undefined) || "Untitled IoT fleet";

    const connectionBadgeClass: string = isConnected
      ? "bg-emerald-50 text-emerald-700 ring-emerald-200"
      : "bg-amber-50 text-amber-700 ring-amber-200";
    const connectionDotClass: string = isConnected
      ? "bg-emerald-500"
      : "bg-amber-500";
    const connectionLabel: string = getResourceConnectionLabel({
      translator: translator,
      isConnected: isConnected,
      status: status,
    });

    const specChips: Array<{
      icon: IconProp;
      label: string;
    }> = [];
    if (totalDevices > 0) {
      specChips.push({
        icon: IconProp.Cube,
        label: isConnected
          ? translator.translatePlural(
              {
                one: "{{online}}/{{count}} device online",
                other: "{{online}}/{{count}} devices online",
              },
              totalDevices,
              // In the reader's digits, as the count beside it is.
              { online: translator.formatNumber(onlineDevices) },
            )
          : /*
             * Disconnected: how many devices it has, and no more - which of
             * them are online now is not known.
             */
            translator.translatePlural(
              { one: "{{count}} device", other: "{{count}} devices" },
              totalDevices,
            ),
      });
    }
    /*
     * The devices chip is a count. The agent version is metadata, drawn after
     * it by AgentVersion, so it never earns the row an (i).
     */
    const hasCountChips: boolean = specChips.length > 0;

    return (
      <div className="relative mb-6 rounded-xl border border-gray-200 bg-white shadow-sm">
        <div className="absolute inset-0 overflow-hidden rounded-xl pointer-events-none">
          <div
            className="absolute inset-x-0 top-0 h-24 bg-gradient-to-br from-blue-50 via-white to-white"
            aria-hidden="true"
          />
        </div>
        <div className="relative">
          <div className="relative px-6 py-5">
            <div
              data-testid={RESOURCE_HERO_TOP_ROW_TEST_ID}
              className={RESOURCE_HERO_TOP_ROW_CLASS_NAME}
            >
              <div
                data-testid={RESOURCE_HERO_IDENTITY_TEST_ID}
                className={RESOURCE_HERO_IDENTITY_CLASS_NAME}
              >
                <div className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-lg bg-white ring-1 ring-inset ring-blue-200 shadow-sm">
                  <Icon icon={IconProp.IoT} className="h-6 w-6 text-blue-600" />
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="text-xl font-semibold text-gray-900 truncate">
                      {displayName}
                    </h1>
                    <span
                      className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${connectionBadgeClass}`}
                    >
                      <span
                        className={`h-1.5 w-1.5 rounded-full ${connectionDotClass}`}
                      />
                      {connectionLabel}
                    </span>
                  </div>
                  <ResourceHeroDescription
                    text={fleet.description as string | undefined}
                  />
                  <div className="mt-1 text-xs text-gray-500">
                    {lastSeenText}
                  </div>
                </div>
              </div>
              <div
                data-testid={RESOURCE_HERO_CONTROLS_TEST_ID}
                className={RESOURCE_HERO_CONTROLS_CLASS_NAME}
              >
                {renderRefreshControl()}
              </div>
            </div>

            {(specChips.length > 0 || Boolean(fleet.agentVersion)) && (
              <div className="mt-4 flex flex-wrap items-center gap-1.5">
                {specChips.map(
                  (
                    chip: { icon: IconProp; label: string },
                    idx: number,
                  ): ReactElement => {
                    return (
                      <Pill
                        key={`spec-${idx}`}
                        text={chip.label}
                        isUserContent={true}
                        tone={PillTone.Neutral}
                        icon={chip.icon}
                      />
                    );
                  },
                )}
                {/*
                 * Beside "3/5 devices online": which are offline, since
                 * when, a step from each device's page.
                 */}
                {totalDevices > 0 && offlineDevicesPill ? (
                  <ResourceAttentionPill {...offlineDevicesPill} />
                ) : (
                  <></>
                )}
                <AgentVersion
                  kind={AgentKind.IoTExporter}
                  version={fleet.agentVersion}
                  variant="chip"
                />
                {/*
                 * One (i) for the devices chip, about what it counts: the
                 * devices online, or - while the fleet is disconnected -
                 * the devices it has, as the Total Devices tile counts
                 * them. A row holding only the agent version chip is
                 * metadata and gets none.
                 */}
                {hasCountChips && isConnected && (
                  <InfoTooltip
                    label="Devices online"
                    text={IOT_METRIC_DESCRIPTIONS.heroDevicesOnline}
                  />
                )}
                {hasCountChips && !isConnected && (
                  <InfoTooltip
                    label="Total Devices"
                    text={IOT_METRIC_DESCRIPTIONS.totalDevices}
                  />
                )}
              </div>
            )}
          </div>
          {/*
           * The fleet's line, at the hero's foot: its ID, who created it
           * and who last modified it (#10461).
           */}
          <div
            data-testid="iot-hero-record-line"
            className="border-t border-gray-100 px-6 py-3"
          >
            <RecordActivityLine modelType={IoTFleet} recordId={modelId} />
          </div>
        </div>
      </div>
    );
  };

  const renderGoldenMetrics: () => ReactElement = (): ReactElement => {
    if (isGoldenLoading && !goldenStats) {
      return (
        <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
          {Array.from({ length: 4 }, (_: unknown, idx: number) => {
            return (
              <div
                key={`golden-skeleton-${idx}`}
                className="rounded-xl border border-gray-200 bg-white p-4 shadow-sm"
              >
                <div className="h-3 w-16 rounded bg-gray-100 animate-pulse" />
                <div className="mt-3 h-8 w-24 rounded bg-gray-100 animate-pulse" />
                <div className="mt-2 h-3 w-20 rounded bg-gray-100 animate-pulse" />
                <div className="mt-3 h-1.5 w-full rounded bg-gray-100 animate-pulse" />
              </div>
            );
          })}
        </div>
      );
    }

    if (goldenError) {
      return (
        <div className="mb-6">
          <ErrorMessage message={goldenError} />
        </div>
      );
    }

    const s: GoldenStats | null = goldenStats;
    if (!s) {
      return <Fragment />;
    }

    const batteryPct: number | null = s.avgBatteryPercent;
    /*
     * Signal strength is negative dBm (-30 strong, -120 weak). Map it
     * onto a 0..100 bar so stronger reads greener: clamp [-120, -30].
     */
    const signalPercent: number | null =
      s.avgSignalDbm === null
        ? null
        : Math.min(
            100,
            Math.max(0, ((s.avgSignalDbm - -120) / (-30 - -120)) * 100),
          );

    return (
      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <GoldenMetricTile
          title="Online Devices"
          description={IOT_METRIC_DESCRIPTIONS.onlineDevices}
          icon={IconProp.Heartbeat}
          iconColor="emerald"
          /*
           * While the fleet is disconnected its devices' last states are no
           * count of who is online now: the tile says what stopped (#9730).
           */
          value={
            !isFleetConnected || onlinePct === null
              ? undefined
              : `${onlineDevices}/${totalDevices}`
          }
          sublabel={
            isFleetConnected ? "devices reporting up" : IOT_FLEET_DISCONNECTED
          }
          percent={isFleetConnected ? onlinePct : null}
          thresholds={{ warn: 99, danger: 75 }}
          higherIsBetter={true}
          attention={getIoTOfflineDevicesPill({
            testId: "iot-tile-devices-offline",
            items: offlineDeviceItems,
            translator: translator,
          })}
        />
        <GoldenMetricTile
          title="Total Devices"
          description={IOT_METRIC_DESCRIPTIONS.totalDevices}
          icon={IconProp.Cube}
          iconColor="sky"
          value={totalDevices > 0 ? `${totalDevices}` : undefined}
          sublabel="in this fleet"
        />
        <GoldenMetricTile
          title="Avg Battery"
          description={IOT_METRIC_DESCRIPTIONS.avgBattery}
          icon={IconProp.Bolt}
          iconColor="amber"
          value={formatPercent(batteryPct)}
          sublabel="across reporting devices"
          percent={batteryPct}
          thresholds={{ warn: 40, danger: IOT_LOW_BATTERY_PERCENT }}
          higherIsBetter={true}
        />
        <GoldenMetricTile
          title="Avg Signal"
          description={IOT_METRIC_DESCRIPTIONS.avgSignal}
          icon={IconProp.Wifi}
          iconColor="violet"
          value={formatDbm(s.avgSignalDbm)}
          sublabel="across reporting devices"
          percent={signalPercent}
          thresholds={{ warn: 35, danger: 16 }}
          higherIsBetter={true}
        />
      </div>
    );
  };

  const renderAtRiskDevices: () => ReactElement = (): ReactElement => {
    /*
     * Folded away while the fleet is disconnected (#9730): its devices'
     * last states blame them for what the collector did.
     */
    if (isInventoryLoading || !isFleetConnected || atRiskDevices.length === 0) {
      return <Fragment />;
    }

    return (
      <Card
        title={
          <WordsWithInfoTooltip
            text={translator.translateText(ATTENTION_TITLE) || ATTENTION_TITLE}
            label={ATTENTION_TITLE}
            description={IOT_METRIC_DESCRIPTIONS.devicesNeedingAttention}
          />
        }
        description="Devices that are offline, low on battery, or have a weak signal. Click through to investigate."
      >
        <div className="divide-y divide-gray-100">
          {atRiskDevices.map(
            (item: IoTAtRiskDevice, index: number): ReactElement => {
              const iconBgClass: string = item.isCritical
                ? "bg-red-100"
                : "bg-amber-100";
              const iconColorClass: string = item.isCritical
                ? "text-red-600"
                : "text-amber-600";
              const chipClass: string = item.isCritical
                ? "bg-red-50 text-red-700 border-red-200"
                : "bg-amber-50 text-amber-700 border-amber-200";
              return (
                <AtRiskDeviceLine
                  key={`at-risk-${index}`}
                  to={
                    item.externalId
                      ? getDeviceRoute(item.externalId)
                      : undefined
                  }
                >
                  <div
                    className={`flex-shrink-0 mt-0.5 w-6 h-6 rounded-full ${iconBgClass} flex items-center justify-center`}
                  >
                    <Icon
                      icon={IconProp.Cube}
                      className={`h-3.5 w-3.5 ${iconColorClass}`}
                    />
                  </div>
                  <div className="flex-1 min-w-0">
                    <div className="flex items-center gap-2 flex-wrap mb-0.5">
                      <span className="text-sm font-medium text-gray-900 truncate">
                        {item.name}
                      </span>
                      {item.reasons.map((reason: IoTAtRiskReason) => {
                        return (
                          <span
                            key={reason.template}
                            className={`inline-flex px-1.5 py-0.5 text-xs font-medium rounded border ${chipClass}`}
                          >
                            {translator.translateTemplate(
                              reason.template,
                              reason.values,
                            )}
                          </span>
                        );
                      })}
                    </div>
                    <p className="text-xs text-gray-500 font-mono">
                      {item.externalId}
                    </p>
                  </div>
                </AtRiskDeviceLine>
              );
            },
          )}
        </div>
      </Card>
    );
  };

  return (
    <Fragment>
      {renderHero()}

      {/* How to connect it, while it is not connected */}
      <ResourceConnectionGuideCard
        status={fleet.otelCollectorStatus as string | undefined}
        lastSeenAt={fleet.lastSeenAt}
        guide={getIoTFleetConnectionGuide(
          (fleet.name as string | undefined) || "",
        )}
        documentationRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.IOT_FLEET_VIEW_DOCUMENTATION] as Route,
          { modelId: modelId },
        )}
      />
      {renderGoldenMetrics()}
      {renderAtRiskDevices()}
    </Fragment>
  );
};

export default IoTFleetOverview;
