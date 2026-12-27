import Monitor from "../../Models/DatabaseModels/Monitor";
import QueryOperator from "../../Types/BaseDatabase/QueryOperator";
import Select from "../../Types/BaseDatabase/Select";
import { JSONObject, ObjectType } from "../../Types/JSON";
import MetricQueryConfigData from "../../Types/Metrics/MetricQueryConfigData";
import {
  HOST_SERVICE_HOST_NAME_ATTRIBUTE,
  HOST_SERVICE_MONITOR_TYPES,
  HOST_SERVICE_STATES,
  HostServiceMonitorSubject,
  HostServiceStateDefinition,
} from "../../Types/Monitor/HostServiceMonitors";
import MonitorStep from "../../Types/Monitor/MonitorStep";
import MonitorStepHostMonitor from "../../Types/Monitor/MonitorStepHostMonitor";
import MonitorStepMetricMonitor, {
  MonitorStepMetricMonitorUtil,
} from "../../Types/Monitor/MonitorStepMetricMonitor";
import { canonicalizeEntityValue } from "../Telemetry/EntityKey";
import {
  HostServicePromQLWatch,
  readHostServicePromQLWatch,
} from "./HostServicePromQL";
import { MONITOR_PAUSE_FLAGS_SELECT } from "./MonitorPauseState";

/*
 * WHICH MONITORS ALREADY WATCH A SERVICE ON A HOST (#10296).
 *
 * A service's page lists them, with links, so nobody makes a second one by
 * accident - and its Create Monitor says so when there is one. A monitor
 * watches the service when one of its steps reads the service's state on
 * the host:
 *
 *   - a Host monitor of this host (bound to it by id, else by its host name
 *     as ingest stores it: trimmed, lower case), or a Metrics monitor whose
 *     query names this host or no host at all;
 *   - with a query of the service's state metric (windows.service.status,
 *     systemd.unit.state) that names this service, or names none - one that
 *     groups by every service, as the host's Systemd Unit Failed alert does,
 *     watches this one too. A query that names another service does not.
 *
 * What a person typed as a filter is compared as it is stored: a name, a
 * list of names, or globs of names left out, as the host's Windows Service
 * Stopped alert has them; that one reads only automatic services, so the
 * page says how its service is started.
 *
 * A Metrics monitor written in PromQL is read by its expression (#10452,
 * HostServicePromQL): it watches the service when a selector of it reads
 * the service's state on the host, as the engine selects series. When the
 * page cannot be sure - the selector also filters by a label the page does
 * not know the service's series by, or the expression may leave the service
 * out after reading it - the monitor is listed with what the page could not
 * check (HostServiceMonitorMatch.doubt), and does not make Create Monitor
 * say "Create Another Monitor".
 *
 * Not read: whether a Metrics monitor limited to some telemetry services
 * reads the host's metrics at all. Its steps are matched as if it did, as
 * they always were.
 *
 * The server matches them (#12433, Server/Utils/Monitor/HostServiceMonitorsQuery)
 * over the monitors the caller may read, and answers the matches without
 * their steps: the page read every Host and Metrics monitor of the project,
 * with all of its steps, to match them in the browser.
 */

// What the monitors are read with: a link, a status and the steps to match.
export const HOST_SERVICE_MONITOR_SELECT: Select<Monitor> = {
  _id: true,
  name: true,
  monitorType: true,
  monitorSteps: true,
  currentMonitorStatus: {
    name: true,
    color: true,
  },
  ...MONITOR_PAUSE_FLAGS_SELECT,
};

/*
 * Why the page cannot tell whether a monitor watches the service: the labels
 * its PromQL expression also filters by that the page does not know the
 * service's series by, or - when there are none - a part of the expression
 * that may leave the service out.
 */
export interface HostServiceMonitorDoubt {
  uncertainLabels: Array<string>;
}

export interface HostServiceMonitorMatch {
  monitor: Monitor;
  /*
   * The monitor names this service. False for one that reads every service
   * (it groups by them, or names none), which watches this one among them.
   */
  isForThisService: boolean;
  // Set when the page cannot be sure the monitor watches the service.
  doubt?: HostServiceMonitorDoubt | undefined;
}

// How a filter's value compares with a name: equal, another, or none at all.
enum FilterMatch {
  Named = "Named",
  Other = "Other",
  None = "None",
}

// The values of a filter that holds a list, if it is one of this kind.
function readListedValues(
  filter: unknown,
  kind: ObjectType,
): Array<string> | null {
  const json: { _type?: unknown; value?: unknown } | null | undefined =
    filter instanceof QueryOperator
      ? filter.toJSON()
      : (filter as JSONObject | null | undefined);

  if (json?._type !== kind || !Array.isArray(json.value)) {
    return null;
  }

  return json.value.map((item: unknown): string => {
    return String(item);
  });
}

/*
 * Whether a glob takes in the whole name, as the query reads it: `*` is any
 * text, `?` one character, a backslash takes the next one as it is, and case
 * makes no difference.
 */
type GlobToken =
  | { kind: "star" }
  | { kind: "any" }
  | { kind: "lit"; ch: string };

function globTakesIn(glob: string, name: string): boolean {
  const tokens: Array<GlobToken> = [];

  for (let i: number = 0; i < glob.length; i++) {
    const ch: string = glob[i]!;

    if (ch === "\\" && i + 1 < glob.length) {
      i++;
      tokens.push({ kind: "lit", ch: glob[i]!.toLowerCase() });
    } else if (ch === "*") {
      if (tokens[tokens.length - 1]?.kind !== "star") {
        tokens.push({ kind: "star" });
      }
    } else if (ch === "?") {
      tokens.push({ kind: "any" });
    } else {
      tokens.push({ kind: "lit", ch: ch.toLowerCase() });
    }
  }

  const text: string = name.toLowerCase();
  let gi: number = 0;
  let ni: number = 0;
  let starIdx: number = -1;
  let matchIdx: number = 0;

  while (ni < text.length) {
    const token: GlobToken | undefined = tokens[gi];

    if (
      token &&
      (token.kind === "any" || (token.kind === "lit" && token.ch === text[ni]))
    ) {
      gi++;
      ni++;
    } else if (token && token.kind === "star") {
      starIdx = gi;
      matchIdx = ni;
      gi++;
    } else if (starIdx !== -1) {
      gi = starIdx + 1;
      matchIdx++;
      ni = matchIdx;
    } else {
      return false;
    }
  }

  while (gi < tokens.length && tokens[gi]?.kind === "star") {
    gi++;
  }

  return gi === tokens.length;
}

function matchFilter(data: {
  value: unknown;
  name: string;
  isSameName: (a: string, b: string) => boolean;
}): FilterMatch {
  if (data.value === undefined || data.value === null || data.value === "") {
    return FilterMatch.None;
  }

  const leftOut: Array<string> | null = readListedValues(
    data.value,
    ObjectType.NotWildcard,
  );

  // One that leaves names out reads every other, and names none of them.
  if (leftOut) {
    return leftOut.some((glob: string): boolean => {
      return globTakesIn(glob, data.name);
    })
      ? FilterMatch.Other
      : FilterMatch.None;
  }

  const values: Array<string> | null =
    typeof data.value === "string"
      ? [data.value]
      : readListedValues(data.value, ObjectType.Includes);

  // A filter this cannot read (a search, say) is not counted as this one.
  if (!values) {
    return FilterMatch.Other;
  }

  return values.some((value: string): boolean => {
    return data.isSameName(value, data.name);
  })
    ? FilterMatch.Named
    : FilterMatch.Other;
}

// Host names as ingest stores them: trimmed, in lower case.
function isSameHostName(a: string, b: string): boolean {
  return (
    canonicalizeEntityValue(a) !== "" &&
    canonicalizeEntityValue(a) === canonicalizeEntityValue(b)
  );
}

// A service's name exactly as the collector reports it.
function isSameServiceName(a: string, b: string): boolean {
  return a === b;
}

function isHostMonitorOfHost(
  hostMonitor: MonitorStepHostMonitor,
  subject: HostServiceMonitorSubject,
): boolean {
  const resourceId: string = String(hostMonitor.resourceId || "").trim();

  // Bound by id: the worker follows the host by it, whatever its name.
  if (resourceId) {
    return resourceId.toLowerCase() === subject.hostId.trim().toLowerCase();
  }

  return isSameHostName(
    String(hostMonitor.hostIdentifier || ""),
    subject.hostIdentifier,
  );
}

/*
 * Whether one query reads the service's state, and whether it names the
 * service: null when it does not read it.
 */
function readsServiceState(data: {
  queryConfig: MetricQueryConfigData;
  state: HostServiceStateDefinition;
  subject: HostServiceMonitorSubject;
  // A Metrics monitor names its host in the query; a Host monitor does not.
  isHostInQuery: boolean;
}): { isForThisService: boolean } | null {
  const filterData: Record<string, unknown> = (data.queryConfig.metricQueryData
    ?.filterData || {}) as unknown as Record<string, unknown>;

  if (String(filterData["metricName"] || "") !== data.state.metricName) {
    return null;
  }

  const attributes: Record<string, unknown> =
    (filterData["attributes"] as Record<string, unknown> | undefined) || {};

  if (
    data.isHostInQuery &&
    matchFilter({
      value: attributes[HOST_SERVICE_HOST_NAME_ATTRIBUTE],
      name: data.subject.hostIdentifier,
      isSameName: isSameHostName,
    }) === FilterMatch.Other
  ) {
    return null;
  }

  // A query of the services started one way does not read one that is started another.
  if (
    data.subject.startupMode &&
    matchFilter({
      value: attributes["startup_mode"],
      name: data.subject.startupMode,
      isSameName: isSameServiceName,
    }) === FilterMatch.Other
  ) {
    return null;
  }

  const service: FilterMatch = matchFilter({
    value: attributes[data.state.nameAttribute],
    name: data.subject.serviceName,
    isSameName: isSameServiceName,
  });

  if (service === FilterMatch.Other) {
    return null;
  }

  return { isForThisService: service === FilterMatch.Named };
}

// How one step watches the service: what a match says, without its monitor.
type StepWatch = Omit<HostServiceMonitorMatch, "monitor">;

// The better of two: one the page is sure of, then one naming this service.
function isBetterWatch(
  candidate: StepWatch,
  current: StepWatch | null,
): boolean {
  if (!current) {
    return true;
  }

  if (Boolean(candidate.doubt) !== Boolean(current.doubt)) {
    return !candidate.doubt;
  }

  return candidate.isForThisService && !current.isForThisService;
}

// A PromQL step, read by its expression (HostServicePromQL).
function promQLStepWatchesService(
  metricMonitor: MonitorStepMetricMonitor,
  subject: HostServiceMonitorSubject,
): StepWatch | null {
  const watch: HostServicePromQLWatch | null = readHostServicePromQLWatch({
    expression: MonitorStepMetricMonitorUtil.getPromQLQuery(metricMonitor),
    subject: subject,
  });

  if (!watch) {
    return null;
  }

  return {
    isForThisService: watch.isForThisService,
    ...(watch.isCertain
      ? {}
      : { doubt: { uncertainLabels: watch.uncertainLabels } }),
  };
}

// Whether one step reads the service's state on the host, and how.
function stepWatchesService(
  step: MonitorStep,
  subject: HostServiceMonitorSubject,
): StepWatch | null {
  const state: HostServiceStateDefinition = HOST_SERVICE_STATES[subject.kind];
  const hostMonitor: MonitorStepHostMonitor | undefined =
    step.data?.hostMonitor;
  const metricMonitor: MonitorStepMetricMonitor | undefined =
    step.data?.metricMonitor;

  let queryConfigs: Array<MetricQueryConfigData> = [];
  let isHostInQuery: boolean = false;

  if (hostMonitor) {
    if (!isHostMonitorOfHost(hostMonitor, subject)) {
      return null;
    }

    queryConfigs = hostMonitor.metricViewConfig?.queryConfigs || [];
  } else if (metricMonitor) {
    if (MonitorStepMetricMonitorUtil.isPromQL(metricMonitor)) {
      return promQLStepWatchesService(metricMonitor, subject);
    }

    queryConfigs = metricMonitor.metricViewConfig?.queryConfigs || [];
    isHostInQuery = true;
  } else {
    return null;
  }

  let found: StepWatch | null = null;

  for (const queryConfig of queryConfigs) {
    const reads: StepWatch | null = readsServiceState({
      queryConfig: queryConfig,
      state: state,
      subject: subject,
      isHostInQuery: isHostInQuery,
    });

    if (reads && isBetterWatch(reads, found)) {
      found = reads;
    }
  }

  return found;
}

/*
 * The monitors, of those handed in, that watch the service on the host, in
 * the order they were handed in.
 */
export function findMonitorsWatchingHostService(data: {
  monitors: Array<Monitor>;
  subject: HostServiceMonitorSubject;
}): Array<HostServiceMonitorMatch> {
  const matches: Array<HostServiceMonitorMatch> = [];

  for (const monitor of data.monitors) {
    if (
      !monitor.monitorType ||
      !HOST_SERVICE_MONITOR_TYPES.includes(monitor.monitorType)
    ) {
      continue;
    }

    let found: StepWatch | null = null;

    for (const step of monitor.monitorSteps?.data?.monitorStepsInstanceArray ||
      []) {
      const watches: StepWatch | null = stepWatchesService(step, data.subject);

      if (watches && isBetterWatch(watches, found)) {
        found = watches;
      }
    }

    if (found) {
      matches.push({ monitor: monitor, ...found });
    }
  }

  return matches;
}
