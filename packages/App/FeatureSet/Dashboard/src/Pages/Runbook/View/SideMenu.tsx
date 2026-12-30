import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";
import RunbookModel from "Common/Models/DatabaseModels/Runbook";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";

export interface ComponentProps {
  modelId: ObjectID;
}

/*
 * A runbook's own menu shows as little as it can: Basic holds what people
 * open a runbook for - its Overview, with Run Now, and its Steps - and every
 * other section is folded down to its title, as the maintainer asked:
 *
 *   "move executions to logs in the side menu, in the log section, which
 *   should be collapsed by default ... move triggers to the settings side
 *   menu, which should also be collapsed by default ... show as little stuff
 *   as possible to the user, so it reduces decision paralysis."
 *
 * The executions had a Logs section of their own, which held nothing else,
 * so they are folded in Advanced now (#9216). Settings and Advanced fold by
 * their titles (SECTION_TITLES_COLLAPSED_BY_DEFAULT in SideMenuSectionState.ts),
 * like every Settings and Advanced section in the product, and each opens by
 * itself on a page inside it, so the page someone is on is never folded
 * away. The Overview still leads to the runs in one click: Last Run opens
 * that run, and Total Runs the Executions list.
 */
const RunbookViewSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  /*
   * One run's page is one of the runs Executions lists, so Executions stays
   * the marked entry there (and the phone menu's button says Advanced /
   * Executions rather than nothing). Matching on the run's route only while
   * that page is open keeps Executions marked on its own page too.
   */
  const executionRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.RUNBOOK_VIEW_EXECUTION] as Route,
    { modelId: props.modelId },
  );
  const isOnExecutionPage: boolean = Navigation.isOnThisPage(executionRoute);

  return (
    <SideMenu>
      <SideMenuSection title="Basic">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />
        <SideMenuItem
          link={{
            title: "Steps",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_STEPS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.List}
        />
      </SideMenuSection>

      {/*
       * How the runbook runs, set up once and revisited rarely: its schedule
       * and webhook (Triggers), the values only its steps use (Variables),
       * and whether it may run at all (Settings). The Settings page sits in
       * the Settings section, as a resource's own Settings page does in the
       * other menus that have one (a database's, a RUM application's), so
       * nobody looks for it under Advanced.
       */}
      <SideMenuSection title="Settings">
        <SideMenuItem
          link={{
            title: "Triggers",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_TRIGGERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bolt}
        />
        <SideMenuItem
          link={{
            title: "Variables",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_VARIABLES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Variable}
        />
        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: RunbookModel,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        {/*
         * The runs: looked at when something needs checking, so folded away.
         * They had a Logs section of their own, for this one entry (#9216).
         */}
        <SideMenuItem
          link={{
            title: "Executions",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_EXECUTIONS] as Route,
              { modelId: props.modelId },
            ),
          }}
          activeRoute={isOnExecutionPage ? executionRoute : undefined}
          icon={IconProp.Play}
        />
        {/*
         * Who owns the runbook, with the other pages that change it. It was a
         * section of its own, under a heading of its own name (#9134).
         */}
        <SideMenuItem
          link={{
            title: "Owners",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_OWNERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Team}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete Runbook",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.RUNBOOK_VIEW_DELETE] as Route,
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

export default RunbookViewSideMenu;
