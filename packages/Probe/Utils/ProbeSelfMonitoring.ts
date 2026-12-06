import Telemetry from "Common/Server/Utils/Telemetry";
import { readSelfMonitoringFromAnswer } from "Common/Types/SelfMonitoring/SelfMonitoring";

/*
 * A GLOBAL PROBE SENDS ITS OWN TELEMETRY WHILE ONEUPTIME MONITORS ITSELF
 * (#12833).
 *
 * While a master admin has Admin Dashboard > Settings > Monitor This
 * OneUptime on, a global probe's /alive is answered with the ingestion key
 * of the project that watches OneUptime, and the probe sends its own
 * metrics, traces and logs (INFO and above) there: to the address it
 * reaches OneUptime at, where OneUptime takes OTLP in (/otlp). An answer
 * without the key - it is off, the probe is a project's own, or the server
 * is older than #12833 - stops it. No restart either way.
 *
 * A probe whose environment names an OTLP endpoint
 * (OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT) sends there, as before, and is
 * never switched.
 */

const PROBE_INGEST_PATH: string = "/probe-ingest";

const withoutTrailingSlashes: (url: string) => string = (
  url: string,
): string => {
  let trimmed: string = url.trim();

  while (trimmed.endsWith("/")) {
    trimmed = trimmed.slice(0, -1);
  }

  return trimmed;
};

/*
 * Where a probe sends its own telemetry: OneUptime's OTLP endpoint, at the
 * address the probe reaches OneUptime at (ONEUPTIME_URL, or PROBE_INGEST_URL
 * with or without its /probe-ingest).
 */
export const getProbeSelfMonitoringEndpoint: (baseUrl: string) => string = (
  baseUrl: string,
): string => {
  let url: string = withoutTrailingSlashes(baseUrl);

  if (url.endsWith(PROBE_INGEST_PATH)) {
    url = withoutTrailingSlashes(url.slice(0, -PROBE_INGEST_PATH.length));
  }

  return `${url}/otlp`;
};

export default class ProbeSelfMonitoring {
  /*
   * Starts, keeps or stops sending, as an /alive answer says. Never throws,
   * and never holds up the heartbeat: the switch is made in the background.
   */
  public static applyAliveAnswer(data: {
    answer: unknown;
    baseUrl: string;
  }): void {
    const ingestionKey: string | null = readSelfMonitoringFromAnswer(
      data.answer,
    );

    void Telemetry.applySelfMonitoring(
      ingestionKey
        ? {
            endpoint: getProbeSelfMonitoringEndpoint(data.baseUrl),
            ingestionKey,
          }
        : null,
    );
  }
}
