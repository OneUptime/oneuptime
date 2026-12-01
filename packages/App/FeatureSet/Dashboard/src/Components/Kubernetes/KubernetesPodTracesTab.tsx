import React, { FunctionComponent, ReactElement, useMemo } from "react";
import TracesViewer from "../Traces/TracesViewer";
import ProjectUtil from "Common/UI/Utils/Project";
import { keyForKubernetesPod } from "Common/Utils/Telemetry/EntityKey";
import { TraceSpanType } from "Common/Types/Telemetry/TraceSpanType";

export interface ComponentProps {
  clusterIdentifier: string;
  clusterName?: string | undefined;
  podName: string;
  namespace?: string | undefined;
}

const KubernetesPodTracesTab: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const attributeFilters: Record<string, string> = useMemo(() => {
    return {
      "resource.k8s.cluster.name": props.clusterIdentifier,
      "resource.k8s.pod.name": props.podName,
      ...(props.namespace
        ? { "resource.k8s.namespace.name": props.namespace }
        : {}),
    };
  }, [props.clusterIdentifier, props.podName, props.namespace]);

  const attributeFilterDisplayKeys: Record<string, string> = useMemo(() => {
    return {
      "resource.k8s.cluster.name": "Cluster",
      "resource.k8s.pod.name": "Pod",
      ...(props.namespace
        ? { "resource.k8s.namespace.name": "Namespace" }
        : {}),
    };
  }, [props.namespace]);

  const attributeFilterDisplayValues: Record<string, string> = useMemo(() => {
    return {
      "resource.k8s.cluster.name": props.clusterName || props.clusterIdentifier,
    };
  }, [props.clusterName, props.clusterIdentifier]);

  const entityScope:
    | {
        entityKeys: Array<string>;
        attributeKey: string;
        attributeValue: string;
      }
    | undefined = useMemo(() => {
    const projectId: string =
      ProjectUtil.getCurrentProjectId()?.toString() || "";
    if (!projectId) {
      return undefined;
    }

    return {
      entityKeys: [
        keyForKubernetesPod(projectId, {
          clusterName: props.clusterIdentifier,
          namespace: props.namespace,
          podName: props.podName,
        }),
      ],
      attributeKey: "resource.k8s.pod.name",
      attributeValue: props.podName,
    };
  }, [props.clusterIdentifier, props.namespace, props.podName]);

  return (
    <TracesViewer
      offersCreateMonitor={true}
      attributeFilters={attributeFilters}
      attributeFilterDisplayKeys={attributeFilterDisplayKeys}
      attributeFilterDisplayValues={attributeFilterDisplayValues}
      entityScope={entityScope}
      defaultSpanType={TraceSpanType.All}
    />
  );
};

export default KubernetesPodTracesTab;
