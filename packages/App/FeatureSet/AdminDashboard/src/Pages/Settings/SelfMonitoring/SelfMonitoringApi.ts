import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  SELF_MONITORING_SETTINGS_ROUTE,
  SelfMonitoringStatus,
  readSelfMonitoringStatus,
} from "Common/Types/SelfMonitoring/SelfMonitoring";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";

/*
 * Admin Dashboard > Settings > Monitor This OneUptime, over HTTP (#12833):
 * GET and POST /api/admin/self-monitoring (App/API/AdminSelfMonitoring). A
 * refusal throws, with the server's words for the page to show.
 */

const selfMonitoringUrl: () => URL = (): URL => {
  return URL.fromURL(APP_API_URL).addRoute(
    new Route(SELF_MONITORING_SETTINGS_ROUTE),
  );
};

const readAnswer: (
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
) => SelfMonitoringStatus = (
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
): SelfMonitoringStatus => {
  if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
    throw response;
  }

  return readSelfMonitoringStatus(response.data);
};

export const fetchSelfMonitoring: () => Promise<SelfMonitoringStatus> =
  async (): Promise<SelfMonitoringStatus> => {
    return readAnswer(
      await API.fetch<JSONObject>({
        method: HTTPMethod.GET,
        url: selfMonitoringUrl(),
      }),
    );
  };

/*
 * Turns it on or off. On makes what it needs first, which takes a few
 * seconds the first time: the project, its key, dashboard and monitors.
 */
export const postSelfMonitoringSwitched: (
  enabled: boolean,
) => Promise<SelfMonitoringStatus> = async (
  enabled: boolean,
): Promise<SelfMonitoringStatus> => {
  return readAnswer(
    await API.post<JSONObject>({
      url: selfMonitoringUrl(),
      data: { enabled: enabled },
    }),
  );
};
