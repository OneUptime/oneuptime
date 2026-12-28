import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Link from "Common/UI/Components/Link/Link";
import { BILLING_ENABLED } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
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
 * A quiet line at the foot of the landing page, on every edition (#13558):
 * it says nothing about how this server is doing, so it stays out of the
 * way of what does. It reads nothing: whether a workload sends its
 * telemetry is set in that workload's environment, or on that settings
 * page, which says so itself.
 */

// The docs page, served by this server like every guide the Health pages open.
export const MONITOR_ONEUPTIME_GUIDE: string =
  "/docs/self-hosted/monitor-oneuptime";

// The line's own words: its title is the docs page's.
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

const MonitorOneUptimeLine: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isBillingEnabled: boolean =
    props.isBillingEnabled === undefined
      ? BILLING_ENABLED
      : props.isBillingEnabled;

  return (
    <p
      className="break-words text-sm text-gray-500"
      data-testid="monitor-oneuptime-line"
    >
      <span className="font-medium text-gray-700">
        {translator.translateTemplate(MONITOR_ONEUPTIME_COPY.title)}
      </span>
      <InlineSeparator />
      {translator.translateTemplate(MONITOR_ONEUPTIME_COPY.description)}{" "}
      {/* Not on OneUptime Cloud, which its own team watches. */}
      {isBillingEnabled ? (
        <></>
      ) : (
        <>
          <Link
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_SELF_MONITORING] as Route,
            )}
            className="text-indigo-600 hover:underline"
          >
            {translator.translateTemplate(
              MONITOR_ONEUPTIME_COPY.monitorThisOneUptime,
            )}
          </Link>
          <InlineSeparator />
        </>
      )}
      <Link
        to={new Route(MONITOR_ONEUPTIME_GUIDE)}
        openInNewTab={true}
        className="text-indigo-600 hover:underline"
      >
        {translator.translateTemplate(MONITOR_ONEUPTIME_COPY.readTheGuide)}
      </Link>
    </p>
  );
};

export default MonitorOneUptimeLine;
