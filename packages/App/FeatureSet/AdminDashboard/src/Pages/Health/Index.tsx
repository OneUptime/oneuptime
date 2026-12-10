import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import EnterprisePluginPage, {
  isEnterprisePluginShown,
} from "../../Enterprise/EnterprisePluginPage";
import { EnterprisePluginComponent } from "../../Enterprise/EnterprisePlugins";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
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
 * the Enterprise Edition's live overview (the enterprise plugin) colours its
 * tiles by it.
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
          renderUpsell={(): ReactElement => {
            // Said at the end of the page instead, quietly.
            return <></>;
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
