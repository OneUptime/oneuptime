import DataMigrationBase from "./DataMigrationBase";
import { replaceMaterializedViewQuery } from "./MaterializedViewQuery";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import MetricBaselineHourly from "Common/Models/AnalyticsModels/MetricBaselineHourly";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByService from "Common/Models/AnalyticsModels/MetricItemAggMV1mByService";
import MaterializedView from "Common/Types/AnalyticsDatabase/MaterializedView";

/*
 * Issue #11647: every view that rolls MetricItemV3 up - the minute rollup,
 * the per-host, per-cluster, per-container and per-service minute rollups,
 * and the hourly baseline - rolled a stale marker up as an observation of 0.
 * A marker (OTLP NO_RECORDED_VALUE, stored with no value and no count) ends
 * its series: the Prometheus receiver every agent runs sends one for each
 * series of a target whose scrape failed. Read through a rollup, a minute
 * that held only a marker read 0, and one that held a marker beside real
 * values counted one more of them, its minimum 0 and its average pulled
 * toward 0 - what an ungrouped chart and an ungrouped monitor read, and what
 * an anomaly baseline learned. The models' views leave the markers out now
 * (MetricRollupStates.METRIC_ROLLUP_ROWS_FROM_RAW_ROWS), and this puts that
 * query on the views an install already has.
 *
 * Boot's schema-sync does not see a condition added inside a view, so each
 * view's query is replaced in place with ALTER TABLE ... MODIFY QUERY, ON
 * CLUSTER, the model's own SELECT as boot would create it
 * (MaterializedViewQuery): one atomic change, so no metric insert goes by
 * with no view to roll it up. A view that is not there is left to boot,
 * which creates it from the model with the condition already.
 *
 * Minutes and hours rolled up before this keep what they hold: a marker
 * cannot be taken out of a rollup's state, and those buckets age out with
 * their retention. Monitors read short windows, so they read past them
 * within the hour.
 *
 * Safe to run twice, at once too: the same query is written each time.
 */
export default class LeaveStaleMarkersOutOfMetricRollups extends DataMigrationBase {
  public constructor() {
    super("LeaveStaleMarkersOutOfMetricRollups");
  }

  // The views it puts the model's query on, each its model's own.
  public static getViews(): Array<MaterializedView> {
    const models: Array<AnalyticsBaseModel> = [
      new MetricItemAggMV1m(),
      new MetricItemAggMV1mByHostV2(),
      new MetricItemAggMV1mByK8sCluster(),
      new MetricItemAggMV1mByContainer(),
      new MetricItemAggMV1mByService(),
      new MetricBaselineHourly(),
    ];

    return models.map((model: AnalyticsBaseModel): MaterializedView => {
      const view: MaterializedView | undefined = model.materializedViews[0];

      if (!view) {
        throw new Error(`${model.tableName} declares no view`);
      }

      return view;
    });
  }

  public override async migrate(): Promise<void> {
    for (const view of LeaveStaleMarkersOutOfMetricRollups.getViews()) {
      await replaceMaterializedViewQuery({
        view: view,
        migrationName: this.name,
        outcome: "now leaves stale markers out of what it rolls up.",
      });
    }
  }

  public override async rollback(): Promise<void> {
    // The query before rolled a stale marker up as 0; nothing to restore.
    return;
  }
}
