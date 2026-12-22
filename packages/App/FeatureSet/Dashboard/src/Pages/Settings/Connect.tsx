import ConnectHubView from "../../Components/Connect/ConnectHubView";
import PageComponentProps from "../PageComponentProps";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Project Settings > Basic > Connect Data Sources (#11670): renders the
 * unified Connect / Data Sources hub inside Project Settings so every Settings
 * side-menu entry stays inside /settings.
 */
const SettingsConnectPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return <ConnectHubView />;
};

export default SettingsConnectPage;
