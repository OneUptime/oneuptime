import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import IncidentStateUtil from "../../../Utils/IncidentState";
import AlertStateUtil from "../../../Utils/AlertState";
import ScheduledMaintenanceStateUtil from "../../../Utils/ScheduledMaintenanceState";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import RecommendationsSideMenuItem from "../../../Components/Recommendations/RecommendationsSideMenuItem";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import CountModelSideMenuItem from "Common/UI/Components/SideMenu/CountModelSideMenuItem";
import ProjectUtil from "Common/UI/Utils/Project";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";
import {
  ResourceDataSecurityMenu,
  useResourceDataSecurityMenu,
  useResourceSecurityEventsMenu,
} from "../../../Components/ResourceDataSecurity/UseResourceSecurityMenu";
import { DataStoreResourceKind } from "Common/Types/DataSecurity/DataStoreResource";

export interface ResourceCounts {
  namespaces?: number | undefined;
  pods?: number | undefined;
  deployments?: number | undefined;
  statefulSets?: number | undefined;
  daemonSets?: number | undefined;
  jobs?: number | undefined;
  cronJobs?: number | undefined;
  nodes?: number | undefined;
  containers?: number | undefined;
  pvcs?: number | undefined;
  pvs?: number | undefined;
  hpas?: number | undefined;
  vpas?: number | undefined;
  deploymentConfigs?: number | undefined;
  routes?: number | undefined;
  services?: number | undefined;
}

export interface ComponentProps {
  modelId: ObjectID;
  resourceCounts?: ResourceCounts | undefined;
}

const KubernetesClusterSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const counts: ResourceCounts = props.resourceCounts || {};

  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  // Security Events and Data Security inside the cluster (#9547, #9555).
  const showSecurityEvents: boolean = useResourceSecurityEventsMenu();
  const dataSecurityMenu: ResourceDataSecurityMenu | null =
    useResourceDataSecurityMenu({
      kind: DataStoreResourceKind.KubernetesCluster,
      modelId: props.modelId,
    });

  const [unresolvedIncidentStates, setUnresolvedIncidentStates] = useState<
    Array<IncidentState>
  >([]);
  const [unresolvedAlertStates, setUnresolvedAlertStates] = useState<
    Array<AlertState>
  >([]);
  const [
    activeScheduledMaintenanceStates,
    setActiveScheduledMaintenanceStates,
  ] = useState<Array<ScheduledMaintenanceState>>([]);

  const fetchIncidentStates: PromiseVoidFunction = async (): Promise<void> => {
    try {
      if (projectId) {
        const states: Array<IncidentState> =
          await IncidentStateUtil.getUnresolvedIncidentStates(projectId);
        setUnresolvedIncidentStates(states);
      }
    } catch {
      // ignore — badge simply won't show a count
    }
  };

  const fetchAlertStates: PromiseVoidFunction = async (): Promise<void> => {
    try {
      if (projectId) {
        const states: Array<AlertState> =
          await AlertStateUtil.getUnresolvedAlertStates(projectId);
        setUnresolvedAlertStates(states);
      }
    } catch {
      // ignore — badge simply won't show a count
    }
  };

  const fetchScheduledMaintenanceStates: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        if (projectId) {
          const states: Array<ScheduledMaintenanceState> =
            await ScheduledMaintenanceStateUtil.getActiveScheduledMaintenanceStates(
              projectId,
            );
          setActiveScheduledMaintenanceStates(states);
        }
      } catch {
        // ignore — badge simply won't show a count
      }
    };

  useEffect(() => {
    fetchIncidentStates().catch(() => {
      // do nothing
    });
    fetchAlertStates().catch(() => {
      // do nothing
    });
    fetchScheduledMaintenanceStates().catch(() => {
      // do nothing
    });
  }, []);

  /*
   * A namespace's, pod's, node's or autoscaler's own page is one of the rows
   * its list shows, so the list's entry stays lit there, and the phone's
   * menu button names it ("Workloads / Pods"): the shared menu works that
   * out for every list below (Common's SideMenuRowPage).
   */
  return (
    <SideMenu>
      <SideMenuSection title="Basic">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />
        <SideMenuItem
          link={{
            title: "Topology",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_TOPOLOGY] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.FlowDiagram}
        />
        {/*
         * The cluster's resource charts. Named "Resource Usage" (not
         * "Insights", and not the LightBulb) so the AI section below owns
         * both the word and the icon.
         */}
        <SideMenuItem
          link={{
            title: "Resource Usage",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_INSIGHTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ChartBar}
        />
        <RecommendationsSideMenuItem
          link={{
            title: "Recommendations",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.KUBERNETES_CLUSTER_VIEW_RECOMMENDATIONS
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          resourceType={MonitorRecommendationResourceType.Kubernetes}
          resourceId={props.modelId}
        />
        <SideMenuItem
          link={{
            title: "Costs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_COSTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Billing}
        />
        <SideMenuItem
          link={{
            title: "Documentation",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Book}
        />
      </SideMenuSection>

      {/*
       * Right after Basic, so it is not buried under forty resource links:
       * what OneUptime AI learned here (Insights), everything it did (Logs),
       * and the in-cluster agent it works through (with what it may do).
       * Folded down to its title until opened, like the AI section of every
       * menu (see SideMenuSectionState.ts), and open by itself on its pages.
       */}
      <SideMenuSection title="AI">
        <SideMenuItem
          link={{
            title: "Insights",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_AI_INSIGHTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.LightBulb}
        />
        <SideMenuItem
          link={{
            title: "Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_AI_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bolt}
        />
        <SideMenuItem
          link={{
            title: "Agent",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Brain}
        />
      </SideMenuSection>

      {/*
       * Telemetry, Networking, Infrastructure and Activity start folded so
       * the cluster menu opens on Basic and Workloads rather than 29+ items
       * at once. Each opens with one click, and automatically when visiting
       * any of its pages (including Events beside Logs).
       */}
      <SideMenuSection title="Telemetry" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Metrics",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_METRICS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Heartbeat}
        />
        <SideMenuItem
          link={{
            title: "Traces",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_TRACES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Waterfall}
        />
        <SideMenuItem
          link={{
            title: "Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Logs}
        />
        {/*
         * Beside Logs, open by default: a cluster's events - its OOM kills,
         * crash loops, failed mounts, autoscalers that cannot read their
         * metrics - are where most digs into a cluster start, not a place
         * to fold away (issue #5179). The page opens on the warnings.
         */}
        <SideMenuItem
          link={{
            title: "Events",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Activity}
        />
        {/*
         * What the cluster's audit log, and any other source, says about
         * it (#9547): only in a project that uses Security Events, for
         * whoever may read them, as a network device's menu has it.
         */}
        {showSecurityEvents ? (
          <SideMenuItem
            link={{
              title: "Security Events",
              to: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.KUBERNETES_CLUSTER_VIEW_SECURITY_EVENTS
                ] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.ShieldCheck}
          />
        ) : (
          <></>
        )}
        <SideMenuItem
          link={{
            title: "Profiles",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_PROFILES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Fire}
        />
      </SideMenuSection>

      <SideMenuSection title="Workloads">
        <SideMenuItem
          link={{
            title: "Namespaces",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Folder}
          badge={counts.namespaces}
        />
        <SideMenuItem
          link={{
            title: "Pods",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_PODS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Circle}
          badge={counts.pods}
        />
        <SideMenuItem
          link={{
            title: "Deployments",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Layers}
          badge={counts.deployments}
        />
        {/*
         * OpenShift's own workload: only on a cluster that has some, so no
         * other cluster's menu grows by a row it can never use.
         */}
        {counts.deploymentConfigs ? (
          <SideMenuItem
            link={{
              title: "DeploymentConfigs",
              to: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIGS
                ] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.SquareStack}
            badge={counts.deploymentConfigs}
          />
        ) : (
          <></>
        )}
        <SideMenuItem
          link={{
            title: "StatefulSets",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSETS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Database}
          badge={counts.statefulSets}
        />
        <SideMenuItem
          link={{
            title: "DaemonSets",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSETS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Squares}
          badge={counts.daemonSets}
        />
        <SideMenuItem
          link={{
            title: "Jobs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_JOBS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Play}
          badge={counts.jobs}
        />
        <SideMenuItem
          link={{
            title: "CronJobs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOBS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Calendar}
          badge={counts.cronJobs}
        />
        <SideMenuItem
          link={{
            title: "Containers",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Cube}
          badge={counts.containers}
        />
      </SideMenuSection>

      {/*
       * How traffic reaches the cluster, on a cluster whose agent reports
       * it: today the openshift preset's Routes and their Services.
       */}
      {counts.routes || counts.services ? (
        <SideMenuSection title="Networking" defaultCollapsed={true}>
          <SideMenuItem
            link={{
              title: "Routes",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_ROUTES] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Globe}
            badge={counts.routes}
          />
          <SideMenuItem
            link={{
              title: "Services",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_SERVICES] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Link}
            badge={counts.services}
          />
        </SideMenuSection>
      ) : (
        <></>
      )}

      <SideMenuSection title="Infrastructure" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Nodes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_NODES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Server}
          badge={counts.nodes}
        />
        <SideMenuItem
          link={{
            title: "PVCs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_PVCS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.DocumentCheck}
          badge={counts.pvcs}
        />
        <SideMenuItem
          link={{
            title: "PVs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_PVS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Disc}
          badge={counts.pvs}
        />
      </SideMenuSection>

      {/*
       * Autoscalers, and the cluster's control plane and service mesh, are
       * where a deeper dig goes, not where a visit starts: the workloads,
       * nodes and telemetry above are. So these two fold down to their
       * titles, which keeps the longest menu in the product to what most
       * visits need. Each opens with one click, and by itself on its own
       * pages. (The cluster's events sit under Telemetry, beside Logs.)
       */}
      <SideMenuSection title="Scaling" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "HPAs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_HPAS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.AdjustmentHorizontal}
          badge={counts.hpas}
        />
        <SideMenuItem
          link={{
            title: "VPAs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_VPAS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.AdjustmentVertical}
          badge={counts.vpas}
        />
      </SideMenuSection>

      <SideMenuSection title="Observability" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Control Plane",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.CPUChip}
        />
        <SideMenuItem
          link={{
            title: "Service Mesh",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_MESH] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Share}
        />
      </SideMenuSection>

      <SideMenuSection title="Activity" defaultCollapsed={true}>
        <CountModelSideMenuItem<Incident>
          link={{
            title: "Incidents",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_INCIDENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Alert}
          badgeType={BadgeType.DANGER}
          modelType={Incident}
          countQuery={{
            projectId: projectId!,
            kubernetesClusters: new Includes([props.modelId]),
            currentIncidentStateId: new Includes(
              unresolvedIncidentStates.map((state: IncidentState) => {
                return state.id!;
              }),
            ),
          }}
        />
        <CountModelSideMenuItem<Alert>
          link={{
            title: "Alerts",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_ALERTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ExclaimationCircle}
          badgeType={BadgeType.DANGER}
          modelType={Alert}
          countQuery={{
            projectId: projectId!,
            kubernetesClusters: new Includes([props.modelId]),
            currentAlertStateId: new Includes(
              unresolvedAlertStates.map((state: AlertState) => {
                return state.id!;
              }),
            ),
          }}
        />
        <CountModelSideMenuItem<ScheduledMaintenance>
          link={{
            title: "Scheduled Maintenance",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.KUBERNETES_CLUSTER_VIEW_SCHEDULED_MAINTENANCE
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Clock}
          badgeType={BadgeType.WARNING}
          modelType={ScheduledMaintenance}
          countQuery={{
            projectId: projectId!,
            kubernetesClusters: new Includes([props.modelId]),
            currentScheduledMaintenanceStateId: new Includes(
              activeScheduledMaintenanceStates.map(
                (state: ScheduledMaintenanceState) => {
                  return state.id!;
                },
              ),
            ),
          }}
        />
      </SideMenuSection>

      {/*
       * How the cluster itself stands against the Pod Security Standards
       * and the CIS Kubernetes Benchmark (#9627) - for a cluster whose agent
       * reports the pods it runs, as there is nothing to score before - and,
       * for a cluster with a data store in a project that uses Data
       * Security, what it says about the databases running on it (#9547)
       * and how they stand against each framework (#9555). Folded by its
       * title, and open by itself on its own pages.
       */}
      {dataSecurityMenu || counts.pods ? (
        <SideMenuSection title="Security">
          {dataSecurityMenu ? (
            <SideMenuItem
              link={{
                title: "Data Security",
                to: dataSecurityMenu.dataSecurityRoute,
              }}
              icon={IconProp.Fingerprint}
            />
          ) : (
            <></>
          )}
          <SideMenuItem
            link={{
              title: "Compliance",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_COMPLIANCE] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.ClipboardDocumentCheck}
          />
        </SideMenuSection>
      ) : (
        <></>
      )}

      {getDeveloperSideMenuSection({
        modelType: KubernetesCluster,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        <SideMenuItem
          link={{
            title: "Owners",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_OWNERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Team}
        />
        <SideMenuItem
          link={{
            title: "Feed",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_FEED] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Newspaper}
        />
        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete Cluster",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTER_VIEW_DELETE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Trash}
          className="danger-on-hover"
        />
      </SideMenuSection>
    </SideMenu>
  );
};

export default KubernetesClusterSideMenu;
