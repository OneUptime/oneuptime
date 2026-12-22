import { GUIDED_SETUP_PAGE_CLASS_NAME } from "../../Components/GuidedSetup/GuidedSetupFrame";
import InfrastructureGuidedSetup from "../../Components/GuidedSetup/Infrastructure/InfrastructureGuidedSetup";
import { INFRASTRUCTURE_SETUP_COPY } from "../../Components/GuidedSetup/Infrastructure/InfrastructureSetup";
import { getHomeBreadcrumbs } from "../../Utils/Breadcrumbs/HomeBreadcrumbs";
import { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Infrastructure guided setup (#11670): lets users pick Server/Host,
 * Kubernetes cluster, Cloud account, or Docker host, walks them through
 * connecting, and confirms first data arrived.
 */
const InfrastructureGuidedSetupPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());

  return (
    <Page
      title={INFRASTRUCTURE_SETUP_COPY.pageTitle}
      description={INFRASTRUCTURE_SETUP_COPY.pageDescription}
      className={GUIDED_SETUP_PAGE_CLASS_NAME}
      breadcrumbLinks={getHomeBreadcrumbs(path)}
    >
      <InfrastructureGuidedSetup />
    </Page>
  );
};

export default InfrastructureGuidedSetupPage;
