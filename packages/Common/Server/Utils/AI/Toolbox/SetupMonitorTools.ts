import { getNumbersTakenNameData } from "../../../../Types/Database/RequiredUniqueNames";
import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../Models/DatabaseModels/MonitorStatus";
import Service from "../../../../Models/DatabaseModels/Service";
import Hostname from "../../../../Types/API/Hostname";
import URL from "../../../../Types/API/URL";
import {
  AI_ACTION_CARD_FACTS,
  AI_ACTION_CARD_KINDS,
  AI_ACTION_CARD_LINES,
  AI_ACTION_LINES,
  AI_ACTION_PLURAL_LINES,
  AI_ACTION_TITLES,
  AIActionSentence,
  aiActionCardFact,
  aiActionPluralSentence,
  aiActionSentence,
  aiActionTerm,
} from "../../../../Types/AI/AIActionWords";
import {
  AIChatCitationTargetType,
  AIToolRefusal,
} from "../../../../Types/AI/AIChatTypes";
import { AI_TOOL_CITATIONS } from "../../../../Types/AI/AIReadTableWords";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import BadDataException from "../../../../Types/Exception/BadDataException";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import IP from "../../../../Types/IP/IP";
import { JSONObject } from "../../../../Types/JSON";
import LogSeverity, {
  normalizeLogSeverity,
} from "../../../../Types/Log/LogSeverity";
import {
  CheckOn,
  EvaluateOverTimeType,
  FilterType,
} from "../../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorStepLogMonitor, {
  MonitorStepLogMonitorUtil,
} from "../../../../Types/Monitor/MonitorStepLogMonitor";
import MonitorStepMetricMonitor, {
  MonitorStepMetricMonitorUtil,
} from "../../../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import Port from "../../../../Types/Port";
import RollingTime from "../../../../Types/RollingTime/RollingTime";
import { Translator } from "../../../../Types/Translator";
import {
  WebsiteAddress,
  WebsiteMonitorSeeds,
  parseWebsiteAddress,
  pickWebsiteMonitorSeeds,
} from "../../../../Utils/GuidedSetup/WebsiteMonitorRecords";
import AlertSeverityService from "../../../Services/AlertSeverityService";
import IncidentSeverityService from "../../../Services/IncidentSeverityService";
import MonitorService from "../../../Services/MonitorService";
import MonitorStatusService from "../../../Services/MonitorStatusService";
import ServiceService from "../../../Services/ServiceService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { getRecordWordsTranslator } from "../../ServerTranslation";
import { citationSentence } from "./ReadTableWords";
import {
  describeMonitorPriceForPerson,
  readMonitorPlanRefusal,
} from "./SetupPlan";
import { SETUP_PLAN_ORDER } from "./SetupPlanOrder";
import {
  getMonitoringIntervalForMinutes,
  readCheckEveryMinutes,
  readSetupRecordsLanguage,
} from "./SetupTools";
import {
  ObservabilityTool,
  PreparedMutation,
  SetupActionRefusal,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";
import WidgetBuilder from "./WidgetBuilder";

/*
 * EXPANDED MONITOR SETUP (#11669): SSL Certificate, Port, Ping, Metric, and
 * Log monitors from a single conversational setup action — gated by an
 * approval card in every permission mode, written as the signed-in person
 * with MonitorSteps defaults and validation.
 */

export enum SetupMonitorKind {
  SSL = "ssl",
  Port = "port",
  Ping = "ping",
  Metric = "metric",
  Log = "log",
}

export const SETUP_MONITOR_KINDS: ReadonlyArray<string> = [
  SetupMonitorKind.SSL,
  SetupMonitorKind.Port,
  SetupMonitorKind.Ping,
  SetupMonitorKind.Metric,
  SetupMonitorKind.Log,
];

const KIND_LABELS: Readonly<Record<SetupMonitorKind, string>> = {
  [SetupMonitorKind.SSL]: "SSL certificate",
  [SetupMonitorKind.Port]: "port",
  [SetupMonitorKind.Ping]: "ping",
  [SetupMonitorKind.Metric]: "metric",
  [SetupMonitorKind.Log]: "log",
};

const KIND_TO_MONITOR_TYPE: Readonly<Record<SetupMonitorKind, MonitorType>> = {
  [SetupMonitorKind.SSL]: MonitorType.SSLCertificate,
  [SetupMonitorKind.Port]: MonitorType.Port,
  [SetupMonitorKind.Ping]: MonitorType.Ping,
  [SetupMonitorKind.Metric]: MonitorType.Metrics,
  [SetupMonitorKind.Log]: MonitorType.Logs,
};

export type MetricThresholdOperator =
  | "greater_than"
  | "greater_than_or_equal"
  | "less_than"
  | "less_than_or_equal";

const OPERATOR_TO_FILTER_TYPE: Readonly<
  Record<MetricThresholdOperator, FilterType>
> = {
  greater_than: FilterType.GreaterThan,
  greater_than_or_equal: FilterType.GreaterThanOrEqualTo,
  less_than: FilterType.LessThan,
  less_than_or_equal: FilterType.LessThanOrEqualTo,
};

const OPPOSITE_FILTER_TYPE: Readonly<
  Record<MetricThresholdOperator, FilterType>
> = {
  greater_than: FilterType.LessThanOrEqualTo,
  greater_than_or_equal: FilterType.LessThan,
  less_than: FilterType.GreaterThanOrEqualTo,
  less_than_or_equal: FilterType.GreaterThan,
};

const DEFAULT_SSL_CHECK_EVERY_MINUTES: number = 60;
const DEFAULT_SSL_WARNING_DAYS: number =
  MonitorCriteriaInstance.DEFAULT_SSL_CERTIFICATE_EXPIRY_WARNING_DAYS;

export function readSetupMonitorKind(
  args: JSONObject,
): SetupMonitorKind | null {
  const raw: string = (ToolArgs.getString(args, "kind") || "")
    .trim()
    .toLowerCase();

  if (Object.values(SetupMonitorKind).includes(raw as SetupMonitorKind)) {
    return raw as SetupMonitorKind;
  }

  return null;
}

function readMetricOperator(args: JSONObject): MetricThresholdOperator {
  const raw: string = (ToolArgs.getString(args, "operator") || "")
    .trim()
    .toLowerCase();

  if (
    raw === "greater_than" ||
    raw === "greater_than_or_equal" ||
    raw === "less_than" ||
    raw === "less_than_or_equal"
  ) {
    return raw;
  }

  return "greater_than";
}

function parseHostOrIp(
  rawAddress: string,
): { destination: IP | Hostname; display: string } | null {
  const trimmed: string = rawAddress.trim();

  if (!trimmed) {
    return null;
  }

  if (IP.isIP(trimmed)) {
    return { destination: IP.fromString(trimmed), display: trimmed };
  }

  // Strip scheme/path if the user handed a URL for ping/port.
  let bare: string = trimmed;
  const httpSchemePattern: RegExp = /^https?:\/\//i;

  if (httpSchemePattern.test(bare)) {
    try {
      const parsed: URL = URL.fromString(bare);
      bare = parsed.hostname.hostname;
    } catch {
      return null;
    }
  } else if (bare.includes("/")) {
    bare = bare.split("/")[0] || "";
  }

  if (IP.isIP(bare)) {
    return { destination: IP.fromString(bare), display: bare };
  }

  if (Hostname.isValid(bare)) {
    return { destination: Hostname.fromString(bare), display: bare };
  }

  return null;
}

interface ParsedMonitorPlan {
  kind: SetupMonitorKind;
  monitorType: MonitorType;
  monitorName: string;
  checkEveryMinutes: number;
  targetDisplay: string;
  sslUrl?: URL | undefined;
  sslWarningDays?: number | undefined;
  hostOrIp?: IP | Hostname | undefined;
  port?: number | undefined;
  metricName?: string | undefined;
  metricThreshold?: number | undefined;
  metricOperator: MetricThresholdOperator;
  logSeverities: Array<LogSeverity>;
  logContains?: string | undefined;
  logCountThreshold: number;
  service?: { id: ObjectID; name: string } | undefined;
  openIncident: boolean;
}

type MonitorPlanReading =
  | { refused: SetupActionRefusal }
  | { plan: ParsedMonitorPlan; seeds: WebsiteMonitorSeeds };

async function readMonitorSeeds(
  ctx: ToolContext,
): Promise<WebsiteMonitorSeeds | null> {
  const [statuses, incidentSeverities, alertSeverities]: [
    Array<MonitorStatus>,
    Array<IncidentSeverity>,
    Array<AlertSeverity>,
  ] = await Promise.all([
    MonitorStatusService.findBy({
      query: { projectId: ctx.projectId },
      select: { _id: true, isOperationalState: true, isOfflineState: true },
      sort: { priority: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: ctx.props,
    }),
    IncidentSeverityService.findBy({
      query: { projectId: ctx.projectId },
      select: { _id: true, name: true, isArchived: true },
      sort: { order: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: ctx.props,
    }),
    AlertSeverityService.findBy({
      query: { projectId: ctx.projectId },
      select: { _id: true, isArchived: true },
      sort: { order: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: ctx.props,
    }),
  ]);

  return pickWebsiteMonitorSeeds({
    statuses,
    incidentSeverities,
    alertSeverities,
  });
}

async function resolveOptionalService(
  ctx: ToolContext,
  serviceName: string | undefined,
): Promise<
  | { service: { id: ObjectID; name: string } | undefined }
  | { refused: SetupActionRefusal }
> {
  const trimmed: string = (serviceName || "").trim();

  if (!trimmed) {
    return { service: undefined };
  }

  const found: Service | null = await ServiceService.findOneBy({
    query: {
      projectId: ctx.projectId,
      name: QueryHelper.findWithSameText(trimmed),
    },
    select: { _id: true, name: true },
    props: ctx.props,
  });

  if (!found?.id) {
    return {
      refused: {
        toldModel: `Nothing proposed: no telemetry service named "${trimmed}" was found in this project. Call query_telemetry_resources to list existing services, or omit service to watch across the whole project.`,
      },
    };
  }

  return {
    service: { id: found.id, name: found.name || trimmed },
  };
}

function buildDefaultMonitorName(
  kind: SetupMonitorKind,
  args: JSONObject,
  targetDisplay: string,
): string {
  const explicit: string = (ToolArgs.getString(args, "name") || "").trim();

  if (explicit) {
    return explicit;
  }

  switch (kind) {
    case SetupMonitorKind.SSL:
      return `${targetDisplay} SSL`;
    case SetupMonitorKind.Port:
      return `${targetDisplay} Port`;
    case SetupMonitorKind.Ping:
      return `${targetDisplay} Ping`;
    case SetupMonitorKind.Metric:
      return `${targetDisplay} Metric Monitor`;
    case SetupMonitorKind.Log:
      return targetDisplay ? `${targetDisplay} Log Monitor` : "Log Monitor";
  }
}

async function readMonitorPlan(
  args: JSONObject,
  ctx: ToolContext,
): Promise<MonitorPlanReading> {
  const kind: SetupMonitorKind | null = readSetupMonitorKind(args);

  if (!kind) {
    return {
      refused: {
        toldModel: `Nothing proposed: set kind to one of ${SETUP_MONITOR_KINDS.join(", ")}.`,
      },
    };
  }

  const checkEveryMinutes: number =
    args["checkEveryMinutes"] !== undefined
      ? readCheckEveryMinutes(args)
      : kind === SetupMonitorKind.SSL
        ? DEFAULT_SSL_CHECK_EVERY_MINUTES
        : 5;

  const openIncident: boolean = Boolean(
    ToolArgs.getBoolean(args, "openIncident"),
  );
  const metricOperator: MetricThresholdOperator = readMetricOperator(args);

  const serviceResult: Awaited<ReturnType<typeof resolveOptionalService>> =
    await resolveOptionalService(ctx, ToolArgs.getString(args, "service"));

  if ("refused" in serviceResult) {
    return { refused: serviceResult.refused };
  }

  let targetDisplay: string = "";
  let sslUrl: URL | undefined = undefined;
  let sslWarningDays: number | undefined = undefined;
  let hostOrIp: IP | Hostname | undefined = undefined;
  let portNumber: number | undefined = undefined;
  let metricName: string | undefined = undefined;
  let metricThreshold: number | undefined = undefined;
  const logSeverities: Array<LogSeverity> = [];
  let logContains: string | undefined = undefined;
  let logCountThreshold: number = 0;

  if (kind === SetupMonitorKind.SSL) {
    const rawAddress: string = (
      ToolArgs.getString(args, "address") || ""
    ).trim();
    const parsed: WebsiteAddress | null = parseWebsiteAddress(rawAddress);

    if (!parsed) {
      return {
        refused: {
          toldModel:
            'Nothing proposed: an SSL certificate monitor needs a domain or HTTPS address (for example "example.com" or "https://api.example.com"). Ask the person which domain to check.',
        },
      };
    }

    const httpsUrl: string = parsed.url.startsWith("http://")
      ? `https://${parsed.url.slice("http://".length)}`
      : parsed.url;

    try {
      sslUrl = URL.fromString(httpsUrl);
    } catch {
      return {
        refused: {
          toldModel: `Nothing proposed: "${rawAddress}" is not a valid HTTPS address for an SSL monitor.`,
        },
      };
    }

    sslWarningDays = ToolArgs.getNumber(args, "warningDays", {
      defaultValue: DEFAULT_SSL_WARNING_DAYS,
      min: 1,
      max: 365,
    });
    targetDisplay = parsed.host;
  } else if (kind === SetupMonitorKind.Port) {
    const rawAddress: string = (
      ToolArgs.getString(args, "address") || ""
    ).trim();
    const parsedHost: { destination: IP | Hostname; display: string } | null =
      parseHostOrIp(rawAddress);

    if (!parsedHost) {
      return {
        refused: {
          toldModel:
            'Nothing proposed: a Port monitor needs a hostname or IP address (for example "db.internal" or "10.0.0.5"). Ask the person which host to check.',
        },
      };
    }

    const rawPort: number | undefined = ToolArgs.getOptionalNumber(
      args,
      "port",
    );

    if (
      rawPort === undefined ||
      !Number.isInteger(rawPort) ||
      rawPort < 1 ||
      rawPort > 65535
    ) {
      return {
        refused: {
          toldModel:
            "Nothing proposed: a Port monitor needs a TCP port number between 1 and 65535 (for example 443, 5432, or 6379). Ask the person which port to check.",
        },
      };
    }

    hostOrIp = parsedHost.destination;
    portNumber = rawPort;
    targetDisplay = `${parsedHost.display}:${rawPort}`;
  } else if (kind === SetupMonitorKind.Ping) {
    const rawAddress: string = (
      ToolArgs.getString(args, "address") || ""
    ).trim();
    const parsedHost: { destination: IP | Hostname; display: string } | null =
      parseHostOrIp(rawAddress);

    if (!parsedHost) {
      return {
        refused: {
          toldModel:
            'Nothing proposed: a Ping monitor needs a hostname or IP address (for example "example.com" or "1.1.1.1"). Ask the person which host to ping.',
        },
      };
    }

    hostOrIp = parsedHost.destination;
    targetDisplay = parsedHost.display;
  } else if (kind === SetupMonitorKind.Metric) {
    metricName = (ToolArgs.getString(args, "metricName") || "").trim();

    if (!metricName) {
      return {
        refused: {
          toldModel:
            'Nothing proposed: a Metric monitor needs metricName (for example "system.cpu.utilization" or "http.server.request.duration"). Use lookup_context to find exact metric names in this project.',
        },
      };
    }

    const rawThreshold: number | undefined = ToolArgs.getOptionalNumber(
      args,
      "threshold",
    );

    if (rawThreshold !== undefined && !Number.isFinite(rawThreshold)) {
      return {
        refused: {
          toldModel: "Nothing proposed: threshold must be a finite number.",
        },
      };
    }

    metricThreshold = rawThreshold;
    targetDisplay = serviceResult.service
      ? `${serviceResult.service.name} (${metricName})`
      : metricName;
  } else if (kind === SetupMonitorKind.Log) {
    logContains =
      (ToolArgs.getString(args, "logContains") || "").trim() || undefined;
    const rawSeverity: string = (
      ToolArgs.getString(args, "logSeverity") || ""
    ).trim();

    if (rawSeverity) {
      const normalized: LogSeverity | null = normalizeLogSeverity(rawSeverity);

      if (!normalized) {
        return {
          refused: {
            toldModel: `Nothing proposed: "${rawSeverity}" is not a valid log severity. Use one of Error, Fatal, Warning, Information, Debug, or Trace.`,
          },
        };
      }

      logSeverities.push(normalized);
    } else if (!logContains && !serviceResult.service) {
      // Sensible default when no filter is given: watch Error + Fatal logs.
      logSeverities.push(LogSeverity.Error, LogSeverity.Fatal);
    }

    const rawThreshold: number | undefined = ToolArgs.getOptionalNumber(
      args,
      "threshold",
    );
    logCountThreshold =
      rawThreshold !== undefined &&
      Number.isFinite(rawThreshold) &&
      rawThreshold >= 0
        ? Math.floor(rawThreshold)
        : 0;

    targetDisplay =
      serviceResult.service?.name ||
      logContains ||
      (logSeverities.length > 0 ? logSeverities.join("/") : "Logs");
  }

  const seeds: WebsiteMonitorSeeds | null = await readMonitorSeeds(ctx);

  if (!seeds) {
    return {
      refused: {
        toldModel:
          "Nothing proposed: this project is missing its default operational/offline monitor statuses or incident/alert severities. Configure them under Monitors > Settings > Monitor Status and Incidents/Alerts > Settings.",
      },
    };
  }

  const monitorName: string = buildDefaultMonitorName(
    kind,
    args,
    targetDisplay,
  );

  return {
    plan: {
      kind,
      monitorType: KIND_TO_MONITOR_TYPE[kind],
      monitorName,
      checkEveryMinutes,
      targetDisplay,
      sslUrl,
      sslWarningDays,
      hostOrIp,
      port: portNumber,
      metricName,
      metricThreshold,
      metricOperator,
      logSeverities,
      logContains,
      logCountThreshold,
      service: serviceResult.service,
      openIncident,
    },
    seeds,
  };
}

function buildMonitorStepsForPlan(data: {
  plan: ParsedMonitorPlan;
  seeds: WebsiteMonitorSeeds;
  translator?: Translator | undefined;
}): MonitorSteps {
  const { plan, seeds, translator } = data;
  const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
    defaultMonitorStatusId: seeds.operationalStatusId,
    monitorType: plan.monitorType,
    monitorName: plan.monitorName,
    onlineMonitorStatusId: seeds.operationalStatusId,
    offlineMonitorStatusId: seeds.offlineStatusId,
    defaultIncidentSeverityId: seeds.incidentSeverityId,
    defaultAlertSeverityId: seeds.alertSeverityId,
    translator,
  });

  const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;

  if (plan.kind === SetupMonitorKind.SSL && plan.sslUrl) {
    step.setMonitorDestination(plan.sslUrl);

    if (plan.sslWarningDays !== undefined) {
      for (const criteria of step.data?.monitorCriteria?.data
        ?.monitorCriteriaInstanceArray || []) {
        for (const filter of criteria.data?.filters || []) {
          if (filter.checkOn === CheckOn.ExpiresInDays) {
            filter.value = plan.sslWarningDays;
          }
        }
      }
    }
  } else if (
    plan.kind === SetupMonitorKind.Port &&
    plan.hostOrIp &&
    plan.port
  ) {
    step.setMonitorDestination(plan.hostOrIp);
    step.setPort(new Port(plan.port));
  } else if (plan.kind === SetupMonitorKind.Ping && plan.hostOrIp) {
    step.setMonitorDestination(plan.hostOrIp);
  } else if (plan.kind === SetupMonitorKind.Metric && plan.metricName) {
    const metricConfig: MonitorStepMetricMonitor = {
      ...MonitorStepMetricMonitorUtil.getDefault(),
      rollingTime: RollingTime.Past5Minutes,
      ...(plan.service ? { telemetryServiceIds: [plan.service.id] } : {}),
      metricViewConfig: {
        queryConfigs: [
          {
            id: "a",
            metricAliasData: {
              metricVariable: "a",
              title: plan.metricName,
              description: undefined,
              legend: plan.metricName,
              legendUnit: undefined,
            },
            metricQueryData: {
              filterData: {
                metricName: plan.metricName,
              },
            },
          },
        ],
        formulaConfigs: [],
      },
    };
    step.setMetricMonitor(metricConfig);

    if (plan.metricThreshold !== undefined) {
      const triggerInstance: MonitorCriteriaInstance =
        new MonitorCriteriaInstance();
      triggerInstance.data = {
        id: ObjectID.generate().toString(),
        name: `${plan.monitorName} threshold breached`,
        description: `Triggers when ${plan.metricName} crosses ${plan.metricThreshold}.`,
        monitorStatusId: seeds.offlineStatusId,
        filterCondition: FilterCondition.All,
        filters: [
          {
            checkOn: CheckOn.MetricValue,
            filterType: OPERATOR_TO_FILTER_TYPE[plan.metricOperator],
            value: plan.metricThreshold,
            metricMonitorOptions: {
              metricAggregationType: EvaluateOverTimeType.AnyValue,
              metricAlias: "a",
            },
          },
        ],
        changeMonitorStatus: true,
        createIncidents: plan.openIncident,
        createAlerts: !plan.openIncident,
        incidents: plan.openIncident
          ? [
              {
                title: `${plan.monitorName} threshold breached`,
                description: `${plan.metricName} crossed threshold ${plan.metricThreshold}.`,
                incidentSeverityId: seeds.incidentSeverityId,
                autoResolveIncident: true,
                id: ObjectID.generate().toString(),
              },
            ]
          : [],
        alerts: !plan.openIncident
          ? [
              {
                title: `${plan.monitorName} threshold breached`,
                description: `${plan.metricName} crossed threshold ${plan.metricThreshold}.`,
                alertSeverityId: seeds.alertSeverityId,
                autoResolveAlert: true,
                id: ObjectID.generate().toString(),
              },
            ]
          : [],
      };

      const recoveryInstance: MonitorCriteriaInstance =
        new MonitorCriteriaInstance();
      recoveryInstance.data = {
        id: ObjectID.generate().toString(),
        name: `${plan.monitorName} healthy`,
        description: `${plan.metricName} returned within threshold ${plan.metricThreshold}.`,
        monitorStatusId: seeds.operationalStatusId,
        filterCondition: FilterCondition.All,
        filters: [
          {
            checkOn: CheckOn.MetricValue,
            filterType: OPPOSITE_FILTER_TYPE[plan.metricOperator],
            value: plan.metricThreshold,
            metricMonitorOptions: {
              metricAggregationType: EvaluateOverTimeType.AnyValue,
              metricAlias: "a",
            },
          },
        ],
        changeMonitorStatus: true,
        createIncidents: false,
        createAlerts: false,
        incidents: [],
        alerts: [],
      };

      const criteria: MonitorCriteria = new MonitorCriteria();
      criteria.data = {
        monitorCriteriaInstanceArray: [triggerInstance, recoveryInstance],
      };
      step.setMonitorCriteria(criteria);
    }
  } else if (plan.kind === SetupMonitorKind.Log) {
    const logConfig: MonitorStepLogMonitor = {
      ...MonitorStepLogMonitorUtil.getDefault(),
      body: plan.logContains || "",
      severityTexts: plan.logSeverities,
      telemetryServiceIds: plan.service ? [plan.service.id] : [],
      lastXSecondsOfLogs: Math.max(60, plan.checkEveryMinutes * 60),
    };
    step.setLogMonitor(logConfig);

    const triggerInstance: MonitorCriteriaInstance =
      new MonitorCriteriaInstance();
    triggerInstance.data = {
      id: ObjectID.generate().toString(),
      name: `${plan.monitorName} matched logs`,
      description: `Triggers when matching log count exceeds ${plan.logCountThreshold}.`,
      monitorStatusId: seeds.offlineStatusId,
      filterCondition: FilterCondition.All,
      filters: [
        {
          checkOn: CheckOn.LogCount,
          filterType: FilterType.GreaterThan,
          value: plan.logCountThreshold,
        },
      ],
      changeMonitorStatus: true,
      createIncidents: plan.openIncident,
      createAlerts: !plan.openIncident,
      incidents: plan.openIncident
        ? [
            {
              title: `${plan.monitorName} matched logs`,
              description: `Matching log count exceeded ${plan.logCountThreshold}.`,
              incidentSeverityId: seeds.incidentSeverityId,
              autoResolveIncident: true,
              id: ObjectID.generate().toString(),
            },
          ]
        : [],
      alerts: !plan.openIncident
        ? [
            {
              title: `${plan.monitorName} matched logs`,
              description: `Matching log count exceeded ${plan.logCountThreshold}.`,
              alertSeverityId: seeds.alertSeverityId,
              autoResolveAlert: true,
              id: ObjectID.generate().toString(),
            },
          ]
        : [],
    };

    const recoveryInstance: MonitorCriteriaInstance =
      new MonitorCriteriaInstance();
    recoveryInstance.data = {
      id: ObjectID.generate().toString(),
      name: `${plan.monitorName} healthy`,
      description: `Matching log count is at or below ${plan.logCountThreshold}.`,
      monitorStatusId: seeds.operationalStatusId,
      filterCondition: FilterCondition.All,
      filters: [
        {
          checkOn: CheckOn.LogCount,
          filterType: FilterType.LessThanOrEqualTo,
          value: plan.logCountThreshold,
        },
      ],
      changeMonitorStatus: true,
      createIncidents: false,
      createAlerts: false,
      incidents: [],
      alerts: [],
    };

    const criteria: MonitorCriteria = new MonitorCriteria();
    criteria.data = {
      monitorCriteriaInstanceArray: [triggerInstance, recoveryInstance],
    };
    step.setMonitorCriteria(criteria);
  }

  return steps;
}

function describePlanForApprovalCard(
  plan: ParsedMonitorPlan,
): Array<AIActionSentence> {
  const lines: Array<AIActionSentence> = [];

  if (plan.kind === SetupMonitorKind.SSL) {
    lines.push(
      aiActionSentence(AI_ACTION_LINES.sslMonitorChecks, {
        target: plan.targetDisplay,
        days: plan.sslWarningDays ?? DEFAULT_SSL_WARNING_DAYS,
      }),
    );
  } else if (plan.kind === SetupMonitorKind.Port) {
    lines.push(
      aiActionSentence(AI_ACTION_LINES.portMonitorChecks, {
        target: plan.hostOrIp?.toString() || plan.targetDisplay,
        port: plan.port ?? 0,
      }),
    );
  } else if (plan.kind === SetupMonitorKind.Ping) {
    lines.push(
      aiActionSentence(AI_ACTION_LINES.pingMonitorChecks, {
        target: plan.targetDisplay,
      }),
    );
  } else if (plan.kind === SetupMonitorKind.Metric) {
    lines.push(
      aiActionSentence(AI_ACTION_LINES.metricMonitorChecks, {
        metric: plan.metricName || plan.monitorName,
      }),
    );
  } else if (plan.kind === SetupMonitorKind.Log) {
    lines.push(aiActionSentence(AI_ACTION_LINES.logMonitorChecks));
  }

  return lines;
}

export const SetUpMonitorTool: ObservabilityTool = {
  name: "set_up_monitor",
  description:
    "Set up an SSL certificate, TCP Port, Ping, Metric, or Log monitor in one call, with sensible default criteria and monitoring interval. Use set_up_website_monitoring for Website/API HTTP monitors, and set_up_service_monitor for recommended service monitors; use this tool for SSL expiry checks, TCP port checks, ping reachability checks, metric threshold monitors, and log pattern/severity monitors. Always shows an approval card in every permission mode.",
  inputSchema: {
    type: "object",
    properties: {
      kind: {
        type: "string",
        enum: [...SETUP_MONITOR_KINDS],
        description:
          "Monitor type to create: ssl (SSL certificate expiry), port (TCP port), ping (ICMP ping), metric (metric threshold), or log (log pattern/severity).",
      },
      name: {
        type: "string",
        description:
          "Optional monitor name. Defaults to a sensible name from the target or metric.",
      },
      address: {
        type: "string",
        description:
          "Domain, URL, hostname, or IP address (required for ssl, port, and ping monitors).",
      },
      port: {
        type: "number",
        description: "TCP port number 1–65535 (required when kind is port).",
      },
      warningDays: {
        type: "number",
        description:
          "For ssl monitors: warn this many days before expiry (1–365). Defaults to 14.",
      },
      metricName: {
        type: "string",
        description:
          "For metric monitors: exact metric name to watch (use lookup_context to discover metric names).",
      },
      threshold: {
        type: "number",
        description:
          "For metric monitors: numeric threshold value. For log monitors: matching log count above which to alert (defaults to 0).",
      },
      operator: {
        type: "string",
        enum: [
          "greater_than",
          "greater_than_or_equal",
          "less_than",
          "less_than_or_equal",
        ],
        description:
          "For metric monitors with a threshold: comparison operator. Defaults to greater_than.",
      },
      logSeverity: {
        type: "string",
        enum: ["Error", "Fatal", "Warning", "Information", "Debug", "Trace"],
        description:
          "For log monitors: log severity to match (defaults to Error and Fatal when no text filter is given).",
      },
      logContains: {
        type: "string",
        description: "For log monitors: substring the log body must contain.",
      },
      service: {
        type: "string",
        description:
          "Optional telemetry service name to scope a metric or log monitor to.",
      },
      checkEveryMinutes: {
        type: "number",
        description:
          "Check interval in minutes: 1, 2, 5, 10, 15, 30, or 60. Defaults to 60 for ssl and 5 for other kinds.",
      },
      openIncident: {
        type: "boolean",
        description:
          "For metric and log monitors: open an incident instead of an alert when triggered. Defaults to false (opens an alert).",
      },
    },
    required: ["kind"],
  },
  get requiredPermissions(): Array<Permission> {
    return new Monitor().getCreatePermissions();
  },
  isMutation: true,
  setupAction: { planOrder: SETUP_PLAN_ORDER.monitor },
  buildActionTitle: (args: JSONObject): AIActionSentence => {
    const kind: SetupMonitorKind | null = readSetupMonitorKind(args);
    const label: string =
      ToolArgs.getString(args, "name") ||
      ToolArgs.getString(args, "address") ||
      ToolArgs.getString(args, "metricName") ||
      ToolArgs.getString(args, "logContains") ||
      "";

    if (kind && label) {
      return aiActionSentence(AI_ACTION_TITLES.setUpMonitor, {
        kind: KIND_LABELS[kind],
        monitor: JSON.stringify(label),
      });
    }

    return aiActionSentence(AI_ACTION_TITLES.setUpMonitorUnnamed);
  },
  prepareMutation: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<PreparedMutation> => {
    try {
      const reading: MonitorPlanReading = await readMonitorPlan(args, ctx);

      if ("refused" in reading) {
        return { arguments: args };
      }

      const price: AIActionSentence | null =
        await describeMonitorPriceForPerson(ctx);

      return {
        arguments: {
          ...args,
          name: reading.plan.monitorName,
          checkEveryMinutes: reading.plan.checkEveryMinutes,
        },
        title: aiActionSentence(AI_ACTION_TITLES.setUpMonitor, {
          kind: KIND_LABELS[reading.plan.kind],
          monitor: JSON.stringify(reading.plan.monitorName),
        }),
        namedArguments: ["kind", "name"],
        description: [
          ...describePlanForApprovalCard(reading.plan),
          ...(price ? [price] : []),
        ],
        describedArguments: ["address", "port", "warningDays", "metricName"],
      };
    } catch {
      return { arguments: args };
    }
  },
  checkBeforeApproval: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<SetupActionRefusal | null> => {
    try {
      const reading: MonitorPlanReading = await readMonitorPlan(args, ctx);

      if ("refused" in reading) {
        return reading.refused;
      }
    } catch {
      // Unreadable now: execute reports the exact error.
    }

    try {
      const planRefusal: string | null = await readMonitorPlanRefusal(ctx);

      if (planRefusal) {
        return {
          toldModel: `Nothing proposed: the project's plan does not allow it now. ${planRefusal} Tell the person what is needed, in these words.`,
          refusal: AIToolRefusal.Plan,
        };
      }
    } catch {
      // Unreadable now: execute reports the exact error.
    }

    return null;
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const reading: MonitorPlanReading = await readMonitorPlan(args, ctx);

    if ("refused" in reading) {
      throw new BadDataException(reading.refused.toldModel);
    }

    const language: string = await readSetupRecordsLanguage(ctx);
    const translator: Translator | undefined =
      getRecordWordsTranslator(language);
    const monitorSteps: MonitorSteps = buildMonitorStepsForPlan({
      plan: reading.plan,
      seeds: reading.seeds,
      translator,
    });

    const validationError: string | null = MonitorSteps.getValidationError(
      monitorSteps,
      reading.plan.monitorType,
    );

    if (validationError) {
      throw new BadDataException(validationError);
    }

    const monitor: Monitor = new Monitor();
    monitor.projectId = ctx.projectId;
    monitor.name = reading.plan.monitorName;
    monitor.monitorType = reading.plan.monitorType;
    monitor.monitoringInterval = getMonitoringIntervalForMinutes(
      reading.plan.checkEveryMinutes,
    );
    monitor.monitorSteps = monitorSteps;
    monitor.currentMonitorStatusId = reading.seeds.operationalStatusId;

    const created: Monitor = await MonitorService.create({
      data: monitor,
      miscDataProps: {
        ...getNumbersTakenNameData(),
      },
      props: ctx.props,
    });

    const monitorId: string = created.id!.toString();
    const monitorName: string = created.name || reading.plan.monitorName;

    return {
      dataForLlm: `Created ${KIND_LABELS[reading.plan.kind]} monitor "${monitorName}" (id: ${monitorId}), checked every ${reading.plan.checkEveryMinutes} minute(s).`,
      rowCount: 1,
      ...citationSentence(AI_TOOL_CITATIONS.setUpMonitor, {
        name: monitorName,
      }),
      citationTarget: {
        type: AIChatCitationTargetType.MonitorView,
        params: { monitorId },
      },
      redactionCount: 0,
      isTruncated: false,
      widget: WidgetBuilder.actionCard({
        title: "Monitor set up",
        heading: monitorName,
        words: {
          kind: aiActionTerm(AI_ACTION_CARD_KINDS.monitor),
          line: [
            aiActionPluralSentence(
              AI_ACTION_PLURAL_LINES.checkedEveryMinutes,
              reading.plan.checkEveryMinutes,
            ),
            ...(reading.plan.kind === SetupMonitorKind.Metric ||
            reading.plan.kind === SetupMonitorKind.Log
              ? reading.plan.openIncident
                ? []
                : [aiActionSentence(AI_ACTION_CARD_LINES.opensAlertsForTeam)]
              : []),
          ],
          facts: reading.plan.targetDisplay
            ? [
                aiActionCardFact(
                  AI_ACTION_CARD_FACTS.address,
                  reading.plan.targetDisplay,
                ),
              ]
            : [],
        },
        link: {
          type: AIChatCitationTargetType.MonitorView,
          params: { monitorId },
        },
      }),
    };
  },
};
