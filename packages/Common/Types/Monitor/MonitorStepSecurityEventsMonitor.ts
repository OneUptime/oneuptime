import SecurityEvent from "../../Models/AnalyticsModels/SecurityEvent";
import InBetween from "../BaseDatabase/InBetween";
import Includes from "../BaseDatabase/Includes";
import NotEqual from "../BaseDatabase/NotEqual";
import Query from "../BaseDatabase/Query";
import Search from "../BaseDatabase/Search";
import OneUptimeDate from "../Date";
import Dictionary from "../Dictionary";
import { JSONObject } from "../JSON";
import ObjectID from "../ObjectID";
import OcsfSeverity from "../SecurityEvent/OcsfSeverity";
import {
  SECURITY_EVENT_ARRIVAL_QUERY_KEY,
  SecurityEventArrivalRange,
  getArrivalEventTimeBounds,
  toSecurityEventArrivalQueryValue,
} from "../SecurityEvent/SecurityEventArrival";
import { SETUP_TEST_PRODUCT_NAME } from "../SecurityEvent/SecuritySetupTest";
import {
  SecurityWatchlistFilter,
  applySecurityWatchlistFiltersToQuery,
  readSecurityWatchlistFilters,
  toSecurityWatchlistFiltersJSON,
} from "../SecurityEvent/SecurityWatchlistFilter";

export default interface MonitorStepSecurityEventsMonitor {
  attributes: Dictionary<string | number | boolean>;
  messageContains: string;
  severityNames: Array<OcsfSeverity>;
  classNames: Array<string>;
  telemetryServiceIds: Array<ObjectID>;
  lastXSecondsOfEvents: number;
  /*
   * Only the events whose field is - or is not - on one of the project's
   * watchlists, read as a detection rule reads them
   * (Types/SecurityEvent/SecurityWatchlistFilter). Left out by monitors
   * saved before watchlists could be read: none.
   */
  watchlistFilters?: Array<SecurityWatchlistFilter> | undefined;
}

export class MonitorStepSecurityEventsMonitorUtil {
  /*
   * `evaluateUntil` ends the window earlier than now: a telemetry check
   * judges only data OneUptime has finished reading while its ingest queue
   * is behind (ReceivingCoverage.planTelemetryEvaluation, issue #2825).
   */
  public static toQuery(
    monitorStep: MonitorStepSecurityEventsMonitor,
    evaluateUntil?: Date | undefined,
  ): Query<SecurityEvent> {
    // The events of "Send a test attack" are the test's alone.
    const query: Query<SecurityEvent> = {
      productName: new NotEqual<string>(SETUP_TEST_PRODUCT_NAME),
    };

    if (
      monitorStep.telemetryServiceIds &&
      monitorStep.telemetryServiceIds.length > 0
    ) {
      query.primaryEntityId = new Includes(monitorStep.telemetryServiceIds);
    }

    if (
      monitorStep.attributes &&
      Object.keys(monitorStep.attributes).length > 0
    ) {
      query.attributes = monitorStep.attributes;
    }

    if (monitorStep.severityNames && monitorStep.severityNames.length > 0) {
      query.severityName = new Includes(monitorStep.severityNames);
    }

    if (monitorStep.classNames && monitorStep.classNames.length > 0) {
      query.className = new Includes(monitorStep.classNames);
    }

    if (monitorStep.messageContains) {
      query.message = new Search(monitorStep.messageContains);
    }

    /*
     * An event counts from when it arrived, as for detection rules and hunts
     * (SecurityEventArrival): a connection imports what a product found every
     * few minutes, so most of it happened before the last minute by then.
     */
    if (monitorStep.lastXSecondsOfEvents) {
      const arrivedUntil: Date =
        evaluateUntil || OneUptimeDate.getCurrentDate();
      const arrival: SecurityEventArrivalRange = {
        arrivedAfter: OneUptimeDate.addRemoveSeconds(
          arrivedUntil,
          monitorStep.lastXSecondsOfEvents * -1,
        ),
        arrivedUntil: arrivedUntil,
      };
      const happened: { happenedAfter: Date; happenedBefore: Date } =
        getArrivalEventTimeBounds(arrival);

      query.time = new InBetween<Date>(
        happened.happenedAfter,
        happened.happenedBefore,
      );
      (query as Record<string, unknown>)[SECURITY_EVENT_ARRIVAL_QUERY_KEY] =
        toSecurityEventArrivalQueryValue(arrival);
    }

    return applySecurityWatchlistFiltersToQuery(
      query,
      monitorStep.watchlistFilters,
    );
  }

  public static getDefault(): MonitorStepSecurityEventsMonitor {
    return {
      attributes: {},
      messageContains: "",
      severityNames: [],
      classNames: [],
      telemetryServiceIds: [],
      lastXSecondsOfEvents: 60,
      watchlistFilters: [],
    };
  }

  public static fromJSON(json: JSONObject): MonitorStepSecurityEventsMonitor {
    return {
      attributes:
        (json["attributes"] as Dictionary<string | number | boolean>) || {},
      messageContains: (json["messageContains"] as string) || "",
      severityNames: (json["severityNames"] as Array<OcsfSeverity>) || [],
      classNames: (json["classNames"] as Array<string>) || [],
      telemetryServiceIds: ObjectID.fromJSONArray(
        (json["telemetryServiceIds"] as Array<JSONObject>) || [],
      ),
      lastXSecondsOfEvents: (json["lastXSecondsOfEvents"] as number) || 60,
      watchlistFilters: readSecurityWatchlistFilters(json["watchlistFilters"]),
    };
  }

  public static toJSON(monitor: MonitorStepSecurityEventsMonitor): JSONObject {
    return {
      attributes: monitor.attributes,
      messageContains: monitor.messageContains,
      severityNames: monitor.severityNames,
      classNames: monitor.classNames,
      telemetryServiceIds: ObjectID.toJSONArray(monitor.telemetryServiceIds),
      lastXSecondsOfEvents: monitor.lastXSecondsOfEvents,
      watchlistFilters: toSecurityWatchlistFiltersJSON(
        monitor.watchlistFilters,
      ),
    };
  }
}
