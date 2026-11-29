import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  CreateFromRecordKind,
  CreatedRecordKind,
  getCreateFromRecordQuery,
} from "../CreateFromRecord/CreateFromRecord";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";

/*
 * DECLARE INCIDENT FROM ANY TELEMETRY EXPLORER (#11684).
 *
 * Opening Declare Incident from Logs, Metrics, PromQL, Traces, Exceptions,
 * or Profiles pre-fills the incident title, markdown description (carrying
 * the active query/filter/trace/exception context and a clickable deep link
 * back to the view), and affected service (via CreateFromRecord's ?serviceId=).
 *
 * React-free so unit tests can exercise every signal directly.
 */

export const INCIDENT_PREFILL_TITLE_QUERY_PARAM: string = "title";
export const INCIDENT_PREFILL_DESCRIPTION_QUERY_PARAM: string = "description";

export const MAX_INCIDENT_PREFILL_TITLE_LENGTH: number = 140;
export const MAX_INCIDENT_PREFILL_DESCRIPTION_LENGTH: number = 2000;

export type TelemetryIncidentSignal =
  | "logs"
  | "metrics"
  | "promql"
  | "traces"
  | "trace"
  | "exceptions"
  | "exception"
  | "profiles";

export interface TelemetryIncidentContext {
  signal: TelemetryIncidentSignal;
  title: string;
  serviceId?: string | null | undefined;
  serviceName?: string | null | undefined;
  summaryLines?: Array<string> | undefined;
  explorerUrl?: string | null | undefined;
}

export interface TelemetryIncidentPrefill {
  title?: string | undefined;
  description?: string | undefined;
}

const SIGNAL_LABELS: Readonly<Record<TelemetryIncidentSignal, string>> = {
  logs: "Logs Explorer",
  metrics: "Metrics Explorer",
  promql: "PromQL Explorer",
  traces: "Traces Explorer",
  trace: "Trace Detail",
  exceptions: "Exceptions Explorer",
  exception: "Exception Detail",
  profiles: "Profiles Explorer",
};

function clampText(text: string, maxLength: number): string {
  const trimmed: string = text.trim();
  if (trimmed.length <= maxLength) {
    return trimmed;
  }
  return `${trimmed.slice(0, Math.max(0, maxLength - 3)).trimEnd()}...`;
}

export function buildTelemetryIncidentDescription(
  context: TelemetryIncidentContext,
): string {
  const lines: Array<string> = [];

  lines.push(`Declared from ${SIGNAL_LABELS[context.signal]}.`);

  if (context.serviceName && context.serviceName.trim()) {
    lines.push(`- **Service:** ${context.serviceName.trim()}`);
  }

  for (const rawLine of context.summaryLines || []) {
    const trimmed: string = rawLine.trim();
    if (trimmed) {
      lines.push(`- ${trimmed}`);
    }
  }

  if (context.explorerUrl && context.explorerUrl.trim()) {
    lines.push("");
    lines.push(`[Open in OneUptime](${context.explorerUrl.trim()})`);
  }

  return clampText(lines.join("\n"), MAX_INCIDENT_PREFILL_DESCRIPTION_LENGTH);
}

export function buildTelemetryIncidentQueryParams(
  context: TelemetryIncidentContext,
): Dictionary<string> {
  const params: Dictionary<string> = {};

  if (context.serviceId && ObjectID.isValidUUID(context.serviceId.trim())) {
    const serviceParams: Dictionary<string> = getCreateFromRecordQuery(
      CreatedRecordKind.Incident,
      {
        kind: CreateFromRecordKind.Service,
        id: context.serviceId.trim(),
      },
    );
    Object.assign(params, serviceParams);
  }

  const title: string = clampText(
    context.title,
    MAX_INCIDENT_PREFILL_TITLE_LENGTH,
  );
  if (title) {
    params[INCIDENT_PREFILL_TITLE_QUERY_PARAM] = title;
  }

  const description: string = buildTelemetryIncidentDescription(context);
  if (description) {
    params[INCIDENT_PREFILL_DESCRIPTION_QUERY_PARAM] = description;
  }

  return params;
}

export function buildTelemetryIncidentUrl(data: {
  context: TelemetryIncidentContext;
  currentUrl: URL;
}): URL {
  const route: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.INCIDENT_CREATE] as Route,
  );
  const targetUrl: URL = new URL(
    data.currentUrl.protocol,
    data.currentUrl.hostname,
    route,
  );

  const params: Dictionary<string> = buildTelemetryIncidentQueryParams(
    data.context,
  );

  for (const key of Object.keys(params)) {
    const value: string | undefined = params[key];
    if (value) {
      targetUrl.addQueryParam(key, value, true);
    }
  }

  return targetUrl;
}

export function readTelemetryIncidentPrefill(
  getParam: (name: string) => string | null | undefined,
): TelemetryIncidentPrefill {
  const rawTitle: string | null | undefined = getParam(
    INCIDENT_PREFILL_TITLE_QUERY_PARAM,
  );
  const rawDescription: string | null | undefined = getParam(
    INCIDENT_PREFILL_DESCRIPTION_QUERY_PARAM,
  );

  const prefill: TelemetryIncidentPrefill = {};

  if (rawTitle && rawTitle.trim()) {
    prefill.title = clampText(rawTitle, MAX_INCIDENT_PREFILL_TITLE_LENGTH);
  }

  if (rawDescription && rawDescription.trim()) {
    prefill.description = clampText(
      rawDescription,
      MAX_INCIDENT_PREFILL_DESCRIPTION_LENGTH,
    );
  }

  return prefill;
}

/*
 * Applies URL-supplied title and description without clobbering values
 * already populated by an incident template or linked alerts.
 */
export function applyTelemetryIncidentPrefill(
  initialValues: JSONObject,
  prefill: TelemetryIncidentPrefill,
): JSONObject {
  const next: JSONObject = { ...initialValues };

  if (
    prefill.title &&
    !(typeof next["title"] === "string" && next["title"].trim())
  ) {
    next["title"] = prefill.title;
  }

  if (
    prefill.description &&
    !(typeof next["description"] === "string" && next["description"].trim())
  ) {
    next["description"] = prefill.description;
  }

  return next;
}
