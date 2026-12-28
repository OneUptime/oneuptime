import PageComponentProps from "../../PageComponentProps";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import VMwareResourceModel from "Common/Models/DatabaseModels/VMwareResource";
import FieldType from "Common/UI/Components/Types/FieldType";
import ResourceRecordDetailsCard from "../../../Components/TelemetryResource/ResourceRecordDetailsCard";
import AgentVersion from "../../../Components/AgentVersion/AgentVersion";
import { AgentKind } from "../../../Components/AgentVersion/AgentKind";
import Card from "Common/UI/Components/Card/Card";
import Link from "Common/UI/Components/Link/Link";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import ResourceConnectionGuideCard from "../../../Components/ResourceConnection/ResourceConnectionGuideCard";
import VMwareCollectionStatusCard from "../../../Components/VMware/VMwareCollectionStatusCard";
import { isProbeCollected } from "../../../Components/VMware/VMwareProbeCollectionView";
import { getVMwareVCenterConnectionGuide } from "../../../Components/ResourceConnection/ResourceConnectionGuides";
import { getConfiguredOneUptimeUrl } from "../../../Components/SetupGuide/ConfiguredOneUptimeUrl";
import ResourceAiAgentStatusSummaryCard from "../../../Components/ResourceAiAgent/ResourceAiAgentStatusSummaryCard";
import { getResourceAiAgentDescriptor } from "../../../Components/ResourceAiAgent/ResourceAiAgentDescriptors";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import Route from "Common/Types/API/Route";
import ResourceActivityCards from "../../../Components/ResourceActivity/ResourceActivityCards";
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
import LineChartElement from "Common/UI/Components/Charts/Line/LineChart";
import ChartCurve from "Common/UI/Components/Charts/Types/ChartCurve";
import XAxisType from "Common/UI/Components/Charts/Types/XAxis/XAxisType";
import YAxisType from "Common/UI/Components/Charts/Types/YAxis/YAxisType";
import {
  XAxis as ChartXAxis,
  XAxisAggregateType,
} from "Common/UI/Components/Charts/Types/XAxis/XAxis";
import YAxis, {
  ValueAxisPrecision,
  YAxisPrecision,
} from "Common/UI/Components/Charts/Types/YAxis/YAxis";
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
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
import ResourceHealthPill, {
  ResourceHealthDialogWords,
} from "../../../Components/ResourcePart/ResourceHealthPill";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import TimeRangeZoomHint from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomHint";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import ValueFormatter from "Common/Utils/ValueFormatter";
import {
  formatReaderFigure,
  getDateDisplayLanguage,
} from "Common/Types/DateLanguage";
import VMwareStorageCapacityCard from "../../../Components/VMware/VMwareStorageCapacityCard";
import GoldenMetricTile, {
  GoldenMetricTileTone,
  tileColorClasses,
} from "../../../Components/Infrastructure/GoldenMetricTile";
import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import { VMWARE_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/VMwareMetricDescriptions";
import {
  VMwareInventorySummary as VMwareInventoryCounts,
  VMwareResourceKind,
  fetchVMwareInventoryRows,
  fetchVMwareInventorySummary,
  fetchVMwareVirtualMachinesByCpuReady,
  fetchVMwareVirtualMachinesThatMayNeedAttention,
  formatBytes,
  displayNameForResource,
  hasFreshMetrics,
} from "../Utils/VMwareResourceUtils";
import {
  VMWARE_CPU_READY_WARNING_PERCENT,
  getVMwareThresholdLine,
  VMwareHostState,
  findVMwareDatacenter,
  getVMwareAttentionItems,
  getVMwareDatastorePercent,
  getVMwareHealth,
  getVMwareHostProblemItems,
  getVMwareRulesOf,
  getVMwareHostState,
  hasFreshVMwareReadings,
  isVMwareHostRunning,
} from "../Utils/VMwareHealth";
import {
  readCurrentProjectVMwareHealthRuleBook,
  useVMwareHealthRuleBook,
} from "../Utils/VMwareHealthRulesStore";
import { VMwareHealthRules } from "Common/Types/VMware/VMwareHealthRules";
import {
  VMWARE_HEALTH_RULE_VCENTER_PART_KIND,
  VMwareHealthRuleBook,
  resolveVMwareHealthRules,
} from "Common/Types/VMware/VMwareHealthRuleOverrides";
import ResourceAttentionPill, {
  ComponentProps as ResourceAttentionPillProps,
} from "../../../Components/ResourcePart/ResourceAttentionPill";
import {
  VMWARE_NOT_EFFECTIVE_HOSTS_WORDS,
  VMwareNotEffectiveHosts,
  VMwareUsageTone,
  countVMwareNotEffectiveHosts,
  getVMwareCpuReadyPercentTone,
  getVMwareDatastoreFullTone,
  getVMwareHostLoad,
  getVMwareHostLoadTone,
  getVMwareHostsReportingNoMemory,
  getVMwareNotEffectiveHostsTone,
} from "../Utils/VMwarePartFacts";
import BreakableName from "Common/UI/Components/BreakableName/BreakableName";
import { getVMwareNotEffectiveHostsText } from "../../../Components/VMware/Part/VMwareNotEffectiveHosts";
import NeedsAttentionCard from "../../../Components/ResourcePart/NeedsAttentionCard";
import { ResourceAttentionItem } from "../../../Components/ResourcePart/ResourceAttention";
import ResourcePartRow from "../../../Components/ResourcePart/ResourcePartRow";
import VMwareHostsCard from "../../../Components/VMware/VMwareHostsCard";
import {
  VMwarePartRoutes,
  getVMwarePartRoutes,
} from "../../../Components/VMware/Part/VMwarePartRoutes";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

// What a Degraded or Unhealthy vCenter's pill opens (ResourceHealthPill).
export const VMWARE_HEALTH_WORDS: ResourceHealthDialogWords = {
  degradedTitle: translationKey("Why this vCenter is Degraded"),
  unhealthyTitle: translationKey("Why this vCenter is Unhealthy"),
};

type VCenterHealth = "Healthy" | "Degraded" | "Unhealthy";

interface GoldenStats {
  hostCpuPercent: number | null;
  hostMemoryPercent: number | null;
  hostMemoryUsedBytes: number | null;
  hostMemoryCapacityBytes: number | null;
  vmCpuReadyAvgPercent: number | null;
  vmCpuReadyMaxPercent: number | null;
  vmCpuReadyVmCount: number;
  datastoreWorstPercent: number | null;
}

interface TopRow {
  externalId: string;
  name: string;
  /* Secondary line under the name — parent host / datacenter. */
  context: string;
  value: number;
  /* 0..100 for the bar. */
  percent: number;
  // A host's share of its own memory in use, which colours its memory bar.
  memoryPercent?: number | null | undefined;
  /*
   * Where a host's bar turns amber: its own rules, its cluster's or its
   * vCenter's where they differ from the project's (#11469).
   */
  warningPercent?: number | null | undefined;
}

// A top consumer's bar, by its tone (VMwareUsageTone).
const TOP_CONSUMER_BAR_CLASS_NAMES: Record<VMwareUsageTone, string> = {
  positive: "bg-emerald-500",
  warning: "bg-amber-500",
  danger: "bg-red-500",
};

/*
 * What the Overview knows about the vCenter's parts. It reads every part
 * but the VMs whole - the datacenters, clusters, hosts, datastores and pools
 * a vCenter has a few hundred of - and of the VMs, which can be tens of
 * thousands, only the ones that may need attention and the five that wait
 * longest for a CPU; the counts come from Postgres in one read.
 */
interface InventorySummary {
  // Every part but the VMs, and the VMs that may need attention.
  rows: Array<VMwareResourceModel>;
  datacenters: Array<VMwareResourceModel>;
  hosts: Array<VMwareResourceModel>;
  // What needs attention, most urgent first (VMwareHealth).
  attentionItems: Array<ResourceAttentionItem>;
  datacenterCount: number;
  clusterCount: number;
  hostCount: number;
  // Hosts vCenter reports usage for: up and connected.
  connectedHostCount: number;
  /*
   * Non-template VMs, powered on and templates, as Postgres counts them;
   * null when that count could not be read (the vCenter's own columns
   * stand in then, never a 0 beside a count from elsewhere).
   */
  vmTotal: number | null;
  vmPoweredOn: number | null;
  templateCount: number | null;
  datastoreCount: number;
  worstDatastorePercent: number | null;
  worstDatastoreName: string;
  /* Σ across Cluster rows (hosts DRS/HA can schedule vs. all). */
  clusterHostsTotal: number;
  clusterHostsEffective: number;
  // Why clustered hosts are not effective, as the rules read each.
  clusterHostsNotEffective: VMwareNotEffectiveHosts;
  topHostsByCpu: Array<TopRow>;
  topHostsByMemory: Array<TopRow>;
  topDatastoresByUtilization: Array<TopRow>;
  topVmsByCpuReady: Array<TopRow>;
  health: VCenterHealth;
}

const formatPercent: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || !isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return `${value.toFixed(1)}%`;
};

const TILE_WINDOW_MINUTES: number = 5;

/*
 * What tells a vCenter object's series apart, and all the overview reads of
 * its attributes (getObjectKey): a host by its datacenter and name, a
 * datastore by its datacenter and name, a VM by its id or name. The server
 * groups by these alone (#12428).
 */
const VMWARE_OBJECT_SERIES_KEYS: Array<string> = [
  "resource.vcenter.datacenter.name",
  "resource.vcenter.host.name",
  "resource.vcenter.datastore.name",
  "resource.vcenter.vm.id",
  "resource.vcenter.vm.name",
];

/*
 * The tiles' lines are the project's health rules (VMware > Settings >
 * Health Rules), whose defaults are the alert templates' levels: datastores
 * amber past 80% and red past 90%, VM CPU ready red past 10%.
 */

// How many rows each Top Resource Consumers section ranks.
const TOP_ROWS: number = 5;

const MIB: number = 1024 * 1024;

const DEFAULT_TIME_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_THIRTY_MINS,
};

const REFRESH_STORAGE_KEY: string = "vmware-overview-auto-refresh-interval";

const VMwareVCenterOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const rules: VMwareHealthRuleBook = useVMwareHealthRuleBook();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  /*
   * The vCenter's own rules, for what is the vCenter's as a whole: its
   * datastores' fullest, the lines of a host list a host's own rules do not
   * say (#11469).
   */
  const vcenterRules: VMwareHealthRules = resolveVMwareHealthRules(rules, {
    kind: VMWARE_HEALTH_RULE_VCENTER_PART_KIND,
    vmwareVCenterId: modelId,
  });

  // A word the page draws itself, in the reader's language.
  const tx: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const [vcenter, setVCenter] = useState<VMwareVCenter | null>(null);
  /*
   * Per-section loaders so the page paints as soon as vCenter metadata
   * arrives, then each section swaps its spinner for real data as its
   * request resolves. `isLoading` only gates the page shell; the
   * section loaders gate their respective independent fetches (no
   * Promise.all — the slowest request must not hold back the others).
   */
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [isInventoryLoading, setIsInventoryLoading] = useState<boolean>(true);
  const [inventoryError, setInventoryError] = useState<string>("");
  const [inventory, setInventory] = useState<InventorySummary | null>(null);

  // Golden metrics state — independent of the inventory summary.
  const [goldenStats, setGoldenStats] = useState<GoldenStats | null>(null);
  const [isGoldenLoading, setIsGoldenLoading] = useState<boolean>(true);
  const [goldenError, setGoldenError] = useState<string>("");
  const [cpuSeries, setCpuSeries] = useState<Array<SeriesPoint>>([]);
  const [memorySeries, setMemorySeries] = useState<Array<SeriesPoint>>([]);
  const [datastoreSeries, setDatastoreSeries] = useState<Array<SeriesPoint>>(
    [],
  );
  const [cpuReadySeries, setCpuReadySeries] = useState<Array<SeriesPoint>>([]);
  const [chartWindow, setChartWindow] = useState<{
    start: Date;
    end: Date;
  } | null>(null);
  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(DEFAULT_TIME_RANGE);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);
  /*
   * Toggled on every auto and manual refresh, so the details card re-reads
   * Last Seen and Agent Version along with the rest of the page.
   */
  const [detailsRefresher, setDetailsRefresher] = useState<boolean>(false);

  const toNumber: (value: number | null | undefined) => number | null = (
    value: number | null | undefined,
  ): number | null => {
    if (value === null || value === undefined) {
      return null;
    }
    const n: number = Number(value);
    return Number.isFinite(n) ? n : null;
  };

  /*
   * The inventory: what needs attention (VMwareHealth), the counts, the
   * hosts at a glance and the top consumers, from the VMwareResource
   * Postgres table (instant; no ClickHouse) - read by kind, never every
   * VM at once (see InventorySummary).
   */
  const loadInventory: PromiseVoidFunction = async (): Promise<void> => {
    setInventoryError("");
    try {
      const now: Date = OneUptimeDate.getCurrentDate();
      const routes: VMwarePartRoutes = getVMwarePartRoutes(modelId);
      const projectRules: VMwareHealthRuleBook =
        await readCurrentProjectVMwareHealthRuleBook();

      const [partRows, attentionVms, cpuReadyVms, counts]: [
        Array<VMwareResourceModel>,
        Array<VMwareResourceModel>,
        Array<VMwareResourceModel>,
        VMwareInventoryCounts | null,
      ] = await Promise.all([
        fetchVMwareInventoryRows({
          vmwareVCenterId: modelId,
          kinds: [
            VMwareResourceKind.Datacenter,
            VMwareResourceKind.Cluster,
            VMwareResourceKind.Host,
            VMwareResourceKind.Datastore,
            VMwareResourceKind.ResourcePool,
          ],
        }),
        fetchVMwareVirtualMachinesThatMayNeedAttention({
          vmwareVCenterId: modelId,
          now: now,
          rules: projectRules,
        }),
        fetchVMwareVirtualMachinesByCpuReady({
          vmwareVCenterId: modelId,
          now: now,
          limit: TOP_ROWS,
        }),
        fetchVMwareInventorySummary(modelId).catch(() => {
          // The counts fall back to the vCenter's own columns.
          return null;
        }),
      ]);

      const ofKind: (kind: VMwareResourceKind) => Array<VMwareResourceModel> = (
        kind: VMwareResourceKind,
      ): Array<VMwareResourceModel> => {
        return partRows.filter((row: VMwareResourceModel): boolean => {
          return row.kind === kind;
        });
      };

      const datacenters: Array<VMwareResourceModel> = ofKind(
        VMwareResourceKind.Datacenter,
      );
      const clusters: Array<VMwareResourceModel> = ofKind(
        VMwareResourceKind.Cluster,
      );
      const hosts: Array<VMwareResourceModel> = ofKind(VMwareResourceKind.Host);
      const datastores: Array<VMwareResourceModel> = ofKind(
        VMwareResourceKind.Datastore,
      );

      let worstDatastorePercent: number | null = null;
      let worstDatastoreName: string = "";
      let clusterHostsTotal: number = 0;
      let clusterHostsEffective: number = 0;
      let connectedHostCount: number = 0;
      const datastoreRows: Array<TopRow> = [];

      for (const cluster of clusters) {
        /*
         * vcenter.cluster.host.count{effective=false}: a host in maintenance
         * mode or disconnected/unresponsive is counted but not effective -
         * DRS/HA cannot place VMs on it. A cluster that has not reported for
         * a while says nothing about now, as on its own page: a vCenter
         * quiet for days showed its last 6/8 as today's.
         */
        if (!hasFreshVMwareReadings(cluster, now)) {
          continue;
        }
        const total: number | null = toNumber(cluster.hostCount);
        const effective: number | null = toNumber(cluster.effectiveHostCount);
        if (total !== null) {
          clusterHostsTotal += total;
          if (effective !== null) {
            clusterHostsEffective += effective;
          }
        }
      }

      const hostRows: Array<{
        externalId: string;
        name: string;
        context: string;
        cpuPercent: number | null;
        memoryBytes: number | null;
        memoryPercent: number | null;
        // The host's own rules (#11469).
        rules: VMwareHealthRules;
      }> = [];
      for (const host of hosts) {
        const datacenter: VMwareResourceModel | null = findVMwareDatacenter(
          datacenters,
          host.datacenterName,
        );
        if (
          isVMwareHostRunning(
            getVMwareHostState({
              host: host,
              datacenter: datacenter,
              now: now,
            }),
          )
        ) {
          connectedHostCount++;
        }
        /*
         * Top-N source: a stale reading, or one of a host that is not
         * running, renders as no data rather than an idle 0%.
         */
        const load: {
          cpuPercent: number | null;
          memoryPercent: number | null;
        } = getVMwareHostLoad({ host: host, datacenter: datacenter, now: now });
        hostRows.push({
          rules: getVMwareRulesOf(projectRules, host),
          externalId: host.externalId || "",
          name: displayNameForResource(host),
          context: host.clusterName || host.datacenterName || "",
          cpuPercent: load.cpuPercent,
          memoryBytes:
            load.memoryPercent !== null
              ? toNumber(host.latestMemoryBytes)
              : null,
          memoryPercent: load.memoryPercent,
        });
      }

      for (const datastore of datastores) {
        const pct: number | null = getVMwareDatastorePercent(datastore);
        if (pct !== null) {
          const name: string = displayNameForResource(datastore);
          if (worstDatastorePercent === null || pct > worstDatastorePercent) {
            worstDatastorePercent = pct;
            worstDatastoreName = name;
          }
          datastoreRows.push({
            externalId: datastore.externalId || "",
            name: name,
            context: datastore.datacenterName || "",
            value: pct,
            percent: pct,
          });
        }
      }

      const topHostsByCpu: Array<TopRow> = hostRows
        .filter((h: (typeof hostRows)[number]) => {
          return h.cpuPercent !== null;
        })
        .sort((a: (typeof hostRows)[number], b: (typeof hostRows)[number]) => {
          return (b.cpuPercent ?? 0) - (a.cpuPercent ?? 0);
        })
        .slice(0, TOP_ROWS)
        .map((h: (typeof hostRows)[number]): TopRow => {
          return {
            externalId: h.externalId,
            name: h.name,
            context: h.context,
            value: h.cpuPercent ?? 0,
            percent: h.cpuPercent ?? 0,
            warningPercent: h.rules.hostCpuWarningPercent,
          };
        });

      const maxMemory: number = hostRows.reduce(
        (max: number, h: (typeof hostRows)[number]) => {
          return Math.max(max, h.memoryBytes ?? 0);
        },
        0,
      );
      const topHostsByMemory: Array<TopRow> = hostRows
        .filter((h: (typeof hostRows)[number]) => {
          return h.memoryBytes !== null;
        })
        .sort((a: (typeof hostRows)[number], b: (typeof hostRows)[number]) => {
          return (b.memoryBytes ?? 0) - (a.memoryBytes ?? 0);
        })
        .slice(0, TOP_ROWS)
        .map((h: (typeof hostRows)[number]): TopRow => {
          return {
            externalId: h.externalId,
            name: h.name,
            context: h.context,
            value: h.memoryBytes ?? 0,
            percent:
              h.memoryPercent !== null
                ? h.memoryPercent
                : maxMemory > 0
                  ? ((h.memoryBytes ?? 0) / maxMemory) * 100
                  : 0,
            memoryPercent: h.memoryPercent,
            warningPercent: h.rules.hostMemoryWarningPercent,
          };
        });

      const topDatastoresByUtilization: Array<TopRow> = datastoreRows
        .sort((a: TopRow, b: TopRow) => {
          return b.value - a.value;
        })
        .slice(0, TOP_ROWS);

      const topVmsByCpuReady: Array<TopRow> = cpuReadyVms
        .filter((vm: VMwareResourceModel): boolean => {
          return (
            vm.isTemplate !== true &&
            vm.isPoweredOn === true &&
            hasFreshMetrics(vm, now) &&
            toNumber(vm.cpuReadinessPercent) !== null
          );
        })
        .slice(0, TOP_ROWS)
        .map((vm: VMwareResourceModel): TopRow => {
          const ready: number = toNumber(vm.cpuReadinessPercent) ?? 0;
          return {
            externalId: vm.externalId || "",
            name: displayNameForResource(vm),
            context: vm.hostName || "",
            value: ready,
            percent: ready,
            // The VM's own CPU ready rule (#11469).
            warningPercent: getVMwareRulesOf(projectRules, vm)
              .vmCpuReadyWarningPercent,
          };
        });

      const rows: Array<VMwareResourceModel> = [...partRows, ...attentionVms];
      const attentionItems: Array<ResourceAttentionItem> =
        getVMwareAttentionItems({
          rows: rows,
          now: now,
          routeFor: routes.getPartRoute,
          listRouteFor: routes.getListRoute,
          rules: projectRules,
        });

      setInventory({
        rows: rows,
        datacenters: datacenters,
        hosts: hosts,
        attentionItems: attentionItems,
        datacenterCount: counts?.datacenterCount ?? datacenters.length,
        clusterCount: counts?.clusterCount ?? clusters.length,
        hostCount: counts?.hostCount ?? hosts.length,
        connectedHostCount: connectedHostCount,
        vmTotal: counts ? counts.virtualMachineCount : null,
        vmPoweredOn: counts ? counts.poweredOnVirtualMachineCount : null,
        templateCount: counts ? counts.virtualMachineTemplateCount : null,
        datastoreCount: counts?.datastoreCount ?? datastores.length,
        worstDatastorePercent,
        worstDatastoreName,
        clusterHostsTotal,
        clusterHostsEffective,
        clusterHostsNotEffective: countVMwareNotEffectiveHosts({
          clusters: clusters,
          hosts: hosts,
          datacenters: datacenters,
          now: now,
        }),
        topHostsByCpu,
        topHostsByMemory,
        topDatastoresByUtilization,
        topVmsByCpuReady,
        health: getVMwareHealth(attentionItems),
      });
    } catch (err) {
      /*
       * Surface the failure instead of silently rendering zero counts,
       * which is indistinguishable from a genuinely empty vCenter.
       */
      setInventoryError(API.getFriendlyMessage(err));
    } finally {
      setIsInventoryLoading(false);
    }
  };

  /*
   * Golden vCenter metrics — aggregated across host / datastore / VM
   * series for the selected time range. vcenter.host.cpu.utilization is
   * already a percentage, so vCenter-wide CPU% is capacity-weighted:
   * Σ(utilization × vcenter.host.cpu.capacity) ÷ Σ capacity over host
   * series (a 64-core host at 50% must outweigh a 4-core host at 100%).
   * Memory is Σ vcenter.host.memory.usage ÷ Σ vcenter.host.memory.capacity
   * (both MiB) over host series, falling back to a plain mean of
   * vcenter.host.memory.utilization when the capacity series is absent
   * (it is off by default upstream; the shipped agent config enables it).
   * Datastore chart sums vcenter.datastore.disk.usage{disk_state=used}.
   * VM CPU ready is the mean (and max) of vcenter.vm.cpu.readiness over
   * powered-on VMs. Every series is a gauge — no counter-rate math. Host
   * / datastore / VM identity rides the `resource.vcenter.*` attributes
   * the vcenter receiver stamps on each resource.
   *
   * A chart zoom, its reset, the picker and Refresh can each start a load
   * while another is in flight; only the most recently started one may
   * commit, or a slow response for the window the reader just left would
   * repaint the charts and tiles with it.
   */
  const goldenLoadSeqRef: React.MutableRefObject<number> = useRef<number>(0);
  /*
   * Set while the newest golden load is still running. The auto-refresh
   * timer skips the golden load then (the inventory and details still
   * refresh) instead of superseding it with one for the same window: were
   * every load to outlast the interval, none would ever land, and the tiles
   * and charts would sit on skeletons with Refresh spinning.
   */
  const goldenLoadInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const loadGoldenMetrics: (vcenterName: string) => Promise<void> = async (
    vcenterName: string,
  ): Promise<void> => {
    const seq: number = ++goldenLoadSeqRef.current;
    const isStale: () => boolean = (): boolean => {
      return seq !== goldenLoadSeqRef.current;
    };

    goldenLoadInFlightRef.current = true;
    setIsRefreshing(true);
    setGoldenError("");
    try {
      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const startDate: Date = dateRange.startValue;
      const endDate: Date = dateRange.endValue;
      const tileWindowStart: Date = OneUptimeDate.addRemoveMinutes(
        endDate,
        -TILE_WINDOW_MINUTES,
      );
      const projectId: string = ProjectUtil.getCurrentProjectId()!.toString();

      const baseAttributes: Record<string, string> = {
        "resource.vmware.vcenter.name": vcenterName,
      };

      const buildAggregateBy: (
        metricName: string,
        aggType: AggregationType,
        extraAttributes?: Record<string, string>,
      ) => AggregateBy<Metric> = (
        metricName: string,
        aggType: AggregationType,
        extraAttributes?: Record<string, string>,
      ): AggregateBy<Metric> => {
        return {
          query: {
            projectId: projectId,
            time: new InBetween<Date>(startDate, endDate),
            name: metricName,
            attributes: { ...baseAttributes, ...(extraAttributes || {}) },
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
           * One series an object (host, datastore or VM) - the attributes
           * getObjectKey reads - so utilization joins capacity per host
           * and datastores sum client-side, without each series' whole
           * attribute map (#12428).
           */
          groupByAttributeKeys: VMWARE_OBJECT_SERIES_KEYS,
        };
      };

      const [
        hostCpuResult,
        hostCpuCapacityResult,
        hostMemUsageResult,
        hostMemCapacityResult,
        hostMemUtilizationResult,
        datastoreUsedResult,
        datastoreUtilizationResult,
        vmCpuReadyResult,
      ]: [
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
      ] = await Promise.all([
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.host.cpu.utilization",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.host.cpu.capacity",
            AggregationType.Max,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.host.memory.usage",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.host.memory.capacity",
            AggregationType.Max,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.host.memory.utilization",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.datastore.disk.usage",
            AggregationType.Avg,
            { disk_state: "used" },
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.datastore.disk.utilization",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "vcenter.vm.cpu.readiness",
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

      /*
       * Per-object identity key from the resource attributes. Hosts are
       * keyed by datacenter + host name, datastores by datacenter +
       * datastore name, VMs by instance UUID — the same identity the
       * inventory rows use.
       */
      const getObjectKey: (p: AggregatedModel) => string = (
        p: AggregatedModel,
      ): string => {
        const attrs: Record<string, unknown> =
          (p["attributes"] as Record<string, unknown>) || {};
        const dc: string =
          (attrs["resource.vcenter.datacenter.name"] as string) || "";
        const host: string =
          (attrs["resource.vcenter.host.name"] as string) || "";
        const datastore: string =
          (attrs["resource.vcenter.datastore.name"] as string) || "";
        const vmId: string = (attrs["resource.vcenter.vm.id"] as string) || "";
        const vmName: string =
          (attrs["resource.vcenter.vm.name"] as string) || "";
        if (vmId || vmName) {
          return `vm/${vmId || `${dc}/${host}/${vmName}`}`;
        }
        if (datastore) {
          return `datastore/${dc}/${datastore}`;
        }
        if (host) {
          return `host/${dc}/${host}`;
        }
        return "";
      };

      type TimeValuePoint = { x: Date; y: number };

      /* Collect (bucket, object) → value for one metric. */
      const collectByBucketAndObject: (
        result: AggregatedResult,
      ) => Map<number, Map<string, number>> = (
        result: AggregatedResult,
      ): Map<number, Map<string, number>> => {
        const out: Map<number, Map<string, number>> = new Map();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const key: string = getObjectKey(p);
          if (!key) {
            continue;
          }
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          let perObject: Map<string, number> | undefined = out.get(t);
          if (!perObject) {
            perObject = new Map();
            out.set(t, perObject);
          }
          perObject.set(key, v);
        }
        return out;
      };

      const toSortedPoints: (
        perBucket: Map<number, number>,
      ) => Array<TimeValuePoint> = (
        perBucket: Map<number, number>,
      ): Array<TimeValuePoint> => {
        return Array.from(perBucket.entries())
          .map(([t, y]: [number, number]): TimeValuePoint => {
            return { x: new Date(t), y: y };
          })
          .sort((a: TimeValuePoint, b: TimeValuePoint): number => {
            return a.x.getTime() - b.x.getTime();
          });
      };

      const meanInRecentWindow: (
        series: Array<TimeValuePoint>,
      ) => number | null = (series: Array<TimeValuePoint>): number | null => {
        if (series.length === 0) {
          return null;
        }
        const tileWindowStartMs: number = tileWindowStart.getTime();
        let sum: number = 0;
        let count: number = 0;
        for (const p of series) {
          if (p.x.getTime() < tileWindowStartMs) {
            continue;
          }
          sum += p.y;
          count++;
        }
        if (count === 0) {
          for (const p of series) {
            sum += p.y;
            count++;
          }
        }
        return count > 0 ? sum / count : null;
      };

      /*
       * Memory in use per host per bucket, read first: a host reporting
       * none is not running (vCenter cannot reach it, or it is off or in
       * standby), and the vCenter's CPU and memory leave it out in that
       * bucket rather than count its capacity as idle
       * (getVMwareHostsReportingNoMemory).
       */
      const memUsageByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(hostMemUsageResult);

      /*
       * vCenter CPU% per bucket — capacity-weighted across host series.
       * Falls back to a plain mean of the utilizations when no
       * vcenter.host.cpu.capacity series exists in the window.
       */
      const cpuByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(hostCpuResult);
      const cpuCapacityByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(hostCpuCapacityResult);

      const cpuPerBucket: Map<number, number> = new Map();
      for (const [t, utilizations] of cpuByBucket.entries()) {
        const capacities: Map<string, number> | undefined =
          cpuCapacityByBucket.get(t);
        const notRunning: Set<string> = getVMwareHostsReportingNoMemory(
          memUsageByBucket.get(t),
        );
        let weightedSum: number = 0;
        let weightTotal: number = 0;
        let plainSum: number = 0;
        let plainCount: number = 0;
        for (const [key, utilization] of utilizations.entries()) {
          if (notRunning.has(key)) {
            continue;
          }
          plainSum += utilization;
          plainCount++;
          const capacity: number | undefined = capacities?.get(key);
          if (capacity !== undefined && capacity > 0) {
            weightedSum += utilization * capacity;
            weightTotal += capacity;
          }
        }
        if (weightTotal > 0) {
          cpuPerBucket.set(t, weightedSum / weightTotal);
        } else if (plainCount > 0) {
          cpuPerBucket.set(t, plainSum / plainCount);
        }
      }
      const cpuPoints: Array<TimeValuePoint> = toSortedPoints(cpuPerBucket);

      /*
       * Memory: Σ usage and Σ capacity (MiB) per bucket across the host
       * series of the hosts that run in it.
       */
      const memCapacityByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(hostMemCapacityResult);
      const memUtilizationByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(hostMemUtilizationResult);

      const memPercentPerBucket: Map<number, number> = new Map();
      let latestMemUsed: number | null = null;
      let latestMemCapacity: number | null = null;
      let latestMemTs: number = 0;
      for (const [t, usages] of memUsageByBucket.entries()) {
        const notRunning: Set<string> = getVMwareHostsReportingNoMemory(usages);
        let usedSum: number = 0;
        for (const v of usages.values()) {
          usedSum += v;
        }
        const capacities: Map<string, number> | undefined =
          memCapacityByBucket.get(t);
        if (capacities && capacities.size > 0) {
          let capacitySum: number = 0;
          for (const [key, v] of capacities.entries()) {
            if (!notRunning.has(key)) {
              capacitySum += v;
            }
          }
          if (capacitySum > 0) {
            memPercentPerBucket.set(t, (usedSum / capacitySum) * 100);
            if (t > latestMemTs) {
              latestMemTs = t;
              latestMemUsed = usedSum * MIB;
              latestMemCapacity = capacitySum * MIB;
            }
          }
        }
      }
      if (memPercentPerBucket.size === 0) {
        // No capacity series — plain mean of the receiver's own utilization.
        for (const [t, utilizations] of memUtilizationByBucket.entries()) {
          const notRunning: Set<string> = getVMwareHostsReportingNoMemory(
            memUsageByBucket.get(t),
          );
          let sum: number = 0;
          let count: number = 0;
          for (const [key, v] of utilizations.entries()) {
            if (notRunning.has(key)) {
              continue;
            }
            sum += v;
            count++;
          }
          if (count > 0) {
            memPercentPerBucket.set(t, sum / count);
          }
        }
      }
      const memoryPercentPoints: Array<TimeValuePoint> =
        toSortedPoints(memPercentPerBucket);

      // Datastores: Σ used bytes per bucket across datastore series.
      const datastoreUsedByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(datastoreUsedResult);
      const datastorePerBucket: Map<number, number> = new Map();
      for (const [t, usages] of datastoreUsedByBucket.entries()) {
        let sum: number = 0;
        for (const v of usages.values()) {
          sum += v;
        }
        datastorePerBucket.set(t, sum);
      }
      const datastorePoints: Array<TimeValuePoint> =
        toSortedPoints(datastorePerBucket);

      // Worst datastore utilization per bucket (for the tile fallback).
      const datastoreUtilizationByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(datastoreUtilizationResult);
      const datastoreWorstPerBucket: Map<number, number> = new Map();
      for (const [t, utilizations] of datastoreUtilizationByBucket.entries()) {
        let worst: number | null = null;
        for (const v of utilizations.values()) {
          if (worst === null || v > worst) {
            worst = v;
          }
        }
        if (worst !== null) {
          datastoreWorstPerBucket.set(t, worst);
        }
      }
      const datastoreWorstPoints: Array<TimeValuePoint> = toSortedPoints(
        datastoreWorstPerBucket,
      );

      // VM CPU ready: mean and max per bucket across powered-on VM series.
      const cpuReadyByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndObject(vmCpuReadyResult);
      const cpuReadyAvgPerBucket: Map<number, number> = new Map();
      const cpuReadyMaxPerBucket: Map<number, number> = new Map();
      const cpuReadyVmKeys: Set<string> = new Set();
      for (const [t, readiness] of cpuReadyByBucket.entries()) {
        let sum: number = 0;
        let count: number = 0;
        let max: number = 0;
        for (const [key, v] of readiness.entries()) {
          cpuReadyVmKeys.add(key);
          sum += v;
          count++;
          max = Math.max(max, v);
        }
        if (count > 0) {
          cpuReadyAvgPerBucket.set(t, sum / count);
          cpuReadyMaxPerBucket.set(t, max);
        }
      }
      const cpuReadyAvgPoints: Array<TimeValuePoint> =
        toSortedPoints(cpuReadyAvgPerBucket);
      const cpuReadyMaxPoints: Array<TimeValuePoint> =
        toSortedPoints(cpuReadyMaxPerBucket);

      setCpuSeries(
        cpuPoints.length > 0
          ? [{ seriesName: tx("Host CPU %"), data: cpuPoints }]
          : [],
      );
      setMemorySeries(
        memoryPercentPoints.length > 0
          ? [{ seriesName: tx("Host Memory %"), data: memoryPercentPoints }]
          : [],
      );
      setDatastoreSeries(
        datastorePoints.length > 0
          ? [{ seriesName: tx("Datastore Used"), data: datastorePoints }]
          : [],
      );
      setCpuReadySeries(
        [
          cpuReadyAvgPoints.length > 0
            ? { seriesName: tx("Avg"), data: cpuReadyAvgPoints }
            : null,
          cpuReadyMaxPoints.length > 0
            ? { seriesName: tx("Max"), data: cpuReadyMaxPoints }
            : null,
        ].filter((s: SeriesPoint | null): s is SeriesPoint => {
          return s !== null;
        }),
      );

      setGoldenStats({
        hostCpuPercent: meanInRecentWindow(cpuPoints),
        hostMemoryPercent: meanInRecentWindow(memoryPercentPoints),
        hostMemoryUsedBytes: latestMemUsed,
        hostMemoryCapacityBytes: latestMemCapacity,
        vmCpuReadyAvgPercent: meanInRecentWindow(cpuReadyAvgPoints),
        vmCpuReadyMaxPercent: meanInRecentWindow(cpuReadyMaxPoints),
        vmCpuReadyVmCount: cpuReadyVmKeys.size,
        datastoreWorstPercent: meanInRecentWindow(datastoreWorstPoints),
      });

      setChartWindow({ start: startDate, end: endDate });
      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
    } catch (err) {
      if (!isStale()) {
        setGoldenError(API.getFriendlyMessage(err));
      }
    } finally {
      /*
       * A superseded load leaves the spinner, and the timer, to the load
       * that replaced it.
       */
      if (!isStale()) {
        setIsRefreshing(false);
        setIsGoldenLoading(false);
        goldenLoadInFlightRef.current = false;
      }
    }
  };

  /*
   * Ref pattern so the refresh interval picks up the latest closure
   * (timeRange / vCenter name) without tearing the timer down on every
   * render.
   */
  const loadGoldenMetricsRef: React.MutableRefObject<
    (vcenterName: string) => Promise<void>
  > = useRef<(vcenterName: string) => Promise<void>>(loadGoldenMetrics);
  loadGoldenMetricsRef.current = loadGoldenMetrics;

  const fetchVCenter: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: VMwareVCenter | null = await ModelAPI.getItem({
        modelType: VMwareVCenter,
        id: modelId,
        select: {
          name: true,
          description: true,
          otelCollectorStatus: true,
          lastSeenAt: true,
          agentVersion: true,
          collectionMethod: true,
          datacenterCount: true,
          clusterCount: true,
          hostCount: true,
          vmCount: true,
          poweredOnVmCount: true,
          datastoreCount: true,
          resourcePoolCount: true,
          datastoreCapacityBytes: true,
          datastoreUsedBytes: true,
        },
      });
      setVCenter(item);
      setIsLoading(false);

      if (item?.name) {
        // Fire section fetches independently — no Promise.all.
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
    fetchVCenter().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  /*
   * Re-fetch golden metrics whenever the user picks a different time
   * range. vCenter metadata and inventory stay cached.
   */
  useEffect(() => {
    if (vcenter?.name) {
      void loadGoldenMetricsRef.current(vcenter.name);
    }
  }, [timeRange]);

  /*
   * Pauses while the tab is hidden and catches up once when it is shown
   * again; the reader's interval is kept under REFRESH_STORAGE_KEY. A golden
   * load still running, whoever started it, is left to land (see
   * goldenLoadInFlightRef) while the inventory still refreshes. The
   * inventory read is the tick's promise, so a tick that comes while it is
   * still running waits for it instead of reading again on top.
   */
  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: REFRESH_STORAGE_KEY,
    onRefresh: async (): Promise<void> => {
      if (!vcenter?.name) {
        return;
      }
      // Let a golden load that is still running land.
      if (!goldenLoadInFlightRef.current) {
        void loadGoldenMetricsRef.current(vcenter.name);
      }
      const inventoryRead: Promise<void> = loadInventory();
      setDetailsRefresher((prev: boolean) => {
        return !prev;
      });
      await inventoryRead;
    },
  });

  const onManualRefresh: () => void = (): void => {
    if (vcenter?.name) {
      void loadGoldenMetricsRef.current(vcenter.name);
      void loadInventory();
      setDetailsRefresher((prev: boolean) => {
        return !prev;
      });
    }
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!vcenter) {
    return <ErrorMessage message="vCenter not found." />;
  }

  /*
   * Inventory first, vCenter snapshot columns (written by the same
   * ingest scan) as the fallback while the inventory is in flight.
   */
  const datacenterCount: number =
    inventory?.datacenterCount || vcenter.datacenterCount || 0;
  const clusterCount: number =
    inventory?.clusterCount || vcenter.clusterCount || 0;
  const hostCount: number = inventory?.hostCount || vcenter.hostCount || 0;
  const vmTotal: number = inventory?.vmTotal ?? vcenter.vmCount ?? 0;
  const vmPoweredOn: number =
    inventory?.vmPoweredOn ?? vcenter.poweredOnVmCount ?? 0;
  /*
   * The ingest writes the vCenter's powered-on count once a collection
   * carried VMs: before that, power state is not known yet.
   */
  const vmPowerStateKnown: boolean =
    vcenter.poweredOnVmCount !== null && vcenter.poweredOnVmCount !== undefined;
  const datastoreCount: number =
    inventory?.datastoreCount || vcenter.datastoreCount || 0;

  const clusterHostsTotal: number = inventory?.clusterHostsTotal || 0;
  const clusterHostsEffective: number = inventory?.clusterHostsEffective || 0;
  const hostEffectivenessPct: number | null =
    clusterHostsTotal > 0
      ? (clusterHostsEffective / clusterHostsTotal) * 100
      : null;

  /*
   * Why clustered hosts are not effective, the most urgent first, and the
   * bar's colour as the rules read it (VMwareNotEffectiveHosts).
   */
  const effectiveHostsReasons: Array<string> = inventory
    ? getVMwareNotEffectiveHostsText(
        inventory.clusterHostsNotEffective,
        translator,
      )
    : [];
  const effectiveHostsTone: GoldenMetricTileTone = inventory
    ? getVMwareNotEffectiveHostsTone(inventory.clusterHostsNotEffective)
    : "positive";

  const hasTopConsumers: boolean = Boolean(
    inventory &&
      (inventory.topHostsByCpu.length > 0 ||
        inventory.topHostsByMemory.length > 0 ||
        inventory.topDatastoresByUtilization.length > 0 ||
        inventory.topVmsByCpuReady.length > 0),
  );

  const vcenterHealth: VCenterHealth = inventory?.health || "Healthy";
  const attentionItems: Array<ResourceAttentionItem> =
    inventory?.attentionItems || [];

  /*
   * When the collector is disconnected the inventory snapshot is stale, so
   * the derived health is no longer trustworthy: the hero says Health
   * Unknown and Needs attention is left out, as on every resource product.
   */
  const isVCenterConnected: boolean = ["connected", "active"].includes(
    ((vcenter?.otelCollectorStatus as string) || "").toLowerCase(),
  );

  const partRoutes: VMwarePartRoutes = getVMwarePartRoutes(modelId);

  /*
   * The hosts "N/M ESXi hosts connected" is short of that need attention,
   * one count per state, while the vCenter reports: each opens exactly
   * those hosts, why and where they sit (#9594).
   */
  const hostProblems: Array<ResourceAttentionPillProps> = [];
  // "1 not responding": the words the Effective hosts tile counts them in.
  const hostCountWords: (
    key: keyof VMwareNotEffectiveHosts,
    count: number,
  ) => string = (key: keyof VMwareNotEffectiveHosts, count: number): string => {
    const words: (typeof VMWARE_NOT_EFFECTIVE_HOSTS_WORDS)[number] | undefined =
      VMWARE_NOT_EFFECTIVE_HOSTS_WORDS.find(
        (candidate: (typeof VMWARE_NOT_EFFECTIVE_HOSTS_WORDS)[number]) => {
          return candidate.key === key;
        },
      );
    return words
      ? translator.translatePlural(
          { one: words.one, other: words.other },
          count,
        )
      : translator.formatNumber(count);
  };
  if (inventory && isVCenterConnected) {
    const readAt: Date = OneUptimeDate.getCurrentDate();
    const notResponding: Array<ResourceAttentionItem> =
      getVMwareHostProblemItems({
        rows: inventory.rows,
        state: VMwareHostState.NotResponding,
        now: readAt,
        routeFor: partRoutes.getPartRoute,
        rules,
      });
    if (notResponding.length > 0) {
      hostProblems.push({
        testId: "vmware-hero-hosts-not-responding",
        label: hostCountWords("notResponding", notResponding.length),
        tone: "danger",
        hint: "Show which hosts and why",
        dialog: {
          title: translator.translatePlural(
            {
              one: "{{count}} host not responding",
              other: "{{count}} hosts not responding",
            },
            notResponding.length,
          ),
          items: notResponding,
          emptyMessage: "Every host is responding now.",
          showKind: false,
        },
      });
    }
    const noUsage: Array<ResourceAttentionItem> = getVMwareHostProblemItems({
      rows: inventory.rows,
      state: VMwareHostState.NoUsage,
      now: readAt,
      routeFor: partRoutes.getPartRoute,
      rules,
    });
    if (noUsage.length > 0) {
      hostProblems.push({
        testId: "vmware-hero-hosts-no-usage",
        label: hostCountWords("noUsage", noUsage.length),
        tone: "warning",
        hint: "Show which hosts and why",
        dialog: {
          title: translator.translatePlural(
            {
              one: "{{count}} host reporting no usage",
              other: "{{count}} hosts reporting no usage",
            },
            noUsage.length,
          ),
          items: noUsage,
          emptyMessage: "Every host reports its usage now.",
          showKind: false,
        },
      });
    }
  }

  const hostsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.VMWARE_VCENTER_VIEW_HOSTS] as Route,
    { modelId: modelId },
  );
  const virtualMachinesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINES] as Route,
    { modelId: modelId },
  );
  const datastoresRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.VMWARE_VCENTER_VIEW_DATASTORES] as Route,
    { modelId: modelId },
  );
  const clustersRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.VMWARE_VCENTER_VIEW_CLUSTERS] as Route,
    { modelId: modelId },
  );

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
    const status: string = (vcenter.otelCollectorStatus as string) || "";
    const lastSeenAt: Date | undefined = vcenter.lastSeenAt;
    /*
     * One whole sentence either way: an English "never" in a translated
     * "Last seen {{time}}" would read in two languages at once.
     */
    const lastSeenText: string = lastSeenAt
      ? translator.translateTemplate("Last seen {{time}}", {
          time: OneUptimeDate.fromNow(lastSeenAt),
        })
      : translator.translateText("Never seen") || "Never seen";

    const isConnected: boolean =
      status.toLowerCase() === "connected" || status.toLowerCase() === "active";

    const displayName: string =
      (vcenter.name as string | undefined) || "Untitled vCenter";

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

    /*
     * The count chips open their list: the Overview's one step to the
     * hosts, the VMs, the datastores and the clusters (the side menu has
     * the rest).
     */
    const specChips: Array<{
      icon: IconProp;
      label: string;
      route?: Route | undefined;
      testId?: string | undefined;
      // What is wrong among them, after the chip (#9594).
      problems?: Array<ResourceAttentionPillProps> | undefined;
    }> = [];
    if (datacenterCount > 0) {
      specChips.push({
        icon: IconProp.Folder,
        testId: "vmware-hero-datacenters",
        label: translator.translatePlural(
          { one: "{{count}} datacenter", other: "{{count}} datacenters" },
          datacenterCount,
        ),
      });
    }
    if (clusterCount > 0) {
      specChips.push({
        icon: IconProp.SquareStack,
        route: clustersRoute,
        testId: "vmware-hero-clusters",
        label: translator.translatePlural(
          { one: "{{count}} cluster", other: "{{count}} clusters" },
          clusterCount,
        ),
      });
    }
    if (hostCount > 0) {
      specChips.push({
        icon: IconProp.ServerStack,
        route: hostsRoute,
        testId: "vmware-hero-hosts",
        problems: hostProblems,
        /*
         * How many vCenter can reach, while the inventory says so and
         * the vCenter reports: the first number a vSphere admin looks for.
         */
        label:
          inventory && isVCenterConnected
            ? translator.translatePlural(
                {
                  one: "{{connected}}/{{count}} ESXi host connected",
                  other: "{{connected}}/{{count}} ESXi hosts connected",
                },
                hostCount,
                // In the reader's digits, as the count beside it is.
                {
                  connected: translator.formatNumber(
                    inventory.connectedHostCount,
                  ),
                },
              )
            : translator.translatePlural(
                { one: "{{count}} ESXi host", other: "{{count}} ESXi hosts" },
                hostCount,
              ),
      });
    }
    if (vmTotal > 0) {
      specChips.push({
        icon: IconProp.Cube,
        route: virtualMachinesRoute,
        testId: "vmware-hero-vms",
        label: vmPowerStateKnown
          ? translator.translatePlural(
              {
                one: "{{poweredOn}}/{{count}} VM powered on",
                other: "{{poweredOn}}/{{count}} VMs powered on",
              },
              vmTotal,
              { poweredOn: translator.formatNumber(vmPoweredOn) },
            )
          : translator.translatePlural(
              { one: "{{count}} VM", other: "{{count}} VMs" },
              vmTotal,
            ),
      });
    }
    const templateCount: number = inventory?.templateCount ?? 0;
    if (templateCount > 0) {
      specChips.push({
        icon: IconProp.DocumentDuplicate,
        route: virtualMachinesRoute,
        testId: "vmware-hero-templates",
        label: translator.translatePlural(
          { one: "{{count}} template", other: "{{count}} templates" },
          templateCount,
        ),
      });
    }
    if (datastoreCount > 0) {
      specChips.push({
        icon: IconProp.Database,
        route: datastoresRoute,
        testId: "vmware-hero-datastores",
        label: translator.translatePlural(
          { one: "{{count}} datastore", other: "{{count}} datastores" },
          datastoreCount,
        ),
      });
    }
    /*
     * Every chip here is a count. The agent version is metadata, drawn after
     * them by AgentVersion, so it never earns the row an (i).
     */
    const hasCountChips: boolean = specChips.length > 0;

    return (
      <div className="relative mb-6 rounded-xl border border-gray-200 bg-white shadow-sm">
        {/*
         * `overflow-hidden` belongs on the gradient layer, not the
         * card itself — the time-range picker dropdown renders out
         * of the hero and would otherwise get clipped by the card's
         * rounded bounds.
         */}
        <div className="absolute inset-0 overflow-hidden rounded-xl pointer-events-none">
          <div
            className="absolute inset-x-0 top-0 h-24 bg-gradient-to-br from-sky-50 via-white to-white"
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
                <div className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-lg bg-white ring-1 ring-inset ring-sky-200 shadow-sm">
                  <Icon
                    icon={IconProp.VMware}
                    className="h-6 w-6 text-sky-700"
                  />
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="text-xl font-semibold text-gray-900 truncate">
                      {displayName}
                    </h1>
                    <span className="inline-flex items-center gap-1">
                      <span
                        data-testid="vmware-hero-connection"
                        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${connectionBadgeClass}`}
                      >
                        <span
                          className={`h-1.5 w-1.5 rounded-full ${connectionDotClass}`}
                        />
                        {connectionLabel}
                      </span>
                      <InfoTooltip
                        label="Data Status"
                        text={VMWARE_METRIC_DESCRIPTIONS.overviewAgentStatus}
                      />
                    </span>
                    {/*
                     * A vCenter that has reported nothing yet has no health
                     * to tell: "Healthy" there would be a guess.
                     */}
                    {!isInventoryLoading &&
                      !inventoryError &&
                      (inventory?.rows.length ?? 0) > 0 && (
                        <span className="inline-flex items-center gap-1">
                          {/*
                           * Health Unknown in grey while the vCenter is not
                           * connected (its last inventory is stale);
                           * Degraded or Unhealthy opens why
                           * (ResourceHealthPill).
                           */}
                          <ResourceHealthPill
                            health={vcenterHealth}
                            isConnected={isConnected}
                            items={attentionItems}
                            testId="vmware-hero-health"
                            words={VMWARE_HEALTH_WORDS}
                          />
                          <InfoTooltip
                            label="vCenter Health"
                            text={
                              VMWARE_METRIC_DESCRIPTIONS.overviewVCenterHealth
                            }
                          />
                        </span>
                      )}
                  </div>
                  <ResourceHeroDescription
                    text={vcenter.description as string | undefined}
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

            {(specChips.length > 0 || Boolean(vcenter.agentVersion)) && (
              <div className="mt-4 flex flex-wrap items-center gap-1.5">
                {specChips.map(
                  (
                    chip: {
                      icon: IconProp;
                      label: string;
                      route?: Route | undefined;
                      testId?: string | undefined;
                      problems?: Array<ResourceAttentionPillProps> | undefined;
                    },
                    idx: number,
                  ): ReactElement => {
                    const content: ReactElement = (
                      <>
                        <Icon
                          icon={chip.icon}
                          className="h-3 w-3 text-gray-500"
                        />
                        <span className="font-medium">{chip.label}</span>
                      </>
                    );
                    if (chip.route) {
                      return (
                        <React.Fragment key={`spec-${idx}`}>
                          <Link
                            to={chip.route}
                            dataTestId={chip.testId}
                            className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-gray-50 px-2 py-1 text-xs text-gray-700 hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                          >
                            {content}
                          </Link>
                          {/*
                           * What is wrong among them: each opens which,
                           * and why.
                           */}
                          {(chip.problems || []).map(
                            (
                              problem: ResourceAttentionPillProps,
                            ): ReactElement => {
                              return (
                                <ResourceAttentionPill
                                  key={problem.testId}
                                  {...problem}
                                />
                              );
                            },
                          )}
                        </React.Fragment>
                      );
                    }
                    return (
                      <Pill
                        key={`spec-${idx}`}
                        text={chip.label}
                        isUserContent={true}
                        tone={PillTone.Neutral}
                        icon={chip.icon}
                        dataTestId={chip.testId}
                      />
                    );
                  },
                )}
                {/*
                 * One (i) for the count chips, right after the last of
                 * them: after the agent version chip it read as that chip's,
                 * alone on the row's second line where the chips wrap. A row
                 * holding only the agent version chip is metadata and gets
                 * none.
                 */}
                {hasCountChips && (
                  <InfoTooltip
                    label="vCenter inventory counts"
                    text={VMWARE_METRIC_DESCRIPTIONS.overviewInventoryCounts}
                  />
                )}
                <AgentVersion
                  kind={AgentKind.VMwareAgent}
                  version={vcenter.agentVersion}
                  variant="chip"
                />
              </div>
            )}
          </div>
        </div>
      </div>
    );
  };

  const renderGoldenMetrics: () => ReactElement = (): ReactElement => {
    if (isGoldenLoading && !goldenStats) {
      return (
        <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-5">
          {Array.from({ length: 5 }, (_: unknown, idx: number) => {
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

    /*
     * Datastore tile: the inventory's worst datastore (instant, names the
     * culprit) wins; the ClickHouse worst-per-bucket mean is the fallback
     * while the inventory is in flight.
     */
    const worstDatastorePercent: number | null =
      inventory?.worstDatastorePercent ?? s.datastoreWorstPercent;

    /*
     * Five tiles: how many hosts can run VMs, how busy they are, the fullest
     * datastore and how long VMs wait for a CPU. How many VMs run is the
     * hero's count chip, one step from the list. A tile draws its title and
     * line as given, so the page hands them in the reader's language.
     */
    return (
      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-5">
        <GoldenMetricTile
          title="Effective hosts"
          icon={IconProp.Heartbeat}
          iconColor="emerald"
          value={
            hostEffectivenessPct === null
              ? undefined
              : // Counts in the reader's digits, as the hero's chips write them.
                `${translator.formatNumber(clusterHostsEffective)}/${translator.formatNumber(clusterHostsTotal)}`
          }
          sublabel={
            clusterHostsEffective < clusterHostsTotal &&
            effectiveHostsReasons.length > 0
              ? effectiveHostsReasons.join(" · ")
              : tx("clustered hosts DRS/HA can schedule")
          }
          percent={hostEffectivenessPct}
          tone={effectiveHostsTone}
          description={VMWARE_METRIC_DESCRIPTIONS.overviewHostEffectiveness}
        />
        <GoldenMetricTile
          title="Host CPU"
          icon={IconProp.ChartBar}
          iconColor="blue"
          value={formatPercent(s.hostCpuPercent)}
          sublabel="capacity-weighted across ESXi hosts"
          percent={s.hostCpuPercent}
          description={VMWARE_METRIC_DESCRIPTIONS.overviewHostCpu}
        />
        <GoldenMetricTile
          title="Host Memory"
          icon={IconProp.SquareStack}
          iconColor="violet"
          value={formatPercent(s.hostMemoryPercent)}
          sublabel={
            s.hostMemoryUsedBytes !== null && s.hostMemoryCapacityBytes !== null
              ? translator.translateTemplate("{{used}} of {{total}}", {
                  used: formatBytes(s.hostMemoryUsedBytes),
                  total: formatBytes(s.hostMemoryCapacityBytes),
                })
              : tx("of ESXi host memory")
          }
          percent={s.hostMemoryPercent}
          thresholds={{ warn: 80, danger: 95 }}
          description={VMWARE_METRIC_DESCRIPTIONS.overviewHostMemory}
        />
        <GoldenMetricTile
          title="Datastores"
          icon={IconProp.Database}
          iconColor="amber"
          value={formatPercent(worstDatastorePercent)}
          sublabel={
            inventory?.worstDatastoreName
              ? translator.translateTemplate("fullest: {{storageName}}", {
                  storageName: inventory.worstDatastoreName,
                })
              : tx("fullest datastore")
          }
          percent={worstDatastorePercent}
          thresholds={{
            warn: getVMwareThresholdLine(vcenterRules.datastoreWarningPercent),
            danger: getVMwareThresholdLine(
              vcenterRules.datastoreCriticalPercent,
            ),
          }}
          description={VMWARE_METRIC_DESCRIPTIONS.overviewDatastores}
        />
        <GoldenMetricTile
          title="VM CPU Ready"
          icon={IconProp.CPUChip}
          iconColor="sky"
          value={formatPercent(s.vmCpuReadyAvgPercent)}
          sublabel={
            s.vmCpuReadyMaxPercent !== null
              ? translator.translatePlural(
                  {
                    one: "max {{max}} across {{count}} powered-on VM",
                    other: "max {{max}} across {{count}} powered-on VMs",
                  },
                  s.vmCpuReadyVmCount,
                  { max: formatPercent(s.vmCpuReadyMaxPercent) },
                )
              : tx("avg across powered-on VMs")
          }
          percent={s.vmCpuReadyAvgPercent}
          /*
           * CPU ready is a contention signal, not a utilization: the
           * average across VMs against VMware's guidance, amber at 5 and red
           * at 10 - no finding of a VM's own, which Needs attention judges by
           * the project's rule.
           */
          thresholds={{ warn: 5, danger: VMWARE_CPU_READY_WARNING_PERCENT }}
          description={VMWARE_METRIC_DESCRIPTIONS.overviewVmCpuReady}
        />
      </div>
    );
  };

  const renderChartCard: (params: {
    title: string;
    icon: IconProp;
    iconColor: "blue" | "violet" | "amber" | "emerald" | "sky";
    data: Array<SeriesPoint>;
    yAxis?: YAxis;
    showLegend?: boolean;
    // What the chart plots, in an (i) beside the title.
    description?: string | undefined;
  }) => ReactElement = (params: {
    title: string;
    icon: IconProp;
    iconColor: "blue" | "violet" | "amber" | "emerald" | "sky";
    data: Array<SeriesPoint>;
    yAxis?: YAxis;
    showLegend?: boolean;
    description?: string | undefined;
  }): ReactElement => {
    const colors: { bg: string; ring: string; text: string } =
      tileColorClasses[params.iconColor];

    /*
     * One header for the skeleton and the loaded card, so the (i) is there
     * from the first paint rather than appearing once the data lands.
     */
    const header: ReactElement = (
      <div className="flex items-center justify-between mb-3">
        <div className="flex min-w-0">
          {/*
           * In the reader's language, as a tile's title; a long German word
           * breaks inside its box rather than running under the icon, and
           * the (i) follows its last word (#7348, #8044).
           */}
          <WordsWithInfoTooltip
            className="min-w-0 text-xs font-medium text-gray-500 uppercase tracking-wider hyphens-auto [overflow-wrap:anywhere]"
            text={tx(params.title)}
            label={params.title}
            description={params.description}
          />
        </div>
        <div
          className={`flex h-7 w-7 items-center justify-center rounded-md ${colors.bg} ring-1 ring-inset ${colors.ring}`}
        >
          <Icon icon={params.icon} className={`h-3.5 w-3.5 ${colors.text}`} />
        </div>
      </div>
    );

    if (!chartWindow) {
      return (
        <div className="rounded-xl border border-gray-200 bg-white p-4 shadow-sm">
          {header}
          <div className="h-48 animate-pulse rounded-md bg-gray-50" />
        </div>
      );
    }

    const xAxis: ChartXAxis = {
      legend: "Time",
      options: {
        type: XAxisType.Time,
        min: chartWindow.start,
        max: chartWindow.end,
        aggregateType: XAxisAggregateType.Average,
      },
    };
    const yAxis: YAxis = params.yAxis ?? {
      legend: "%",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: 100,
        formatter: (value: number): string => {
          return formatReaderFigure(Math.round(value), {
            decimals: 0,
            isPercent: true,
          });
        },
        precision: YAxisPrecision.NoDecimals,
      },
    };

    return (
      <div className="flex flex-col rounded-xl border border-gray-200 bg-white p-4 shadow-sm">
        {header}
        {/*
         * At the foot of its card: a row of cards grows to its tallest - a
         * legend on two lines, in German or on a phone - and the plots and
         * time axes still line up under the hover line they share (#7125).
         */}
        <div className="mt-auto">
          <LineChartElement
            data={params.data}
            xAxis={xAxis}
            yAxis={yAxis}
            curve={ChartCurve.MONOTONE}
            sync={true}
            syncid={`vmware-overview-${modelId.toString()}`}
            heightInPx={180}
            showLegend={params.showLegend ?? false}
          />
        </div>
      </div>
    );
  };

  const renderGoldenCharts: () => ReactElement = (): ReactElement => {
    if (goldenError) {
      return <Fragment />;
    }

    const bytesYAxis: YAxis = {
      legend: "Bytes",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: "auto",
        precision: YAxisPrecision.NoDecimals,
        formatter: (value: number, precision?: ValueAxisPrecision): string => {
          return ValueFormatter.formatValue(value, "By", {
            language: getDateDisplayLanguage(),
            step: precision?.step,
          });
        },
      },
    };

    const cpuReadyYAxis: YAxis = {
      legend: "%",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: "auto",
        precision: YAxisPrecision.NoDecimals,
        formatter: (value: number): string => {
          return formatReaderFigure(Math.round(value), {
            decimals: 0,
            isPercent: true,
          });
        },
      },
    };

    /*
     * Drag-to-zoom is named once, at the right of the section heading,
     * while the pointer is over the section: four cards share a row, too
     * narrow to hold the hint beside a title and the icon without wrapping.
     */
    return (
      <div className="group/zoomhint mb-6">
        <div className="mb-3 flex items-center justify-between gap-2">
          <div>
            <h2 className="text-sm font-semibold text-gray-900">
              {translator.translateText("vCenter resource usage")}
            </h2>
            <p className="text-xs text-gray-500">
              {translator.translateText(
                "Aggregated across ESXi hosts (CPU/memory), datastores (used space) and powered-on VMs (CPU ready) over the selected time range",
              )}
            </p>
          </div>
          <TimeRangeZoomHint revealOnHover={true} />
        </div>
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
          {renderChartCard({
            title: "Host CPU",
            icon: IconProp.ChartBar,
            iconColor: "blue",
            data: cpuSeries,
            description: VMWARE_METRIC_DESCRIPTIONS.overviewHostCpuChart,
          })}
          {renderChartCard({
            title: "Host Memory",
            icon: IconProp.SquareStack,
            iconColor: "violet",
            data: memorySeries,
            description: VMWARE_METRIC_DESCRIPTIONS.overviewHostMemoryChart,
          })}
          {renderChartCard({
            title: "Datastore Used",
            icon: IconProp.Database,
            iconColor: "amber",
            data: datastoreSeries,
            yAxis: bytesYAxis,
            description: VMWARE_METRIC_DESCRIPTIONS.overviewDatastoreUsedChart,
          })}
          {renderChartCard({
            title: "VM CPU Ready",
            icon: IconProp.CPUChip,
            iconColor: "sky",
            data: cpuReadySeries,
            yAxis: cpuReadyYAxis,
            showLegend: cpuReadySeries.length > 1,
            description: VMWARE_METRIC_DESCRIPTIONS.overviewVmCpuReadyChart,
          })}
        </div>
      </div>
    );
  };

  const renderTopList: (params: {
    rows: Array<TopRow>;
    kind: VMwareResourceKind;
    valueOf: (row: TopRow) => string;
    // The bar's colour, by the line the part's alert fires at.
    toneOf: (row: TopRow) => VMwareUsageTone;
    emptyMessage: string;
  }) => ReactElement = (params: {
    rows: Array<TopRow>;
    kind: VMwareResourceKind;
    valueOf: (row: TopRow) => string;
    toneOf: (row: TopRow) => VMwareUsageTone;
    emptyMessage: string;
  }): ReactElement => {
    if (params.rows.length === 0) {
      return (
        <p className="text-gray-500 text-sm py-8 text-center">
          {tx(params.emptyMessage)}
        </p>
      );
    }
    /*
     * Each row opens its part's page - the whole row, as Needs attention's
     * rows do (ResourcePartRow): a wide target, a focus ring for a keyboard.
     * The name is never cut short: on a phone "esx-wes..." and "esx-we..."
     * were two hosts nobody could tell apart, so it breaks after its dots
     * and its cluster or host moves under it where the line has no room.
     */
    return (
      <ul className="-mx-5 divide-y divide-gray-100">
        {params.rows.map((row: TopRow, index: number) => {
          const pct: number = Math.min(Math.max(row.percent, 0), 100);
          const tone: VMwareUsageTone = params.toneOf(row);
          return (
            <li
              key={row.externalId}
              data-testid="vmware-top-consumer"
              data-tone={tone}
            >
              <ResourcePartRow
                to={partRoutes.getPartRoute(params.kind, row.externalId)}
                className="block"
              >
                <div className="mb-1.5 flex items-start justify-between gap-2">
                  <div className="flex min-w-0 flex-1 items-start gap-2">
                    <span className="w-4 flex-shrink-0 text-xs font-medium leading-5 text-gray-500">
                      {index + 1}.
                    </span>
                    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                      <span
                        className="min-w-0 text-sm font-medium text-gray-900 [overflow-wrap:anywhere]"
                        data-testid="vmware-top-consumer-name"
                      >
                        {/*
                         * Alone on its line beside the value, a name of any
                         * length breaks after its dots: at 1024px beside the
                         * side menu "esx02.acme.example" broke as
                         * "esx02.acme.exampl" / "e".
                         */}
                        <bdi>
                          <BreakableName text={row.name} breaksFromLength={0} />
                        </bdi>
                      </span>
                      {row.context && (
                        <span className="inline-flex max-w-full rounded bg-gray-100 px-1.5 py-0.5 text-xs font-medium text-gray-600 [overflow-wrap:anywhere]">
                          <bdi>
                            <BreakableName
                              text={row.context}
                              breaksFromLength={0}
                            />
                          </bdi>
                        </span>
                      )}
                    </div>
                  </div>
                  <span className="ms-2 flex-shrink-0 text-sm font-semibold leading-5 text-gray-700 tabular-nums">
                    {params.valueOf(row)}
                  </span>
                </div>
                <div className="ps-6">
                  <div className="w-full bg-gray-100 rounded-full h-1.5">
                    {/*
                     * Green, amber past the line the part's alert fires at,
                     * red only where its rules call it broken - as Needs
                     * attention, the lists and the ESXi Hosts card colour
                     * the same part.
                     */}
                    <div
                      data-testid="vmware-top-consumer-bar"
                      className={`h-1.5 rounded-full transition-all duration-300 ${TOP_CONSUMER_BAR_CLASS_NAMES[tone]}`}
                      style={{
                        width: `${Math.max(pct, 2)}%`,
                      }}
                    />
                  </div>
                </div>
              </ResourcePartRow>
            </li>
          );
        })}
      </ul>
    );
  };

  const renderTopSection: (params: {
    title: string;
    subtitle: string;
    icon: IconProp;
    iconBgClass: string;
    iconTextClass: string;
    children: ReactElement;
    testId: string;
    className?: string;
    // What the ranked value means, in an (i) beside the title.
    description?: string | undefined;
  }) => ReactElement = (params: {
    title: string;
    subtitle: string;
    icon: IconProp;
    iconBgClass: string;
    iconTextClass: string;
    children: ReactElement;
    testId: string;
    className?: string;
    description?: string | undefined;
  }): ReactElement => {
    return (
      <div
        className={`p-5 ${params.className || ""}`}
        data-testid={params.testId}
      >
        <div className="flex items-center gap-2 mb-4">
          <div
            className={`w-8 h-8 rounded-lg ${params.iconBgClass} flex items-center justify-center`}
          >
            <Icon
              icon={params.icon}
              className={`h-4 w-4 ${params.iconTextClass}`}
            />
          </div>
          <div className="min-w-0">
            <h4 className="text-sm font-semibold text-gray-900">
              <WordsWithInfoTooltip
                text={tx(params.title)}
                label={params.title}
                description={params.description}
              />
            </h4>
            <p className="text-xs text-gray-500">{tx(params.subtitle)}</p>
          </div>
        </div>
        {params.children}
      </div>
    );
  };

  const renderTopConsumers: () => ReactElement = (): ReactElement => {
    return (
      <div data-testid="vmware-top-consumers">
        <Card
          title="Top Resource Consumers"
          description="The ESXi hosts, datastores and virtual machines using the most of what they have, at vCenter's latest report."
        >
          {isInventoryLoading ? (
            <TableSkeleton rows={5} columns={3} hasHeader={false} />
          ) : (
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-0 lg:divide-x lg:divide-gray-100">
              {renderTopSection({
                testId: "vmware-top-host-cpu",
                title: "Host CPU",
                subtitle: "Top 5 ESXi hosts by CPU utilization",
                icon: IconProp.CPUChip,
                iconBgClass: "bg-blue-50",
                iconTextClass: "text-blue-600",
                description: VMWARE_METRIC_DESCRIPTIONS.topHostsByCpu,
                children: renderTopList({
                  rows: inventory?.topHostsByCpu || [],
                  kind: VMwareResourceKind.Host,
                  valueOf: (row: TopRow): string => {
                    return formatPercent(row.value);
                  },
                  toneOf: (row: TopRow): VMwareUsageTone => {
                    return getVMwareHostLoadTone(
                      row.value,
                      row.warningPercent === undefined
                        ? vcenterRules.hostCpuWarningPercent
                        : row.warningPercent,
                    );
                  },
                  emptyMessage: "No host CPU data available.",
                }),
              })}
              {renderTopSection({
                testId: "vmware-top-host-memory",
                title: "Host Memory",
                subtitle: "Top 5 ESXi hosts by memory usage",
                icon: IconProp.SquareStack,
                iconBgClass: "bg-purple-50",
                iconTextClass: "text-purple-600",
                className: "border-t lg:border-t-0 border-gray-100",
                description: VMWARE_METRIC_DESCRIPTIONS.topHostsByMemory,
                children: renderTopList({
                  rows: inventory?.topHostsByMemory || [],
                  kind: VMwareResourceKind.Host,
                  valueOf: (row: TopRow): string => {
                    return formatBytes(row.value);
                  },
                  toneOf: (row: TopRow): VMwareUsageTone => {
                    return getVMwareHostLoadTone(
                      row.memoryPercent,
                      row.warningPercent === undefined
                        ? vcenterRules.hostMemoryWarningPercent
                        : row.warningPercent,
                    );
                  },
                  emptyMessage: "No host memory data available.",
                }),
              })}
              {renderTopSection({
                testId: "vmware-top-datastores",
                title: "Datastore Utilization",
                subtitle: "Top 5 datastores by used capacity",
                icon: IconProp.Database,
                iconBgClass: "bg-amber-50",
                iconTextClass: "text-amber-600",
                className: "border-t border-gray-100",
                description:
                  VMWARE_METRIC_DESCRIPTIONS.topDatastoresByUtilization,
                children: renderTopList({
                  rows: inventory?.topDatastoresByUtilization || [],
                  kind: VMwareResourceKind.Datastore,
                  valueOf: (row: TopRow): string => {
                    return formatPercent(row.value);
                  },
                  toneOf: (row: TopRow): VMwareUsageTone => {
                    return getVMwareDatastoreFullTone(row.value, vcenterRules);
                  },
                  emptyMessage: "No datastore capacity data available.",
                }),
              })}
              {renderTopSection({
                testId: "vmware-top-vm-cpu-ready",
                title: "VM CPU Ready",
                subtitle: "Top 5 powered-on VMs by CPU ready time",
                icon: IconProp.Cube,
                iconBgClass: "bg-sky-50",
                iconTextClass: "text-sky-600",
                className: "border-t border-gray-100",
                description: VMWARE_METRIC_DESCRIPTIONS.topVmsByCpuReady,
                children: renderTopList({
                  rows: inventory?.topVmsByCpuReady || [],
                  kind: VMwareResourceKind.VirtualMachine,
                  valueOf: (row: TopRow): string => {
                    return formatPercent(row.value);
                  },
                  toneOf: (row: TopRow): VMwareUsageTone => {
                    return getVMwareCpuReadyPercentTone(
                      row.value,
                      row.warningPercent === undefined
                        ? vcenterRules
                        : {
                            ...vcenterRules,
                            vmCpuReadyWarningPercent: row.warningPercent,
                          },
                    );
                  },
                  emptyMessage:
                    "No CPU ready data available — reported only for powered-on VMs.",
                }),
              })}
            </div>
          )}
        </Card>
      </div>
    );
  };

  /*
   * Issue #4105: a drag on any chart sets the page's range to the window
   * dragged out (the charts and the Host CPU / Memory / CPU Ready tiles
   * reload for it); a double-click on any chart, or Reset zoom beside the
   * hero's picker, puts the range from before the zoom back. Inventory,
   * health and top consumers are the current state and stay as they are.
   */
  return (
    <TimeRangeZoomScope timeRange={timeRange} onTimeRangeChange={setTimeRange}>
      {renderHero()}

      {/*
       * A vCenter a probe collects: how the collection is going, and what
       * fixes it when it is not. One the VMware agent sends: how to connect
       * the agent, while it is not connected.
       */}
      {isProbeCollected(vcenter) ? (
        <div className="mb-5">
          <VMwareCollectionStatusCard modelId={modelId} />
        </div>
      ) : (
        <ResourceConnectionGuideCard
          status={vcenter.otelCollectorStatus as string | undefined}
          lastSeenAt={vcenter.lastSeenAt}
          guide={getVMwareVCenterConnectionGuide(
            (vcenter.name as string | undefined) || "",
            getConfiguredOneUptimeUrl(),
          )}
          documentationRoute={RouteUtil.populateRouteParams(
            RouteMap[PageMap.VMWARE_VCENTER_VIEW_DOCUMENTATION] as Route,
            { modelId: modelId },
          )}
        />
      )}

      {/*
       * What needs someone, most urgent first - while the vCenter reports:
       * a disconnected vCenter's last snapshot is no longer the truth, and
       * the hero says Health Unknown instead.
       */}
      {isVCenterConnected && !isInventoryLoading && !inventoryError && (
        <NeedsAttentionCard
          testId="vmware-needs-attention"
          items={attentionItems}
        />
      )}

      {/*
       * A failed read says so in the card's own frame, with Refresh - not a
       * bare sentence under the hero, and never an all-clear - as the
       * Kubernetes Overview says it.
       */}
      {inventoryError && (
        <NeedsAttentionCard
          testId="vmware-needs-attention"
          items={[]}
          error={inventoryError}
          onRetry={() => {
            void loadInventory();
          }}
        />
      )}

      {/* Golden metrics — at-a-glance vCenter health */}
      {renderGoldenMetrics()}

      {/* Golden charts — vCenter resource usage (synced) */}
      {renderGoldenCharts()}

      {/*
       * All its storage together: used, free and capacity across every
       * datastore, at the datastores' levels (#9646).
       */}
      {vcenter && <VMwareStorageCapacityCard vcenter={vcenter} />}

      {/* Each ESXi host at a glance, one step from its page */}
      {inventory && (
        <VMwareHostsCard
          hosts={inventory.hosts}
          datacenters={inventory.datacenters}
          getHostRoute={(externalId: string) => {
            return partRoutes.getPartRoute(VMwareResourceKind.Host, externalId);
          }}
          hostsRoute={hostsRoute}
          now={OneUptimeDate.getCurrentDate()}
        />
      )}

      <ResourceActivityCards
        modelId={modelId}
        resourceQueryKey="vmwareVCenters"
        refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
        incidentsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.VMWARE_VCENTER_VIEW_INCIDENTS] as Route,
          { modelId: modelId },
        )}
        alertsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.VMWARE_VCENTER_VIEW_ALERTS] as Route,
          { modelId: modelId },
        )}
        scheduledMaintenanceRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.VMWARE_VCENTER_VIEW_SCHEDULED_MAINTENANCE] as Route,
          { modelId: modelId },
        )}
      />

      {/*
       * Top Resource Consumers, while there is something to rank: a vCenter
       * that has reported nothing yet, or whose inventory could not be read,
       * drew four "No ... data available." boxes here.
       */}
      {(isInventoryLoading || hasTopConsumers) && renderTopConsumers()}

      {/*
       * What the vCenter reported about itself, and only that
       * (ResourceRecordDetailsCard): its name, description and when it was
       * last seen are the hero's, its labels the header's (a phone's own
       * card under this one). Edited on its Settings page, in the card of
       * the same title.
       */}
      <ResourceRecordDetailsCard<VMwareVCenter>
        modelType={VMwareVCenter}
        modelId={modelId}
        id="vmware-vcenter-overview"
        title="vCenter Details"
        refresher={detailsRefresher}
        settingsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.VMWARE_VCENTER_VIEW_SETTINGS] as Route,
          { modelId: modelId },
        )}
        selectMoreFields={{
          collectionProbe: {
            name: true,
          },
        }}
        facts={[
          /*
           * How its data reaches OneUptime: the VMware Agent, or a probe
           * that logs in to it (the vCenters list's Collected By). Every
           * vCenter is collected one way or the other, so the row is
           * always there - and it says why a probe's vCenter has no Agent
           * Version.
           */
          {
            field: {
              collectionMethod: true,
            },
            title: "Collected By",
            fieldType: FieldType.Element,
            showIf: (): boolean => {
              return true;
            },
            getElement: (item: VMwareVCenter): ReactElement => {
              if (!isProbeCollected(item)) {
                return <span>{translator.translateText("VMware Agent")}</span>;
              }

              return (
                <span>
                  {item.collectionProbe?.name
                    ? translator.translateTemplate("Probe: {{name}}", {
                        name: item.collectionProbe.name,
                      })
                    : translator.translateText("Probe")}
                </span>
              );
            },
          },
          {
            field: {
              agentVersion: true,
            },
            title: "Agent Version",
            fieldType: FieldType.Element,
            getElement: (item: VMwareVCenter): ReactElement => {
              return (
                <AgentVersion
                  kind={AgentKind.VMwareAgent}
                  version={item.agentVersion}
                />
              );
            },
          },
        ]}
      />

      {/*
       * Last on the page: the VMware AI agent's connection, whether AI may
       * investigate, and how fixes run, linking to AI → AI agent.
       */}
      <ResourceAiAgentStatusSummaryCard
        descriptor={getResourceAiAgentDescriptor(AiResourceType.VMwareVCenter)}
        resourceId={modelId}
        refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
      />
    </TimeRangeZoomScope>
  );
};

export default VMwareVCenterOverview;
