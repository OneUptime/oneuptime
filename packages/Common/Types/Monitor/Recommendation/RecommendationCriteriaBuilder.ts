import MonitorCriteriaInstance from "../MonitorCriteriaInstance";
import ObjectID from "../../ObjectID";
import FilterCondition from "../../Filter/FilterCondition";
import {
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil,
  EvaluateOverTimeType,
  FilterType,
  MetricAnomalyDetectionOptions,
  MetricForecastOptions,
  NoDataPolicy,
} from "../CriteriaFilter";

/*
 * One extra metric comparison OR'd (or AND'd) alongside the primary one.
 *
 * Ceph needs these: a single "PG Damaged" monitor watches PG_DAMAGED OR
 * OSD_SCRUB_ERRORS, and recovers only when both have cleared.
 */
export interface AdditionalCriteriaFilterSpec {
  metricAlias: string;
  filterType: FilterType;
  value: number;
  /*
   * How THIS comparison reads its window, when it differs from the
   * criteria's own. Kubernetes' CrashLoopBackOff template needs it: it
   * sums a counter's per-minute growth (Sum) and qualifies it with the
   * container's average readiness (Average). Unset: the criteria's.
   */
  metricAggregationType?: EvaluateOverTimeType | undefined;
  /*
   * How THIS comparison reads a series with no data, when it differs from
   * the criteria's own. A device manager's Low Battery needs it (#10288):
   * a device whose service never says whether it is on its charger has no
   * charging series, which counts as off it (Treat As Zero), while a
   * device with no battery reading still matches nothing. Unset: the
   * criteria's.
   */
  onNoDataPolicy?: NoDataPolicy | undefined;
  /*
   * Optional per-filter recovery overrides when this comparison is passed
   * to buildHealthyCriteriaInstance (e.g. a binary 0/1 qualifier paired with
   * a continuous primary metric, or a volume guard that recovers at the
   * exact firing threshold without a dead band).
   */
  recoveryValue?: number | undefined;
  marginFraction?: number | undefined;
  isBinaryMetric?: boolean | undefined;
}

/*
 * The criteria pair every one-click monitor recommendation is built from.
 *
 * Before this module, nine `*AlertTemplates.ts` files each carried their own
 * near-verbatim copy of these two functions. The copies had already silently
 * diverged (Docker Swarm's group-by key, Ceph's second pair), and — more
 * importantly — every copy hardcoded the same two defaults that made
 * recommendation-created monitors flap:
 *
 *   1. `EvaluateOverTimeType.AnyValue` on the FIRE side, so a single sample
 *      anywhere in the rolling window opened an alert. A window of
 *      [72.35, 81.54, 79.95, 91.53, 87.73] against "> 90" fired on the one
 *      sample that crossed.
 *   2. The SAME threshold on both sides — fire at "> 90", recover at
 *      "<= 90" — so a workload sitting near its threshold alternated
 *      between the two on consecutive evaluations, forever. One customer
 *      cluster produced 39 emails (19 open, 20 resolve) from a single
 *      monitor in under two hours.
 *
 * Both defaults now live here, in one place, and both are inverted.
 */

/*
 * "The condition held for the WHOLE window", not "at some point during it".
 *
 * `AllValues` is the quantifier ServiceAlertTemplates already used for the
 * same reason. It is what makes `rollingTime` mean a duration: with
 * `AnyValue`, a five-minute window and a one-minute window behave
 * identically for anything that spikes, because both reduce to "did any
 * sample cross". And the samples must cover the window
 * (MetricWindowCoverage): a node, pod or deployment that only just appeared
 * waits the whole window out too, instead of matching off its first sample
 * (issue #4793).
 */
export const SustainedEvaluation: EvaluateOverTimeType =
  EvaluateOverTimeType.AllValues;

/*
 * How far a metric must fall back past the firing threshold before the
 * monitor is called healthy again, as a fraction of the threshold.
 *
 * A dead band is what stops a metric hovering at the threshold from
 * toggling the monitor's status on every evaluation. 10% is deliberately
 * modest: it is wide enough to absorb ordinary scrape-to-scrape jitter on a
 * percentage metric, and narrow enough that a genuine recovery is still
 * reported promptly.
 *
 * NOTE this makes the monitor STATUS sticky. It does not by itself stop an
 * ALERT from resolving, because alert auto-resolution keys on the firing
 * criteria no longer matching rather than on the healthy criteria matching
 * (see MonitorResource.checkOpenAlertsAndCloseIfResolved). Sustained
 * evaluation above is what does the work there.
 */
export const DefaultRecoveryMarginFraction: number = 0.1;

/*
 * The recovery threshold for a firing threshold, or `undefined` when the
 * comparison has no meaningful dead band.
 *
 * Only the ordered comparisons get one. An equality or boolean criterion
 * ("phase == Pending", "leader is false") has no "slightly better" state to
 * sit in, and inventing one would just move the edge rather than widen it.
 *
 * A threshold of 0 also gets none: 10% of 0 is 0, and a count-based
 * criterion ("> 0 failed jobs") recovers correctly at exactly 0.
 */
export function getRecoveryThreshold(data: {
  filterType: FilterType;
  value: number;
  marginFraction?: number | undefined;
  isBinaryMetric?: boolean | undefined;
}): number | undefined {
  /*
   * A 0/1 metric has no room for a dead band.
   *
   * The `value === 0` carve-out below cannot catch these, because a boolean
   * signal is conventionally written as a threshold of ONE — "up < 1" fires,
   * "up >= 1" recovers. Widening that by 10% puts recovery at `>= 1.1`, which
   * a metric that only ever emits 0 or 1 can never satisfy: the healthy
   * criteria never matches, the monitor falls through to the "no criteria
   * met" branch, and a device that comes back up never produces an Online
   * transition.
   *
   * This is a regression the dead band introduced. It affected
   * `iot-device-offline`, `pve-node-offline` and `pve-guest-down`, all of
   * which threshold a strictly binary gauge at 1.
   */
  if (data.isBinaryMetric) {
    return undefined;
  }

  if (data.value === 0 || !Number.isFinite(data.value)) {
    return undefined;
  }

  const margin: number =
    Math.abs(data.value) *
    (data.marginFraction ?? DefaultRecoveryMarginFraction);

  switch (data.filterType) {
    /*
     * Fires when the metric climbs (or is forecast to climb past the line).
     * Recover lower, so the metric has to come meaningfully back down.
     */
    case FilterType.GreaterThan:
    case FilterType.GreaterThanOrEqualTo:
    case FilterType.ForecastAbove:
      return data.value - margin;
    /*
     * Fires when the metric falls (free disk, battery, signal, or forecast
     * to fall below the line). Recover higher.
     */
    case FilterType.LessThan:
    case FilterType.LessThanOrEqualTo:
    case FilterType.ForecastBelow:
      return data.value + margin;
    default:
      return undefined;
  }
}

/*
 * The complementary comparison for the healthy criteria.
 *
 * Kept here rather than at each call site so a template cannot accidentally
 * ship a healthy criteria that overlaps its own unhealthy one.
 */
export function getRecoveryFilterType(filterType: FilterType): FilterType {
  switch (filterType) {
    case FilterType.GreaterThan:
      return FilterType.LessThanOrEqualTo;
    case FilterType.GreaterThanOrEqualTo:
      return FilterType.LessThan;
    case FilterType.LessThan:
      return FilterType.GreaterThanOrEqualTo;
    case FilterType.LessThanOrEqualTo:
      return FilterType.GreaterThan;
    case FilterType.EqualTo:
      return FilterType.NotEqualTo;
    case FilterType.NotEqualTo:
      return FilterType.EqualTo;
    case FilterType.ForecastAbove:
      return FilterType.ForecastBelow;
    case FilterType.ForecastBelow:
      return FilterType.ForecastAbove;
    case FilterType.IsEmpty:
      return FilterType.IsNotEmpty;
    case FilterType.IsNotEmpty:
      return FilterType.IsEmpty;
    default:
      return filterType;
  }
}

/*
 * Build the filter list for one criteria instance, applying the same
 * aggregation and no-data policy to the primary comparison and to every
 * additional one. Keeping this in one function is what stops an additional
 * filter from quietly retaining `AnyValue` after the primary was moved off
 * it — which is exactly how a "sustained" criteria would go on flapping.
 */
function buildFilters(data: {
  metricAlias: string;
  filterType: FilterType;
  value: number;
  metricAggregationType: EvaluateOverTimeType;
  additionalFilters?: Array<AdditionalCriteriaFilterSpec> | undefined;
  onNoDataPolicy?: NoDataPolicy | undefined;
  deriveValue?:
    | ((spec: AdditionalCriteriaFilterSpec, index: number) => number)
    | undefined;
  anomalyDetection?: MetricAnomalyDetectionOptions | undefined;
  // How far ahead a forecast comparison looks; set only for one.
  forecast?: MetricForecastOptions | undefined;
}): Array<CriteriaFilter> {
  const specs: Array<AdditionalCriteriaFilterSpec> = [
    {
      metricAlias: data.metricAlias,
      filterType: data.filterType,
      value: data.value,
    },
    ...(data.additionalFilters || []),
  ];

  return specs.map((spec: AdditionalCriteriaFilterSpec, index: number) => {
    const onNoDataPolicy: NoDataPolicy | undefined =
      spec.onNoDataPolicy ?? data.onNoDataPolicy;

    return {
      checkOn: CheckOn.MetricValue,
      filterType: spec.filterType,
      metricMonitorOptions: {
        metricAggregationType:
          spec.metricAggregationType ?? data.metricAggregationType,
        metricAlias: spec.metricAlias,
        ...(onNoDataPolicy ? { onNoDataPolicy } : {}),
        // The baseline options belong to the primary comparison only.
        ...(index === 0 && data.anomalyDetection
          ? { anomalyDetection: data.anomalyDetection }
          : {}),
        ...(data.forecast &&
        CriteriaFilterUtil.isForecastFilterType(spec.filterType)
          ? { forecast: data.forecast }
          : {}),
      },
      value: data.deriveValue ? data.deriveValue(spec, index) : spec.value,
    } as CriteriaFilter;
  });
}

export interface UnhealthyCriteriaArgs {
  offlineMonitorStatusId: ObjectID;
  incidentSeverityId: ObjectID;
  alertSeverityId: ObjectID;
  monitorName: string;
  metricAlias: string;
  filterType: FilterType;
  value: number;
  incidentTitle?: string | undefined;
  incidentDescription?: string | undefined;
  criteriaName?: string | undefined;
  criteriaDescription?: string | undefined;
  /*
   * What the default "See root cause for detailed X information." sentence
   * calls the thing being monitored. Purely cosmetic; the only thing the
   * nine copies of this function actually differed on.
   */
  resourceNoun?: string | undefined;
  /*
   * Override the sustained default. A template should only do this when the
   * signal genuinely is a single event rather than a level — and should say
   * why in a comment at the call site.
   */
  metricAggregationType?: EvaluateOverTimeType | undefined;
  additionalFilters?: Array<AdditionalCriteriaFilterSpec> | undefined;
  filterCondition?: FilterCondition | undefined;
  treatNoDataAsZero?: boolean | undefined;
  /*
   * How far ahead a forecast criteria (ForecastAbove / ForecastBelow) looks.
   * Only its forecast filters get it.
   */
  forecast?: MetricForecastOptions | undefined;
  /*
   * Fire when the window holds NO samples at all, whatever the threshold.
   * For heartbeat-style criteria, where the metric going silent is itself
   * the outage — a database receiver that cannot connect emits nothing, so
   * "the engine's own metrics stopped" is the only telemetry-side signal of
   * a database that is down. Takes precedence over `treatNoDataAsZero`:
   * the two are different answers to the same question and a criteria can
   * only give one.
   *
   * Only ever set on the UNHEALTHY side. The recovery criteria keeps the
   * default Ignore, so a silent window matches neither criteria and the
   * monitor holds its offline status until data comes back.
   */
  triggerOnNoData?: boolean | undefined;
  /*
   * For an Anomalously High / Low comparison: how the learned baseline is
   * read (sensitivity, method, history). Left off, the evaluator's defaults
   * apply; ignored by every other filter type.
   */
  anomalyDetection?: MetricAnomalyDetectionOptions | undefined;
}

/*
 * The no-data policy a criteria's filters carry. Undefined — the field left
 * off entirely — rather than an explicit Ignore, so every criteria that never
 * asked for one serializes exactly as it did before either option existed.
 */
function getNoDataPolicy(data: {
  treatNoDataAsZero?: boolean | undefined;
  triggerOnNoData?: boolean | undefined;
}): NoDataPolicy | undefined {
  if (data.triggerOnNoData) {
    return NoDataPolicy.Trigger;
  }

  if (data.treatNoDataAsZero) {
    return NoDataPolicy.TreatAsZero;
  }

  return undefined;
}

export function buildUnhealthyCriteriaInstance(
  args: UnhealthyCriteriaArgs,
): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();

  const incidentTitle: string =
    args.incidentTitle || `${args.monitorName} - Alert Triggered`;
  const incidentDescription: string =
    args.incidentDescription ||
    `${args.monitorName} has triggered an alert condition. See root cause for detailed ${
      args.resourceNoun || "resource"
    } information.`;

  instance.data = {
    id: ObjectID.generate().toString(),
    monitorStatusId: args.offlineMonitorStatusId,
    filterCondition: args.filterCondition || FilterCondition.Any,
    filters: buildFilters({
      metricAlias: args.metricAlias,
      filterType: args.filterType,
      value: args.value,
      metricAggregationType: args.metricAggregationType ?? SustainedEvaluation,
      additionalFilters: args.additionalFilters,
      onNoDataPolicy: getNoDataPolicy({
        treatNoDataAsZero: args.treatNoDataAsZero,
        triggerOnNoData: args.triggerOnNoData,
      }),
      anomalyDetection: args.anomalyDetection,
      forecast: args.forecast,
    }),
    incidents: [
      {
        title: incidentTitle,
        description: incidentDescription,
        incidentSeverityId: args.incidentSeverityId,
        autoResolveIncident: true,
        id: ObjectID.generate().toString(),
        onCallPolicyIds: [],
      },
    ],
    alerts: [
      {
        title: incidentTitle,
        description: incidentDescription,
        alertSeverityId: args.alertSeverityId,
        autoResolveAlert: true,
        id: ObjectID.generate().toString(),
        onCallPolicyIds: [],
      },
    ],
    changeMonitorStatus: true,
    createIncidents: true,
    createAlerts: true,
    name: args.criteriaName || `${args.monitorName} - Unhealthy`,
    description:
      args.criteriaDescription || `Criteria for detecting unhealthy state.`,
  };

  return instance;
}

export interface HealthyCriteriaArgs {
  onlineMonitorStatusId: ObjectID;
  metricAlias: string;
  filterType: FilterType;
  value: number;
  /*
   * The threshold the metric must reach to be called healthy again. Defaults
   * to a dead band below/above `value` — see DefaultRecoveryMarginFraction.
   * Pass the firing threshold explicitly to opt out.
   */
  recoveryValue?: number | undefined;
  marginFraction?: number | undefined;
  /*
   * Set for a strictly 0/1 gauge (device up, node online, guest running).
   * Suppresses the dead band, which such a metric can never cross.
   */
  isBinaryMetric?: boolean | undefined;
  metricAggregationType?: EvaluateOverTimeType | undefined;
  additionalFilters?: Array<AdditionalCriteriaFilterSpec> | undefined;
  filterCondition?: FilterCondition | undefined;
  /*
   * Health-detail series exist only while the check is active, so a "= 0"
   * recovery comparison would otherwise see no data and never match.
   */
  treatNoDataAsZero?: boolean | undefined;
  // How far ahead a forecast recovery looks, as far as its firing side does.
  forecast?: MetricForecastOptions | undefined;
}

/*
 * "<Resource> Stopped Reporting": the criteria pair of a heartbeat template.
 *
 * The infrastructure monitors read what an agent or a receiver sends. When
 * it stops sending - the agent was stopped or removed, the machine it runs
 * on went down, its token was revoked, the network to OneUptime broke, or
 * the system it reads stopped answering - nothing arrives, and a threshold
 * criteria has nothing to compare: it neither fires nor recovers, so the
 * monitor silently keeps whatever status it last had. These templates make
 * the silence itself the breach.
 *
 * The query each template pairs this with is a Count of one series the
 * resource ALWAYS sends while it reports (chosen per type, and documented
 * at the template), UNGROUPED, so the whole resource is one series and an
 * empty window is "nothing arrived at all". The firing comparison
 * (`< 0`) is unreachable on purpose - a Count is never negative - so the
 * criteria only ever fires through its Trigger no-data policy. Recovery is
 * "data again" (`>= 0`) on the sustained default, the same pair as
 * DatabaseAlertTemplates' Engine Metrics Stopped.
 */
export const STOPPED_REPORTING_METRIC_ALIAS: string = "samples_received";

export interface StoppedReportingCriteriaArgs {
  onlineMonitorStatusId: ObjectID;
  offlineMonitorStatusId: ObjectID;
  incidentSeverityId: ObjectID;
  alertSeverityId: ObjectID;
  monitorName: string;
  // The query alias the criteria compare.
  metricAlias: string;
  resourceNoun: string;
  incidentTitle: string;
  incidentDescription: string;
  criteriaName: string;
  criteriaDescription: string;
}

export function buildStoppedReportingCriteriaInstances(
  args: StoppedReportingCriteriaArgs,
): {
  offlineCriteriaInstance: MonitorCriteriaInstance;
  onlineCriteriaInstance: MonitorCriteriaInstance;
} {
  return {
    offlineCriteriaInstance: buildUnhealthyCriteriaInstance({
      offlineMonitorStatusId: args.offlineMonitorStatusId,
      incidentSeverityId: args.incidentSeverityId,
      alertSeverityId: args.alertSeverityId,
      monitorName: args.monitorName,
      metricAlias: args.metricAlias,
      filterType: FilterType.LessThan,
      value: 0,
      incidentTitle: args.incidentTitle,
      incidentDescription: args.incidentDescription,
      criteriaName: args.criteriaName,
      criteriaDescription: args.criteriaDescription,
      resourceNoun: args.resourceNoun,
      triggerOnNoData: true,
    }),
    onlineCriteriaInstance: buildHealthyCriteriaInstance({
      onlineMonitorStatusId: args.onlineMonitorStatusId,
      metricAlias: args.metricAlias,
      filterType: FilterType.GreaterThanOrEqualTo,
      value: 0,
    }),
  };
}

export function buildHealthyCriteriaInstance(
  args: HealthyCriteriaArgs,
): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();

  /*
   * Callers pass the ALREADY-COMPLEMENTED filter type and the firing
   * threshold, matching the shape the nine copies used. The dead band is
   * derived from the firing comparison, so complement back to work out
   * which direction "better" is.
   */
  const firingFilterType: FilterType = getRecoveryFilterType(args.filterType);

  const value: number =
    args.recoveryValue ??
    getRecoveryThreshold({
      filterType: firingFilterType,
      value: args.value,
      marginFraction: args.marginFraction,
      isBinaryMetric: args.isBinaryMetric,
    }) ??
    args.value;

  instance.data = {
    id: ObjectID.generate().toString(),
    monitorStatusId: args.onlineMonitorStatusId,
    filterCondition: args.filterCondition || FilterCondition.Any,
    filters: buildFilters({
      metricAlias: args.metricAlias,
      filterType: args.filterType,
      value: value,
      metricAggregationType: args.metricAggregationType ?? SustainedEvaluation,
      additionalFilters: args.additionalFilters,
      onNoDataPolicy: getNoDataPolicy({
        treatNoDataAsZero: args.treatNoDataAsZero,
      }),
      forecast: args.forecast,
      /*
       * Give every additional recovery comparison its own dead band too,
       * derived the same way as the primary one. Identify the primary filter
       * by position (index === 0), not by metricAlias, so a second bound on
       * the same alias keeps its own threshold.
       */
      deriveValue: (spec: AdditionalCriteriaFilterSpec, index: number) => {
        if (index === 0) {
          return value;
        }

        if (spec.recoveryValue !== undefined) {
          return spec.recoveryValue;
        }

        return (
          getRecoveryThreshold({
            filterType: getRecoveryFilterType(spec.filterType),
            value: spec.value,
            marginFraction: spec.marginFraction ?? args.marginFraction,
            isBinaryMetric: spec.isBinaryMetric ?? args.isBinaryMetric,
          }) ?? spec.value
        );
      },
    }),
    incidents: [],
    alerts: [],
    changeMonitorStatus: true,
    createIncidents: false,
    createAlerts: false,
    name: "Healthy",
    description: "Criteria for healthy state.",
  };

  return instance;
}
