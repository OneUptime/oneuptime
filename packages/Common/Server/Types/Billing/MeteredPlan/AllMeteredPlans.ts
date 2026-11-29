import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import { ACTIVE_MONITORING_METERED_PLAN } from "./ActiveMonitoringMeteredPlan";
import { WATCHED_TABLE_METERED_PLAN } from "./WatchedTableMeteredPlan";
import ServerMeteredPlan from "./ServerMeteredPlan";
import {
  LOG_DATA_INGEST_METERED_PLAN,
  METRICS_DATA_INGEST_METERED_PLAN,
  PROFILES_DATA_INGEST_METERED_PLAN,
  SECURITY_EVENTS_DATA_INGEST_METERED_PLAN,
  SESSION_REPLAY_DATA_INGEST_METERED_PLAN,
  TRACES_DATA_INGEST_METERED_PLAN,
} from "./TelemetryMeteredPlan";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ProductType from "../../../../Types/MeteredPlan/ProductType";

/*
 * OneUptime's metered plans, one a product, by the names every caller reads
 * them by.
 *
 * Each plan is made in its own class's module (ActiveMonitoringMeteredPlan,
 * WatchedTableMeteredPlan, TelemetryMeteredPlan), never here: this module
 * and theirs import each other through the services the plans read, and a
 * plan's module imported first - for its class, as WatchedTableLimit and
 * the plans' tests do - left this one to load while it was still loading,
 * where `new` of its class threw ("TelemetryMeteredPlan_1.default is not a
 * constructor") and nothing that imported this module loaded (#11566). The
 * names below read each plan when they are read; the list of all of them is
 * made when it is asked for (MeteredPlanUtil.getAllMeteredPlans).
 */
export {
  ACTIVE_MONITORING_METERED_PLAN as ActiveMonitoringMeteredPlan,
  WATCHED_TABLE_METERED_PLAN as WatchedTableMeteredPlan,
  LOG_DATA_INGEST_METERED_PLAN as LogDataIngestMeteredPlan,
  METRICS_DATA_INGEST_METERED_PLAN as MetricsDataIngestMeteredPlan,
  TRACES_DATA_INGEST_METERED_PLAN as TracesDataIngestMetredPlan,
  PROFILES_DATA_INGEST_METERED_PLAN as ProfilesDataIngestMeteredPlan,
  SESSION_REPLAY_DATA_INGEST_METERED_PLAN as SessionReplayDataIngestMeteredPlan,
  SECURITY_EVENTS_DATA_INGEST_METERED_PLAN as SecurityEventsDataIngestMeteredPlan,
};

export class MeteredPlanUtil {
  // Every metered plan, in the order the billing provider is told of them.
  public static getAllMeteredPlans(): Array<ServerMeteredPlan> {
    return [
      ACTIVE_MONITORING_METERED_PLAN,
      WATCHED_TABLE_METERED_PLAN,
      LOG_DATA_INGEST_METERED_PLAN,
      METRICS_DATA_INGEST_METERED_PLAN,
      TRACES_DATA_INGEST_METERED_PLAN,
      PROFILES_DATA_INGEST_METERED_PLAN,
      SESSION_REPLAY_DATA_INGEST_METERED_PLAN,
      SECURITY_EVENTS_DATA_INGEST_METERED_PLAN,
    ];
  }

  @CaptureSpan()
  public static getMeteredPlanByProductType(
    productType: ProductType,
  ): ServerMeteredPlan {
    if (productType === ProductType.Logs) {
      return LOG_DATA_INGEST_METERED_PLAN;
    } else if (productType === ProductType.Metrics) {
      return METRICS_DATA_INGEST_METERED_PLAN;
    } else if (productType === ProductType.Traces) {
      return TRACES_DATA_INGEST_METERED_PLAN;
    } else if (productType === ProductType.Profiles) {
      return PROFILES_DATA_INGEST_METERED_PLAN;
    } else if (productType === ProductType.SessionReplay) {
      return SESSION_REPLAY_DATA_INGEST_METERED_PLAN;
    } else if (productType === ProductType.SecurityEvents) {
      return SECURITY_EVENTS_DATA_INGEST_METERED_PLAN;
    } else if (productType === ProductType.ActiveMonitoring) {
      return ACTIVE_MONITORING_METERED_PLAN;
    } else if (productType === ProductType.WatchedTables) {
      return WATCHED_TABLE_METERED_PLAN;
    }

    throw new BadDataException(`Unknown product type ${productType}`);
  }
}
