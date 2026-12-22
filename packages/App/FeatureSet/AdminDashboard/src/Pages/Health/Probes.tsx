import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import { FleetCard } from "./Fleet";
import HealthPage from "./HealthPage";
import ProbeReplicas from "./ProbeReplicas";
import GlobalProbeRecentProblems from "../../Components/Probe/GlobalProbeRecentProblems";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * ONEUPTIME HEALTH > GLOBAL PROBES (#13563): whether the global probes and
 * global Runners are all right, on one page, on every edition.
 *
 *   - First the fleet (FleetCard, #12966): how many of each are connected,
 *     behind or on another release, then a row for each with its status,
 *     release, replicas, load and the findings that name it.
 *   - Then each probe's copies, what is wrong with each, and what each
 *     reported (ProbeReplicas, #12791, #12956).
 *   - Then what went wrong on each in the last 24 hours, and the settings
 *     each started with (GlobalProbeRecentProblems, #12964).
 *
 * The fleet was a page of its own, beside a table of the global probes
 * whose name, status and release its rows already said. They are one page
 * now: /admin/health/fleet opens this one.
 */
const HealthProbes: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Global Probes"
      currentRoute={RouteMap[PageMap.HEALTH_PROBES] as Route}
    >
      <FleetCard />
      <ProbeReplicas />
      <GlobalProbeRecentProblems />
    </HealthPage>
  );
};

export default HealthProbes;
