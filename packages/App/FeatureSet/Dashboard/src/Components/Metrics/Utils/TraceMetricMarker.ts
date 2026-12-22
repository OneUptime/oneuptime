import OneUptimeDate from "Common/Types/Date";
import Route from "Common/Types/API/Route";
import ChartTimeReferenceLineProps from "Common/UI/Components/Charts/Types/TimeReferenceLineProps";
import {
  Translator,
  getGlobalTranslator,
} from "Common/UI/Utils/TranslateTemplate";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";

/*
 * Trace timestamp marker on the Metric Explorer (#11684).
 *
 * Clicking a metric link from a Trace passes ?traceTime=<iso>&traceId=<id>.
 * MetricExplorer reads both and draws a hairline reference marker at the
 * trace's exact timestamp so the spike stands out on the chart even when
 * incident/alert event markers are toggled off.
 */

export const TRACE_TIME_QUERY_PARAM: string = "traceTime";
export const TRACE_ID_QUERY_PARAM: string = "traceId";

export interface TraceMarkerContext {
  traceTime: Date;
  traceId?: string | undefined;
}

export function parseTraceMarkerFromQuery(
  getParam: (name: string) => string | null | undefined,
): TraceMarkerContext | null {
  const rawTime: string | null | undefined = getParam(TRACE_TIME_QUERY_PARAM);

  if (!rawTime || !OneUptimeDate.isValidDateString(rawTime.trim())) {
    return null;
  }

  const parsedDate: Date = OneUptimeDate.fromString(rawTime.trim());

  if (Number.isNaN(parsedDate.getTime())) {
    return null;
  }

  const rawTraceId: string | null | undefined = getParam(TRACE_ID_QUERY_PARAM);
  const traceId: string | undefined =
    rawTraceId && rawTraceId.trim() ? rawTraceId.trim() : undefined;

  return {
    traceTime: parsedDate,
    traceId,
  };
}

export function buildTraceTimeReferenceLine(data: {
  marker: TraceMarkerContext;
  translator?: Translator | undefined;
  onOpenTrace?: ((route: Route) => void) | undefined;
}): ChartTimeReferenceLineProps {
  const translator: Translator = data.translator || getGlobalTranslator();
  const shortId: string | null = data.marker.traceId
    ? data.marker.traceId.length > 12
      ? data.marker.traceId.slice(0, 12)
      : data.marker.traceId
    : null;

  const traceRoute: Route | null = data.marker.traceId
    ? RouteUtil.populateRouteParams(RouteMap[PageMap.TRACE_VIEW] as Route, {
        modelId: data.marker.traceId,
      })
    : null;

  return {
    date: data.marker.traceTime,
    label: shortId
      ? translator.translateTemplate("Trace {{shortId}}", { shortId })
      : translator.translateTemplate("Trace timestamp"),
    subtitle: data.marker.traceId
      ? translator.translateTemplate("Trace ID: {{traceId}}", {
          traceId: data.marker.traceId,
        })
      : undefined,
    color: "#6366f1",
    strokeDasharray: "4 3",
    ...(traceRoute && data.onOpenTrace
      ? {
          onClick: () => {
            data.onOpenTrace!(traceRoute);
          },
        }
      : {}),
  };
}
