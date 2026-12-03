import ColumnLength from "../Database/ColumnLength";
import BadDataException from "../Exception/BadDataException";
import KubernetesEventAttribute, {
  KubernetesEventType,
} from "../Kubernetes/KubernetesEvent";
import ObjectID from "../ObjectID";
import { KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE } from "./KubernetesEventAlertTemplates";
import MonitorType from "./MonitorType";

/*
 * WHICH MONITORS RAISE ALERTS ON A CLUSTER'S WARNING EVENTS.
 *
 * A cluster's Events page lists what Kubernetes warned about; its last line
 * says whether those warnings reach anyone. A Logs monitor that counts the
 * cluster's Warning events does - the Warning Events recommendation
 * (KubernetesEventAlertTemplates), or one somebody built from the docs'
 * recipe - and the line names it.
 *
 * Any grouping, window or extra filter counts: a monitor that watches only
 * OOMKilling still alerts on this cluster's warnings, and the line should
 * not offer a second one as if nothing did. A monitor that is not
 * monitoring (turned off) does not.
 *
 * The server decides it (#12433): POST /monitor/kubernetes-warning-events-
 * monitors with the cluster's k8s.cluster.name answers the monitors that
 * do, by name, among those the caller may read
 * (Server/Utils/Monitor/KubernetesWarningEventsMonitorsQuery). The page
 * used to read every Logs monitor of the project with all of its steps and
 * match them here. Plain logic, free of React and of the API client, so the
 * server, the page and their tests share it.
 */

// Where the Events page asks, under the Monitor API's path.
export const KUBERNETES_WARNING_EVENTS_MONITORS_PATH: string =
  "/kubernetes-warning-events-monitors";

// The longest cluster identifier a request may name: the column's length, with room.
export const MAX_KUBERNETES_CLUSTER_IDENTIFIER_LENGTH: number =
  ColumnLength.LongText;

// The slice of a monitor this reads (Monitor, as the list returns it).
export interface KubernetesWarningEventsMonitorLike {
  monitorType?: MonitorType | string | undefined;
  disableActiveMonitoring?: boolean | undefined;
  monitorSteps?:
    | {
        data?:
          | {
              monitorStepsInstanceArray?:
                | Array<{
                    data?:
                      | {
                          logMonitor?:
                            | {
                                attributes?:
                                  | Record<string, unknown>
                                  | undefined;
                              }
                            | undefined;
                        }
                      | undefined;
                  }>
                | undefined;
            }
          | undefined;
      }
    | undefined;
}

// Whether a Logs step's filter asks for this cluster's Warning events.
export function isKubernetesWarningEventsFilter(
  attributes: Record<string, unknown> | undefined,
  clusterIdentifier: string,
): boolean {
  if (!attributes || !clusterIdentifier) {
    return false;
  }

  return (
    attributes[KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE] === clusterIdentifier &&
    attributes[KubernetesEventAttribute.Type] === KubernetesEventType.Warning
  );
}

// Whether this monitor alerts on the cluster's warning events.
export function isKubernetesWarningEventsMonitor(
  monitor: KubernetesWarningEventsMonitorLike,
  clusterIdentifier: string,
): boolean {
  if (monitor.monitorType !== MonitorType.Logs) {
    return false;
  }

  if (monitor.disableActiveMonitoring === true) {
    return false;
  }

  return (monitor.monitorSteps?.data?.monitorStepsInstanceArray || []).some(
    (step: {
      data?:
        | {
            logMonitor?:
              | { attributes?: Record<string, unknown> | undefined }
              | undefined;
          }
        | undefined;
    }): boolean => {
      return isKubernetesWarningEventsFilter(
        step.data?.logMonitor?.attributes,
        clusterIdentifier,
      );
    },
  );
}

// The monitors, of those read, that alert on the cluster's warning events.
export function findKubernetesWarningEventsMonitors<
  T extends KubernetesWarningEventsMonitorLike,
>(monitors: ReadonlyArray<T>, clusterIdentifier: string): Array<T> {
  return monitors.filter((monitor: T): boolean => {
    return isKubernetesWarningEventsMonitor(monitor, clusterIdentifier);
  });
}

// Printable ASCII: characters whose case Postgres and JavaScript fold alike.
const PRINTABLE_ASCII: RegExp = /^[\x20-\x7e]+$/;

/*
 * The text a monitor's stored steps hold when it may alert on the
 * cluster's warnings: the cluster's identifier, as the stored JSON writes it
 * (a quote or a backslash escaped). A monitor whose steps do not hold it
 * cannot match (a mention is a candidate, never a match). Null when the
 * identifier holds a character outside printable ASCII, whose case Postgres
 * and JavaScript may fold apart: every Logs monitor is then a candidate.
 */
export function getKubernetesWarningEventsSearchText(
  clusterIdentifier: string,
): string | null {
  if (!clusterIdentifier || !PRINTABLE_ASCII.test(clusterIdentifier)) {
    return null;
  }

  return JSON.stringify(clusterIdentifier).slice(1, -1);
}

// What the Events page asks: its cluster, by the k8s.cluster.name it reports.
export interface KubernetesWarningEventsMonitorsRequest {
  clusterIdentifier: string;
}

/*
 * The request, read and checked: a cluster identifier, a non-empty string
 * of at most MAX_KUBERNETES_CLUSTER_IDENTIFIER_LENGTH characters, compared
 * as it is written (a monitor's filter names it exactly).
 */
export function readKubernetesWarningEventsMonitorsRequest(
  body: unknown,
): KubernetesWarningEventsMonitorsRequest {
  const clusterIdentifier: unknown =
    body && typeof body === "object" && !Array.isArray(body)
      ? (body as Record<string, unknown>)["clusterIdentifier"]
      : undefined;

  if (typeof clusterIdentifier !== "string" || clusterIdentifier === "") {
    throw new BadDataException(
      "The request must name the cluster by the k8s.cluster.name it reports (clusterIdentifier).",
    );
  }

  if (clusterIdentifier.length > MAX_KUBERNETES_CLUSTER_IDENTIFIER_LENGTH) {
    throw new BadDataException(
      `The cluster identifier must be at most ${MAX_KUBERNETES_CLUSTER_IDENTIFIER_LENGTH} characters.`,
    );
  }

  return { clusterIdentifier };
}

// A monitor of the answer: what the line links and names.
export interface KubernetesWarningEventsMonitorJSON {
  _id: string;
  name: string;
}

// The answer: the monitors, by name.
export interface KubernetesWarningEventsMonitorsAnswerJSON {
  monitors: Array<KubernetesWarningEventsMonitorJSON>;
}

/*
 * The monitors an answer names, in its order. Anything that is not one (no
 * id, an id that is not one) is left out.
 */
export function readKubernetesWarningEventsMonitorsAnswer(
  data: unknown,
): Array<KubernetesWarningEventsMonitorJSON> {
  const monitors: unknown =
    data && typeof data === "object" && !Array.isArray(data)
      ? (data as Record<string, unknown>)["monitors"]
      : undefined;

  if (!Array.isArray(monitors)) {
    return [];
  }

  const read: Array<KubernetesWarningEventsMonitorJSON> = [];

  for (const monitor of monitors) {
    if (!monitor || typeof monitor !== "object") {
      continue;
    }

    const id: unknown = (monitor as Record<string, unknown>)["_id"];
    const name: unknown = (monitor as Record<string, unknown>)["name"];

    if (typeof id !== "string" || !ObjectID.isValidUUID(id)) {
      continue;
    }

    read.push({ _id: id, name: typeof name === "string" ? name : "" });
  }

  return read;
}
