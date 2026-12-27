import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  HOST_SERVICE_MONITORS_PATH,
  HostServiceMonitorMatchJSON,
  HostServiceMonitorSubject,
  readHostServiceMonitorsAnswer,
} from "Common/Types/Monitor/HostServiceMonitors";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { HostServiceMonitorMatch } from "Common/Utils/Monitor/HostServiceMonitorMatch";

/*
 * THE MONITORS THAT WATCH A SERVICE ON A HOST, ASKED OF THE SERVER (#12433).
 *
 * A Windows service's or a systemd unit's page read every Host and Metrics
 * monitor of the project, with all of its steps, to find the few that watch
 * the service. It asks the server now (POST /monitor/host-service-monitors,
 * HostServiceMonitors), which answers the monitors that do, by name, among
 * those the reader may read: each with its status and pause flags, whether
 * it names the service, and what the page cannot check - never its steps.
 */
export default class HostServiceMonitorsApi {
  public static async findMonitors(
    subject: HostServiceMonitorSubject,
  ): Promise<Array<HostServiceMonitorMatch>> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString())
          .addRoute(new Monitor().getCrudApiPath()!)
          .addRoute(HOST_SERVICE_MONITORS_PATH),
        data: {
          kind: subject.kind,
          serviceName: subject.serviceName,
          hostId: subject.hostId,
          hostIdentifier: subject.hostIdentifier,
          ...(subject.startupMode ? { startupMode: subject.startupMode } : {}),
        },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    return readHostServiceMonitorsAnswer(response.data).map(
      (match: HostServiceMonitorMatchJSON): HostServiceMonitorMatch => {
        return {
          monitor: BaseModel.fromJSONObject(match.monitor, Monitor),
          isForThisService: match.isForThisService,
          ...(match.doubt
            ? { doubt: { uncertainLabels: match.doubt.uncertainLabels } }
            : {}),
        };
      },
    );
  }
}
