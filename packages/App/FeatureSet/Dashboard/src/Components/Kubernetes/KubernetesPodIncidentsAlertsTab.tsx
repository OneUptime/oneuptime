import React, { FunctionComponent, ReactElement, useMemo } from "react";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import ObjectID from "Common/Types/ObjectID";
import ProjectUtil from "Common/UI/Utils/Project";
import AlertsTable from "../Alert/AlertsTable";
import { CreateFromRecordKind } from "../CreateFromRecord/CreateFromRecord";
import IncidentsTable from "../Incident/IncidentsTable";

export interface ComponentProps {
  clusterId: ObjectID;
}

const KubernetesPodIncidentsAlertsTab: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const incidentQuery: Query<Incident> = useMemo(() => {
    return {
      projectId: ProjectUtil.getCurrentProjectId()!,
      kubernetesClusters: new Includes([props.clusterId]),
    };
  }, [props.clusterId]);

  const alertQuery: Query<Alert> = useMemo(() => {
    return {
      projectId: ProjectUtil.getCurrentProjectId()!,
      kubernetesClusters: new Includes([props.clusterId]),
    };
  }, [props.clusterId]);

  return (
    <div className="space-y-6">
      <IncidentsTable
        query={incidentQuery}
        createFrom={{
          kind: CreateFromRecordKind.KubernetesCluster,
          id: props.clusterId,
        }}
      />
      <AlertsTable
        query={alertQuery}
        createFrom={{
          kind: CreateFromRecordKind.KubernetesCluster,
          id: props.clusterId,
        }}
      />
    </div>
  );
};

export default KubernetesPodIncidentsAlertsTab;
