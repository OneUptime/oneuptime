import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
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

// One table's pages: what it holds, how it changes and who uses it, its settings, and Delete.
const TableViewSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const routeOf: (page: PageMap) => Route = (page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, {
      modelId: props.modelId,
    });
  };

  return (
    <SideMenu>
      <SideMenuSection title="Table (database object)">
        <SideMenuItem
          link={{
            title: "Overview",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW),
          }}
          icon={IconProp.Info}
        />
        <SideMenuItem
          link={{
            title: "Columns",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_COLUMNS),
          }}
          icon={IconProp.ViewColumns}
        />
        <SideMenuItem
          link={{
            title: "Metrics",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_METRICS),
          }}
          icon={IconProp.Heartbeat}
        />
        <SideMenuItem
          link={{
            title: "Timeline",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_TIMELINE),
          }}
          icon={IconProp.Clock}
        />
        <SideMenuItem
          link={{
            title: "Checks",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_CHECKS),
          }}
          icon={IconProp.CheckCircle}
        />
        <SideMenuItem
          link={{
            title: "Lineage",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_LINEAGE),
          }}
          icon={IconProp.FlowDiagram}
        />
        <SideMenuItem
          link={{
            title: "Owners",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_OWNERS),
          }}
          icon={IconProp.Team}
        />
        <SideMenuItem
          link={{
            title: "Services",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SERVICES),
          }}
          icon={IconProp.SquareStack}
        />
      </SideMenuSection>

      <SideMenuSection title="Advanced">
        {/*
         * Settings sits with the other pages that change the record. It
         * was the only entry of a Settings section, under a heading of
         * its own name (#9134).
         */}
        <SideMenuItem
          link={{
            title: "Settings",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SETTINGS),
          }}
          icon={IconProp.Settings}
        />
        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_AUDIT_LOGS),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        <SideMenuItem
          link={{
            title: "Delete Table",
            to: routeOf(PageMap.DATA_OBSERVABILITY_TABLE_VIEW_DELETE),
          }}
          icon={IconProp.Trash}
          className="danger-on-hover"
        />
      </SideMenuSection>
    </SideMenu>
  );
};

export default TableViewSideMenu;
