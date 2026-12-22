import FleetConsoleView from "../../Components/Fleet/FleetConsoleView";
import PageComponentProps from "../PageComponentProps";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Inventory > Fleet (#11670): single project-level console listing every
 * connected agent, collector, custom probe, runner, and cloud/security/data
 * connection with health, outdated version indicators, and 1-click upgrade
 * or troubleshooting guidance.
 */
const InventoryFleetPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return <FleetConsoleView />;
};

export default InventoryFleetPage;
