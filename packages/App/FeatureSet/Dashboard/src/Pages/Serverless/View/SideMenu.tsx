import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import React, { FunctionComponent, ReactElement } from "react";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";
import RecommendationsSideMenuItem from "../../../Components/Recommendations/RecommendationsSideMenuItem";
import { useResourceSecurityEventsMenu } from "../../../Components/ResourceDataSecurity/UseResourceSecurityMenu";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";

export interface ComponentProps {
  modelId: ObjectID;
}

const ServerlessFunctionViewSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  // Security Events inside the function (#9780).
  const showSecurityEvents: boolean = useResourceSecurityEventsMenu();

  return (
    <SideMenu>
      <SideMenuSection title="Basic">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />
        <RecommendationsSideMenuItem
          link={{
            title: "Recommendations",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.SERVERLESS_FUNCTION_VIEW_RECOMMENDATIONS
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          resourceType={MonitorRecommendationResourceType.ServerlessFunction}
          resourceId={props.modelId}
        />
        <SideMenuItem
          link={{
            title: "Documentation",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_DOCUMENTATION] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Book}
        />
      </SideMenuSection>

      <SideMenuSection title="Observability">
        <SideMenuItem
          link={{
            title: "Metrics",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_METRICS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Heartbeat}
        />
        <SideMenuItem
          link={{
            title: "Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Logs}
        />
        {/*
         * The security events about this function, beside the logs they
         * are often read from (#9780): read from its own logs and traces, or
         * naming it. Only in a project that uses Security Events, for
         * whoever may read them.
         */}
        {showSecurityEvents ? (
          <SideMenuItem
            link={{
              title: "Security Events",
              to: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.SERVERLESS_FUNCTION_VIEW_SECURITY_EVENTS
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
            title: "Traces",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_TRACES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Waterfall}
        />
        <SideMenuItem
          link={{
            title: "Instances",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_INSTANCES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Cube}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: ServerlessFunction,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        {/*
         * Settings sits with the other pages that change the record. It
         * was the only entry of a Settings section, under a heading of
         * its own name (#9134).
         */}
        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete Function",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_DELETE] as Route,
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

export default ServerlessFunctionViewSideMenu;
