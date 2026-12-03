import Monitor from "Common/Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  MAX_MONITORS_PER_LIST_TELEMETRY_READ,
  MONITOR_LIST_TELEMETRY_PATH,
  MonitorRowTelemetry,
} from "Common/Types/Monitor/MonitorListTelemetry";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import MonitorListTelemetryUtil from "Common/Utils/Monitor/MonitorListTelemetryUtil";

/*
 * THE MONITOR LIST'S "LAST CHECKED" AND "RESPONSE TIME", ASKED OF THE SERVER
 * (#12427).
 *
 * The list used to read its probe-based monitors' probe rows itself, with
 * each step's whole last check: response headers and body, up to 512 KB a
 * step, megabytes a page, again on every page, sort, search and live
 * update. It sends the page's monitor ids to POST /monitor/list-telemetry
 * now, and gets each monitor's two values back (see
 * Common/Types/Monitor/MonitorListTelemetry.ts). This file imports no React.
 */
export default class MonitorListTelemetryApi {
  /*
   * Each monitor's two values, by monitor id. A monitor whose probes the
   * reader cannot see, or that has none, is not in the answer. A page
   * larger than one request takes is asked about in several, at once; if
   * one of them fails, the whole read fails.
   */
  public static async fetchTelemetry(
    monitorIds: Array<string>,
  ): Promise<Map<string, MonitorRowTelemetry>> {
    const requests: Array<Promise<Map<string, MonitorRowTelemetry>>> = [];

    for (
      let start: number = 0;
      start < monitorIds.length;
      start += MAX_MONITORS_PER_LIST_TELEMETRY_READ
    ) {
      requests.push(
        MonitorListTelemetryApi.fetchPage(
          monitorIds.slice(start, start + MAX_MONITORS_PER_LIST_TELEMETRY_READ),
        ),
      );
    }

    const telemetry: Map<string, MonitorRowTelemetry> = new Map<
      string,
      MonitorRowTelemetry
    >();

    for (const page of await Promise.all(requests)) {
      for (const [monitorId, value] of page) {
        telemetry.set(monitorId, value);
      }
    }

    return telemetry;
  }

  private static async fetchPage(
    monitorIds: Array<string>,
  ): Promise<Map<string, MonitorRowTelemetry>> {
    /*
     * A custom route, so the tenantid header is added here
     * (getCommonHeaders): the route reads the project from it.
     */
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString())
          .addRoute(new Monitor().getCrudApiPath()!)
          .addRoute(MONITOR_LIST_TELEMETRY_PATH),
        data: {
          monitorIds: monitorIds,
        },
        headers: ModelAPI.getCommonHeaders(),
      });

    // API.post can resolve with an error response as well as throw one.
    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    return MonitorListTelemetryUtil.fromJSON(response.data);
  }
}
