import ConnectHubView from "../../Components/Connect/ConnectHubView";
import { CONNECT_HUB_COPY } from "../../Components/Connect/ConnectHubCatalog";
import { getHomeBreadcrumbs } from "../../Utils/Breadcrumbs/HomeBreadcrumbs";
import { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Unified "Connect / Data Sources" Hub (#11670): one entry point asking
 * "What do you want to connect?" grouped by real job, reachable from Home,
 * Project Settings, Fleet Console, and Search (Cmd+K).
 */
const ConnectHubPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());

  return (
    <Page
      title={CONNECT_HUB_COPY.pageTitle}
      description={CONNECT_HUB_COPY.pageDescription}
      breadcrumbLinks={getHomeBreadcrumbs(path)}
    >
      <ConnectHubView />
    </Page>
  );
};

export default ConnectHubPage;
