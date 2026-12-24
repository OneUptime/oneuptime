import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import TableFilterUrlState from "Common/UI/Utils/TableFilterUrlState";

/*
 * Where Settings > Recording Rules of Metrics, Logs and Traces lives, and
 * how a link lands on one rule (#9946): a recording rule has no page of its
 * own, so its link opens the list already filtered to it, by the table's own
 * Output Metric filter in the address (TableFilterUrlState) - the filter
 * shows as applied, Back returns to it, and clearing it shows every rule. A
 * rule's output metric is its own in its project (#18721), so it finds that
 * rule.
 */

// One of the three lists of recording rules.
export interface RecordingRulesList {
  page: PageMap;
  // Its table: the test id, the preferences and the key of its state in the address.
  tableId: string;
}

export const METRIC_RECORDING_RULES: RecordingRulesList = {
  page: PageMap.METRICS_SETTINGS_RECORDING_RULES,
  tableId: "metric-recording-rules-table",
};

export const LOG_RECORDING_RULES: RecordingRulesList = {
  page: PageMap.LOGS_SETTINGS_RECORDING_RULES,
  tableId: "log-recording-rules-table",
};

export const TRACE_RECORDING_RULES: RecordingRulesList = {
  page: PageMap.TRACES_SETTINGS_RECORDING_RULES,
  tableId: "trace-recording-rules-table",
};

export const METRIC_RECORDING_RULES_TABLE_ID: string =
  METRIC_RECORDING_RULES.tableId;

// The filter key each list's Output Metric filter reads.
export const METRIC_RECORDING_RULES_OUTPUT_FILTER_KEY: string =
  "outputMetricName";

// A list, or with an output metric, the list of the rule that writes it.
export function getRecordingRulesRoute(
  list: RecordingRulesList,
  outputMetricName?: string,
): Route {
  const route: Route = new Route(
    RouteUtil.populateRouteParams(RouteMap[list.page] as Route).toString(),
  );

  if (!outputMetricName) {
    return route;
  }

  return route.addQueryParams(
    TableFilterUrlState.getLinkQueryParams(list.tableId, {
      filter: { [METRIC_RECORDING_RULES_OUTPUT_FILTER_KEY]: outputMetricName },
    }),
  );
}

export function getMetricRecordingRulesRoute(outputMetricName?: string): Route {
  return getRecordingRulesRoute(METRIC_RECORDING_RULES, outputMetricName);
}
