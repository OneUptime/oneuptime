/*
 * WHICH MONITORS ALERT ON A CLUSTER'S WARNING EVENTS, AS AN OFFLINE
 * FIXTURE'S SERVER ANSWERS IT (#12433).
 *
 * A cluster's Events page no longer reads the project's Logs monitors
 * through the model API to say, on its last line, which of them raise
 * alerts on the cluster's Warning events: it sends the cluster's
 * k8s.cluster.name (POST /monitor/kubernetes-warning-events-monitors,
 * KubernetesWarningEventsMonitorsApi) and the server answers each such
 * monitor's id and name (KubernetesWarningEventsMonitorsQuery): the
 * project's Logs monitors, read by name, each matched by Common's
 * findKubernetesWarningEventsMonitors, as the page matched them. The route
 * refuses a role that may not read monitors (assertCanReadTable: a
 * NotAuthorizedException, 422) and a request that names no cluster
 * (readKubernetesWarningEventsMonitorsRequest: a BadDataException, 400),
 * saying why, as the server's error handler writes them.
 *
 * A fixture answers the route with answerKubernetesWarningEventsMonitors,
 * beside the other routes it models, handing it the monitors its project
 * holds and whether its reader may read them:
 *
 *   const warningEventsMonitors = answerKubernetesWarningEventsMonitors({
 *     method,
 *     url,
 *     body,
 *     monitors: store.Monitor,
 *   });
 *   if (warningEventsMonitors) {
 *     return warningEventsMonitors;
 *   }
 */
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import {
  KUBERNETES_WARNING_EVENTS_MONITORS_PATH,
  findKubernetesWarningEventsMonitors,
  readKubernetesWarningEventsMonitorsRequest,
} from "Common/Types/Monitor/KubernetesWarningEventsMonitors";

// The route, under the monitors' own (/monitor), as MonitorAPI serves it.
const WARNING_EVENTS_MONITORS_ROUTE = `/monitor${KUBERNETES_WARNING_EVENTS_MONITORS_PATH}`;

// MonitorAPI's refusal of a role that may not read monitors.
export const KUBERNETES_WARNING_EVENTS_MONITORS_REFUSAL =
  "You do not have permission to read this project's monitors.";

// Whether <method> <url> - a URL, or text, absolute or a path - is the route.
export function isKubernetesWarningEventsMonitorsRequest(method, url) {
  const pathname = new URL(String(url), "http://fixture.invalid").pathname;
  return (
    String(method).toUpperCase() === "POST" &&
    pathname.replace(/^\/api(?=\/)/, "") === WARNING_EVENTS_MONITORS_ROUTE
  );
}

/*
 * A monitor as the server reads it: its steps a MonitorSteps, or the JSON
 * of one (a monitor a fixture kept serialized) read back as the server's
 * column transformer reads it.
 */
function asRead(monitor) {
  const held = monitor.monitorSteps;
  return {
    ...monitor,
    monitorSteps:
      held && !(held instanceof MonitorSteps) && held._type === "MonitorSteps"
        ? MonitorSteps.fromJSON(held)
        : held,
  };
}

/*
 * The answer to <method> <url> with <body>, or null when it is not the
 * route: { monitors: [{ _id, name }] }, the monitors of `monitors` (the
 * project's, plain records or models, each with its `_id`, `name`,
 * `monitorType`, `disableActiveMonitoring` and `monitorSteps`) that alert
 * on the named cluster's warnings, by name, as the server reads them - or
 * the server's refusal, when `mayReadMonitors` is false or the request
 * names no cluster.
 */
export function answerKubernetesWarningEventsMonitors(data) {
  if (!isKubernetesWarningEventsMonitorsRequest(data.method, data.url)) {
    return null;
  }

  if (data.mayReadMonitors === false) {
    return new HTTPErrorResponse(
      422,
      { message: KUBERNETES_WARNING_EVENTS_MONITORS_REFUSAL },
      {},
    );
  }

  let request;
  try {
    request = readKubernetesWarningEventsMonitorsRequest(data.body);
  } catch (error) {
    return new HTTPErrorResponse(400, { message: error.message }, {});
  }

  // The project's Logs monitors by name; the id keeps two of one name in order.
  const byName = (data.monitors || [])
    .filter((monitor) => {
      return monitor.monitorType === MonitorType.Logs;
    })
    .sort((a, b) => {
      return (
        String(a.name ?? "").localeCompare(String(b.name ?? "")) ||
        String(a._id).localeCompare(String(b._id))
      );
    })
    .map(asRead);

  return new HTTPResponse(
    200,
    {
      monitors: findKubernetesWarningEventsMonitors(
        byName,
        request.clusterIdentifier,
      ).map((monitor) => {
        return { _id: String(monitor._id), name: monitor.name || "" };
      }),
    },
    {},
  );
}
