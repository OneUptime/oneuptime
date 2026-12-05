import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { BILLING_ENABLED } from "Common/UI/Config";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Where OneUptime Health points the operator who wants to watch OneUptime
 * from outside it (#12832): the docs page that turns on the metrics, traces
 * and logs OneUptime sends about itself, says where to send them (another
 * OneUptime, an OpenTelemetry Collector, Datadog or Prometheus), and lists
 * every metric and the alerts to start from. On a self-hosted OneUptime it
 * also opens Settings > Monitor This OneUptime, which sends them to a
 * project on this server in one click (#12833).
 *
 * At the foot of the landing page, on every edition. It reads nothing:
 * whether a workload sends its telemetry is set in that workload's
 * environment, or on that settings page, which says so itself.
 */

// The docs page, served by this server like every guide the Health pages open.
export const MONITOR_ONEUPTIME_GUIDE: string =
  "/docs/self-hosted/monitor-oneuptime";

// The card's own words: its title is the docs page's.
export const MONITOR_ONEUPTIME_COPY: {
  title: string;
  description: string;
  readTheGuide: string;
  monitorThisOneUptime: string;
} = {
  title: "Monitor OneUptime",
  description:
    "Send OneUptime's own metrics, traces and logs to another OneUptime project, an OpenTelemetry Collector, Datadog or Prometheus, and alert on them there.",
  readTheGuide: "Read the guide",
  // Settings > Monitor This OneUptime (#12833), by its name.
  monitorThisOneUptime: "Monitor This OneUptime",
};

export interface ComponentProps {
  // Drawn as on OneUptime Cloud, for a test; the page's own build otherwise.
  isBillingEnabled?: boolean | undefined;
}

const MonitorOneUptimeCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isBillingEnabled: boolean =
    props.isBillingEnabled === undefined
      ? BILLING_ENABLED
      : props.isBillingEnabled;

  const readTheGuide: CardButtonSchema = {
    title: MONITOR_ONEUPTIME_COPY.readTheGuide,
    icon: IconProp.Book,
    buttonStyle: ButtonStyleType.NORMAL,
    onClick: () => {
      window.open(MONITOR_ONEUPTIME_GUIDE, "_blank");
    },
  };

  // Not on OneUptime Cloud, which its own team watches.
  const monitorThisOneUptime: Array<CardButtonSchema> = isBillingEnabled
    ? []
    : [
        {
          title: MONITOR_ONEUPTIME_COPY.monitorThisOneUptime,
          icon: IconProp.Heartbeat,
          buttonStyle: ButtonStyleType.NORMAL,
          onClick: () => {
            Navigation.navigate(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.SETTINGS_SELF_MONITORING] as Route,
              ),
            );
          },
        },
      ];

  return (
    <Card
      title={MONITOR_ONEUPTIME_COPY.title}
      description={MONITOR_ONEUPTIME_COPY.description}
      buttons={[...monitorThisOneUptime, readTheGuide]}
    />
  );
};

export default MonitorOneUptimeCard;
