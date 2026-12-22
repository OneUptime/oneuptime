import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import IconProp from "Common/Types/Icon/IconProp";
import LogSeverity from "Common/Types/Log/LogSeverity";
import { CriteriaAlert } from "Common/Types/Monitor/CriteriaAlert";
import {
  AnomalyDetectionSensitivity,
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
  MetricAnomalyDetectionOptions,
} from "Common/Types/Monitor/CriteriaFilter";
import { CriteriaIncident } from "Common/Types/Monitor/CriteriaIncident";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorStepLogMonitor, {
  MonitorStepLogMonitorUtil,
} from "Common/Types/Monitor/MonitorStepLogMonitor";
import MonitorStepTraceMonitor, {
  MonitorStepTraceMonitorUtil,
} from "Common/Types/Monitor/MonitorStepTraceMonitor";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import TelemetryAlertRuleUtil, {
  TelemetryAlertRule,
  TelemetryAlertRuleAction,
  TelemetryAlertRuleReadResult,
  TelemetryAlertRuleRecovery,
} from "Common/Types/Monitor/TelemetryAlertRule";
import ObjectID from "Common/Types/ObjectID";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import CriteriaNameUtil from "../CriteriaName";
import MonitorCriteriaAlignmentUtil from "../MonitorCriteriaAlignment";

/*
 * What a new telemetry monitor can be set up to tell you, in your words:
 * "Too many errors", "A message appears", "Logs stop". Each recipe is a
 * rule (a condition, a value, a window, what happens) and the part of the
 * monitor's query that goes with it (Error and Fatal logs for "Too many
 * errors"). Create Monitor starts a Logs, Traces or Exceptions monitor on
 * the first one and offers the others above the form; picking one fills
 * the form in, and everything stays editable.
 *
 * A Metrics monitor has no recipe to pick - what is "too high" depends on
 * the metric - and starts on "above a value", with the value to enter.
 */

export enum TelemetryRuleRecipeKey {
  ErrorLogs = "error-logs",
  LogMessage = "log-message",
  LogsStop = "logs-stop",
  FailedSpans = "failed-spans",
  SpansStop = "spans-stop",
  AnyException = "any-exception",
  ExceptionSpike = "exception-spike",
  NewException = "new-exception",
  RegressedException = "regressed-exception",
  ExceptionRise = "exception-rise",
  MetricAbove = "metric-above",
  // Nothing to fill in: the person sets the rule up themselves.
  Custom = "custom",
}

export interface TelemetryRuleRecipe {
  key: TelemetryRuleRecipeKey;
  monitorType: MonitorType;
  title: string;
  description: string;
  icon: IconProp;
  /*
   * The rule.
   * What it compares, when not the monitor type's own (Exceptions).
   */
  measure?: CheckOn | undefined;
  windowInSeconds: number;
  rollingTime?: RollingTime | undefined;
  filterType: FilterType;
  threshold: number | undefined;
  // An anomaly condition's sensitivity and baseline.
  anomalyDetection?: MetricAnomalyDetectionOptions | undefined;
  action: TelemetryAlertRuleAction;
  metricAggregationType?: EvaluateOverTimeType | undefined;
  // The part of the query that goes with it.
  severityTexts?: Array<LogSeverity> | undefined;
  spanStatuses?: Array<SpanStatus> | undefined;
  // The title of what it opens, with {{monitorName}}.
  openedTitle: string;
}

/*
 * The statuses and severities a new rule is made with: the project's own,
 * read by the criteria form (MonitorSteps).
 */
export interface TelemetryRuleSeeds {
  monitorName: string;
  operationalStatusId?: ObjectID | undefined;
  // The first status between operational and offline, such as Degraded.
  degradedStatusId?: ObjectID | undefined;
  offlineStatusId?: ObjectID | undefined;
  // The most severe incident and alert severities the project has.
  incidentSeverityId?: ObjectID | undefined;
  alertSeverityId?: ObjectID | undefined;
}

const LOG_RECIPES: Array<TelemetryRuleRecipe> = [
  {
    key: TelemetryRuleRecipeKey.ErrorLogs,
    monitorType: MonitorType.Logs,
    title: translationKey("Too many errors"),
    description: translationKey(
      "Error and fatal logs go above a number, such as 10 in 5 minutes.",
    ),
    icon: IconProp.Fire,
    windowInSeconds: 300,
    filterType: FilterType.GreaterThan,
    threshold: 10,
    action: TelemetryAlertRuleAction.Alert,
    severityTexts: [LogSeverity.Error, LogSeverity.Fatal],
    openedTitle: translationKey("{{monitorName}}: too many errors"),
  },
  {
    key: TelemetryRuleRecipeKey.LogMessage,
    monitorType: MonitorType.Logs,
    title: translationKey("A message appears"),
    description: translationKey(
      "Any log with the words you choose, such as payment declined.",
    ),
    icon: IconProp.Search,
    windowInSeconds: 300,
    filterType: FilterType.GreaterThan,
    threshold: 0,
    action: TelemetryAlertRuleAction.Alert,
    severityTexts: [],
    openedTitle: translationKey("{{monitorName}}: a matching log arrived"),
  },
  {
    key: TelemetryRuleRecipeKey.LogsStop,
    monitorType: MonitorType.Logs,
    title: translationKey("Logs stop"),
    description: translationKey(
      "No logs arrive for a while, such as 10 minutes.",
    ),
    icon: IconProp.SignalSlash,
    windowInSeconds: 600,
    filterType: FilterType.EqualTo,
    threshold: 0,
    action: TelemetryAlertRuleAction.Incident,
    severityTexts: [],
    openedTitle: translationKey("{{monitorName}}: logs stopped"),
  },
];

const TRACE_RECIPES: Array<TelemetryRuleRecipe> = [
  {
    key: TelemetryRuleRecipeKey.FailedSpans,
    monitorType: MonitorType.Traces,
    title: translationKey("Too many failed requests"),
    description: translationKey(
      "Spans with an error status go above a number, such as 10 in 5 minutes.",
    ),
    icon: IconProp.Fire,
    windowInSeconds: 300,
    filterType: FilterType.GreaterThan,
    threshold: 10,
    action: TelemetryAlertRuleAction.Alert,
    spanStatuses: [SpanStatus.Error],
    openedTitle: translationKey("{{monitorName}}: too many failed requests"),
  },
  {
    key: TelemetryRuleRecipeKey.SpansStop,
    monitorType: MonitorType.Traces,
    title: translationKey("Requests stop"),
    description: translationKey(
      "No spans arrive for a while, such as 10 minutes.",
    ),
    icon: IconProp.SignalSlash,
    windowInSeconds: 600,
    filterType: FilterType.EqualTo,
    threshold: 0,
    action: TelemetryAlertRuleAction.Incident,
    spanStatuses: [],
    openedTitle: translationKey("{{monitorName}}: requests stopped"),
  },
];

const EXCEPTION_RECIPES: Array<TelemetryRuleRecipe> = [
  {
    key: TelemetryRuleRecipeKey.AnyException,
    monitorType: MonitorType.Exceptions,
    title: translationKey("Any exception"),
    description: translationKey(
      "An exception you have not resolved or archived happens, or a resolved one comes back.",
    ),
    icon: IconProp.Bug,
    windowInSeconds: 300,
    filterType: FilterType.GreaterThan,
    threshold: 0,
    action: TelemetryAlertRuleAction.Alert,
    openedTitle: translationKey("{{monitorName}}: an exception happened"),
  },
  {
    key: TelemetryRuleRecipeKey.ExceptionSpike,
    monitorType: MonitorType.Exceptions,
    title: translationKey("Too many exceptions"),
    description: translationKey(
      "Exceptions go above a number, such as 20 in 5 minutes.",
    ),
    icon: IconProp.Fire,
    windowInSeconds: 300,
    filterType: FilterType.GreaterThan,
    threshold: 20,
    action: TelemetryAlertRuleAction.Alert,
    openedTitle: translationKey("{{monitorName}}: too many exceptions"),
  },
  /*
   * New, regressed and rising: what an Exceptions monitor can say beyond
   * how many (ExceptionMonitorEvaluation). A new or regressed exception
   * is looked for over the last 10 minutes, so one first seen just before
   * a check is still in the window of the next.
   */
  {
    key: TelemetryRuleRecipeKey.NewException,
    monitorType: MonitorType.Exceptions,
    title: translationKey("A new exception"),
    description: translationKey(
      "An exception nobody has seen before happens for the first time.",
    ),
    icon: IconProp.Bug,
    measure: CheckOn.NewExceptionCount,
    windowInSeconds: 600,
    filterType: FilterType.GreaterThan,
    threshold: 0,
    action: TelemetryAlertRuleAction.Alert,
    openedTitle: translationKey("{{monitorName}}: a new exception"),
  },
  {
    key: TelemetryRuleRecipeKey.RegressedException,
    monitorType: MonitorType.Exceptions,
    title: translationKey("A resolved exception comes back"),
    description: translationKey(
      "An exception you resolved happens again, so the fix did not hold.",
    ),
    icon: IconProp.Refresh,
    measure: CheckOn.RegressedExceptionCount,
    windowInSeconds: 600,
    filterType: FilterType.GreaterThan,
    threshold: 0,
    action: TelemetryAlertRuleAction.Alert,
    openedTitle: translationKey(
      "{{monitorName}}: a resolved exception came back",
    ),
  },
  {
    key: TelemetryRuleRecipeKey.ExceptionRise,
    monitorType: MonitorType.Exceptions,
    title: translationKey("Exceptions spike"),
    description: translationKey(
      "Exceptions rise well above what is normal for this hour of the week.",
    ),
    icon: IconProp.ArrowTrendingUp,
    windowInSeconds: 900,
    filterType: FilterType.AnomalouslyHigh,
    threshold: undefined,
    anomalyDetection: { sensitivity: AnomalyDetectionSensitivity.Medium },
    action: TelemetryAlertRuleAction.Alert,
    openedTitle: translationKey("{{monitorName}}: exceptions spiked"),
  },
];

/*
 * A new Metrics monitor's rule: the average over 5 minutes above a value
 * the person enters - the form asks for it before the monitor is created.
 */
export const METRIC_ABOVE_RECIPE: TelemetryRuleRecipe = {
  key: TelemetryRuleRecipeKey.MetricAbove,
  monitorType: MonitorType.Metrics,
  title: translationKey("Goes above a value"),
  description: translationKey("The metric's average goes above a value."),
  icon: IconProp.ArrowTrendingUp,
  windowInSeconds: 300,
  rollingTime: RollingTime.Past5Minutes,
  filterType: FilterType.GreaterThan,
  threshold: undefined,
  action: TelemetryAlertRuleAction.Alert,
  metricAggregationType: EvaluateOverTimeType.Average,
  openedTitle: translationKey("{{monitorName}}: metric above the limit"),
};

export const CUSTOM_RECIPE_COPY: { title: string; description: string } = {
  title: translationKey("Something else"),
  description: translationKey("Choose the filters and the rule yourself."),
};

export const RECIPE_PICKER_COPY: { title: string; description: string } = {
  title: translationKey("What should this monitor tell you about?"),
  description: translationKey(
    "Pick one to start. Everything below can be changed.",
  ),
};

// The recipes a monitor type offers, the default first.
export const getRecipes: (
  monitorType: MonitorType,
) => Array<TelemetryRuleRecipe> = (
  monitorType: MonitorType,
): Array<TelemetryRuleRecipe> => {
  switch (monitorType) {
    case MonitorType.Logs:
      return LOG_RECIPES;
    case MonitorType.Traces:
      return TRACE_RECIPES;
    case MonitorType.Exceptions:
      return EXCEPTION_RECIPES;
    default:
      return [];
  }
};

/*
 * The rule a new monitor of this type starts on: its first recipe, or a
 * Metrics monitor's "above a value". None for any other type.
 */
export const getDefaultRecipe: (
  monitorType: MonitorType,
) => TelemetryRuleRecipe | null = (
  monitorType: MonitorType,
): TelemetryRuleRecipe | null => {
  if (monitorType === MonitorType.Metrics) {
    return METRIC_ABOVE_RECIPE;
  }

  return getRecipes(monitorType)[0] || null;
};

// Every recipe of every type: the ones offered, and a Metrics monitor's rule.
export const ALL_RECIPES: ReadonlyArray<TelemetryRuleRecipe> = [
  ...LOG_RECIPES,
  ...TRACE_RECIPES,
  ...EXCEPTION_RECIPES,
  METRIC_ABOVE_RECIPE,
];

export const getRecipe: (
  key: TelemetryRuleRecipeKey,
) => TelemetryRuleRecipe | null = (
  key: TelemetryRuleRecipeKey,
): TelemetryRuleRecipe | null => {
  return (
    ALL_RECIPES.find((recipe: TelemetryRuleRecipe) => {
      return recipe.key === key;
    }) || null
  );
};

/*
 * The status a rule's monitor shows while it matches: Degraded (the first
 * status between operational and offline) for an alert, Offline for an
 * incident. A project without a status between the two uses Offline for
 * both.
 */
export const getStatusForAction: (data: {
  action: TelemetryAlertRuleAction;
  seeds: TelemetryRuleSeeds;
}) => ObjectID | undefined = (data: {
  action: TelemetryAlertRuleAction;
  seeds: TelemetryRuleSeeds;
}): ObjectID | undefined => {
  if (data.action === TelemetryAlertRuleAction.Alert) {
    return data.seeds.degradedStatusId || data.seeds.offlineStatusId;
  }

  return data.seeds.offlineStatusId || data.seeds.degradedStatusId;
};

export const buildIncident: (data: {
  title: string;
  seeds: TelemetryRuleSeeds;
}) => CriteriaIncident = (data: {
  title: string;
  seeds: TelemetryRuleSeeds;
}): CriteriaIncident => {
  return {
    id: ObjectID.generate().toString(),
    title: data.title,
    description: "",
    incidentSeverityId: data.seeds.incidentSeverityId,
    autoResolveIncident: true,
    onCallPolicyIds: [],
  };
};

export const buildAlert: (data: {
  title: string;
  seeds: TelemetryRuleSeeds;
}) => CriteriaAlert = (data: {
  title: string;
  seeds: TelemetryRuleSeeds;
}): CriteriaAlert => {
  return {
    id: ObjectID.generate().toString(),
    title: data.title,
    description: "",
    alertSeverityId: data.seeds.alertSeverityId,
    autoResolveAlert: true,
    onCallPolicyIds: [],
  };
};

/*
 * The name a rule's criteria takes from its filter, as every criteria
 * named after its filters does (CriteriaNameUtil): "Log Count is above
 * 10". It follows the rule until someone types a name of their own.
 */
export const getRuleNameFromFilter: (data: {
  monitorType: MonitorType;
  filterType: FilterType;
  threshold: number | undefined;
  metricAlias?: string | undefined;
  measure?: CheckOn | undefined;
}) => string = (data: {
  monitorType: MonitorType;
  filterType: FilterType;
  threshold: number | undefined;
  metricAlias?: string | undefined;
  measure?: CheckOn | undefined;
}): string => {
  const checkOn: CheckOn | null = TelemetryAlertRuleUtil.getRuleMeasure({
    monitorType: data.monitorType,
    rule: { measure: data.measure },
  });

  if (!checkOn) {
    return CriteriaNameUtil.FALLBACK_NAME;
  }

  const filter: CriteriaFilter = {
    checkOn,
    filterType: data.filterType,
    value: data.threshold,
    ...(MonitorTypeHelper.isMetricBackedMonitor(data.monitorType) &&
    data.metricAlias
      ? { metricMonitorOptions: { metricAlias: data.metricAlias } }
      : {}),
  };

  return CriteriaNameUtil.getNameFromFilters({
    filters: [filter],
    filterCondition: FilterCondition.Any,
  });
};

// The rule a recipe makes, with the project's statuses and severities.
export const buildRecipeRule: (data: {
  recipe: TelemetryRuleRecipe;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}) => TelemetryAlertRule = (data: {
  recipe: TelemetryRuleRecipe;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}): TelemetryAlertRule => {
  const { recipe, seeds } = data;

  const title: string = data.translator.translateTemplate(recipe.openedTitle, {
    monitorName: seeds.monitorName || "",
  });

  const opensIncident: boolean =
    recipe.action === TelemetryAlertRuleAction.Incident ||
    recipe.action === TelemetryAlertRuleAction.AlertAndIncident;
  const opensAlert: boolean =
    recipe.action === TelemetryAlertRuleAction.Alert ||
    recipe.action === TelemetryAlertRuleAction.AlertAndIncident;

  return {
    ...(recipe.measure ? { measure: recipe.measure } : {}),
    filterType: recipe.filterType,
    threshold: recipe.threshold,
    windowInSeconds: MonitorTypeHelper.isMetricBackedMonitor(recipe.monitorType)
      ? undefined
      : recipe.windowInSeconds,
    rollingTime: recipe.rollingTime,
    metricAlias: undefined,
    metricAggregationType: recipe.metricAggregationType,
    onNoDataPolicy: undefined,
    thresholdUnit: undefined,
    anomalyDetection: recipe.anomalyDetection,
    action: recipe.action,
    monitorStatusId: getStatusForAction({ action: recipe.action, seeds }),
    incident: opensIncident ? buildIncident({ title, seeds }) : undefined,
    alert: opensAlert ? buildAlert({ title, seeds }) : undefined,
    name: getRuleNameFromFilter({
      monitorType: recipe.monitorType,
      filterType: recipe.filterType,
      threshold: recipe.threshold,
      measure: recipe.measure,
    }),
    // Not one of the step's criteria: the rule takes the criteria's place.
    ruleCriteriaId: ObjectID.generate().toString(),
    recovery: TelemetryAlertRuleRecovery.DefaultStatus,
  };
};

/*
 * A recipe applied to a step: the query part it goes with (only the
 * severities or span statuses it names; services, attributes and text are
 * left as they are) and its rule in place of the criteria.
 */
export const applyRecipe: (data: {
  monitorStep: MonitorStep;
  recipe: TelemetryRuleRecipe;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}) => MonitorStep = (data: {
  monitorStep: MonitorStep;
  recipe: TelemetryRuleRecipe;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}): MonitorStep => {
  const { recipe } = data;
  const step: MonitorStep = MonitorStep.clone(data.monitorStep);

  if (recipe.monitorType === MonitorType.Logs && recipe.severityTexts) {
    const logMonitor: MonitorStepLogMonitor =
      step.data?.logMonitor || MonitorStepLogMonitorUtil.getDefault();
    step.setLogMonitor({
      ...logMonitor,
      severityTexts: [...recipe.severityTexts],
    });
  }

  if (recipe.monitorType === MonitorType.Traces && recipe.spanStatuses) {
    const traceMonitor: MonitorStepTraceMonitor =
      step.data?.traceMonitor || MonitorStepTraceMonitorUtil.getDefault();
    step.setTraceMonitor({
      ...traceMonitor,
      spanStatuses: [...recipe.spanStatuses],
    });
  }

  return TelemetryAlertRuleUtil.write({
    monitorType: recipe.monitorType,
    monitorStep: step,
    rule: buildRecipeRule(data),
  });
};

const sameMembers: <T>(a: Array<T> | undefined, b: Array<T>) => boolean = <T>(
  a: Array<T> | undefined,
  b: Array<T>,
): boolean => {
  const left: Array<T> = a || [];

  return (
    left.length === b.length &&
    left.every((item: T) => {
      return b.includes(item);
    })
  );
};

/*
 * The recipe a step's rule is, as it stands: its rule and its query part
 * are the recipe's. Custom when it is none of them, or not a rule.
 */
export const findRecipe: (data: {
  monitorType: MonitorType;
  monitorStep: MonitorStep;
  defaultMonitorStatusId: ObjectID | undefined;
}) => TelemetryRuleRecipeKey = (data: {
  monitorType: MonitorType;
  monitorStep: MonitorStep;
  defaultMonitorStatusId: ObjectID | undefined;
}): TelemetryRuleRecipeKey => {
  const result: TelemetryAlertRuleReadResult =
    TelemetryAlertRuleUtil.read(data);

  if (!result.rule) {
    return TelemetryRuleRecipeKey.Custom;
  }

  const rule: TelemetryAlertRule = result.rule;

  const match: TelemetryRuleRecipe | undefined = getRecipes(
    data.monitorType,
  ).find((recipe: TelemetryRuleRecipe): boolean => {
    if (
      // The same measure: a new exception is not a resolved one back.
      TelemetryAlertRuleUtil.getRuleMeasure({
        monitorType: data.monitorType,
        rule,
      }) !==
        TelemetryAlertRuleUtil.getRuleMeasure({
          monitorType: data.monitorType,
          rule: recipe,
        }) ||
      rule.filterType !== recipe.filterType ||
      rule.threshold !== recipe.threshold ||
      rule.windowInSeconds !== recipe.windowInSeconds ||
      rule.action !== recipe.action
    ) {
      return false;
    }

    if (recipe.severityTexts) {
      return sameMembers(
        data.monitorStep.data?.logMonitor?.severityTexts,
        recipe.severityTexts,
      );
    }

    if (recipe.spanStatuses) {
      return sameMembers(
        data.monitorStep.data?.traceMonitor?.spanStatuses,
        recipe.spanStatuses,
      );
    }

    return true;
  });

  return match?.key || TelemetryRuleRecipeKey.Custom;
};

/*
 * Whether a step's criteria are still exactly a recipe's rule - any type's
 * recipe, as applying it with these seeds writes it - apart from the
 * titles of what it opens, which name the monitor (renamed since,
 * perhaps). Create Monitor treats such criteria as nobody's work, and sets
 * a new monitor type up afresh over them.
 */
export const isUntouchedRecipeRule: (data: {
  monitorStep: MonitorStep;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}) => boolean = (data: {
  monitorStep: MonitorStep;
  seeds: TelemetryRuleSeeds;
  translator: Translator;
}): boolean => {
  const criteria: MonitorCriteria | undefined =
    data.monitorStep.data?.monitorCriteria;

  if (!criteria) {
    return false;
  }

  const fingerprint: string =
    MonitorCriteriaAlignmentUtil.fingerprintIgnoringWords(criteria);

  return ALL_RECIPES.some((recipe: TelemetryRuleRecipe): boolean => {
    const recipeCriteria: MonitorCriteria | undefined = applyRecipe({
      monitorStep: data.monitorStep,
      recipe,
      seeds: data.seeds,
      translator: data.translator,
    }).data?.monitorCriteria;

    return Boolean(
      recipeCriteria &&
        MonitorCriteriaAlignmentUtil.fingerprintIgnoringWords(
          recipeCriteria,
        ) === fingerprint,
    );
  });
};

/*
 * What a step of this type watches - its query, filters and window - put
 * onto another step, when the first one has it: a Metrics monitor handed
 * in with only its queries (a metric chart's Create monitor) keeps them
 * when its criteria are set up afresh.
 */
export const keepTelemetryQuery: (data: {
  monitorType: MonitorType;
  from: MonitorStep;
  to: MonitorStep;
}) => MonitorStep = (data: {
  monitorType: MonitorType;
  from: MonitorStep;
  to: MonitorStep;
}): MonitorStep => {
  const step: MonitorStep = MonitorStep.clone(data.to);
  const from: MonitorStep["data"] = data.from.data;

  if (!from || !step.data) {
    return step;
  }

  switch (data.monitorType) {
    case MonitorType.Logs:
      if (from.logMonitor) {
        step.setLogMonitor({ ...from.logMonitor });
      }
      break;
    case MonitorType.Traces:
      if (from.traceMonitor) {
        step.setTraceMonitor({ ...from.traceMonitor });
      }
      break;
    case MonitorType.Exceptions:
      if (from.exceptionMonitor) {
        step.setExceptionMonitor({ ...from.exceptionMonitor });
      }
      break;
    case MonitorType.Metrics:
      if (from.metricMonitor) {
        step.setMetricMonitor({ ...from.metricMonitor });
      }
      break;
    case MonitorType.Profiles:
      if (from.profileMonitor) {
        step.setProfileMonitor({ ...from.profileMonitor });
      }
      break;
    case MonitorType.SecurityEvents:
      if (from.securityEventsMonitor) {
        step.setSecurityEventsMonitor({ ...from.securityEventsMonitor });
      }
      break;
    case MonitorType.Llm:
      if (from.llmMonitor) {
        step.setLlmMonitor({ ...from.llmMonitor });
      }
      break;
    case MonitorType.Host:
      if (from.hostMonitor) {
        step.setHostMonitor({ ...from.hostMonitor });
      }
      break;
    case MonitorType.Kubernetes:
      if (from.kubernetesMonitor) {
        step.setKubernetesMonitor({ ...from.kubernetesMonitor });
      }
      break;
    case MonitorType.Docker:
      if (from.dockerMonitor) {
        step.setDockerMonitor({ ...from.dockerMonitor });
      }
      break;
    case MonitorType.Podman:
      if (from.podmanMonitor) {
        step.setPodmanMonitor({ ...from.podmanMonitor });
      }
      break;
    case MonitorType.DockerSwarm:
      if (from.dockerSwarmMonitor) {
        step.setDockerSwarmMonitor({ ...from.dockerSwarmMonitor });
      }
      break;
    case MonitorType.Proxmox:
      if (from.proxmoxMonitor) {
        step.setProxmoxMonitor({ ...from.proxmoxMonitor });
      }
      break;
    case MonitorType.OpenStack:
      if (from.openstackMonitor) {
        step.setOpenStackMonitor({ ...from.openstackMonitor });
      }
      break;
    case MonitorType.VMware:
      if (from.vmwareMonitor) {
        step.setVMwareMonitor({ ...from.vmwareMonitor });
      }
      break;
    case MonitorType.XcpNg:
      if (from.xcpNgMonitor) {
        step.setXcpNgMonitor({ ...from.xcpNgMonitor });
      }
      break;
    case MonitorType.Ceph:
      if (from.cephMonitor) {
        step.setCephMonitor({ ...from.cephMonitor });
      }
      break;
    case MonitorType.StorageArray:
      if (from.storageArrayMonitor) {
        step.setStorageArrayMonitor({ ...from.storageArrayMonitor });
      }
      break;
    case MonitorType.IoTDevice:
      if (from.iotMonitor) {
        step.setIoTMonitor({ ...from.iotMonitor });
      }
      break;
    default:
      break;
  }

  return step;
};
