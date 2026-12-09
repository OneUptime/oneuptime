import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import DiagnosticLogs from "./DiagnosticLogs";
import HealthPage from "./HealthPage";
import RaiseLogLevel from "./RaiseLogLevel";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Diagnostic logs: raising one kind of service's log level for a while
 * (#12835), and every OneUptime process's recent warnings and errors
 * (#12827) with its datastores' log lines, both on every edition (#12830).
 */
const HealthLogs: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Diagnostic Logs"
      currentRoute={RouteMap[PageMap.HEALTH_LOGS] as Route}
    >
      <RaiseLogLevel />
      <DiagnosticLogs />
    </HealthPage>
  );
};

export default HealthLogs;
