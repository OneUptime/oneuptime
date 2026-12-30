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
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import CountModelSideMenuItem from "Common/UI/Components/SideMenu/CountModelSideMenuItem";
import ProjectUtil from "Common/UI/Utils/Project";
import { useResourceSecurityEventsMenu } from "../../../Components/ResourceDataSecurity/UseResourceSecurityMenu";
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
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import RecommendationsSideMenuItem from "../../../Components/Recommendations/RecommendationsSideMenuItem";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { OpenStackServiceType } from "Common/Types/OpenStack/OpenStackResourceKind";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";
import { getOpenStackRegionIssueQuery } from "../Utils/OpenStackRegion";

// From the inventory summary. A kind it doesn't count shows no badge.
export interface ResourceCounts {
  services?: number | undefined;
  hypervisors?: number | undefined;
  instances?: number | undefined;
  networks?: number | undefined;
  routers?: number | undefined;
  floatingIps?: number | undefined;
  volumes?: number | undefined;
  projects?: number | undefined;
  bareMetalNodes?: number | undefined;
  stacks?: number | undefined;
  containerClusters?: number | undefined;
  shares?: number | undefined;
  loadBalancers?: number | undefined;
  databases?: number | undefined;
  objectContainers?: number | undefined;
  dnsZones?: number | undefined;
  /*
   * The services a cloud may not run that this one does, in the region being read. What decides
   * whether their entries are here at all: a cloud without one shows no trace of it.
   */
  optionalServices?: ReadonlyArray<OpenStackServiceType> | undefined;
}

export interface ComponentProps {
  modelId: ObjectID;
  resourceCounts?: ResourceCounts | undefined;
  // The region being read, so a badge says what its page will list.
  region?: string | null | undefined;
}

const OpenStackCloudSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const counts: ResourceCounts = props.resourceCounts || {};
  const runs: (service: OpenStackServiceType) => boolean = (
    service: OpenStackServiceType,
  ): boolean => {
    return Boolean(counts.optionalServices?.includes(service));
  };
  const runsHeat: boolean = runs(OpenStackServiceType.Orchestration);
  const runsMagnum: boolean = runs(OpenStackServiceType.ContainerInfra);
  const runsManila: boolean = runs(OpenStackServiceType.SharedFileSystems);
  const runsTrove: boolean = runs(OpenStackServiceType.Database);
  const runsSwift: boolean = runs(OpenStackServiceType.ObjectStore);
  const runsDesignate: boolean = runs(OpenStackServiceType.Dns);

  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  // Security Events inside the cloud (#9628).
  const showSecurityEvents: boolean = useResourceSecurityEventsMenu();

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

  return (
    <SideMenu>
      <SideMenuSection title="Basic">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />
        <SideMenuItem
          link={{
            title: "Topology",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_TOPOLOGY] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.FlowDiagram}
        />
        <SideMenuItem
          link={{
            title: "Capacity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_CAPACITY] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ChartBar}
        />
        <SideMenuItem
          link={{
            title: "Spend",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SPEND] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Wallet}
        />
      </SideMenuSection>

      {/*
       * Right after the first section, as on a Kubernetes cluster: what OneUptime AI
       * learned here (Insights), everything it did (Logs), and the OpenStack AI agent it
       * works through (with what AI may do).
       */}
      <SideMenuSection title="AI">
        <SideMenuItem
          link={{
            title: "Insights",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_AI_INSIGHTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.LightBulb}
        />
        <SideMenuItem
          link={{
            title: "Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_AI_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bolt}
        />
        <SideMenuItem
          link={{
            title: "AI agent",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_AI_AGENT] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Brain}
        />
      </SideMenuSection>

      <SideMenuSection title="Control Plane" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Services",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SERVICES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Activity}
          badge={counts.services}
        />
        <SideMenuItem
          link={{
            title: "What It Stands On",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Layers}
        />
      </SideMenuSection>

      <SideMenuSection title="Compute">
        <SideMenuItem
          link={{
            title: "Hypervisors",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISORS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ServerStack}
          badge={counts.hypervisors}
        />
        <SideMenuItem
          link={{
            title: "Instances",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_INSTANCES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Cube}
          badge={counts.instances}
        />
        <SideMenuItem
          link={{
            title: "Flavors",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_FLAVORS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Swatch}
        />
        <SideMenuItem
          link={{
            title: "Availability Zones",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONES
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.MapPin}
        />
        <SideMenuItem
          link={{
            title: "Aggregates",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.RectangleStack}
        />
        {runsTrove ? (
          <SideMenuItem
            link={{
              title: "Databases",
              to: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCES
                ] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Database}
            badge={counts.databases}
          />
        ) : (
          <></>
        )}
        {/*
         * Ironic's bare metal nodes, with the other machines the cloud runs
         * on. They had a Bare Metal section of their own, for this one entry
         * (#9216).
         */}
        {runs(OpenStackServiceType.BareMetal) ? (
          <SideMenuItem
            link={{
              title: "Bare Metal",
              to: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODES
                ] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Server}
            badge={counts.bareMetalNodes}
          />
        ) : (
          <></>
        )}
      </SideMenuSection>

      <SideMenuSection title="Network" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Networks",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_NETWORKS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Globe}
          badge={counts.networks}
        />
        <SideMenuItem
          link={{
            title: "Subnets",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SUBNETS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Switch}
        />
        <SideMenuItem
          link={{
            title: "Routers",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_ROUTERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Share}
          badge={counts.routers}
        />
        <SideMenuItem
          link={{
            title: "Floating IPs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IPS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Link}
          badge={counts.floatingIps}
        />
        <SideMenuItem
          link={{
            title: "Network Agents",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Signal}
        />
        {runs(OpenStackServiceType.LoadBalancer) ? (
          <SideMenuItem
            link={{
              title: "Load Balancers",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCERS] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Scale}
            badge={counts.loadBalancers}
          />
        ) : (
          <></>
        )}
        {runsDesignate ? (
          <SideMenuItem
            link={{
              title: "DNS Zones",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONES] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.TableCells}
            badge={counts.dnsZones}
          />
        ) : (
          <></>
        )}
      </SideMenuSection>

      <SideMenuSection title="Storage" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Volumes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_VOLUMES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Disc}
          badge={counts.volumes}
        />
        <SideMenuItem
          link={{
            title: "Storage Pools",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOLS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.StorageArray}
        />
        <SideMenuItem
          link={{
            title: "Snapshots and Backups",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SNAPSHOTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Archive}
        />
        <SideMenuItem
          link={{
            title: "Images",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_IMAGES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Image}
        />
        {runsManila ? (
          <SideMenuItem
            link={{
              title: "Shares",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SHARES] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.FolderOpen}
            badge={counts.shares}
          />
        ) : (
          <></>
        )}
        {runsSwift ? (
          <SideMenuItem
            link={{
              title: "Object Storage",
              to: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINERS
                ] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.InboxStack}
            badge={counts.objectContainers}
          />
        ) : (
          <></>
        )}
      </SideMenuSection>

      {runsHeat || runsMagnum ? (
        <SideMenuSection title="Orchestration" defaultCollapsed={true}>
          {runsHeat ? (
            <SideMenuItem
              link={{
                title: "Stacks",
                to: RouteUtil.populateRouteParams(
                  RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_STACKS] as Route,
                  { modelId: props.modelId },
                ),
              }}
              icon={IconProp.SquareStack}
              badge={counts.stacks}
            />
          ) : (
            <></>
          )}
          {runsMagnum ? (
            <SideMenuItem
              link={{
                title: "Kubernetes Clusters",
                to: RouteUtil.populateRouteParams(
                  RouteMap[
                    PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTERS
                  ] as Route,
                  { modelId: props.modelId },
                ),
              }}
              icon={IconProp.Kubernetes}
              badge={counts.containerClusters}
            />
          ) : (
            <></>
          )}
        </SideMenuSection>
      ) : (
        <></>
      )}

      <SideMenuSection title="Tenancy" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Projects",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_PROJECTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Folder}
          badge={counts.projects}
        />
        <SideMenuItem
          link={{
            title: "Domains",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_DOMAINS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.BuildingOffice}
        />
      </SideMenuSection>

      <SideMenuSection title="Telemetry" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Metrics",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_METRICS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Heartbeat}
        />
        <SideMenuItem
          link={{
            title: "Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Logs}
        />
        {/*
         * The security events about this cloud, beside the logs they are
         * often read from (#9628): read from its own logs, or naming it. Only
         * in a project that uses Security Events, for whoever may read them.
         */}
        {showSecurityEvents ? (
          <SideMenuItem
            link={{
              title: "Security Events",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SECURITY_EVENTS] as Route,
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
            title: "Traces",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_TRACES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Waterfall}
        />
        <SideMenuItem
          link={{
            title: "Checks",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_CHECKS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Beaker}
        />
        <RecommendationsSideMenuItem
          link={{
            title: "Recommendations",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_RECOMMENDATIONS] as Route,
              { modelId: props.modelId },
            ),
          }}
          resourceType={MonitorRecommendationResourceType.OpenStack}
          resourceId={props.modelId}
        />
      </SideMenuSection>

      <SideMenuSection title="Activity" defaultCollapsed={true}>
        <CountModelSideMenuItem<Incident>
          link={{
            title: "Incidents",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_INCIDENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Alert}
          badgeType={BadgeType.DANGER}
          modelType={Incident}
          countQuery={{
            projectId: projectId!,
            openStackClouds: new Includes([props.modelId]),
            ...(props.region
              ? { seriesLabels: getOpenStackRegionIssueQuery(props.region) }
              : {}),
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
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_ALERTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ExclaimationCircle}
          badgeType={BadgeType.DANGER}
          modelType={Alert}
          countQuery={{
            projectId: projectId!,
            openStackClouds: new Includes([props.modelId]),
            ...(props.region
              ? { seriesLabels: getOpenStackRegionIssueQuery(props.region) }
              : {}),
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
                PageMap.OPENSTACK_CLOUD_VIEW_SCHEDULED_MAINTENANCE
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Clock}
          badgeType={BadgeType.WARNING}
          modelType={ScheduledMaintenance}
          countQuery={{
            projectId: projectId!,
            openStackClouds: new Includes([props.modelId]),
            currentScheduledMaintenanceStateId: new Includes(
              activeScheduledMaintenanceStates.map(
                (state: ScheduledMaintenanceState) => {
                  return state.id!;
                },
              ),
            ),
          }}
        />
        <SideMenuItem
          link={{
            title: "Status Pages",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_STATUS_PAGES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.CheckCircle}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: OpenStackCloud,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        <SideMenuItem
          link={{
            title: "Owners",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_OWNERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Team}
        />
        <SideMenuItem
          link={{
            title: "Feed",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_FEED] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Newspaper}
        />
        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete Cloud",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.OPENSTACK_CLOUD_VIEW_DELETE] as Route,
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

export default OpenStackCloudSideMenu;
