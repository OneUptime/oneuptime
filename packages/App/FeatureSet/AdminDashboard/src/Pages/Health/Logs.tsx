import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import EnterprisePluginPage from "../../Enterprise/EnterprisePluginPage";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import EnterpriseHealthUpgrade from "./EnterpriseHealthUpgrade";
import HealthPage from "./HealthPage";
import RaiseLogLevel from "./RaiseLogLevel";
import Route from "Common/Types/API/Route";
import { translationKey } from "Common/Types/Translator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Diagnostic logs: raising one kind of service's log level for a while, on
 * every edition (#12835), and the Enterprise Edition's recent log lines.
 */
const HealthLogs: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Diagnostic Logs"
      currentRoute={RouteMap[PageMap.HEALTH_LOGS] as Route}
    >
      <RaiseLogLevel />
      <EnterprisePluginPage
        plugin={getAdminDashboardPlugins().HealthLogs}
        renderUpsell={(): ReactElement => {
          return (
            <EnterpriseHealthUpgrade
              featureName={translationKey("Diagnostic logs")}
              featureDescription={translationKey(
                "Every OneUptime process's recent warnings and errors, plus the closest in-app equivalents of the Postgres, ClickHouse and Valkey logs.",
              )}
            />
          );
        }}
      />
    </HealthPage>
  );
};

export default HealthLogs;
