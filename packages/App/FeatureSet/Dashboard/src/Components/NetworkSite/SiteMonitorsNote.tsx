import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  MonitorHealthCounts,
  contentsClassName,
  describeMonitorsOfSite,
} from "./SiteContents";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  siteId: string;
  // The monitors at the site itself, none of the sites below it.
  monitorStats: MonitorHealthCounts;
}

/*
 * THE MONITORS AT THE SITE ON SCREEN, ON ITS MAP (#22009).
 *
 * A level of the Network Map draws the sites in a site, and a store its
 * devices. The monitors at the site itself are neither: a store whose
 * devices are all up and whose server is down is red one level up, and
 * nothing on its own map said why. This line under the breadcrumbs does,
 * and opens them. A site without monitors has no such line.
 */
const SiteMonitorsNote: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.monitorStats.total === 0) {
    return <></>;
  }

  return (
    <div
      data-testid="site-monitors-note"
      className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 px-1 text-sm"
    >
      <span className={contentsClassName(props.monitorStats)}>
        {translator.translateTemplate("At this site: {{monitors}}", {
          monitors: describeMonitorsOfSite(props.monitorStats, translator),
        })}
      </span>
      <AppLink
        to={RouteUtil.populateRouteParams(
          RouteMap[PageMap.NETWORK_SITE_VIEW_MONITORS] as Route,
          { modelId: new ObjectID(props.siteId) },
        )}
        className="font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
      >
        {translator.translateTemplate("View Monitors")}
      </AppLink>
    </div>
  );
};

export default SiteMonitorsNote;
