import RecommendationsSideMenuItem from "../../../Components/Recommendations/RecommendationsSideMenuItem";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  modelId: ObjectID;
}

/*
 * One pipeline's pages: its runs, the monitors recommended for them, its
 * circuit breaker (#6548), who owns it (#6551) and, folded under Advanced,
 * who changed it (Audit Logs).
 */
const PipelineViewSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const routeOf: (page: PageMap) => Route = (page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, {
      modelId: props.modelId,
    });
  };

  return (
    <SideMenu>
      <SideMenuSection title="Pipeline">
        <SideMenuItem
          link={{
            title: "Overview",
            to: routeOf(PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW),
          }}
          icon={IconProp.Info}
        />
        <RecommendationsSideMenuItem
          link={{
            title: "Recommendations",
            to: routeOf(
              PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_RECOMMENDATIONS,
            ),
          }}
          resourceType={MonitorRecommendationResourceType.DataPipeline}
          resourceId={props.modelId}
        />
        <SideMenuItem
          link={{
            title: "Circuit Breaker",
            to: routeOf(
              PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_CIRCUIT_BREAKER,
            ),
          }}
          icon={IconProp.ShieldCheck}
        />
        <SideMenuItem
          link={{
            title: "Owners",
            to: routeOf(PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_OWNERS),
          }}
          icon={IconProp.Team}
        />
      </SideMenuSection>

      <SideMenuSection title="Advanced">
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: routeOf(PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_AUDIT_LOGS),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
      </SideMenuSection>
    </SideMenu>
  );
};

export default PipelineViewSideMenu;
