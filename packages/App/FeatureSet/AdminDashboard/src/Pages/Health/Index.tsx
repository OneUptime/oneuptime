import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import EnterprisePluginPage, {
  isEnterprisePluginShown,
} from "../../Enterprise/EnterprisePluginPage";
import { EnterprisePluginComponent } from "../../Enterprise/EnterprisePlugins";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import CommunityHealthOverview from "./CommunityHealthOverview";
import { EnterpriseHealthNote } from "./EnterpriseHealthUpgrade";
import HealthPage from "./HealthPage";
import {
  InstallationHealthFindingsContext,
  InstallationHealthFindingsState,
} from "../../Utils/InstallationHealthFindings";
import InstallationHealthSummary from "./InstallationHealthSummary";
import NetworkCheckCard from "./NetworkCheckCard";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * The OneUptime Health landing page.
 *
 * It opens with what needs attention on this server, in every edition
 * (InstallationHealthSummary, the same findings as `npm run doctor`, and
 * whether live updates reach this browser, #12776), whose first line is the
 * verdict. What it found is handed to the cards under it
 * (InstallationHealthFindingsContext, #12795), so the page says one thing:
 * the Enterprise Edition's live cluster-health overview (the enterprise
 * plugin) colours its tiles by it, and the visitor-address card steps aside
 * while its finding is listed. Then the Network check: whether the server
 * reaches the services its settings use, run when the admin asks (#12778).
 *
 * Then ClickHouse capacity at a glance, on every edition. The side menu is
 * the way to every other page: the page repeats none of it. On the
 * Community Edition a quiet line at the end says what the Enterprise
 * Edition adds - the page is useful on both, so it is never an upsell.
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
        <NetworkCheckCard />
        <EnterprisePluginPage
          plugin={healthOverview}
          renderUpsell={(): ReactElement => {
            // Said at the end of the page instead, quietly.
            return <></>;
          }}
        />
        <CommunityHealthOverview />
        {isEnterprisePluginShown({ plugin: healthOverview }) ? (
          <></>
        ) : (
          <EnterpriseHealthNote />
        )}
      </InstallationHealthFindingsContext.Provider>
    </HealthPage>
  );
};

export default Health;
