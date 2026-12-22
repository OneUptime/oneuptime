import Monitor from "Common/Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  KUBERNETES_WARNING_EVENTS_MONITORS_PATH,
  KubernetesWarningEventsMonitorJSON,
  readKubernetesWarningEventsMonitorsAnswer,
} from "Common/Types/Monitor/KubernetesWarningEventsMonitors";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * THE MONITORS THAT RAISE ALERTS ON A CLUSTER'S WARNING EVENTS, ASKED OF
 * THE SERVER (#12433).
 *
 * A cluster's Events page read every Logs monitor of the project, with all
 * of its steps, to find the few that alert on the cluster's warnings. It
 * asks the server now (POST /monitor/kubernetes-warning-events-monitors,
 * KubernetesWarningEventsMonitors), which answers each one's id and name,
 * by name, among the monitors the reader may read.
 */
export default class KubernetesWarningEventsMonitorsApi {
  public static async findMonitors(
    clusterIdentifier: string,
  ): Promise<Array<Monitor>> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString())
          .addRoute(new Monitor().getCrudApiPath()!)
          .addRoute(KUBERNETES_WARNING_EVENTS_MONITORS_PATH),
        data: { clusterIdentifier },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    return readKubernetesWarningEventsMonitorsAnswer(response.data).map(
      (read: KubernetesWarningEventsMonitorJSON): Monitor => {
        const monitor: Monitor = new Monitor();
        monitor.id = new ObjectID(read._id);
        monitor.name = read.name;
        return monitor;
      },
    );
  }
}
