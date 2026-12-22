import React, { FunctionComponent, ReactElement, useMemo } from "react";
import ExceptionsViewer from "../Exceptions/ExceptionsViewer";
import ProjectUtil from "Common/UI/Utils/Project";
import { keyForKubernetesPod } from "Common/Utils/Telemetry/EntityKey";
import { LockedEntityKeyDisplayMap } from "../../Utils/LockedEntityKeyChips";

export interface ComponentProps {
  clusterIdentifier: string;
  podName: string;
  namespace?: string | undefined;
}

const KubernetesPodExceptionsTab: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const podScope: {
    entityKeysFilter: Array<string>;
    entityKeyDisplays: LockedEntityKeyDisplayMap;
  } = useMemo(() => {
    const projectId: string =
      ProjectUtil.getCurrentProjectId()?.toString() || "";
    if (!projectId) {
      return {
        entityKeysFilter: [],
        entityKeyDisplays: {},
      };
    }

    const podEntityKey: string = keyForKubernetesPod(projectId, {
      clusterName: props.clusterIdentifier,
      namespace: props.namespace,
      podName: props.podName,
    });

    return {
      entityKeysFilter: [podEntityKey],
      entityKeyDisplays: {
        [podEntityKey]: {
          displayKey: "Kubernetes Pod",
          displayValue: props.namespace
            ? `${props.namespace}/${props.podName}`
            : props.podName,
          searchAttributes: {
            "k8s.cluster.name": props.clusterIdentifier,
            ...(props.namespace
              ? { "k8s.namespace.name": props.namespace }
              : {}),
            "k8s.pod.name": props.podName,
          },
        },
      },
    };
  }, [props.clusterIdentifier, props.namespace, props.podName]);

  return (
    <ExceptionsViewer
      entityKeysFilter={podScope.entityKeysFilter}
      entityKeyDisplays={podScope.entityKeyDisplays}
      defaultClassScope="all"
    />
  );
};

export default KubernetesPodExceptionsTab;
