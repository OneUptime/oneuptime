import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import ServerAlertDestinationsCard from "./ServerAlertDestinationsCard";
import ServerAlertsCard from "./ServerAlertsCard";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * ONEUPTIME HEALTH > OUTAGE NOTIFICATIONS (#18913), ON EVERY EDITION.
 *
 * Who is told when something this server runs on stops working, one click
 * from the pages that show it: the ways that reach master admins, and the
 * places elsewhere that are told too. Both cards were at the end of
 * Settings > Emails, where nobody looks for PagerDuty.
 */
const HealthOutageNotifications: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Outage Notifications"
      currentRoute={RouteMap[PageMap.HEALTH_OUTAGE_NOTIFICATIONS] as Route}
    >
      <ServerAlertsCard />
      <ServerAlertDestinationsCard />
    </HealthPage>
  );
};

export default HealthOutageNotifications;
