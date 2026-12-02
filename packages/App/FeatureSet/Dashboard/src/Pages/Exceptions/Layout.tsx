import { getExceptionsBreadcrumbs } from "../../Utils/Breadcrumbs";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { getActiveExceptionsTab } from "../../Utils/ExceptionsNavigation";
import PageComponentProps from "../PageComponentProps";
import ExceptionsNavTabs from "../../Components/Exceptions/ExceptionsNavTabs";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement, useMemo } from "react";
import { Outlet } from "react-router-dom";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { TelemetryIngestionBudgetStatus } from "Common/Types/Telemetry/TelemetryIngestionBudget";
import {
  TelemetryIngestionBudgetExplorerBanner,
  fetchProjectTelemetryIngestionBudgetStatus,
} from "../../Components/TelemetryIngestionBudget/ProjectTelemetryIngestionBudget";
import { shareOneBudgetsRead } from "../../Components/SecurityEvents/RefusedTelemetry/SecurityEventsReadBudgetBanners";
import ProductAboutButton from "../../Components/ProductOnboarding/ProductAboutButton";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";

const ExceptionsLayout: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());

  /*
   * Exceptions arrive via OTel Traces and OTel Logs, so share one budgets
   * read and warn when either signal's daily budget is past warning or used up.
   */
  const readBudgets: () => Promise<TelemetryIngestionBudgetStatus> =
    useMemo((): (() => Promise<TelemetryIngestionBudgetStatus>) => {
      return shareOneBudgetsRead(fetchProjectTelemetryIngestionBudgetStatus);
    }, []);

  if (path.endsWith("exceptions") || path.endsWith("exceptions/*")) {
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.EXCEPTIONS]!),
    );

    return <></>;
  }

  return (
    <Page
      title="Exceptions"
      titleRight={<ProductAboutButton product={ProductKey.Exceptions} />}
      breadcrumbLinks={getExceptionsBreadcrumbs(path)}
      headerRight={<ExceptionsNavTabs active={getActiveExceptionsTab(path)} />}
    >
      <TelemetryIngestionBudgetExplorerBanner
        signal={ProductType.Traces}
        fetchStatus={readBudgets}
      />
      <TelemetryIngestionBudgetExplorerBanner
        signal={ProductType.Logs}
        fetchStatus={readBudgets}
      />
      <Outlet />
    </Page>
  );
};

export default ExceptionsLayout;
