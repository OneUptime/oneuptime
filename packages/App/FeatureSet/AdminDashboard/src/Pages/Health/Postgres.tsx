import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import EnterprisePluginPage from "../../Enterprise/EnterprisePluginPage";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import EnterpriseHealthUpgrade from "./EnterpriseHealthUpgrade";
import HealthPage from "./HealthPage";
import PostgresLockWaits from "./PostgresLockWaits";
import Route from "Common/Types/API/Route";
import { translationKey } from "Common/Types/Translator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The PostgreSQL page. Its lock waits render on every edition (#12785):
 * the lock-wait finding sends the admin here on any, to find the query
 * that holds the lock and end it. PostgreSQL cluster health and its
 * notifications are an Enterprise Edition feature and come from the
 * enterprise plugin, or an upsell in its place.
 */
const HealthPostgres: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="PostgreSQL"
      currentRoute={RouteMap[PageMap.HEALTH_POSTGRES] as Route}
    >
      <PostgresLockWaits />
      <EnterprisePluginPage
        plugin={getAdminDashboardPlugins().HealthPostgres}
        renderUpsell={(): ReactElement => {
          return (
            <EnterpriseHealthUpgrade
              featureName={translationKey("PostgreSQL cluster health")}
              featureDescription={translationKey(
                "Replication lag, slot health, connection saturation, lock pressure, cache-hit ratio and transaction-ID wraparound headroom for the Postgres backing this instance.",
              )}
            />
          );
        }}
      />
    </HealthPage>
  );
};

export default HealthPostgres;
