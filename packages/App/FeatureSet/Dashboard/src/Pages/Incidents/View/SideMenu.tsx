import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import React, { FunctionComponent, ReactElement } from "react";
import IncidentModel from "Common/Models/DatabaseModels/Incident";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";

export interface ComponentProps {
  modelId: ObjectID;
}

const DashboardSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <SideMenu>
      <SideMenuSection title="Overview">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />

        <SideMenuItem
          link={{
            title: "State Timeline",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_STATE_TIMELINE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Timeline}
        />

        <SideMenuItem
          link={{
            title: "SLA",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_SLA] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Clock}
        />
      </SideMenuSection>

      <SideMenuSection title="Investigation">
        <SideMenuItem
          link={{
            title: "Description",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_DESCRIPTION] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Chat}
        />

        <SideMenuItem
          link={{
            title: "Root Cause",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_ROOT_CAUSE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Cube}
        />

        <SideMenuItem
          link={{
            title: "Remediation",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_REMEDIATION] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Wrench}
        />

        <SideMenuItem
          link={{
            title: "Runbooks",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_RUNBOOKS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.BookOpen}
        />

        <SideMenuItem
          link={{
            title: "Postmortem",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_POSTMORTEM] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.DocumentText}
        />

        <SideMenuItem
          link={{
            title: "Linked Alerts",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_ALERTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Link}
        />
      </SideMenuSection>

      <SideMenuSection title="Team">
        <SideMenuItem
          link={{
            title: "Roles",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_ROLES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.User}
        />

        <SideMenuItem
          link={{
            title: "On-Call Executions",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Call}
        />

        <SideMenuItem
          link={{
            title: "Owners",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_OWNERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Team}
        />
      </SideMenuSection>

      <SideMenuSection title="Notifications">
        <SideMenuItem
          link={{
            title: "Notification Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bell}
        />
        <SideMenuItem
          link={{
            title: "AI Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_AI_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bolt}
        />
      </SideMenuSection>

      <SideMenuSection title="Notes">
        <SideMenuItem
          link={{
            title: "Private Notes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_INTERNAL_NOTE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Lock}
        />
        <SideMenuItem
          link={{
            title: "Public Notes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_PUBLIC_NOTE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Public}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: IncidentModel,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        <SideMenuItem
          link={{
            title: "Custom Fields",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_CUSTOM_FIELDS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.TableCells}
        />

        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />

        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />

        <SideMenuItem
          link={{
            title: "Delete Incident",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_DELETE] as Route,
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

export default DashboardSideMenu;
