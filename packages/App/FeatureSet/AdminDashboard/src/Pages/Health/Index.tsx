import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import EnterprisePluginPage, {
  isEnterprisePluginShown,
} from "../../Enterprise/EnterprisePluginPage";
import { EnterprisePluginComponent } from "../../Enterprise/EnterprisePlugins";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import HealthTiles from "../../Components/HealthTiles/HealthTiles";
import { EnterpriseHealthNote } from "./EnterpriseHealthUpgrade";
import HealthPage from "./HealthPage";
import {
  InstallationHealthFindingsContext,
  InstallationHealthFindingsState,
} from "../../Utils/InstallationHealthFindings";
import InstallationHealthSummary, {
  InstallationHealthDoctorLine,
} from "./InstallationHealthSummary";
import MonitorOneUptimeLine from "./MonitorOneUptimeLine";
import Route from "Common/Types/API/Route";
import { InstallationHealthComponent } from "Common/Types/InstallationHealth/InstallationHealthComponents";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * The OneUptime Health landing page: whether OneUptime is OK, and if it is
 * not, what is wrong and how to fix it (#13556).
 *
 * It opens with what needs attention on this server, in every edition
 * (InstallationHealthSummary, the same findings as `npm run doctor`, and
 * whether live updates reach this browser, #12776), whose first line is the
 * verdict. What it found is handed to what is under it
 * (InstallationHealthFindingsContext, #12795), so the page says one thing:
 * a tile for each part of OneUptime, coloured by the findings about it
 * (HealthTiles, #13561), on every edition. The Enterprise Edition's live
 * overview (the enterprise plugin) draws the same tiles with its figures.
 *
 * Nothing else (#13558). Each card that went deeper lives on the page it is
 * about, and a finding's title opens that page: the network check and the
 * visitor addresses on Network & domains, ClickHouse capacity on ClickHouse,
 * the background jobs that failed on Background Queues, downtime and lost
 * telemetry on History. At the foot, two quiet lines: where to watch
 * OneUptime from outside it, and on the Community Edition what the
 * Enterprise Edition adds - the page is useful on both, so it is never an
 * upsell.
 */
const Health: FunctionComponent = (): ReactElement => {
  const [findings, setFindings] = useState<InstallationHealthFindingsState>({
    kind: "loading",
  });
  const healthOverview: EnterprisePluginComponent | undefined =
    getAdminDashboardPlugins().HealthOverview;
  /*
   * Where the Valkey page draws only the Enterprise Edition's offer, its
   * tile is no link: a tile is the way to what there is to see (#12785).
   */
  const unlinked: Array<InstallationHealthComponent> = isEnterprisePluginShown({
    plugin: getAdminDashboardPlugins().HealthRedis,
  })
    ? []
    : [InstallationHealthComponent.Valkey];
  const tiles: ReactElement = <HealthTiles unlinked={unlinked} />;

  return (
    <HealthPage
      title="Overview"
      currentRoute={RouteMap[PageMap.HEALTH] as Route}
    >
      <InstallationHealthFindingsContext.Provider value={findings}>
        <InstallationHealthSummary
          checkLiveUpdates={true}
          onFindings={setFindings}
        />
        <EnterprisePluginPage
          plugin={healthOverview}
          // The same tiles while the Enterprise overview downloads.
          loadingElement={tiles}
          renderUpsell={(): ReactElement => {
            /*
             * The tiles, without the Enterprise Edition's figures: what it
             * adds is said at the end of the page instead, quietly.
             */
            return tiles;
          }}
        />
        <footer
          className="mt-8 space-y-2 border-t border-gray-200 pt-4"
          data-testid="health-landing-footer"
        >
          <InstallationHealthDoctorLine />
          <MonitorOneUptimeLine />
          {isEnterprisePluginShown({ plugin: healthOverview }) ? (
            <></>
          ) : (
            <EnterpriseHealthNote />
          )}
        </footer>
      </InstallationHealthFindingsContext.Provider>
    </HealthPage>
  );
};

export default Health;
