import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import AlertStateUtil from "../../../Utils/AlertState";
import IncidentStateUtil from "../../../Utils/IncidentState";
import {
  getSloOpenAlertCountQuery,
  getSloOpenIncidentCountQuery,
} from "../Utils/SloOpenActivityCountQuery";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import CountModelSideMenuItem from "Common/UI/Components/SideMenu/CountModelSideMenuItem";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import SliType from "Common/Types/ServiceLevelObjective/SliType";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";

export interface ComponentProps {
  modelId: ObjectID;
  /*
   * What the SLO measures, once the layout has read it. Monitors and Monitor
   * Rules only apply to Monitor Uptime SLOs and are shown once sliType is
   * known to be MonitorUptime — never flashed while sliType is loading for
   * Request or Metric SLOs (#11676).
   */
  sliType?: SliType | null | undefined;
}

const SloViewSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const showMonitorPages: boolean = props.sliType === SliType.MonitorUptime;

  /*
   * The Alerts and Incidents badges count what is still OPEN, which takes the
   * project's unresolved state ids. They stay null until those arrive (or for
   * good, if they cannot be loaded), and the count queries stay undefined
   * meanwhile, so no badge flashes a number that is about to change.
   */
  const [unresolvedIncidentStateIds, setUnresolvedIncidentStateIds] =
    useState<Array<ObjectID> | null>(null);
  const [unresolvedAlertStateIds, setUnresolvedAlertStateIds] =
    useState<Array<ObjectID> | null>(null);

  const fetchUnresolvedIncidentStateIds: PromiseVoidFunction =
    async (): Promise<void> => {
      if (!projectId) {
        return;
      }

      const states: Array<IncidentState> =
        await IncidentStateUtil.getUnresolvedIncidentStates(projectId);
      const stateIds: Array<ObjectID> = [];

      for (const state of states) {
        if (state.id) {
          stateIds.push(state.id);
        }
      }

      setUnresolvedIncidentStateIds(stateIds);
    };

  const fetchUnresolvedAlertStateIds: PromiseVoidFunction =
    async (): Promise<void> => {
      if (!projectId) {
        return;
      }

      const states: Array<AlertState> =
        await AlertStateUtil.getUnresolvedAlertStates(projectId);
      const stateIds: Array<ObjectID> = [];

      for (const state of states) {
        if (state.id) {
          stateIds.push(state.id);
        }
      }

      setUnresolvedAlertStateIds(stateIds);
    };

  useEffect(() => {
    /*
     * Both lists come from ModelListCache, which the header has usually
     * warmed already. A failure only costs the badge - the items still link
     * to their tabs.
     */
    fetchUnresolvedIncidentStateIds().catch(() => {
      // ignore — the badge simply stays hidden
    });
    fetchUnresolvedAlertStateIds().catch(() => {
      // ignore — the badge simply stays hidden
    });
  }, []);

  return (
    <SideMenu>
      <SideMenuSection title="Overview">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />
        {/*
         * The monitors the SLO measures, next to its overview. They had a
         * Configuration section of their own, for this one entry (#9216). An
         * SLO that measures requests has no monitors.
         */}
        {showMonitorPages ? (
          <SideMenuItem
            link={{
              title: "Monitors",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.SLO_VIEW_MONITORS] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.AltGlobe}
          />
        ) : (
          <></>
        )}
        <SideMenuItem
          link={{
            title: "Metrics",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_METRICS] as Route,
              { modelId: props.modelId },
            ),
          }}
          activeRoutes={[
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_CHARTS] as Route,
              { modelId: props.modelId },
            ),
          ]}
          icon={IconProp.Heartbeat}
        />
        {/*
         * How the SLO did each calendar month, for the review or the report
         * someone is asked for: read as often as Metrics, so it sits beside it.
         */}
        <SideMenuItem
          link={{
            title: "Monthly Report",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_MONTHLY_REPORT] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Calendar}
        />
      </SideMenuSection>

      <SideMenuSection title="Activity">
        <CountModelSideMenuItem<Incident>
          link={{
            title: "Incidents",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_INCIDENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Alert}
          badgeType={BadgeType.DANGER}
          modelType={Incident}
          countQuery={getSloOpenIncidentCountQuery({
            projectId: projectId,
            sloId: props.modelId,
            unresolvedStateIds: unresolvedIncidentStateIds,
          })}
        />
        <CountModelSideMenuItem<Alert>
          link={{
            title: "Alerts",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_ALERTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ExclaimationCircle}
          badgeType={BadgeType.DANGER}
          modelType={Alert}
          countQuery={getSloOpenAlertCountQuery({
            projectId: projectId,
            sloId: props.modelId,
            unresolvedStateIds: unresolvedAlertStateIds,
          })}
        />
        <SideMenuItem
          link={{
            title: "Feed",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_FEED] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Newspaper}
        />
      </SideMenuSection>

      {/*
       * What runs on the SLO, under Rules (Monitor Rules attach every
       * monitor that matches; Burn Rate Rules raise alerts and declare
       * incidents when the budget burns too fast; the Error Budget Policy
       * says what the team does as the budget runs down), as a status page
       * keeps its Monitor Rules beside its resources. They are set up rather
       * than visited, so like Management they fold down to their title until
       * opened, and open by themselves on their own pages
       * (SideMenuSectionState.ts).
       */}
      <SideMenuSection title="Rules">
        {showMonitorPages ? (
          <SideMenuItem
            link={{
              title: "Monitor Rules",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.SLO_VIEW_MONITOR_RULES] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Filter}
          />
        ) : (
          <></>
        )}
        <SideMenuItem
          link={{
            title: "Burn Rate Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_BURN_RATE_RULES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Fire}
        />
        <SideMenuItem
          link={{
            title: "Error Budget Policy",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_ERROR_BUDGET_POLICY] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Scale}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: ServiceLevelObjective,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        <SideMenuItem
          link={{
            title: "Owners",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_OWNERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Team}
        />
        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete SLO",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SLO_VIEW_DELETE] as Route,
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

export default SloViewSideMenu;
