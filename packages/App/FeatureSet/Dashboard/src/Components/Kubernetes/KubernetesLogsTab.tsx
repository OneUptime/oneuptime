import React, { FunctionComponent, ReactElement, useMemo } from "react";
import DashboardLogsViewer from "../Logs/LogsViewer";
import Query from "Common/Types/BaseDatabase/Query";
import Log from "Common/Models/AnalyticsModels/Log";
import {
  KUBERNETES_LOGS_ATTRIBUTE_DISPLAY_KEYS,
  buildKubernetesLogsAttributeDisplayValues,
  buildKubernetesLogsAttributeFilters,
  buildKubernetesLogsSavedViewScope,
} from "./KubernetesLogsScope";

export interface ComponentProps {
  clusterIdentifier: string;
  /*
   * The cluster's friendly name. Display only — the logs are still matched
   * on clusterIdentifier, which is what telemetry carries in
   * k8s.cluster.name.
   */
  clusterName?: string | undefined;
  // A pod's lines; or a workload's or node's, with workloadKind and Name.
  podName?: string | undefined;
  containerName?: string | undefined;
  namespace?: string | undefined;
  workloadKind?: string | undefined;
  workloadName?: string | undefined;
}

const KubernetesLogsTab: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const logQuery: Query<Log> = useMemo(() => {
    return {
      attributes: buildKubernetesLogsAttributeFilters({
        clusterIdentifier: props.clusterIdentifier,
        podName: props.podName,
        containerName: props.containerName,
        namespace: props.namespace,
        workloadKind: props.workloadKind,
        workloadName: props.workloadName,
      }),
    } as Query<Log>;
  }, [
    props.clusterIdentifier,
    props.podName,
    props.containerName,
    props.namespace,
    props.workloadKind,
    props.workloadName,
  ]);

  /*
   * The locked cluster chip would otherwise read the machine identifier;
   * show the cluster's name instead without touching the filter.
   */
  const attributeFilterDisplayValues: Record<string, string> = useMemo(() => {
    return buildKubernetesLogsAttributeDisplayValues({
      clusterIdentifier: props.clusterIdentifier,
      clusterName: props.clusterName,
    });
  }, [props.clusterIdentifier, props.clusterName]);

  // This pod's, container's or workload's own saved views.
  const savedViewScope: string = useMemo(() => {
    return buildKubernetesLogsSavedViewScope({
      clusterIdentifier: props.clusterIdentifier,
      podName: props.podName,
      containerName: props.containerName,
      namespace: props.namespace,
      workloadKind: props.workloadKind,
      workloadName: props.workloadName,
    });
  }, [
    props.clusterIdentifier,
    props.podName,
    props.containerName,
    props.namespace,
    props.workloadKind,
    props.workloadName,
  ]);

  return (
    <DashboardLogsViewer
      offersCreateMonitor={true}
      id={
        props.podName
          ? `k8s-logs-${props.podName}`
          : `k8s-logs-${(props.workloadKind || "").toLowerCase()}-${props.workloadName || ""}`
      }
      savedViewScope={savedViewScope}
      logQuery={logQuery}
      attributeFilterDisplayKeys={KUBERNETES_LOGS_ATTRIBUTE_DISPLAY_KEYS}
      attributeFilterDisplayValues={attributeFilterDisplayValues}
      showFilters={true}
      noLogsMessage="Logs appear here once the kubernetes-agent's filelog receiver collects them."
    />
  );
};

export default KubernetesLogsTab;
