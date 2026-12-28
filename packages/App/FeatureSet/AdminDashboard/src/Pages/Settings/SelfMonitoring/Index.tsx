import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import DashboardSideMenu from "../SideMenu";
import SelfMonitoringSettings from "./SelfMonitoringSettings";
import Route from "Common/Types/API/Route";
import Page from "Common/UI/Components/Page/Page";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * Settings > Monitor This OneUptime (#12833): one switch that sets up a
 * project watching this OneUptime, with its dashboard and alerts, and what
 * it made (SelfMonitoringSettings).
 */
const SettingsSelfMonitoring: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();

  return (
    <Page
      title={t("pages.settings.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.settings"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS] as Route,
          ),
        },
        {
          title: t("breadcrumbs.selfMonitoring"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS_SELF_MONITORING] as Route,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      <SelfMonitoringSettings />
    </Page>
  );
};

export default SettingsSelfMonitoring;
