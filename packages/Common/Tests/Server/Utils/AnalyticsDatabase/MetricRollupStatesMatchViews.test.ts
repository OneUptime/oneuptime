import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "../../../../Models/AnalyticsModels/Index";
import {
  METRIC_ROLLUP_ROWS_FROM_RAW_ROWS,
  METRIC_ROLLUP_STATE_COLUMNS,
  METRIC_ROLLUP_STATES_FROM_RAW_ROWS,
  METRIC_ROLLUP_VALUE,
} from "../../../../Server/Utils/AnalyticsDatabase/MetricRollupStates";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "../../../../Types/AnalyticsDatabase/MetricRecordedValue";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { describe, expect, test } from "@jest/globals";

/*
 * EVERY METRIC ROLLUP ROLLS A MINUTE UP AS A SPLIT READ ROLLS ITS EDGES
 * (issue #11373).
 *
 * A check's window the one-minute rollups cannot serve whole is read from
 * their buckets for its whole minutes and from the raw rows for the partial
 * minute at each end, rolled up into the rollups' own states and merged as
 * one rollup (MetricService's split rollup source, MetricRollupStates). That
 * is only one rollup if every view rolls a minute up exactly so: the same
 * states of the same value, the same minute, and of the rows its key holds.
 * A view changed on its own would read differently in a window's edges than
 * in its middle; this fails first.
 */

// The metric rollups a read is served by: each a table its view fills from MetricItemV3.
const ROLLUP_TABLES: Array<string> = [
  AnalyticsTableName.MetricItemAggMV1m,
  AnalyticsTableName.MetricItemAggMV1mByHostV2,
  AnalyticsTableName.MetricItemAggMV1mByK8sCluster,
  AnalyticsTableName.MetricItemAggMV1mByContainer,
  AnalyticsTableName.MetricItemAggMV1mByService,
];

// The entity a per-entity rollup is keyed by: a column of the raw rows too.
const ENTITY_KEY_OF: Record<string, string | null> = {
  [AnalyticsTableName.MetricItemAggMV1m]: null,
  [AnalyticsTableName.MetricItemAggMV1mByHostV2]: "hostEntityKey",
  [AnalyticsTableName.MetricItemAggMV1mByK8sCluster]: "k8sClusterEntityKey",
  [AnalyticsTableName.MetricItemAggMV1mByContainer]: "containerEntityKey",
  [AnalyticsTableName.MetricItemAggMV1mByService]: "serviceEntityKey",
};

const SPACES: RegExp = /\s+/g;

// A view that reads the raw metric rows.
const READS_RAW_METRICS: RegExp = /\bFROM MetricItemV3\b/;

function modelOf(tableName: string): AnalyticsBaseModel {
  const modelType: { new (): AnalyticsBaseModel } | undefined = (
    AnalyticsModels as Array<{ new (): AnalyticsBaseModel }>
  ).find((candidate: { new (): AnalyticsBaseModel }): boolean => {
    return new candidate().tableName === tableName;
  });

  expect(modelType).toBeDefined();
  return new modelType!();
}

function viewOf(tableName: string): string {
  const views: Array<{ query: string }> =
    (modelOf(tableName).materializedViews as Array<{ query: string }>) || [];

  expect(views).toHaveLength(1);
  return views[0]!.query.replace(SPACES, " ");
}

describe.each(ROLLUP_TABLES)("%s", (tableName: string) => {
  test("its view rolls the raw rows of a minute up into the split read's states, of the same value", () => {
    const view: string = viewOf(tableName);

    for (const state of METRIC_ROLLUP_STATES_FROM_RAW_ROWS) {
      expect(view).toContain(state);
    }

    expect(view).toContain("FROM MetricItemV3");
    expect(view).toContain(METRIC_ROLLUP_VALUE);
  });

  test("its buckets are the minute a raw row starts in", () => {
    expect(viewOf(tableName)).toContain("toStartOfMinute(time) AS bucketTime");
  });

  test("its table holds the states the split read selects, by those names", () => {
    const model: AnalyticsBaseModel = modelOf(tableName);

    for (const column of ["bucketTime", ...METRIC_ROLLUP_STATE_COLUMNS]) {
      expect(model.getTableColumn(column)).toBeTruthy();
    }
  });

  test("it rolls up only the rows its key holds, and the raw rows hold the same key", () => {
    const keyColumn: string | null = ENTITY_KEY_OF[tableName]!;
    const view: string = viewOf(tableName);

    if (!keyColumn) {
      /*
       * The project's rollup holds every row with a reading, grouped by what
       * a read filters by.
       */
      expect(view).toContain(
        `FROM MetricItemV3 WHERE ${METRIC_ROLLUP_ROWS_FROM_RAW_ROWS} GROUP BY projectId, name, primaryEntityId, bucketTime`,
      );
      return;
    }

    expect(view).toContain(
      `WHERE ${keyColumn} != '' AND ${METRIC_ROLLUP_ROWS_FROM_RAW_ROWS} GROUP BY`,
    );
    expect(view).toContain(
      `GROUP BY projectId, name, ${keyColumn}, bucketTime`,
    );
    expect(
      modelOf(AnalyticsTableName.Metric).getTableColumn(keyColumn),
    ).toBeTruthy();
  });

  test("it rolls up no stale marker: the rows the split read's edges take (#11647)", () => {
    expect(viewOf(tableName)).toContain(
      `${METRIC_ROLLUP_ROWS_FROM_RAW_ROWS} GROUP BY`,
    );
  });
});

/*
 * The condition every view and the split read's edges hold the raw rows to
 * is the one every raw read leaves stale markers out by (MetricRecordedValue):
 * a row with a value or a count.
 */
describe("the rows a metric rollup rolls up (#11647)", () => {
  test("are the rows that hold a reading: a value or a count", () => {
    expect(METRIC_ROLLUP_ROWS_FROM_RAW_ROWS).toBe(
      METRIC_ROW_HAS_RECORDED_VALUE_SQL,
    );
    expect(METRIC_ROW_HAS_RECORDED_VALUE_SQL).toBe(
      "(isNotNull(value) OR isNotNull(count))",
    );
  });

  test("the hourly baseline's view leaves the stale markers out too", () => {
    expect(viewOf(AnalyticsTableName.MetricBaselineHourly)).toContain(
      `FROM MetricItemV3 WHERE ${METRIC_ROLLUP_ROWS_FROM_RAW_ROWS} GROUP BY projectId, name, primaryEntityId, day, hourOfWeek`,
    );
  });

  test("every view that reads MetricItemV3 holds its rows to the condition", () => {
    const readers: Array<string> = [];

    for (const modelType of AnalyticsModels as Array<{
      new (): AnalyticsBaseModel;
    }>) {
      for (const view of new modelType().materializedViews || []) {
        const query: string = view.query.replace(SPACES, " ");

        if (!READS_RAW_METRICS.test(query)) {
          continue;
        }

        readers.push(view.name);
        expect({
          view: view.name,
          leavesMarkersOut: query.includes(METRIC_ROLLUP_ROWS_FROM_RAW_ROWS),
        }).toEqual({ view: view.name, leavesMarkersOut: true });
      }
    }

    // The five minute rollups and the hourly baseline: none goes unread.
    expect(readers.sort()).toEqual(
      [
        "MetricBaselineHourly_mv",
        "MetricItemAggMV1mByContainer_mv",
        "MetricItemAggMV1mByHostV2_mv",
        "MetricItemAggMV1mByK8sCluster_mv",
        "MetricItemAggMV1mByService_mv",
        "MetricItemAggMV1m_mv",
      ].sort(),
    );
  });
});
