import SloMetricCounting from "../../../../Server/Utils/Slo/SloMetricCounting";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "../../../../Types/AnalyticsDatabase/MetricRecordedValue";
import ObjectID from "../../../../Types/ObjectID";
import {
  SloMetricKind,
  SloMetricQueryConfig,
} from "../../../../Utils/Slo/SloMetricSli";
import { SloRequestCountingRange } from "../../../../Utils/Slo/SloRequestSli";
import { describe, expect, test } from "@jest/globals";

/*
 * AN SLO COUNTS NO STALE MARKER (#11647).
 *
 * An SLO over a metric counts each series' growth: a cumulative counter's
 * steps between its points. A stale marker - a row with no value and no
 * count, the end of its series - was read as `ifNull(value, 0)`, a reset of
 * the counter to 0, so its next point counted the counter's whole total
 * again: a failed scrape of a service's /metrics read as a burst of every
 * request it ever served, good and bad, and an error budget burned in one
 * step. The rows a series' points are taken from are held to the condition
 * every read uses (MetricRecordedValue), for counters and histograms alike.
 * MetricServiceStaleMarkersClickhouse counts such a series against a real
 * ClickHouse.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE: ObjectID = ObjectID.generate();
const FROM: number = Date.UTC(2026, 10, 29, 10, 0, 0);
const RANGE: SloRequestCountingRange = {
  from: new Date(FROM),
  to: new Date(FROM + 15 * 60 * 1000),
};

const CONFIGS: Array<[string, SloMetricQueryConfig]> = [
  [
    "a counter",
    {
      metricName: "http_requests_total",
      kind: SloMetricKind.Counter,
      goodFilter: "@http.response.status_code:<500",
    },
  ],
  [
    "a histogram",
    {
      metricName: "http.server.request.duration",
      kind: SloMetricKind.Histogram,
      goodAtOrUnder: 0.3,
    },
  ],
];

function oneLine(statement: Statement): string {
  return statement.query.replace(/\s+/g, " ");
}

describe("SloMetricCounting and stale markers", () => {
  test.each(CONFIGS)(
    "%s's points are taken from the rows that hold a reading",
    (_name: string, config: SloMetricQueryConfig) => {
      const sql: string = oneLine(
        SloMetricCounting.buildIncreasesStatement({
          projectId: PROJECT_ID,
          serviceIds: [SERVICE],
          config,
          range: RANGE,
        }),
      );

      expect(sql).toContain(
        `AND retentionDate >= now() AND metricPointType = {`,
      );
      expect(sql).toContain(` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`);
      // Before the series are grouped: a marker is no point of any series.
      expect(sql.indexOf(METRIC_ROW_HAS_RECORDED_VALUE_SQL)).toBeLessThan(
        sql.indexOf(" GROUP BY primaryEntityId"),
      );
    },
  );

  test.each(CONFIGS)(
    "%s counted over steps and over a release check's range reads the same rows",
    (_name: string, config: SloMetricQueryConfig) => {
      for (const statement of [
        SloMetricCounting.buildCountStatement({
          projectId: PROJECT_ID,
          serviceIds: [SERVICE],
          config,
          range: RANGE,
        }),
        SloMetricCounting.buildRecentCountStatement({
          projectId: PROJECT_ID,
          serviceIds: [SERVICE],
          config,
          range: RANGE,
          serviceVersion: "1.4.2",
        }),
      ]) {
        expect(oneLine(statement)).toContain(
          ` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`,
        );
      }
    },
  );
});
