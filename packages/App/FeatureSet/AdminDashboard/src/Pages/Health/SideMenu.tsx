import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import React, { ReactElement } from "react";

const HealthSideMenu: () => JSX.Element = (): ReactElement => {
  return (
    <SideMenu>
      <SideMenuSection title="Overview">
        <SideMenuItem
          link={{
            title: "Instance Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH] as Route,
            ),
          }}
          icon={IconProp.Activity}
        />
        <SideMenuItem
          link={{
            title: "Capacity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_CAPACITY] as Route,
            ),
          }}
          icon={IconProp.ChartPie}
        />
        <SideMenuItem
          link={{
            title: "Background Queues",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_QUEUES] as Route,
            ),
          }}
          icon={IconProp.QueueList}
        />
        <SideMenuItem
          link={{
            title: "Processes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_PROCESSES] as Route,
            ),
          }}
          icon={IconProp.CPUChip}
        />
        <SideMenuItem
          link={{
            title: "Versions",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_VERSIONS] as Route,
            ),
          }}
          icon={IconProp.Layers}
        />
        <SideMenuItem
          link={{
            title: "Instance Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_INSTANCE_LOGS] as Route,
            ),
          }}
          icon={IconProp.Logs}
        />
      </SideMenuSection>

      <SideMenuSection title="Datastores">
        <SideMenuItem
          link={{
            title: "PostgreSQL",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_POSTGRES] as Route,
            ),
          }}
          icon={IconProp.Database}
        />
        <SideMenuItem
          link={{
            title: "ClickHouse",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_CLICKHOUSE] as Route,
            ),
          }}
          icon={IconProp.Database}
        />
        <SideMenuItem
          link={{
            title: "Valkey",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_REDIS] as Route,
            ),
          }}
          icon={IconProp.Database}
        />
        <SideMenuItem
          link={{
            title: "Query Console",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_QUERY] as Route,
            ),
          }}
          icon={IconProp.Terminal}
        />
      </SideMenuSection>

      {/*
       * Overview and Datastores answer "is this instance healthy?", which is
       * what this menu is opened for. Diagnostics and Maintenance are for
       * digging deeper or for the odd upgrade and support request, so they
       * fold down to their titles until opened, and open by themselves on
       * their own pages.
       */}
      <SideMenuSection title="Diagnostics" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Diagnostic Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_LOGS] as Route,
            ),
          }}
          icon={IconProp.List}
        />
        <SideMenuItem
          link={{
            title: "Telemetry",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_TELEMETRY] as Route,
            ),
          }}
          icon={IconProp.ChartBar}
        />
        <SideMenuItem
          link={{
            title: "Global Probes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_PROBES] as Route,
            ),
          }}
          icon={IconProp.Signal}
        />
      </SideMenuSection>

      <SideMenuSection title="Maintenance" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Migrations",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_MIGRATIONS] as Route,
            ),
          }}
          icon={IconProp.Database}
        />
        <SideMenuItem
          link={{
            title: "Support Bundle",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_SUPPORT_BUNDLE] as Route,
            ),
          }}
          icon={IconProp.File}
        />
      </SideMenuSection>
    </SideMenu>
  );
};

export default HealthSideMenu;
