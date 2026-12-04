import { SELF_TELEMETRY_HEADER } from "../../../Types/SelfMonitoring/SelfMonitoring";

/*
 * WHETHER A REQUEST IS ONEUPTIME SENDING ITS OWN TELEMETRY TO ITSELF (#12833).
 *
 * The exporters of Monitor This OneUptime (SelfMonitoringExport) put
 * SELF_TELEMETRY_HEADER on each request they send. The ingest side neither
 * traces such a request (TraceContextPropagation) nor writes its DEBUG lines
 * for it (OtelRequestMiddleware): either would be more telemetry to send,
 * and so another request, and the next export would carry that one's too.
 *
 * Anyone may send the header; it changes only whether OneUptime traces and
 * logs its own handling of that request at DEBUG, never what is ingested,
 * counted or billed.
 */
export const isSelfTelemetryRequest: (
  headers: Record<string, string | Array<string> | undefined> | undefined,
) => boolean = (
  headers: Record<string, string | Array<string> | undefined> | undefined,
): boolean => {
  const value: string | Array<string> | undefined =
    headers?.[SELF_TELEMETRY_HEADER];

  const first: string | undefined = Array.isArray(value) ? value[0] : value;

  return typeof first === "string" && first.trim().toLowerCase() === "true";
};
