import logger, { LogAttributes } from "../Logger";
import LazyPlatformResourceBreakdownLoader from "./LazyPlatformResourceBreakdownLoader";
import LogAggregationService from "../../Services/LogAggregationService";
import VMUtil from "../VM/VMAPI";
import JavaScriptExpressionValues from "./JavaScriptExpressionValues";
import MonitorRecordEvidence from "./MonitorRecordEvidence";
import MonitorEvidenceRedaction from "./MonitorEvidenceRedaction";
import APIRequestCriteria from "./Criteria/APIRequestCriteria";
import CustomCodeMonitoringCriteria from "./Criteria/CustomCodeMonitorCriteria";
import IncomingEmailCriteria from "./Criteria/IncomingEmailCriteria";
import IncomingRequestCriteria from "./Criteria/IncomingRequestCriteria";
import CronJobCriteria from "./Criteria/CronJobCriteria";
import IncomingRequestIncidentGrouping, {
  IncomingRequestGroupingDecision,
} from "./IncomingRequestIncidentGrouping";
import { IOT_DEVICE_ID_ATTRIBUTE_KEY } from "./IoTDeviceAbsenceSeries";
import PerEntityCriteriaFanOut, {
  FanOutEntity,
  MaxEntitiesPerCriteria,
} from "./PerEntityCriteriaFanOut";
import GroupedMonitorRecovery, {
  GroupedCriteriaRole,
  GroupedRecoveryJudgement,
  RecoveryCriteriaCheck,
  SeriesBehindStatusReader,
  WholeMonitorRecoveryJudgement,
} from "./GroupedMonitorRecovery";
import SeriesLabelDisplay from "../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import MetricSeriesFingerprint from "../../../Utils/Metrics/MetricSeriesFingerprint";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import LogGroupCriteriaFanOut from "./LogGroupCriteriaFanOut";
import TraceGroupCriteriaFanOut from "./TraceGroupCriteriaFanOut";
import SSLMonitorCriteria from "./Criteria/SSLMonitorCriteria";
import CriteriaFilterMatchHistory, {
  CriteriaFilterCheck,
  CriteriaFilterMatchHistoryReads,
  FilterKeepingMatchHistory,
  MatchHistoryJudgement,
} from "./Criteria/CriteriaFilterMatchHistory";
import CompareCriteria from "./Criteria/CompareCriteria";
import CheckWindowCounts, {
  CheckWindowCountReads,
  CheckWindowJudgement,
  CheckWindowSource,
} from "./Criteria/CheckWindowCounts";
import PreviousCheckComparison, {
  PreviousCheckReads,
} from "./Criteria/PreviousCheckComparison";
import { OverTimeWindowReads } from "./Criteria/EvaluateOverTime";
import DnsAnswerFingerprint from "./DnsAnswerFingerprint";
import ServerMonitorCriteria from "./Criteria/ServerMonitorCriteria";
import ServerMonitorResponse from "../../../Types/Monitor/ServerMonitor/ServerMonitorResponse";
import CriteriaRecovery, {
  CriteriaHeldText,
  CriteriaHold,
} from "./CriteriaRecovery";
import CriteriaActiveHours from "./CriteriaActiveHours";
import SyntheticMonitoringCriteria from "./Criteria/SyntheticMonitor";
import LogMonitorCriteria from "./Criteria/LogMonitorCriteria";
import SecurityEventsMonitorCriteria from "./Criteria/SecurityEventsMonitorCriteria";
import LlmMonitorCriteria from "./Criteria/LlmMonitorCriteria";
import MetricMonitorCriteria, {
  IsCriteriaInEffect,
  MetricSeriesEvaluationResult,
  MetricSeriesEvaluations,
} from "./Criteria/MetricMonitorCriteria";
import CriteriaInEffect from "./CriteriaInEffect";
import GroupedSeriesGone, {
  GROUPED_SERIES_GONE_MET_NOTE,
  GROUPED_SERIES_GONE_NOT_MET_MESSAGE,
} from "./GroupedSeriesGone";
import MetricWindowCoverage from "./Criteria/MetricWindowCoverage";
import TraceMonitorCriteria from "./Criteria/TraceMonitorCriteria";
import ExceptionMonitorCriteria from "./Criteria/ExceptionMonitorCriteria";
import ProfileMonitorCriteria from "./Criteria/ProfileMonitorCriteria";
import SnmpMonitorCriteria from "./Criteria/SnmpMonitorCriteria";
import DnsMonitorCriteria from "./Criteria/DnsMonitorCriteria";
import DomainMonitorCriteria from "./Criteria/DomainMonitorCriteria";
import DnssecMonitorCriteria from "./Criteria/DnssecMonitorCriteria";
import NtpMonitorCriteria from "./Criteria/NtpMonitorCriteria";
import NtpMonitorResponse from "../../../Types/Monitor/NtpMonitor/NtpMonitorResponse";
import NtpMonitorUtil from "../../../Types/Monitor/NtpMonitor/NtpMonitorUtil";
import PingMonitorResponse from "../../../Types/Monitor/PingMonitor/PingMonitorResponse";
import SqlMonitorCriteria from "./Criteria/SqlMonitorCriteria";
import DatabaseMonitorCriteria from "./Criteria/DatabaseMonitorCriteria";
import ExternalStatusPageMonitorCriteria from "./Criteria/ExternalStatusPageMonitorCriteria";
import ProbeStatusMonitorCriteria from "./Criteria/ProbeStatusMonitorCriteria";
import MonitorCriteriaMessageBuilder, {
  CriteriaFilterText,
} from "./MonitorCriteriaMessageBuilder";
import EvaluationSentenceMemo from "./EvaluationSentenceMemo";
import MonitorCriteriaDataExtractor from "./MonitorCriteriaDataExtractor";
import MonitorCriteriaMessageFormatter from "./MonitorCriteriaMessageFormatter";
import AffectedResourceList, {
  AffectedResourceListDetail,
  AffectedResourceListEntry,
} from "./AffectedResourceList";
import RootCauseList, {
  RootCauseListDetail,
  RootCauseListItem,
} from "./RootCauseList";
import DataToProcess from "./DataToProcess";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorStepSeries, {
  MonitorStepSeriesScope,
} from "../../../Types/Monitor/MonitorStepSeries";
import MonitorStepMetricMonitor, {
  MonitorStepMetricMonitorUtil,
} from "../../../Types/Monitor/MonitorStepMetricMonitor";
import { MonitorStepLogMonitorUtil } from "../../../Types/Monitor/MonitorStepLogMonitor";
import { MonitorStepTraceMonitorUtil } from "../../../Types/Monitor/MonitorStepTraceMonitor";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import MonitorEvaluationSummary, {
  MonitorEvaluationCriteriaResult,
  MonitorEvaluationCriteriaSkipCause,
  MonitorEvaluationEvent,
  MonitorEvaluationFilterResult,
  MonitorEvaluationSeries,
} from "../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorSeriesTable from "./MonitorSeriesTable";
import ProbeApiIngestResponse, {
  MatchedCriteriaResult,
  PerSeriesCriteriaMatch,
  SeriesKeepingStatus,
} from "../../../Types/Probe/ProbeApiIngestResponse";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import RequestFailedDetails from "../../../Types/Probe/RequestFailedDetails";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import {
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import Dictionary from "../../../Types/Dictionary";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "../../../Types/Metrics/MetricFormulaConfigData";
import MetricsViewConfig from "../../../Types/Metrics/MetricsViewConfig";
import MetricExplorerUrl from "../../../Utils/Metrics/MetricExplorerUrl";
import MetricQueryServices from "../../../Utils/Metrics/MetricQueryServices";
import MetricTelemetrySnapshot from "../../../Utils/Monitor/MetricTelemetrySnapshot";
import MonitorResourceSignalScope, {
  ResourceSignal,
  ResourceSignalScope,
} from "../../../Utils/Monitor/MonitorResourceSignalScope";
import {
  CrossSignalQueryParams,
  TelemetryCrossSignalScope,
  toLogsExplorerQueryParams,
  toTracesExplorerQueryParams,
} from "../../../Utils/Telemetry/CrossSignalScope";
import ObjectID from "../../../Types/ObjectID";
import ReturnResult from "../../../Types/IsolatedVM/ReturnResult";
import URL from "../../../Types/API/URL";
import IP from "../../../Types/IP/IP";
import Hostname from "../../../Types/API/Hostname";
import Port from "../../../Types/Port";
import { DashboardClientUrl } from "../../EnvironmentConfig";
import MetricMonitorResponse, {
  PlatformResourceBreakdownSource,
  KubernetesAffectedResource,
  KubernetesResourceBreakdown,
  ProxmoxAffectedResource,
  OpenStackAffectedResource,
  ProxmoxResourceBreakdown,
  OpenStackResourceBreakdown,
  VMwareAffectedResource,
  VMwareResourceBreakdown,
  CephAffectedResource,
  CephResourceBreakdown,
  StorageArrayAffectedResource,
  StorageArrayResourceBreakdown,
  XcpNgAffectedResource,
  XcpNgResourceBreakdown,
  DockerSwarmAffectedResource,
  DockerSwarmResourceBreakdown,
} from "../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MetricSeriesResult, {
  SeriesLabelAttributes,
} from "../../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import MetricCriteriaContext, {
  MetricBreachingSample,
  MetricComponent,
  MetricComponentValue,
  MetricForecastDetails,
  MetricWindowAggregate,
} from "../../../Types/Monitor/MetricMonitor/MetricCriteriaContext";
import MonitorStepDockerMonitor from "../../../Types/Monitor/MonitorStepDockerMonitor";
import MonitorStepHostMonitor from "../../../Types/Monitor/MonitorStepHostMonitor";
import MonitorStepPodmanMonitor from "../../../Types/Monitor/MonitorStepPodmanMonitor";
import MonitorStepIoTMonitor from "../../../Types/Monitor/MonitorStepIoTMonitor";
import MonitorStepProxmoxMonitor from "../../../Types/Monitor/MonitorStepProxmoxMonitor";
import MonitorStepOpenStackMonitor, {
  OpenStackResourceFilters,
} from "../../../Types/Monitor/MonitorStepOpenStackMonitor";
import MonitorStepVMwareMonitor from "../../../Types/Monitor/MonitorStepVMwareMonitor";
import MonitorStepCephMonitor from "../../../Types/Monitor/MonitorStepCephMonitor";
import MonitorStepStorageArrayMonitor, {
  StorageArrayResourceFilters,
} from "../../../Types/Monitor/MonitorStepStorageArrayMonitor";
import MonitorStepDockerSwarmMonitor from "../../../Types/Monitor/MonitorStepDockerSwarmMonitor";
import MonitorStepXcpNgMonitor, {
  XcpNgResourceFilters,
} from "../../../Types/Monitor/MonitorStepXcpNgMonitor";
import { getXcpNgMetricByMetricName } from "../../../Types/Monitor/XcpNgMetricCatalog";
import { XcpNgScope } from "../../../Types/XcpNg/XcpNgTelemetry";
import MetricValueFormatter from "../../../Utils/Monitor/MetricValueFormatter";
import { getKubernetesMetricByMetricName } from "../../../Types/Monitor/KubernetesMetricCatalog";
import { getProxmoxMetricByMetricName } from "../../../Types/Monitor/ProxmoxMetricCatalog";
import { getOpenStackMetricByMetricName } from "../../../Types/Monitor/OpenStackMetricCatalog";
import { getVMwareMetricByMetricName } from "../../../Types/Monitor/VMwareMetricCatalog";
import { getCephMetricByMetricName } from "../../../Types/Monitor/CephMetricCatalog";
import { getStorageArrayMetric } from "../../../Types/Monitor/StorageArrayMetricCatalog";
import StorageArrayResourceKind from "../../../Types/StorageArray/StorageArrayResourceKind";
import StorageArrayResourceKindUtil from "../../../Types/StorageArray/StorageArrayResourceKindUtil";
import { withMeaningKeyAsItsWord } from "../../../Types/MeaningKeys";
import StorageArrayPlatformRegistry from "../../../Types/StorageArray/StorageArrayPlatformRegistry";
import StorageSystemUtil from "../../../Types/StorageArray/StorageSystemUtil";
import { getDockerSwarmMetricByMetricName } from "../../../Types/Monitor/DockerSwarmMetricCatalog";
import PlatformMetricUnitUtil from "../../../Utils/Monitor/PlatformMetricUnitUtil";
import MetricUnitUtil from "../../../Utils/MetricUnitUtil";
import PlatformResourceIdentity, {
  CephResourceIdentity,
  DockerSwarmResourceIdentity,
  KubernetesResourceIdentity,
  ProxmoxResourceIdentity,
  OpenStackResourceIdentity,
  StorageArrayResourceIdentity,
  VMwareResourceIdentity,
  XcpNgResourceIdentity,
} from "../../../Utils/Monitor/PlatformResourceIdentity";
import MetricAliasData from "../../../Types/Metrics/MetricAliasData";
import MetricFormulaEvaluator from "../../../Utils/Metrics/MetricFormulaEvaluator";
import {
  copyOwnValues,
  readOwnValue,
  writeOwnValue,
} from "../../../Utils/LookupTable";

import FeedMarkdown, {
  MarkdownText,
  mdText,
  MarkdownValue,
} from "../../../Utils/Markdown/FeedMarkdown";
import TelemetryJudgedWindow from "../../../Utils/Monitor/TelemetryJudgedWindow";
/**
 * A cross-signal deep link into a telemetry explorer, plus the scope
 * fields that could not be carried into that explorer's URL grammar
 * (so consumers can render a "scope partially carried" hint).
 */
export interface TelemetryExplorerDeepLink {
  url: string;
  dropped: Array<string>;
  /*
   * The attributes the link filters by, when it says them: a PromQL
   * series' links filter by the attributes its labels came from, which are
   * named otherwise than the labels the series is shown by (#10559).
   */
  scopedBy?: Dictionary<string> | undefined;
}

/**
 * Which affected-resources rows breached the matched criteria, and which
 * end of the value range is the worst.
 */
interface AffectedResourceBreachPredicate {
  matches: (value: number) => boolean;
  worstIsLowest: boolean;
  /*
   * Which end of a raw-scan resource's window to judge it by, when neither
   * "the highest" nor "the lowest" is right on its own. Absent means:
   * the lowest when worstIsLowest, else the highest. Receives the two
   * ends already in the criteria's comparison unit.
   */
  pickEnd?:
    | ((ends: { highest: number; lowest: number }) => "highest" | "lowest")
    | undefined;
  /*
   * What a raw-scan list falls back to when no single row satisfies
   * `matches` — a criteria that compared an AGGREGATE across resources (a
   * Sum of in-flight requests over three API servers) can breach while no
   * one resource crosses the threshold on its own.
   */
  fallbackMatches?: ((value: number) => boolean) | undefined;
}

/*
 * What one evaluation knows about the filters that keep a match history
 * (CriteriaFilterMatchHistory): when the check was made, whether it is a
 * stored check read back for probe agreement, the reads it shares, and -
 * for a check that just arrived - its result for every such filter, by
 * filter key.
 */
interface MatchHistoryContext {
  checks: Map<string, CriteriaFilterCheck>;
  checkAt: Date;
  /*
   * When the check's rows were written, or began to be: a comparison with
   * the previous check reads the newest row before it (#10821). A check
   * that just arrived has its series written before it is judged, so this
   * is before checkAt; a stored check was stamped before its rows were.
   */
  checkWrittenAt: Date;
  isStoredCheck: boolean;
  reads: CriteriaFilterMatchHistoryReads;
}

/*
 * What the grouped recovery rule (GroupedMonitorRecovery) left of a grouped
 * check's matches.
 */
interface GroupedRecoveryOutcome {
  // The matches that stand, in criteria order: each acts on its series.
  matchedCriteria: Array<MatchedCriteriaResult>;
  /*
   * The first of them that changes the status, which sets it (#11238).
   * Undefined when none does: whatever else matched, the status then goes
   * where a check that matched nothing takes it.
   */
  statusMatch: MatchedCriteriaResult | undefined;
  /*
   * The series behind the status that met no recovery criteria yet: with no
   * match left that changes the status, they keep the monitor's status.
   */
  seriesKeepingStatus: Array<SeriesKeepingStatus>;
  // What is behind the status after the check; undefined: nothing to write.
  seriesBehindStatus: Array<string> | undefined;
}

/*
 * The criteria that sets a monitor's status on a check, with the root cause
 * of its own match (#11238): the first match among the criteria that change
 * the status.
 */
interface StatusMatch {
  criteriaId: string;
  rootCause: string;
}

/*
 * Why an ungrouped monitor's criteria was not judged once an earlier one
 * matched: the status was decided by the first match, or by a criteria
 * judged after a first match that changes no status, or the status is not
 * decided yet and this criteria changes none, so it has nothing to decide.
 */
type NotEvaluatedAfterMatchCause = Extract<
  MonitorEvaluationCriteriaSkipCause,
  "earlier-criterion-matched" | "status-already-set" | "changes-no-status"
>;

const NOT_EVALUATED_AFTER_MATCH_REASONS: Readonly<
  Record<NotEvaluatedAfterMatchCause, string>
> = {
  "earlier-criterion-matched":
    "An earlier criterion already matched. Criteria are evaluated in order " +
    "for this monitor, so evaluation stopped at the first match.",
  "status-already-set":
    "An earlier criterion already matched and set the monitor's status. " +
    "Criteria are evaluated in order for this monitor, so evaluation " +
    "stopped at the first match that changes the status.",
  "changes-no-status":
    "An earlier criterion already matched, and this one changes no status, " +
    "so it was not evaluated. After the first match, only the criteria " +
    "that change the status are evaluated, until one of them matches.",
};

// A series a grouped check read, as a sentence names it.
interface SeriesOfCheck {
  labels: JSONObject;
  context?: JSONObject | undefined;
}

/*
 * The platforms whose monitors carry a per-resource breakdown.
 */
type PlatformName =
  | "kubernetes"
  | "proxmox"
  | "openstack"
  | "vmware"
  | "dockerSwarm"
  | "ceph"
  | "storageArray"
  | "xcpNg";

interface CriteriaMetricTargetComponent {
  alias: string;
  metricName: string | undefined;
  /*
   * The query's attribute filters. Only the storage array catalog reads
   * them: Pure tells read from write latency by a `dimension` label on one
   * metric name, so the name alone cannot say which the query measured.
   */
  metricAttributes?: Record<string, unknown> | undefined;
}

/**
 * The query or formula a matched criteria compared against its threshold.
 */
interface CriteriaMetricTarget {
  alias: string;
  isFormula: boolean;
  /*
   * The unit the criteria compared its threshold in: the filter's own
   * threshold unit, else the query's legendUnit (what the worker converted
   * the samples into). Undefined means the metric's native unit.
   */
  comparisonUnit: string | undefined;
  /** The query's metric; undefined for a formula. */
  metricName: string | undefined;
  /** The query's attribute filters — see CriteriaMetricTargetComponent. */
  metricAttributes?: Record<string, unknown> | undefined;
  /** The legend the user gave the query or formula, when it is not just the alias. */
  displayName: string | undefined;
  formulaExpression: string | undefined;
  /** For a formula: the variable behind each alias it references. */
  components: Array<CriteriaMetricTargetComponent>;
  /*
   * How late the compared data arrives, when it was judged as far as it
   * reaches (MetricCriteriaContext.dataLagMs): the details block says so.
   */
  dataLagMs?: number | undefined;
}

/**
 * One row of a platform "Affected Resources" list: the resource, its
 * worst value (null for a series that matched with no data) and that
 * value already rendered with its unit (without emphasis — the list
 * bolds it, a sentence may not).
 */
interface PlatformAffectedRow<I> {
  identity: I;
  value: number | null;
  // Plain text.
  formattedValue: string;
  /*
   * Set when the row's value belongs to a DIFFERENT filter than the one
   * the list is about — a series that matched an "Any" criteria on its
   * other filter. It names that filter's metric next to the value, and
   * the row is never ranked against rows in the list's own unit.
   */
  valueNote?: MarkdownText | undefined;
  /*
   * The series' labels, when none of them names a platform object (a
   * monitor grouped by a PVC name, say). The row is then titled by them
   * instead of as an anonymous "Cluster".
   */
  seriesLabels?: JSONObject | undefined;
}

export default class MonitorCriteriaEvaluator {
  public static async processMonitorStep(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    evaluationSummary: MonitorEvaluationSummary;
    /*
     * True for a check that has just arrived (MonitorResource): its results
     * for the filters that keep a match history are written once the
     * criteria are evaluated. Left unset when a stored check is read back -
     * the probe agreement pass re-evaluates other probes' last results,
     * whose matches were written when those checks arrived.
     */
    recordMatchHistory?: boolean | undefined;
    /*
     * For a check that has just arrived: when MonitorResource began writing
     * its series, before it judges it. A filter that compares the check with
     * the previous one reads the newest row before this (#10821), so the
     * check's own rows are never its previous check. Now, when not passed.
     */
    checkWrittenAt?: Date | undefined;
    /*
     * The match history reads of the probe result being handled, shared by
     * its own evaluation and the probe agreement pass so each filter's
     * history is read once (CriteriaFilterMatchHistoryReads). Made here when
     * not passed.
     */
    matchHistoryReads?: CriteriaFilterMatchHistoryReads | undefined;
    /*
     * Which criteria are already in effect for which series - their alert
     * or incident is open, or the monitor has their status. An "All Values"
     * metric criteria that is not in effect for a series waits for the
     * series' data to cover the time range before it matches; one that is
     * keeps being judged on its data points. MonitorResource hands one that
     * reads the monitor's open alerts and incidents; without one, none
     * counts as open.
     */
    criteriaInEffect?: CriteriaInEffect | undefined;
    /*
     * The series behind a grouped monitor's status before this check, which
     * its recovery criteria wait for (GroupedMonitorRecovery). MonitorResource
     * hands the ones it keeps (SeriesBehindStatus); without them none is
     * known, and a recovery criteria matches on any series, as before.
     */
    seriesBehindStatus?: SeriesBehindStatusReader | undefined;
  }): Promise<ProbeApiIngestResponse> {
    const criteria: MonitorCriteria | undefined =
      input.monitorStep.data?.monitorCriteria;

    if (!criteria || !criteria.data) {
      return input.probeApiIngestResponse;
    }

    const matchHistoryReads: CriteriaFilterMatchHistoryReads =
      input.matchHistoryReads || new CriteriaFilterMatchHistoryReads();

    const criteriaInEffect: CriteriaInEffect =
      input.criteriaInEffect ||
      new CriteriaInEffect({
        monitor: input.monitor,
      });

    /*
     * A check that just arrived is judged, up front, for every filter that
     * keeps a match history, in every enabled criteria - not only the ones
     * evaluated below - since all of them are written. Criteria are
     * evaluated until the first one matches, so a filter further down would
     * otherwise have no record of the checks the app was healthy on, and a
     * window with a healthy minute in it could still read as "every check
     * failed" (CriteriaFilterMatchHistory).
     *
     * A stored check read back for probe agreement writes nothing, so it is
     * judged only for the filters the criteria below actually reach.
     */
    const checkAt: Date = input.recordMatchHistory
      ? OneUptimeDate.getCurrentDate()
      : MonitorCriteriaEvaluator.getStoredCheckTime(input.dataToProcess);

    const matchHistory: MatchHistoryContext = input.recordMatchHistory
      ? await MonitorCriteriaEvaluator.judgeMatchHistoryFilters({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          checkAt: checkAt,
          checkWrittenAt: input.checkWrittenAt || checkAt,
          reads: matchHistoryReads,
        })
      : {
          checks: new Map<string, CriteriaFilterCheck>(),
          checkAt: checkAt,
          // Stamped as it was stored, before its rows were written.
          checkWrittenAt: checkAt,
          isStoredCheck: true,
          reads: matchHistoryReads,
        };

    /*
     * Is this monitor configured to raise one alert/incident per series
     * (per host, per container, per key) rather than one for the whole
     * monitor? Answered from the monitor's own configuration, NOT from
     * whether this tick happened to produce per-series matches — that
     * distinction is the entire fix for "the second host never alerts".
     *
     * When a grouped monitor produced no per-series match, the old code
     * left `perSeriesMatches` undefined, which the creators read as
     * "legacy whole-monitor mode" and deduped on criteria id alone. The
     * first breaching host opened an alert with no series attached and
     * every host that started breaching afterwards was skipped with
     * "an active alert exists for this criteria" for as long as that
     * first alert stayed open.
     */
    const isPerSeriesMonitor: boolean =
      MonitorCriteriaEvaluator.isPerSeriesMonitor({
        monitor: input.monitor,
        monitorStep: input.monitorStep,
        criteriaInstances: criteria.data.monitorCriteriaInstanceArray,
      });

    /*
     * Grouped metric monitors additionally evaluate EVERY criteria
     * rather than stopping at the first match, because their series can
     * sit in different bands simultaneously.
     *
     * Incoming-request grouping is deliberately excluded: a webhook is
     * event-driven and its criteria pick one interpretation of one
     * payload, so first-match-wins is the correct reading there and
     * changing it would alter established webhook behaviour.
     */
    const fanOutAcrossCriteria: boolean =
      isPerSeriesMonitor &&
      input.monitor.monitorType !== MonitorType.IncomingRequest;

    const matchedCriteria: Array<MatchedCriteriaResult> = [];
    const evaluatedCriteriaIds: Array<string> = [];

    // Each criteria's row of the summary, for the grouped recovery rule.
    const criteriaResultsById: Map<string, MonitorEvaluationCriteriaResult> =
      new Map<string, MonitorEvaluationCriteriaResult>();

    /*
     * What each metric filter judged every series to be on this check: the
     * criteria's verdict and the series it matched read the same judgement
     * (MetricSeriesEvaluations, #10108).
     */
    const seriesEvaluations: MetricSeriesEvaluations = new Map();

    /*
     * The series that met the recovery condition of a criteria that held
     * them, on this check (#10355): let go of by the grouped recovery rule.
     */
    const recoveredSeries: Set<string> = new Set<string>();

    /*
     * The criteria that sets an ungrouped monitor's status on this check:
     * the first match among the criteria that change the status (#11238).
     * A grouped monitor picks it from its matches once every criteria is
     * judged, below.
     */
    let statusMatch: StatusMatch | undefined = undefined;

    /*
     * Whether an ungrouped monitor's evaluation goes on past its first match
     * for the status: that match changes no status, and a criteria after it
     * does. Otherwise it stops at the first match, as it always has, and the
     * criteria after it are said to be passed over for that.
     */
    let isJudgingPastFirstMatch: boolean = false;

    for (const criteriaInstance of criteria.data.monitorCriteriaInstanceArray) {
      /*
       * Ungrouped monitors: the first criteria that matches acts on the
       * check - it opens and resolves the incidents and alerts, as it
       * always has - and nothing after it is looked at once the status is
       * decided too. Grouped monitors evaluate every criteria, because
       * different series can legitimately sit in different bands at the
       * same time (host A critical, host B warning) and stopping at the
       * first match silently drops every other band.
       *
       * A first match that changes no status - an alert-only criteria -
       * decides no status (#11238): it used to leave the monitor in
       * whatever status an earlier check set, for as long as it kept
       * matching. The criteria after it that change the status are judged
       * for the status alone, in their order, until one matches; the ones
       * that change none have nothing to decide and are not judged.
       */
      if (matchedCriteria.length > 0 && !fanOutAcrossCriteria) {
        const changesMonitorStatus: boolean =
          MonitorCriteriaInstance.changesMonitorStatus(criteriaInstance.data);

        if (statusMatch || !changesMonitorStatus) {
          MonitorCriteriaEvaluator.pushNotEvaluatedCriteriaResult({
            criteriaInstance,
            evaluationSummary: input.evaluationSummary,
            /*
             * Once the status is decided the evaluation stops, as it
             * always has. Before, only a criteria that changes no status
             * is passed over, while the ones that change it are judged.
             */
            skipCause: !isJudgingPastFirstMatch
              ? "earlier-criterion-matched"
              : statusMatch
                ? "status-already-set"
                : "changes-no-status",
          });
          continue;
        }
      }

      /*
       * Record disabled criteria in the summary (so the user can see why
       * nothing happened) but skip evaluation, status changes, incidents,
       * and alerts.
       */
      if (criteriaInstance.data?.isEnabled === false) {
        const skipReason: string =
          "This criterion is disabled, so it was not evaluated.";
        const skippedCriteriaResult: MonitorEvaluationCriteriaResult = {
          criteriaId: criteriaInstance.data?.id,
          criteriaName: criteriaInstance.data?.name,
          filterCondition:
            criteriaInstance.data?.filterCondition || FilterCondition.All,
          met: false,
          message: skipReason,
          filters: [],
          skipped: true,
          skipReason: skipReason,
          skipCause: "disabled",
        };

        input.evaluationSummary.criteriaResults.push(skippedCriteriaResult);
        continue;
      }

      /*
       * A criteria judged only on some days and at some times (#10355) is
       * skipped outside them, as a criteria that is off is: it matches
       * nothing, so what it opened resolves as when it stops matching.
       */
      if (!CriteriaActiveHours.isActive({ criteria: criteriaInstance.data })) {
        const skipReason: string =
          "This criteria is judged only during its active hours, and this check was outside them.";

        input.evaluationSummary.criteriaResults.push({
          criteriaId: criteriaInstance.data?.id,
          criteriaName: criteriaInstance.data?.name,
          filterCondition:
            criteriaInstance.data?.filterCondition || FilterCondition.All,
          met: false,
          message: skipReason,
          filters: [],
          skipped: true,
          skipReason: skipReason,
          skipCause: "outside-active-hours",
        });
        continue;
      }

      const criteriaResult: MonitorEvaluationCriteriaResult = {
        criteriaId: criteriaInstance.data?.id,
        criteriaName: criteriaInstance.data?.name,
        filterCondition:
          criteriaInstance.data?.filterCondition || FilterCondition.All,
        met: false,
        message: "",
        filters: [],
      };

      input.evaluationSummary.criteriaResults.push(criteriaResult);

      if (criteriaInstance.data?.id) {
        criteriaResultsById.set(
          criteriaInstance.data.id.toString(),
          criteriaResult,
        );
      }

      let rootCause: string | null =
        await MonitorCriteriaEvaluator.processMonitorCriteriaInstance({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          criteriaInstance: criteriaInstance,
          criteriaResult: criteriaResult,
          matchHistory: matchHistory,
          criteriaInEffect: criteriaInEffect,
          seriesEvaluations: seriesEvaluations,
        });

      /*
       * A criteria with a recovery condition of its own (#10355) that has
       * acted keeps acting until that condition is met, even on a check its
       * filters no longer match: the whole monitor, or each series of a
       * grouped one that it still holds (CriteriaRecovery).
       */
      let heldPerSeriesMatches: Array<PerSeriesCriteriaMatch> | undefined =
        undefined;

      if (MonitorCriteriaInstance.hasRecoveryCondition(criteriaInstance.data)) {
        const hold: CriteriaHold =
          await MonitorCriteriaEvaluator.holdUntilRecovered({
            dataToProcess: input.dataToProcess,
            monitorStep: input.monitorStep,
            monitor: input.monitor,
            probeApiIngestResponse: input.probeApiIngestResponse,
            criteriaInstance: criteriaInstance,
            criteriaResult: criteriaResult,
            isMet: Boolean(rootCause),
            isPerSeries:
              fanOutAcrossCriteria &&
              !PerEntityCriteriaFanOut.judgesWholeMonitor({
                monitorType: input.monitor.monitorType,
                criteriaInstance: criteriaInstance,
              }),
            matchHistory: matchHistory,
            criteriaInEffect: criteriaInEffect,
            seriesEvaluations: seriesEvaluations,
            seriesBehindStatus: input.seriesBehindStatus,
          });

        for (const fingerprint of hold.recoveredSeries) {
          recoveredSeries.add(fingerprint);
        }

        heldPerSeriesMatches = hold.perSeriesMatches;

        if (!rootCause && hold.rootCause) {
          rootCause = hold.rootCause;
        }
      }

      if (!criteriaResult.message) {
        criteriaResult.message = criteriaResult.met
          ? "Criteria met."
          : "Criteria was not met.";
      }

      const criteriaEvent: MonitorEvaluationEvent = {
        type: criteriaResult.met ? "criteria-met" : "criteria-not-met",
        title: `${criteriaResult.met ? "Criteria met" : "Criteria not met"}: ${criteriaResult.criteriaName || "Unnamed criteria"}`,
        message: criteriaResult.message,
        relatedCriteriaId: criteriaResult.criteriaId,
        at: OneUptimeDate.getCurrentDate(),
      };

      input.evaluationSummary.events.push(criteriaEvent);

      if (criteriaInstance.data?.id) {
        evaluatedCriteriaIds.push(criteriaInstance.data.id.toString());
      }

      if (!rootCause) {
        continue;
      }

      /*
       * Judged after an ungrouped monitor's first match, which changes no
       * status: this criteria sets the status and acts on nothing else. The
       * first match opens and resolves the check's incidents and alerts, as
       * it always has, so this one has no series or payload values to name.
       */
      const isJudgedForStatusOnly: boolean =
        matchedCriteria.length > 0 && !fanOutAcrossCriteria;

      /*
       * An Incoming Request criteria groups by a payload field on its own:
       * whether this one acts once per value, once for the whole monitor or
       * opens nothing new is decided from its own grouping and this request
       * alone. Reading it for the whole monitor - "some criteria groups, so
       * every criteria is per value" - left a criteria without grouping, which
       * never has values, opening nothing at all.
       */
      const incomingRequestGrouping:
        | IncomingRequestGroupingDecision
        | undefined =
        input.monitor.monitorType === MonitorType.IncomingRequest &&
        !isJudgedForStatusOnly
          ? IncomingRequestIncidentGrouping.decideForMatchedCriteria({
              dataToProcess: input.dataToProcess,
              criteriaInstance: criteriaInstance,
              filterResults: criteriaResult.filters,
            })
          : undefined;

      if (incomingRequestGrouping?.note) {
        input.evaluationSummary.events.push({
          type: "grouping",
          title: incomingRequestGrouping.note.title,
          message: incomingRequestGrouping.note.message,
          grouping: incomingRequestGrouping.note.details,
          relatedCriteriaId: criteriaResult.criteriaId,
          at: OneUptimeDate.getCurrentDate(),
        });
      }

      /*
       * On a Server or Network Device monitor where some criteria names "*"
       * for every disk, port or row, a criteria that names none - Device
       * unreachable, Is Online, CPU above 90% - has no entity to fan out
       * over: it judges the whole monitor, and its own verdict stands
       * (PerEntityCriteriaFanOut.judgesWholeMonitor).
       */
      const judgesWholeMonitor: boolean =
        fanOutAcrossCriteria &&
        PerEntityCriteriaFanOut.judgesWholeMonitor({
          monitorType: input.monitor.monitorType,
          criteriaInstance: criteriaInstance,
        });

      /*
       * When this is a monitor with per-series results, compute the
       * per-series match list so MonitorResource can fan out one
       * incident + one alert per affected series. A criteria that judges
       * the whole monitor has no series to compute.
       */
      const perSeriesMatches: Array<PerSeriesCriteriaMatch> =
        incomingRequestGrouping
          ? incomingRequestGrouping.perKeyMatches || []
          : judgesWholeMonitor || isJudgedForStatusOnly
            ? []
            : heldPerSeriesMatches ||
              (await MonitorCriteriaEvaluator.collectPerSeriesMatches({
                dataToProcess: input.dataToProcess,
                monitor: input.monitor,
                monitorStep: input.monitorStep,
                criteriaInstance,
                criteriaInEffect: criteriaInEffect,
                seriesEvaluations: seriesEvaluations,
                matchHistory: matchHistory,
              }));

      /*
       * A grouped monitor whose scalar verdict says "met" but which
       * cannot name a single breaching series is NOT a match.
       *
       * The scalar verdict evaluates each filter independently and each
       * one collapses to its own first breaching series, so under
       * FilterCondition.All two filters can be satisfied by two
       * different hosts and report the criteria met even though no
       * single host satisfies all of them. Honouring that verdict opened
       * one unattributed whole-monitor alert that then blocked every
       * real per-host alert. Skip the criteria instead and let the next
       * one decide.
       *
       * Unless every series is gone: a recovery criteria that counts a
       * missing series as zero then holds, opens nothing and has no series
       * to name (GroupedSeriesGone). Matching is what closes the records of
       * the series that went, and puts the monitor back on its status.
       */
      const namesNoSeries: boolean =
        fanOutAcrossCriteria &&
        perSeriesMatches.length === 0 &&
        !judgesWholeMonitor;

      const isMetWithNoSeries: boolean =
        namesNoSeries &&
        GroupedSeriesGone.isCriteriaMet({
          monitorType: input.monitor.monitorType,
          criteriaInstance: criteriaInstance,
          dataToProcess: input.dataToProcess,
        });

      if (namesNoSeries && !isMetWithNoSeries) {
        criteriaResult.met = false;
        criteriaResult.message = GroupedSeriesGone.isWaitingForResource({
          monitorType: input.monitor.monitorType,
          criteriaInstance: criteriaInstance,
          dataToProcess: input.dataToProcess,
        })
          ? GROUPED_SERIES_GONE_NOT_MET_MESSAGE
          : "Criteria was not met: no single series satisfied it. " +
            "This monitor raises one alert per series, so a criteria that " +
            "only holds across different series combined does not fire.";

        input.evaluationSummary.events.push({
          type: "criteria-not-met",
          title: `Criteria not met: ${criteriaResult.criteriaName || "Unnamed criteria"}`,
          message: criteriaResult.message,
          relatedCriteriaId: criteriaResult.criteriaId,
          at: OneUptimeDate.getCurrentDate(),
        });

        continue;
      }

      const isFirstMatch: boolean = matchedCriteria.length === 0;

      const contextBlock: MarkdownText | null =
        await MonitorCriteriaEvaluator.buildRootCauseContext({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          criteriaInstance: criteriaInstance,
          perSeriesMatches: perSeriesMatches,
        });

      /*
       * For metric monitors, render the metric identity (name, unit,
       * filter attrs, breaching series) before the comparison line so
       * the reader has context when they reach "Filter Conditions Met".
       */
      const isMetricMonitor: boolean =
        input.monitor.monitorType === MonitorType.Metrics;

      /*
       * A root cause is Markdown, shown on the dashboard, in email and in
       * the record's Slack and Teams channels. The criteria's name and the
       * probe's own account of a failure are text, placed as text (mdText),
       * so they read as written and cannot become a link, an image, raw HTML
       * or a chat mention. What each filter found (rootCause) is Markdown
       * isMonitorInstanceCriteriaFiltersMet wrote, its findings placed as
       * text there.
       */
      let renderedRootCause: MarkdownText = mdText`
**Created because the following criteria was met**:

**Criteria Name**: ${criteriaInstance.data?.name}
`;

      if (contextBlock && isMetricMonitor) {
        renderedRootCause = mdText`${renderedRootCause}
${contextBlock}
`;
      }

      renderedRootCause = mdText`${renderedRootCause}
**Filter Conditions Met**: ${FeedMarkdown.asMarkdown(rootCause)}
`;

      if (contextBlock && !isMetricMonitor) {
        renderedRootCause = mdText`${renderedRootCause}
${contextBlock}
`;
      }

      // Why a grouped criteria acts for the whole monitor, rather than per value.
      if (incomingRequestGrouping?.rootCauseNote) {
        renderedRootCause = mdText`${renderedRootCause}
${incomingRequestGrouping.rootCauseNote}
`;
      }

      // Why a grouped criteria matched with no series to name.
      if (isMetWithNoSeries) {
        criteriaResult.message = `${criteriaResult.message} ${GROUPED_SERIES_GONE_MET_NOTE}`;

        renderedRootCause = mdText`${renderedRootCause}
**Series**: ${GROUPED_SERIES_GONE_MET_NOTE}
`;
      }

      if ((input.dataToProcess as ProbeMonitorResponse).failureCause) {
        renderedRootCause = mdText`${renderedRootCause}
**Cause**: ${(input.dataToProcess as ProbeMonitorResponse).failureCause || ""}
`;
      }

      /*
       * The window of telemetry a telemetry check judged (#11248): the one
       * it was due to, however late it ran, so its logs, metrics or spans
       * are found where the check found them.
       */
      const judgedWindow: string | null = TelemetryJudgedWindow.describe(
        input.evaluationSummary.judgedWindow,
      );

      if (judgedWindow) {
        renderedRootCause = mdText`${renderedRootCause}
**Window Judged**: ${judgedWindow}
`;
      }

      /*
       * What this criteria acts on. One that judges the whole monitor on a
       * monitor that alerts per entity acts on the whole monitor as one
       * entity of its own, with the criteria's root cause; the rest act on
       * the series they matched, each saying the window judged too.
       */
      const criteriaMatches: Array<PerSeriesCriteriaMatch> =
        judgesWholeMonitor && criteriaInstance.data?.id
          ? [
              PerEntityCriteriaFanOut.wholeMonitorMatch({
                criteriaId: criteriaInstance.data.id.toString(),
                rootCause: renderedRootCause.toString(),
              }),
            ]
          : judgedWindow
            ? perSeriesMatches.map(
                (match: PerSeriesCriteriaMatch): PerSeriesCriteriaMatch => {
                  return {
                    ...match,
                    rootCause:
                      mdText`${FeedMarkdown.asMarkdown(match.rootCause)}

**Window Judged**: ${judgedWindow}`.toString(),
                  };
                },
              )
            : perSeriesMatches;

      /*
       * A criteria judged for the status alone sets it, and the evaluation
       * stops: it is no match of the check's - it opens and resolves
       * nothing, so it leaves the first match's incidents and alerts as
       * they are.
       */
      if (isJudgedForStatusOnly) {
        if (criteriaInstance.data?.id) {
          statusMatch = {
            criteriaId: criteriaInstance.data.id.toString(),
            rootCause: renderedRootCause.toString(),
          };
        }

        continue;
      }

      /*
       * The monitor has exactly one status, and the first matching
       * criteria that changes it owns it (statusMatch, #11238): the FIRST
       * matching criteria itself whenever it changes the status, as it
       * always did. `perSeriesMatches` keeps pointing at the first match so
       * any reader that only knows the scalar fields still behaves the
       * way it always did.
       *
       * A grouped monitor picks its first match once every criteria is
       * judged, below: a recovery criteria that waits for the series behind
       * the monitor's status is no match (GroupedMonitorRecovery).
       */
      if (isFirstMatch && !fanOutAcrossCriteria) {
        if (
          criteriaInstance.data?.id &&
          MonitorCriteriaInstance.changesMonitorStatus(criteriaInstance.data)
        ) {
          statusMatch = {
            criteriaId: criteriaInstance.data.id.toString(),
            rootCause: renderedRootCause.toString(),
          };
        } else {
          const criteriaInstances: Array<MonitorCriteriaInstance> =
            criteria.data.monitorCriteriaInstanceArray;

          isJudgingPastFirstMatch = criteriaInstances
            .slice(criteriaInstances.indexOf(criteriaInstance) + 1)
            .some((laterCriteria: MonitorCriteriaInstance): boolean => {
              return (
                laterCriteria.data?.isEnabled !== false &&
                MonitorCriteriaInstance.changesMonitorStatus(laterCriteria.data)
              );
            });
        }

        input.probeApiIngestResponse.criteriaMetId = criteriaInstance.data?.id;
        input.probeApiIngestResponse.rootCause = renderedRootCause.toString();

        /*
         * An Incoming Request criteria publishes its values only when its
         * own grouping says "per value" - a defined array, even an empty
         * one. Without grouping, or with nothing to group by, it publishes
         * none and acts once for the whole monitor.
         */
        const publishesPerSeriesMatches: boolean = incomingRequestGrouping
          ? incomingRequestGrouping.perKeyMatches !== undefined
          : criteriaMatches.length > 0 || isPerSeriesMonitor;

        if (publishesPerSeriesMatches) {
          /*
           * A per-series monitor always publishes an array, even an
           * empty one: a defined array is what tells the creators
           * "per-series mode — dedupe on (criteria, series)" instead of
           * silently degrading to one alert for the whole monitor.
           */
          input.probeApiIngestResponse.perSeriesMatches = criteriaMatches;
        }
      }

      if (criteriaInstance.data?.id) {
        matchedCriteria.push({
          criteriaId: criteriaInstance.data.id.toString(),
          rootCause: renderedRootCause.toString(),
          perSeriesMatches: criteriaMatches,
        });
      }
    }

    /*
     * Only grouped monitors fan out across several criteria. Leaving
     * this undefined for everything else keeps MonitorResource on the
     * single-criteria path it has always taken.
     */
    if (fanOutAcrossCriteria) {
      /*
       * Every criteria is judged: now a recovery criteria that waits for the
       * series behind the monitor's status is set aside, and the first match
       * that stands among the criteria that change the status sets it
       * (GroupedMonitorRecovery, #11238).
       */
      const recovery: GroupedRecoveryOutcome =
        await MonitorCriteriaEvaluator.applyGroupedRecoveryRule({
          dataToProcess: input.dataToProcess,
          monitor: input.monitor,
          criteriaInstances: criteria.data.monitorCriteriaInstanceArray,
          matchedCriteria: matchedCriteria,
          criteriaResultsById: criteriaResultsById,
          evaluationSummary: input.evaluationSummary,
          seriesBehindStatus: input.seriesBehindStatus,
          recoveredSeries: recoveredSeries,
        });

      const firstMatch: MatchedCriteriaResult | undefined =
        recovery.matchedCriteria[0];

      if (firstMatch) {
        input.probeApiIngestResponse.criteriaMetId = firstMatch.criteriaId;
        input.probeApiIngestResponse.rootCause = firstMatch.rootCause;

        /*
         * A per-series monitor always publishes an array, even an empty
         * one: a defined array is what tells the creators "per-series mode
         * — dedupe on (criteria, series)" instead of silently degrading to
         * one alert for the whole monitor.
         */
        input.probeApiIngestResponse.perSeriesMatches =
          firstMatch.perSeriesMatches;
      }

      if (recovery.statusMatch) {
        input.probeApiIngestResponse.statusCriteriaId =
          recovery.statusMatch.criteriaId;
        input.probeApiIngestResponse.statusRootCause =
          recovery.statusMatch.rootCause;
      } else if (recovery.seriesKeepingStatus.length > 0) {
        input.probeApiIngestResponse.seriesKeepingStatus =
          recovery.seriesKeepingStatus;
      }

      if (recovery.seriesBehindStatus) {
        input.probeApiIngestResponse.seriesBehindStatus =
          recovery.seriesBehindStatus;
      }

      /*
       * Each series the check read, for the Series card on the monitor's
       * Overview (#10062): the criteria it met - a recovery criteria that
       * waits included, which the series itself met - and whether it keeps
       * the status.
       */
      const seriesTable: MonitorEvaluationSeries | undefined =
        MonitorSeriesTable.build({
          monitorType: input.monitor.monitorType,
          monitorStep: input.monitorStep,
          dataToProcess: input.dataToProcess,
          criteriaInstances: criteria.data.monitorCriteriaInstanceArray,
          defaultMonitorStatusId:
            input.monitor.monitorSteps?.data?.defaultMonitorStatusId,
          matchedCriteria: matchedCriteria,
          seriesKeepingStatus: new Set<string>(
            recovery.seriesKeepingStatus.map(
              (series: SeriesKeepingStatus): string => {
                return series.fingerprint;
              },
            ),
          ),
        });

      if (seriesTable) {
        input.evaluationSummary.series = seriesTable;
      }

      input.probeApiIngestResponse.matchedCriteria = recovery.matchedCriteria;
      input.probeApiIngestResponse.evaluatedCriteriaIds = evaluatedCriteriaIds;
    }

    /*
     * An ungrouped monitor's status is set by the first match that changes
     * it - the first match itself, unless that one changes none (#11238).
     */
    if (!fanOutAcrossCriteria && statusMatch) {
      input.probeApiIngestResponse.statusCriteriaId = statusMatch.criteriaId;
      input.probeApiIngestResponse.statusRootCause = statusMatch.rootCause;
    }

    /*
     * A monitor that judges no series on its own, on a check no criteria
     * that changes the status matched (#10743, #11238): its status set by a
     * problem criteria holds until a recovery criteria of the step brings it
     * back, as a grouped monitor's does
     * (GroupedMonitorRecovery.judgeWholeMonitor) - whatever matched that
     * changes no status. A recovery criteria outside its active hours cannot
     * bring it back now, so it is not waited for.
     *
     * Said whatever this check matched: it reads only the monitor's statuses
     * and its criteria, and the probes can agree that no criteria matched a
     * check this probe's check matched one on. MonitorResource reads it only
     * when no criteria that changes the status is to set it.
     */
    if (!fanOutAcrossCriteria) {
      const statusKeptForRecoveryCriteriaIds: Array<string> | undefined =
        MonitorCriteriaEvaluator.getStatusKeptForRecoveryCriteriaIds({
          monitor: input.monitor,
          monitorStep: input.monitorStep,
        });

      if (statusKeptForRecoveryCriteriaIds) {
        input.probeApiIngestResponse.statusKeptForRecoveryCriteriaIds =
          statusKeptForRecoveryCriteriaIds;
      }
    }

    /*
     * Written only now, after every criteria was judged, so the history the
     * filters read above held earlier checks alone and this one was counted
     * once, from memory.
     */
    if (input.recordMatchHistory && matchHistory.checks.size > 0) {
      await CriteriaFilterMatchHistory.record({
        projectId:
          input.monitor.projectId ||
          (input.dataToProcess as ProbeMonitorResponse).projectId,
        monitorId: input.monitor.id || input.dataToProcess.monitorId,
        probeId: (input.dataToProcess as ProbeMonitorResponse).probeId,
        monitorStepId: input.monitorStep.id,
        checks: Array.from(matchHistory.checks.values()),
      });
    }

    return input.probeApiIngestResponse;
  }

  /*
   * When a stored check arrived: MonitorResource stamps monitoredAt on the
   * server's clock as it stores a check, and hydrates it back into a Date.
   * Anything unreadable is placed now.
   */
  private static getStoredCheckTime(dataToProcess: DataToProcess): Date {
    const monitoredAt: Date | string | undefined = (
      dataToProcess as ProbeMonitorResponse
    ).monitoredAt as Date | string | undefined;

    if (!monitoredAt) {
      return OneUptimeDate.getCurrentDate();
    }

    const at: Date =
      monitoredAt instanceof Date ? monitoredAt : new Date(monitoredAt);

    return isNaN(at.getTime()) ? OneUptimeDate.getCurrentDate() : at;
  }

  /*
   * This check's result for every filter of the step that keeps a match
   * history (CriteriaFilterMatchHistory.getFiltersKeepingHistory): the
   * filter judged on this check alone, as it would be without its window.
   * Costs nothing on a monitor without such filters.
   */
  private static async judgeMatchHistoryFilters(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    checkAt: Date;
    checkWrittenAt: Date;
    reads: CriteriaFilterMatchHistoryReads;
  }): Promise<MatchHistoryContext> {
    const context: MatchHistoryContext = {
      checks: new Map<string, CriteriaFilterCheck>(),
      checkAt: input.checkAt,
      checkWrittenAt: input.checkWrittenAt,
      isStoredCheck: false,
      reads: input.reads,
    };

    const filters: Array<FilterKeepingMatchHistory> =
      CriteriaFilterMatchHistory.getFiltersKeepingHistory({
        monitorType: input.monitor.monitorType,
        monitorStep: input.monitorStep,
      });

    for (const filter of filters) {
      context.checks.set(filter.filterKey, {
        filterKey: filter.filterKey,
        matched: await MonitorCriteriaEvaluator.isFilterMetOnThisCheck({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          criteriaFilter: filter.criteriaFilter,
        }),
        at: input.checkAt,
      });
    }

    return context;
  }

  /*
   * A filter judged on this check alone: the same filter with its window
   * taken off, through the same evaluators as any other filter.
   */
  private static async isFilterMetOnThisCheck(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaFilter: CriteriaFilter;
  }): Promise<boolean> {
    const onThisCheckAlone: CriteriaFilter = {
      ...input.criteriaFilter,
      evaluateOverTime: false,
    };

    delete onThisCheckAlone.evaluateOverTimeOptions;

    const rootCause: string | null =
      await MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFilterMet({
        dataToProcess: input.dataToProcess,
        monitorStep: input.monitorStep,
        monitor: input.monitor,
        probeApiIngestResponse: input.probeApiIngestResponse,
        criteriaFilter: onThisCheckAlone,
      });

    return Boolean(rootCause);
  }

  /*
   * A filter that keeps a match history, judged over its window: this
   * check's result - from the context when processMonitorStep judged it up
   * front, judged here otherwise - and the history of the probe that made
   * it.
   */
  private static async judgeFilterFromMatchHistory(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaFilter: CriteriaFilter;
    matchHistory?: MatchHistoryContext | undefined;
  }): Promise<MatchHistoryJudgement> {
    const filterKey: string = CriteriaFilterMatchHistory.getFilterKey({
      monitorStepId: input.monitorStep.id,
      criteriaFilter: input.criteriaFilter,
    });

    const check: CriteriaFilterCheck = input.matchHistory?.checks.get(
      filterKey,
    ) || {
      filterKey: filterKey,
      matched: await MonitorCriteriaEvaluator.isFilterMetOnThisCheck({
        dataToProcess: input.dataToProcess,
        monitorStep: input.monitorStep,
        monitor: input.monitor,
        probeApiIngestResponse: input.probeApiIngestResponse,
        criteriaFilter: input.criteriaFilter,
      }),
      at: input.matchHistory?.checkAt || OneUptimeDate.getCurrentDate(),
    };

    return CriteriaFilterMatchHistory.judgeWindow({
      projectId:
        input.monitor.projectId ||
        (input.dataToProcess as ProbeMonitorResponse).projectId,
      monitorId: input.monitor.id || input.dataToProcess.monitorId,
      probeId: (input.dataToProcess as ProbeMonitorResponse).probeId,
      criteriaFilter: input.criteriaFilter,
      check: check,
      isStoredCheck: input.matchHistory?.isStoredCheck,
      monitoringInterval: input.monitor.monitoringInterval,
      reads: input.matchHistory?.reads,
    });
  }

  /*
   * A criteria with a recovery condition of its own (#10355): whether it
   * still acts on this check, though its filters may no longer match.
   *
   * It does while it is in effect - it set the monitor's status, or an
   * incident or alert it opened is still open (CriteriaInEffect) - and its
   * recovery condition is not met. On a monitor that judges each series on
   * its own it does so series by series: each series it has an incident or
   * alert open for, or that is behind a status it set, and that the check
   * read, is held until it meets the recovery condition. The series that
   * met it are handed back, for the grouped recovery rule to let go of.
   *
   * Its row of the summary says what happened: held, with the recovery
   * filters' findings, or recovered.
   */
  private static async holdUntilRecovered(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaInstance: MonitorCriteriaInstance;
    criteriaResult: MonitorEvaluationCriteriaResult;
    // Whether the criteria's own filters matched this check.
    isMet: boolean;
    // Judged series by series: a grouped monitor's criteria that names some.
    isPerSeries: boolean;
    matchHistory: MatchHistoryContext;
    criteriaInEffect: CriteriaInEffect;
    seriesEvaluations: MetricSeriesEvaluations;
    seriesBehindStatus: SeriesBehindStatusReader | undefined;
  }): Promise<CriteriaHold> {
    const recoveryCriteria: MonitorCriteriaInstance =
      CriteriaRecovery.toRecoveryCriteria(input.criteriaInstance);

    if (!input.isPerSeries) {
      if (input.isMet) {
        return { rootCause: null, recoveredSeries: [] };
      }

      const isInEffect: boolean = await input.criteriaInEffect.isInEffect({
        criteriaInstance: input.criteriaInstance,
        seriesFingerprint: undefined,
      });

      if (!isInEffect) {
        return { rootCause: null, recoveredSeries: [] };
      }

      const recoveryResult: MonitorEvaluationCriteriaResult =
        CriteriaRecovery.newRecoveryResult(input.criteriaInstance);

      const recoveryRootCause: string | null =
        await MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFiltersMet({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          criteriaInstance: recoveryCriteria,
          criteriaResult: recoveryResult,
          matchHistory: input.matchHistory,
          criteriaInEffect: input.criteriaInEffect,
          seriesEvaluations: input.seriesEvaluations,
        });

      if (recoveryRootCause) {
        input.criteriaResult.message = CriteriaRecovery.describeRecovered({
          recoveryResult: recoveryResult,
        });

        return { rootCause: null, recoveredSeries: [] };
      }

      const held: CriteriaHeldText = CriteriaRecovery.describeHeld({
        recoveryResult: recoveryResult,
      });

      input.criteriaResult.met = true;
      input.criteriaResult.message = held.message;

      return { rootCause: held.rootCause, recoveredSeries: [] };
    }

    /*
     * Series by series: the series its own filters matched, then each one
     * it still holds.
     */
    const triggered: Array<PerSeriesCriteriaMatch> = input.isMet
      ? await MonitorCriteriaEvaluator.collectPerSeriesMatches({
          dataToProcess: input.dataToProcess,
          monitor: input.monitor,
          monitorStep: input.monitorStep,
          criteriaInstance: input.criteriaInstance,
          criteriaInEffect: input.criteriaInEffect,
          seriesEvaluations: input.seriesEvaluations,
          matchHistory: input.matchHistory,
        })
      : [];

    const triggeredFingerprints: Set<string> = new Set<string>(
      triggered.map((series: PerSeriesCriteriaMatch): string => {
        return series.fingerprint;
      }),
    );

    const judged: Map<string, SeriesOfCheck> =
      MonitorCriteriaEvaluator.getSeriesJudgedBy({
        monitor: input.monitor,
        dataToProcess: input.dataToProcess,
        criteriaInstance: input.criteriaInstance,
      });

    /*
     * A status it set is behind the series it put there - known only while
     * the monitor has that status, and only on a step whose recovery rule
     * keeps them (SeriesBehindStatus).
     */
    const criteria: MonitorCriteriaInstance["data"] =
      input.criteriaInstance.data;

    const hasItsStatus: boolean =
      Boolean(criteria?.changeMonitorStatus) &&
      Boolean(criteria?.monitorStatusId) &&
      input.monitor.currentMonitorStatusId?.toString() ===
        criteria?.monitorStatusId?.toString();

    const behindStatus: ReadonlySet<string> =
      hasItsStatus && input.seriesBehindStatus
        ? await input.seriesBehindStatus.getSeries()
        : new Set<string>();

    const inEffect: Array<string> = [];

    for (const fingerprint of judged.keys()) {
      if (triggeredFingerprints.has(fingerprint)) {
        continue;
      }

      if (
        behindStatus.has(fingerprint) ||
        (MonitorCriteriaInstance.opensRecords(criteria!) &&
          (await input.criteriaInEffect.isInEffect({
            criteriaInstance: input.criteriaInstance,
            seriesFingerprint: fingerprint,
          })))
      ) {
        inEffect.push(fingerprint);
      }
    }

    if (inEffect.length === 0) {
      return {
        rootCause: null,
        perSeriesMatches: triggered,
        recoveredSeries: [],
      };
    }

    /*
     * The recovery condition, judged for every series its filters read:
     * the series a held one is, met it or not. When its filters name no
     * series of their own, the check's verdict on them holds for every one.
     */
    const recoveryResult: MonitorEvaluationCriteriaResult =
      CriteriaRecovery.newRecoveryResult(input.criteriaInstance);

    const recoveryRootCause: string | null =
      await MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFiltersMet({
        dataToProcess: input.dataToProcess,
        monitorStep: input.monitorStep,
        monitor: input.monitor,
        probeApiIngestResponse: input.probeApiIngestResponse,
        criteriaInstance: recoveryCriteria,
        criteriaResult: recoveryResult,
        matchHistory: input.matchHistory,
        criteriaInEffect: input.criteriaInEffect,
        seriesEvaluations: input.seriesEvaluations,
      });

    const recoveryJudged: Map<string, SeriesOfCheck> =
      MonitorCriteriaEvaluator.getSeriesJudgedBy({
        monitor: input.monitor,
        dataToProcess: input.dataToProcess,
        criteriaInstance: recoveryCriteria,
      });

    const recoveredPerSeries: Set<string> = new Set<string>(
      (recoveryRootCause
        ? await MonitorCriteriaEvaluator.collectPerSeriesMatches({
            dataToProcess: input.dataToProcess,
            monitor: input.monitor,
            monitorStep: input.monitorStep,
            criteriaInstance: recoveryCriteria,
            criteriaInEffect: input.criteriaInEffect,
            seriesEvaluations: input.seriesEvaluations,
            matchHistory: input.matchHistory,
          })
        : []
      ).map((series: PerSeriesCriteriaMatch): string => {
        return series.fingerprint;
      }),
    );

    const held: Array<PerSeriesCriteriaMatch> = [];
    const recovered: Array<string> = [];

    const heldText: CriteriaHeldText = CriteriaRecovery.describeHeld({
      recoveryResult: recoveryResult,
    });

    for (const fingerprint of inEffect) {
      const isRecovered: boolean = recoveryJudged.has(fingerprint)
        ? recoveredPerSeries.has(fingerprint)
        : Boolean(recoveryRootCause);

      if (isRecovered) {
        recovered.push(fingerprint);
        continue;
      }

      const series: SeriesOfCheck | undefined = judged.get(fingerprint);

      held.push({
        criteriaMetId: criteria!.id.toString(),
        fingerprint: fingerprint,
        labels: series?.labels || {},
        ...(series?.context ? { context: series.context } : {}),
        rootCause: heldText.rootCause,
      });
    }

    if (held.length > 0 && !input.isMet) {
      input.criteriaResult.met = true;
      input.criteriaResult.message = CriteriaRecovery.describeHeldSeries({
        heldCount: held.length,
        recoveryResult: recoveryResult,
      });
    }

    return {
      rootCause: held.length > 0 ? heldText.rootCause : null,
      perSeriesMatches: [...triggered, ...held],
      recoveredSeries: recovered,
    };
  }

  /*
   * A filter that counts its window's checks (CheckWindowCounts): this
   * check's match of it, when the filter keeps a match history whose row
   * this check has not written yet, and the window read with everything
   * else judged for this probe result.
   */
  private static async judgeFilterOverCountedChecks(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaFilter: CriteriaFilter;
    matchHistory?: MatchHistoryContext | undefined;
  }): Promise<CheckWindowJudgement> {
    const stepScope: MonitorStepSeriesScope =
      MonitorCriteriaEvaluator.getStepScope(input);

    const source: CheckWindowSource | null = CheckWindowCounts.getSource({
      criteriaFilter: input.criteriaFilter,
      monitorType: input.monitor.monitorType,
      monitorStepId: input.monitorStep.id,
      stepScope: stepScope,
    });

    const checkAt: Date =
      input.matchHistory?.checkAt || OneUptimeDate.getCurrentDate();

    let check: CriteriaFilterCheck = {
      filterKey: "",
      matched: false,
      at: checkAt,
    };

    if (source?.isMatchHistory) {
      const filterKey: string = CriteriaFilterMatchHistory.getFilterKey({
        monitorStepId: input.monitorStep.id,
        criteriaFilter: input.criteriaFilter,
      });

      check = input.matchHistory?.checks.get(filterKey) || {
        filterKey: filterKey,
        matched: await MonitorCriteriaEvaluator.isFilterMetOnThisCheck({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          criteriaFilter: input.criteriaFilter,
        }),
        at: checkAt,
      };
    }

    // A disk's usage is counted per disk: every disk the report has, for "*".
    const diskPaths: Array<string> | undefined =
      input.monitor.monitorType === MonitorType.Server &&
      input.criteriaFilter.checkOn === CheckOn.DiskUsagePercent
        ? ServerMonitorCriteria.getAgentDiskPaths({
            serverResponse: input.dataToProcess as ServerMonitorResponse,
            diskPath: input.criteriaFilter.serverMonitorOptions?.diskPath,
          })
        : undefined;

    return CheckWindowCounts.judgeFilter({
      projectId:
        input.monitor.projectId ||
        (input.dataToProcess as ProbeMonitorResponse).projectId,
      monitorId: input.monitor.id || input.dataToProcess.monitorId,
      monitorStepId: input.monitorStep.id,
      stepScope: stepScope,
      monitorType: input.monitor.monitorType,
      probeId: (input.dataToProcess as ProbeMonitorResponse).probeId,
      criteriaFilter: input.criteriaFilter,
      check: check,
      isStoredCheck: input.matchHistory?.isStoredCheck,
      monitoringInterval: input.monitor.monitoringInterval,
      diskPaths: diskPaths,
      reads: input.matchHistory
        ? CheckWindowCountReads.forMatchHistoryReads(input.matchHistory.reads)
        : undefined,
    });
  }

  /*
   * A filter that compares this check with the previous one
   * (PreviousCheckComparison, #10821): the previous check read with
   * everything else judged for this probe result, a measured value judged
   * on this check against a threshold made from it, and a yes or no check's
   * result on this check - from the match history's context when the check
   * just arrived and keeps one.
   */
  private static async judgeFilterAgainstPreviousCheck(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaFilter: CriteriaFilter;
    matchHistory?: MatchHistoryContext | undefined;
  }): Promise<CheckWindowJudgement> {
    // A disk's usage is compared per disk: every disk the report has, for "*".
    const diskPaths: Array<string> | undefined =
      input.monitor.monitorType === MonitorType.Server &&
      input.criteriaFilter.checkOn === CheckOn.DiskUsagePercent
        ? ServerMonitorCriteria.getAgentDiskPaths({
            serverResponse: input.dataToProcess as ServerMonitorResponse,
            diskPath: input.criteriaFilter.serverMonitorOptions?.diskPath,
          })
        : undefined;

    const filterKey: string = CriteriaFilterMatchHistory.getFilterKey({
      monitorStepId: input.monitorStep.id,
      criteriaFilter: input.criteriaFilter,
    });

    return PreviousCheckComparison.judgeFilter({
      projectId:
        input.monitor.projectId ||
        (input.dataToProcess as ProbeMonitorResponse).projectId,
      monitorId: input.monitor.id || input.dataToProcess.monitorId,
      monitorStepId: input.monitorStep.id,
      stepScope: MonitorCriteriaEvaluator.getStepScope(input),
      monitorType: input.monitor.monitorType,
      probeId: (input.dataToProcess as ProbeMonitorResponse).probeId,
      criteriaFilter: input.criteriaFilter,
      checkWrittenAt:
        input.matchHistory?.checkWrittenAt || OneUptimeDate.getCurrentDate(),
      diskPaths: diskPaths,
      reads: input.matchHistory
        ? PreviousCheckReads.forMatchHistoryReads(input.matchHistory.reads)
        : undefined,
      // A DNS answer is compared as one, by its fingerprint (#10905).
      dnsAnswer: CriteriaFilterUtil.isComparedOnlyWithPreviousCheck(
        input.criteriaFilter.checkOn,
      )
        ? DnsAnswerFingerprint.read(
            (input.dataToProcess as ProbeMonitorResponse).dnsResponse,
          )
        : undefined,
      isMetOnThisCheck: async (): Promise<boolean> => {
        const check: CriteriaFilterCheck | undefined =
          input.matchHistory?.checks.get(filterKey);

        if (check) {
          return check.matched;
        }

        return await MonitorCriteriaEvaluator.isFilterMetOnThisCheck({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          criteriaFilter: input.criteriaFilter,
        });
      },
      judgeThisCheck: (
        thisCheckFilter: CriteriaFilter,
      ): Promise<string | null> => {
        return MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          monitorStep: input.monitorStep,
          monitor: input.monitor,
          probeApiIngestResponse: input.probeApiIngestResponse,
          criteriaFilter: thisCheckFilter,
        });
      },
    });
  }

  /*
   * The rows of a series a window of this step reads (MonitorStepSeries,
   * #10906): the step's own, and on a monitor with one step the rows written
   * before rows named their step. Every window of a step - counted, compared
   * with the previous check, or read whole - reads these alone.
   */
  private static getStepScope(input: {
    monitor: Monitor;
    monitorStep: MonitorStep;
  }): MonitorStepSeriesScope {
    return MonitorStepSeries.getScope({
      monitorStepId: input.monitorStep.id,
      monitorSteps: input.monitor.monitorSteps,
    });
  }

  /*
   * A monitor that judges no series on its own, on a check no criteria that
   * changes the status matched (#10743): the recovery criteria its status
   * waits for, when a problem criteria set the status it has and its step
   * has one to bring it back - else undefined, and the monitor goes to its
   * default status. Read off the monitor's statuses, the step's criteria
   * and the clock alone (a recovery criteria outside its active hours is not
   * waited for), so it is the same for every probe's check, and it is said
   * whatever this check matched: the probes can agree on a verdict this
   * probe's check did not reach.
   */
  public static getStatusKeptForRecoveryCriteriaIds(input: {
    monitor: Monitor;
    monitorStep: MonitorStep;
  }): Array<string> | undefined {
    const wholeMonitor: WholeMonitorRecoveryJudgement =
      GroupedMonitorRecovery.judgeWholeMonitor({
        criteriaInstances: (
          input.monitorStep.data?.monitorCriteria?.data
            ?.monitorCriteriaInstanceArray || []
        ).filter((criteriaInstance: MonitorCriteriaInstance): boolean => {
          return CriteriaActiveHours.isActive({
            criteria: criteriaInstance.data,
          });
        }),
        defaultMonitorStatusId:
          input.monitor.monitorSteps?.data?.defaultMonitorStatusId,
        currentMonitorStatusId: input.monitor.currentMonitorStatusId,
      });

    return wholeMonitor.isStatusKept
      ? wholeMonitor.recoveryCriteriaIds
      : undefined;
  }

  /**
   * Does this monitor raise one alert/incident per series rather than
   * one for the whole monitor?
   *
   * Answered from configuration only — group-by attributes on a
   * metric-backed step, or a criteria that names "*" for every disk or
   * interface — never from whether this particular tick produced
   * matches. A tick that produces none must still be treated as
   * per-series, otherwise the creators fall back to whole-monitor
   * dedupe and swallow every series after the first.
   */
  private static isPerSeriesMonitor(input: {
    monitor: Monitor;
    monitorStep: MonitorStep;
    criteriaInstances: Array<MonitorCriteriaInstance>;
  }): boolean {
    const monitorType: MonitorType | undefined = input.monitor.monitorType;

    if (!monitorType) {
      return false;
    }

    /*
     * Never for an Incoming Request monitor as a whole: grouping by a
     * payload field is a criteria's own setting, decided for the criteria
     * that matched (IncomingRequestIncidentGrouping.decideForMatchedCriteria).
     * Answering "yes" here for any grouped criteria put the monitor's other
     * criteria in per-value mode too, where a criteria without grouping
     * opened nothing at all.
     */
    if (monitorType === MonitorType.IncomingRequest) {
      return false;
    }

    /*
     * Grouped by attributes, or written in PromQL, every series of whose
     * expression is its own (issue #7712).
     */
    if (MonitorTypeHelper.isMetricBackedMonitor(monitorType)) {
      return MonitorStep.isJudgedPerSeries(input.monitorStep);
    }

    // A Logs monitor's Group By, the log-count counterpart of the above.
    if (monitorType === MonitorType.Logs) {
      return (
        MonitorStepLogMonitorUtil.getGroupByAttributes(
          input.monitorStep.data?.logMonitor,
        ).length > 0
      );
    }

    // And a Traces monitor's, the span-count one (#9711).
    if (monitorType === MonitorType.Traces) {
      return (
        MonitorStepTraceMonitorUtil.getGroupByAttributes(
          input.monitorStep.data?.traceMonitor,
        ).length > 0
      );
    }

    /*
     * Monitor types with no group-by concept, whose criteria name one
     * entity each. They opt into per-entity alerting by naming "*"
     * instead of a specific disk / interface.
     */
    if (
      monitorType === MonitorType.Server ||
      monitorType === MonitorType.NetworkDevice
    ) {
      return input.criteriaInstances.some(
        (criteriaInstance: MonitorCriteriaInstance) => {
          return PerEntityCriteriaFanOut.isFanOutConfigured({
            monitorType: monitorType,
            criteriaInstance: criteriaInstance,
          });
        },
      );
    }

    return false;
  }

  /**
   * Record a criteria that the evaluator never got to, so "why did
   * nothing happen for host B" is answerable from the monitor log
   * instead of being an unexplained gap in the summary.
   */
  private static pushNotEvaluatedCriteriaResult(input: {
    criteriaInstance: MonitorCriteriaInstance;
    evaluationSummary: MonitorEvaluationSummary;
    skipCause: NotEvaluatedAfterMatchCause;
  }): void {
    const skipReason: string =
      NOT_EVALUATED_AFTER_MATCH_REASONS[input.skipCause];

    input.evaluationSummary.criteriaResults.push({
      criteriaId: input.criteriaInstance.data?.id,
      criteriaName: input.criteriaInstance.data?.name,
      filterCondition:
        input.criteriaInstance.data?.filterCondition || FilterCondition.All,
      met: false,
      message: skipReason,
      filters: [],
      skipped: true,
      skipReason: skipReason,
      skipCause: input.skipCause,
    });
  }

  /**
   * The grouped recovery rule (GroupedMonitorRecovery), once every criteria
   * of a grouped check is judged. A recovery criteria that matched - one
   * series meeting it is enough for a grouped criteria - but that a series
   * behind the monitor's status has not met is no match: its row of the
   * summary says which series it waits for. Returns the matches that stand,
   * the series that keep the status when none does, and what is behind the
   * status after this check.
   *
   * Costs nothing on a step with no recovery criteria judged per series, and
   * reads what is behind the status only while the monitor is not at its
   * default status: at its default status nothing is.
   */
  private static async applyGroupedRecoveryRule(input: {
    dataToProcess: DataToProcess;
    monitor: Monitor;
    criteriaInstances: Array<MonitorCriteriaInstance>;
    matchedCriteria: Array<MatchedCriteriaResult>;
    criteriaResultsById: Map<string, MonitorEvaluationCriteriaResult>;
    evaluationSummary: MonitorEvaluationSummary;
    seriesBehindStatus: SeriesBehindStatusReader | undefined;
    // Series that met their own criteria's recovery condition (#10355).
    recoveredSeries?: ReadonlySet<string> | undefined;
  }): Promise<GroupedRecoveryOutcome> {
    const defaultMonitorStatusId: ObjectID | undefined =
      input.monitor.monitorSteps?.data?.defaultMonitorStatusId;

    const getRole: (
      criteriaInstance: MonitorCriteriaInstance | undefined,
    ) => GroupedCriteriaRole = (
      criteriaInstance: MonitorCriteriaInstance | undefined,
    ): GroupedCriteriaRole => {
      return criteriaInstance
        ? GroupedMonitorRecovery.getRole({
            criteriaInstance: criteriaInstance,
            defaultMonitorStatusId: defaultMonitorStatusId,
          })
        : GroupedCriteriaRole.Other;
    };

    const criteriaById: Map<string, MonitorCriteriaInstance> = new Map<
      string,
      MonitorCriteriaInstance
    >();

    for (const criteriaInstance of input.criteriaInstances) {
      if (criteriaInstance.data?.id) {
        criteriaById.set(criteriaInstance.data.id.toString(), criteriaInstance);
      }
    }

    /*
     * The match that sets the status: the first, among those that stand,
     * that changes it (#11238). A criteria that changes no status - an
     * alert per port, a warning - acts on its series and decides nothing.
     */
    const getStatusMatch: (
      matches: Array<MatchedCriteriaResult>,
    ) => MatchedCriteriaResult | undefined = (
      matches: Array<MatchedCriteriaResult>,
    ): MatchedCriteriaResult | undefined => {
      return matches.find((matched: MatchedCriteriaResult): boolean => {
        return MonitorCriteriaInstance.changesMonitorStatus(
          criteriaById.get(matched.criteriaId)?.data,
        );
      });
    };

    const recoveryCriteria: Array<MonitorCriteriaInstance> =
      input.criteriaInstances.filter(
        (criteriaInstance: MonitorCriteriaInstance): boolean => {
          return (
            Boolean(criteriaInstance.data?.id) &&
            getRole(criteriaInstance) === GroupedCriteriaRole.Recovery &&
            MonitorCriteriaEvaluator.isJudgedPerSeries({
              monitorType: input.monitor.monitorType,
              criteriaInstance: criteriaInstance,
            })
          );
        },
      );

    if (recoveryCriteria.length === 0) {
      return {
        matchedCriteria: input.matchedCriteria,
        statusMatch: getStatusMatch(input.matchedCriteria),
        seriesKeepingStatus: [],
        seriesBehindStatus: undefined,
      };
    }

    // The series a problem criteria matched on this check.
    const problemSeries: Set<string> = new Set<string>();

    for (const matched of input.matchedCriteria) {
      if (
        getRole(criteriaById.get(matched.criteriaId)) !==
        GroupedCriteriaRole.Problem
      ) {
        continue;
      }

      for (const series of matched.perSeriesMatches) {
        if (GroupedMonitorRecovery.isSeries(series.fingerprint)) {
          problemSeries.add(series.fingerprint);
        }
      }
    }

    const currentMonitorStatusId: ObjectID | undefined =
      input.monitor.currentMonitorStatusId;

    const isBehindStatusRead: boolean =
      Boolean(input.seriesBehindStatus) &&
      Boolean(currentMonitorStatusId) &&
      currentMonitorStatusId!.toString() !== defaultMonitorStatusId?.toString();

    const before: ReadonlySet<string> = isBehindStatusRead
      ? await input.seriesBehindStatus!.getSeries()
      : new Set<string>();

    // The series the check read, to name the ones a criteria waits for.
    const seriesOfCheck: Map<string, SeriesOfCheck> = new Map<
      string,
      SeriesOfCheck
    >();

    const checks: Array<RecoveryCriteriaCheck> = recoveryCriteria.map(
      (criteriaInstance: MonitorCriteriaInstance): RecoveryCriteriaCheck => {
        const criteriaId: string = criteriaInstance.data!.id.toString();

        const judged: Map<string, SeriesOfCheck> =
          MonitorCriteriaEvaluator.getSeriesJudgedBy({
            monitor: input.monitor,
            dataToProcess: input.dataToProcess,
            criteriaInstance: criteriaInstance,
          });

        for (const [fingerprint, series] of judged) {
          seriesOfCheck.set(fingerprint, series);
        }

        const matched: MatchedCriteriaResult | undefined =
          input.matchedCriteria.find(
            (candidate: MatchedCriteriaResult): boolean => {
              return candidate.criteriaId === criteriaId;
            },
          );

        return {
          criteriaId: criteriaId,
          judgedSeries: new Set<string>(judged.keys()),
          metSeries: new Set<string>(
            (matched?.perSeriesMatches || []).map(
              (series: PerSeriesCriteriaMatch): string => {
                return series.fingerprint;
              },
            ),
          ),
        };
      },
    );

    const judgement: GroupedRecoveryJudgement = GroupedMonitorRecovery.judge({
      seriesBehindStatus: before,
      problemSeries: problemSeries,
      recoveryCriteria: checks,
      recoveredSeries: input.recoveredSeries,
    });

    const standing: Array<MatchedCriteriaResult> = input.matchedCriteria.filter(
      (matched: MatchedCriteriaResult): boolean => {
        const waitingFor: Array<string> | undefined = judgement.waitingFor.get(
          matched.criteriaId,
        );

        if (!waitingFor) {
          return true;
        }

        MonitorCriteriaEvaluator.recordRecoveryWaiting({
          criteriaResult: input.criteriaResultsById.get(matched.criteriaId),
          criteriaId: matched.criteriaId,
          waitingFor: waitingFor,
          seriesOfCheck: seriesOfCheck,
          evaluationSummary: input.evaluationSummary,
        });

        return false;
      },
    );

    const statusMatch: MatchedCriteriaResult | undefined =
      getStatusMatch(standing);

    /*
     * A recovery criteria that stands and comes first among those that set
     * the status puts the monitor back on its default status: nothing is
     * behind it any more, but a series that still meets a problem criteria
     * further down. An alert-only criteria above it sets nothing (#11238).
     */
    const isBackOnDefaultStatus: boolean =
      Boolean(statusMatch) &&
      getRole(criteriaById.get(statusMatch!.criteriaId)) ===
        GroupedCriteriaRole.Recovery;

    const seriesBehindStatus: Array<string> = isBackOnDefaultStatus
      ? Array.from(problemSeries).sort()
      : judgement.seriesBehindStatus;

    return {
      matchedCriteria: standing,
      statusMatch: statusMatch,
      /*
       * With no match that sets the status, the series behind it that met
       * no recovery criteria keep it - whatever matched that changes none.
       */
      seriesKeepingStatus: !statusMatch
        ? judgement.seriesKeepingStatus.map(
            (fingerprint: string): SeriesKeepingStatus => {
              const series: SeriesOfCheck | undefined =
                seriesOfCheck.get(fingerprint);

              return {
                fingerprint: fingerprint,
                labels: series?.labels || {},
                ...(series?.context ? { context: series.context } : {}),
              };
            },
          )
        : [],
      /*
       * Written whenever it was read - an empty list deletes it - and at the
       * default status only once a problem criteria put a series behind it.
       */
      seriesBehindStatus:
        isBehindStatusRead || seriesBehindStatus.length > 0
          ? seriesBehindStatus
          : undefined,
    };
  }

  /*
   * A recovery criteria that waits for the series behind the monitor's
   * status: its row of the summary says it is not met, and which series it
   * waits for, as the evaluation log shows it.
   */
  private static recordRecoveryWaiting(input: {
    criteriaResult: MonitorEvaluationCriteriaResult | undefined;
    criteriaId: string;
    waitingFor: Array<string>;
    seriesOfCheck: Map<string, SeriesOfCheck>;
    evaluationSummary: MonitorEvaluationSummary;
  }): void {
    const message: string = MonitorCriteriaEvaluator.describeRecoveryWaiting({
      waitingFor: input.waitingFor,
      seriesOfCheck: input.seriesOfCheck,
    });

    if (input.criteriaResult) {
      input.criteriaResult.met = false;
      input.criteriaResult.message = message;
    }

    input.evaluationSummary.events.push({
      type: "criteria-not-met",
      title: `Criteria not met: ${input.criteriaResult?.criteriaName || "Unnamed criteria"}`,
      message: message,
      relatedCriteriaId: input.criteriaId,
      at: OneUptimeDate.getCurrentDate(),
    });
  }

  // How many waiting series a criteria's message names before "and N more".
  private static readonly WAITING_SERIES_NAMED: number = 3;

  /*
   * "Criteria was not met: Mount: /data | Device: /dev/sdb met a criteria
   * that changed the monitor's status and has not met this one since. ..."
   */
  public static describeRecoveryWaiting(input: {
    waitingFor: Array<string>;
    seriesOfCheck: Map<string, SeriesOfCheck>;
  }): string {
    const names: Array<string> = input.waitingFor
      .slice(0, MonitorCriteriaEvaluator.WAITING_SERIES_NAMED)
      .map((fingerprint: string): string => {
        const series: SeriesOfCheck | undefined =
          input.seriesOfCheck.get(fingerprint);

        return (
          (series
            ? SeriesLabelDisplay.buildInlineSummary(series.labels, {
                context: series.context,
              })
            : "") || fingerprint
        );
      });

    const unnamed: number = input.waitingFor.length - names.length;

    const named: string =
      unnamed > 0
        ? `${names.join("; ")} and ${unnamed} more`
        : names.join("; ");

    const why: string =
      "A grouped monitor comes back only once every such series meets this " +
      "criteria, whatever the other series do, so it keeps its status meanwhile.";

    if (input.waitingFor.length === 1) {
      return (
        `Criteria was not met: ${named} met a criteria that changed the ` +
        `monitor's status and has not met this one since. ${why}`
      );
    }

    return (
      `Criteria was not met: ${input.waitingFor.length} series met a criteria ` +
      `that changed the monitor's status and have not met this one since ` +
      `(${named}). ${why}`
    );
  }

  /*
   * Whether a criteria of a grouped monitor is judged series by series, so
   * that it can wait for some of them: not one that judges the whole monitor
   * (PerEntityCriteriaFanOut.judgesWholeMonitor), and on a metric monitor
   * only one with a metric filter, which is what a series is judged on.
   */
  private static isJudgedPerSeries(input: {
    monitorType: MonitorType | undefined;
    criteriaInstance: MonitorCriteriaInstance;
  }): boolean {
    if (
      input.monitorType === MonitorType.Server ||
      input.monitorType === MonitorType.NetworkDevice
    ) {
      return !PerEntityCriteriaFanOut.judgesWholeMonitor({
        monitorType: input.monitorType,
        criteriaInstance: input.criteriaInstance,
      });
    }

    if (
      input.monitorType === MonitorType.Logs ||
      input.monitorType === MonitorType.Traces
    ) {
      return true;
    }

    if (!MonitorTypeHelper.isMetricBackedMonitor(input.monitorType)) {
      return false;
    }

    return (input.criteriaInstance.data?.filters || []).some(
      (filter: CriteriaFilter): boolean => {
        return filter.checkOn === CheckOn.MetricValue;
      },
    );
  }

  /*
   * The series a criteria of a grouped check is judged on, by fingerprint:
   * the disks, ports, rows or groups it fans out over (as many as
   * collectPerSeriesMatches judges), or a metric check's series that have
   * data in the window. A series that has none is not judged, so it lets go
   * of the status as a series that is gone does.
   */
  private static getSeriesJudgedBy(input: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
    criteriaInstance: MonitorCriteriaInstance;
  }): Map<string, SeriesOfCheck> {
    const judged: Map<string, SeriesOfCheck> = new Map<string, SeriesOfCheck>();

    const entities: Array<FanOutEntity> | null =
      MonitorCriteriaEvaluator.getFanOutEntities(input);

    if (entities) {
      for (const entity of entities.slice(0, MaxEntitiesPerCriteria)) {
        judged.set(MetricSeriesFingerprint.computeFingerprint(entity.labels), {
          labels: entity.labels,
          context: entity.context,
        });
      }

      return judged;
    }

    if (!MonitorTypeHelper.isMetricBackedMonitor(input.monitor.monitorType)) {
      return judged;
    }

    const seriesBreakdown: Array<MetricSeriesResult> =
      (input.dataToProcess as MetricMonitorResponse).seriesBreakdown || [];

    for (const series of seriesBreakdown) {
      if (!series?.fingerprint) {
        continue;
      }

      const hasData: boolean = (series.aggregatedResults || []).some(
        (result: AggregatedResult): boolean => {
          return Array.isArray(result?.data) && result.data.length > 0;
        },
      );

      if (hasData) {
        judged.set(series.fingerprint, { labels: series.labels || {} });
      }
    }

    return judged;
  }

  /*
   * The disks, ports, table rows or groups a grouped criteria fans out over:
   * a grouped Logs or Traces monitor's groups, a Server monitor's disks, a
   * Network Device monitor's ports and rows. Null for a monitor whose series
   * are a metric check's (seriesBreakdown).
   */
  private static getFanOutEntities(input: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
    criteriaInstance: MonitorCriteriaInstance;
  }): Array<FanOutEntity> | null {
    if (input.monitor.monitorType === MonitorType.Logs) {
      return LogGroupCriteriaFanOut.getGroupEntities({
        dataToProcess: input.dataToProcess,
      });
    }

    if (
      input.monitor.monitorType === MonitorType.Traces &&
      TraceGroupCriteriaFanOut.isGroupedResponse(input.dataToProcess)
    ) {
      return TraceGroupCriteriaFanOut.getGroupEntities({
        dataToProcess: input.dataToProcess,
      });
    }

    if (input.monitor.monitorType === MonitorType.Server) {
      return PerEntityCriteriaFanOut.getServerDiskEntities({
        dataToProcess: input.dataToProcess,
        criteriaInstance: input.criteriaInstance,
      });
    }

    /*
     * A Network Device criteria can address ports and table rows; each
     * entity narrows only the filters that address its own kind, so a
     * criteria mixing a "*" port filter and a "*" table filter fans out
     * over both.
     */
    if (input.monitor.monitorType === MonitorType.NetworkDevice) {
      return [
        ...PerEntityCriteriaFanOut.getSnmpInterfaceEntities({
          dataToProcess: input.dataToProcess,
          criteriaInstance: input.criteriaInstance,
        }),
        ...PerEntityCriteriaFanOut.getSnmpTableRowEntities({
          dataToProcess: input.dataToProcess,
          criteriaInstance: input.criteriaInstance,
        }),
      ];
    }

    return null;
  }

  /**
   * For metric-backed monitors (Metrics/Kubernetes/Docker/Proxmox/VMware/Ceph/
   * Storage Array)
   * with per-series aggregated results, re-evaluate the matched criteria
   * once per series and return one entry per series that breached.
   * Returns an empty array when the monitor is not series-aware or
   * no series matched — the caller falls back to the single-incident
   * path in that case.
   */
  private static async collectPerSeriesMatches(input: {
    dataToProcess: DataToProcess;
    monitor: Monitor;
    monitorStep: MonitorStep;
    criteriaInstance: MonitorCriteriaInstance;
    criteriaInEffect?: CriteriaInEffect | undefined;
    // What the criteria's verdict judged every series to be, read again here.
    seriesEvaluations?: MetricSeriesEvaluations | undefined;
    /*
     * The reads of the probe result being handled, so a disk's counted
     * window is read with the rest (CheckWindowCounts).
     */
    matchHistory?: MatchHistoryContext | undefined;
  }): Promise<Array<PerSeriesCriteriaMatch>> {
    /*
     * Incoming Request / webhook monitors are not read here: their
     * per-value matches come from the matched criteria's own grouping
     * (IncomingRequestIncidentGrouping.decideForMatchedCriteria), which
     * processMonitorStep asks for directly.
     */

    /*
     * A grouped Logs monitor: one count per combination of its group-by
     * attributes' values. Each group is judged on its own count, so every
     * tunnel (or user, or interface) that breaches raises its own alert,
     * through the same fan-out the disks and interfaces use. A grouped
     * Traces monitor (#9711) the same way: one span count per group - per
     * install of a mobile app - each judged on its own, a quiet one counted
     * as 0 (TraceGroupAbsence).
     *
     * Server and SNMP monitors observe several independent entities in a
     * single check - every mounted filesystem, every port on a switch -
     * but their criteria address one at a time. When a criteria opts in
     * with the "*" wildcard, it is evaluated once per entity so a second
     * full disk or a second dead port raises its own alert instead of
     * being swallowed by the first one's.
     */
    const entities: Array<FanOutEntity> | null =
      MonitorCriteriaEvaluator.getFanOutEntities({
        monitor: input.monitor,
        dataToProcess: input.dataToProcess,
        criteriaInstance: input.criteriaInstance,
      });

    if (entities) {
      return PerEntityCriteriaFanOut.collectMatches({
        criteriaInstance: input.criteriaInstance,
        entities: entities,
        monitorId: input.monitor.id?.toString(),
        evaluateNarrowedCriteria: (
          narrowedCriteriaInstance: MonitorCriteriaInstance,
          entity: FanOutEntity,
        ): Promise<string | null> => {
          return MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFiltersMet({
            /*
             * A group is judged on its own slice of the data; a disk or a
             * port is narrowed through its filters, on the check itself.
             */
            dataToProcess: entity.dataToProcess || input.dataToProcess,
            monitorStep: input.monitorStep,
            monitor: input.monitor,
            probeApiIngestResponse: {
              monitorId: input.dataToProcess.monitorId,
              rootCause: null,
            },
            criteriaInstance: narrowedCriteriaInstance,
            matchHistory: input.matchHistory,
            /*
             * A throwaway result: the per-entity pass must not overwrite
             * the summary row the whole-criteria evaluation already
             * wrote for this criteria.
             */
            criteriaResult: {
              criteriaId: narrowedCriteriaInstance.data?.id,
              criteriaName: narrowedCriteriaInstance.data?.name,
              filterCondition:
                narrowedCriteriaInstance.data?.filterCondition ||
                FilterCondition.All,
              met: false,
              message: "",
              filters: [],
            },
          });
        },
      });
    }

    // The metric-backed types, from the one list (MonitorTypeHelper).
    if (!MonitorTypeHelper.isMetricBackedMonitor(input.monitor.monitorType)) {
      return [];
    }

    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    const seriesBreakdown: Array<MetricSeriesResult> | undefined =
      metricResponse.seriesBreakdown;

    if (!seriesBreakdown || seriesBreakdown.length === 0) {
      return [];
    }

    const criteriaId: string | undefined = input.criteriaInstance.data?.id;
    if (!criteriaId) {
      return [];
    }

    // What the worker says each PromQL series' labels came from (#10559).
    const labelAttributesByFingerprint: Map<string, unknown> = new Map<
      string,
      unknown
    >();

    for (const series of seriesBreakdown) {
      if (series?.fingerprint && series.labelAttributes) {
        labelAttributesByFingerprint.set(
          series.fingerprint,
          series.labelAttributes,
        );
      }
    }

    const filterCondition: FilterCondition =
      input.criteriaInstance.data?.filterCondition || FilterCondition.All;

    const filters: Array<CriteriaFilter> =
      input.criteriaInstance.data?.filters || [];

    /*
     * Evaluate every metric-value filter against every series. We only
     * handle CheckOn.MetricValue for now — the criteria evaluator's
     * other filter types don't carry series information.
     */
    const metricFilters: Array<CriteriaFilter> = filters.filter(
      (f: CriteriaFilter) => {
        return f.checkOn === CheckOn.MetricValue;
      },
    );

    if (metricFilters.length === 0) {
      return [];
    }

    /*
     * Key: fingerprint. Value: results of each metric filter for that
     * series, tracked so we can apply FilterCondition.All/Any per series.
     */
    const resultsByFingerprint: Map<
      string,
      {
        labels: JSONObject;
        filterResults: Array<MetricSeriesEvaluationResult>;
      }
    > = new Map();

    for (const criteriaFilter of metricFilters) {
      const evaluations: Array<MetricSeriesEvaluationResult> =
        await MetricMonitorCriteria.evaluateAllSeries({
          dataToProcess: input.dataToProcess,
          criteriaFilter,
          monitorStep: input.monitorStep,
          isInEffect: MonitorCriteriaEvaluator.getIsInEffect({
            criteriaInEffect: input.criteriaInEffect,
            criteriaInstance: input.criteriaInstance,
          }),
          evaluations: input.seriesEvaluations,
        });

      for (const evaluation of evaluations) {
        const fingerprint: string | undefined = evaluation.fingerprint;
        if (!fingerprint) {
          continue;
        }

        const existing:
          | {
              labels: JSONObject;
              filterResults: Array<MetricSeriesEvaluationResult>;
            }
          | undefined = resultsByFingerprint.get(fingerprint);

        if (existing) {
          existing.filterResults.push(evaluation);
        } else {
          resultsByFingerprint.set(fingerprint, {
            labels: evaluation.labels,
            filterResults: [evaluation],
          });
        }
      }
    }

    const matches: Array<PerSeriesCriteriaMatch> = [];

    for (const [fingerprint, entry] of resultsByFingerprint) {
      // Were all/any of the metric filters met for this series?
      const matched: Array<MetricSeriesEvaluationResult> =
        entry.filterResults.filter((r: MetricSeriesEvaluationResult) => {
          return r.rootCause !== null;
        });

      const seriesMatched: boolean =
        filterCondition === FilterCondition.All
          ? matched.length === entry.filterResults.length &&
            entry.filterResults.length > 0
          : matched.length > 0;

      if (!seriesMatched) {
        continue;
      }

      /*
       * For the per-series rootCause, concatenate the matched filter
       * messages so the incident message reflects exactly what
       * breached on this specific series.
       *
       * The series' alert and incident open with these lines alone, without
       * the details block the whole monitor's root cause has, so a series
       * whose late data was judged as far as it reaches says how late it
       * arrives here: "... above the 0 threshold. Its data arrives about 3
       * minutes late."
       */
      const rootCauseLines: Array<MarkdownText> = matched.map(
        (r: MetricSeriesEvaluationResult) => {
          const dataLagMs: number | undefined = r.context.dataLagMs;

          if (typeof dataLagMs === "number" && dataLagMs > 0) {
            return mdText`- ${r.rootCause} ${MetricWindowCoverage.describeLag(dataLagMs)}`;
          }

          return mdText`- ${r.rootCause}`;
        },
      );

      /*
       * A PromQL series is named by its labels, which spell its attributes
       * the way PromQL does; what it is about - its host, its service - is
       * read from the attributes they came from (#10559).
       */
      const labelAttributes: SeriesLabelAttributes | null =
        MonitorCriteriaEvaluator.readSeriesLabelAttributes(
          labelAttributesByFingerprint.get(fingerprint),
        );

      matches.push({
        criteriaMetId: criteriaId,
        fingerprint,
        labels: entry.labels,
        ...(labelAttributes
          ? { attributes: labelAttributes.attributes as JSONObject }
          : {}),
        rootCause: FeedMarkdown.join(rootCauseLines, "\n").toString(),
        metricContext: matched[0]?.context,
        metricContexts: matched.map((r: MetricSeriesEvaluationResult) => {
          return r.context;
        }),
      });
    }

    return matches;
  }

  private static async processMonitorCriteriaInstance(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaInstance: MonitorCriteriaInstance;
    criteriaResult: MonitorEvaluationCriteriaResult;
    matchHistory?: MatchHistoryContext | undefined;
    criteriaInEffect?: CriteriaInEffect | undefined;
    seriesEvaluations?: MetricSeriesEvaluations | undefined;
  }): Promise<string | null> {
    return MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFiltersMet({
      dataToProcess: input.dataToProcess,
      monitorStep: input.monitorStep,
      monitor: input.monitor,
      probeApiIngestResponse: input.probeApiIngestResponse,
      criteriaInstance: input.criteriaInstance,
      criteriaResult: input.criteriaResult,
      matchHistory: input.matchHistory,
      criteriaInEffect: input.criteriaInEffect,
      seriesEvaluations: input.seriesEvaluations,
    });
  }

  /*
   * Asks criteriaInEffect whether this criteria is in effect for a series.
   * Undefined - nothing in effect - without a reader or a criteria.
   */
  private static getIsInEffect(input: {
    criteriaInEffect: CriteriaInEffect | undefined;
    criteriaInstance: MonitorCriteriaInstance | undefined;
  }): IsCriteriaInEffect | undefined {
    const criteriaInEffect: CriteriaInEffect | undefined =
      input.criteriaInEffect;
    const criteriaInstance: MonitorCriteriaInstance | undefined =
      input.criteriaInstance;

    if (!criteriaInEffect || !criteriaInstance) {
      return undefined;
    }

    return (seriesFingerprint: string | undefined): Promise<boolean> => {
      return criteriaInEffect.isInEffect({
        criteriaInstance: criteriaInstance,
        seriesFingerprint: seriesFingerprint,
      });
    };
  }

  private static async isMonitorInstanceCriteriaFiltersMet(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaInstance: MonitorCriteriaInstance;
    criteriaResult: MonitorEvaluationCriteriaResult;
    /*
     * This check's results for the filters that keep a match history, from
     * processMonitorStep. The per-entity pass hands it on too, for the reads
     * a counted window shares; its monitor types keep no match history.
     */
    matchHistory?: MatchHistoryContext | undefined;
    criteriaInEffect?: CriteriaInEffect | undefined;
    // Each metric filter's judgement of every series, for the whole check.
    seriesEvaluations?: MetricSeriesEvaluations | undefined;
  }): Promise<string | null> {
    const filterCondition: FilterCondition =
      input.criteriaInstance.data?.filterCondition || FilterCondition.All;

    const matchedFilterMessages: Array<string> = [];
    let hasMatch: boolean = false;
    let allFiltersMet: boolean = true;

    for (const criteriaFilter of input.criteriaInstance.data?.filters || []) {
      if (!criteriaFilter) {
        continue;
      }

      /*
       * A filter that keeps a match history is judged over its window here,
       * from that history: what the window held is its message whether or
       * not it is met, because "not met yet - matched on every check for 2
       * of its 5 minutes" is the answer to "why did nothing happen?".
       */
      let rootCause: string | null = null;
      let matchHistoryMessage: string | null = null;

      /*
       * A filter that compares this check with the previous one (#10821)
       * reads the previous check from the same record a count reads, and
       * says what it was compared with whether or not it is met.
       */
      if (
        CriteriaFilterUtil.isComparedWithPreviousCheck(
          criteriaFilter,
          input.monitor.monitorType,
        )
      ) {
        const judgement: CheckWindowJudgement =
          await MonitorCriteriaEvaluator.judgeFilterAgainstPreviousCheck({
            dataToProcess: input.dataToProcess,
            monitorStep: input.monitorStep,
            monitor: input.monitor,
            probeApiIngestResponse: input.probeApiIngestResponse,
            criteriaFilter: criteriaFilter,
            matchHistory: input.matchHistory,
          });

        rootCause = judgement.rootCause;
        matchHistoryMessage = judgement.message;
      } else if (
        /*
         * A filter that counts its window's checks (#10355) - how many
         * matched, their share, how often it changed - is judged from them,
         * whatever records them: a series or a match history. What the
         * window came to is its message either way.
         */
        CriteriaFilterUtil.isCountedOverChecks(
          criteriaFilter,
          input.monitor.monitorType,
        )
      ) {
        const judgement: CheckWindowJudgement =
          await MonitorCriteriaEvaluator.judgeFilterOverCountedChecks({
            dataToProcess: input.dataToProcess,
            monitorStep: input.monitorStep,
            monitor: input.monitor,
            probeApiIngestResponse: input.probeApiIngestResponse,
            criteriaFilter: criteriaFilter,
            matchHistory: input.matchHistory,
          });

        rootCause = judgement.rootCause;
        matchHistoryMessage = judgement.message;
      } else if (
        CriteriaFilterMatchHistory.isJudgedFromHistory({
          criteriaFilter: criteriaFilter,
          monitorType: input.monitor.monitorType,
        })
      ) {
        const judgement: MatchHistoryJudgement =
          await MonitorCriteriaEvaluator.judgeFilterFromMatchHistory({
            dataToProcess: input.dataToProcess,
            monitorStep: input.monitorStep,
            monitor: input.monitor,
            probeApiIngestResponse: input.probeApiIngestResponse,
            criteriaFilter: criteriaFilter,
            matchHistory: input.matchHistory,
          });

        rootCause = judgement.rootCause;
        matchHistoryMessage = judgement.message;
      } else {
        rootCause =
          await MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFilterMet({
            dataToProcess: input.dataToProcess,
            monitorStep: input.monitorStep,
            monitor: input.monitor,
            probeApiIngestResponse: input.probeApiIngestResponse,
            criteriaInstance: input.criteriaInstance,
            criteriaFilter: criteriaFilter,
            criteriaInEffect: input.criteriaInEffect,
            seriesEvaluations: input.seriesEvaluations,
            /*
             * Read once for the probe result: this check's evaluation, every
             * filter on the same window, and the probe agreement pass.
             */
            windowReads: input.matchHistory
              ? OverTimeWindowReads.forMatchHistoryReads(
                  input.matchHistory.reads,
                )
              : undefined,
          });
      }

      const didMeetCriteria: boolean = Boolean(rootCause);

      /*
       * The message, and the sentence it was filled from when the check
       * wrote it from one: the Dashboard words the sentence in each
       * reader's language (EvaluationSentence), and shows the English of
       * any other message as stored.
       */
      const filterText: CriteriaFilterText = matchHistoryMessage
        ? {
            message: matchHistoryMessage,
            sentence: EvaluationSentenceMemo.find(matchHistoryMessage),
          }
        : MonitorCriteriaMessageBuilder.buildCriteriaFilterText({
            monitor: input.monitor,
            criteriaFilter: criteriaFilter,
            dataToProcess: input.dataToProcess,
            monitorStep: input.monitorStep,
            didMeetCriteria: didMeetCriteria,
            matchMessage: rootCause,
          });

      const filterMessage: string = filterText.message;

      const filterSummary: MonitorEvaluationFilterResult = {
        checkOn: criteriaFilter.checkOn,
        filterType: criteriaFilter.filterType,
        value: criteriaFilter.value,
        met: didMeetCriteria,
        message: filterMessage,
      };

      if (filterText.sentence) {
        filterSummary.messageSentence = filterText.sentence;
      }

      input.criteriaResult.filters.push(filterSummary);

      if (didMeetCriteria) {
        hasMatch = true;
        matchedFilterMessages.push(filterMessage);
      } else if (filterCondition === FilterCondition.All) {
        allFiltersMet = false;
      }
    }

    /*
     * What this returns becomes a root cause, which is Markdown; what it
     * records in the evaluation summary is shown as plain text. A filter's
     * finding can quote what the monitored system sent - a response body, a
     * header, a log line, an email - so the root cause places each finding
     * as text (mdText) and the summary keeps it as written.
     */
    if (filterCondition === FilterCondition.All) {
      if (allFiltersMet && input.criteriaResult.filters.length > 0) {
        let message: string = "All filters met.";

        if (matchedFilterMessages.length > 0) {
          message += matchedFilterMessages
            .map((item: string) => {
              return `\n- ${item}`;
            })
            .join("");
        }

        const findings: Array<MarkdownText> = matchedFilterMessages.map(
          (item: string): MarkdownText => {
            return mdText`\n- ${item}`;
          },
        );

        input.criteriaResult.met = true;
        input.criteriaResult.message = message;

        return mdText`All filters met.${FeedMarkdown.join(findings, "")}`.toString();
      }

      input.criteriaResult.met = false;
      input.criteriaResult.message =
        "One or more filters did not meet the configured conditions.";

      return null;
    }

    if (filterCondition === FilterCondition.Any) {
      if (hasMatch) {
        const firstMatch: string =
          matchedFilterMessages[0] ||
          "At least one filter met the configured condition.";

        input.criteriaResult.met = true;
        input.criteriaResult.message = firstMatch;

        return mdText`${firstMatch}`.toString();
      }

      input.criteriaResult.met = false;
      input.criteriaResult.message =
        "No filters met the configured conditions.";

      return null;
    }

    return null;
  }

  private static async isMonitorInstanceCriteriaFilterMet(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    probeApiIngestResponse: ProbeApiIngestResponse;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    criteriaFilter: CriteriaFilter;
    criteriaInEffect?: CriteriaInEffect | undefined;
    seriesEvaluations?: MetricSeriesEvaluations | undefined;
    /*
     * The over-time windows read for the probe result being judged
     * (OverTimeWindowReads): each read once, for its own evaluation and the
     * probe agreement pass alike.
     */
    windowReads?: OverTimeWindowReads | undefined;
  }): Promise<string | null> {
    /*
     * The rows of a series this step's over-time windows read (#10906): its
     * own checks, never another step's.
     */
    const stepScope: MonitorStepSeriesScope =
      MonitorCriteriaEvaluator.getStepScope(input);

    if (input.criteriaFilter.checkOn === CheckOn.JavaScriptExpression) {
      /*
       * What the expression can name, per monitor type - the same map the
       * evaluation details read its references from.
       */
      const storageMap: JSONObject = JavaScriptExpressionValues.getStorageMap({
        monitorType: input.monitor.monitorType,
        dataToProcess: input.dataToProcess,
        projectId: input.monitor.projectId?.toString(),
      });

      const writtenExpression: string = input.criteriaFilter.value as string;
      const expression: string = VMUtil.replaceValueInPlace(
        storageMap,
        writtenExpression,
        false,
      );

      const code: string = `return Boolean(${expression});`;
      let result: ReturnResult | null = null;

      try {
        result = await VMUtil.runCodeInSandbox({
          code: code,
          options: {
            args: {},
          },
        });
      } catch (err) {
        logger.error(err, {
          projectId: input.monitor.projectId?.toString(),
        });
        return null;
      }

      /*
       * runCodeInSandbox resolves with `scriptError` when the expression threw
       * or timed out — it no longer rejects. Keep the pre-sandbox outcome
       * (criteria not met) but retain the error log.
       */
      if (result.scriptError) {
        logger.error(result.scriptError, {
          projectId: input.monitor.projectId?.toString(),
        });
        return null;
      }

      /*
       * Said as it was written, with what its references held beside it:
       * the expression with the response's values written into it could
       * carry a whole response body into the root cause, which goes to
       * email and chat.
       */
      if (result && result.returnValue) {
        return JavaScriptExpressionValues.describeMetExpression({
          expression: writtenExpression,
          storageMap: storageMap,
          includeValues: MonitorRecordEvidence.keepsResponseContent(
            input.monitor,
          ),
        });
      }

      return null;
    }

    if (
      input.monitor.monitorType === MonitorType.API ||
      input.monitor.monitorType === MonitorType.Website ||
      input.monitor.monitorType === MonitorType.IP ||
      input.monitor.monitorType === MonitorType.Ping ||
      input.monitor.monitorType === MonitorType.Port
    ) {
      const apiRequestCriteriaResult: string | null =
        await APIRequestCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (apiRequestCriteriaResult) {
        return apiRequestCriteriaResult;
      }
    }

    if (
      input.monitor.monitorType === MonitorType.CustomJavaScriptCode &&
      (input.dataToProcess as ProbeMonitorResponse).customCodeMonitorResponse
    ) {
      const criteriaResult: string | null =
        await CustomCodeMonitoringCriteria.isMonitorInstanceCriteriaFilterMet({
          monitorResponse: (input.dataToProcess as ProbeMonitorResponse)
            .customCodeMonitorResponse!,
          criteriaFilter: input.criteriaFilter,
        });

      if (criteriaResult) {
        return criteriaResult;
      }
    }

    if (
      input.monitor.monitorType === MonitorType.SyntheticMonitor &&
      (input.dataToProcess as ProbeMonitorResponse).syntheticMonitorResponse
    ) {
      const criteriaResult: string | null =
        await SyntheticMonitoringCriteria.isMonitorInstanceCriteriaFilterMet({
          monitorResponse:
            (input.dataToProcess as ProbeMonitorResponse)
              .syntheticMonitorResponse || [],
          criteriaFilter: input.criteriaFilter,
        });

      if (criteriaResult) {
        return criteriaResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.IncomingRequest) {
      const incomingRequestResult: string | null =
        await IncomingRequestCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (incomingRequestResult) {
        return incomingRequestResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.CronJob) {
      const cronJobResult: string | null =
        await CronJobCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          cronJobMonitor: input.monitorStep.data?.cronJobMonitor,
          monitorCreatedAt: input.monitor.createdAt,
        });

      if (cronJobResult) {
        return cronJobResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.IncomingEmail) {
      const incomingEmailResult: string | null =
        await IncomingEmailCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (incomingEmailResult) {
        return incomingEmailResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.SSLCertificate) {
      const sslMonitorResult: string | null =
        await SSLMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (sslMonitorResult) {
        return sslMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Server) {
      const serverMonitorResult: string | null =
        await ServerMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (serverMonitorResult) {
        return serverMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Logs) {
      const logMonitorResult: string | null =
        await LogMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitorStep: input.monitorStep,
        });

      if (logMonitorResult) {
        return logMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.SecurityEvents) {
      const securityEventsMonitorResult: string | null =
        await SecurityEventsMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (securityEventsMonitorResult) {
        return securityEventsMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Llm) {
      const llmMonitorResult: string | null =
        await LlmMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (llmMonitorResult) {
        return llmMonitorResult;
      }
    }

    if (MonitorTypeHelper.isMetricBackedMonitor(input.monitor.monitorType)) {
      const metricMonitorResult: string | null =
        await MetricMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitorStep: input.monitorStep,
          isInEffect: MonitorCriteriaEvaluator.getIsInEffect({
            criteriaInEffect: input.criteriaInEffect,
            criteriaInstance: input.criteriaInstance,
          }),
          evaluations: input.seriesEvaluations,
        });

      if (metricMonitorResult) {
        return metricMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Traces) {
      const traceMonitorResult: string | null =
        await TraceMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitorStep: input.monitorStep,
        });

      if (traceMonitorResult) {
        return traceMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Exceptions) {
      const exceptionMonitorResult: string | null =
        await ExceptionMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (exceptionMonitorResult) {
        return exceptionMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Profiles) {
      const profileMonitorResult: string | null =
        await ProfileMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (profileMonitorResult) {
        return profileMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.NetworkDevice) {
      const snmpMonitorResult: string | null =
        await SnmpMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (snmpMonitorResult) {
        return snmpMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.DNS) {
      const dnsMonitorResult: string | null =
        await DnsMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (dnsMonitorResult) {
        return dnsMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Domain) {
      const domainMonitorResult: string | null =
        await DomainMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (domainMonitorResult) {
        return domainMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.DNSSEC) {
      const dnssecMonitorResult: string | null =
        await DnssecMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (dnssecMonitorResult) {
        return dnssecMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.NTP) {
      const ntpMonitorResult: string | null =
        await NtpMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (ntpMonitorResult) {
        return ntpMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.SQLQuery) {
      const sqlMonitorResult: string | null =
        await SqlMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
        });

      if (sqlMonitorResult) {
        return sqlMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.Database) {
      const databaseMonitorResult: string | null =
        await DatabaseMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (databaseMonitorResult) {
        return databaseMonitorResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.ExternalStatusPage) {
      const externalStatusPageResult: string | null =
        await ExternalStatusPageMonitorCriteria.isMonitorInstanceCriteriaFilterMet(
          {
            dataToProcess: input.dataToProcess,
            criteriaFilter: input.criteriaFilter,
            monitoringInterval: input.monitor.monitoringInterval,
            stepScope: stepScope,
            windowReads: input.windowReads,
          },
        );

      if (externalStatusPageResult) {
        return externalStatusPageResult;
      }
    }

    if (input.monitor.monitorType === MonitorType.ProbeStatus) {
      const probeStatusResult: string | null =
        await ProbeStatusMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: input.dataToProcess,
          criteriaFilter: input.criteriaFilter,
          monitoringInterval: input.monitor.monitoringInterval,
          stepScope: stepScope,
          windowReads: input.windowReads,
        });

      if (probeStatusResult) {
        return probeStatusResult;
      }
    }

    return null;
  }

  private static async buildRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance;
    /*
     * The series this criteria matched, for a grouped monitor. The
     * platform contexts list exactly these as the affected resources.
     */
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): Promise<MarkdownText | null> {
    /*
     * Lazy platform affected-resource raw scan (#11746): platform monitors
     * defer `scanAffectedResources` until a breaching criteria actually needs
     * incident/alert or non-default-status root cause decoration, avoiding raw
     * ClickHouse scans on healthy checks.
     */
    const defaultStatusId: string | undefined =
      input.monitor.monitorSteps?.data?.defaultMonitorStatusId?.toString();
    const isBreachNeedingBreakdown: boolean = Boolean(
      input.criteriaInstance?.data?.createIncidents ||
        input.criteriaInstance?.data?.createAlerts ||
        (input.criteriaInstance?.data?.changeMonitorStatus &&
          input.criteriaInstance.data.monitorStatusId &&
          input.criteriaInstance.data.monitorStatusId.toString() !==
            defaultStatusId),
    );

    if (isBreachNeedingBreakdown) {
      await LazyPlatformResourceBreakdownLoader.ensureLoaded(
        input.dataToProcess,
      );
    }

    // Handle Kubernetes monitors with rich resource context
    if (input.monitor.monitorType === MonitorType.Kubernetes) {
      return await MonitorCriteriaEvaluator.buildKubernetesRootCauseContext(
        input,
      );
    }

    // Handle Docker monitors with resource context
    if (input.monitor.monitorType === MonitorType.Docker) {
      return MonitorCriteriaEvaluator.buildDockerRootCauseContext(input);
    }

    // Handle Host monitors with resource context
    if (input.monitor.monitorType === MonitorType.Host) {
      return MonitorCriteriaEvaluator.buildHostRootCauseContext(input);
    }

    // Handle Podman monitors with resource context
    if (input.monitor.monitorType === MonitorType.Podman) {
      return MonitorCriteriaEvaluator.buildPodmanRootCauseContext(input);
    }

    // Handle IoT device monitors with fleet / device context
    if (input.monitor.monitorType === MonitorType.IoTDevice) {
      return MonitorCriteriaEvaluator.buildIoTRootCauseContext(input);
    }

    // Handle Proxmox monitors with resource context
    if (input.monitor.monitorType === MonitorType.Proxmox) {
      return MonitorCriteriaEvaluator.buildProxmoxRootCauseContext(input);
    }

    if (input.monitor.monitorType === MonitorType.OpenStack) {
      return MonitorCriteriaEvaluator.buildOpenStackRootCauseContext(input);
    }

    // Handle VMware monitors with vCenter resource context
    if (input.monitor.monitorType === MonitorType.VMware) {
      return MonitorCriteriaEvaluator.buildVMwareRootCauseContext(input);
    }

    // Handle Docker Swarm monitors with resource context
    if (input.monitor.monitorType === MonitorType.DockerSwarm) {
      return MonitorCriteriaEvaluator.buildDockerSwarmRootCauseContext(input);
    }

    // Handle Ceph monitors with resource context
    if (input.monitor.monitorType === MonitorType.Ceph) {
      return MonitorCriteriaEvaluator.buildCephRootCauseContext(input);
    }

    // Handle Storage Array monitors with array resource context
    if (input.monitor.monitorType === MonitorType.StorageArray) {
      return MonitorCriteriaEvaluator.buildStorageArrayRootCauseContext(input);
    }

    // Handle XCP-ng monitors with pool resource context
    if (input.monitor.monitorType === MonitorType.XcpNg) {
      return MonitorCriteriaEvaluator.buildXcpNgRootCauseContext(input);
    }

    // Handle generic Metric monitors with metric identity + breaching series
    if (
      input.monitor.monitorType === MonitorType.Metrics &&
      input.criteriaInstance
    ) {
      return MonitorCriteriaEvaluator.buildMetricRootCauseContext({
        criteriaInstance: input.criteriaInstance,
        monitor: input.monitor,
        monitorStep: input.monitorStep,
        metricResponse: MonitorCriteriaDataExtractor.getMetricMonitorResponse(
          input.dataToProcess,
        ),
      });
    }

    const requestDetails: Array<MarkdownText> = [];
    const responseDetails: Array<MarkdownText> = [];
    const failureDetails: Array<MarkdownText> = [];

    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    const destination: string | null =
      MonitorCriteriaEvaluator.getMonitorDestinationString({
        monitorStep: input.monitorStep,
        probeResponse: probeResponse,
      });

    if (destination) {
      requestDetails.push(mdText`- Destination: ${destination}`);
    }

    const port: string | null = MonitorCriteriaEvaluator.getMonitorPortString({
      monitorStep: input.monitorStep,
      probeResponse: probeResponse,
    });

    if (port) {
      requestDetails.push(mdText`- Destination Port: ${port}`);
    }

    const requestMethod: string | null =
      MonitorCriteriaEvaluator.getRequestMethodString({
        monitor: input.monitor,
        monitorStep: input.monitorStep,
      });

    if (requestMethod) {
      requestDetails.push(mdText`- Request Method: ${requestMethod}`);
    }

    if (probeResponse?.responseCode !== undefined) {
      responseDetails.push(
        mdText`- Response Status Code: ${probeResponse.responseCode}`,
      );
    }

    const responseTime: string | null =
      MonitorCriteriaEvaluator.formatMilliseconds(
        probeResponse?.responseTimeInMs,
      );

    if (responseTime) {
      /*
       * A Network Device poll carries both ICMP ping RTT (on pingResponse)
       * and the SNMP walk duration (on responseTimeInMs / snmpResponse).
       * Labeling the walk duration "SNMP Response Time" keeps an ICMP-only
       * incident from looking like a multi-second ping (#11880).
       */
      const responseTimeLabel: string =
        input.monitor.monitorType === MonitorType.NetworkDevice &&
        probeResponse?.snmpResponse
          ? "SNMP Response Time"
          : "Response Time";
      responseDetails.push(mdText`- ${responseTimeLabel}: ${responseTime}`);
    }

    if (
      input.monitor.monitorType === MonitorType.NetworkDevice &&
      probeResponse?.pingResponse
    ) {
      responseDetails.push(
        ...MonitorCriteriaEvaluator.getNetworkDevicePingResponseDetails(
          probeResponse.pingResponse,
          probeResponse.failureCause,
        ),
      );
    }

    if (probeResponse?.isTimeout !== undefined) {
      responseDetails.push(
        mdText`- Timed Out: ${probeResponse.isTimeout ? "Yes" : "No"}`,
      );
    }

    /*
     * How many times the probe actually tried matters when reading a failure:
     * "tried once" and "tried three times" describe very different levels of
     * confidence, and the count was already collected but never shown.
     */
    if (probeResponse?.totalAttempts !== undefined) {
      responseDetails.push(mdText`- Attempts: ${probeResponse.totalAttempts}`);
    }

    /*
     * A time server that answered is judged on what it said, so its own
     * facts belong in the root cause: an incident that only says "offline"
     * leaves the on-call engineer to find out whether the server lost its
     * reference, refused the probe, or is serving the wrong time.
     */
    if (probeResponse?.ntpResponse?.isOnline) {
      responseDetails.push(
        ...MonitorCriteriaEvaluator.getNtpResponseDetails(
          probeResponse.ntpResponse,
        ),
      );
    }

    // Add Request Failed Details if available
    if (probeResponse?.requestFailedDetails) {
      const requestFailedDetails: RequestFailedDetails =
        probeResponse.requestFailedDetails;

      if (requestFailedDetails.failedPhase) {
        failureDetails.push(
          mdText`- Failed Phase: ${requestFailedDetails.failedPhase}`,
        );
      }

      if (requestFailedDetails.errorCode) {
        failureDetails.push(
          mdText`- Error Code: ${requestFailedDetails.errorCode}`,
        );
      }

      if (requestFailedDetails.errorDescription) {
        failureDetails.push(
          mdText`- Error Description: ${requestFailedDetails.errorDescription}`,
        );
      }

      if (requestFailedDetails.rawErrorMessage) {
        failureDetails.push(
          mdText`- Raw Error Message: ${requestFailedDetails.rawErrorMessage}`,
        );
      }
    }

    const sections: Array<MarkdownText> = [];

    if (requestDetails.length > 0) {
      sections.push(
        mdText`**Request Details**\n${FeedMarkdown.join(requestDetails, "\n")}`,
      );
    }

    if (responseDetails.length > 0) {
      sections.push(
        mdText`\n\n**Response Snapshot**\n${FeedMarkdown.join(responseDetails, "\n")}`,
      );
    }

    if (failureDetails.length > 0) {
      sections.push(
        mdText`\n\n**Request Failed Details**\n${FeedMarkdown.join(failureDetails, "\n")}`,
      );
    }

    if (!sections.length) {
      return null;
    }

    return FeedMarkdown.join(sections, "\n");
  }

  /*
   * The first populated metric context across the instance's filters.
   * Only metric-value filters populate this at evaluation time, so this
   * effectively returns the context for the filter that ran.
   */
  private static getMetricCriteriaContext(
    criteriaInstance: MonitorCriteriaInstance | undefined,
  ): MetricCriteriaContext | undefined {
    return (criteriaInstance?.data?.filters || [])
      .map((f: CriteriaFilter) => {
        return f.metricCriteriaContext;
      })
      .find(
        (c: MetricCriteriaContext | undefined): c is MetricCriteriaContext => {
          return Boolean(c);
        },
      );
  }

  /*
   * The line a root cause's details block ends with when the series' data
   * arrives well after the time it measures - a source late by design, a
   * collector whose clock runs behind - so its window was judged as far as
   * its data reaches, and what the alert or incident describes is that long
   * ago: "- Data Arrives: about 12 minutes late". Nothing when its data
   * arrives on time or its arrivals were not read
   * (MetricCriteriaContext.dataLagMs). The Metric Details and every
   * platform's details block (Kubernetes, Proxmox, vCenter, Docker Swarm,
   * Ceph, Storage Array) end with it.
   */
  private static describeDataLag(
    dataLagMs: number | undefined,
  ): Array<MarkdownText> {
    if (
      typeof dataLagMs !== "number" ||
      !Number.isFinite(dataLagMs) ||
      dataLagMs <= 0
    ) {
      return [];
    }

    return [
      mdText`- Data Arrives: about ${MetricWindowCoverage.describeDuration(dataLagMs)} late`,
    ];
  }

  private static buildMetricRootCauseContext(input: {
    criteriaInstance: MonitorCriteriaInstance;
    monitor: Monitor;
    monitorStep?: MonitorStep | undefined;
    /*
     * What the worker read, when it says: each query's attribute filters as
     * it read them, and the services it read them for. The links open what
     * the check read (#10451).
     */
    metricResponse?: MetricMonitorResponse | null | undefined;
  }): MarkdownText | null {
    const ctx: MetricCriteriaContext | undefined =
      MonitorCriteriaEvaluator.getMetricCriteriaContext(input.criteriaInstance);

    if (!ctx) {
      return null;
    }

    const unitHeuristicMetricName: string | undefined =
      MonitorCriteriaEvaluator.metricNameForUnitHeuristics({
        metricName: ctx.metricName,
        isFormula: ctx.isFormula,
      });

    const lines: Array<MarkdownText> = [];
    lines.push(mdText`- Metric: ${RootCauseList.code(ctx.metricName)}`);
    if (ctx.alias) {
      lines.push(mdText`- Alias: ${RootCauseList.code(ctx.alias)}`);
    }
    /*
     * Spell the unit out — "Bytes", not the UCUM "By" the exporter wrote —
     * and drop the line entirely for units that name no dimension, so a
     * ratio metric no longer reports the bare "Unit: 1".
     */
    const readableUnit: string | null = MetricValueFormatter.getReadableUnit(
      ctx.unit,
      unitHeuristicMetricName,
    );
    if (readableUnit) {
      // An unknown unit is shown as the exporter wrote it: text.
      lines.push(mdText`- Unit: ${readableUnit}`);
    }
    if (ctx.aggregationType) {
      lines.push(mdText`- Aggregation: ${ctx.aggregationType}`);
    }
    if (ctx.isFormula && ctx.formulaExpression) {
      lines.push(
        mdText`- Formula: ${RootCauseList.code(ctx.formulaExpression)}`,
      );
    }
    if (ctx.timeWindowMinutes) {
      lines.push(mdText`- Time Window: last ${ctx.timeWindowMinutes} minutes`);
    }

    /*
     * For formulas, enumerate the underlying variables so the on-call
     * engineer can trace `c = a + b` back to "a is container.cpu.time,
     * b is container.memory.usage in bytes" without clicking away.
     */
    if (ctx.components && ctx.components.length > 0) {
      const componentLines: Array<MarkdownText> = ctx.components.map(
        (component: MetricComponent) => {
          const componentUnit: string | null =
            MetricValueFormatter.getReadableUnit(
              component.unit,
              MonitorCriteriaEvaluator.metricNameForUnitHeuristics({
                metricName: component.name,
                isFormula: component.isFormula,
              }),
            );
          // A unit no catalog knows is shown as the exporter wrote it: text.
          const unitSuffix: MarkdownText = componentUnit
            ? mdText` — unit: ${componentUnit}`
            : FeedMarkdown.empty();
          const typeSuffix: MarkdownText = component.isFormula
            ? mdText` (formula)`
            : FeedMarkdown.empty();
          return mdText`  - ${RootCauseList.code(component.alias)} = ${RootCauseList.code(component.name)}${typeSuffix}${unitSuffix}`;
        },
      );
      lines.push(
        mdText`- Components:\n${FeedMarkdown.join(componentLines, "\n")}`,
      );
    }

    const filterKeys: Array<string> = Object.keys(ctx.filterAttributes || {});
    if (filterKeys.length > 0) {
      const filterLines: Array<MarkdownText> = filterKeys.map((k: string) => {
        const v: unknown = (ctx.filterAttributes as Record<string, unknown>)[k];
        return mdText`  - ${RootCauseList.code(k)} = ${RootCauseList.code(String(v))}`;
      });
      lines.push(mdText`- Filters:\n${FeedMarkdown.join(filterLines, "\n")}`);
    }

    if (ctx.groupBy.length > 0) {
      lines.push(
        mdText`- Grouped By: ${FeedMarkdown.join(
          ctx.groupBy.map((g: string) => {
            return RootCauseList.code(g);
          }),
          ", ",
        )}`,
      );
    }

    // Last, right above the samples whose times it explains.
    lines.push(...MonitorCriteriaEvaluator.describeDataLag(ctx.dataLagMs));

    const sections: Array<MarkdownText> = [
      mdText`**Metric Details**\n${FeedMarkdown.join(lines, "\n")}`,
    ];

    // A forecast matched on where the metric is headed: say where, and when.
    if (ctx.forecast?.state === "Forecast") {
      sections.push(
        mdText`\n\n${MonitorCriteriaEvaluator.formatForecastSection({
          forecast: ctx.forecast,
          unit: ctx.unit,
          unitHeuristicMetricName: unitHeuristicMetricName,
        })}`,
      );
    }

    const breachingSamples: Array<MetricBreachingSample> =
      ctx.breachingSamples && ctx.breachingSamples.length > 0
        ? ctx.breachingSamples
        : ctx.breachingSample
          ? [ctx.breachingSample]
          : [];

    if (breachingSamples.length > 0) {
      sections.push(
        mdText`\n\n${MonitorCriteriaEvaluator.formatBreachingSamplesSection({
          samples: breachingSamples,
          totalSamples: ctx.totalSamplesInWindow,
          windowAggregate: ctx.windowAggregate,
          unit: ctx.unit,
          unitHeuristicMetricName: unitHeuristicMetricName,
          components: ctx.components || [],
          seriesLabelKeys: [
            ...ctx.groupBy,
            ...Object.keys(ctx.seriesLabels || {}),
          ],
        })}`,
      );
    }

    const deepLink: string | null =
      MonitorCriteriaEvaluator.buildMetricExplorerDeepLink({
        monitor: input.monitor,
        ctx,
        monitorStep: input.monitorStep,
        metricResponse: input.metricResponse,
      });

    if (deepLink) {
      sections.push(mdText`\n\n[Open metric in dashboard](${deepLink})`);
    }

    /*
     * Sibling deep links: the same breach window (and, where derivable,
     * the monitor's service/attribute scope) carried over to the Logs and
     * Traces explorers, so the on-call engineer can pivot signals without
     * rebuilding the filter set by hand.
     */
    const logsLink: TelemetryExplorerDeepLink | null =
      MonitorCriteriaEvaluator.buildLogsExplorerDeepLink({
        monitor: input.monitor,
        ctx,
        monitorStep: input.monitorStep,
        metricResponse: input.metricResponse,
      });

    if (logsLink) {
      sections.push(
        mdText`\n\n[Open logs in dashboard](${logsLink.url})${MonitorCriteriaEvaluator.formatScopeHint(
          logsLink,
        )}`,
      );
    }

    const tracesLink: TelemetryExplorerDeepLink | null =
      MonitorCriteriaEvaluator.buildTracesExplorerDeepLink({
        monitor: input.monitor,
        ctx,
        monitorStep: input.monitorStep,
        metricResponse: input.metricResponse,
      });

    if (tracesLink) {
      sections.push(
        mdText`\n\n[Open traces in dashboard](${tracesLink.url})${MonitorCriteriaEvaluator.formatScopeHint(
          tracesLink,
        )}`,
      );
    }

    return FeedMarkdown.join(sections, "\n");
  }

  /**
   * Build the **Breaching Samples** markdown section — a numbered list of
   * the samples that breached, oldest first. Caps the list so a 30-minute
   * window at 1-second granularity doesn't dump thousands of lines onto
   * the root-cause page; the caller can always drill in via the metric
   * explorer link.
   *
   *     1. `2026-08-14T10:30:00.000Z` — **1.07 GB**
   *        - `a`: 537 MB
   *        - `b`: 1.5 sec
   *        - `k8s.pod.name`: `web-1`
   *
   * It used to be a table — Timestamp | Metric | Alias | Value, a column
   * per formula component and one per attribute key — which grew wider
   * with every attribute and read badly in the email card, in Slack and on
   * the dashboard (see RootCauseList). Its Metric and Alias columns
   * repeated the same two values on every row, the ones the Metric
   * Details list directly above already states, so the list leaves them
   * out; and a component or attribute a sample has no value for is left
   * out rather than printed as "-".
   *
   * Timestamps are emitted as inline code wrapping ISO 8601 strings so
   * the client-side markdown viewer can localize them to the viewer's
   * timezone (without losing the canonical instant).
   */
  /**
   * The attributes worth printing under a breaching sample.
   *
   * A grouped monitor's sample does not carry its group-by values at the
   * top level: the worker nests the datapoint's whole attribute map under
   * a single `attributes` key. Printed as-is that became
   * "`attributes`: `[object Object]`" under every sample — the one line
   * that should have said which host breached. The series' own label keys
   * are lifted out of it instead; the rest of the datapoint's attributes
   * (every resource attribute the exporter stamped) are not what the
   * reader is looking for here.
   */
  private static flattenSampleAttributes(input: {
    attributes: JSONObject;
    seriesLabelKeys: Set<string>;
  }): Record<string, unknown> {
    const flattened: Record<string, unknown> = {};

    /*
     * The first value of each key is kept, read from what was flattened
     * itself: a series may be grouped by an attribute named constructor or
     * toString, and a plain read of `flattened` found the method every
     * object inherits there, so the label was never printed - the one line
     * that says which series breached left its group-by value out. Written
     * as own keys, so a label named __proto__ is printed too.
     */
    for (const key of Object.keys(input.attributes)) {
      const value: unknown = input.attributes[key];

      if (value && typeof value === "object" && !Array.isArray(value)) {
        for (const nestedKey of Object.keys(value as JSONObject)) {
          const nestedValue: unknown = (value as JSONObject)[nestedKey];

          if (
            input.seriesLabelKeys.has(nestedKey) &&
            readOwnValue(flattened, nestedKey) === undefined &&
            nestedValue !== undefined &&
            nestedValue !== null &&
            typeof nestedValue !== "object"
          ) {
            writeOwnValue(flattened, nestedKey, nestedValue);
          }
        }
        continue;
      }

      if (readOwnValue(flattened, key) === undefined) {
        writeOwnValue(flattened, key, value);
      }
    }

    return flattened;
  }

  private static formatBreachingSamplesSection(input: {
    samples: Array<MetricBreachingSample>;
    totalSamples?: number | undefined;
    /*
     * What the criteria judged, when it judged the window as one value:
     * the section then leads with it, since no sample is what breached.
     */
    windowAggregate?: MetricWindowAggregate | undefined;
    unit: string | null;
    /**
     * The metric name to reason about, or undefined for a formula.
     * See MonitorCriteriaEvaluator.metricNameForUnitHeuristics.
     */
    unitHeuristicMetricName: string | undefined;
    components: Array<MetricComponent>;
    /*
     * The keys that identify the series (its group-by keys). A grouped
     * sample carries its datapoint's whole attribute map nested under
     * `attributes`; only these keys are lifted out of it.
     */
    seriesLabelKeys?: Array<string> | undefined;
  }): MarkdownText {
    const MAX_SAMPLES_SHOWN: number = 20;

    // Sort chronologically and de-duplicate any accidental repeats
    const sorted: Array<MetricBreachingSample> = [...input.samples].sort(
      (a: MetricBreachingSample, b: MetricBreachingSample) => {
        return (
          new Date(a.timestamp).getTime() - new Date(b.timestamp).getTime()
        );
      },
    );

    const displayedSamples: Array<MetricBreachingSample> = sorted.slice(
      0,
      MAX_SAMPLES_SHOWN,
    );

    /*
     * Collect attribute keys that appear on any displayed sample, so every
     * item lists the attributes it has in the same order.
     */
    const seriesLabelKeys: Set<string> = new Set<string>(
      input.seriesLabelKeys || [],
    );
    const sampleAttributes: Map<
      MetricBreachingSample,
      Record<string, unknown>
    > = new Map();
    const attrKeySet: Set<string> = new Set<string>();
    for (const s of displayedSamples) {
      const flattened: Record<string, unknown> =
        MonitorCriteriaEvaluator.flattenSampleAttributes({
          attributes: s.attributes || {},
          seriesLabelKeys: seriesLabelKeys,
        });
      sampleAttributes.set(s, flattened);
      for (const k of Object.keys(flattened)) {
        attrKeySet.add(k);
      }
    }
    const attrKeys: Array<string> = Array.from(attrKeySet);

    const items: Array<RootCauseListItem> = displayedSamples.map(
      (s: MetricBreachingSample): RootCauseListItem => {
        const details: Array<RootCauseListDetail> = [];

        /*
         * What each variable of a formula resolved to at the breach time —
         * e.g. "when c = a + b breached 100, a was 55, b was 46". Absent
         * for plain metric criteria.
         */
        for (const component of input.components) {
          const match: MetricComponentValue | undefined = (
            s.componentValues || []
          ).find((cv: MetricComponentValue) => {
            return cv.alias === component.alias;
          });

          if (!match || typeof match.value !== "number") {
            continue;
          }

          /*
           * Each component keeps its OWN unit. Component values are
           * indexed off the per-query series and never go through the
           * sample→threshold-unit conversion the sample's value does, so
           * they are in the component's legendUnit — which is why each
           * one names the unit it is in. Its configured unit is in the
           * Components list of the Metric Details above.
           */
          details.push({
            label: RootCauseList.code(component.alias),
            // A unit no catalog knows is labelled as the exporter wrote it: text.
            value: MetricValueFormatter.format({
              value: match.value,
              unit: component.unit,
              metricName: MonitorCriteriaEvaluator.metricNameForUnitHeuristics({
                metricName: component.name,
                isFormula: component.isFormula,
              }),
            }),
          });
        }

        /*
         * The attributes identify the series the sample came from. Keys
         * and values are telemetry, so both go in code spans:
         * RootCauseList.code keeps whatever they contain inside the span.
         */
        for (const k of attrKeys) {
          /*
           * This sample's own value: a key another sample has (constructor,
           * toString) is one this sample may lack.
           */
          const v: unknown = readOwnValue(sampleAttributes.get(s), k);

          if (v === undefined || v === null) {
            continue;
          }

          details.push({
            label: RootCauseList.code(k),
            value: RootCauseList.code(String(v)),
          });
        }

        return {
          title: RootCauseList.code(new Date(s.timestamp).toISOString()),
          value: mdText`**${MetricValueFormatter.format({
            value: s.value,
            unit: input.unit,
            metricName: input.unitHeuristicMetricName,
          })}**`,
          details: details,
        };
      },
    );

    const lines: Array<MarkdownText> = [
      mdText`**Breaching Samples**`,
      input.windowAggregate
        ? MonitorCriteriaEvaluator.formatWindowAggregateSummary({
            windowAggregate: input.windowAggregate,
            listedCount: sorted.length,
            unit: input.unit,
            unitHeuristicMetricName: input.unitHeuristicMetricName,
          })
        : mdText`${MonitorCriteriaEvaluator.formatBreachingSamplesSummary({
            breachingCount: sorted.length,
            totalSamples: input.totalSamples,
          })}`,
      FeedMarkdown.empty(),
      RootCauseList.render(items),
    ];

    if (sorted.length > displayedSamples.length) {
      /*
       * The blank line matters: without it the note is a lazy
       * continuation of the last item, not a paragraph of its own.
       */
      lines.push(
        FeedMarkdown.empty(),
        mdText`_Showing the first ${displayedSamples.length} of ${sorted.length} breaching samples._`,
      );
    }

    return FeedMarkdown.join(lines, "\n");
  }

  /*
   * The Breaching Samples summary of a criteria that judged the window as
   * one value: that value first - the number the criteria compared, in the
   * samples' own unit and format - then what the list under it is. A Sum's
   * list is the samples that added to the total; any other aggregate's is
   * the samples that crossed the threshold by themselves.
   *
   *   The sum of the 15 samples in the window was **8**. The samples that
   *   added to it:
   */
  private static formatWindowAggregateSummary(input: {
    windowAggregate: MetricWindowAggregate;
    listedCount: number;
    unit: string | null;
    unitHeuristicMetricName: string | undefined;
  }): MarkdownText {
    const sampleCount: number = input.windowAggregate.sampleCount;
    const value: string = MetricValueFormatter.format({
      value: input.windowAggregate.value,
      unit: input.unit,
      metricName: input.unitHeuristicMetricName,
    });
    const lead: MarkdownText = mdText`The ${input.windowAggregate.aggregation} of the ${String(sampleCount)} sample${sampleCount === 1 ? "" : "s"} in the window was **${value}**.`;

    if (input.windowAggregate.aggregation === "sum") {
      return mdText`${lead} The samples that added to it:`;
    }

    return mdText`${lead} ${String(input.listedCount)} of them breached the threshold on their own:`;
  }

  /*
   * The Forecast section of a forecast criteria's root cause: the trend
   * fitted to the window, where it puts the metric now and at the end of the
   * horizon, and when it crosses the threshold.
   *
   *   **Forecast**
   *   - Now, on its trend: **84.8%**
   *   - In 7 days: **93.2%**
   *   - Trend: rising 1.2% a day over the last 7 days, from 168 samples
   *   - Reaches 90%: in about 4 days
   */
  private static formatForecastSection(input: {
    forecast: MetricForecastDetails;
    unit: string | null;
    unitHeuristicMetricName: string | undefined;
  }): MarkdownText {
    const forecast: MetricForecastDetails = input.forecast;
    const format: (value: number) => string = (value: number): string => {
      return MetricValueFormatter.format({
        value: value,
        unit: input.unit,
        metricName: input.unitHeuristicMetricName,
      });
    };

    const horizonInHours: number = forecast.horizonInHours;
    const horizon: string =
      horizonInHours >= 24 && horizonInHours % 24 === 0
        ? `${horizonInHours / 24} ${horizonInHours === 24 ? "day" : "days"}`
        : `${horizonInHours} ${horizonInHours === 1 ? "hour" : "hours"}`;

    // Under a day ahead, the trend reads by the hour.
    const byHour: boolean = horizonInHours < 24;
    const rate: number = (forecast.slopePerDay ?? 0) / (byHour ? 24 : 1);
    const per: string = byHour ? "an hour" : "a day";
    const trend: string =
      rate > 0
        ? `rising ${format(rate)} ${per}`
        : rate < 0
          ? `falling ${format(-rate)} ${per}`
          : "flat";

    const lines: Array<MarkdownText> = [
      mdText`**Forecast**`,
      mdText`- Now, on its trend: **${format(forecast.currentValue ?? 0)}**`,
      mdText`- In ${horizon}: **${format(forecast.projectedValue ?? 0)}**`,
      mdText`- Trend: ${trend} over the last ${MetricWindowCoverage.describeDuration(forecast.windowMs)}, from ${String(forecast.sampleCount)} sample${forecast.sampleCount === 1 ? "" : "s"}`,
    ];

    const reachesInMs: number | null | undefined =
      forecast.reachesThresholdInMs;

    if (typeof reachesInMs === "number") {
      lines.push(
        reachesInMs > 0
          ? mdText`- Reaches ${format(forecast.threshold)}: in about ${MetricWindowCoverage.describeDuration(reachesInMs)}`
          : mdText`- Reaches ${format(forecast.threshold)}: already ${forecast.direction} it`,
      );
    }

    return FeedMarkdown.join(lines, "\n");
  }

  private static formatBreachingSamplesSummary(input: {
    breachingCount: number;
    totalSamples?: number | undefined;
  }): string {
    if (
      typeof input.totalSamples === "number" &&
      input.totalSamples > 0 &&
      input.totalSamples >= input.breachingCount
    ) {
      return `${input.breachingCount} of ${input.totalSamples} samples breached the threshold.`;
    }
    return `${input.breachingCount} sample${input.breachingCount === 1 ? "" : "s"} breached the threshold.`;
  }

  /*
   * What the monitor added to each query it read, lined up with the
   * queries it read (MetricTelemetrySnapshot.getQueryScopes): the host a
   * Host monitor reads, a Docker or Podman monitor's host, runtime and
   * container filters, an IoT monitor's fleet and device filters. Null
   * when the worker's response does not say what it read each query with.
   */
  private static getQueryReadScopes(
    metricResponse: MetricMonitorResponse | null | undefined,
  ): Array<Dictionary<unknown> | null> | null {
    return MetricTelemetrySnapshot.getQueryScopes({
      queryConfigs: metricResponse?.metricViewConfig?.queryConfigs,
      queryAttributes: metricResponse?.queryAttributes,
    });
  }

  /*
   * The query a criteria compared, among the ones the worker read: the one
   * its alias names, else the first, as MetricMonitorCriteria falls back
   * to it. -1 for a formula, which compared every query.
   */
  private static getComparedQueryIndex(input: {
    ctx: MetricCriteriaContext;
    queryConfigs: Array<MetricQueryConfigData>;
  }): number {
    if (input.ctx.isFormula) {
      return -1;
    }

    const index: number = input.queryConfigs.findIndex(
      (queryConfig: MetricQueryConfigData): boolean => {
        return queryConfig?.metricAliasData?.metricVariable === input.ctx.alias;
      },
    );

    return index >= 0 ? index : 0;
  }

  /*
   * What the worker read the compared query with - every query's, for a
   * formula - as it says (MetricMonitorResponse.queryAttributes): its own
   * filters and the ones the monitor added. Empty when it does not say.
   */
  private static getComparedQueryReads(input: {
    ctx: MetricCriteriaContext;
    metricResponse: MetricMonitorResponse | null | undefined;
  }): Array<Dictionary<unknown> | undefined> {
    const queryConfigs: Array<MetricQueryConfigData> | undefined =
      input.metricResponse?.metricViewConfig?.queryConfigs;
    const reads: Array<Dictionary<unknown> | undefined> | undefined =
      input.metricResponse?.queryAttributes;

    if (
      !Array.isArray(queryConfigs) ||
      !Array.isArray(reads) ||
      reads.length !== queryConfigs.length
    ) {
      return [];
    }

    const index: number = MonitorCriteriaEvaluator.getComparedQueryIndex({
      ctx: input.ctx,
      queryConfigs: queryConfigs,
    });

    return index >= 0 ? [reads[index]] : [...reads];
  }

  private static buildMetricExplorerDeepLink(input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }): string | null {
    const projectId: string | undefined = input.monitor.projectId?.toString();

    if (!projectId) {
      return null;
    }

    /*
     * A Metrics monitor written in PromQL compares its expression, which its
     * context names as the metric (getPromQLViewConfig): opened as a metric,
     * the explorer charted nothing. The expression opens on the PromQL page,
     * which reads it from `query`.
     */
    const metricMonitor: MonitorStepMetricMonitor | undefined =
      input.monitorStep?.data?.metricMonitor;

    if (MonitorStepMetricMonitorUtil.isPromQL(metricMonitor)) {
      const expression: string =
        MonitorStepMetricMonitorUtil.getPromQLQuery(metricMonitor);

      if (!expression) {
        return null;
      }

      const promQLParams: URLSearchParams = new URLSearchParams();
      promQLParams.set("query", expression);

      return `${DashboardClientUrl.toString()}/${projectId}/metrics/promql?${promQLParams.toString()}`;
    }

    /*
     * The query as the worker read it (#10451): its own filters, and what
     * the monitor narrowed it to beside them - the host of a Host monitor,
     * a Docker or Podman monitor's host and container filters, an IoT
     * monitor's fleet. Linked with its own filters alone, a Host monitor's
     * metric was charted for every host in the project.
     */
    const readScopes: Array<Dictionary<unknown> | null> | null =
      MonitorCriteriaEvaluator.getQueryReadScopes(input.metricResponse);

    const comparedReadScope: Dictionary<unknown> =
      (readScopes &&
        readScopes[
          MonitorCriteriaEvaluator.getComparedQueryIndex({
            ctx: input.ctx,
            queryConfigs:
              input.metricResponse?.metricViewConfig?.queryConfigs || [],
          })
        ]) ||
      {};

    // And for the services a Metrics monitor reads every query for (#6266).
    const serviceIds: Array<string> = MetricQueryServices.normalize(
      input.metricResponse?.queryServiceIds,
    );

    /*
     * The explorer URL schema (metricQueries/startTime/endTime params)
     * is owned by MetricExplorerUrl — the same module the explorer uses
     * for its own URL round-trip — so this deep link can never drift
     * from what the explorer parses.
     */
    let queryConfigs: Array<MetricQueryConfigData> = [
      MetricQueryServices.withServiceIds(
        {
          metricQueryData: {
            filterData: {
              metricName: input.ctx.metricName,
              attributes: MetricExplorerUrl.sanitizeAttributes({
                ...(input.ctx.filterAttributes || {}),
                ...comparedReadScope,
              }),
              ...(input.ctx.aggregationType
                ? { aggegationType: input.ctx.aggregationType }
                : {}),
            },
          },
        },
        serviceIds,
      ),
    ];
    let formulaConfigs: Array<MetricFormulaConfigData> = [];

    /*
     * A formula's metricName is its EXPRESSION, not a metric the explorer
     * can chart — linking it as one opened an empty chart. Open the
     * step's own queries and formulas instead, which is what the formula
     * was computed from. With no step config to rebuild it from, no link
     * beats a dead one.
     */
    if (input.ctx.isFormula) {
      const metricViewConfig: MetricsViewConfig | undefined =
        MonitorStep.getMetricsViewConfig(input.monitorStep);

      if (
        !metricViewConfig ||
        !(metricViewConfig.formulaConfigs || []).some(
          (formula: MetricFormulaConfigData) => {
            return formula.metricAliasData?.metricVariable === input.ctx.alias;
          },
        )
      ) {
        return null;
      }

      queryConfigs = metricViewConfig.queryConfigs || [];
      formulaConfigs = metricViewConfig.formulaConfigs || [];

      // Each query as the worker read it, as above.
      if (readScopes && readScopes.length === queryConfigs.length) {
        queryConfigs = MetricTelemetrySnapshot.applyScopes({
          queryConfigs: queryConfigs,
          scopes: readScopes,
        });
      }

      queryConfigs = MetricTelemetrySnapshot.applyServices({
        queryConfigs: queryConfigs,
        serviceIds: serviceIds,
      });
    }

    const breachWindow: { startTime: Date; endTime: Date } =
      MonitorCriteriaEvaluator.getMetricBreachExplorerWindow(input.ctx);

    const urlParams: Dictionary<string> =
      MetricExplorerUrl.buildQueryParamsFromMetricViewData({
        queryConfigs: queryConfigs,
        formulaConfigs: formulaConfigs,
        startAndEndDate: new InBetween(
          breachWindow.startTime,
          breachWindow.endTime,
        ),
      });

    const params: URLSearchParams = new URLSearchParams();

    for (const paramName in urlParams) {
      params.set(paramName, urlParams[paramName] as string);
    }

    /*
     * The route that actually reads these URL params is the metric
     * explorer at /metrics/view — the /metrics index is the metric list.
     */
    return `${DashboardClientUrl.toString()}/${projectId}/metrics/view?${params.toString()}`;
  }

  // Time window: breach moment +- 15 minutes (or fall back to last hour).
  private static getMetricBreachExplorerWindow(ctx: MetricCriteriaContext): {
    startTime: Date;
    endTime: Date;
  } {
    const now: Date = OneUptimeDate.getCurrentDate();
    const breachTime: Date | undefined = ctx.breachingSample?.timestamp;
    const startTime: Date = breachTime
      ? OneUptimeDate.addRemoveMinutes(breachTime, -30)
      : OneUptimeDate.addRemoveHours(now, -1);
    const endTime: Date = breachTime
      ? OneUptimeDate.addRemoveMinutes(breachTime, 15)
      : now;

    return { startTime, endTime };
  }

  /*
   * A Host, Docker, Podman or IoT Device monitor's logs or traces: its
   * resource's, as its own Logs and Traces pages read them, from what the
   * check read (MonitorResourceSignalScope, #10451). Null for any other
   * monitor, whose links carry the metric's own attributes.
   */
  private static getResourceSignalScope(input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
    signal: ResourceSignal;
  }): ResourceSignalScope | null {
    return MonitorResourceSignalScope.getScope({
      monitorType: input.monitor.monitorType,
      monitorStep: input.monitorStep,
      signal: input.signal,
      queryAttributes: input.ctx.filterAttributes,
      seriesLabels: input.ctx.seriesLabels,
      readAttributes: MonitorCriteriaEvaluator.getComparedQueryReads({
        ctx: input.ctx,
        metricResponse: input.metricResponse,
      }),
    });
  }

  /*
   * A Metrics monitor written in PromQL: the breaching series' labels read
   * back to the attributes they came from (#10559). Its labels are PromQL's
   * names for them - `resource_host_name` for the resource's
   * `resource.host.name`, `job` made from its service - and a link that
   * asked logs and spans for the labels found none. The worker says, for
   * each series it judged, which attributes its labels came from
   * (MetricSeriesResult.labelAttributes, PromQLLabelOrigins); a label it
   * read back to no one attribute - one the expression made, `le`,
   * `quantile`, the metric's name - is left out, and so is every label of a
   * series it did not say that for. Null for any other step.
   */
  private static getPromQLSeriesScope(input: {
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }): SeriesLabelAttributes | null {
    if (
      !MonitorStepMetricMonitorUtil.isPromQL(
        input.monitorStep?.data?.metricMonitor,
      )
    ) {
      return null;
    }

    const fingerprint: string | undefined = input.ctx.seriesFingerprint;

    const series: MetricSeriesResult | undefined = fingerprint
      ? (input.metricResponse?.seriesBreakdown || []).find(
          (candidate: MetricSeriesResult): boolean => {
            return candidate?.fingerprint === fingerprint;
          },
        )
      : undefined;

    const known: SeriesLabelAttributes | null =
      MonitorCriteriaEvaluator.readSeriesLabelAttributes(
        series?.labelAttributes,
      );

    if (known) {
      return known;
    }

    // Not read back: no label of the series is an attribute's key.
    return {
      attributes: {},
      notCarried: Object.keys(input.ctx.seriesLabels || {})
        .filter((label: string): boolean => {
          const value: unknown = readOwnValue(input.ctx.seriesLabels, label);
          return value !== null && value !== undefined && value !== "";
        })
        .sort(),
    };
  }

  // A series' label attributes as the worker writes them, or null for anything else.
  private static readSeriesLabelAttributes(
    value: unknown,
  ): SeriesLabelAttributes | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const attributes: unknown = (value as SeriesLabelAttributes).attributes;
    const notCarried: unknown = (value as SeriesLabelAttributes).notCarried;

    if (
      !attributes ||
      typeof attributes !== "object" ||
      Array.isArray(attributes) ||
      !Array.isArray(notCarried)
    ) {
      return null;
    }

    const read: Dictionary<string> = {};

    for (const key of Object.keys(attributes)) {
      const attributeValue: unknown = readOwnValue(
        attributes as Dictionary<unknown>,
        key,
      );

      if (typeof attributeValue === "string" && attributeValue.length > 0) {
        writeOwnValue(read, key, attributeValue);
      }
    }

    return {
      attributes: read,
      notCarried: notCarried.filter((label: unknown): label is string => {
        return typeof label === "string" && label.length > 0;
      }),
    };
  }

  /*
   * The slice of telemetry a metric breach describes, in cross-signal
   * terms: the breach window, the criteria's metric attribute filters
   * (overlaid with the per-series labels when per-series alerting
   * identified a specific series), and the monitor step's telemetry
   * service scope when one is configured. A resource monitor's is its
   * resource instead (resourceScope): a host metric's own attributes - a
   * service's `name`, a CPU's `state` - are on no log line or span. A
   * PromQL series' is the attributes its labels came from (promQLScope).
   */
  private static buildMetricBreachTelemetryScope(input: {
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    resourceScope?: ResourceSignalScope | null | undefined;
    promQLScope?: SeriesLabelAttributes | null | undefined;
  }): TelemetryCrossSignalScope {
    const breachWindow: { startTime: Date; endTime: Date } =
      MonitorCriteriaEvaluator.getMetricBreachExplorerWindow(input.ctx);

    const attributes: Dictionary<string> = {};

    const attributeSources: Array<JSONObject> = input.resourceScope
      ? [input.resourceScope.attributes]
      : input.promQLScope
        ? [input.promQLScope.attributes]
        : [input.ctx.filterAttributes || {}, input.ctx.seriesLabels || {}];

    for (const source of attributeSources) {
      for (const key of Object.keys(source)) {
        const value: unknown = source[key];

        if (
          typeof value === "string" ||
          typeof value === "number" ||
          typeof value === "boolean"
        ) {
          // As an own key: a series label may be named __proto__.
          writeOwnValue(attributes, key, String(value));
        }
      }
    }

    const serviceIds: Array<string> = (
      input.monitorStep?.data?.metricMonitor?.telemetryServiceIds || []
    ).map((serviceId: ObjectID): string => {
      return serviceId.toString();
    });

    return {
      ...(serviceIds.length > 0 ? { serviceIds } : {}),
      ...(Object.keys(attributes).length > 0 ? { attributes } : {}),
      startTime: breachWindow.startTime,
      endTime: breachWindow.endTime,
    };
  }

  private static buildLogsExplorerDeepLink(input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }): TelemetryExplorerDeepLink | null {
    const projectId: string | undefined = input.monitor.projectId?.toString();

    if (!projectId) {
      return null;
    }

    const resourceScope: ResourceSignalScope | null =
      MonitorCriteriaEvaluator.getResourceSignalScope({
        ...input,
        signal: ResourceSignal.Logs,
      });

    const promQLScope: SeriesLabelAttributes | null =
      MonitorCriteriaEvaluator.getPromQLSeriesScope(input);

    const scope: TelemetryCrossSignalScope =
      MonitorCriteriaEvaluator.buildMetricBreachTelemetryScope({
        ctx: input.ctx,
        monitorStep: input.monitorStep,
        resourceScope: resourceScope,
        promQLScope: promQLScope,
      });

    /*
     * The URL schema is owned by CrossSignalScope — the same grammar the
     * logs explorer parses — so this link cannot drift from what the
     * explorer restores.
     */
    const queryParams: CrossSignalQueryParams =
      toLogsExplorerQueryParams(scope);

    const params: URLSearchParams = new URLSearchParams();

    for (const paramName in queryParams.params) {
      params.set(paramName, queryParams.params[paramName] as string);
    }

    return {
      url: `${DashboardClientUrl.toString()}/${projectId}/logs?${params.toString()}`,
      /*
       * And the container or device the logs cannot be narrowed to, or the
       * PromQL series' labels no attribute is behind.
       */
      dropped: [
        ...queryParams.dropped,
        ...(resourceScope?.notCarried || []),
        ...(promQLScope?.notCarried || []),
      ],
      ...(promQLScope
        ? { scopedBy: copyOwnValues<string>(scope.attributes) }
        : {}),
    };
  }

  private static buildTracesExplorerDeepLink(input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }): TelemetryExplorerDeepLink | null {
    const projectId: string | undefined = input.monitor.projectId?.toString();

    if (!projectId) {
      return null;
    }

    const resourceScope: ResourceSignalScope | null =
      MonitorCriteriaEvaluator.getResourceSignalScope({
        ...input,
        signal: ResourceSignal.Traces,
      });

    const promQLScope: SeriesLabelAttributes | null =
      MonitorCriteriaEvaluator.getPromQLSeriesScope(input);

    const scope: TelemetryCrossSignalScope =
      MonitorCriteriaEvaluator.buildMetricBreachTelemetryScope({
        ctx: input.ctx,
        monitorStep: input.monitorStep,
        resourceScope: resourceScope,
        promQLScope: promQLScope,
      });

    /*
     * Each attribute an `@key:value` token: the traces search reads one as
     * the attribute, so a series' `name` attribute never filters the span's
     * own name, which is `name:` with no `@`.
     */
    const queryParams: CrossSignalQueryParams =
      toTracesExplorerQueryParams(scope);

    const params: URLSearchParams = new URLSearchParams();

    for (const paramName in queryParams.params) {
      params.set(paramName, queryParams.params[paramName] as string);
    }

    return {
      url: `${DashboardClientUrl.toString()}/${projectId}/traces?${params.toString()}`,
      /*
       * And the container or device the spans cannot be narrowed to, or the
       * PromQL series' labels no attribute is behind.
       */
      dropped: [
        ...queryParams.dropped,
        ...(resourceScope?.notCarried || []),
        ...(promQLScope?.notCarried || []),
      ],
      ...(promQLScope
        ? { scopedBy: copyOwnValues<string>(scope.attributes) }
        : {}),
    };
  }

  /**
   * The metric name to hand a unit heuristic, or undefined when there
   * isn't one.
   *
   * `MetricCriteriaContext.metricName` and `MetricComponent.name` are the
   * FORMULA EXPRESSION when the criteria (or the component) targets a
   * formula — MetricMonitorCriteria.buildContext falls back to
   * `metricFormula`. The only thing a name is used for downstream is
   * ValueFormatter.isFractionMetric, which asks whether the name ends in
   * `.utilization` / `_ratio` / `_percent` and multiplies a "1"-unit value
   * by 100 when it does. A formula written as `a / b_ratio` ends in
   * `_ratio` and would silently be reported at 100× its real value, so a
   * formula gets no name at all.
   */
  private static metricNameForUnitHeuristics(input: {
    metricName: string | undefined;
    isFormula: boolean | undefined;
  }): string | undefined {
    return input.isFormula ? undefined : input.metricName;
  }

  private static formatScopeDroppedHint(dropped: Array<string>): MarkdownText {
    if (dropped.length === 0) {
      return FeedMarkdown.empty();
    }

    return mdText` _(scope partially carried — not applied: ${FeedMarkdown.join(dropped, ", ")})_`;
  }

  /*
   * What a link says after it: what it could not carry, and - for a link
   * that says what it filters by, a PromQL series' (#10559) - the
   * attributes it filters by too, since the series is shown by labels
   * named otherwise: "(scoped by `resource.host.name` = `web-01`; not
   * applied: `le`)".
   */
  private static formatScopeHint(
    link: TelemetryExplorerDeepLink,
  ): MarkdownText {
    if (!link.scopedBy) {
      return MonitorCriteriaEvaluator.formatScopeDroppedHint(link.dropped);
    }

    const scopedBy: Dictionary<string> = link.scopedBy;

    const filters: Array<MarkdownText> = Object.keys(scopedBy).map(
      (key: string): MarkdownText => {
        return mdText`${RootCauseList.code(key)} = ${RootCauseList.code(readOwnValue(scopedBy, key))}`;
      },
    );

    const dropped: Array<MarkdownText> = Array.from(
      new Set<string>(link.dropped),
    ).map((name: string): MarkdownText => {
      return RootCauseList.code(name);
    });

    if (filters.length === 0) {
      return dropped.length === 0
        ? FeedMarkdown.empty()
        : mdText` _(scope partially carried — not applied: ${FeedMarkdown.join(dropped, ", ")})_`;
    }

    const scoped: MarkdownText = mdText`scoped by ${FeedMarkdown.join(filters, ", ")}`;

    return dropped.length === 0
      ? mdText` _(${scoped})_`
      : mdText` _(${scoped}; not applied: ${FeedMarkdown.join(dropped, ", ")})_`;
  }

  /**
   * The unit for a value in a per-platform "Affected Resources" list built
   * from the worker's raw datapoint scan.
   *
   * These rows are NOT the same numbers as the criteria's breaching
   * samples: the worker collects them with a raw `MetricService.findBy`
   * scan and never runs them through MetricResultUnitConverter, so they
   * are in the metric's NATIVE unit while the criteria threshold was
   * compared in the user's chosen display unit. Labelling them with the
   * query's legendUnit would therefore attach a confidently wrong unit to
   * a correct number.
   *
   * The catalog is the first source precisely because it also declares
   * the native unit. It is the same lookup, on the same metric name, that
   * the worker already ran to resolve `metricFriendlyName`, so the unit
   * shown here can never disagree with the metric name shown beside it.
   * The unit the worker recorded on the breakdown — the one the exporter
   * declared — covers every metric the catalog does not know, which is
   * how k8s.node.allocatable_memory reads "258 GB" instead of the bare
   * "257760964608" it used to.
   */
  private static getPlatformMetricUnit(input: {
    platform: PlatformName;
    metricName: string;
    metricUnit?: string | undefined;
    // The query's filters; only the storage array catalog reads them.
    attributes?: Record<string, unknown> | undefined;
  }): string | undefined {
    /*
     * The vcenter receiver's utilization metrics are already 0–100
     * percentages (unit "%"), never [0, 1] ratios — the catalog says "%"
     * and the formatter renders it as-is, so 92.5 reads "92.50%" and
     * never "9250.00%".
     */
    return (
      PlatformMetricUnitUtil.getCatalogUnit({
        platform: input.platform,
        metricName: input.metricName,
        attributes: input.attributes,
      }) ||
      input.metricUnit ||
      undefined
    );
  }

  /**
   * Render the value of one resource from the worker's raw scan, in the
   * unit getPlatformMetricUnit resolves. Unemphasised: the list bolds it
   * (it is the one number on the line a reader scans for), a sentence
   * may not. Plain text, placed as text wherever it goes: a unit the
   * catalog does not know is labelled as the exporter wrote it.
   */
  private static formatPlatformMetricValue(input: {
    platform: PlatformName;
    metricName: string;
    value: number;
    metricUnit?: string | undefined;
    attributes?: Record<string, unknown> | undefined;
  }): string {
    return MetricValueFormatter.format({
      value: input.value,
      unit: MonitorCriteriaEvaluator.getPlatformMetricUnit({
        platform: input.platform,
        metricName: input.metricName,
        metricUnit: input.metricUnit,
        attributes: input.attributes,
      }),
      metricName: input.metricName,
    });
  }

  /**
   * The catalog's human name for a platform metric, or undefined when the
   * catalog does not know it.
   */
  private static getPlatformMetricFriendlyName(input: {
    platform: PlatformName;
    metricName: string;
    // The query's filters; only the storage array catalog reads them.
    attributes?: Record<string, unknown> | undefined;
  }): string | undefined {
    switch (input.platform) {
      case "kubernetes":
        return getKubernetesMetricByMetricName(input.metricName)?.friendlyName;
      case "proxmox":
        return getProxmoxMetricByMetricName(input.metricName)?.friendlyName;
      case "openstack":
        return getOpenStackMetricByMetricName(input.metricName)?.friendlyName;
      case "vmware":
        return getVMwareMetricByMetricName(input.metricName)?.friendlyName;
      case "dockerSwarm":
        return getDockerSwarmMetricByMetricName(input.metricName)?.friendlyName;
      case "ceph":
        return getCephMetricByMetricName(input.metricName)?.friendlyName;
      case "storageArray":
        return getStorageArrayMetric(input.metricName, input.attributes)
          ?.friendlyName;
      case "xcpNg":
        return getXcpNgMetricByMetricName(input.metricName)?.friendlyName;
      default:
        return undefined;
    }
  }

  /**
   * "Node Memory Usage (`k8s.node.memory.usage`)", or just the code-quoted
   * name when there is no friendlier one. The old line always printed
   * both, which is how the email came to read
   * "k8s.node.allocatable_memory (`k8s.node.allocatable_memory`)".
   */
  private static describePlatformMetricName(input: {
    metricName: string;
    friendlyName?: string | undefined;
  }): MarkdownText {
    const friendlyName: string = (input.friendlyName || "").trim();

    if (!friendlyName || friendlyName === input.metricName) {
      return RootCauseList.code(input.metricName);
    }

    return mdText`${friendlyName} (${RootCauseList.code(input.metricName)})`;
  }

  /**
   * What the matched criteria actually measured: the query or formula its
   * metric-value filter points at, resolved the same way
   * MetricMonitorCriteria resolves it (alias match, falling back to the
   * first query when the alias names nothing).
   *
   * Returns null when the criteria has no metric-value filter — the
   * platform context then falls back to describing the breakdown, as it
   * always has.
   */
  private static resolveCriteriaMetricTarget(input: {
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    monitorStep: MonitorStep;
    metricResponse: MetricMonitorResponse;
  }): CriteriaMetricTarget | null {
    /*
     * The step's own config, exactly as MetricMonitorCriteria reads it,
     * so the target named here is the one the criteria was evaluated on.
     */
    const stepConfig: MetricsViewConfig | undefined =
      MonitorStep.getMetricsViewConfig(input.monitorStep);
    const metricViewConfig: MetricsViewConfig | undefined =
      stepConfig && stepConfig.queryConfigs?.length > 0
        ? stepConfig
        : input.metricResponse.metricViewConfig || stepConfig;

    const metricFilters: Array<CriteriaFilter> = (
      input.criteriaInstance?.data?.filters || []
    ).filter((f: CriteriaFilter) => {
      return f.checkOn === CheckOn.MetricValue;
    });

    if (metricFilters.length === 0) {
      return null;
    }

    /*
     * The filter that actually fired, when the criteria has several. An
     * "Any" criteria (ceph-pg-damaged: PG_DAMAGED > 0 OR OSD_SCRUB_ERRORS
     * > 0) is described — and its list taken from — whichever of them
     * breached. Following the first filter instead found no scan for an
     * inactive PG_DAMAGED check and dropped the list the scrub errors had.
     * The evaluation leaves each filter's context on it; one with
     * breaching samples is one that fired.
     */
    const firedFilter: CriteriaFilter | undefined = metricFilters.find(
      (f: CriteriaFilter) => {
        const context: MetricCriteriaContext | undefined =
          f.metricCriteriaContext;

        return Boolean(
          (context?.breachingSamples && context.breachingSamples.length > 0) ||
            context?.breachingSample,
        );
      },
    );

    const filter: CriteriaFilter =
      firedFilter ||
      metricFilters.find((f: CriteriaFilter) => {
        return Boolean(f.metricMonitorOptions?.metricAlias);
      }) ||
      metricFilters[0]!;

    const thresholdUnit: string | undefined =
      filter.metricMonitorOptions?.thresholdUnit || undefined;

    const dataLagMs: number | undefined =
      filter.metricCriteriaContext?.dataLagMs;

    const alias: string = filter.metricMonitorOptions?.metricAlias || "";
    const queryConfigs: Array<MetricQueryConfigData> =
      metricViewConfig?.queryConfigs || [];
    const formulaConfigs: Array<MetricFormulaConfigData> =
      metricViewConfig?.formulaConfigs || [];

    const aliasOf: (config: {
      metricAliasData?: MetricAliasData | undefined;
    }) => string = (config: {
      metricAliasData?: MetricAliasData | undefined;
    }): string => {
      return config.metricAliasData?.metricVariable || "";
    };

    const query: MetricQueryConfigData | undefined = alias
      ? queryConfigs.find((q: MetricQueryConfigData) => {
          return aliasOf(q) === alias;
        })
      : undefined;

    const formula: MetricFormulaConfigData | undefined =
      !query && alias
        ? formulaConfigs.find((f: MetricFormulaConfigData) => {
            return aliasOf(f) === alias;
          })
        : undefined;

    if (formula) {
      const expression: string = formula.metricFormulaData?.metricFormula || "";

      const components: Array<CriteriaMetricTargetComponent> =
        MetricFormulaEvaluator.getReferencedVariables(expression).map(
          (variable: string): CriteriaMetricTargetComponent => {
            const componentQuery: MetricQueryConfigData | undefined =
              queryConfigs.find((q: MetricQueryConfigData) => {
                return aliasOf(q).toLowerCase() === variable.toLowerCase();
              });

            return {
              alias: componentQuery ? aliasOf(componentQuery) : variable,
              metricName:
                (componentQuery?.metricQueryData?.filterData?.metricName as
                  | string
                  | undefined) || undefined,
              metricAttributes:
                MonitorCriteriaEvaluator.getQueryAttributes(componentQuery),
            };
          },
        );

      return {
        alias: alias,
        isFormula: true,
        comparisonUnit:
          thresholdUnit || formula.metricAliasData?.legendUnit || undefined,
        metricName: undefined,
        displayName: MetricMonitorCriteria.getAliasDisplayName({
          aliasData: formula.metricAliasData,
          metricAlias: alias,
        }),
        formulaExpression: expression || undefined,
        components: components,
        dataLagMs: dataLagMs,
      };
    }

    const matchedQuery: MetricQueryConfigData | undefined =
      query || queryConfigs[0];

    if (!matchedQuery) {
      return null;
    }

    return {
      alias: aliasOf(matchedQuery) || alias,
      isFormula: false,
      comparisonUnit:
        thresholdUnit || matchedQuery.metricAliasData?.legendUnit || undefined,
      metricName:
        (matchedQuery.metricQueryData?.filterData?.metricName as
          | string
          | undefined) || undefined,
      metricAttributes:
        MonitorCriteriaEvaluator.getQueryAttributes(matchedQuery),
      displayName: MetricMonitorCriteria.getAliasDisplayName({
        aliasData: matchedQuery.metricAliasData,
        metricAlias: aliasOf(matchedQuery) || alias,
      }),
      formulaExpression: undefined,
      components: [],
      dataLagMs: dataLagMs,
    };
  }

  /*
   * A query's attribute filters as a plain record, or undefined. Step JSON
   * is not schema-checked, so anything else is ignored rather than read.
   */
  private static getQueryAttributes(
    query: MetricQueryConfigData | undefined,
  ): Record<string, unknown> | undefined {
    const attributes: unknown = query?.metricQueryData?.filterData?.attributes;

    if (!attributes || typeof attributes !== "object") {
      return undefined;
    }

    return attributes as Record<string, unknown>;
  }

  /**
   * The metric the platform's root-cause analysis should reason about. For
   * a plain query that is the query's metric. A formula has no metric name
   * of its own, so it is analysed as its first query component — the
   * numerator of every ratio template (k8s.node.memory.usage for
   * "used ÷ allocatable"), which is what the analysis branches key on.
   */
  private static getAnalysisMetricName(
    target: CriteriaMetricTarget | null,
  ): string | undefined {
    if (!target) {
      return undefined;
    }

    if (!target.isFormula) {
      return target.metricName;
    }

    return target.components.find(
      (component: CriteriaMetricTargetComponent) => {
        return Boolean(component.metricName);
      },
    )?.metricName;
  }

  /**
   * The "- Metric:" lines of a platform's details block.
   *
   * They name what the criteria compared. A formula is named by its
   * legend and spelled out with the metric behind each variable, because
   * "Node Memory Utilization (%)" is what the threshold was about and the
   * two metrics are what an engineer greps for. With no criteria to go on,
   * the breakdown's own metric is named, as before.
   */
  private static describeCriteriaMetric(input: {
    platform: PlatformName;
    target: CriteriaMetricTarget | null;
    breakdown?: { metricName: string; metricFriendlyName: string } | undefined;
    fallbackMetricName?: string | undefined;
  }): Array<MarkdownText> {
    const target: CriteriaMetricTarget | null = input.target;

    const describeMetric: (
      metricName: string,
      attributes?: Record<string, unknown> | undefined,
    ) => MarkdownText = (
      metricName: string,
      attributes?: Record<string, unknown> | undefined,
    ): MarkdownText => {
      const breakdownFriendlyName: string | undefined =
        input.breakdown?.metricName === metricName
          ? input.breakdown.metricFriendlyName
          : undefined;

      return MonitorCriteriaEvaluator.describePlatformMetricName({
        metricName: metricName,
        friendlyName:
          breakdownFriendlyName ||
          MonitorCriteriaEvaluator.getPlatformMetricFriendlyName({
            platform: input.platform,
            metricName: metricName,
            attributes: attributes,
          }),
      });
    };

    if (target?.isFormula) {
      const lines: Array<MarkdownText> = [
        mdText`- Metric: ${target.displayName ? target.displayName : RootCauseList.code(target.alias)}`,
      ];

      if (target.formulaExpression) {
        lines.push(
          mdText`- Formula: ${RootCauseList.code(target.formulaExpression)}`,
        );
      }

      for (const component of target.components) {
        if (component.metricName) {
          lines.push(
            mdText`  - ${RootCauseList.code(component.alias)} = ${describeMetric(
              component.metricName,
              component.metricAttributes,
            )}`,
          );
        }
      }

      return lines;
    }

    if (target?.metricName) {
      return [
        mdText`- Metric: ${describeMetric(target.metricName, target.metricAttributes)}`,
      ];
    }

    if (input.breakdown) {
      return [
        mdText`- Metric: ${MonitorCriteriaEvaluator.describePlatformMetricName({
          metricName: input.breakdown.metricName,
          friendlyName: input.breakdown.metricFriendlyName,
        })}`,
      ];
    }

    if (input.fallbackMetricName) {
      return [
        mdText`- Metric: ${RootCauseList.code(input.fallbackMetricName)}`,
      ];
    }

    return [];
  }

  /**
   * Pick the raw-scan breakdown that measured what the criteria compared.
   *
   * The worker returns one breakdown per query, tagged with the query's
   * alias. Only the one scanned for the criteria's own query may be shown:
   * a sibling query's scan is a different quantity (allocatable bytes
   * under a utilization threshold), and a formula has no raw scan at all
   * — its per-resource values only exist per series.
   *
   * A breakdown built before the tag existed is trusted the way it always
   * was, unless the criteria targets a formula.
   */
  private static selectPlatformBreakdown<
    B extends PlatformResourceBreakdownSource & { metricName: string },
  >(input: {
    breakdowns?: Array<B> | undefined;
    legacyBreakdown?: B | undefined;
    target: CriteriaMetricTarget | null;
  }): B | undefined {
    const candidates: Array<B> =
      input.breakdowns && input.breakdowns.length > 0
        ? input.breakdowns
        : input.legacyBreakdown
          ? [input.legacyBreakdown]
          : [];

    if (candidates.length === 0) {
      return undefined;
    }

    const target: CriteriaMetricTarget | null = input.target;

    if (!target) {
      return candidates.length === 1 ? candidates[0] : undefined;
    }

    if (target.isFormula) {
      return undefined;
    }

    const byAlias: B | undefined = candidates.find((b: B) => {
      return (
        Boolean(b.metricAlias) &&
        b.metricAlias!.toLowerCase() === target.alias.toLowerCase()
      );
    });

    if (byAlias) {
      return byAlias;
    }

    return candidates.find((b: B) => {
      return !b.metricAlias;
    });
  }

  /**
   * The "Affected Resources" rows of a GROUPED platform monitor: one per
   * series that satisfied the matched criteria.
   *
   * This is the list the criteria actually produced. Each row is valued
   * with what the criteria judged for its series, in the same display
   * unit — and formatted by the same formatter — as the "Filter Conditions
   * Met" sentence above it: its worst breaching sample, so the node the
   * sentence says "ranged from 86.26% to 88.82%" is listed at 88.82%, not
   * at its 257760964608 bytes of allocatable memory; or, for a criteria
   * that judged the window as one value, that value, so a container whose
   * restarts summed to 4 over the window is listed at 4, not at the 1 of
   * its worst minute. Series that did not breach are not listed at all.
   *
   * The resource is named from the series' group-by labels, the same
   * attribute keys the worker's raw scan reads, then given whatever
   * context those labels imply but do not carry (a pod's node and
   * workload) from one of the series' own datapoints.
   */
  private static buildSeriesAffectedRows<I>(input: {
    perSeriesMatches: Array<PerSeriesCriteriaMatch>;
    worstIsLowest: boolean;
    toIdentity: (attributes: JSONObject) => I;
    withContext: (series: I, context: I) => I;
    seriesContextAttributes: (fingerprint: string) => Array<JSONObject>;
    targetAlias?: string | undefined;
    namesObject: (identity: I) => boolean;
  }): Array<PlatformAffectedRow<I>> {
    const targetAlias: string = (input.targetAlias || "").toLowerCase();

    const rows: Array<PlatformAffectedRow<I>> = input.perSeriesMatches.map(
      (match: PerSeriesCriteriaMatch): PlatformAffectedRow<I> => {
        /*
         * Value the row with the filter the list is about. Under an "Any"
         * criteria a series may have matched on another filter only; its
         * value is then a different metric in a different unit, so it is
         * shown with that metric named and never ranked against the rest.
         */
        const matchedContexts: Array<MetricCriteriaContext> =
          match.metricContexts && match.metricContexts.length > 0
            ? match.metricContexts
            : match.metricContext
              ? [match.metricContext]
              : [];

        const targetContext: MetricCriteriaContext | undefined = targetAlias
          ? matchedContexts.find((c: MetricCriteriaContext) => {
              return (c.alias || "").toLowerCase() === targetAlias;
            })
          : matchedContexts[0];

        const context: MetricCriteriaContext | undefined =
          targetContext || matchedContexts[0];

        const valueNote: MarkdownText | undefined =
          !targetContext && context
            ? context.displayName
              ? mdText`${context.displayName}`
              : RootCauseList.code(context.alias)
            : undefined;

        const seriesIdentity: I = input.toIdentity(
          PlatformResourceIdentity.withBothAttributeSpellings(
            match.labels || {},
          ),
        );

        const sample: MetricBreachingSample | undefined =
          context?.breachingSamples?.[0] || context?.breachingSample;
        const sampleAttributes: JSONObject | undefined =
          MonitorCriteriaEvaluator.getSampleRawAttributes(sample);

        /*
         * The breaching sample's own datapoint first; then a datapoint of
         * each of the series' queries, because a FORMULA's sample carries
         * only the group-by labels — a Proxmox ratio over `id` would
         * otherwise never learn whether the id is a node or a guest.
         * with<Platform>Context only ever borrows what the series' labels
         * guarantee is shared, so a row from any of them is safe.
         */
        const contexts: Array<JSONObject> = [
          ...(sampleAttributes ? [sampleAttributes] : []),
          ...input.seriesContextAttributes(match.fingerprint),
        ];

        const identity: I = contexts.reduce(
          (current: I, attributes: JSONObject): I => {
            return input.withContext(
              current,
              input.toIdentity(
                PlatformResourceIdentity.withBothAttributeSpellings(attributes),
              ),
            );
          },
          seriesIdentity,
        );

        const value: number | null = MonitorCriteriaEvaluator.getWorstValue({
          context: context,
          worstIsLowest: input.worstIsLowest,
        });

        const seriesLabels: JSONObject | undefined = !input.namesObject(
          identity,
        )
          ? MonitorCriteriaEvaluator.getNonEmptyLabels(match.labels)
          : undefined;

        return {
          identity: identity,
          value: value,
          ...(valueNote ? { valueNote: valueNote } : {}),
          ...(seriesLabels ? { seriesLabels: seriesLabels } : {}),
          // Plain text: a unit no catalog knows is the exporter's own text.
          formattedValue:
            value === null
              ? "no data"
              : MetricValueFormatter.format({
                  value: value,
                  unit: context?.unit,
                  metricName:
                    MonitorCriteriaEvaluator.metricNameForUnitHeuristics({
                      metricName: context?.metricName,
                      isFormula: context?.isFormula,
                    }),
                }),
        };
      },
    );

    return MonitorCriteriaEvaluator.sortAffectedRows({
      rows: rows,
      worstIsLowest: input.worstIsLowest,
    });
  }

  /**
   * The "Affected Resources" rows of an UNGROUPED platform monitor, from
   * the worker's raw datapoint scan of the criteria's own query: every
   * resource the matched criteria's direction says breached, worst first.
   */
  private static buildScanAffectedRows<
    R extends { metricValue: number; lowestMetricValue?: number | undefined },
  >(input: {
    platform: PlatformName;
    breakdown: {
      metricName: string;
      metricUnit?: string | undefined;
      // The query's filters, as the worker ran them.
      attributes?: Record<string, unknown> | undefined;
      affectedResources: Array<R>;
    };
    breach: AffectedResourceBreachPredicate;
    comparisonUnit?: string | undefined;
  }): Array<PlatformAffectedRow<R>> {
    /*
     * The scan's values are in the metric's own unit, but the criteria
     * compared its threshold in the filter's threshold unit (or the
     * query's legendUnit). Judge each row in that unit — a "< 1 min"
     * uptime criteria must not test 30 seconds against 1 — and show it in
     * its own.
     */
    const valueUnit: string | undefined = PlatformMetricUnitUtil.getMetricUnit({
      platform: input.platform,
      metricName: input.breakdown.metricName,
      declaredUnit: input.breakdown.metricUnit,
      attributes: input.breakdown.attributes,
    });

    const toComparisonUnit: (value: number) => number = (
      value: number,
    ): number => {
      if (
        !valueUnit ||
        !input.comparisonUnit ||
        valueUnit === input.comparisonUnit
      ) {
        return value;
      }

      return MetricUnitUtil.convertToMetricUnit({
        value: value,
        fromUnit: valueUnit,
        metricUnit: input.comparisonUnit,
      });
    };

    const collect: (
      matches: (value: number) => boolean,
    ) => Array<PlatformAffectedRow<R>> = (
      matches: (value: number) => boolean,
    ): Array<PlatformAffectedRow<R>> => {
      return MonitorCriteriaEvaluator.collectScanRows<R>({
        platform: input.platform,
        breakdown: input.breakdown,
        breach: input.breach,
        matches: matches,
        toComparisonUnit: toComparisonUnit,
      });
    };

    let rows: Array<PlatformAffectedRow<R>> = collect(input.breach.matches);

    if (rows.length === 0 && input.breach.fallbackMatches) {
      rows = collect(input.breach.fallbackMatches);
    }

    return MonitorCriteriaEvaluator.sortAffectedRows({
      rows: rows,
      worstIsLowest: input.breach.worstIsLowest,
    });
  }

  /*
   * One pass of buildScanAffectedRows: the resources `matches` accepts,
   * each judged in the comparison unit and shown in its own.
   */
  private static collectScanRows<
    R extends { metricValue: number; lowestMetricValue?: number | undefined },
  >(input: {
    platform: PlatformName;
    breakdown: {
      metricName: string;
      metricUnit?: string | undefined;
      attributes?: Record<string, unknown> | undefined;
      affectedResources: Array<R>;
    };
    breach: AffectedResourceBreachPredicate;
    matches: (value: number) => boolean;
    toComparisonUnit: (value: number) => number;
  }): Array<PlatformAffectedRow<R>> {
    const toComparisonUnit: (value: number) => number = input.toComparisonUnit;
    const rows: Array<PlatformAffectedRow<R>> = [];

    for (const resource of input.breakdown.affectedResources) {
      const highest: number = resource.metricValue;
      const lowest: number = resource.lowestMetricValue ?? resource.metricValue;

      /*
       * A fall criteria breached on the resource's lowest sample in the
       * window, not its highest.
       */
      const end: "highest" | "lowest" = input.breach.pickEnd
        ? input.breach.pickEnd({
            highest: toComparisonUnit(highest),
            lowest: toComparisonUnit(lowest),
          })
        : input.breach.worstIsLowest
          ? "lowest"
          : "highest";

      const value: number = end === "lowest" ? lowest : highest;

      if (!input.matches(toComparisonUnit(value))) {
        continue;
      }

      rows.push({
        identity: resource,
        value: value,
        formattedValue: MonitorCriteriaEvaluator.formatPlatformMetricValue({
          platform: input.platform,
          metricName: input.breakdown.metricName,
          metricUnit: input.breakdown.metricUnit,
          attributes: input.breakdown.attributes,
          value: value,
        }),
      });
    }

    return rows;
  }

  /*
   * Worst first. Rows valued by another filter (valueNote) follow, in the
   * order they came — their numbers are in another unit and cannot be
   * ranked against these — and a series with no value (a no-data trigger)
   * comes last.
   */
  private static sortAffectedRows<I>(input: {
    rows: Array<PlatformAffectedRow<I>>;
    worstIsLowest: boolean;
  }): Array<PlatformAffectedRow<I>> {
    const group: (row: PlatformAffectedRow<I>) => number = (
      row: PlatformAffectedRow<I>,
    ): number => {
      if (row.value === null) {
        return 2;
      }

      return row.valueNote ? 1 : 0;
    };

    return [...input.rows].sort(
      (a: PlatformAffectedRow<I>, b: PlatformAffectedRow<I>): number => {
        if (group(a) !== group(b)) {
          return group(a) - group(b);
        }

        if (group(a) !== 0 || a.value === null || b.value === null) {
          return 0;
        }

        return input.worstIsLowest ? a.value - b.value : b.value - a.value;
      },
    );
  }

  /*
   * The value cell of a platform list entry: bold, and — for a row valued
   * by another filter than the list's — followed by that filter's metric.
   */
  private static renderAffectedRowValue<I>(
    row: PlatformAffectedRow<I>,
  ): MarkdownText {
    return row.valueNote
      ? mdText`**${row.formattedValue}** (${row.valueNote})`
      : mdText`**${row.formattedValue}**`;
  }

  private static getNonEmptyLabels(
    labels: JSONObject | undefined,
  ): JSONObject | undefined {
    const result: JSONObject = {};

    for (const key of Object.keys(labels || {})) {
      const value: unknown = (labels || {})[key];

      if (value !== undefined && value !== null && value !== "") {
        result[key] = value as JSONObject[string];
      }
    }

    return Object.keys(result).length > 0 ? result : undefined;
  }

  /*
   * A list entry for a series whose labels name no platform object: titled
   * "Series" and named by its labels (their stored `resource.` prefix
   * dropped), so rows stay distinguishable.
   */
  private static getSeriesLabelEntry(input: {
    labels: JSONObject;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const name: MarkdownText = FeedMarkdown.join(
      Object.keys(input.labels).map((key: string): MarkdownText => {
        const displayKey: string = key.startsWith("resource.")
          ? key.substring("resource.".length)
          : key;

        return AffectedResourceList.code(
          `${displayKey}=${String(input.labels[key])}`,
        );
      }),
    );

    return {
      kind: "Series",
      name: name,
      value: input.value,
      details: [],
    };
  }

  /**
   * A series' value in the display unit, as the criteria judged it: the
   * one value it compared when it judged the window at once (the Sum of a
   * summed template, an Average), else its worst breaching sample, else
   * its worst sample in the window. Null for a series that matched with no
   * samples at all (the no-data policy).
   */
  private static getWorstValue(input: {
    context: MetricCriteriaContext | undefined;
    worstIsLowest: boolean;
  }): number | null {
    // A forecast is judged on where the series is headed, not where it is.
    const projectedValue: number | undefined =
      input.context?.forecast?.projectedValue;

    if (
      input.context?.forecast?.state === "Forecast" &&
      typeof projectedValue === "number" &&
      Number.isFinite(projectedValue)
    ) {
      return projectedValue;
    }

    const windowAggregate: MetricWindowAggregate | undefined =
      input.context?.windowAggregate;

    if (windowAggregate && Number.isFinite(windowAggregate.value)) {
      return windowAggregate.value;
    }

    const breachingValues: Array<number> = (
      input.context?.breachingSamples ||
      (input.context?.breachingSample ? [input.context.breachingSample] : [])
    )
      .map((sample: MetricBreachingSample) => {
        return sample.value;
      })
      .filter((value: number) => {
        return typeof value === "number" && Number.isFinite(value);
      });

    if (breachingValues.length > 0) {
      return input.worstIsLowest
        ? Math.min(...breachingValues)
        : Math.max(...breachingValues);
    }

    const range: { min: number; max: number } | undefined =
      input.context?.sampleValueRange;

    if (range) {
      return input.worstIsLowest ? range.min : range.max;
    }

    return null;
  }

  /**
   * One datapoint's attributes from each QUERY slot of a series (the
   * formula slots after them carry only group-by labels). Per-series query
   * rows keep their datapoint's full attribute map under `attributes`.
   */
  private static getSeriesQueryRowAttributes(input: {
    seriesBreakdown: Array<MetricSeriesResult> | undefined;
    fingerprint: string;
    queryCount: number;
  }): Array<JSONObject> {
    const series: MetricSeriesResult | undefined = (
      input.seriesBreakdown || []
    ).find((s: MetricSeriesResult) => {
      return s.fingerprint === input.fingerprint;
    });

    if (!series) {
      return [];
    }

    const result: Array<JSONObject> = [];

    for (let i: number = 0; i < input.queryCount; i++) {
      const row: JSONObject | undefined = series.aggregatedResults[i]
        ?.data?.[0] as unknown as JSONObject | undefined;
      const attributes: unknown = row?.["attributes"];

      if (attributes && typeof attributes === "object") {
        result.push(attributes as JSONObject);
      }
    }

    return result;
  }

  /**
   * The raw datapoint attributes a breaching sample carries. A sample from
   * a per-series query row keeps the datapoint's full attribute map under
   * `attributes`; a formula row carries only its group attributes there.
   */
  private static getSampleRawAttributes(
    sample: MetricBreachingSample | undefined,
  ): JSONObject | undefined {
    if (!sample || !sample.attributes) {
      return undefined;
    }

    const nested: unknown = sample.attributes["attributes"];

    if (nested && typeof nested === "object" && !Array.isArray(nested)) {
      return nested as JSONObject;
    }

    return sample.attributes;
  }

  /**
   * The rows of a platform's "Affected Resources" list for the matched
   * criteria, from whichever source measured what the criteria compared:
   * the per-series matches of a grouped monitor, else the raw scan of the
   * criteria's own query. Null when neither applies (an ungrouped formula
   * has no per-resource values to list).
   */
  private static getPlatformAffectedRows<
    I,
    R extends I & {
      metricValue: number;
      lowestMetricValue?: number | undefined;
    },
  >(input: {
    platform: PlatformName;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
    breakdown:
      | {
          metricName: string;
          metricUnit?: string | undefined;
          attributes?: Record<string, unknown> | undefined;
          affectedResources: Array<R>;
        }
      | undefined;
    breach: AffectedResourceBreachPredicate;
    toIdentity: (attributes: JSONObject) => I;
    withContext: (series: I, context: I) => I;
    /*
     * Whether an identity names a specific object the platform's list can
     * title a row with. A series whose labels name none — grouped by a PVC
     * name, or only by a kind (`pve.type`) — is titled by its labels.
     */
    namesObject: (identity: I) => boolean;
    metricResponse: MetricMonitorResponse;
    monitorStep: MonitorStep;
    target: CriteriaMetricTarget | null;
  }): Array<PlatformAffectedRow<I>> | null {
    if (input.perSeriesMatches && input.perSeriesMatches.length > 0) {
      const queryCount: number =
        MonitorStep.getMetricsViewConfig(input.monitorStep)?.queryConfigs
          ?.length || 0;

      return MonitorCriteriaEvaluator.buildSeriesAffectedRows<I>({
        perSeriesMatches: input.perSeriesMatches,
        worstIsLowest: input.breach.worstIsLowest,
        toIdentity: input.toIdentity,
        withContext: input.withContext,
        namesObject: input.namesObject,
        targetAlias: input.target?.alias,
        seriesContextAttributes: (fingerprint: string): Array<JSONObject> => {
          return MonitorCriteriaEvaluator.getSeriesQueryRowAttributes({
            seriesBreakdown: input.metricResponse.seriesBreakdown,
            fingerprint: fingerprint,
            queryCount: queryCount,
          });
        },
      });
    }

    if (!input.breakdown || input.breakdown.affectedResources.length === 0) {
      return null;
    }

    return MonitorCriteriaEvaluator.buildScanAffectedRows<R>({
      platform: input.platform,
      breakdown: input.breakdown,
      breach: input.breach,
      comparisonUnit: input.target?.comparisonUnit,
    });
  }

  /*
   * One Kubernetes resource as an "Affected Resources" list item.
   *
   * The item is titled by the most specific object the series names —
   * container, then pod, then workload, then node, then namespace — because
   * that is the thing that is actually breaching; everything above it in
   * the hierarchy is listed underneath as context. A series with no
   * Kubernetes identity at all is a cluster-level series, so it is titled
   * by the cluster.
   *
   * A container is titled together with its pod. Every replica of a
   * workload runs a container of the same name, so "Container `checkout`"
   * alone would title three crash-looping replicas identically and leave
   * the pod that tells them apart buried in the bullets.
   */
  private static getKubernetesAffectedResourceEntry(input: {
    resource: KubernetesResourceIdentity;
    clusterName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: KubernetesResourceIdentity = input.resource;

    // "Deployment", "StatefulSet", ... — the worker only ever sets one of those.
    const workloadLabel: string = resource.workloadType || "Workload";

    let kind: string = "Cluster";
    let name: MarkdownText = AffectedResourceList.code(input.clusterName);

    if (resource.containerName) {
      kind = "Container";
      name = resource.podName
        ? mdText`${AffectedResourceList.code(resource.containerName)} in pod ${AffectedResourceList.code(resource.podName)}`
        : AffectedResourceList.code(resource.containerName);
    } else if (resource.podName) {
      kind = "Pod";
      name = AffectedResourceList.code(resource.podName);
    } else if (resource.workloadName) {
      kind = workloadLabel;
      name = AffectedResourceList.code(resource.workloadName);
    } else if (resource.nodeName) {
      kind = "Node";
      name = AffectedResourceList.code(resource.nodeName);
    } else if (resource.namespace) {
      kind = "Namespace";
      name = AffectedResourceList.code(resource.namespace);
    }

    const details: Array<AffectedResourceListDetail> = [];

    if (resource.namespace && kind !== "Namespace") {
      details.push({
        label: "Namespace",
        value: AffectedResourceList.code(resource.namespace),
      });
    }

    const titledByWorkload: boolean =
      !resource.containerName &&
      !resource.podName &&
      Boolean(resource.workloadName);

    if (resource.workloadName && !titledByWorkload) {
      details.push({
        label: workloadLabel,
        value: AffectedResourceList.code(resource.workloadName),
      });
    }

    if (resource.nodeName && kind !== "Node") {
      details.push({
        label: "Node",
        value: AffectedResourceList.code(resource.nodeName),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static async buildKubernetesRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): Promise<MarkdownText | null> {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: KubernetesResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.kubernetesResourceBreakdowns,
        legacyBreakdown: metricResponse.kubernetesResourceBreakdown,
        target: target,
      });

    const hasSeries: boolean = Boolean(
      input.perSeriesMatches && input.perSeriesMatches.length > 0,
    );

    /*
     * Nothing to say only when there is neither a list nor a monitor to
     * describe. An ungrouped formula criteria has no raw scan of its own
     * and no series, but its cluster and formula are still worth naming.
     */
    if (
      !breakdown &&
      !hasSeries &&
      !input.monitorStep.data?.kubernetesMonitor
    ) {
      return null;
    }

    const seriesLabelsForCluster: JSONObject | undefined =
      MonitorCriteriaEvaluator.getMetricCriteriaContext(
        input.criteriaInstance,
      )?.seriesLabels;
    const seriesClusterName: string = String(
      seriesLabelsForCluster?.["resource.k8s.cluster.name"] ||
        seriesLabelsForCluster?.["k8s.cluster.name"] ||
        "",
    ).trim();

    const clusterName: string =
      breakdown?.clusterName ||
      input.monitorStep.data?.kubernetesMonitor?.clusterIdentifier ||
      seriesClusterName ||
      "All clusters";

    /*
     * The metric the analysis below reasons about: the criteria's own
     * query, or a formula's numerator. Without a criteria to go on, the
     * breakdown's metric, as before.
     */
    const analysisMetricName: string =
      MonitorCriteriaEvaluator.getAnalysisMetricName(target) ||
      breakdown?.metricName ||
      "";

    const sections: Array<MarkdownText> = [];

    // Cluster context
    const clusterDetails: Array<MarkdownText> = [];
    clusterDetails.push(mdText`- Cluster: ${clusterName}`);
    clusterDetails.push(
      ...MonitorCriteriaEvaluator.describeCriteriaMetric({
        platform: "kubernetes",
        target: target,
        breakdown: breakdown,
      }),
    );

    /*
     * The worker records the query's attribute filters under the stored,
     * `resource.`-prefixed key; the bare key never occurs, which is why
     * this line never rendered.
     */
    const namespaceFilter: string | undefined =
      breakdown?.attributes["resource.k8s.namespace.name"] ||
      breakdown?.attributes["k8s.namespace.name"] ||
      input.monitorStep.data?.kubernetesMonitor?.resourceFilters?.namespace;

    if (namespaceFilter) {
      clusterDetails.push(mdText`- Namespace: ${namespaceFilter}`);
    }

    clusterDetails.push(
      ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
    );

    sections.push(
      mdText`**Kubernetes Cluster Details**\n${FeedMarkdown.join(clusterDetails, "\n")}`,
    );

    /*
     * Keep the rows that satisfy the criteria that just matched, worst
     * first — NOT simply the non-zero rows. k8s-node-not-ready fires on
     * `k8s.node.condition_ready = 0`, so the zero rows are the NotReady
     * nodes; the old hardcoded `> 0` dropped exactly those and named a
     * healthy node in the analysis below.
     */
    const breach: AffectedResourceBreachPredicate =
      MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
        criteriaInstance: input.criteriaInstance,
        floorEqualityFiresOnFall: true,
      });

    const rows: Array<PlatformAffectedRow<KubernetesResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        KubernetesResourceIdentity,
        KubernetesAffectedResource
      >({
        platform: "kubernetes",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: KubernetesResourceIdentity): boolean => {
          return Boolean(
            identity.containerName ||
              identity.podName ||
              identity.workloadName ||
              identity.nodeName ||
              identity.namespace,
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: breach,
        toIdentity: PlatformResourceIdentity.kubernetes,
        withContext: PlatformResourceIdentity.withKubernetesContext,
      });

    if (!rows || rows.length === 0) {
      return FeedMarkdown.join(sections, "\n");
    }

    // Show top 10 affected resources
    const rowsToShow: Array<PlatformAffectedRow<KubernetesResourceIdentity>> =
      rows.slice(0, AffectedResourceList.MAX_ENTRIES);

    sections.push(
      AffectedResourceList.render({
        heading: "Affected Resources",
        overflowNoun: "affected resources",
        totalCount: rows.length,
        entries: rowsToShow.map(
          (
            row: PlatformAffectedRow<KubernetesResourceIdentity>,
          ): AffectedResourceListEntry => {
            return row.seriesLabels
              ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                  labels: row.seriesLabels,
                  value: MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                })
              : MonitorCriteriaEvaluator.getKubernetesAffectedResourceEntry({
                  resource: row.identity,
                  clusterName: clusterName,
                  value: MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                });
          },
        ),
      }),
    );

    const topRow: PlatformAffectedRow<KubernetesResourceIdentity> =
      rowsToShow[0]!;
    const topResource: KubernetesAffectedResource = {
      ...topRow.identity,
      metricValue: topRow.value ?? 0,
    };

    /*
     * Add root cause analysis based on metric type — unless the worst row
     * is a series that matched with no data at all, or one valued by a
     * different filter than the one analysed, which no sentence below
     * ("memory usage is at ...") can describe.
     */
    const analysis: MarkdownText | null =
      topRow.value === null || topRow.valueNote
        ? null
        : MonitorCriteriaEvaluator.buildKubernetesRootCauseAnalysis({
            breakdown: {
              clusterName: clusterName,
              metricName: analysisMetricName,
              metricFriendlyName:
                (target?.isFormula ? target.displayName : undefined) ||
                (breakdown?.metricName === analysisMetricName
                  ? breakdown.metricFriendlyName
                  : undefined) ||
                MonitorCriteriaEvaluator.getPlatformMetricFriendlyName({
                  platform: "kubernetes",
                  metricName: analysisMetricName,
                }) ||
                analysisMetricName,
              affectedResources: [],
              attributes: breakdown?.attributes || {},
              metricUnit: breakdown?.metricUnit,
            },
            topResource: topResource,
            topResourceValue: topRow.formattedValue,
            target: target,
          });

    if (analysis) {
      sections.push(mdText`\n\n**Root Cause Analysis**\n${analysis}`);
    }

    // Fetch recent container logs for the top affected resource during CrashLoopBackOff
    if (
      (analysisMetricName === "k8s.container.restarts" ||
        analysisMetricName.includes("restart")) &&
      input.monitor.projectId
    ) {
      try {
        const logAttributes: Record<string, string> = {};

        if (clusterName) {
          logAttributes["resource.k8s.cluster.name"] = clusterName;
        }

        if (topResource.podName) {
          logAttributes["resource.k8s.pod.name"] = topResource.podName;
        }

        if (topResource.containerName) {
          logAttributes["resource.k8s.container.name"] =
            topResource.containerName;
        }

        if (topResource.namespace) {
          logAttributes["resource.k8s.namespace.name"] = topResource.namespace;
        }

        const now: Date = OneUptimeDate.getCurrentDate();
        const fifteenMinutesAgo: Date = OneUptimeDate.addRemoveMinutes(
          now,
          -15,
        );

        const logs: Array<JSONObject> =
          await LogAggregationService.getExportLogs({
            projectId: input.monitor.projectId,
            startTime: fifteenMinutesAgo,
            endTime: now,
            limit: 50,
            attributes: logAttributes,
          });

        if (logs.length > 0) {
          const logLines: Array<MarkdownText> = logs.map(
            (log: JSONObject): MarkdownText => {
              const timestamp: string = log["time"] ? String(log["time"]) : "";
              const severity: string = log["severityText"]
                ? String(log["severityText"])
                : "INFO";
              const body: string = log["body"] ? String(log["body"]) : "";
              /*
               * A log line is whatever the container printed: shown as code,
               * so nothing in it is read as Markdown or as a chat mention.
               */
              return mdText`${RootCauseList.code(timestamp)} **${severity}** ${RootCauseList.code(body)}`;
            },
          );

          sections.push(
            mdText`\n\n**Recent Container Logs** (${topResource.podName || "unknown pod"} / ${topResource.containerName || "unknown container"}, last 15 minutes)\n\n${FeedMarkdown.join(logLines, "\n\n")}`,
          );
        }
      } catch (err) {
        const k8sLogAttributes: LogAttributes = {
          projectId: input.monitor.projectId?.toString(),
        };
        logger.error(
          "Failed to fetch container logs for root cause context",
          k8sLogAttributes,
        );
        logger.error(err, k8sLogAttributes);
      }
    }

    return FeedMarkdown.join(sections, "\n");
  }

  /**
   * The "- Metric:" line of a telemetry resource's details block: what
   * the matched criteria actually compared.
   *
   * It used to name `queryConfigs[0]` unconditionally, so a criteria on a
   * formula — Host CPU busy `(host_cpu_user + host_cpu_system) * 100`,
   * Docker restarts `max - min` — was reported as its first operand. The
   * metric context MetricMonitorCriteria records at evaluation time
   * already says whether the criteria resolved to a query or a formula
   * (including its fall back to the first query when the alias names
   * nothing), so the line is read from there.
   *
   * A formula is named by its legend, which is what the threshold was
   * written against ("CPU Busy (%)"); its expression and the metric behind
   * each variable are spelled out in the Metric Details below. With no
   * metric context — a criteria with no metric-value filter — the step's
   * first query is named, as before.
   */
  private static describeCriteriaMetricLine(input: {
    ctx: MetricCriteriaContext | undefined;
    metricViewConfig: MetricsViewConfig | undefined;
  }): MarkdownText | null {
    const ctx: MetricCriteriaContext | undefined = input.ctx;

    if (ctx?.isFormula) {
      const formula: MetricFormulaConfigData | undefined = (
        input.metricViewConfig?.formulaConfigs || []
      ).find((f: MetricFormulaConfigData) => {
        return f.metricAliasData?.metricVariable === ctx.alias;
      });

      const legend: string = (
        formula?.metricAliasData?.legend ||
        formula?.metricAliasData?.title ||
        ""
      ).trim();

      if (legend && legend !== ctx.alias) {
        return mdText`- Metric: ${legend}`;
      }

      return mdText`- Metric: ${RootCauseList.code(ctx.alias)} (formula)`;
    }

    if (ctx?.metricName) {
      return mdText`- Metric: ${RootCauseList.code(ctx.metricName)}`;
    }

    const firstQueryMetricName: string | undefined = input.metricViewConfig
      ?.queryConfigs?.[0]?.metricQueryData?.filterData?.metricName as
      | string
      | undefined;

    return firstQueryMetricName
      ? mdText`- Metric: ${RootCauseList.code(firstQueryMetricName)}`
      : null;
  }

  /**
   * Root-cause context for a telemetry monitor that watches one host,
   * container set or device fleet: the resource it is scoped to, then the
   * same Metric Details and Breaching Samples a Metrics monitor gets.
   *
   * These monitors used to follow the identity lines with a "Metric
   * Summary" that only counted the data points in each result — one line
   * per query AND per formula, so the Host CPU template printed three
   * identical "- 5 metric data point(s) returned" lines and never the
   * value that breached. MetricMonitorCriteria fills the filter's metric
   * context for every metric-backed monitor type, so the unit, formula,
   * components and unit-formatted samples were there all along.
   *
   * `identityLines` is null when the step carries no config for the
   * monitor type; the metric details are still rendered from the context.
   *
   * `dataToProcess` is what the worker read: its links open the metric as
   * it was read, and the resource's own logs and traces (#10451).
   */
  private static buildTelemetryResourceRootCauseContext(input: {
    heading: string;
    identityLines: Array<MarkdownText> | null;
    monitor: Monitor;
    monitorStep: MonitorStep;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    dataToProcess?: DataToProcess | undefined;
  }): MarkdownText | null {
    const sections: Array<MarkdownText> = [];

    if (input.identityLines) {
      const metricLine: MarkdownText | null =
        MonitorCriteriaEvaluator.describeCriteriaMetricLine({
          ctx: MonitorCriteriaEvaluator.getMetricCriteriaContext(
            input.criteriaInstance,
          ),
          metricViewConfig: MonitorStep.getMetricsViewConfig(input.monitorStep),
        });

      const lines: Array<MarkdownText> = metricLine
        ? [...input.identityLines, metricLine]
        : input.identityLines;

      sections.push(
        mdText`**${input.heading}**\n${FeedMarkdown.join(lines, "\n")}`,
      );
    }

    const metricDetails: MarkdownText | null = input.criteriaInstance
      ? MonitorCriteriaEvaluator.buildMetricRootCauseContext({
          criteriaInstance: input.criteriaInstance,
          monitor: input.monitor,
          monitorStep: input.monitorStep,
          metricResponse: input.dataToProcess
            ? MonitorCriteriaDataExtractor.getMetricMonitorResponse(
                input.dataToProcess,
              )
            : null,
        })
      : null;

    if (metricDetails) {
      sections.push(
        sections.length > 0 ? mdText`\n\n${metricDetails}` : metricDetails,
      );
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  private static buildDockerRootCauseContext(input: {
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    dataToProcess?: DataToProcess | undefined;
  }): MarkdownText | null {
    // Docker host context
    const dockerMonitor: MonitorStepDockerMonitor | undefined =
      input.monitorStep.data?.dockerMonitor;

    let hostDetails: Array<MarkdownText> | null = null;

    if (dockerMonitor) {
      const seriesLabels: JSONObject | undefined =
        MonitorCriteriaEvaluator.getMetricCriteriaContext(
          input.criteriaInstance,
        )?.seriesLabels;
      const seriesHost: string = String(
        seriesLabels?.["oneuptime.docker.host.name"] ||
          seriesLabels?.["resource.host.name"] ||
          seriesLabels?.["host.name"] ||
          "",
      ).trim();

      hostDetails = [
        mdText`- Host: ${dockerMonitor.hostIdentifier || seriesHost || "All Docker hosts"}`,
      ];

      if (dockerMonitor.containerFilters?.containerName) {
        hostDetails.push(
          mdText`- Container Name Filter: ${dockerMonitor.containerFilters.containerName}`,
        );
      }

      if (dockerMonitor.containerFilters?.containerImage) {
        hostDetails.push(
          mdText`- Container Image Filter: ${dockerMonitor.containerFilters.containerImage}`,
        );
      }
    }

    return MonitorCriteriaEvaluator.buildTelemetryResourceRootCauseContext({
      heading: "Docker Host Details",
      identityLines: hostDetails,
      monitor: input.monitor,
      monitorStep: input.monitorStep,
      criteriaInstance: input.criteriaInstance,
      dataToProcess: input.dataToProcess,
    });
  }

  private static buildHostRootCauseContext(input: {
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    dataToProcess?: DataToProcess | undefined;
  }): MarkdownText | null {
    // Host context
    const hostMonitor: MonitorStepHostMonitor | undefined =
      input.monitorStep.data?.hostMonitor;
    const seriesLabels: JSONObject | undefined =
      MonitorCriteriaEvaluator.getMetricCriteriaContext(
        input.criteriaInstance,
      )?.seriesLabels;
    const seriesHost: string = String(
      seriesLabels?.["resource.host.name"] ||
        seriesLabels?.["host.name"] ||
        seriesLabels?.["oneuptime.host.name"] ||
        "",
    ).trim();

    return MonitorCriteriaEvaluator.buildTelemetryResourceRootCauseContext({
      heading: "Host Details",
      identityLines: hostMonitor
        ? [
            mdText`- Host: ${hostMonitor.hostIdentifier || seriesHost || "All hosts"}`,
          ]
        : null,
      monitor: input.monitor,
      monitorStep: input.monitorStep,
      criteriaInstance: input.criteriaInstance,
      dataToProcess: input.dataToProcess,
    });
  }

  private static buildPodmanRootCauseContext(input: {
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    dataToProcess?: DataToProcess | undefined;
  }): MarkdownText | null {
    // Podman host context
    const podmanMonitor: MonitorStepPodmanMonitor | undefined =
      input.monitorStep.data?.podmanMonitor;

    let hostDetails: Array<MarkdownText> | null = null;

    if (podmanMonitor) {
      const seriesLabels: JSONObject | undefined =
        MonitorCriteriaEvaluator.getMetricCriteriaContext(
          input.criteriaInstance,
        )?.seriesLabels;
      const seriesHost: string = String(
        seriesLabels?.["oneuptime.podman.host.name"] ||
          seriesLabels?.["resource.host.name"] ||
          seriesLabels?.["host.name"] ||
          "",
      ).trim();

      hostDetails = [
        mdText`- Host: ${podmanMonitor.hostIdentifier || seriesHost || "All Podman hosts"}`,
      ];

      if (podmanMonitor.containerFilters?.containerName) {
        hostDetails.push(
          mdText`- Container Name Filter: ${podmanMonitor.containerFilters.containerName}`,
        );
      }

      if (podmanMonitor.containerFilters?.containerImage) {
        hostDetails.push(
          mdText`- Container Image Filter: ${podmanMonitor.containerFilters.containerImage}`,
        );
      }
    }

    return MonitorCriteriaEvaluator.buildTelemetryResourceRootCauseContext({
      heading: "Podman Host Details",
      identityLines: hostDetails,
      monitor: input.monitor,
      monitorStep: input.monitorStep,
      criteriaInstance: input.criteriaInstance,
      dataToProcess: input.dataToProcess,
    });
  }

  private static buildIoTRootCauseContext(input: {
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    dataToProcess?: DataToProcess | undefined;
  }): MarkdownText | null {
    // IoT fleet / device context
    const iotMonitor: MonitorStepIoTMonitor | undefined =
      input.monitorStep.data?.iotMonitor;

    let deviceDetails: Array<MarkdownText> | null = null;

    if (iotMonitor) {
      deviceDetails = [
        mdText`- Fleet: ${iotMonitor.fleetIdentifier || "Unknown"}`,
      ];

      /*
       * The device that breached. Every IoT template groups by the
       * `device.id` label, so the matched series names it; an ungrouped
       * monitor has no series labels and falls back to the step's own
       * device filter below.
       */
      const breachingDeviceId: unknown =
        MonitorCriteriaEvaluator.getMetricCriteriaContext(
          input.criteriaInstance,
        )?.seriesLabels?.[IOT_DEVICE_ID_ATTRIBUTE_KEY];

      if (
        breachingDeviceId !== undefined &&
        breachingDeviceId !== null &&
        String(breachingDeviceId) !== ""
      ) {
        deviceDetails.push(
          mdText`- Device: ${AffectedResourceList.code(String(breachingDeviceId))}`,
        );
      }

      if (iotMonitor.resourceFilters?.deviceId) {
        deviceDetails.push(
          mdText`- Device ID Filter: ${iotMonitor.resourceFilters.deviceId}`,
        );
      }

      if (iotMonitor.resourceFilters?.deviceType) {
        deviceDetails.push(
          mdText`- Device Type Filter: ${iotMonitor.resourceFilters.deviceType}`,
        );
      }

      if (iotMonitor.resourceFilters?.scope) {
        deviceDetails.push(
          mdText`- Scope Filter: ${iotMonitor.resourceFilters.scope}`,
        );
      }
    }

    return MonitorCriteriaEvaluator.buildTelemetryResourceRootCauseContext({
      heading: "IoT Device Details",
      identityLines: deviceDetails,
      monitor: input.monitor,
      monitorStep: input.monitorStep,
      criteriaInstance: input.criteriaInstance,
      dataToProcess: input.dataToProcess,
    });
  }

  /*
   * What a Proxmox resource is, from the `pve.type` / `pve.scope` the
   * agent's transform/pve-identity processor derives from its `id`
   * (node/…, qemu/…, lxc/…, storage/…, cluster/…). A value that processor
   * does not produce is shown as it arrived rather than guessed at.
   */
  private static getProxmoxAffectedResourceKind(
    resource: ProxmoxResourceIdentity,
  ): string {
    switch (resource.resourceType) {
      case "qemu":
        return "Virtual Machine";
      case "lxc":
        return "Container";
      case "node":
        return "Node";
      case "storage":
        return "Storage";
      default:
        break;
    }

    switch (resource.scope) {
      case "guest":
        return "Guest";
      case "node":
        return "Node";
      case "storage":
        return "Storage";
      case "cluster":
        return "Cluster";
      default:
        break;
    }

    return resource.resourceType || resource.scope || "Resource";
  }

  private static getOpenStackAffectedResourceKind(
    resource: OpenStackResourceIdentity,
  ): string {
    if (resource.serviceName) {
      return "Service";
    }

    if (resource.hostName && !resource.resourceId && !resource.resourceName) {
      return "Hypervisor";
    }

    return "Resource";
  }

  /*
   * One Proxmox resource as an "Affected Resources" list item: its kind,
   * its name next to its `qemu/100`-style id, and the node it runs on.
   */
  private static getProxmoxAffectedResourceEntry(input: {
    resource: ProxmoxResourceIdentity;
    clusterName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: ProxmoxResourceIdentity = input.resource;

    let kind: string =
      MonitorCriteriaEvaluator.getProxmoxAffectedResourceKind(resource);
    let name: MarkdownText = AffectedResourceList.codeWithId({
      name: resource.resourceName,
      id: resource.resourceId,
    });

    if (name.isEmpty() && resource.nodeName) {
      // A per-node series that carries no id of its own.
      kind = "Node";
      name = AffectedResourceList.code(resource.nodeName);
    }

    if (name.isEmpty()) {
      // Nothing narrower than the cluster — a cluster-wide series.
      kind = "Cluster";
      name = AffectedResourceList.code(input.clusterName);
    }

    const details: Array<AffectedResourceListDetail> = [];

    // A node's own row would only repeat its name as "Node: …".
    if (resource.nodeName && kind !== "Node") {
      details.push({
        label: "Node",
        value: AffectedResourceList.code(resource.nodeName),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildProxmoxRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    // Proxmox cluster context
    const proxmoxMonitor: MonitorStepProxmoxMonitor | undefined =
      input.monitorStep.data?.proxmoxMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: ProxmoxResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.proxmoxResourceBreakdowns,
        legacyBreakdown: metricResponse.proxmoxResourceBreakdown,
        target: target,
      });

    const clusterName: string =
      breakdown?.clusterName || proxmoxMonitor?.clusterIdentifier || "Unknown";

    const sections: Array<MarkdownText> = [];

    if (proxmoxMonitor || breakdown) {
      const clusterDetails: Array<MarkdownText> = [];
      clusterDetails.push(mdText`- Cluster: ${clusterName}`);
      clusterDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "proxmox",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: proxmoxMonitor?.metricViewConfig
            ?.queryConfigs?.[0]?.metricQueryData?.filterData?.metricName as
            | string
            | undefined,
        }),
      );

      if (proxmoxMonitor?.resourceFilters?.scope) {
        clusterDetails.push(
          mdText`- Scope Filter: ${proxmoxMonitor.resourceFilters.scope}`,
        );
      }

      if (proxmoxMonitor?.resourceFilters?.pveId) {
        clusterDetails.push(
          mdText`- Resource ID Filter: ${proxmoxMonitor.resourceFilters.pveId}`,
        );
      }

      if (proxmoxMonitor?.resourceFilters?.nodeName) {
        clusterDetails.push(
          mdText`- Node Filter: ${proxmoxMonitor.resourceFilters.nodeName}`,
        );
      }

      if (proxmoxMonitor?.resourceFilters?.guestId) {
        clusterDetails.push(
          mdText`- Guest ID Filter: ${proxmoxMonitor.resourceFilters.guestId}`,
        );
      }

      clusterDetails.push(
        ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
      );

      sections.push(
        mdText`**Proxmox Cluster Details**\n${FeedMarkdown.join(clusterDetails, "\n")}`,
      );
    }

    // Affected resources: a ranked list of kind, name and node
    let renderedBreakdownList: boolean = false;

    /*
     * The resources the matched criteria breached, worst first, top 10 —
     * NOT simply the non-zero rows. pve-node-offline fires on `pve_up < 1`,
     * so the zero rows ARE the down nodes; the old `> 0` listed every
     * healthy node under it instead.
     */
    const rows: Array<PlatformAffectedRow<ProxmoxResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        ProxmoxResourceIdentity,
        ProxmoxAffectedResource
      >({
        platform: "proxmox",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: ProxmoxResourceIdentity): boolean => {
          return Boolean(
            identity.resourceId || identity.resourceName || identity.nodeName,
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
          criteriaInstance: input.criteriaInstance,
        }),
        toIdentity: PlatformResourceIdentity.proxmox,
        withContext: PlatformResourceIdentity.withProxmoxContext,
      });

    /*
     * Skip the list when no row carries any identity label
     * (cluster-wide series) — it would add nothing.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<ProxmoxResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            row.identity.resourceId ||
            row.identity.resourceName ||
            row.identity.nodeName,
        );
      },
    );

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Resources",
          overflowNoun: "affected resources",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<ProxmoxResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getProxmoxAffectedResourceEntry({
                      resource: row.identity,
                      clusterName: clusterName,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    });
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  /*
   * One part of an OpenStack cloud as an "Affected Resources" list item: what it is,
   * its name next to its id, and where it sits.
   */
  private static getOpenStackAffectedResourceEntry(input: {
    resource: OpenStackResourceIdentity;
    cloudName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: OpenStackResourceIdentity = input.resource;

    let kind: string =
      MonitorCriteriaEvaluator.getOpenStackAffectedResourceKind(resource);
    let name: MarkdownText = AffectedResourceList.codeWithId({
      name: resource.serviceName || resource.resourceName,
      id: resource.resourceId,
    });

    if (name.isEmpty() && resource.hostName) {
      name = AffectedResourceList.code(resource.hostName);
    }

    if (name.isEmpty() && resource.regionName) {
      kind = "Region";
      name = AffectedResourceList.code(resource.regionName);
    }

    if (name.isEmpty()) {
      // Nothing narrower than the cloud: a series for all of it.
      kind = "Cloud";
      name = AffectedResourceList.code(input.cloudName);
    }

    const details: Array<AffectedResourceListDetail> = [];

    // A hypervisor's own row would only repeat its name as "Host: …".
    if (resource.hostName && kind !== "Hypervisor") {
      details.push({
        label: "Host",
        value: AffectedResourceList.code(resource.hostName),
      });
    }

    if (resource.regionName && kind !== "Region") {
      details.push({
        label: "Region",
        value: AffectedResourceList.code(resource.regionName),
      });
    }

    if (resource.projectId) {
      details.push({
        label: "Project",
        value: AffectedResourceList.code(resource.projectId),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildOpenStackRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    const openstackMonitor: MonitorStepOpenStackMonitor | undefined =
      input.monitorStep.data?.openstackMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: OpenStackResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.openStackResourceBreakdowns,
        target: target,
      });

    const cloudName: string =
      breakdown?.cloudName || openstackMonitor?.cloudIdentifier || "Unknown";

    const sections: Array<MarkdownText> = [];

    if (openstackMonitor || breakdown) {
      const cloudDetails: Array<MarkdownText> = [];
      cloudDetails.push(mdText`- Cloud: ${cloudName}`);
      cloudDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "openstack",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: openstackMonitor?.metricViewConfig
            ?.queryConfigs?.[0]?.metricQueryData?.filterData?.metricName as
            | string
            | undefined,
        }),
      );

      const filters: OpenStackResourceFilters | undefined =
        openstackMonitor?.resourceFilters;

      if (filters?.regionName) {
        cloudDetails.push(mdText`- Region Filter: ${filters.regionName}`);
      }

      if (filters?.availabilityZone) {
        cloudDetails.push(
          mdText`- Availability Zone Filter: ${filters.availabilityZone}`,
        );
      }

      if (filters?.hypervisorName) {
        cloudDetails.push(
          mdText`- Hypervisor Filter: ${filters.hypervisorName}`,
        );
      }

      if (filters?.serviceName) {
        cloudDetails.push(mdText`- Service Filter: ${filters.serviceName}`);
      }

      if (filters?.projectId) {
        cloudDetails.push(mdText`- Project Filter: ${filters.projectId}`);
      }

      sections.push(
        mdText`**OpenStack Cloud Details**\n${FeedMarkdown.join(cloudDetails, "\n")}`,
      );
    }

    // Affected resources: a ranked list of kind, name and where it sits.
    let renderedBreakdownList: boolean = false;

    /*
     * The parts the matched criteria breached, worst first, top 10 - not simply
     * the non-zero rows: a worker is down at 0, so the zero rows are the ones to
     * name.
     */
    const rows: Array<PlatformAffectedRow<OpenStackResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        OpenStackResourceIdentity,
        OpenStackAffectedResource
      >({
        platform: "openstack",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: OpenStackResourceIdentity): boolean => {
          return Boolean(
            identity.resourceId ||
              identity.resourceName ||
              identity.hostName ||
              identity.regionName,
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
          criteriaInstance: input.criteriaInstance,
        }),
        toIdentity: PlatformResourceIdentity.openstack,
        withContext: PlatformResourceIdentity.withOpenStackContext,
      });

    /*
     * Skip the list when no row carries any identity label
     * (a series for the whole cloud): it would add nothing.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<OpenStackResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            row.identity.resourceId ||
            row.identity.resourceName ||
            row.identity.hostName ||
            row.identity.regionName,
        );
      },
    );

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Resources",
          overflowNoun: "affected resources",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<OpenStackResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getOpenStackAffectedResourceEntry({
                      resource: row.identity,
                      cloudName: cloudName,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    });
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  /*
   * Which vSphere object one VMware breakdown row describes, resolved
   * from the identity attributes the vcenter receiver stamped on it —
   * most specific first, in the same order the ingest inventory scan
   * uses, so the kind an Affected Resources item is titled with and the
   * inventory's `kind` never disagree about the same series. A VM row carries its parent host
   * (and often a resource pool), so the VM check must run before the
   * host and pool checks.
   */
  private static getVMwareAffectedResourceKind(
    resource: VMwareResourceIdentity,
  ): string | undefined {
    if (resource.vmName || resource.vmId) {
      return "Virtual Machine";
    }

    if (resource.resourcePoolPath || resource.resourcePoolName) {
      return "Resource Pool";
    }

    if (resource.hostName) {
      return "Host";
    }

    if (resource.datastoreName) {
      return "Datastore";
    }

    if (resource.clusterName) {
      return "Cluster";
    }

    if (resource.datacenterName) {
      return "Datacenter";
    }

    return undefined;
  }

  /*
   * One vSphere object as an "Affected Resources" list item, titled by
   * the object itself, with the ESXi host and cluster it sits under
   * listed beneath it.
   */
  private static getVMwareAffectedResourceEntry(input: {
    resource: VMwareResourceIdentity;
    vcenterName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: VMwareResourceIdentity = input.resource;

    const kind: string | undefined =
      MonitorCriteriaEvaluator.getVMwareAffectedResourceKind(resource);

    let name: MarkdownText = FeedMarkdown.empty();
    let showHost: boolean = false;

    switch (kind) {
      case "Virtual Machine":
        /*
         * The VM's display name, falling back to its instance UUID
         * (`vcenter.vm.id`) when the receiver stamped no name. The Host
         * detail is the ESXi host the VM is running on.
         */
        name = AffectedResourceList.code(resource.vmName || resource.vmId);
        showHost = true;
        break;
      case "Resource Pool":
        /*
         * Pool names are only unique within a parent, so the inventory
         * path is shown next to the name. The Host detail is the owner
         * host for a pool on a standalone ESXi host (pools under a
         * cluster show the cluster).
         */
        name = AffectedResourceList.codeWithId({
          name: resource.resourcePoolName,
          id: resource.resourcePoolPath,
        });
        showHost = true;
        break;
      case "Host":
        // The host IS the resource; a "Host:" detail would repeat it.
        name = AffectedResourceList.code(resource.hostName);
        break;
      case "Datastore":
        name = AffectedResourceList.code(resource.datastoreName);
        break;
      case "Cluster":
        name = AffectedResourceList.code(resource.clusterName);
        break;
      case "Datacenter":
        name = AffectedResourceList.code(resource.datacenterName);
        break;
      default:
        break;
    }

    const details: Array<AffectedResourceListDetail> = [];

    if (showHost && resource.hostName) {
      details.push({
        label: "Host",
        value: AffectedResourceList.code(resource.hostName),
      });
    }

    if (kind !== "Cluster" && resource.clusterName) {
      details.push({
        label: "Cluster",
        value: AffectedResourceList.code(resource.clusterName),
      });
    }

    if (!kind || name.isEmpty()) {
      // No vSphere identity on the series — it describes the vCenter as a whole.
      return {
        kind: "vCenter",
        name: AffectedResourceList.code(input.vcenterName),
        value: input.value,
        details: details,
      };
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildVMwareRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    // vCenter context
    const vmwareMonitor: MonitorStepVMwareMonitor | undefined =
      input.monitorStep.data?.vmwareMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: VMwareResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.vmwareResourceBreakdowns,
        legacyBreakdown: metricResponse.vmwareResourceBreakdown,
        target: target,
      });

    const vcenterName: string =
      breakdown?.vcenterName || vmwareMonitor?.vcenterIdentifier || "Unknown";

    const sections: Array<MarkdownText> = [];

    if (vmwareMonitor || breakdown) {
      const vcenterDetails: Array<MarkdownText> = [];
      vcenterDetails.push(mdText`- vCenter: ${vcenterName}`);
      vcenterDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "vmware",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: vmwareMonitor?.metricViewConfig?.queryConfigs?.[0]
            ?.metricQueryData?.filterData?.metricName as string | undefined,
        }),
      );

      /*
       * The worker maps each resource filter to an equality on the
       * matching `resource.vcenter.*` attribute; surface the same
       * filters so the incident shows WHAT was scoped.
       */
      if (vmwareMonitor?.resourceFilters?.datacenterName) {
        vcenterDetails.push(
          mdText`- Datacenter Filter: ${vmwareMonitor.resourceFilters.datacenterName}`,
        );
      }

      if (vmwareMonitor?.resourceFilters?.clusterName) {
        vcenterDetails.push(
          mdText`- Cluster Filter: ${vmwareMonitor.resourceFilters.clusterName}`,
        );
      }

      if (vmwareMonitor?.resourceFilters?.hostName) {
        vcenterDetails.push(
          mdText`- Host Filter: ${vmwareMonitor.resourceFilters.hostName}`,
        );
      }

      if (vmwareMonitor?.resourceFilters?.vmName) {
        vcenterDetails.push(
          mdText`- Virtual Machine Filter: ${vmwareMonitor.resourceFilters.vmName}`,
        );
      }

      if (vmwareMonitor?.resourceFilters?.datastoreName) {
        vcenterDetails.push(
          mdText`- Datastore Filter: ${vmwareMonitor.resourceFilters.datastoreName}`,
        );
      }

      if (vmwareMonitor?.resourceFilters?.resourcePoolPath) {
        vcenterDetails.push(
          mdText`- Resource Pool Filter: ${vmwareMonitor.resourceFilters.resourcePoolPath}`,
        );
      }

      vcenterDetails.push(
        ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
      );

      sections.push(
        mdText`**vCenter Details**\n${FeedMarkdown.join(vcenterDetails, "\n")}`,
      );
    }

    // Affected resources: a ranked list of object, host and cluster
    let renderedBreakdownList: boolean = false;

    /*
     * The objects the matched criteria breached, worst first, top 10. For
     * count metrics filtered to an unhealthy state
     * (`vcenter.datacenter.host.count{status=red}`) the non-zero rows ARE
     * the objects with a problem.
     */
    const rows: Array<PlatformAffectedRow<VMwareResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        VMwareResourceIdentity,
        VMwareAffectedResource
      >({
        platform: "vmware",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: VMwareResourceIdentity): boolean => {
          return Boolean(
            MonitorCriteriaEvaluator.getVMwareAffectedResourceKind(identity),
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
          criteriaInstance: input.criteriaInstance,
        }),
        toIdentity: PlatformResourceIdentity.vmware,
        withContext: PlatformResourceIdentity.withVMwareContext,
      });

    /*
     * Skip the list when no row carries any identity attribute — it
     * would add nothing. Every vcenter-receiver series carries at
     * least `vcenter.datacenter.name`, so this only trips on a
     * breakdown the worker could not attribute at all.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<VMwareResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            MonitorCriteriaEvaluator.getVMwareAffectedResourceKind(
              row.identity,
            ),
        );
      },
    );

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Resources",
          overflowNoun: "affected resources",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<VMwareResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getVMwareAffectedResourceEntry({
                      resource: row.identity,
                      vcenterName: vcenterName,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    });
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  /*
   * One Docker Swarm task as an "Affected Tasks" list item, with the
   * service it belongs to and the node it is scheduled on beneath it.
   */
  private static getDockerSwarmAffectedResourceEntry(input: {
    resource: DockerSwarmResourceIdentity;
    clusterName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: DockerSwarmResourceIdentity = input.resource;

    let kind: string = "Cluster";
    let name: MarkdownText = AffectedResourceList.code(input.clusterName);

    if (resource.containerName) {
      kind = "Task";
      name = AffectedResourceList.code(resource.containerName);
    } else if (resource.serviceName) {
      kind = "Service";
      name = AffectedResourceList.code(resource.serviceName);
    } else if (resource.nodeName) {
      kind = "Node";
      name = AffectedResourceList.code(resource.nodeName);
    }

    const details: Array<AffectedResourceListDetail> = [];

    if (resource.serviceName && kind !== "Service") {
      details.push({
        label: "Service",
        value: AffectedResourceList.code(resource.serviceName),
      });
    }

    if (resource.nodeName && kind !== "Node") {
      details.push({
        label: "Node",
        value: AffectedResourceList.code(resource.nodeName),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildDockerSwarmRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    // Docker Swarm cluster context
    const dockerSwarmMonitor: MonitorStepDockerSwarmMonitor | undefined =
      input.monitorStep.data?.dockerSwarmMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: DockerSwarmResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.dockerSwarmResourceBreakdowns,
        legacyBreakdown: metricResponse.dockerSwarmResourceBreakdown,
        target: target,
      });

    const clusterName: string =
      breakdown?.clusterName ||
      dockerSwarmMonitor?.clusterIdentifier ||
      "Unknown";

    const sections: Array<MarkdownText> = [];

    if (dockerSwarmMonitor || breakdown) {
      const clusterDetails: Array<MarkdownText> = [];
      clusterDetails.push(mdText`- Cluster: ${clusterName}`);
      clusterDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "dockerSwarm",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: dockerSwarmMonitor?.metricViewConfig
            ?.queryConfigs?.[0]?.metricQueryData?.filterData?.metricName as
            | string
            | undefined,
        }),
      );

      if (dockerSwarmMonitor?.resourceFilters?.serviceName) {
        clusterDetails.push(
          mdText`- Service Filter: ${dockerSwarmMonitor.resourceFilters.serviceName}`,
        );
      }

      if (dockerSwarmMonitor?.resourceFilters?.nodeName) {
        clusterDetails.push(
          mdText`- Node Filter: ${dockerSwarmMonitor.resourceFilters.nodeName}`,
        );
      }

      if (dockerSwarmMonitor?.resourceFilters?.containerName) {
        clusterDetails.push(
          mdText`- Container Name Filter: ${dockerSwarmMonitor.resourceFilters.containerName}`,
        );
      }

      if (dockerSwarmMonitor?.resourceFilters?.containerImage) {
        clusterDetails.push(
          mdText`- Container Image Filter: ${dockerSwarmMonitor.resourceFilters.containerImage}`,
        );
      }

      clusterDetails.push(
        ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
      );

      sections.push(
        mdText`**Docker Swarm Cluster Details**\n${FeedMarkdown.join(clusterDetails, "\n")}`,
      );
    }

    // Affected tasks: a ranked list of task, service and node
    let renderedBreakdownList: boolean = false;

    /*
     * The tasks the matched criteria breached, worst first, top 10. The
     * task-down template fires on `container.uptime < 60`, so the worst
     * task is the one with the LOWEST uptime; the old `> 0`,
     * highest-first list put the healthiest, longest-running tasks at the
     * top and pushed the restarting one off the end.
     */
    const rows: Array<PlatformAffectedRow<DockerSwarmResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        DockerSwarmResourceIdentity,
        DockerSwarmAffectedResource
      >({
        platform: "dockerSwarm",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: DockerSwarmResourceIdentity): boolean => {
          return Boolean(
            identity.containerName || identity.serviceName || identity.nodeName,
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
          criteriaInstance: input.criteriaInstance,
        }),
        toIdentity: PlatformResourceIdentity.dockerSwarm,
        withContext: PlatformResourceIdentity.withDockerSwarmContext,
      });

    /*
     * Skip the list when no row carries any identity label
     * (cluster-wide series) — it would add nothing.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<DockerSwarmResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            row.identity.containerName ||
            row.identity.serviceName ||
            row.identity.nodeName,
        );
      },
    );

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Tasks",
          overflowNoun: "affected tasks",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<DockerSwarmResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getDockerSwarmAffectedResourceEntry(
                      {
                        resource: row.identity,
                        clusterName: clusterName,
                        value:
                          MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                      },
                    );
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  /*
   * Which rows of an affected-resources list actually BREACHED.
   *
   * The blanket `metricValue > 0` below is right for every count- or
   * level-style criteria ("> 0 active health checks", "> 85 % used"), but
   * it is exactly backwards for the availability signals: the Ceph OSD
   * Down / OSD Out / Quorum Degraded criteria fire on `< 1` over
   * ceph_osd_up / ceph_osd_in / ceph_mon_quorum_status, so the ZERO rows
   * are the down daemons. Dropping them rendered a list of the HEALTHY
   * daemons under an incident that tells the reader to "check the root
   * cause for the affected ceph_daemon label".
   *
   * Invert only for a criteria that fires when the metric FALLS.
   * Everything else — every `> 0` health check, PG count, latency and
   * capacity ratio, and (by default) every `= 0` recovery criteria —
   * keeps the existing `> 0`, worst-highest-first list byte for byte.
   *
   * `floorEqualityFiresOnFall` additionally counts a FIRING `= 0` (or
   * below) as a fall. Kubernetes needs it: k8s-etcd-no-leader fires on
   * `= 0` over etcd_server_has_leader, and zero is the floor of that
   * metric, so the only way to reach it is down. (k8s-node-not-ready
   * fires on `< 1`, a plain fall: k8s.node.condition_ready is 1 for
   * Ready, 0 for NotReady and -1 for Unknown, the value a node that went
   * down ends up reporting.) It is gated on the criteria opening
   * an incident or alert because the same `= 0` is also how the restart,
   * failed-pod and unavailable-replica templates express RECOVERY, and
   * that all-clear must not become a list of healthy zero rows. Ceph
   * leaves it off: all of its `= 0` criteria are recoveries.
   */
  private static getAffectedResourceBreachPredicate(input: {
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    floorEqualityFiresOnFall?: boolean | undefined;
  }): AffectedResourceBreachPredicate {
    /*
     * Thresholds read exactly as the criteria evaluation reads them. The
     * dashboard's criteria form saves the threshold as a string ("60"), so
     * a `typeof === "number"` test dropped every filter a user had edited
     * and quietly put their criteria back on the `> 0`, highest-first rule.
     */
    const metricFilters: Array<{ filter: CriteriaFilter; threshold: number }> =
      (input.criteriaInstance?.data?.filters || [])
        .filter((f: CriteriaFilter) => {
          return f.checkOn === CheckOn.MetricValue;
        })
        .map((f: CriteriaFilter) => {
          return {
            filter: f,
            threshold: CompareCriteria.convertMetricThresholdToNumber(
              f.value,
            ) as number,
          };
        })
        .filter((f: { filter: CriteriaFilter; threshold: number | null }) => {
          return f.threshold !== null;
        });

    const opensIncidentOrAlert: boolean =
      input.criteriaInstance?.data?.createIncidents === true ||
      input.criteriaInstance?.data?.createAlerts === true;

    const firesWhenMetricFalls: boolean =
      metricFilters.length > 0 &&
      metricFilters.every(
        (f: { filter: CriteriaFilter; threshold: number }) => {
          if (
            f.filter.filterType === FilterType.LessThan ||
            f.filter.filterType === FilterType.LessThanOrEqualTo
          ) {
            return true;
          }

          return (
            input.floorEqualityFiresOnFall === true &&
            opensIncidentOrAlert &&
            f.filter.filterType === FilterType.EqualTo &&
            f.threshold <= 0
          );
        },
      );

    /*
     * A firing criteria that asks for one exact, non-zero value —
     * k8s-pod-pending fires on phase `= 1` (Pending) — lists exactly the
     * rows that were at that value. The `> 0` rule below listed every pod
     * with a phase, which is all of them, led by the one with the highest
     * code (Unknown), and sent the reader to `kubectl describe` the wrong
     * pod.
     *
     * A row was at the value if either end of its window was: pod-pending
     * watches the phase at its Min (a pod that has since started Running
     * still breached), a memory-pressure `= 1` watches the Max. `= 0` stays
     * with the floor rule above, which each platform opts into.
     */
    const exactValues: Array<number> = metricFilters.map(
      (f: { filter: CriteriaFilter; threshold: number }) => {
        return f.threshold;
      },
    );

    const firesOnExactValue: boolean =
      !firesWhenMetricFalls &&
      opensIncidentOrAlert &&
      metricFilters.length > 0 &&
      metricFilters.every(
        (f: { filter: CriteriaFilter; threshold: number }) => {
          return f.filter.filterType === FilterType.EqualTo && f.threshold > 0;
        },
      );

    if (firesOnExactValue) {
      return {
        matches: (value: number): boolean => {
          return exactValues.includes(value);
        },
        worstIsLowest: false,
        pickEnd: (ends: {
          highest: number;
          lowest: number;
        }): "highest" | "lowest" => {
          return exactValues.includes(ends.highest) ? "highest" : "lowest";
        },
      };
    }

    /*
     * A criteria that fires when the metric RISES lists the rows past its
     * threshold. The blanket `> 0` listed every resource with any value at
     * all — the healthy nodes at 50% under a "> 90%" alert. When no single
     * row is past it (the criteria compared a sum or an average across
     * resources) the list still falls back to the non-zero rows.
     */
    const firesWhenMetricRises: boolean =
      metricFilters.length > 0 &&
      metricFilters.every(
        (f: { filter: CriteriaFilter; threshold: number }) => {
          return (
            f.filter.filterType === FilterType.GreaterThan ||
            f.filter.filterType === FilterType.GreaterThanOrEqualTo
          );
        },
      );

    const isNonZero: (value: number) => boolean = (value: number): boolean => {
      return value > 0;
    };

    if (firesWhenMetricRises && !firesWhenMetricFalls) {
      return {
        matches: (value: number): boolean => {
          return metricFilters.some(
            (f: { filter: CriteriaFilter; threshold: number }) => {
              return f.filter.filterType === FilterType.GreaterThan
                ? value > f.threshold
                : value >= f.threshold;
            },
          );
        },
        worstIsLowest: false,
        fallbackMatches: isNonZero,
      };
    }

    if (!firesWhenMetricFalls) {
      return {
        matches: isNonZero,
        worstIsLowest: false,
      };
    }

    return {
      matches: (value: number): boolean => {
        return metricFilters.some(
          (f: { filter: CriteriaFilter; threshold: number }) => {
            if (f.filter.filterType === FilterType.EqualTo) {
              return value === f.threshold;
            }

            return f.filter.filterType === FilterType.LessThan
              ? value < f.threshold
              : value <= f.threshold;
          },
        );
      },
      /*
       * A criteria that fires when the metric falls ranks the smallest
       * value worst, so "worst first" is ascending here.
       */
      worstIsLowest: true,
    };
  }

  /*
   * One Ceph daemon or pool as an "Affected Resources" list item, with
   * the pool and host it belongs to beneath it.
   */
  private static getCephAffectedResourceEntry(input: {
    resource: CephResourceIdentity;
    clusterName: string;
    metricName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: CephResourceIdentity = input.resource;

    /*
     * The worker stores every series' `name` label as poolName, but only
     * ceph_pool_metadata's `name` is a pool — and that series always
     * carries pool_id too. On ceph_health_detail, `name` is the health
     * check (RECENT_CRASH, OSD_NEARFULL, ...), and titling it "Pool" told
     * the reader a pool called OSD_NEARFULL was the problem. So a name is
     * treated as a pool only when it arrives with a pool id.
     */
    const pool: MarkdownText = resource.poolId
      ? AffectedResourceList.codeWithId({
          name: resource.poolName,
          id: resource.poolId,
        })
      : FeedMarkdown.empty();

    const otherName: MarkdownText = resource.poolId
      ? FeedMarkdown.empty()
      : AffectedResourceList.code(resource.poolName);

    const otherNameKind: string =
      input.metricName === "ceph_health_detail" ? "Health Check" : "Resource";

    let kind: string = "Cluster";
    let name: MarkdownText = AffectedResourceList.code(input.clusterName);

    if (resource.daemon) {
      kind = "Daemon";
      name = AffectedResourceList.code(resource.daemon);
    } else if (!pool.isEmpty()) {
      kind = "Pool";
      name = pool;
    } else if (!otherName.isEmpty()) {
      kind = otherNameKind;
      name = otherName;
    } else if (resource.hostname) {
      kind = "Host";
      name = AffectedResourceList.code(resource.hostname);
    }

    const details: Array<AffectedResourceListDetail> = [];

    if (!pool.isEmpty() && name.toString() !== pool.toString()) {
      details.push({ label: "Pool", value: pool });
    }

    if (!otherName.isEmpty() && name.toString() !== otherName.toString()) {
      details.push({
        label: otherNameKind === "Resource" ? "Name" : otherNameKind,
        value: otherName,
      });
    }

    if (resource.hostname && kind !== "Host") {
      details.push({
        label: "Host",
        value: AffectedResourceList.code(resource.hostname),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildCephRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    // Ceph cluster context
    const cephMonitor: MonitorStepCephMonitor | undefined =
      input.monitorStep.data?.cephMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: CephResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.cephResourceBreakdowns,
        legacyBreakdown: metricResponse.cephResourceBreakdown,
        target: target,
      });

    const clusterName: string =
      breakdown?.clusterName || cephMonitor?.clusterIdentifier || "Unknown";

    const sections: Array<MarkdownText> = [];

    if (cephMonitor || breakdown) {
      const clusterDetails: Array<MarkdownText> = [];
      clusterDetails.push(mdText`- Cluster: ${clusterName}`);
      clusterDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "ceph",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: cephMonitor?.metricViewConfig?.queryConfigs?.[0]
            ?.metricQueryData?.filterData?.metricName as string | undefined,
        }),
      );

      if (cephMonitor?.resourceFilters?.osdId) {
        clusterDetails.push(
          mdText`- OSD Filter: ${cephMonitor.resourceFilters.osdId}`,
        );
      }

      if (cephMonitor?.resourceFilters?.poolId) {
        clusterDetails.push(
          mdText`- Pool ID Filter: ${cephMonitor.resourceFilters.poolId}`,
        );
      }

      clusterDetails.push(
        ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
      );

      sections.push(
        mdText`**Ceph Cluster Details**\n${FeedMarkdown.join(clusterDetails, "\n")}`,
      );
    }

    // Affected resources: a ranked list of daemon, pool and host
    let renderedBreakdownList: boolean = false;

    /*
     * Keep the rows that satisfy the criteria that just matched, worst
     * first, top 10 — NOT simply the non-zero rows. For ceph_osd_up /
     * ceph_osd_in / ceph_mon_quorum_status the criteria is `< 1`, so
     * the zero rows are the whole point of the incident.
     */
    const rows: Array<PlatformAffectedRow<CephResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        CephResourceIdentity,
        CephAffectedResource
      >({
        platform: "ceph",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: CephResourceIdentity): boolean => {
          return Boolean(
            identity.daemon ||
              identity.poolId ||
              identity.poolName ||
              identity.hostname,
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
          criteriaInstance: input.criteriaInstance,
        }),
        toIdentity: PlatformResourceIdentity.ceph,
        withContext: PlatformResourceIdentity.withCephContext,
      });

    /*
     * Skip the list when no row carries any identity label
     * (cluster-wide series like ceph_health_status) — it would add
     * nothing.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<CephResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            row.identity.daemon ||
            row.identity.poolId ||
            row.identity.poolName ||
            row.identity.hostname,
        );
      },
    );

    /*
     * Which metric the rows are about, for the entry's "Health Check"
     * titling: the criteria's own query, else the breakdown's.
     */
    const rowsMetricName: string =
      MonitorCriteriaEvaluator.getAnalysisMetricName(target) ||
      breakdown?.metricName ||
      "";

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Resources",
          overflowNoun: "affected resources",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<CephResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getCephAffectedResourceEntry({
                      resource: row.identity,
                      clusterName: clusterName,
                      metricName: rowsMetricName,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    });
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  /*
   * The kind of object the `name` label of a storage array metric names,
   * from the metric's family on its platform
   * (StorageArrayPlatform.metricFamilies): a volume family's series name
   * volumes, a file system family's file systems, and so on. Null for a
   * family whose `name` is no inventory object (a volume group) or that
   * no platform describes.
   */
  private static getStorageArrayObjectKind(
    metricName: string,
    storageSystem?: string | null | undefined,
  ): StorageArrayResourceKind | null {
    return StorageArrayPlatformRegistry.getObjectKindForMetricName(
      metricName,
      storageSystem,
    ) as StorageArrayResourceKind | null;
  }

  /*
   * One storage array object as an "Affected Resources" list item: an open
   * alert, a hardware component or drive, a pod's replica link, a host, or
   * the object the metric's `name` label names (a volume, file system,
   * bucket, ...). A series with no object label at all is array-wide, so it
   * is titled by the array.
   */
  private static getStorageArrayAffectedResourceEntry(input: {
    resource: StorageArrayResourceIdentity;
    arrayName: string;
    metricName: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: StorageArrayResourceIdentity = input.resource;
    const objectKind: StorageArrayResourceKind | null =
      MonitorCriteriaEvaluator.getStorageArrayObjectKind(input.metricName);

    let kind: string = "Storage Array";
    let name: MarkdownText = AffectedResourceList.code(input.arrayName);

    if (resource.alertSummary) {
      kind = "Alert";
      name = AffectedResourceList.code(resource.alertSummary);
    } else if (resource.componentName) {
      kind =
        objectKind === StorageArrayResourceKind.Drive
          ? StorageArrayResourceKindUtil.getSingularLabel(
              StorageArrayResourceKind.Drive,
            )
          : StorageArrayResourceKindUtil.getSingularLabel(
              StorageArrayResourceKind.Hardware,
            );
      name = AffectedResourceList.code(resource.componentName);
    } else if (resource.podName) {
      kind = StorageArrayResourceKindUtil.getSingularLabel(
        StorageArrayResourceKind.Pod,
      );
      name = AffectedResourceList.code(resource.podName);
    } else if (resource.hostName) {
      kind = StorageArrayResourceKindUtil.getSingularLabel(
        StorageArrayResourceKind.Host,
      );
      name = AffectedResourceList.code(resource.hostName);
    } else if (resource.objectName) {
      /*
       * A kind's word, as English reads it: an ONTAP aggregate's label is a
       * key that names its meaning (Common/Types/MeaningKeys).
       */
      kind = objectKind
        ? withMeaningKeyAsItsWord(
            StorageArrayResourceKindUtil.getSingularLabel(objectKind),
          )
        : "Object";
      name = AffectedResourceList.code(resource.objectName);
    }

    const details: Array<AffectedResourceListDetail> = [];

    if (resource.alertSummary && resource.componentName) {
      details.push({
        label: "Component",
        value: AffectedResourceList.code(resource.componentName),
      });
    }

    if (resource.componentType) {
      details.push({
        label: "Component Type",
        value: AffectedResourceList.code(resource.componentType),
      });
    }

    if (
      resource.hostName &&
      name !== AffectedResourceList.code(resource.hostName)
    ) {
      details.push({
        label: "Host",
        value: AffectedResourceList.code(resource.hostName),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildStorageArrayRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    // Storage array context
    const storageArrayMonitor: MonitorStepStorageArrayMonitor | undefined =
      input.monitorStep.data?.storageArrayMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: StorageArrayResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.storageArrayResourceBreakdowns,
        target: target,
      });

    const arrayName: string =
      breakdown?.arrayName || storageArrayMonitor?.arrayIdentifier || "Unknown";

    const sections: Array<MarkdownText> = [];

    if (storageArrayMonitor || breakdown) {
      const arrayDetails: Array<MarkdownText> = [];
      arrayDetails.push(mdText`- Storage Array: ${arrayName}`);

      if (storageArrayMonitor?.storageSystem) {
        arrayDetails.push(
          mdText`- Platform: ${StorageSystemUtil.getDisplayName(
            storageArrayMonitor.storageSystem,
          )}`,
        );
      }

      arrayDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "storageArray",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: storageArrayMonitor?.metricViewConfig
            ?.queryConfigs?.[0]?.metricQueryData?.filterData?.metricName as
            | string
            | undefined,
        }),
      );

      const filterLabels: Record<keyof StorageArrayResourceFilters, string> = {
        volumeName: "Volume Filter",
        hostName: "Host Filter",
        podName: "Pod Filter",
        componentName: "Component Filter",
        fileSystemName: "File System Filter",
        bucketName: "Bucket Filter",
      };

      for (const filterKey of Object.keys(filterLabels) as Array<
        keyof StorageArrayResourceFilters
      >) {
        const filterValue: unknown =
          storageArrayMonitor?.resourceFilters?.[filterKey];

        if (typeof filterValue === "string" && filterValue.trim()) {
          // A filter is text the monitor's author typed.
          arrayDetails.push(
            mdText`- ${filterLabels[filterKey]}: ${filterValue.trim()}`,
          );
        }
      }

      arrayDetails.push(
        ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
      );

      sections.push(
        mdText`**Storage Array Details**\n${FeedMarkdown.join(arrayDetails, "\n")}`,
      );
    }

    // Affected resources: a ranked list of the array's objects
    let renderedBreakdownList: boolean = false;

    /*
     * Keep the rows that satisfy the criteria that just matched, worst
     * first, top 10 — NOT simply the non-zero rows. A component whose
     * health series reads 1 while healthy fires on `< 1` (a FlashBlade's
     * hardware), so its zero rows are the whole point of the incident.
     */
    const rows: Array<
      PlatformAffectedRow<StorageArrayResourceIdentity>
    > | null = MonitorCriteriaEvaluator.getPlatformAffectedRows<
      StorageArrayResourceIdentity,
      StorageArrayAffectedResource
    >({
      platform: "storageArray",
      perSeriesMatches: input.perSeriesMatches,
      namesObject: (identity: StorageArrayResourceIdentity): boolean => {
        return Boolean(
          identity.objectName ||
            identity.hostName ||
            identity.componentName ||
            identity.podName ||
            identity.alertSummary,
        );
      },
      metricResponse: metricResponse,
      monitorStep: input.monitorStep,
      target: target,
      breakdown: breakdown,
      breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
        criteriaInstance: input.criteriaInstance,
      }),
      toIdentity: PlatformResourceIdentity.storageArray,
      withContext: PlatformResourceIdentity.withStorageArrayContext,
    });

    /*
     * Skip the list when no row carries any object label (array-wide
     * series like the array's capacity used) — it would add nothing.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<StorageArrayResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            row.identity.objectName ||
            row.identity.hostName ||
            row.identity.componentName ||
            row.identity.podName ||
            row.identity.alertSummary,
        );
      },
    );

    /*
     * Which metric the rows are about, for titling a `name` label: the
     * criteria's own query, else the breakdown's.
     */
    const rowsMetricName: string =
      MonitorCriteriaEvaluator.getAnalysisMetricName(target) ||
      breakdown?.metricName ||
      "";

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Resources",
          overflowNoun: "affected resources",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<StorageArrayResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getStorageArrayAffectedResourceEntry(
                      {
                        resource: row.identity,
                        arrayName: arrayName,
                        metricName: rowsMetricName,
                        value:
                          MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                      },
                    );
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  /*
   * What kind of an XCP-ng pool's object a row is, from the `xcp_ng.scope`
   * ingest stamps on each of its datapoints, and the name label of that
   * kind.
   */
  private static getXcpNgObjectKind(resource: XcpNgResourceIdentity): {
    kind: string;
    name: string | undefined;
  } {
    switch (resource.scope) {
      case XcpNgScope.Host:
        return { kind: "Host", name: resource.hostName };
      case XcpNgScope.VM:
        return { kind: "VM", name: resource.vmName };
      case XcpNgScope.StorageRepository:
        return {
          kind: "Storage Repository",
          name: resource.storageRepositoryName,
        };
      case XcpNgScope.VDI:
        return { kind: "Virtual Disk", name: resource.vdiName };
      case XcpNgScope.Xostor:
        return { kind: "XOSTOR", name: resource.storageRepositoryName };
      case XcpNgScope.Pool:
        return { kind: "Pool", name: undefined };
      default:
        break;
    }

    // A monitor grouped by Xen Orchestra's labels names no scope.
    if (resource.vdiName) {
      return { kind: "Virtual Disk", name: resource.vdiName };
    }

    if (resource.vmName) {
      return { kind: "VM", name: resource.vmName };
    }

    if (resource.storageRepositoryName) {
      return {
        kind: "Storage Repository",
        name: resource.storageRepositoryName,
      };
    }

    if (resource.hostName) {
      return { kind: "Host", name: resource.hostName };
    }

    return { kind: "Object", name: undefined };
  }

  /*
   * One object of an XCP-ng pool as an "Affected Resources" list item:
   * what it is (a host, a VM, a storage repository, a virtual disk), its
   * name next to its UUID, and where it sits.
   */
  private static getXcpNgAffectedResourceEntry(input: {
    resource: XcpNgResourceIdentity;
    poolIdentifier: string;
    value: MarkdownValue;
  }): AffectedResourceListEntry {
    const resource: XcpNgResourceIdentity = input.resource;
    const object: { kind: string; name: string | undefined } =
      MonitorCriteriaEvaluator.getXcpNgObjectKind(resource);

    let kind: string = object.kind;
    let name: MarkdownText =
      resource.scope === XcpNgScope.Pool
        ? FeedMarkdown.empty()
        : AffectedResourceList.codeWithId({
            name: object.name,
            id: resource.objectId,
          });

    if (name.isEmpty()) {
      // Nothing narrower than the pool: a series for all of it.
      kind = "Pool";
      name = AffectedResourceList.code(input.poolIdentifier);
    }

    const details: Array<AffectedResourceListDetail> = [];

    // Where a VM runs, and what a virtual disk belongs to.
    if (resource.hostName && kind !== "Host" && kind !== "Pool") {
      details.push({
        label: "Host",
        value: AffectedResourceList.code(resource.hostName),
      });
    }

    if (resource.vmName && kind !== "VM" && kind !== "Pool") {
      details.push({
        label: "VM",
        value: AffectedResourceList.code(resource.vmName),
      });
    }

    if (
      resource.storageRepositoryName &&
      kind !== "Storage Repository" &&
      kind !== "XOSTOR" &&
      kind !== "Pool"
    ) {
      details.push({
        label: "Storage Repository",
        value: AffectedResourceList.code(resource.storageRepositoryName),
      });
    }

    return {
      kind: kind,
      name: name,
      value: input.value,
      details: details,
    };
  }

  private static buildXcpNgRootCauseContext(input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
    criteriaInstance?: MonitorCriteriaInstance | undefined;
    perSeriesMatches?: Array<PerSeriesCriteriaMatch> | undefined;
  }): MarkdownText | null {
    const metricResponse: MetricMonitorResponse =
      input.dataToProcess as MetricMonitorResponse;

    // XCP-ng pool context
    const xcpNgMonitor: MonitorStepXcpNgMonitor | undefined =
      input.monitorStep.data?.xcpNgMonitor;

    const target: CriteriaMetricTarget | null =
      MonitorCriteriaEvaluator.resolveCriteriaMetricTarget({
        criteriaInstance: input.criteriaInstance,
        monitorStep: input.monitorStep,
        metricResponse: metricResponse,
      });

    const breakdown: XcpNgResourceBreakdown | undefined =
      MonitorCriteriaEvaluator.selectPlatformBreakdown({
        breakdowns: metricResponse.xcpNgResourceBreakdowns,
        target: target,
      });

    const poolIdentifier: string =
      breakdown?.poolIdentifier ||
      (typeof xcpNgMonitor?.poolIdentifier === "string"
        ? xcpNgMonitor.poolIdentifier.trim()
        : "") ||
      "Unknown";

    const sections: Array<MarkdownText> = [];

    if (xcpNgMonitor || breakdown) {
      const poolDetails: Array<MarkdownText> = [];
      poolDetails.push(mdText`- Pool: ${poolIdentifier}`);
      poolDetails.push(
        ...MonitorCriteriaEvaluator.describeCriteriaMetric({
          platform: "xcpNg",
          target: target,
          breakdown: breakdown,
          fallbackMetricName: xcpNgMonitor?.metricViewConfig?.queryConfigs?.[0]
            ?.metricQueryData?.filterData?.metricName as string | undefined,
        }),
      );

      const filterLabels: Record<keyof XcpNgResourceFilters, string> = {
        scope: "Scope Filter",
        xcpNgId: "Object Filter",
        hostName: "Host Filter",
      };

      for (const filterKey of Object.keys(filterLabels) as Array<
        keyof XcpNgResourceFilters
      >) {
        const filterValue: unknown = xcpNgMonitor?.resourceFilters?.[filterKey];

        if (typeof filterValue === "string" && filterValue.trim()) {
          // A filter is text the monitor's author typed.
          poolDetails.push(
            mdText`- ${filterLabels[filterKey]}: ${filterValue.trim()}`,
          );
        }
      }

      poolDetails.push(
        ...MonitorCriteriaEvaluator.describeDataLag(target?.dataLagMs),
      );

      sections.push(
        mdText`**XCP-ng Pool Details**\n${FeedMarkdown.join(poolDetails, "\n")}`,
      );
    }

    // Affected resources: a ranked list of the pool's hosts, VMs and SRs
    let renderedBreakdownList: boolean = false;

    /*
     * The objects the matched criteria breached, worst first, top 10 - not
     * simply the non-zero rows. Host Offline fires on
     * `xcp_ng.host.running < 1`, so the zero rows ARE the halted hosts.
     */
    const rows: Array<PlatformAffectedRow<XcpNgResourceIdentity>> | null =
      MonitorCriteriaEvaluator.getPlatformAffectedRows<
        XcpNgResourceIdentity,
        XcpNgAffectedResource
      >({
        platform: "xcpNg",
        perSeriesMatches: input.perSeriesMatches,
        namesObject: (identity: XcpNgResourceIdentity): boolean => {
          return Boolean(
            identity.objectId ||
              identity.hostName ||
              identity.vmName ||
              identity.storageRepositoryName ||
              identity.vdiName,
          );
        },
        metricResponse: metricResponse,
        monitorStep: input.monitorStep,
        target: target,
        breakdown: breakdown,
        breach: MonitorCriteriaEvaluator.getAffectedResourceBreachPredicate({
          criteriaInstance: input.criteriaInstance,
        }),
        toIdentity: PlatformResourceIdentity.xcpNg,
        withContext: PlatformResourceIdentity.withXcpNgContext,
      });

    /*
     * Skip the list when no row names an object (pool-wide series such as
     * xcp_pool_connected) - it would add nothing.
     */
    const hasIdentity: boolean = (rows || []).some(
      (row: PlatformAffectedRow<XcpNgResourceIdentity>) => {
        return Boolean(
          row.seriesLabels ||
            row.identity.objectId ||
            row.identity.hostName ||
            row.identity.vmName ||
            row.identity.storageRepositoryName ||
            row.identity.vdiName,
        );
      },
    );

    if (rows && rows.length > 0 && hasIdentity) {
      sections.push(
        AffectedResourceList.render({
          heading: "Affected Resources",
          overflowNoun: "affected resources",
          totalCount: rows.length,
          entries: rows
            .slice(0, AffectedResourceList.MAX_ENTRIES)
            .map(
              (
                row: PlatformAffectedRow<XcpNgResourceIdentity>,
              ): AffectedResourceListEntry => {
                return row.seriesLabels
                  ? MonitorCriteriaEvaluator.getSeriesLabelEntry({
                      labels: row.seriesLabels,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    })
                  : MonitorCriteriaEvaluator.getXcpNgAffectedResourceEntry({
                      resource: row.identity,
                      poolIdentifier: poolIdentifier,
                      value:
                        MonitorCriteriaEvaluator.renderAffectedRowValue(row),
                    });
              },
            ),
        }),
      );
      renderedBreakdownList = true;
    }

    // Metric results summary (fallback context when no list rendered)
    if (
      !renderedBreakdownList &&
      metricResponse.metricResult &&
      metricResponse.metricResult.length > 0
    ) {
      const resultDetails: Array<MarkdownText> = [];

      for (const result of metricResponse.metricResult) {
        if (result.data && result.data.length > 0) {
          resultDetails.push(
            mdText`- ${result.data.length} metric data point(s) returned`,
          );
        }
      }

      if (resultDetails.length > 0) {
        sections.push(
          mdText`\n\n**Metric Summary**\n${FeedMarkdown.join(resultDetails, "\n")}`,
        );
      }
    }

    return sections.length > 0 ? FeedMarkdown.join(sections, "\n") : null;
  }

  private static buildKubernetesRootCauseAnalysis(input: {
    breakdown: KubernetesResourceBreakdown;
    topResource: KubernetesAffectedResource;
    /*
     * The top resource's value, already rendered in the unit the criteria
     * compared it in. Required when the value did not come from the raw
     * scan of `breakdown.metricName` — a formula's value is a percentage
     * although its numerator (the metric the branches below key on) is
     * bytes.
     */
    topResourceValue?: string | undefined;
    target?: CriteriaMetricTarget | null | undefined;
  }): MarkdownText | null {
    const { breakdown, topResource } = input;
    const metricName: string = breakdown.metricName;
    const lines: Array<MarkdownText> = [];

    /*
     * The pod, container, node and workload names come from the cluster's
     * own telemetry: each is shown as code (RootCauseList.code), and so is
     * every command that names one, so nothing in a name is read as Markdown,
     * as HTML or as a chat mention or link.
     */

    /*
     * The top resource's value, in the unit the catalog says the metric
     * is actually reported in.
     *
     * The three "is at N%" sentences below used to hardcode that percent
     * sign. Two of the three metrics they fire for are not percentages at
     * all — k8s.node.memory.usage and k8s.node.filesystem.usage are
     * `bytes`, so a node holding 8 GiB reported "memory usage is at
     * 8589934592.0%" — and the third, k8s.node.cpu.utilization, is the
     * kubeletstats cores gauge that four other places in this repo warn
     * is misnamed, so 1.4 cores in use read as "1.4% CPU utilization".
     */
    const topResourceValue: string =
      input.topResourceValue ||
      MonitorCriteriaEvaluator.formatPlatformMetricValue({
        platform: "kubernetes",
        metricName: metricName,
        metricUnit: breakdown.metricUnit,
        value: topResource.metricValue,
      });

    if (
      metricName === "k8s.container.restarts" ||
      metricName.includes("restart")
    ) {
      lines.push(
        mdText`Container restart count is elevated, indicating a potential CrashLoopBackOff condition.`,
      );
      if (topResource.containerName) {
        lines.push(
          mdText`The container ${RootCauseList.code(topResource.containerName)} in pod ${RootCauseList.code(topResource.podName || "unknown")} has restarted **${topResourceValue}** times.`,
        );
      }
      lines.push(
        mdText`Common causes: application crash on startup, misconfigured environment variables, missing dependencies, OOM (Out of Memory) kills, failed health checks, or missing config maps/secrets.`,
      );
      lines.push(
        mdText`Recommended actions: Check container logs with ${RootCauseList.code(`kubectl logs ${topResource.podName || "<pod-name>"} -c ${topResource.containerName || "<container>"} --previous`)} and inspect events with ${RootCauseList.code(`kubectl describe pod ${topResource.podName || "<pod-name>"}`)}.`,
      );
    } else if (metricName === "k8s.pod.phase") {
      /*
       * The second half of this condition used to be
       * `breakdown.attributes["k8s.pod.phase"] === "Pending"`, which could
       * never be true. `breakdown.attributes` is the QUERY's attribute map
       * (MonitorTelemetryMonitor stamps `resource.`-prefixed keys into it),
       * and no receiver or processor in the shipped agent emits a pod
       * phase attribute at all — the phase is the metric's VALUE
       * (1 = Pending ... 5 = Unknown). So this branch never ran and every
       * pod-phase alert fell through to the generic Kubernetes text.
       */
      lines.push(
        mdText`Pods are stuck in Pending phase and unable to be scheduled.`,
      );
      lines.push(
        mdText`Common causes: insufficient CPU/memory resources on nodes, node affinity/taint restrictions preventing scheduling, PersistentVolumeClaim pending, or resource quota exceeded.`,
      );
      if (topResource.podName) {
        lines.push(
          mdText`Recommended actions: Check scheduling events with ${RootCauseList.code(`kubectl describe pod ${topResource.podName}`)} and verify node resources with \`kubectl describe nodes\`.`,
        );
      }
    } else if (
      metricName === "k8s.node.condition_ready" ||
      (metricName.includes("node") && metricName.includes("condition"))
    ) {
      lines.push(
        mdText`One or more nodes have transitioned to a NotReady state.`,
      );
      if (topResource.nodeName) {
        lines.push(
          mdText`Node ${RootCauseList.code(topResource.nodeName)} is reporting NotReady (value: ${topResourceValue}).`,
        );
      }
      lines.push(
        mdText`Common causes: kubelet process failure, node resource exhaustion (disk pressure, memory pressure, PID pressure), network connectivity issues, or underlying VM/hardware failure.`,
      );
      lines.push(
        mdText`Recommended actions: Check node conditions with ${RootCauseList.code(`kubectl describe node ${topResource.nodeName || "<node-name>"}`)} and verify kubelet status on the node.`,
      );
    } else if (
      metricName === "k8s.node.cpu.utilization" ||
      /*
       * The numerator of the "High Node CPU Utilization" ratio template
       * (k8s.node.cpu.usage ÷ k8s.node.allocatable_cpu × 100), which is
       * what a formula criteria is analysed as.
       */
      metricName === "k8s.node.cpu.usage" ||
      /*
       * Node-scoped ONLY. The bare substring test used to swallow every
       * pod- and container-scoped CPU metric — `k8s.pod.cpu.utilization`,
       * and now `k8s.pod.cpu_limit_utilization` — and answer them with
       * "Node X is at N% CPU utilization... consider scaling the cluster",
       * directly contradicting the pod-limit template's own description,
       * which tells the reader NOT to add replicas, and naming a node for
       * a pod-scoped alert.
       */
      (metricName.startsWith("k8s.node.") &&
        metricName.includes("cpu") &&
        metricName.includes("utilization"))
    ) {
      lines.push(
        mdText`Node CPU utilization has exceeded the configured threshold.`,
      );
      if (topResource.nodeName) {
        lines.push(
          mdText`Node ${RootCauseList.code(topResource.nodeName)} is at **${topResourceValue}** CPU utilization.`,
        );
      }
      lines.push(
        mdText`Common causes: resource-intensive workloads, insufficient resource limits on pods, noisy neighbor pods consuming excessive CPU, or insufficient cluster capacity.`,
      );
      lines.push(
        mdText`Recommended actions: Identify top CPU consumers with \`kubectl top pods --all-namespaces --sort-by=cpu\` and consider scaling the cluster or adjusting pod resource limits.`,
      );
    } else if (
      metricName === "k8s.node.memory.usage" ||
      // What High Node Memory Utilization reads: memory in use, without page cache.
      metricName === "k8s.node.memory.working_set" ||
      // Node-scoped only — see the CPU branch above.
      (metricName.startsWith("k8s.node.") &&
        metricName.includes("memory") &&
        metricName.includes("usage"))
    ) {
      lines.push(
        mdText`Node memory utilization has exceeded the configured threshold.`,
      );
      if (topResource.nodeName) {
        lines.push(
          mdText`Node ${RootCauseList.code(topResource.nodeName)} memory usage is at **${topResourceValue}**.`,
        );
      }
      lines.push(
        mdText`Common causes: memory leaks in applications, insufficient memory limits on pods, too many pods scheduled on the node, or growing dataset sizes.`,
      );
      lines.push(
        mdText`Recommended actions: Check memory consumers with \`kubectl top pods --all-namespaces --sort-by=memory\` and review pod memory limits. Consider scaling the cluster or adding nodes with more memory.`,
      );
    } else if (
      /*
       * The k8s_cluster receiver has no unavailable-replicas series. The
       * replica-mismatch template is a formula (`desired - available`),
       * analysed as its first operand, k8s.deployment.desired, so it lands
       * in the generic branch below, which names the formula. What still
       * reaches this one is a custom monitor on an "unavailable" series
       * such as kube-state-metrics' `kube_deployment_status_replicas_unavailable`.
       */
      metricName.includes("unavailable")
    ) {
      lines.push(
        mdText`Deployment has unavailable replicas, indicating a mismatch between desired and available replicas.`,
      );
      if (topResource.workloadName) {
        lines.push(
          mdText`${topResource.workloadType || "Deployment"} ${RootCauseList.code(topResource.workloadName)} has **${topResourceValue}** unavailable replica(s).`,
        );
      }
      lines.push(
        mdText`Common causes: failed rolling update, image pull errors (wrong image tag or missing registry credentials), pod crash loops, insufficient cluster resources to schedule new pods, or PodDisruptionBudget blocking updates.`,
      );
      lines.push(
        mdText`Recommended actions: Check deployment rollout status with ${RootCauseList.code(`kubectl rollout status deployment/${topResource.workloadName || "<deployment>"}`)} and inspect pod events.`,
      );
    } else if (
      metricName === "k8s.job.failed_pods" ||
      (metricName.includes("job") && metricName.includes("fail"))
    ) {
      lines.push(mdText`Kubernetes Job has failed pods.`);
      if (topResource.workloadName) {
        lines.push(
          mdText`Job ${RootCauseList.code(topResource.workloadName)} has **${topResourceValue}** failed pod(s).`,
        );
      }
      lines.push(
        mdText`Common causes: application error or non-zero exit code, resource limits exceeded (OOMKilled), misconfigured command or arguments, missing environment variables, or timeout exceeded.`,
      );
      lines.push(
        mdText`Recommended actions: Check job status with ${RootCauseList.code(`kubectl describe job ${topResource.workloadName || "<job-name>"}`)} and review pod logs for the failed pod(s).`,
      );
    } else if (
      metricName === "k8s.node.filesystem.usage" ||
      metricName.includes("disk") ||
      metricName.includes("filesystem")
    ) {
      lines.push(
        mdText`Node disk/filesystem usage has exceeded the configured threshold.`,
      );
      if (topResource.nodeName) {
        lines.push(
          mdText`Node ${RootCauseList.code(topResource.nodeName)} filesystem usage is at **${topResourceValue}**.`,
        );
      }
      lines.push(
        mdText`Common causes: container image layers consuming disk space, excessive logging, large emptyDir volumes, or accumulation of unused container images.`,
      );
      lines.push(
        mdText`Recommended actions: Clean up unused images with \`docker system prune\` or \`crictl rmi --prune\`, check for large log files, and review PersistentVolumeClaim usage.`,
      );
    } else if (
      metricName === "k8s.daemonset.misscheduled_nodes" ||
      metricName.includes("daemonset")
    ) {
      lines.push(mdText`DaemonSet has misscheduled or unavailable nodes.`);
      if (topResource.workloadName) {
        lines.push(
          mdText`DaemonSet ${RootCauseList.code(topResource.workloadName)} has **${topResourceValue}** misscheduled node(s).`,
        );
      }
      lines.push(
        mdText`Common causes: node taints preventing scheduling, incorrect node selectors, or node affinity rules excluding certain nodes.`,
      );
      lines.push(
        mdText`Recommended actions: Check DaemonSet status with ${RootCauseList.code(`kubectl describe daemonset ${topResource.workloadName || "<daemonset>"}`)} and verify node labels and taints.`,
      );
    } else {
      /*
       * Generic Kubernetes context. It names what the criteria compared —
       * a formula by its legend and expression, since the metric the
       * branches above key on is only its numerator — and the worst
       * resource's value, so the reader does not have to find it in the
       * list above.
       */
      const target: CriteriaMetricTarget | null | undefined = input.target;

      if (target?.isFormula) {
        const formulaName: MarkdownText = target.displayName
          ? mdText`${target.displayName}`
          : RootCauseList.code(target.alias);
        const expression: MarkdownText = target.formulaExpression
          ? mdText` (${RootCauseList.code(target.formulaExpression)})`
          : FeedMarkdown.empty();
        lines.push(
          mdText`${formulaName}${expression} has breached the configured threshold.`,
        );
      } else {
        const friendlyName: MarkdownText =
          breakdown.metricFriendlyName &&
          breakdown.metricFriendlyName !== metricName
            ? mdText` (${breakdown.metricFriendlyName})`
            : FeedMarkdown.empty();
        lines.push(
          mdText`Kubernetes metric ${RootCauseList.code(metricName)}${friendlyName} has breached the configured threshold.`,
        );
      }
      if (topResource.podName) {
        lines.push(
          mdText`Most affected pod: ${RootCauseList.code(topResource.podName)} (**${topResourceValue}**)`,
        );
      } else if (topResource.workloadName) {
        lines.push(
          mdText`Most affected ${topResource.workloadType || "workload"}: ${RootCauseList.code(topResource.workloadName)} (**${topResourceValue}**)`,
        );
      }
      if (topResource.nodeName) {
        lines.push(
          topResource.podName
            ? mdText`Most affected node: ${RootCauseList.code(topResource.nodeName)}`
            : mdText`Most affected node: ${RootCauseList.code(topResource.nodeName)} (**${topResourceValue}**)`,
        );
      }
      lines.push(
        mdText`Recommended actions: Investigate the affected resources using \`kubectl describe\` and \`kubectl logs\` commands.`,
      );
    }

    return FeedMarkdown.join(lines, "\n");
  }

  /*
   * Where the check went, as a root cause - sent to email and chat - may say
   * it: the step's destination as it was configured, {{monitorSecrets.*}}
   * references as written, before the address the probe echoed back with
   * the secrets filled in; a password or a secret query value in it masked.
   */
  private static getMonitorDestinationString(input: {
    monitorStep: MonitorStep;
    probeResponse: ProbeMonitorResponse | null;
  }): string | null {
    const destination: string | null = input.monitorStep.data
      ?.monitorDestination
      ? MonitorCriteriaEvaluator.stringifyValue(
          input.monitorStep.data.monitorDestination,
        )
      : input.probeResponse?.monitorDestination
        ? MonitorCriteriaEvaluator.stringifyValue(
            input.probeResponse.monitorDestination,
          )
        : null;

    if (!destination) {
      return null;
    }

    return destination.indexOf("://") === -1
      ? destination
      : MonitorEvidenceRedaction.redactUrl(destination);
  }

  // The lines an answering NTP server adds to a root cause's response snapshot.
  public static getNtpResponseDetails(
    ntpResponse: NtpMonitorResponse,
  ): Array<MarkdownText> {
    const lines: Array<MarkdownText> = [
      mdText`- Synchronized: ${ntpResponse.isSynchronized ? "Yes" : "No"}`,
    ];

    if (ntpResponse.stratum !== undefined) {
      lines.push(
        mdText`- Stratum: ${NtpMonitorUtil.describeStratum(
          ntpResponse.stratum,
          ntpResponse.kissCode,
        )}`,
      );
    }

    if (ntpResponse.clockOffsetInMs !== undefined) {
      lines.push(
        mdText`- Clock Offset: ${NtpMonitorUtil.describeClockOffset(
          ntpResponse.clockOffsetInMs,
        )}`,
      );
    }

    if (ntpResponse.leapIndicator !== undefined) {
      lines.push(
        mdText`- Leap Indicator: ${ntpResponse.leapIndicator} (${NtpMonitorUtil.describeLeapIndicator(
          ntpResponse.leapIndicator,
        )})`,
      );
    }

    if (ntpResponse.referenceId) {
      lines.push(mdText`- Reference: ${ntpResponse.referenceId}`);
    }

    if (ntpResponse.rootDispersionInMs !== undefined) {
      lines.push(
        mdText`- Root Dispersion: ${NtpMonitorUtil.formatMilliseconds(
          ntpResponse.rootDispersionInMs,
        )}`,
      );
    }

    if (ntpResponse.serverAddress) {
      lines.push(mdText`- Server Address: ${ntpResponse.serverAddress}`);
    }

    return lines;
  }

  /*
   * The ICMP ping lines a Network Device poll adds to a root cause's response
   * snapshot (#11880): reachability, average RTT, packet loss, and a ping-only
   * failure cause when it differs from the poll's top-level cause.
   */
  public static getNetworkDevicePingResponseDetails(
    pingResponse: PingMonitorResponse,
    topLevelFailureCause?: string,
  ): Array<MarkdownText> {
    const isIcmpReachable: boolean =
      typeof pingResponse.isReachable === "boolean"
        ? pingResponse.isReachable
        : typeof pingResponse.packetLossPercent === "number" &&
          pingResponse.packetLossPercent < 100;

    const lines: Array<MarkdownText> = [
      mdText`- ICMP Reachability: ${isIcmpReachable ? "Reachable" : "Unreachable"}`,
    ];

    const avgRtt: string | null = MonitorCriteriaEvaluator.formatMilliseconds(
      pingResponse.avgRoundTripTimeInMs,
    );

    if (avgRtt) {
      lines.push(mdText`- ICMP Response Time: ${avgRtt}`);
    }

    if (
      typeof pingResponse.packetLossPercent === "number" &&
      Number.isFinite(pingResponse.packetLossPercent)
    ) {
      const formattedLoss: string = Number.isInteger(
        pingResponse.packetLossPercent,
      )
        ? String(pingResponse.packetLossPercent)
        : Number(pingResponse.packetLossPercent.toFixed(2)).toString();

      lines.push(mdText`- Packet Loss: ${formattedLoss}%`);
    }

    const pingFailureCause: string = (pingResponse.failureCause || "").trim();
    const topFailureCause: string = (topLevelFailureCause || "").trim();

    if (pingFailureCause && pingFailureCause !== topFailureCause) {
      lines.push(mdText`- Ping Error: ${pingFailureCause}`);
    }

    return lines;
  }

  private static getMonitorPortString(input: {
    monitorStep: MonitorStep;
    probeResponse: ProbeMonitorResponse | null;
  }): string | null {
    if (input.probeResponse?.monitorDestinationPort) {
      return MonitorCriteriaEvaluator.stringifyValue(
        input.probeResponse.monitorDestinationPort,
      );
    }

    if (input.monitorStep.data?.monitorDestinationPort) {
      return MonitorCriteriaEvaluator.stringifyValue(
        input.monitorStep.data.monitorDestinationPort,
      );
    }

    return null;
  }

  private static getRequestMethodString(input: {
    monitor: Monitor;
    monitorStep: MonitorStep;
  }): string | null {
    if (
      input.monitor.monitorType === MonitorType.API &&
      input.monitorStep.data
    ) {
      return `${input.monitorStep.data.requestType}`;
    }

    return null;
  }

  /*
   * A response time as the root cause's Response Snapshot writes it: "411.0
   * ms", "12.35 ms". The root cause's wording reads it back in the reader's
   * digits only when it is exactly this (RootCauseFacts), so the two change
   * together.
   */
  public static formatMilliseconds(value?: number): string | null {
    if (value === undefined || value === null || isNaN(value)) {
      return null;
    }

    const formatted: string | null =
      MonitorCriteriaMessageFormatter.formatNumber(value, {
        maximumFractionDigits: value < 100 ? 2 : value < 1000 ? 1 : 0,
      });

    return `${formatted ?? value} ms`;
  }

  private static stringifyValue(value: unknown): string | null {
    if (value === null || value === undefined) {
      return null;
    }

    try {
      // Handle primitive types directly
      if (typeof value === "string") {
        return value.trim();
      }

      if (typeof value === "number" || typeof value === "boolean") {
        return String(value);
      }

      // Handle class instances with custom toString method (like URL, IP, Hostname)
      if (
        value instanceof URL ||
        value instanceof IP ||
        value instanceof Hostname ||
        value instanceof Port
      ) {
        return value.toString().trim();
      }

      /*
       * Handle JSON representations of URL, IP, Hostname, Port (e.g., { _type: "URL", value: "https://..." })
       * This can happen when the value wasn't properly deserialized from JSON
       */
      if (typeof value === "object" && value !== null && "_type" in value) {
        const typedValue: { _type: string; value?: unknown } = value as {
          _type: string;
          value?: unknown;
        };
        if (
          (typedValue._type === "URL" ||
            typedValue._type === "IP" ||
            typedValue._type === "Hostname" ||
            typedValue._type === "Port") &&
          typeof typedValue.value === "string"
        ) {
          return typedValue.value.trim();
        }
      }

      return String(value).trim();
    } catch (err) {
      logger.error(err);
      return null;
    }
  }
}
