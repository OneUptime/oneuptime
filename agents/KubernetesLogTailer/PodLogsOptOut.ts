import * as k8s from "@kubernetes/client-node";

/*
 * A pod that sends its own logs over OTLP opts out of pod log collection
 * with this annotation set to "false". Its stdout and stderr would otherwise
 * arrive twice, the second copy without the trace, severity and attributes
 * its own copy carries. The node collector (daemonset log mode) honours the
 * same annotation in filter/pod-logs-opt-out, so both log modes skip the
 * same pods. The OneUptime Helm chart sets it on OneUptime's own pods while
 * they export their telemetry.
 */
export const POD_LOGS_ANNOTATION: string = "oneuptime.com/pod-logs";

export const isPodLogsOptedOut: (pod: k8s.V1Pod) => boolean = (
  pod: k8s.V1Pod,
): boolean => {
  // Exactly "false", as the node collector's condition compares it.
  return pod.metadata?.annotations?.[POD_LOGS_ANNOTATION] === "false";
};
