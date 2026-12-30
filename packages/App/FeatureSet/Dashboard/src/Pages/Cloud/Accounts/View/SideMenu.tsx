import PageMap from "../../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../../Utils/RouteMap";
import { getDeveloperSideMenuSection } from "../../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../../Components/DeveloperDocs/DeveloperDocsPages";
import CloudAccountRecommendationsMenuItem from "../../../../Components/Recommendations/CloudAccountRecommendationsMenuItem";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  modelId: ObjectID;
}

/*
 * A cloud account's pages: what it holds first (its Overview, its
 * Resources and how they fit together, the monitors recommended for them,
 * and what it costs), then what OneUptime AI did and may
 * do in it, what changed in it - in the cloud (Changes) and in OneUptime
 * (Feed: its Cloud AI agent, and who changed what AI may do) - its own
 * settings, its API pages, who changed it in OneUptime (Audit Logs) and,
 * last, deleting it.
 */
const CloudAccountSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <SideMenu>
      <SideMenuSection title="Basic">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />
        <SideMenuItem
          link={{
            title: "Resources",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_RESOURCES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.SquareStack}
        />
        <SideMenuItem
          link={{
            title: "Topology",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_TOPOLOGY] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.FlowDiagram}
        />
        {/*
         * The monitors OneUptime recommends for its resources, to add to
         * one or to every resource of a type at once. The badge counts what
         * is still to set up (CloudAccountRecommendationsMenuItem).
         */}
        <CloudAccountRecommendationsMenuItem
          link={{
            title: "Recommendations",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_RECOMMENDATIONS] as Route,
              { modelId: props.modelId },
            ),
          }}
          accountId={props.modelId}
        />
        {/*
         * What it costs from its cloud's own billing, and the ways its
         * cloud's recommender says it could spend less.
         */}
        <SideMenuItem
          link={{
            title: "Costs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_COSTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Billing}
        />
        {/*
         * Its required tags, how much of its spend and resources carry
         * them, and its resources that lack one (#11012).
         */}
        <SideMenuItem
          link={{
            title: "Tags",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_TAGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Hashtag}
        />
      </SideMenuSection>

      {/*
       * Everything OneUptime AI did in the account, and what it may do there
       * (its Cloud AI agent) - in the order every other resource's AI
       * section lists them: what AI did first, its agent last.
       */}
      <SideMenuSection title="AI">
        <SideMenuItem
          link={{
            title: "Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_AI_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bolt}
        />
        <SideMenuItem
          link={{
            title: "AI agent",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Brain}
        />
      </SideMenuSection>

      <SideMenuSection title="Activity">
        <SideMenuItem
          link={{
            title: "Changes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_CHANGES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Activity}
        />
        <SideMenuItem
          link={{
            title: "Feed",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_FEED] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Newspaper}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: CloudAccount,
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
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete Account",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_DELETE] as Route,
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

export default CloudAccountSideMenu;
