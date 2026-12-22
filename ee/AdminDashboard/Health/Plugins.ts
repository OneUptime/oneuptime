import { AdminDashboardEnterprisePlugins } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import React from "react";

/*
 * OneUptime Health: the enterprise dashboards and the query console. The
 * core Health shells keep the page layout and the Community content
 * (ClickHouse capacity and its settings, the instance log, the diagnostic
 * logs, migrations, the support bundle) and render these as the page
 * content, or an upsell on the Community Edition.
 *
 * Each value is `React.lazy(() => import("./..."))`, so a screen downloads the
 * first time somebody opens it. Import core through
 * "@oneuptime/admin-dashboard/..." and "Common/..." only, and never import a
 * core shell that itself reads the plugins (see src/Enterprise/Plugins.ts).
 *
 * The instance log is deliberately not part of the plugin (the contract has
 * no key for it): it is the audit trail of ClickHouse capacity notifications
 * and pruning, which are Community features, so core renders it on every
 * edition. So are the diagnostic logs (#12830): the support bundle every
 * edition downloads carries the same lines.
 *
 * When the license lapses, the Health API answers 402 and each screen shows
 * HealthLicenseRequired in place of its data.
 */
type HealthPluginKeys =
  | "HealthOverview"
  | "HealthQueues"
  | "HealthPostgres"
  | "HealthRedis"
  | "HealthTelemetry"
  | "HealthQueryConsole"
  | "HealthClickhouseCluster";

const HealthPlugins: Required<
  Pick<AdminDashboardEnterprisePlugins, HealthPluginKeys>
> = {
  HealthOverview: React.lazy(() => {
    return import("./Overview");
  }),
  HealthQueues: React.lazy(() => {
    return import("./Queues");
  }),
  HealthPostgres: React.lazy(() => {
    return import("./Postgres");
  }),
  HealthRedis: React.lazy(() => {
    return import("./Redis");
  }),
  HealthTelemetry: React.lazy(() => {
    return import("./Telemetry");
  }),
  HealthQueryConsole: React.lazy(() => {
    return import("./QueryConsole");
  }),
  HealthClickhouseCluster: React.lazy(() => {
    return import("./ClickhouseCluster");
  }),
};

export default HealthPlugins;
