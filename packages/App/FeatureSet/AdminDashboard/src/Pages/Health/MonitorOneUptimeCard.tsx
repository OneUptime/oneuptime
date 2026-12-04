import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Where OneUptime Health points the operator who wants to watch OneUptime
 * from outside it (#12832): the docs page that turns on the metrics, traces
 * and logs OneUptime sends about itself, says where to send them (another
 * OneUptime, an OpenTelemetry Collector, Datadog or Prometheus), and lists
 * every metric and the alerts to start from.
 *
 * At the foot of the landing page, on every edition. It reads nothing:
 * whether a workload sends its telemetry is set in that workload's
 * environment, which the browser cannot see.
 */

// The docs page, served by this server like every guide the Health pages open.
export const MONITOR_ONEUPTIME_GUIDE: string =
  "/docs/self-hosted/monitor-oneuptime";

// The card's own words: its title is the docs page's.
export const MONITOR_ONEUPTIME_COPY: {
  title: string;
  description: string;
  readTheGuide: string;
} = {
  title: "Monitor OneUptime",
  description:
    "Send OneUptime's own metrics, traces and logs to another OneUptime project, an OpenTelemetry Collector, Datadog or Prometheus, and alert on them there.",
  readTheGuide: "Read the guide",
};

const MonitorOneUptimeCard: FunctionComponent = (): ReactElement => {
  return (
    <Card
      title={MONITOR_ONEUPTIME_COPY.title}
      description={MONITOR_ONEUPTIME_COPY.description}
      buttons={[
        {
          title: MONITOR_ONEUPTIME_COPY.readTheGuide,
          icon: IconProp.Book,
          buttonStyle: ButtonStyleType.NORMAL,
          onClick: () => {
            window.open(MONITOR_ONEUPTIME_GUIDE, "_blank");
          },
        },
      ]}
    />
  );
};

export default MonitorOneUptimeCard;
