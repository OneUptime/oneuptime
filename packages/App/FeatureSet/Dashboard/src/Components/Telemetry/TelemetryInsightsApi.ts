import API from "Common/UI/Utils/API/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import URL from "Common/Types/API/URL";
import { APP_API_URL } from "Common/UI/Config";
import { JSONObject } from "Common/Types/JSON";
import {
  MetricsInsights,
  TelemetryInsightsScope,
  TracesInsights,
  buildInsightsRequest,
  parseMetricsInsights,
  parseTracesInsights,
} from "../../Utils/TelemetryInsights";

/*
 * The network half of the Insights tabs of the Traces and the Metrics
 * Explorer. What they ask and how the answers are read is in
 * Utils/TelemetryInsights.
 */

async function postApi(
  path: string,
  data: JSONObject,
): Promise<HTTPResponse<JSONObject>> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
    {
      url: URL.fromString(APP_API_URL.toString()).addRoute(path),
      data,
      headers: ModelAPI.getCommonHeaders(),
    },
  );

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return response;
}

/** The requests of each service, their latencies, and the traces to look at. */
export async function fetchTracesInsights(
  scope: TelemetryInsightsScope,
): Promise<TracesInsights> {
  const response: HTTPResponse<JSONObject> = await postApi(
    "/telemetry/traces/insights",
    buildInsightsRequest(scope),
  );

  return parseTracesInsights(response.data);
}

/** The names of the metrics that each service sent. */
export async function fetchMetricsInsights(
  scope: TelemetryInsightsScope,
): Promise<MetricsInsights> {
  const response: HTTPResponse<JSONObject> = await postApi(
    "/telemetry/metrics/insights",
    buildInsightsRequest(scope),
  );

  return parseMetricsInsights(response.data);
}
