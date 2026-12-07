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
            title: "History",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_HISTORY] as Route,
            ),
          }}
          icon={IconProp.Timeline}
        />
        <SideMenuItem
          link={{
            title: "Capacity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_CAPACITY] as Route,
            ),
          }}
          icon={IconProp.Gauge}
        />
        <SideMenuItem
          link={{
            title: "Background Queues",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_QUEUES] as Route,
            ),
          }}
          icon={IconProp.InboxStack}
        />
        {/*
         * The log lines of this instance and its datastores, on every
         * edition (#12830): the one entry with the logs icon, where an
         * admin asking why something fails looks first.
         */}
        <SideMenuItem
          link={{
            title: "Diagnostic Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_LOGS] as Route,
            ),
          }}
          icon={IconProp.Logs}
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
            title: "Scheduled Jobs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_SCHEDULED_JOBS] as Route,
            ),
          }}
          icon={IconProp.Clock}
        />
        {/*
         * What OneUptime Health notified and pruned: a record of events,
         * not log lines, so not the logs icon (#12830).
         */}
        <SideMenuItem
          link={{
            title: "Delivery",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_DELIVERY] as Route,
            ),
          }}
          icon={IconProp.Notification}
        />
        <SideMenuItem
          link={{
            title: "Health log",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_INSTANCE_LOGS] as Route,
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />
        {/*
         * Five kinds of finding on What needs attention send the admin here,
         * so it is not folded away under Diagnostics (#12795).
         */}
        <SideMenuItem
          link={{
            title: "Global Probes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_PROBES] as Route,
            ),
          }}
          icon={IconProp.Signal}
        />
        {/* Every global probe and global Runner on one page (#12966). */}
        <SideMenuItem
          link={{
            title: "Fleet",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_FLEET] as Route,
            ),
          }}
          icon={IconProp.ServerStack}
        />
        {/*
         * Whether the network around OneUptime is right: your address, the
         * visitors' addresses, custom domains and outbound (#12982).
         */}
        <SideMenuItem
          link={{
            title: "Network & domains",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_NETWORK] as Route,
            ),
          }}
          icon={IconProp.Globe}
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
          icon={IconProp.ChartBarSquare}
        />
        <SideMenuItem
          link={{
            title: "Valkey",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_REDIS] as Route,
            ),
          }}
          icon={IconProp.Bolt}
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
            title: "Telemetry",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_TELEMETRY] as Route,
            ),
          }}
          icon={IconProp.ChartBar}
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
          icon={IconProp.WrenchScrewdriver}
        />
        <SideMenuItem
          link={{
            title: "Support Bundle",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.HEALTH_SUPPORT_BUNDLE] as Route,
            ),
          }}
          icon={IconProp.Archive}
        />
      </SideMenuSection>
    </SideMenu>
  );
};

export default HealthSideMenu;
