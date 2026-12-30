import HTTPMethod from "../API/HTTPMethod";
import Hostname from "../API/Hostname";
import URL from "../API/URL";
import DatabaseProperty from "../Database/DatabaseProperty";
import Dictionary from "../Dictionary";
import BadDataException from "../Exception/BadDataException";
import IP from "../IP/IP";
import { JSONObject, ObjectType } from "../JSON";
import JSONFunctions from "../JSONFunctions";
import { joinSerializableObjectDictionary } from "../JoinedSerializableObjects";
import ObjectID from "../ObjectID";
import Port from "../Port";
import { Translator } from "../Translator";
import MonitorCriteria from "./MonitorCriteria";
import MonitorStepLogMonitor, {
  MonitorStepLogMonitorUtil,
} from "./MonitorStepLogMonitor";
import MonitorStepSecurityEventsMonitor, {
  MonitorStepSecurityEventsMonitorUtil,
} from "./MonitorStepSecurityEventsMonitor";
import MonitorStepLlmMonitor, {
  MonitorStepLlmMonitorUtil,
} from "./MonitorStepLlmMonitor";
import MonitorType, { MonitorTypeHelper } from "./MonitorType";
import { isFleetScopedInfrastructureStepData } from "./FleetMonitorScope";
import BrowserType from "./SyntheticMonitors//BrowserType";
import ScreenSizeType from "./SyntheticMonitors/ScreenSizeType";

/*
 * What a new Synthetic monitor runs its script in: one browser at one screen
 * size. A Synthetic step runs once for each browser and screen size picked,
 * and with none picked it runs nothing at all - the probe loops over both
 * lists - while the form asked for them with every box empty. Chromium on a
 * desktop screen is what most people want first; more is a tick away.
 */
export const SYNTHETIC_MONITOR_DEFAULT_BROWSER_TYPES: Array<BrowserType> = [
  BrowserType.Chromium,
];
export const SYNTHETIC_MONITOR_DEFAULT_SCREEN_SIZE_TYPES: Array<ScreenSizeType> =
  [ScreenSizeType.Desktop];

/*
 * Why a Synthetic step cannot be saved without a browser or a screen size:
 * it would run nothing. The Dashboard translates these (the same words are
 * keys in its locale files: Utils/Form/Monitor/SyntheticMonitorCopy.ts).
 */
export const SYNTHETIC_MONITOR_BROWSER_REQUIRED_MESSAGE: string =
  "Pick at least one browser to run the script in.";
export const SYNTHETIC_MONITOR_SCREEN_SIZE_REQUIRED_MESSAGE: string =
  "Pick at least one screen size to run the script at.";
import MonitorStepTraceMonitor, {
  MonitorStepTraceMonitorUtil,
} from "./MonitorStepTraceMonitor";
import MonitorStepMetricMonitor, {
  MonitorStepMetricMonitorUtil,
} from "./MonitorStepMetricMonitor";
import MonitorStepRollingTime from "./MonitorStepRollingTime";
import StatusCodeRanges, { StatusCodeRange } from "./StatusCodeRanges";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "./MonitorStepExceptionMonitor";
import MonitorStepProfileMonitor, {
  MonitorStepProfileMonitorUtil,
} from "./MonitorStepProfileMonitor";
import MonitorStepNetworkDeviceMonitor, {
  MonitorStepNetworkDeviceMonitorUtil,
} from "./MonitorStepNetworkDeviceMonitor";
import MonitorStepSnmpMonitor, {
  MonitorStepSnmpMonitorUtil,
} from "./MonitorStepSnmpMonitor";
import MonitorStepDnsMonitor, {
  MonitorStepDnsMonitorUtil,
} from "./MonitorStepDnsMonitor";
import MonitorStepDomainMonitor, {
  MonitorStepDomainMonitorUtil,
} from "./MonitorStepDomainMonitor";
import MonitorStepDnssecMonitor, {
  MonitorStepDnssecMonitorUtil,
} from "./MonitorStepDnssecMonitor";
import MonitorStepSqlMonitor, {
  MonitorStepSqlMonitorUtil,
} from "./MonitorStepSqlMonitor";
import MonitorStepDatabaseMonitor, {
  MonitorStepDatabaseMonitorUtil,
} from "./MonitorStepDatabaseMonitor";
import SqlDatabaseType from "./SqlDatabaseType";
import MonitorStepExternalStatusPageMonitor, {
  MonitorStepExternalStatusPageMonitorUtil,
} from "./MonitorStepExternalStatusPageMonitor";
import MonitorStepProbeStatusMonitor, {
  MonitorStepProbeStatusMonitorUtil,
} from "./MonitorStepProbeStatusMonitor";
import MonitorStepKubernetesMonitor, {
  MonitorStepKubernetesMonitorUtil,
} from "./MonitorStepKubernetesMonitor";
import MonitorStepDockerMonitor, {
  MonitorStepDockerMonitorUtil,
} from "./MonitorStepDockerMonitor";
import MonitorStepHostMonitor, {
  MonitorStepHostMonitorUtil,
} from "./MonitorStepHostMonitor";
import MonitorStepPodmanMonitor, {
  MonitorStepPodmanMonitorUtil,
} from "./MonitorStepPodmanMonitor";
import MonitorStepProxmoxMonitor, {
  MonitorStepProxmoxMonitorUtil,
} from "./MonitorStepProxmoxMonitor";
import MonitorStepOpenStackMonitor, {
  MonitorStepOpenStackMonitorUtil,
} from "./MonitorStepOpenStackMonitor";
import MonitorStepVMwareMonitor, {
  MonitorStepVMwareMonitorUtil,
} from "./MonitorStepVMwareMonitor";
import MonitorStepDockerSwarmMonitor, {
  MonitorStepDockerSwarmMonitorUtil,
} from "./MonitorStepDockerSwarmMonitor";
import MonitorStepCephMonitor, {
  MonitorStepCephMonitorUtil,
} from "./MonitorStepCephMonitor";
import MonitorStepStorageArrayMonitor, {
  MonitorStepStorageArrayMonitorUtil,
} from "./MonitorStepStorageArrayMonitor";
import MonitorStepXcpNgMonitor, {
  MonitorStepXcpNgMonitorUtil,
} from "./MonitorStepXcpNgMonitor";
import MonitorStepIoTMonitor, {
  MonitorStepIoTMonitorUtil,
} from "./MonitorStepIoTMonitor";
import MetricsViewConfig from "../Metrics/MetricsViewConfig";
import MetricQueryConfigData from "../Metrics/MetricQueryConfigData";
import MonitorTemplateSyncFieldUtil from "./MonitorTemplateSyncField";
import {
  getSecurityWatchlistFiltersProblem,
  readSecurityWatchlistFilters,
} from "../SecurityEvent/SecurityWatchlistFilter";
import { TotpSecrets, readTotpSecrets } from "../../Utils/Totp/TotpParameters";
import { readSecretValuesToHide } from "../../Utils/Monitor/MonitorSecretValuesToHide";
import { getPromQLMonitorExpressionProblem } from "../../Utils/PromQL/PromQLMonitorExpression";
import MetricConditionNames from "../../Utils/Monitor/MetricConditionNames";
import MonitorRequestBody from "../../Utils/Monitor/MonitorRequestBody";
import MonitorRequestBodyFormat, {
  MonitorRequestBodyFormatUtil,
} from "./MonitorRequestBodyFormat";

/*
 * Caps and defaults for per-step request timeout and retry settings.
 * Users may lower these via the UI; values higher than the cap are clamped.
 * The retry values count retries AFTER the first attempt, so 0 means exactly
 * one attempt and 3 means up to four.
 */
export const MAX_MONITOR_REQUEST_TIMEOUT_IN_MS: number = 60000; // 60 seconds
export const DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS: number = 60000;

/*
 * Ping and IP wait 5 seconds for a reply when the step sets no timeout
 * (#12301). Their wait starts after the last of an attempt's echo requests,
 * and a reply takes milliseconds: the 60 seconds of the TCP and HTTP checks
 * only made an attempt at a host that is down last a minute. A step that
 * sets a timeout still gets it, up to the maximum.
 */
export const DEFAULT_PING_REQUEST_TIMEOUT_IN_MS: number = 5000;
export const MAX_MONITOR_RETRY_COUNT: number = 3;
export const DEFAULT_MONITOR_RETRY_COUNT: number = 3;

export const clampMonitorRequestTimeoutInMs: (value: number) => number = (
  value: number,
): number => {
  if (!value || value <= 0) {
    return DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS;
  }
  if (value > MAX_MONITOR_REQUEST_TIMEOUT_IN_MS) {
    return MAX_MONITOR_REQUEST_TIMEOUT_IN_MS;
  }
  return value;
};

export const clampMonitorRetryCount: (value: number) => number = (
  value: number,
): number => {
  if (value === undefined || value === null || isNaN(value) || value < 0) {
    return DEFAULT_MONITOR_RETRY_COUNT;
  }
  if (value > MAX_MONITOR_RETRY_COUNT) {
    return MAX_MONITOR_RETRY_COUNT;
  }
  return value;
};

export interface MonitorStepType {
  id: string;
  // Template policy: keep these fields from each linked monitor during sync.
  doNotSyncFields?: Array<string> | undefined;
  monitorDestination?: URL | IP | Hostname | undefined;

  monitorCriteria: MonitorCriteria;

  // this is for API monitor.
  requestType: HTTPMethod;
  requestHeaders?: Dictionary<string> | undefined;
  requestBody?: string | undefined;
  /*
   * How the body is sent (#10736): JSON when unset - as every step saved
   * before the format existed is - or text, sent exactly as written
   * (MonitorRequestBodyFormat).
   */
  requestBodyFormat?: MonitorRequestBodyFormat | undefined;

  // this is used for API and Website monitor
  doNotFollowRedirects?: boolean | undefined;
  allowSelfSignedCertificates?: boolean | undefined;

  /*
   * mTLS / client certificate authentication (API and Website monitors).
   * Values can be raw PEM strings or {{monitorSecrets.name}} references.
   */
  tlsClientCertificate?: string | undefined;
  tlsClientKey?: string | undefined;
  tlsClientKeyPassphrase?: string | undefined;

  // this is for port monitors.
  monitorDestinationPort?: Port | undefined;

  /*
   * Whether a Port monitor is up only once the directory behind its port has
   * answered an LDAP question (#14359): one that hangs still accepts
   * connections. Off when unset.
   */
  requireLdapAnswer?: boolean | undefined;

  // this is for custom code monitors or synthetic monitors.
  customCode?: string | undefined;

  // this is for synthetic monitors.
  screenSizeTypes?: Array<ScreenSizeType> | undefined;
  browserTypes?: Array<BrowserType> | undefined;

  // retry count for synthetic monitors - number of times to retry on error
  retryCountOnError?: number | undefined;

  /*
   * Per-step request timeout in milliseconds for probe-based monitors
   * (Website, API, Ping, IP, Port, SSLCertificate). Defaults to and is
   * capped at 60000 ms (60 seconds).
   */
  requestTimeoutInMs?: number | undefined;

  /*
   * Per-step retry count for probe-based monitors when a check fails. It
   * counts retries after the first attempt: 0 means one attempt, 2 means up
   * to three. Defaults to and is capped at 3 on the probe.
   */
  retryCount?: number | undefined;

  // Log monitor type.
  logMonitor?: MonitorStepLogMonitor | undefined;

  // Security events monitor type.
  securityEventsMonitor?: MonitorStepSecurityEventsMonitor | undefined;

  // AI / LLM monitor type: what makes an answer bad, and where to look.
  llmMonitor?: MonitorStepLlmMonitor | undefined;

  // trace monitor type.
  traceMonitor?: MonitorStepTraceMonitor | undefined;

  // Metric Monitor
  metricMonitor: MonitorStepMetricMonitor | undefined;

  // Exception monitor
  exceptionMonitor?: MonitorStepExceptionMonitor | undefined;

  // Profile monitor
  profileMonitor?: MonitorStepProfileMonitor | undefined;

  /*
   * SNMP config carrier. For Network Device monitors this is populated
   * server-side (hydrated from the referenced NetworkDevice) when work is
   * handed to probes — it is never set by users.
   */
  snmpMonitor?: MonitorStepSnmpMonitor | undefined;

  // Network Device monitor (references a NetworkDevice resource)
  networkDeviceMonitor?: MonitorStepNetworkDeviceMonitor | undefined;

  // DNS monitor
  dnsMonitor?: MonitorStepDnsMonitor | undefined;

  // Domain monitor
  domainMonitor?: MonitorStepDomainMonitor | undefined;

  // DNSSEC monitor
  dnssecMonitor?: MonitorStepDnssecMonitor | undefined;

  // SQL Query monitor
  sqlMonitor?: MonitorStepSqlMonitor | undefined;

  // Database Health monitor (built-in catalog metrics, no user query)
  databaseMonitor?: MonitorStepDatabaseMonitor | undefined;

  // External Status Page monitor
  externalStatusPageMonitor?: MonitorStepExternalStatusPageMonitor | undefined;

  // Kubernetes monitor
  kubernetesMonitor?: MonitorStepKubernetesMonitor | undefined;

  // Docker monitor
  dockerMonitor?: MonitorStepDockerMonitor | undefined;

  // Host monitor
  hostMonitor?: MonitorStepHostMonitor | undefined;

  // Podman monitor
  podmanMonitor?: MonitorStepPodmanMonitor | undefined;

  // Proxmox monitor
  proxmoxMonitor?: MonitorStepProxmoxMonitor | undefined;

  // OpenStack monitor
  openstackMonitor?: MonitorStepOpenStackMonitor | undefined;

  // VMware monitor
  vmwareMonitor?: MonitorStepVMwareMonitor | undefined;

  // XCP-ng monitor
  xcpNgMonitor?: MonitorStepXcpNgMonitor | undefined;

  // Docker Swarm monitor
  dockerSwarmMonitor?: MonitorStepDockerSwarmMonitor | undefined;

  // Ceph monitor
  cephMonitor?: MonitorStepCephMonitor | undefined;

  // Storage array monitor
  storageArrayMonitor?: MonitorStepStorageArrayMonitor | undefined;

  // IoT monitor
  iotMonitor?: MonitorStepIoTMonitor | undefined;

  // Probe Status monitor: the probes it watches.
  probeStatusMonitor?: MonitorStepProbeStatusMonitor | undefined;

  /*
   * The one-time code (TOTP) monitor secrets this step references, by
   * name, as the server hands the step to a probe (issue #9703): what the
   * probe makes each {{monitorSecrets.NAME}} code from at the moment the
   * check uses it (Common/Utils/Monitor/MonitorSecretTotp). Never set by
   * users and never stored: a write to the database leaves it out
   * (MonitorStep.toDatabaseJSON).
   */
  totpSecrets?: TotpSecrets | undefined;

  /*
   * The values of the Text monitor secrets the server filled into this
   * step, as it hands the step to a probe (issue #10875): what the probe
   * hides in every line it logs while it runs the step
   * (Common/Utils/Monitor/MonitorSecretValuesToHide). Never set by users,
   * never stored (MonitorStep.toDatabaseJSON), and handed only to a probe
   * that declares it hides them (ProbeCapability.HideSecretValuesInLogs).
   */
  secretValuesToHide?: Array<string> | undefined;

  /*
   * Precomputed by the server before stripping monitorCriteria from
   * /monitor/list responses (#11745) so Website probes still know whether a
   * GET check can safely use HEAD. Never set by users or stored in Postgres.
   */
  useHeadRequest?: boolean | undefined;

  /*
   * Precomputed by the server before stripping monitorCriteria from
   * /monitor/list responses (#11745) so DNS probes only fork `dig +dnssec`
   * when a DNSSEC criterion actually inspects it. Never stored in Postgres.
   */
  checkDnssec?: boolean | undefined;

  /*
   * Precomputed by the server for Website and API probes before it strips
   * monitorCriteria (#12305): the error statuses (400-599) the criteria take
   * as healthy, as ranges ([[401, 401]]). An answer with one is the answer
   * the check is for, and the probe does not try it again
   * (MonitorStepRetryHints). Never set by users or stored in Postgres.
   */
  healthyErrorStatusCodes?: Array<StatusCodeRange> | undefined;

  /*
   * Precomputed with it (#12305): whether the probe tries a response slower
   * than ten seconds again - only when a criteria reads the response time.
   * Never set by users or stored in Postgres.
   */
  retrySlowResponses?: boolean | undefined;
}

export interface MonitorStepValidationOptions {
  /*
   * Monitor templates can leave instance-specific targets (such as a Network
   * Device binding) unset because each provisioned monitor rebinds its own
   * device (NetworkDeviceMonitorTemplateUtil.rebindMonitorSteps,
   * NetworkAlertPolicyBootstrapUtil.buildRecommendedMonitorTemplate).
   */
  isMonitorTemplate?: boolean | undefined;
}

/*
 * What a step carries only on its way to a probe, filled in by the server
 * as it hands the step over: never written to the database
 * (MonitorStep.toDatabaseJSON).
 */
const PROBE_ONLY_FIELDS: ReadonlyArray<string> = [
  "totpSecrets",
  "secretValuesToHide",
  "useHeadRequest",
  "checkDnssec",
  "healthyErrorStatusCodes",
  "retrySlowResponses",
];

export default class MonitorStep extends DatabaseProperty {
  public data: MonitorStepType | undefined = undefined;

  public constructor() {
    super();

    this.data = {
      id: ObjectID.generate().toString(),
      monitorDestination: undefined,
      doNotFollowRedirects: undefined,
      allowSelfSignedCertificates: undefined,
      tlsClientCertificate: undefined,
      tlsClientKey: undefined,
      tlsClientKeyPassphrase: undefined,
      monitorDestinationPort: undefined,
      requireLdapAnswer: undefined,
      monitorCriteria: new MonitorCriteria(),
      requestType: HTTPMethod.GET,
      requestHeaders: undefined,
      requestBody: undefined,
      requestBodyFormat: undefined,
      customCode: undefined,
      screenSizeTypes: undefined,
      browserTypes: undefined,
      retryCountOnError: undefined,
      requestTimeoutInMs: undefined,
      retryCount: undefined,
      logMonitor: undefined,
      securityEventsMonitor: undefined,
      llmMonitor: undefined,
      traceMonitor: undefined,
      metricMonitor: undefined,
      exceptionMonitor: undefined,
      profileMonitor: undefined,
      snmpMonitor: undefined,
      networkDeviceMonitor: undefined,
      dnsMonitor: undefined,
      domainMonitor: undefined,
      dnssecMonitor: undefined,
      sqlMonitor: undefined,
      databaseMonitor: undefined,
      externalStatusPageMonitor: undefined,
      kubernetesMonitor: undefined,
      dockerMonitor: undefined,
      hostMonitor: undefined,
      podmanMonitor: undefined,
      proxmoxMonitor: undefined,
      openstackMonitor: undefined,
      vmwareMonitor: undefined,
      xcpNgMonitor: undefined,
      dockerSwarmMonitor: undefined,
      cephMonitor: undefined,
      storageArrayMonitor: undefined,
      iotMonitor: undefined,
      probeStatusMonitor: undefined,
    };
  }

  public static getDefaultMonitorStep(arg: {
    monitorName: string;
    monitorType: MonitorType;
    onlineMonitorStatusId: ObjectID;
    offlineMonitorStatusId: ObjectID;
    defaultIncidentSeverityId: ObjectID;
    defaultAlertSeverityId: ObjectID;
    // See MonitorCriteria.getDefaultMonitorCriteria.
    warningAlertSeverityId?: ObjectID | undefined;
    // The reader's: see MonitorCriteria.getDefaultMonitorCriteria.
    translator?: Translator | undefined;
  }): MonitorStep {
    const monitorStep: MonitorStep = new MonitorStep();

    monitorStep.data = {
      id: ObjectID.generate().toString(),
      monitorDestination: undefined,
      doNotFollowRedirects: undefined,
      allowSelfSignedCertificates: undefined,
      tlsClientCertificate: undefined,
      tlsClientKey: undefined,
      tlsClientKeyPassphrase: undefined,
      monitorDestinationPort: undefined,
      requireLdapAnswer: undefined,
      monitorCriteria: MonitorCriteria.getDefaultMonitorCriteria(arg),
      requestType: HTTPMethod.GET,
      requestHeaders: undefined,
      requestBody: undefined,
      requestBodyFormat: undefined,
      customCode: undefined,
      /*
       * A new Synthetic monitor starts in Chromium at a desktop size, so
       * its script runs somewhere (see SYNTHETIC_MONITOR_DEFAULT_BROWSER_TYPES).
       * Every other type has neither.
       */
      screenSizeTypes:
        arg.monitorType === MonitorType.SyntheticMonitor
          ? [...SYNTHETIC_MONITOR_DEFAULT_SCREEN_SIZE_TYPES]
          : undefined,
      browserTypes:
        arg.monitorType === MonitorType.SyntheticMonitor
          ? [...SYNTHETIC_MONITOR_DEFAULT_BROWSER_TYPES]
          : undefined,
      retryCountOnError: undefined,
      requestTimeoutInMs: undefined,
      retryCount: undefined,
      /*
       * Seed the telemetry sub-config for the monitor's OWN type so a
       * monitor saved on defaults (without the user touching the telemetry
       * sub-form) still persists a usable query config. Without this the
       * sub-config stayed undefined and the worker threw "<type> query/config
       * is missing" on every evaluation, so the monitor never ran. Only the
       * matching type is seeded; every other type stays undefined.
       */
      logMonitor:
        arg.monitorType === MonitorType.Logs
          ? MonitorStepLogMonitorUtil.getDefault()
          : undefined,
      securityEventsMonitor:
        arg.monitorType === MonitorType.SecurityEvents
          ? MonitorStepSecurityEventsMonitorUtil.getDefault()
          : undefined,
      llmMonitor:
        arg.monitorType === MonitorType.Llm
          ? MonitorStepLlmMonitorUtil.getDefault()
          : undefined,
      traceMonitor:
        arg.monitorType === MonitorType.Traces
          ? MonitorStepTraceMonitorUtil.getDefault()
          : undefined,
      metricMonitor:
        arg.monitorType === MonitorType.Metrics
          ? MonitorStepMetricMonitorUtil.getDefault()
          : undefined,
      exceptionMonitor:
        arg.monitorType === MonitorType.Exceptions
          ? MonitorStepExceptionMonitorUtil.getDefault()
          : undefined,
      profileMonitor:
        arg.monitorType === MonitorType.Profiles
          ? MonitorStepProfileMonitorUtil.getDefault()
          : undefined,
      snmpMonitor: undefined,
      networkDeviceMonitor: undefined,
      dnsMonitor: undefined,
      domainMonitor: undefined,
      dnssecMonitor: undefined,
      sqlMonitor: undefined,
      /*
       * Seeded, unlike sqlMonitor. The SQL form always writes its config
       * because the query field is required; a Database Health step has no
       * required field, so an untouched step would reach the probe with no
       * connection details at all and the monitor would never run.
       */
      databaseMonitor:
        arg.monitorType === MonitorType.Database
          ? MonitorStepDatabaseMonitorUtil.getDefault()
          : undefined,
      externalStatusPageMonitor: undefined,
      kubernetesMonitor: undefined,
      dockerMonitor: undefined,
      hostMonitor: undefined,
      podmanMonitor: undefined,
      proxmoxMonitor: undefined,
      openstackMonitor: undefined,
      vmwareMonitor: undefined,
      xcpNgMonitor: undefined,
      dockerSwarmMonitor: undefined,
      cephMonitor: undefined,
      storageArrayMonitor: undefined,
      iotMonitor: undefined,
      /*
       * Seeded like databaseMonitor: a monitor saved before anyone opens
       * the probe picker still carries a config, so the step reads as "no
       * probes picked yet" (a validation error naming the field) rather than
       * as a step with no config at all.
       */
      probeStatusMonitor:
        arg.monitorType === MonitorType.ProbeStatus
          ? MonitorStepProbeStatusMonitorUtil.getDefault()
          : undefined,
    };

    return monitorStep;
  }

  /**
   * Telemetry monitor steps store their metric query configs under their
   * own step shape (metricMonitor, iotMonitor, kubernetesMonitor, ...),
   * yet all of them produce a MetricMonitorResponse whose result slots
   * are ordered by these configs. Criteria evaluation must resolve
   * metric aliases through whichever shape the step carries — reading
   * only `metricMonitor` silently falls back to result slot 0 for every
   * other telemetry monitor type.
   */
  public static getMetricsViewConfig(
    monitorStep: MonitorStep | undefined,
  ): MetricsViewConfig | undefined {
    const data: MonitorStepType | undefined = monitorStep?.data;

    if (!data) {
      return undefined;
    }

    /*
     * A PromQL step is judged as its one expression (issue #7712), whatever
     * builder queries it keeps from before.
     */
    if (MonitorStepMetricMonitorUtil.isPromQL(data.metricMonitor)) {
      return MonitorStepMetricMonitorUtil.getEvaluatedViewConfig(
        data.metricMonitor,
      );
    }

    return (
      data.metricMonitor?.metricViewConfig ||
      data.iotMonitor?.metricViewConfig ||
      data.kubernetesMonitor?.metricViewConfig ||
      data.dockerMonitor?.metricViewConfig ||
      data.dockerSwarmMonitor?.metricViewConfig ||
      data.hostMonitor?.metricViewConfig ||
      data.podmanMonitor?.metricViewConfig ||
      data.proxmoxMonitor?.metricViewConfig ||
      data.openstackMonitor?.metricViewConfig ||
      data.vmwareMonitor?.metricViewConfig ||
      data.xcpNgMonitor?.metricViewConfig ||
      data.cephMonitor?.metricViewConfig ||
      data.storageArrayMonitor?.metricViewConfig
    );
  }

  /**
   * The union of `groupByAttributeKeys` across every metric query config
   * on this step — i.e. the attributes the monitor is grouped by.
   *
   * This is the single source of truth for "is this monitor grouped?".
   * The telemetry worker uses it to decide whether to build a
   * `seriesBreakdown`, and the criteria evaluator uses it to decide
   * whether a criteria is *meant* to fan out one alert/incident per
   * series. Those two answers must never disagree: when they did, a
   * grouped monitor that produced no per-series match silently fell
   * back to a single whole-monitor alert whose dedupe key carries no
   * series, and every host after the first was skipped for as long as
   * that alert stayed open.
   */
  public static getGroupByAttributeKeys(
    monitorStep: MonitorStep | undefined,
  ): Array<string> {
    return MonitorStep.getGroupByAttributeKeysFromQueryConfigs(
      MonitorStep.getMetricsViewConfig(monitorStep)?.queryConfigs || [],
    );
  }

  /*
   * Whether a metric-backed step is judged series by series, each opening
   * its own incident or alert: a step grouped by attributes, or a PromQL
   * step, every series of whose expression is its own (issue #7712).
   * Answered from configuration only, as getGroupByAttributeKeys is.
   */
  public static isJudgedPerSeries(
    monitorStep: MonitorStep | undefined,
  ): boolean {
    return (
      MonitorStepMetricMonitorUtil.isPromQL(monitorStep?.data?.metricMonitor) ||
      MonitorStep.getGroupByAttributeKeys(monitorStep).length > 0
    );
  }

  /**
   * The query-config-level half of `getGroupByAttributeKeys`, for the
   * telemetry worker which already holds the configs and never
   * reconstructs the step. Per-series alerting needs a consistent key
   * set across queries so formula series line up — otherwise `a + b`
   * would split differently for `a` and for `b` and the per-series
   * formula evaluation would not align — hence the union rather than
   * per-query keys.
   */
  public static getGroupByAttributeKeysFromQueryConfigs(
    queryConfigs: Array<MetricQueryConfigData>,
  ): Array<string> {
    const keys: Set<string> = new Set<string>();

    for (const queryConfig of queryConfigs) {
      for (const key of queryConfig?.metricQueryData?.groupByAttributeKeys ||
        []) {
        if (key) {
          keys.add(key);
        }
      }
    }

    return Array.from(keys);
  }

  public get id(): ObjectID {
    return new ObjectID(this.data?.id as string);
  }

  public set id(v: ObjectID) {
    this.data!.id = v.toString();
  }

  public setRequestType(requestType: HTTPMethod): MonitorStep {
    this.data!.requestType = requestType;
    return this;
  }

  public setRequestHeaders(requestHeaders: Dictionary<string>): MonitorStep {
    this.data!.requestHeaders = requestHeaders;
    return this;
  }

  public static clone(monitorStep: MonitorStep): MonitorStep {
    return MonitorStep.fromJSON(monitorStep.toJSON());
  }

  public setRequestBody(requestBody: string): MonitorStep {
    this.data!.requestBody = requestBody;
    return this;
  }

  public setRequestBodyFormat(
    requestBodyFormat: MonitorRequestBodyFormat | undefined,
  ): MonitorStep {
    this.data!.requestBodyFormat = requestBodyFormat;
    return this;
  }

  /*
   * `undefined` clears it. The form needs that: a destination that no longer
   * parses must not leave the previously parsed one sitting in the step,
   * where it would be saved as if the operator had meant it.
   */
  public setMonitorDestination(
    monitorDestination: URL | IP | Hostname | undefined,
  ): MonitorStep {
    this.data!.monitorDestination = monitorDestination;
    return this;
  }

  public setRequireLdapAnswer(requireLdapAnswer: boolean): MonitorStep {
    this.data!.requireLdapAnswer = requireLdapAnswer;
    return this;
  }

  public setDoNotFollowRedirects(doNotFollowRedirects: boolean): MonitorStep {
    this.data!.doNotFollowRedirects = doNotFollowRedirects;
    return this;
  }

  public setAllowSelfSignedCertificates(
    allowSelfSignedCertificates: boolean,
  ): MonitorStep {
    this.data!.allowSelfSignedCertificates = allowSelfSignedCertificates;
    return this;
  }

  public setTlsClientCertificate(
    tlsClientCertificate: string | undefined,
  ): MonitorStep {
    this.data!.tlsClientCertificate = tlsClientCertificate || undefined;
    return this;
  }

  public setTlsClientKey(tlsClientKey: string | undefined): MonitorStep {
    this.data!.tlsClientKey = tlsClientKey || undefined;
    return this;
  }

  public setTlsClientKeyPassphrase(
    tlsClientKeyPassphrase: string | undefined,
  ): MonitorStep {
    this.data!.tlsClientKeyPassphrase = tlsClientKeyPassphrase || undefined;
    return this;
  }

  /*
   * `undefined` clears it, which an NTP step needs: its port is optional,
   * and an emptied field must go back to the default (123) rather than keep
   * the port typed before.
   */
  public setPort(monitorDestinationPort: Port | undefined): MonitorStep {
    this.data!.monitorDestinationPort = monitorDestinationPort;
    return this;
  }

  public setScreenSizeTypes(
    screenSizeTypes: Array<ScreenSizeType>,
  ): MonitorStep {
    this.data!.screenSizeTypes = screenSizeTypes;
    return this;
  }

  public setBrowserTypes(browserTypes: Array<BrowserType>): MonitorStep {
    this.data!.browserTypes = browserTypes;
    return this;
  }

  public setRetryCountOnError(retryCountOnError: number): MonitorStep {
    this.data!.retryCountOnError = retryCountOnError;
    return this;
  }

  public setRequestTimeoutInMs(
    requestTimeoutInMs: number | undefined,
  ): MonitorStep {
    if (requestTimeoutInMs === undefined) {
      this.data!.requestTimeoutInMs = undefined;
      return this;
    }
    this.data!.requestTimeoutInMs =
      clampMonitorRequestTimeoutInMs(requestTimeoutInMs);
    return this;
  }

  public setRetryCount(retryCount: number | undefined): MonitorStep {
    if (retryCount === undefined) {
      this.data!.retryCount = undefined;
      return this;
    }
    this.data!.retryCount = clampMonitorRetryCount(retryCount);
    return this;
  }

  public setLogMonitor(logMonitor: MonitorStepLogMonitor): MonitorStep {
    this.data!.logMonitor = logMonitor;
    return this;
  }

  public setSecurityEventsMonitor(
    securityEventsMonitor: MonitorStepSecurityEventsMonitor,
  ): MonitorStep {
    this.data!.securityEventsMonitor = securityEventsMonitor;
    return this;
  }

  public setLlmMonitor(llmMonitor: MonitorStepLlmMonitor): MonitorStep {
    this.data!.llmMonitor = llmMonitor;
    return this;
  }

  public setMetricMonitor(
    metricMonitor: MonitorStepMetricMonitor,
  ): MonitorStep {
    this.data!.metricMonitor = metricMonitor;
    return this;
  }

  public setTraceMonitor(traceMonitor: MonitorStepTraceMonitor): MonitorStep {
    this.data!.traceMonitor = traceMonitor;
    return this;
  }

  public setExceptionMonitor(
    exceptionMonitor: MonitorStepExceptionMonitor,
  ): MonitorStep {
    this.data!.exceptionMonitor = exceptionMonitor;
    return this;
  }

  public setProfileMonitor(
    profileMonitor: MonitorStepProfileMonitor,
  ): MonitorStep {
    this.data!.profileMonitor = profileMonitor;
    return this;
  }

  public setNetworkDeviceMonitor(
    networkDeviceMonitor: MonitorStepNetworkDeviceMonitor,
  ): MonitorStep {
    this.data!.networkDeviceMonitor = networkDeviceMonitor;
    return this;
  }

  public setSnmpMonitor(snmpMonitor: MonitorStepSnmpMonitor): MonitorStep {
    this.data!.snmpMonitor = snmpMonitor;
    return this;
  }

  public setDnsMonitor(dnsMonitor: MonitorStepDnsMonitor): MonitorStep {
    this.data!.dnsMonitor = dnsMonitor;
    return this;
  }

  public setDomainMonitor(
    domainMonitor: MonitorStepDomainMonitor,
  ): MonitorStep {
    this.data!.domainMonitor = domainMonitor;
    return this;
  }

  public setDnssecMonitor(
    dnssecMonitor: MonitorStepDnssecMonitor,
  ): MonitorStep {
    this.data!.dnssecMonitor = dnssecMonitor;
    return this;
  }

  public setSqlMonitor(sqlMonitor: MonitorStepSqlMonitor): MonitorStep {
    this.data!.sqlMonitor = sqlMonitor;
    return this;
  }

  public setDatabaseMonitor(
    databaseMonitor: MonitorStepDatabaseMonitor,
  ): MonitorStep {
    this.data!.databaseMonitor = databaseMonitor;
    return this;
  }

  public setExternalStatusPageMonitor(
    externalStatusPageMonitor: MonitorStepExternalStatusPageMonitor,
  ): MonitorStep {
    this.data!.externalStatusPageMonitor = externalStatusPageMonitor;
    return this;
  }

  public setProbeStatusMonitor(
    probeStatusMonitor: MonitorStepProbeStatusMonitor,
  ): MonitorStep {
    this.data!.probeStatusMonitor = probeStatusMonitor;
    return this;
  }

  public setKubernetesMonitor(
    kubernetesMonitor: MonitorStepKubernetesMonitor,
  ): MonitorStep {
    this.data!.kubernetesMonitor = kubernetesMonitor;
    return this;
  }

  public setDockerMonitor(
    dockerMonitor: MonitorStepDockerMonitor,
  ): MonitorStep {
    this.data!.dockerMonitor = dockerMonitor;
    return this;
  }

  public setHostMonitor(hostMonitor: MonitorStepHostMonitor): MonitorStep {
    this.data!.hostMonitor = hostMonitor;
    return this;
  }

  public setPodmanMonitor(
    podmanMonitor: MonitorStepPodmanMonitor,
  ): MonitorStep {
    this.data!.podmanMonitor = podmanMonitor;
    return this;
  }

  public setProxmoxMonitor(
    proxmoxMonitor: MonitorStepProxmoxMonitor,
  ): MonitorStep {
    this.data!.proxmoxMonitor = proxmoxMonitor;
    return this;
  }

  public setOpenStackMonitor(
    openstackMonitor: MonitorStepOpenStackMonitor,
  ): MonitorStep {
    this.data!.openstackMonitor = openstackMonitor;
    return this;
  }

  public setVMwareMonitor(
    vmwareMonitor: MonitorStepVMwareMonitor,
  ): MonitorStep {
    this.data!.vmwareMonitor = vmwareMonitor;
    return this;
  }

  public setXcpNgMonitor(xcpNgMonitor: MonitorStepXcpNgMonitor): MonitorStep {
    this.data!.xcpNgMonitor = xcpNgMonitor;
    return this;
  }

  public setDockerSwarmMonitor(
    dockerSwarmMonitor: MonitorStepDockerSwarmMonitor,
  ): MonitorStep {
    this.data!.dockerSwarmMonitor = dockerSwarmMonitor;
    return this;
  }

  public setCephMonitor(cephMonitor: MonitorStepCephMonitor): MonitorStep {
    this.data!.cephMonitor = cephMonitor;
    return this;
  }

  public setStorageArrayMonitor(
    storageArrayMonitor: MonitorStepStorageArrayMonitor,
  ): MonitorStep {
    this.data!.storageArrayMonitor = storageArrayMonitor;
    return this;
  }

  public setIoTMonitor(iotMonitor: MonitorStepIoTMonitor): MonitorStep {
    this.data!.iotMonitor = iotMonitor;
    return this;
  }

  public setCustomCode(customCode: string): MonitorStep {
    this.data!.customCode = customCode;
    return this;
  }

  public setMonitorCriteria(monitorCriteria: MonitorCriteria): MonitorStep {
    this.data!.monitorCriteria = monitorCriteria;
    return this;
  }

  public static getNewMonitorStepAsJSON(): JSONObject {
    return {
      _type: ObjectType.MonitorStep,
      value: {
        id: ObjectID.generate().toString(),
        monitorDestination: undefined,
        doNotFollowRedirects: undefined,
        allowSelfSignedCertificates: undefined,
        tlsClientCertificate: undefined,
        tlsClientKey: undefined,
        tlsClientKeyPassphrase: undefined,
        monitorDestinationPort: undefined,
        requireLdapAnswer: undefined,
        monitorCriteria: MonitorCriteria.getNewMonitorCriteriaAsJSON(),
        requestType: HTTPMethod.GET,
        requestHeaders: undefined,
        requestBody: undefined,
        requestBodyFormat: undefined,
        customCode: undefined,
        screenSizeTypes: undefined,
        browserTypes: undefined,
        retryCountOnError: undefined,
        requestTimeoutInMs: undefined,
        retryCount: undefined,
        logMonitor: undefined,
        securityEventsMonitor: undefined,
        llmMonitor: undefined,
        exceptionMonitor: undefined,
        kubernetesMonitor: undefined,
        dockerMonitor: undefined,
        hostMonitor: undefined,
        podmanMonitor: undefined,
        proxmoxMonitor: undefined,
        openstackMonitor: undefined,
        vmwareMonitor: undefined,
        xcpNgMonitor: undefined,
        dockerSwarmMonitor: undefined,
        cephMonitor: undefined,
        storageArrayMonitor: undefined,
        iotMonitor: undefined,
        probeStatusMonitor: undefined,
      },
    };
  }

  public static getValidationError(
    value: MonitorStep | null | undefined,
    monitorType: MonitorType,
    options?: MonitorStepValidationOptions,
  ): string | null {
    if (!value || !value.data) {
      return "Monitor Step is required.";
    }

    try {
      MonitorTemplateSyncFieldUtil.parse(
        value.data.doNotSyncFields,
        monitorType,
      );
    } catch (error) {
      return (error as Error).message;
    }

    // If the monitor type is incoming request, then the monitor destination is not required
    if (
      !value.data.monitorDestination &&
      (monitorType === MonitorType.Port ||
        monitorType === MonitorType.API ||
        monitorType === MonitorType.Ping ||
        monitorType === MonitorType.Website ||
        monitorType === MonitorType.IP ||
        monitorType === MonitorType.SSLCertificate)
    ) {
      return "Monitor Destination is required.";
    }

    if (
      !value.data.customCode &&
      (monitorType === MonitorType.CustomJavaScriptCode ||
        monitorType === MonitorType.SyntheticMonitor)
    ) {
      if (monitorType === MonitorType.CustomJavaScriptCode) {
        return "Custom Code is required";
      }
      return "Playwright code is required.";
    }

    /*
     * A Synthetic step runs its script once per browser and screen size
     * picked, so with either list empty it runs nothing and never fails -
     * a monitor that looks healthy forever.
     */
    if (monitorType === MonitorType.SyntheticMonitor) {
      if (!value.data.browserTypes || value.data.browserTypes.length === 0) {
        return SYNTHETIC_MONITOR_BROWSER_REQUIRED_MESSAGE;
      }

      if (
        !value.data.screenSizeTypes ||
        value.data.screenSizeTypes.length === 0
      ) {
        return SYNTHETIC_MONITOR_SCREEN_SIZE_REQUIRED_MESSAGE;
      }
    }

    /*
     * A Metrics step needs its metricMonitor config (issue #13009); when
     * written in PromQL, it also needs an expression that runs at each step
     * of its window (issue #7712): one that does not parse, or is a range
     * vector, would never be judged.
     */
    if (monitorType === MonitorType.Metrics) {
      if (!value.data.metricMonitor) {
        return "Metric monitor configuration is required";
      }

      if (MonitorStepMetricMonitorUtil.isPromQL(value.data.metricMonitor)) {
        const promQLProblem: string | null = getPromQLMonitorExpressionProblem(
          MonitorStepMetricMonitorUtil.getPromQLQuery(value.data.metricMonitor),
        );

        if (promQLProblem) {
          return promQLProblem;
        }
      }
    }

    if (!value.data.monitorCriteria) {
      return "Criteria are required";
    }

    const criteriaError: string | null = MonitorCriteria.getValidationError(
      value.data.monitorCriteria,
      monitorType,
    );

    if (criteriaError) {
      return criteriaError;
    }

    // A condition compares a query or formula the step has (#20119).
    const metricNameError: string | null =
      MetricConditionNames.getValidationError({
        step: value.data,
        monitorType: monitorType,
      });

    if (metricNameError) {
      return metricNameError;
    }

    if (!value.data.requestType && monitorType === MonitorType.API) {
      return "Request Type is required";
    }

    /*
     * An API monitor sends any JSON value as its body: an object, an array
     * or a single value. One that is not JSON, whatever its placeholders
     * hold, no check could send (MonitorRequestBody, #9737) - unless the
     * step sends its body as text, as written (#10736).
     */
    const requestBodyError: string | null =
      MonitorRequestBody.getUnreadableError({
        monitorType: monitorType,
        requestBody: value.data.requestBody,
        requestBodyFormat: value.data.requestBodyFormat,
      });

    if (requestBodyError) {
      return requestBodyError;
    }

    if (
      monitorType === MonitorType.API ||
      monitorType === MonitorType.Website
    ) {
      const hasCert: boolean = Boolean(
        value.data.tlsClientCertificate &&
          value.data.tlsClientCertificate.trim(),
      );
      const hasKey: boolean = Boolean(
        value.data.tlsClientKey && value.data.tlsClientKey.trim(),
      );
      if (hasCert && !hasKey) {
        return "Client private key is required when a client certificate is provided";
      }
      if (hasKey && !hasCert) {
        return "Client certificate is required when a client private key is provided";
      }
    }

    if (
      monitorType === MonitorType.Port &&
      !value.data.monitorDestinationPort
    ) {
      return "Port is required";
    }

    /*
     * An NTP step needs only the server. Its port is optional - 123 when
     * empty - but one that is set has to be a port a request can go to.
     */
    if (monitorType === MonitorType.NTP) {
      if (!value.data.monitorDestination) {
        return "NTP server is required";
      }

      if (value.data.monitorDestination instanceof URL) {
        return "Enter the NTP server as a host name or IP address, without a scheme like udp://";
      }

      const port: Port | undefined = value.data.monitorDestinationPort;

      if (
        port &&
        (port.toNumber() < 1 || port.toNumber() > 65535 || !port.toNumber())
      ) {
        return "NTP port must be a number from 1 to 65535";
      }
    }

    /*
     * A Network Device monitor only needs to know WHICH device to alert
     * on. What gets collected (interface walks, endpoint discovery, health
     * OIDs) is configured on the NetworkDevice resource itself, not here.
     *
     * A Monitor Template is the exception: it is a reusable alerting
     * blueprint (including "Network device alert pack (recommended)") whose
     * device binding is populated per device on discovery import or alert
     * policy sync, so leaving the device unset must remain valid when
     * creating or editing the template.
     */
    if (
      monitorType === MonitorType.NetworkDevice &&
      !options?.isMonitorTemplate
    ) {
      if (!value.data.networkDeviceMonitor?.networkDeviceId) {
        return "Network Device is required";
      }
    }

    /*
     * A Security Events monitor's watchlist filters each name a field and a
     * list, and there are at most ten. Whether the project has each list is
     * the server's to say (MonitorStepsProjectValidator).
     */
    if (monitorType === MonitorType.SecurityEvents) {
      const watchlistProblem: string | null =
        getSecurityWatchlistFiltersProblem(
          readSecurityWatchlistFilters(
            value.data.securityEventsMonitor?.watchlistFilters,
          ),
        );

      if (watchlistProblem) {
        return watchlistProblem;
      }
    }

    if (monitorType === MonitorType.DNS) {
      if (!value.data.dnsMonitor) {
        return "DNS configuration is required";
      }

      if (!value.data.dnsMonitor.queryName) {
        return "DNS query name (domain) is required";
      }
    }

    if (monitorType === MonitorType.Domain) {
      if (!value.data.domainMonitor) {
        return "Domain configuration is required";
      }

      if (!value.data.domainMonitor.domainName) {
        return "Domain name is required";
      }
    }

    if (monitorType === MonitorType.DNSSEC) {
      if (!value.data.dnssecMonitor) {
        return "DNSSEC configuration is required";
      }

      if (!value.data.dnssecMonitor.domainName) {
        return "Domain name is required";
      }

      if (
        !value.data.dnssecMonitor.resolvers ||
        value.data.dnssecMonitor.resolvers.length === 0
      ) {
        return "At least one resolver is required";
      }
    }

    if (monitorType === MonitorType.SQLQuery) {
      if (!value.data.sqlMonitor) {
        return "SQL monitor configuration is required";
      }

      if (!value.data.sqlMonitor.host) {
        return "Database host is required";
      }

      if (!value.data.sqlMonitor.databaseName) {
        return "Database name is required";
      }

      if (!value.data.sqlMonitor.query || !value.data.sqlMonitor.query.trim()) {
        return "SQL query is required";
      }

      if (
        value.data.sqlMonitor.useWindowsIntegratedAuthentication &&
        value.data.sqlMonitor.databaseType !==
          SqlDatabaseType.MicrosoftSqlServer
      ) {
        return "Windows Integrated Authentication is only supported for Microsoft SQL Server";
      }
    }

    if (monitorType === MonitorType.Database) {
      if (!value.data.databaseMonitor) {
        return "Database monitor configuration is required";
      }

      if (!value.data.databaseMonitor.host) {
        return "Database host is required";
      }

      if (!value.data.databaseMonitor.databaseName) {
        return "Database name is required";
      }

      /*
       * Deliberately no query check - that is the difference between this
       * monitor and the SQL Query monitor. Nor is a metric group required:
       * an empty list is normalized back to every group rather than
       * rejected, so a step can never be saved in a state that silently
       * collects nothing.
       */
      if (
        value.data.databaseMonitor.useWindowsIntegratedAuthentication &&
        value.data.databaseMonitor.databaseType !==
          SqlDatabaseType.MicrosoftSqlServer
      ) {
        return "Windows Integrated Authentication is only supported for Microsoft SQL Server";
      }

      if (
        !value.data.databaseMonitor.useWindowsIntegratedAuthentication &&
        !value.data.databaseMonitor.username
      ) {
        return "Database username is required";
      }
    }

    if (monitorType === MonitorType.ExternalStatusPage) {
      if (!value.data.externalStatusPageMonitor) {
        return "External status page configuration is required";
      }

      if (!value.data.externalStatusPageMonitor.statusPageUrl) {
        return "Status page URL is required";
      }
    }

    const isFleetScoped: boolean = isFleetScopedInfrastructureStepData(
      value.data as unknown as Record<string, unknown>,
      monitorType,
    );

    if (monitorType === MonitorType.Kubernetes) {
      if (!value.data.kubernetesMonitor) {
        return "Kubernetes monitor configuration is required";
      }

      if (!value.data.kubernetesMonitor.clusterIdentifier && !isFleetScoped) {
        return "Kubernetes cluster is required";
      }
    }

    if (monitorType === MonitorType.Docker) {
      if (!value.data.dockerMonitor) {
        return "Docker monitor configuration is required";
      }

      if (!value.data.dockerMonitor.hostIdentifier && !isFleetScoped) {
        return "Docker host is required";
      }
    }

    if (monitorType === MonitorType.Host) {
      if (!value.data.hostMonitor) {
        return "Host monitor configuration is required";
      }

      if (!value.data.hostMonitor.hostIdentifier && !isFleetScoped) {
        return "Host is required";
      }
    }

    if (monitorType === MonitorType.Podman) {
      if (!value.data.podmanMonitor) {
        return "Podman monitor configuration is required";
      }

      if (!value.data.podmanMonitor.hostIdentifier && !isFleetScoped) {
        return "Podman host is required";
      }
    }

    if (monitorType === MonitorType.Proxmox) {
      if (!value.data.proxmoxMonitor) {
        return "Proxmox monitor configuration is required";
      }

      if (!value.data.proxmoxMonitor.clusterIdentifier && !isFleetScoped) {
        return "Proxmox cluster is required";
      }
    }

    if (monitorType === MonitorType.OpenStack) {
      if (!value.data.openstackMonitor) {
        return "OpenStack monitor configuration is required";
      }

      if (!value.data.openstackMonitor.cloudIdentifier && !isFleetScoped) {
        return "OpenStack cloud is required";
      }
    }

    if (monitorType === MonitorType.VMware) {
      if (!value.data.vmwareMonitor) {
        return "VMware monitor configuration is required";
      }

      if (!value.data.vmwareMonitor.vcenterIdentifier && !isFleetScoped) {
        return "vCenter is required";
      }
    }

    if (monitorType === MonitorType.XcpNg) {
      if (!value.data.xcpNgMonitor) {
        return "XCP-ng monitor configuration is required";
      }

      if (!value.data.xcpNgMonitor.poolIdentifier && !isFleetScoped) {
        return "XCP-ng pool is required";
      }
    }

    if (monitorType === MonitorType.DockerSwarm) {
      if (!value.data.dockerSwarmMonitor) {
        return "Docker Swarm monitor configuration is required";
      }

      if (!value.data.dockerSwarmMonitor.clusterIdentifier && !isFleetScoped) {
        return "Docker Swarm cluster is required";
      }
    }

    if (monitorType === MonitorType.Ceph) {
      if (!value.data.cephMonitor) {
        return "Ceph monitor configuration is required";
      }

      if (!value.data.cephMonitor.clusterIdentifier && !isFleetScoped) {
        return "Ceph cluster is required";
      }
    }

    if (monitorType === MonitorType.StorageArray) {
      if (!value.data.storageArrayMonitor) {
        return "Storage array monitor configuration is required";
      }

      if (!value.data.storageArrayMonitor.arrayIdentifier && !isFleetScoped) {
        return "Storage array is required";
      }
    }

    if (monitorType === MonitorType.IoTDevice) {
      if (!value.data.iotMonitor) {
        return "IoT monitor configuration is required";
      }

      if (!value.data.iotMonitor.fleetIdentifier && !isFleetScoped) {
        return "IoT fleet is required";
      }
    }

    /*
     * A rolling time that means none read a window of no length: every
     * check found no data (MonitorStepRollingTime).
     */
    const rollingTimeError: string | null =
      MonitorStepRollingTime.getUnreadableError({
        monitorType: monitorType,
        stepData: value.data,
      });

    if (rollingTimeError) {
      return rollingTimeError;
    }

    /*
     * An infrastructure monitor reads nothing but its metric queries. One
     * saved without a query - its alert template and metric both left
     * unpicked - was accepted, and then evaluated nothing, ever.
     */
    if (MonitorTypeHelper.isInfrastructureMonitor(monitorType)) {
      const hasMetricQuery: boolean = (
        MonitorStep.getMetricsViewConfig(value)?.queryConfigs || []
      ).some((queryConfig: MetricQueryConfigData): boolean => {
        return Boolean(
          queryConfig?.metricQueryData?.filterData?.metricName
            ?.toString()
            .trim(),
        );
      });

      if (!hasMetricQuery) {
        return "Pick an alert template or a metric to watch";
      }
    }

    /*
     * A Probe Status monitor needs only to know which probes to watch.
     * Whether this project may watch them is the server's question
     * (MonitorStepsProjectValidator): this check runs in the browser too.
     */
    if (monitorType === MonitorType.ProbeStatus) {
      if (
        MonitorStepProbeStatusMonitorUtil.normalizeProbeIds(
          value.data.probeStatusMonitor?.probeIds,
        ).length === 0
      ) {
        return "Pick at least one probe to watch";
      }
    }

    return null;
  }

  public override toJSON(): JSONObject {
    if (this.data) {
      return JSONFunctions.serialize({
        _type: ObjectType.MonitorStep,
        value: {
          id: this.data.id,
          doNotSyncFields: MonitorTemplateSyncFieldUtil.parse(
            this.data.doNotSyncFields,
          ),
          monitorDestination:
            this.data?.monitorDestination?.toJSON() || undefined,
          doNotFollowRedirects: this.data.doNotFollowRedirects,
          allowSelfSignedCertificates: this.data.allowSelfSignedCertificates,
          tlsClientCertificate: this.data.tlsClientCertificate,
          tlsClientKey: this.data.tlsClientKey,
          tlsClientKeyPassphrase: this.data.tlsClientKeyPassphrase,
          monitorDestinationPort:
            this.data?.monitorDestinationPort?.toJSON() || undefined,
          requireLdapAnswer: this.data.requireLdapAnswer,
          monitorCriteria: this.data.monitorCriteria.toJSON(),
          requestType: this.data.requestType,
          requestHeaders: this.data.requestHeaders || undefined,
          requestBody: this.data.requestBody,
          requestBodyFormat: this.data.requestBodyFormat,
          customCode: this.data.customCode,
          screenSizeTypes: this.data.screenSizeTypes || undefined,
          browserTypes: this.data.browserTypes || undefined,
          retryCountOnError: this.data.retryCountOnError,
          requestTimeoutInMs: this.data.requestTimeoutInMs || undefined,
          retryCount:
            this.data.retryCount === undefined
              ? undefined
              : this.data.retryCount,
          logMonitor: this.data.logMonitor
            ? MonitorStepLogMonitorUtil.toJSON(
                this.data.logMonitor || MonitorStepLogMonitorUtil.getDefault(),
              )
            : undefined,
          securityEventsMonitor: this.data.securityEventsMonitor
            ? MonitorStepSecurityEventsMonitorUtil.toJSON(
                this.data.securityEventsMonitor,
              )
            : undefined,
          llmMonitor: this.data.llmMonitor
            ? MonitorStepLlmMonitorUtil.toJSON(this.data.llmMonitor)
            : undefined,
          metricMonitor: this.data.metricMonitor
            ? MonitorStepMetricMonitorUtil.toJSON(this.data.metricMonitor)
            : undefined,
          traceMonitor: this.data.traceMonitor
            ? MonitorStepTraceMonitorUtil.toJSON(
                this.data.traceMonitor ||
                  MonitorStepTraceMonitorUtil.getDefault(),
              )
            : undefined,
          exceptionMonitor: this.data.exceptionMonitor
            ? MonitorStepExceptionMonitorUtil.toJSON(
                this.data.exceptionMonitor ||
                  MonitorStepExceptionMonitorUtil.getDefault(),
              )
            : undefined,
          profileMonitor: this.data.profileMonitor
            ? MonitorStepProfileMonitorUtil.toJSON(
                this.data.profileMonitor ||
                  MonitorStepProfileMonitorUtil.getDefault(),
              )
            : undefined,
          snmpMonitor: this.data.snmpMonitor
            ? MonitorStepSnmpMonitorUtil.toJSON(this.data.snmpMonitor)
            : undefined,
          networkDeviceMonitor: this.data.networkDeviceMonitor
            ? MonitorStepNetworkDeviceMonitorUtil.toJSON(
                this.data.networkDeviceMonitor,
              )
            : undefined,
          dnsMonitor: this.data.dnsMonitor
            ? MonitorStepDnsMonitorUtil.toJSON(this.data.dnsMonitor)
            : undefined,
          domainMonitor: this.data.domainMonitor
            ? MonitorStepDomainMonitorUtil.toJSON(this.data.domainMonitor)
            : undefined,
          dnssecMonitor: this.data.dnssecMonitor
            ? MonitorStepDnssecMonitorUtil.toJSON(this.data.dnssecMonitor)
            : undefined,
          sqlMonitor: this.data.sqlMonitor
            ? MonitorStepSqlMonitorUtil.toJSON(this.data.sqlMonitor)
            : undefined,
          databaseMonitor: this.data.databaseMonitor
            ? MonitorStepDatabaseMonitorUtil.toJSON(this.data.databaseMonitor)
            : undefined,
          externalStatusPageMonitor: this.data.externalStatusPageMonitor
            ? MonitorStepExternalStatusPageMonitorUtil.toJSON(
                this.data.externalStatusPageMonitor,
              )
            : undefined,
          kubernetesMonitor: this.data.kubernetesMonitor
            ? MonitorStepKubernetesMonitorUtil.toJSON(
                this.data.kubernetesMonitor,
              )
            : undefined,
          dockerMonitor: this.data.dockerMonitor
            ? MonitorStepDockerMonitorUtil.toJSON(this.data.dockerMonitor)
            : undefined,
          hostMonitor: this.data.hostMonitor
            ? MonitorStepHostMonitorUtil.toJSON(this.data.hostMonitor)
            : undefined,
          podmanMonitor: this.data.podmanMonitor
            ? MonitorStepPodmanMonitorUtil.toJSON(this.data.podmanMonitor)
            : undefined,
          proxmoxMonitor: this.data.proxmoxMonitor
            ? MonitorStepProxmoxMonitorUtil.toJSON(this.data.proxmoxMonitor)
            : undefined,
          openstackMonitor: this.data.openstackMonitor
            ? MonitorStepOpenStackMonitorUtil.toJSON(this.data.openstackMonitor)
            : undefined,
          vmwareMonitor: this.data.vmwareMonitor
            ? MonitorStepVMwareMonitorUtil.toJSON(this.data.vmwareMonitor)
            : undefined,
          xcpNgMonitor: this.data.xcpNgMonitor
            ? MonitorStepXcpNgMonitorUtil.toJSON(this.data.xcpNgMonitor)
            : undefined,
          dockerSwarmMonitor: this.data.dockerSwarmMonitor
            ? MonitorStepDockerSwarmMonitorUtil.toJSON(
                this.data.dockerSwarmMonitor,
              )
            : undefined,
          cephMonitor: this.data.cephMonitor
            ? MonitorStepCephMonitorUtil.toJSON(this.data.cephMonitor)
            : undefined,
          storageArrayMonitor: this.data.storageArrayMonitor
            ? MonitorStepStorageArrayMonitorUtil.toJSON(
                this.data.storageArrayMonitor,
              )
            : undefined,
          iotMonitor: this.data.iotMonitor
            ? MonitorStepIoTMonitorUtil.toJSON(this.data.iotMonitor)
            : undefined,
          probeStatusMonitor: this.data.probeStatusMonitor
            ? MonitorStepProbeStatusMonitorUtil.toJSON(
                this.data.probeStatusMonitor,
              )
            : undefined,
          totpSecrets: MonitorStep.getTotpSecretsJSON(this.data.totpSecrets),
          secretValuesToHide: MonitorStep.getSecretValuesToHideJSON(
            this.data.secretValuesToHide,
          ),
          useHeadRequest:
            typeof this.data.useHeadRequest === "boolean"
              ? this.data.useHeadRequest
              : undefined,
          checkDnssec:
            typeof this.data.checkDnssec === "boolean"
              ? this.data.checkDnssec
              : undefined,
          healthyErrorStatusCodes: StatusCodeRanges.read(
            this.data.healthyErrorStatusCodes,
          ),
          retrySlowResponses:
            typeof this.data.retrySlowResponses === "boolean"
              ? this.data.retrySlowResponses
              : undefined,
        },
      });
    }

    return MonitorStep.getNewMonitorStepAsJSON();
  }

  // The step's TOTP secrets as they travel, or nothing when it has none.
  private static getTotpSecretsJSON(
    totpSecrets: unknown,
  ): JSONObject | undefined {
    const read: TotpSecrets = readTotpSecrets(totpSecrets);

    return Object.keys(read).length > 0
      ? (read as unknown as JSONObject)
      : undefined;
  }

  // The secret values a step hides in a probe's log as they travel, or nothing.
  private static getSecretValuesToHideJSON(
    secretValuesToHide: unknown,
  ): Array<string> | undefined {
    const read: Array<string> = readSecretValuesToHide(secretValuesToHide);

    return read.length > 0 ? read : undefined;
  }

  /*
   * A step as it is written to the database: what toJSON writes, without
   * what only ever travels to a probe (PROBE_ONLY_FIELDS) - the TOTP
   * parameters the server hands it, which would put a seed into the
   * monitor's own record, and the values of the Text secrets filled into
   * it, which the probe hides in its log (#10875).
   */
  public static toDatabaseJSON(json: JSONObject): JSONObject {
    const value: unknown = json["value"];

    if (
      !value ||
      typeof value !== "object" ||
      !PROBE_ONLY_FIELDS.some((field: string): boolean => {
        return Object.prototype.hasOwnProperty.call(value, field);
      })
    ) {
      return json;
    }

    const stored: JSONObject = { ...(value as JSONObject) };

    for (const field of PROBE_ONLY_FIELDS) {
      delete stored[field];
    }

    return { ...json, value: stored };
  }

  public static override fromJSON(json: JSONObject): MonitorStep {
    if (json instanceof MonitorStep) {
      return json;
    }

    if (!json || json["_type"] !== "MonitorStep") {
      throw new BadDataException("Invalid monitor step");
    }

    if (!json["value"]) {
      throw new BadDataException("Invalid monitor step");
    }

    json = json["value"] as JSONObject;

    let monitorDestination: URL | IP | Hostname | undefined = undefined;

    if (
      json &&
      json["monitorDestination"] &&
      (json["monitorDestination"] as JSONObject)["_type"] === ObjectType.URL
    ) {
      monitorDestination = URL.fromJSON(
        json["monitorDestination"] as JSONObject,
      );
    }

    if (
      json &&
      json["monitorDestination"] &&
      (json["monitorDestination"] as JSONObject)["_type"] ===
        ObjectType.Hostname
    ) {
      monitorDestination = Hostname.fromJSON(
        json["monitorDestination"] as JSONObject,
      );
    }

    if (
      json &&
      json["monitorDestination"] &&
      (json["monitorDestination"] as JSONObject)["_type"] === ObjectType.IP
    ) {
      monitorDestination = IP.fromJSON(
        json["monitorDestination"] as JSONObject,
      );
    }

    const monitorDestinationPort: Port | undefined = json[
      "monitorDestinationPort"
    ]
      ? Port.fromJSON(json["monitorDestinationPort"] as JSONObject)
      : undefined;

    if (!json["monitorCriteria"]) {
      throw new BadDataException("Invalid monitor criteria");
    }

    if (
      MonitorCriteria.isValid(json["monitorCriteria"] as JSONObject) === false
    ) {
      throw new BadDataException("Invalid monitor criteria");
    }

    const monitorStep: MonitorStep = new MonitorStep();

    monitorStep.data = JSONFunctions.deserialize({
      id: json["id"] as string,
      doNotSyncFields: MonitorTemplateSyncFieldUtil.parse(
        json["doNotSyncFields"],
      ),
      monitorDestination: monitorDestination || undefined,
      doNotFollowRedirects: json["doNotFollowRedirects"] ?? undefined,
      allowSelfSignedCertificates:
        json["allowSelfSignedCertificates"] ?? undefined,
      tlsClientCertificate:
        (json["tlsClientCertificate"] as string) ?? undefined,
      tlsClientKey: (json["tlsClientKey"] as string) ?? undefined,
      tlsClientKeyPassphrase:
        (json["tlsClientKeyPassphrase"] as string) ?? undefined,
      monitorDestinationPort: monitorDestinationPort || undefined,
      requireLdapAnswer: json["requireLdapAnswer"] ?? undefined,
      monitorCriteria: MonitorCriteria.fromJSON(
        json["monitorCriteria"] as JSONObject,
      ),
      requestType: (json["requestType"] as HTTPMethod) || HTTPMethod.GET,
      requestHeaders:
        (json["requestHeaders"] as Dictionary<string>) || undefined,
      /*
       * Text, as the probe sends it: a body an API client wrote as a JSON
       * value is read as that value's JSON (MonitorRequestBody).
       */
      requestBody: MonitorRequestBody.readWritten(json["requestBody"]),
      /*
       * As written, when it names a format, so an API client or Terraform
       * reads back what it sent; none, which is JSON, otherwise - as every
       * step saved before #10736 has.
       */
      requestBodyFormat: MonitorRequestBodyFormatUtil.readWritten(
        json["requestBodyFormat"],
      ),
      customCode: (json["customCode"] as string) ?? undefined,
      screenSizeTypes:
        (json["screenSizeTypes"] as Array<ScreenSizeType>) || undefined,
      browserTypes: (json["browserTypes"] as Array<BrowserType>) || undefined,
      retryCountOnError: (json["retryCountOnError"] as number) ?? undefined,
      requestTimeoutInMs: (json["requestTimeoutInMs"] as number) || undefined,
      retryCount:
        json["retryCount"] === undefined || json["retryCount"] === null
          ? undefined
          : (json["retryCount"] as number),
      logMonitor: json["logMonitor"]
        ? (json["logMonitor"] as JSONObject)
        : undefined,
      securityEventsMonitor: json["securityEventsMonitor"]
        ? (json["securityEventsMonitor"] as JSONObject)
        : undefined,
      /*
       * Normalized on the way in, like domainMonitor below: a step written
       * by the API, a template or by hand need not carry every field, and
       * the check reads each one.
       */
      llmMonitor: json["llmMonitor"]
        ? MonitorStepLlmMonitorUtil.toJSON(
            MonitorStepLlmMonitorUtil.fromJSON(
              json["llmMonitor"] as JSONObject,
            ),
          )
        : undefined,
      /*
       * Normalize rather than pass the raw JSON straight through. Steps saved
       * by older builds can carry a metricMonitor with no metricViewConfig,
       * and every consumer downstream assumes the type's contract holds.
       */
      metricMonitor: json["metricMonitor"]
        ? (MonitorStepMetricMonitorUtil.toJSON(
            MonitorStepMetricMonitorUtil.fromJSON(
              json["metricMonitor"] as JSONObject,
            ),
          ) as JSONObject)
        : undefined,
      traceMonitor: json["traceMonitor"]
        ? (json["traceMonitor"] as JSONObject)
        : undefined,
      exceptionMonitor: json["exceptionMonitor"]
        ? (json["exceptionMonitor"] as JSONObject)
        : undefined,
      profileMonitor: json["profileMonitor"]
        ? (json["profileMonitor"] as JSONObject)
        : undefined,
      snmpMonitor: json["snmpMonitor"]
        ? (json["snmpMonitor"] as JSONObject)
        : undefined,
      networkDeviceMonitor: json["networkDeviceMonitor"]
        ? (json["networkDeviceMonitor"] as JSONObject)
        : undefined,
      dnsMonitor: json["dnsMonitor"]
        ? (json["dnsMonitor"] as JSONObject)
        : undefined,
      /*
       * Normalized rather than passed through raw: steps saved before the
       * lookupMethod option existed carry no such key, and the probe would
       * otherwise receive a config that does not satisfy its own type.
       */
      domainMonitor: json["domainMonitor"]
        ? MonitorStepDomainMonitorUtil.toJSON(
            MonitorStepDomainMonitorUtil.fromJSON(
              json["domainMonitor"] as JSONObject,
            ),
          )
        : undefined,
      /*
       * Normalized for the same reason domainMonitor above is: a config
       * authored through the API or a template need not carry `resolvers`,
       * and the probe iterates that list without a guard. A raw passthrough
       * therefore threw a TypeError inside the probe BEFORE it posted any
       * result, so the monitor produced nothing at all - no check, no
       * status change, no error the user could see.
       */
      dnssecMonitor: json["dnssecMonitor"]
        ? MonitorStepDnssecMonitorUtil.toJSON(
            MonitorStepDnssecMonitorUtil.fromJSON(
              json["dnssecMonitor"] as JSONObject,
            ),
          )
        : undefined,
      sqlMonitor: json["sqlMonitor"]
        ? (json["sqlMonitor"] as JSONObject)
        : undefined,
      /*
       * Normalized on the way in, like metricMonitor above: the group list
       * and the timeouts are clamped here so no consumer downstream has to
       * defend against a step written by an older build or by hand.
       */
      databaseMonitor: json["databaseMonitor"]
        ? MonitorStepDatabaseMonitorUtil.toJSON(
            MonitorStepDatabaseMonitorUtil.fromJSON(
              json["databaseMonitor"] as JSONObject,
            ),
          )
        : undefined,
      externalStatusPageMonitor: json["externalStatusPageMonitor"]
        ? (json["externalStatusPageMonitor"] as JSONObject)
        : undefined,
      /*
       * Each infrastructure type's settings with a rolling time written
       * another way ("15 minutes") read as the one it means, like
       * metricMonitor's (MonitorStepRollingTime).
       */
      kubernetesMonitor: json["kubernetesMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["kubernetesMonitor"] as JSONObject,
          )
        : undefined,
      dockerMonitor: json["dockerMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["dockerMonitor"] as JSONObject,
          )
        : undefined,
      hostMonitor: json["hostMonitor"]
        ? MonitorStepRollingTime.readSettings(json["hostMonitor"] as JSONObject)
        : undefined,
      podmanMonitor: json["podmanMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["podmanMonitor"] as JSONObject,
          )
        : undefined,
      proxmoxMonitor: json["proxmoxMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["proxmoxMonitor"] as JSONObject,
          )
        : undefined,
      openstackMonitor: json["openstackMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["openstackMonitor"] as JSONObject,
          )
        : undefined,
      vmwareMonitor: json["vmwareMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["vmwareMonitor"] as JSONObject,
          )
        : undefined,
      xcpNgMonitor: json["xcpNgMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["xcpNgMonitor"] as JSONObject,
          )
        : undefined,
      dockerSwarmMonitor: json["dockerSwarmMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["dockerSwarmMonitor"] as JSONObject,
          )
        : undefined,
      cephMonitor: json["cephMonitor"]
        ? MonitorStepRollingTime.readSettings(json["cephMonitor"] as JSONObject)
        : undefined,
      storageArrayMonitor: json["storageArrayMonitor"]
        ? MonitorStepRollingTime.readSettings(
            json["storageArrayMonitor"] as JSONObject,
          )
        : undefined,
      iotMonitor: json["iotMonitor"]
        ? MonitorStepRollingTime.readSettings(json["iotMonitor"] as JSONObject)
        : undefined,
      /*
       * Normalized on the way in: each probe once, and nothing that is not
       * an id, whoever wrote the step (the API, a template, Terraform).
       */
      probeStatusMonitor: json["probeStatusMonitor"]
        ? MonitorStepProbeStatusMonitorUtil.toJSON(
            MonitorStepProbeStatusMonitorUtil.fromJSON(
              json["probeStatusMonitor"] as JSONObject,
            ),
          )
        : undefined,
      totpSecrets: MonitorStep.getTotpSecretsJSON(json["totpSecrets"]),
      secretValuesToHide: MonitorStep.getSecretValuesToHideJSON(
        json["secretValuesToHide"],
      ),
      useHeadRequest:
        typeof json["useHeadRequest"] === "boolean"
          ? json["useHeadRequest"]
          : undefined,
      checkDnssec:
        typeof json["checkDnssec"] === "boolean"
          ? json["checkDnssec"]
          : undefined,
      healthyErrorStatusCodes: StatusCodeRanges.read(
        json["healthyErrorStatusCodes"],
      ),
      retrySlowResponses:
        typeof json["retrySlowResponses"] === "boolean"
          ? json["retrySlowResponses"]
          : undefined,
    }) as any;

    return monitorStep;
  }

  public isValid(): boolean {
    return true;
  }

  public static override toDatabase(value: MonitorStep): JSONObject | null {
    if (value && value instanceof MonitorStep) {
      return MonitorStep.toDatabaseJSON((value as MonitorStep).toJSON());
    } else if (value) {
      return JSONFunctions.serialize(value as any);
    }

    return null;
  }

  public static override fromDatabase(value: JSONObject): MonitorStep | null {
    if (value) {
      return MonitorStep.fromJSON(value);
    }

    return null;
  }

  public override toString(): string {
    return JSON.stringify(this.toJSON());
  }
}

/*
 * JSON naming a step reads back as one wherever this module is loaded: it
 * joins SerializableObjectDictionary here rather than being imported by it,
 * so a page that never reads a monitor does not download every monitor type
 * (JoinedSerializableObjects).
 */
joinSerializableObjectDictionary(ObjectType.MonitorStep, MonitorStep);
