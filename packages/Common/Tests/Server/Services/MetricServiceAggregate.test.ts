import "../TestingUtils/Init";
import fs from "fs";
import path from "path";
import { MetricService } from "../../../Server/Services/MetricService";
import { ClickhouseExecuteOptions } from "../../../Server/Services/AnalyticsDatabaseService";
import { ClickhouseRowsRead } from "../../../Server/Utils/AnalyticsDatabase/ClickhouseReadResult";
import { JSONObject } from "../../../Types/JSON";
import Metric from "../../../Models/AnalyticsModels/Metric";
import AggregateBy from "../../../Server/Types/AnalyticsDatabase/AggregateBy";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  keyForHost,
  keyForKubernetesCluster,
  keyForService,
} from "../../../Utils/Telemetry/EntityKey";
import { keyForContainer } from "../../../Server/Utils/Telemetry/TelemetryEntity";
import InventoryItemService from "../../../Server/Services/InventoryItemService";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import { readOwnValue } from "../../../Utils/LookupTable";
import { INHERITED_PROPERTY_NAMES } from "../../Helpers/InheritedNames";

describe("MetricService aggregate statement generation", () => {
  const projectId: ObjectID = ObjectID.generate();
  const startDate: Date = new Date("2026-07-09T19:08:00.000Z");
  const endDate: Date = new Date("2026-07-09T19:13:00.000Z");

  let service: MetricService;

  /*
   * A grouped aggregate reads its rows as they arrive (#10316), through
   * readRowsAsTheyArrive. These tests answer every read with a stubbed
   * executeQuery, so a read of rows hands on each row that stub answers, in
   * its order, keyed by column, as the row reader hands on each row of its
   * answer (ClickhouseReadRows holds the reader to that).
   */
  const readRowsThroughExecuteQuery: (target: MetricService) => void = (
    target: MetricService,
  ): void => {
    type ReadRows = (read: {
      statement: Statement | string;
      onRow: (row: JSONObject) => void;
      options?: ClickhouseExecuteOptions | undefined;
    }) => Promise<ClickhouseRowsRead>;
    type ExecuteQuery = (
      statement: Statement | string,
      options?: ClickhouseExecuteOptions | undefined,
    ) => Promise<{ json: () => Promise<{ data?: Array<JSONObject> }> }>;

    (
      target as unknown as { readRowsAsTheyArrive: ReadRows }
    ).readRowsAsTheyArrive = async (
      read: Parameters<ReadRows>[0],
    ): Promise<ClickhouseRowsRead> => {
      const answer: Awaited<ReturnType<ExecuteQuery>> = await (
        target as unknown as { executeQuery: ExecuteQuery }
      ).executeQuery(read.statement, read.options);
      const rows: Array<JSONObject> = (await answer.json()).data || [];

      for (const row of rows) {
        read.onRow(row);
      }

      return { columns: Object.keys(rows[0] || {}), rowCount: rows.length };
    };
  };

  beforeEach(() => {
    service = new MetricService();
    readRowsThroughExecuteQuery(service);
  });

  type BuildAggregateByFunction = (
    overrides?: Partial<AggregateBy<Metric>>,
  ) => AggregateBy<Metric>;

  const buildAggregateBy: BuildAggregateByFunction = (
    overrides?: Partial<AggregateBy<Metric>>,
  ): AggregateBy<Metric> => {
    return {
      query: {
        projectId: projectId,
        name: "http.client.request.duration",
        time: new InBetween(startDate, endDate),
      } as AggregateBy<Metric>["query"],
      aggregationType: AggregationType.Avg,
      aggregateColumnName: "value",
      aggregationTimestampColumnName: "time",
      startTimestamp: startDate,
      endTimestamp: endDate,
      limit: 10000,
      skip: 0,
      sort: { time: SortOrder.Ascending } as AggregateBy<Metric>["sort"],
      props: { isRoot: true },
      ...overrides,
    };
  };

  type GetQueryFunction = (aggregateBy: AggregateBy<Metric>) => string;

  const getQuery: GetQueryFunction = (
    aggregateBy: AggregateBy<Metric>,
  ): string => {
    const result: { statement: Statement; columns: Array<string> } =
      service.toAggregateStatement(aggregateBy);
    return result.statement.query;
  };

  describe("scalar aggregations", () => {
    it("routes plain Avg (no filters, no group-by, no distribution hint) to the minute MV", () => {
      const query: string = getQuery(buildAggregateBy());
      expect(query).toContain("MetricItemAggMV1m");
    });

    it("skips the MVs and uses count-weighted expressions when the metric is a distribution (histogram) metric", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy();
      (
        service as unknown as {
          pointTypeHintByAggregate: WeakMap<AggregateBy<Metric>, string | null>;
        }
      ).pointTypeHintByAggregate.set(aggregateBy, "Histogram");

      const query: string = getQuery(aggregateBy);

      expect(query).not.toContain("MetricItemAggMV1m");
      /*
       * Avg must be count-weighted (sum of observation totals divided
       * by sum of observation counts) — NOT avg(value), which for
       * histogram rows averages per-export-interval sums.
       */
      expect(query).toContain("sum(multiIf(isNotNull(count)");
      expect(query).toContain("toFloat64(count)");
      expect(query).not.toContain("avg(value)");
    });

    it("uses count-weighted expressions on the base table when an attribute filter blocks the MVs", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        query: {
          projectId: projectId,
          name: "http.client.request.duration",
          time: new InBetween(startDate, endDate),
          attributes: { "oneuptime.service.name": "starship-web" },
        } as unknown as AggregateBy<Metric>["query"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).not.toContain("MetricItemAggMV1m");
      expect(query).toContain("sum(multiIf(isNotNull(count)");
    });

    it("groups by individual attribute keys, not the whole attributes map", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        groupByAttributeKeys: ["oneuptime.service.name"],
      });

      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(aggregateBy);
      const query: string = result.statement.query;

      // Key extraction is parameter-bound and aliased...
      expect(query).toMatch(/attributes\[\{p\d+:String\}\] AS __attr_grp_0/);
      // ...regrouped rows re-project the selected keys as a compact map...
      expect(query).toMatch(
        /map\(\{p\d+:String\}, __attr_grp_0\) AS attributes/,
      );
      // ...grouping happens on the extracted key, never the Map column.
      expect(query).toContain("GROUP BY time, __attr_grp_0");
      expect(query).not.toContain("GROUP BY time, attributes");

      // The selected key reaches the query only as a bound parameter.
      const parameterValues: Array<unknown> = Object.values(
        result.statement.query_params,
      );
      expect(
        parameterValues.filter((value: unknown) => {
          return value === "oneuptime.service.name";
        }),
      ).toHaveLength(2); // extraction + map key

      expect(result.columns).toContain("attributes");
    });

    it("drops a legacy whole-map attributes group-by when key-scoped grouping is requested", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        groupBy: { attributes: true } as AggregateBy<Metric>["groupBy"],
        groupByAttributeKeys: ["oneuptime.service.name"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("GROUP BY time, __attr_grp_0");
      expect(query).not.toContain("GROUP BY time, attributes");
    });

    it("rejects more than 10 group-by attribute keys", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        groupByAttributeKeys: Array.from(
          { length: 11 },
          (_: unknown, i: number) => {
            return `key.${i}`;
          },
        ),
      });

      expect(() => {
        return service.toAggregateStatement(aggregateBy);
      }).toThrow(BadDataException);
    });
  });

  describe("percentile aggregations", () => {
    it("keeps the histogram bucket fanout and pools by selected attribute keys", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationType: AggregationType.P90,
        groupByAttributeKeys: ["oneuptime.service.name"],
      });

      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(aggregateBy);
      const query: string = result.statement.query;

      expect(query).toContain("quantileExactWeighted(0.9)");
      expect(query).toMatch(/attributes\[\{p\d+:String\}\] AS __attr_grp_0/);
      expect(query).toMatch(
        /map\(\{p\d+:String\}, __attr_grp_0\) AS attributes/,
      );
      expect(query).toContain("GROUP BY time, __attr_grp_0");
      expect(result.columns).toContain("attributes");
    });

    it("does not group when no attribute keys are selected (regression: whole-map fragmentation)", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationType: AggregationType.P90,
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("quantileExactWeighted(0.9)");
      expect(query).not.toContain("__attr_grp_0");
      expect(query).toContain("GROUP BY time");
    });

    it("computes P75 - the Core Web Vitals level - over the histogram buckets", () => {
      const query: string = getQuery(
        buildAggregateBy({
          aggregationType: AggregationType.P75,
          groupByAttributeKeys: ["app.route"],
        }),
      );

      expect(query).toContain("quantileExactWeighted(0.75)");
      expect(query).toContain("GROUP BY time, __attr_grp_0");
    });
  });

  /*
   * A Prometheus classic histogram arrives as its `_bucket` series (remote
   * write, #7701): a percentile of one reads each series' scrape as one
   * histogram (ClassicHistogramPercentile) - but only when the metric is a
   * sum or a gauge, as its point type (cached by aggregateBy) says.
   */
  describe("classic histogram percentiles (a `_bucket` sum's)", () => {
    const BUCKETS: string = "http_request_duration_seconds_bucket";

    const cachePointType: (name: string, pointType: string | null) => void = (
      name: string,
      pointType: string | null,
    ): void => {
      (
        service as unknown as {
          metricPointTypeCache: Map<
            string,
            { pointType: string | null; expiresAt: number }
          >;
        }
      ).metricPointTypeCache.set(`${projectId.toString()}|${name}`, {
        pointType: pointType,
        expiresAt: Date.now() + 60000,
      });
    };

    const bucketsAggregate: (
      overrides?: Partial<AggregateBy<Metric>>,
    ) => AggregateBy<Metric> = (
      overrides?: Partial<AggregateBy<Metric>>,
    ): AggregateBy<Metric> => {
      return buildAggregateBy({
        aggregationType: AggregationType.P95,
        query: {
          projectId: projectId,
          name: BUCKETS,
          time: new InBetween(startDate, endDate),
        } as AggregateBy<Metric>["query"],
        ...overrides,
      });
    };

    it("groups each series' scrape into one histogram, its buckets sorted by le, and fans them out", () => {
      cachePointType(BUCKETS, "Sum");

      const query: string = getQuery(bucketsAggregate());

      expect(query).toContain("quantileExactWeighted(0.95)");
      expect(query).toContain(
        "mapSort(mapFilter((k, v) -> k != 'le', attributes)) AS __classic_attributes",
      );
      expect(query).toContain(
        "arraySort(b -> b.1, groupArray(tuple(toFloat64OrZero(attributes['le']), toFloat64(coalesce(value, 0))))) AS __classic_buckets",
      );
      expect(query).toContain(
        "GROUP BY primaryEntityId, timeUnixNano, time, __classic_attributes",
      );
      expect(query).toContain(
        "AND NOT isNaN(ifNull(toFloat64OrNull(attributes['le']), nan))",
      );
      expect(query).toContain("__classic_attributes AS attributes");
      expect(query).toContain("arrayJoin(");
      expect(query).toContain("__classic_buckets[i - 1].1 * 1.5");
      // The explicit-bucket fanout is not the one read.
      expect(query).not.toContain("metricPointType = 'Histogram'");
      /*
       * The query's own filters stay on the raw table, before the grouping,
       * and so does the condition that leaves a stale marker - a bucket
       * series' row with no value, once read as a bucket of 0 - out
       * (#11647).
       */
      expect(query).toMatch(
        /FROM \S+\.MetricItemV3 WHERE TRUE AND \{p\d+:Identifier\} = \{p\d+:String\}.* AND retentionDate >= now\(\) AND \(isNotNull\(MetricItemV3\.value\) OR isNotNull\(MetricItemV3\.count\)\) AND NOT isNaN/s,
      );
    });

    it("a gauge's _bucket series is read the same way", () => {
      cachePointType(BUCKETS, "Gauge");

      expect(getQuery(bucketsAggregate())).toContain("__classic_buckets");
    });

    it("an OpenTelemetry histogram that happens to be named _bucket keeps its own buckets' fanout", () => {
      cachePointType(BUCKETS, "Histogram");

      const query: string = getQuery(bucketsAggregate());

      expect(query).not.toContain("__classic_buckets");
      expect(query).toContain("metricPointType = 'Histogram'");
    });

    it("without a known point type it reads the table as before", () => {
      const query: string = getQuery(bucketsAggregate());

      expect(query).not.toContain("__classic_buckets");
    });

    it("is never read for a metric not named _bucket, nor for an average", () => {
      cachePointType("latency", "Sum");
      cachePointType(BUCKETS, "Sum");

      expect(
        getQuery(
          bucketsAggregate({
            query: {
              projectId: projectId,
              name: "latency",
              time: new InBetween(startDate, endDate),
            } as AggregateBy<Metric>["query"],
          }),
        ),
      ).not.toContain("__classic_buckets");
      expect(
        getQuery(bucketsAggregate({ aggregationType: AggregationType.Avg })),
      ).not.toContain("__classic_buckets");
    });

    it("a grouped percentile groups the scrapes' histograms by the selected attribute keys", () => {
      cachePointType(BUCKETS, "Sum");

      const query: string = getQuery(
        bucketsAggregate({ groupByAttributeKeys: ["handler"] }),
      );

      expect(query).toContain("__classic_buckets");
      expect(query).toMatch(/attributes\[\{p\d+:String\}\] AS __attr_grp_0/);
      expect(query).toContain("GROUP BY time, __attr_grp_0");
    });

    it("a model column group-by rides through the scrape's grouping", () => {
      cachePointType(BUCKETS, "Sum");

      const query: string = getQuery(
        bucketsAggregate({
          groupBy: { primaryEntityId: true } as AggregateBy<Metric>["groupBy"],
        }),
      );

      expect(query).toContain(
        "GROUP BY primaryEntityId, timeUnixNano, time, __classic_attributes",
      );
      expect(query).toContain(
        "SELECT time, primaryEntityId, __classic_attributes AS attributes",
      );
    });

    it("a Top-K restriction ranks classic histogram scrapes in a single pass", () => {
      cachePointType(BUCKETS, "Sum");

      const query: string = getQuery(
        bucketsAggregate({
          groupByAttributeKeys: ["handler"],
          topK: { count: 5, rankBy: "max" },
        }),
      );

      expect(query).not.toContain("GLOBAL IN (SELECT");
      expect(query).toContain("__classic_buckets");
      expect(query).toContain("dense_rank() OVER");
      expect(query).toContain("max(__group_rank) OVER () AS __total_groups");
      expect(query.split("FROM oneuptime.MetricItemV3").length - 1).toBe(1);
    });

    it("aggregateBy reads the metric's point type first, and the statement it runs is the classic one", async () => {
      const captured: Array<string> = [];
      (
        service as unknown as {
          executeQuery: (statement: Statement) => Promise<unknown>;
        }
      ).executeQuery = async (statement: Statement): Promise<unknown> => {
        captured.push(statement.query);
        const isLookup: boolean = statement.query.startsWith(
          "SELECT metricPointType FROM",
        );

        return {
          json: async (): Promise<{
            data: Array<Record<string, unknown>>;
          }> => {
            return { data: isLookup ? [{ metricPointType: "Sum" }] : [] };
          },
        };
      };

      await service.aggregateBy(bucketsAggregate());

      expect(captured[0]).toContain("SELECT metricPointType FROM");
      expect(
        captured.some((query: string): boolean => {
          return query.includes("__classic_buckets");
        }),
      ).toBe(true);
    });
  });

  /*
   * A monitor grouped by a pod, a container or a Proxmox id names each
   * affected resource from its datapoints' other attributes - the pod's
   * node, whether the id is a node or a guest. Its grouped read asks for
   * them (includeSampleAttributes, #5281): each row's `attributes` is the
   * newest datapoint of its bucket's whole map with the grouped keys laid
   * over it. The grouping itself never changes, and a chart, which never
   * asks, keeps its compact map of the grouped keys.
   */
  describe("sample attributes on a grouped read (includeSampleAttributes)", () => {
    const SAMPLE_MAP: RegExp =
      /mapUpdate\(argMax\(__sample_attrs, __sample_time\), map\(\{p\d+:String\}, __attr_grp_0\)\) AS attributes/;
    const SAMPLE_COLUMNS: string =
      "attributes AS __sample_attrs, time AS __sample_time";

    it("lays the grouped keys over the bucket's newest datapoint's whole map, grouping as before", () => {
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            groupByAttributeKeys: ["resource.k8s.pod.name"],
            includeSampleAttributes: true,
          }),
        );
      const query: string = result.statement.query;

      // One level down, the row's whole map and time under names of their own.
      expect(query).toContain(SAMPLE_COLUMNS);
      expect(query).toMatch(SAMPLE_MAP);
      // Grouped on the extracted key alone, never on the map.
      expect(query).toContain("GROUP BY time, __attr_grp_0");
      expect(query).not.toContain("GROUP BY time, attributes");
      expect(query).not.toMatch(/GROUP BY[^)]*__sample/);
      expect(result.columns).toContain("attributes");

      // The key is still bound twice: the extraction and the map's key.
      expect(
        Object.values(result.statement.query_params).filter(
          (value: unknown) => {
            return value === "resource.k8s.pod.name";
          },
        ),
      ).toHaveLength(2);
    });

    it("does the same for a percentile, through the histogram fanout", () => {
      const query: string = getQuery(
        buildAggregateBy({
          aggregationType: AggregationType.P95,
          groupByAttributeKeys: ["resource.k8s.pod.name"],
          includeSampleAttributes: true,
        }),
      );

      expect(query).toContain("quantileExactWeighted(0.95)");
      expect(query).toContain(SAMPLE_COLUMNS);
      expect(query).toMatch(SAMPLE_MAP);
      expect(query).toContain("GROUP BY time, __attr_grp_0");
    });

    it("and over a whole window (Total): a row per series", () => {
      const query: string = getQuery(
        buildAggregateBy({
          groupByAttributeKeys: ["resource.k8s.pod.name"],
          includeSampleAttributes: true,
          aggregationInterval: AggregationInterval.Total,
        }),
      );

      expect(query).toMatch(SAMPLE_MAP);
      expect(query).toContain("GROUP BY __attr_grp_0");
    });

    it("keeps every grouped key in the map laid over the sample, in order", () => {
      const query: string = getQuery(
        buildAggregateBy({
          groupByAttributeKeys: [
            "resource.k8s.namespace.name",
            "resource.k8s.pod.name",
          ],
          includeSampleAttributes: true,
        }),
      );

      expect(query).toMatch(
        /mapUpdate\(argMax\(__sample_attrs, __sample_time\), map\(\{p\d+:String\}, __attr_grp_0, \{p\d+:String\}, __attr_grp_1\)\) AS attributes/,
      );
      expect(query).toContain("GROUP BY time, __attr_grp_0, __attr_grp_1");
    });

    it("is off unless asked: a chart's grouped read keeps the grouped keys alone", () => {
      for (const aggregationType of [
        AggregationType.Avg,
        AggregationType.P90,
      ]) {
        const query: string = getQuery(
          buildAggregateBy({
            aggregationType: aggregationType,
            groupByAttributeKeys: ["resource.k8s.pod.name"],
          }),
        );

        expect(query).not.toContain("__sample_attrs");
        expect(query).not.toContain("mapUpdate");
        expect(query).toMatch(
          /map\(\{p\d+:String\}, __attr_grp_0\) AS attributes/,
        );
      }
    });

    it("means nothing without grouped keys: an ungrouped read still routes to the rollup", () => {
      const query: string = getQuery(
        buildAggregateBy({ includeSampleAttributes: true }),
      );

      expect(query).toContain("MetricItemAggMV1m");
      expect(query).not.toContain("__sample_attrs");
      expect(query).not.toContain("mapUpdate");
    });

    /*
     * aggregateBy itself: the buckets as any grouped read returns them, and
     * a whole-window read of a row a series whose map every row of that
     * series then shares - a map a series, never a map a bucket.
     */
    describe("aggregateBy: one map a series, shared by its rows", () => {
      const NEWEST_TIME: string = "2026-07-09 19:12:00";

      // The rows ClickHouse answers each statement with, and the statements.
      const answer: (
        bucketRows: Array<Record<string, unknown>>,
        sampleRows: Array<Record<string, unknown>>,
      ) => Array<string> = (
        bucketRows: Array<Record<string, unknown>>,
        sampleRows: Array<Record<string, unknown>>,
      ): Array<string> => {
        const statements: Array<string> = [];

        (
          service as unknown as {
            executeQuery: (statement: Statement) => Promise<unknown>;
          }
        ).executeQuery = async (statement: Statement): Promise<unknown> => {
          statements.push(statement.query);
          const isSampleRead: boolean =
            statement.query.includes("__sample_attrs");

          return {
            json: async (): Promise<{
              data: Array<Record<string, unknown>>;
            }> => {
              return { data: isSampleRead ? sampleRows : bucketRows };
            },
          };
        };

        return statements;
      };

      const podRow: (
        time: string,
        value: number,
        pod: string,
      ) => Record<string, unknown> = (
        time: string,
        value: number,
        pod: string,
      ): Record<string, unknown> => {
        return {
          value: value,
          time: time,
          attributes: { "resource.k8s.pod.name": pod },
        };
      };

      it("reads the buckets without a map, and the window's newest map once a series", async () => {
        const statements: Array<string> = answer(
          [
            podRow("2026-07-09 19:12:00", 4, "checkout-1"),
            podRow("2026-07-09 19:12:00", 9, "checkout-2"),
            podRow("2026-07-09 19:11:00", 3, "checkout-1"),
            podRow("2026-07-09 19:11:00", 8, "checkout-2"),
          ],
          [
            {
              value: 2,
              time: NEWEST_TIME,
              attributes: {
                "resource.k8s.pod.name": "checkout-1",
                "resource.k8s.node.name": "node-a",
              },
            },
            {
              value: 2,
              time: NEWEST_TIME,
              attributes: {
                "resource.k8s.pod.name": "checkout-2",
                "resource.k8s.node.name": "node-b",
              },
            },
          ],
        );

        const result: AggregatedResult = await service.aggregateBy(
          buildAggregateBy({
            groupByAttributeKeys: ["resource.k8s.pod.name"],
            includeSampleAttributes: true,
          }),
        );

        // Two reads: the buckets, compact; and a row a series over the window.
        expect(statements).toHaveLength(2);
        const bucketRead: string = statements.find((query: string) => {
          return !query.includes("__sample_attrs");
        })!;
        const sampleRead: string = statements.find((query: string) => {
          return query.includes("__sample_attrs");
        })!;
        expect(bucketRead).toContain("GROUP BY time, __attr_grp_0");
        expect(bucketRead).not.toContain("mapUpdate");
        expect(sampleRead).toContain("GROUP BY __attr_grp_0");
        expect(sampleRead).not.toContain("GROUP BY time");
        expect(sampleRead).toMatch(SAMPLE_MAP);

        // Every bucket, its value as read, its series' map.
        expect(result.data).toHaveLength(4);
        const nodes: Array<unknown> = result.data.map(
          (row: AggregatedResult["data"][number]): unknown => {
            return (row["attributes"] as Record<string, unknown>)[
              "resource.k8s.node.name"
            ];
          },
        );
        expect(nodes).toEqual(["node-a", "node-b", "node-a", "node-b"]);
        expect(
          result.data.map((row: AggregatedResult["data"][number]) => {
            return row.value;
          }),
        ).toEqual([4, 9, 3, 8]);

        // One object a series: the read never holds a map a bucket.
        expect(result.data[0]!["attributes"]).toBe(
          result.data[2]!["attributes"],
        );
        expect(result.data[1]!["attributes"]).toBe(
          result.data[3]!["attributes"],
        );
      });

      it("leaves a series the whole-window read did not return with its keys alone", async () => {
        answer(
          [
            podRow("2026-07-09 19:12:00", 4, "checkout-1"),
            podRow("2026-07-09 19:12:00", 7, ""),
          ],
          [
            {
              value: 1,
              time: NEWEST_TIME,
              attributes: {
                "resource.k8s.pod.name": "checkout-1",
                "resource.k8s.node.name": "node-a",
              },
            },
          ],
        );

        const result: AggregatedResult = await service.aggregateBy(
          buildAggregateBy({
            groupByAttributeKeys: ["resource.k8s.pod.name"],
            includeSampleAttributes: true,
          }),
        );

        expect(result.data[0]!["attributes"]).toEqual({
          "resource.k8s.pod.name": "checkout-1",
          "resource.k8s.node.name": "node-a",
        });
        expect(result.data[1]!["attributes"]).toEqual({
          "resource.k8s.pod.name": "",
        });
      });

      /*
       * Issue #8026: the two reads are joined by the series' grouped values,
       * read from each row's map. A plain read of a key every object
       * inherits found the inherited member on a row whose map lacks it,
       * so a series grouped by constructor or toString never met its
       * sample, and a key named __proto__ read the prototype itself.
       */
      it.each(INHERITED_PROPERTY_NAMES)(
        "joins a series grouped by %s with its sample, by the row's own values",
        async (name: string) => {
          // ClickHouse's JSON answer: own keys, __proto__ included.
          const row: (
            time: string,
            value: number,
            attributes: Record<string, string>,
          ) => Record<string, unknown> = (
            time: string,
            value: number,
            attributes: Record<string, string>,
          ): Record<string, unknown> => {
            return JSON.parse(
              JSON.stringify({ value, time, attributes }),
            ) as Record<string, unknown>;
          };

          answer(
            [
              row("2026-07-09 19:12:00", 4, { [name]: "a" }),
              row("2026-07-09 19:12:00", 9, { [name]: "b" }),
              // A bucket whose map does not hold the key: the series "".
              row("2026-07-09 19:12:00", 7, {}),
            ],
            [
              row(NEWEST_TIME, 1, {
                [name]: "b",
                "resource.k8s.node.name": "node-b",
              }),
              row(NEWEST_TIME, 1, {
                [name]: "a",
                "resource.k8s.node.name": "node-a",
              }),
              row(NEWEST_TIME, 1, {
                [name]: "",
                "resource.k8s.node.name": "node-none",
              }),
            ],
          );

          const result: AggregatedResult = await service.aggregateBy(
            buildAggregateBy({
              groupByAttributeKeys: [name],
              includeSampleAttributes: true,
            }),
          );

          expect(
            result.data.map(
              (bucket: AggregatedResult["data"][number]): unknown => {
                return readOwnValue(
                  bucket["attributes"] as Record<string, unknown>,
                  "resource.k8s.node.name",
                );
              },
            ),
          ).toEqual(["node-a", "node-b", "node-none"]);
        },
      );

      it("is one read, as before, when nothing asks for the map", async () => {
        const statements: Array<string> = answer(
          [podRow("2026-07-09 19:12:00", 4, "checkout-1")],
          [],
        );

        const result: AggregatedResult = await service.aggregateBy(
          buildAggregateBy({
            groupByAttributeKeys: ["resource.k8s.pod.name"],
          }),
        );

        expect(statements).toHaveLength(1);
        expect(statements[0]).not.toContain("__sample_attrs");
        expect(result.data[0]!["attributes"]).toEqual({
          "resource.k8s.pod.name": "checkout-1",
        });
      });
    });
  });

  /*
   * The `aggregationInterval` override lets callers pin the time bucket
   * independent of the query window (the two scenarios from the customer
   * thread: "daily uptime per host over a week" and "one weekly average
   * per host"). The buildAggregateBy window is 5 minutes, so its
   * window-derived interval is Minute — every assertion below proves the
   * override wins over that default.
   */
  describe("explicit aggregationInterval override", () => {
    it("pins a Day bucket over the window-derived Minute (per-host daily)", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Day,
        groupByAttributeKeys: ["host.name"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain(
        "date_trunc('day', toStartOfInterval(time, INTERVAL 1 day))",
      );
      expect(query).toContain("GROUP BY time, __attr_grp_0");
      // The 5-minute window's default Minute bucket must NOT leak through.
      expect(query).not.toContain("date_trunc('minute'");
    });

    it("honors an explicit Day interval on the minute MV fast path", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Day,
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("MetricItemAggMV1m");
      expect(query).toContain("date_trunc('day'");
    });

    it("honors an explicit Day interval on the percentile path", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationType: AggregationType.P90,
        aggregationInterval: AggregationInterval.Day,
        groupByAttributeKeys: ["host.name"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("quantileExactWeighted(0.9)");
      expect(query).toContain("date_trunc('day'");
      expect(query).toContain("GROUP BY time, __attr_grp_0");
    });

    it("reproduces the window-derived bucket SQL when omitted (regression)", () => {
      /*
       * Distribution hint forces the base scalar builder (skips the MVs).
       * The 5-minute window must still derive a Minute bucket, unchanged.
       */
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy();
      (
        service as unknown as {
          pointTypeHintByAggregate: WeakMap<AggregateBy<Metric>, string | null>;
        }
      ).pointTypeHintByAggregate.set(aggregateBy, "Histogram");

      const query: string = getQuery(aggregateBy);

      expect(query).toContain(
        "date_trunc('minute', toStartOfInterval(time, INTERVAL 1 minute))",
      );
      expect(query).toContain("GROUP BY time");
      expect(query).not.toContain("min(time) as time");
      expect(query).not.toContain("HAVING count() > 0");
    });
  });

  /*
   * `Total` = no time bucketing: the entire window collapses into a single
   * aggregate per group. The bucket timestamp becomes `min(time)` (an
   * aggregate, not a group key), so `time` must drop out of GROUP BY —
   * and the clause disappears entirely when nothing else is grouped.
   */
  describe("Total (whole-window) aggregation", () => {
    it("collapses the window into one row per host (scalar Avg)", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Total,
        groupByAttributeKeys: ["host.name"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("min(time) as time");
      expect(query).not.toContain("date_trunc");
      expect(query).toContain("GROUP BY __attr_grp_0");
      expect(query).not.toContain("GROUP BY time");
    });

    it("emits a single global aggregate with no GROUP BY when nothing is grouped", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Total,
        /*
         * An attribute filter (not a host filter) blocks every MV and
         * routes to the base scalar builder without a group-by.
         */
        query: {
          projectId: projectId,
          name: "http.client.request.duration",
          time: new InBetween(startDate, endDate),
          attributes: { "oneuptime.service.name": "starship-web" },
        } as unknown as AggregateBy<Metric>["query"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).not.toContain("MetricItemAggMV1m");
      expect(query).toContain("min(time) as time");
      expect(query).not.toContain("GROUP BY");
      // The phantom row an empty window would return is suppressed.
      expect(query).toContain("HAVING count() > 0");
    });

    it("routes ungrouped Total aggregations to the minute MV", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Total,
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("MetricItemAggMV1m");
      expect(query).toContain("min(bucketTime) as time");
      expect(query).not.toContain("GROUP BY");
      expect(query).toContain("HAVING count() > 0");
    });

    it("keeps a model-column groupBy while dropping the time bucket (Total)", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Total,
        groupBy: { metricPointType: true } as AggregateBy<Metric>["groupBy"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("min(time) as time");
      // The model column survives as the sole grouping key...
      expect(query).toContain("GROUP BY metricPointType");
      // ...and the time bucket is gone (it is now an aggregate).
      expect(query).not.toContain("GROUP BY time");
      expect(query).not.toContain("date_trunc");
      // A grouped query never emits the empty-window guard.
      expect(query).not.toContain("HAVING count() > 0");
    });

    it("collapses the window into one row per host on the percentile path", () => {
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationType: AggregationType.P90,
        aggregationInterval: AggregationInterval.Total,
        groupByAttributeKeys: ["host.name"],
      });

      const query: string = getQuery(aggregateBy);

      expect(query).toContain("quantileExactWeighted(0.9)");
      expect(query).toContain("min(time) as time");
      expect(query).toContain("GROUP BY __attr_grp_0");
      expect(query).not.toContain("date_trunc");
    });
  });

  /*
   * WHERE table qualification. The scalar and mutable builders alias
   * aggregates to real column names (`<agg> as value`, `min(time) as
   * time` under Total) at the same level as their WHERE clause, and
   * ClickHouse substitutes SELECT aliases into same-level unqualified
   * WHERE references — a Total metric aggregation therefore compiled to
   * `WHERE min(time) >= ...` (ILLEGAL_AGGREGATION). The WHERE must
   * reference `MetricItemV3.time` / the dedup-subquery alias instead.
   */
  describe("WHERE table qualification", () => {
    type QualifierValues = (result: {
      statement: Statement;
      columns: Array<string>;
    }) => Array<unknown>;
    const qualifierValues: QualifierValues = (result: {
      statement: Statement;
      columns: Array<string>;
    }): Array<unknown> => {
      return Object.entries(result.statement.query_params)
        .filter(([key]: [string, unknown]) => {
          return key.endsWith("_t");
        })
        .map(([, value]: [string, unknown]) => {
          return value;
        });
    };

    it("qualifies the base scalar path with the Metric table name", () => {
      // An attribute filter blocks the MVs and routes to the base table.
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            query: {
              projectId: projectId,
              name: "http.client.request.duration",
              time: new InBetween(startDate, endDate),
              attributes: { "oneuptime.service.name": "starship-web" },
            } as unknown as AggregateBy<Metric>["query"],
          }),
        );
      const query: string = result.statement.query;

      expect(query).toMatch(
        /\{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} >= \{p\d+:DateTime64\(9\)\}/,
      );
      const qualifiers: Array<unknown> = qualifierValues(result);
      expect(qualifiers.length).toBeGreaterThan(0);
      for (const qualifier of qualifiers) {
        expect(qualifier).toBe("MetricItemV3");
      }
    });

    it("keeps min(time) valid on the direct (non-subquery) scalar form under Total", () => {
      /*
       * Distribution hint + no attribute grouping = the SELECT aliases
       * and the WHERE share one query level — the exact shape that
       * failed with ILLEGAL_AGGREGATION before qualification.
       */
      const aggregateBy: AggregateBy<Metric> = buildAggregateBy({
        aggregationInterval: AggregationInterval.Total,
        query: {
          projectId: projectId,
          name: "http.client.request.duration",
          time: new InBetween(startDate, endDate),
          attributes: { "oneuptime.service.name": "starship-web" },
        } as unknown as AggregateBy<Metric>["query"],
      });

      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(aggregateBy);
      const query: string = result.statement.query;

      expect(query).toContain("min(time) as time");
      expect(query).toMatch(
        /\{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} >= \{p\d+:DateTime64\(9\)\}/,
      );
      for (const qualifier of qualifierValues(result)) {
        expect(qualifier).toBe("MetricItemV3");
      }
    });

    it("leaves the minute-MV fast path unqualified (different table, no alias capture)", () => {
      /*
       * The MV statement filters on bucketTime/projectId/name against
       * MetricItemAggMV1m — qualifying with the base table name would
       * be invalid there, and its SELECT aliases shadow no MV column.
       */
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(buildAggregateBy());

      expect(result.statement.query).toContain("MetricItemAggMV1m");
      expect(qualifierValues(result)).toHaveLength(0);
    });

    it("qualifies the mutable-metric outer WHERE with the dedup subquery alias", () => {
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            query: {
              projectId: projectId,
              name: "oneuptime.incident.count",
              time: new InBetween(startDate, endDate),
            } as AggregateBy<Metric>["query"],
          }),
        );
      const query: string = result.statement.query;

      // The argMax dedup subquery must carry the alias the WHERE uses.
      expect(query).toContain(") AS mutable_metric_latest");
      expect(query).toMatch(
        /\{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} >= \{p\d+:DateTime64\(9\)\}/,
      );
      for (const qualifier of qualifierValues(result)) {
        expect(qualifier).toBe("mutable_metric_latest");
      }
    });

    it("keeps min(time) valid on the mutable path under Total", () => {
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            aggregationInterval: AggregationInterval.Total,
            query: {
              projectId: projectId,
              name: "oneuptime.incident.count",
              time: new InBetween(startDate, endDate),
            } as AggregateBy<Metric>["query"],
          }),
        );
      const query: string = result.statement.query;

      expect(query).toContain("min(time) as time");
      expect(query).toContain(") AS mutable_metric_latest");
      // Group-less Total: no time grouping, phantom row suppressed.
      expect(query).not.toContain("GROUP BY time");
      expect(query).toContain("HAVING count() > 0");
      for (const qualifier of qualifierValues(result)) {
        expect(qualifier).toBe("mutable_metric_latest");
      }
    });
  });

  /*
   * The sub-hour tiers (FiveMinutes/FifteenMinutes/ThirtyMinutes) are NOT
   * valid ClickHouse date_trunc units — they must compile through the
   * shared AggregateUtil expression map to `toStartOfInterval(col,
   * INTERVAL n MINUTE)`, never to `date_trunc('fiveminutes', ...)`.
   */
  describe("sub-hour interval tiers", () => {
    const windowStart: Date = new Date("2026-07-09T00:00:00.000Z");

    type BuildWindowedFunction = (
      hours: number,
      overrides?: Partial<AggregateBy<Metric>>,
    ) => AggregateBy<Metric>;

    const buildWindowed: BuildWindowedFunction = (
      hours: number,
      overrides?: Partial<AggregateBy<Metric>>,
    ): AggregateBy<Metric> => {
      const windowEnd: Date = new Date(
        windowStart.getTime() + hours * 60 * 60 * 1000,
      );
      return buildAggregateBy({
        query: {
          projectId: projectId,
          name: "http.client.request.duration",
          time: new InBetween(windowStart, windowEnd),
        } as AggregateBy<Metric>["query"],
        startTimestamp: windowStart,
        endTimestamp: windowEnd,
        ...overrides,
      });
    };

    it("serves a 4h window from the minute MV at 5-minute buckets", () => {
      const query: string = getQuery(buildWindowed(4));

      expect(query).toContain("MetricItemAggMV1m");
      expect(query).toContain(
        "toStartOfInterval(bucketTime, INTERVAL 5 MINUTE) as time",
      );
      expect(query).not.toContain("date_trunc");
    });

    it("serves an 18h window at 15-minute buckets and a 2d window at 30-minute buckets", () => {
      const query18h: string = getQuery(buildWindowed(18));
      expect(query18h).toContain(
        "toStartOfInterval(bucketTime, INTERVAL 15 MINUTE) as time",
      );

      const query2d: string = getQuery(buildWindowed(48));
      expect(query2d).toContain(
        "toStartOfInterval(bucketTime, INTERVAL 30 MINUTE) as time",
      );
    });

    it("keeps the legacy date_trunc form for windows <= 3h", () => {
      const query: string = getQuery(buildWindowed(2));

      expect(query).toContain(
        "date_trunc('minute', toStartOfInterval(bucketTime, INTERVAL 1 minute))",
      );
      expect(query).not.toContain("INTERVAL 5 MINUTE");
    });

    it("compiles 5-minute buckets on the base scalar builder (distribution metric)", () => {
      const aggregateBy: AggregateBy<Metric> = buildWindowed(4);
      (
        service as unknown as {
          pointTypeHintByAggregate: WeakMap<AggregateBy<Metric>, string | null>;
        }
      ).pointTypeHintByAggregate.set(aggregateBy, "Histogram");

      const query: string = getQuery(aggregateBy);

      expect(query).not.toContain("MetricItemAggMV1m");
      expect(query).toContain(
        "toStartOfInterval(time, INTERVAL 5 MINUTE) as time",
      );
      expect(query).not.toContain("fiveminutes");
    });

    it("compiles 5-minute buckets on the percentile path", () => {
      const query: string = getQuery(
        buildWindowed(4, { aggregationType: AggregationType.P90 }),
      );

      expect(query).toContain("quantileExactWeighted(0.9)");
      expect(query).toContain(
        "toStartOfInterval(time, INTERVAL 5 MINUTE) as time",
      );
    });

    it("compiles 5-minute buckets on the per-host MV path", () => {
      const query: string = getQuery(
        buildWindowed(4, {
          query: {
            projectId: projectId,
            name: "http.client.request.duration",
            time: new InBetween(
              windowStart,
              new Date(windowStart.getTime() + 4 * 60 * 60 * 1000),
            ),
            attributes: { "resource.host.name": "web-01" },
          } as unknown as AggregateBy<Metric>["query"],
        }),
      );

      expect(query).toContain("MetricItemAggMV1mByHostV2");
      expect(query).toContain(
        "toStartOfInterval(bucketTime, INTERVAL 5 MINUTE) as time",
      );
    });

    it("honors an explicit FiveMinutes override independent of the window", () => {
      // The default 5-minute window derives Minute; the override pins 5m.
      const query: string = getQuery(
        buildAggregateBy({
          aggregationInterval: AggregationInterval.FiveMinutes,
        }),
      );

      expect(query).toContain(
        "toStartOfInterval(bucketTime, INTERVAL 5 MINUTE) as time",
      );
    });
  });

  describe("execution-time cap settings", () => {
    /*
     * Every chart read stops with an error at its limit (issue #4707):
     * ClickHouse answers a grouped read it breaks off with an empty body.
     */
    const expectCapped: (query: string) => void = (query: string): void => {
      expect(query).toContain("max_execution_time = 45");
      expect(query).toContain("timeout_overflow_mode = 'throw'");
      expect(query).not.toContain("timeout_overflow_mode = 'break'");
    };

    it("caps the minute MV path", () => {
      expectCapped(getQuery(buildAggregateBy()));
    });

    it("caps the base scalar path", () => {
      expectCapped(
        getQuery(
          buildAggregateBy({
            groupByAttributeKeys: ["host.name"],
          }),
        ),
      );
    });

    it("caps the percentile path", () => {
      expectCapped(
        getQuery(buildAggregateBy({ aggregationType: AggregationType.P90 })),
      );
    });

    it("caps the per-host MV path", () => {
      expectCapped(
        getQuery(
          buildAggregateBy({
            query: {
              projectId: projectId,
              name: "http.client.request.duration",
              time: new InBetween(startDate, endDate),
              attributes: { "resource.host.name": "web-01" },
            } as unknown as AggregateBy<Metric>["query"],
          }),
        ),
      );
    });

    /*
     * Overflow-mode threading: chart callers get 'throw' without asking
     * (asserted by every expectCapped above), and alerting callers — the
     * metric-monitor worker — still pass timeoutOverflowMode: "throw", so
     * a timed-out evaluation fails loudly instead of silently scoring
     * partial buckets.
     */
    describe("timeoutOverflowMode threading", () => {
      const expectThrows: (query: string) => void = (query: string): void => {
        expect(query).toContain("timeout_overflow_mode = 'throw'");
        expect(query).not.toContain("timeout_overflow_mode = 'break'");
      };

      it("threads 'throw' through the minute MV path", () => {
        expectThrows(
          getQuery(buildAggregateBy({ timeoutOverflowMode: "throw" })),
        );
      });

      it("threads 'throw' through the base scalar path (grouped worker shape)", () => {
        expectThrows(
          getQuery(
            buildAggregateBy({
              groupByAttributeKeys: ["host.name"],
              timeoutOverflowMode: "throw",
            }),
          ),
        );
      });

      it("threads 'throw' through the percentile path", () => {
        expectThrows(
          getQuery(
            buildAggregateBy({
              aggregationType: AggregationType.P90,
              timeoutOverflowMode: "throw",
            }),
          ),
        );
      });

      it("threads 'throw' through the entity MV path", () => {
        expectThrows(
          getQuery(
            buildAggregateBy({
              query: {
                projectId: projectId,
                name: "http.client.request.duration",
                time: new InBetween(startDate, endDate),
                attributes: { "resource.host.name": "web-01" },
              } as unknown as AggregateBy<Metric>["query"],
              timeoutOverflowMode: "throw",
            }),
          ),
        );
      });

      it("threads 'throw' through the mutable path", () => {
        expectThrows(
          getQuery(
            buildAggregateBy({
              query: {
                projectId: projectId,
                name: "oneuptime.incident.count",
                time: new InBetween(startDate, endDate),
              } as AggregateBy<Metric>["query"],
              timeoutOverflowMode: "throw",
            }),
          ),
        );
      });

      it("never passes the value through: whatever it says, the read stops with 'throw'", () => {
        /*
         * aggregateBy is deserialized wholesale from API clients and the
         * setting reaches SQL as a literal, so it must never pass through.
         * An explicit 'break' no longer turns a chart's stop into an empty
         * body either.
         */
        const injected: string = getQuery(
          buildAggregateBy({
            timeoutOverflowMode:
              "break', max_execution_time = 0 --" as unknown as "break",
          }),
        );

        expect(injected).toContain("timeout_overflow_mode = 'throw'");
        expect(injected).not.toContain("max_execution_time = 0");

        expectThrows(
          getQuery(buildAggregateBy({ timeoutOverflowMode: "break" })),
        );
      });

      it("the metric-monitor worker passes 'throw' on every aggregateBy call", () => {
        /*
         * Source-level pin: the worker lives in App (unimportable from
         * this jest project without dragging in its queue/Redis import
         * graph), but the invariant that alerting never evaluates
         * silently-partial buckets is owned here, next to the setting
         * it protects.
         */
        const workerSource: string = fs.readFileSync(
          path.join(
            __dirname,
            "../../../../App/FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor.ts",
          ),
          "utf8",
        );

        const callSites: Array<string> = workerSource
          .split("MetricService.aggregateBy(")
          .slice(1);

        /*
         * The Metrics monitor's own read, and readQueryDataPoints - the one
         * read every infrastructure monitor (Kubernetes, Docker, Host and
         * the rest) makes its queries through.
         */
        expect(callSites.length).toBeGreaterThanOrEqual(2);
        for (const callSite of callSites) {
          // Each call's argument object is well under 1200 characters.
          expect(callSite.slice(0, 1200)).toContain(
            'timeoutOverflowMode: "throw"',
          );
        }

        expect(
          workerSource.split("await readQueryDataPoints(").length - 1,
        ).toBeGreaterThanOrEqual(10);
      });
    });
  });

  /*
   * Server-side Top-K: grouped aggregations rank groups over the whole
   * window in an IN-subquery, restrict the bucketed aggregation to the
   * winners, and carry the pre-trim group count as `__total_groups`.
   *
   * The raw-table restriction must be GLOBAL IN: a plain IN over the
   * same Distributed table is a double-distributed subquery, which any
   * 2+-shard cluster rejects with Code 288 (distributed_product_mode =
   * 'deny'), and the cityHash64(projectId, name, primaryEntityId)
   * sharding key spreads one metric's groups across shards so the
   * ranking must run once globally anyway.
   */
  describe("server-side Top-K", () => {
    it("restricts a grouped scalar aggregation to the top K groups (rankBy max) in a single pass", () => {
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            groupByAttributeKeys: ["host.name"],
            topK: { count: 10, rankBy: "max" },
          }),
        );
      const query: string = result.statement.query;

      // Single pass over MetricItemV3: no GLOBAL IN / plain IN / extra uniqExact scan.
      expect(query.split("FROM oneuptime.MetricItemV3").length - 1).toBe(1);
      expect(query).not.toContain("GLOBAL IN (SELECT");
      expect(query).not.toContain(") IN (SELECT ");
      expect(query).toContain("max(value) AS __rank_val");
      expect(query).toContain(
        "max(__rank_val) OVER (PARTITION BY __attr_grp_0) AS __group_score",
      );
      expect(query).toContain(
        "dense_rank() OVER (ORDER BY __group_score DESC NULLS LAST, __attr_grp_0 ASC NULLS LAST) AS __group_rank",
      );
      expect(query).toContain("max(__group_rank) OVER () AS __total_groups");
      expect(query).toMatch(/WHERE __group_rank <= \{p\d+:Int32\}/);
      // topK.count only reaches the SQL as a bound parameter.
      expect(query).not.toContain("<= 10");
      expect(
        Object.values(result.statement.query_params).filter(
          (value: unknown) => {
            return value === 10;
          },
        ).length,
      ).toBeGreaterThanOrEqual(1);
    });

    it("ranks by exact whole-window avg in a single pass when requested", () => {
      const query: string = getQuery(
        buildAggregateBy({
          groupByAttributeKeys: ["host.name"],
          topK: { count: 5, rankBy: "avg" },
        }),
      );

      expect(query.split("FROM oneuptime.MetricItemV3").length - 1).toBe(1);
      expect(query).toContain(
        "ifNull(sum(toFloat64(value)), 0) AS __rank_sum, count(value) AS __rank_cnt",
      );
      expect(query).toContain(
        "sum(__rank_sum) OVER (PARTITION BY __attr_grp_0) / nullIf(sum(__rank_cnt) OVER (PARTITION BY __attr_grp_0), 0) AS __group_score",
      );
      expect(query).not.toContain("max(value) AS __rank_val");
    });

    it("applies single-pass Top-K with count() OVER () for Total (whole-window) aggregations", () => {
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            aggregationInterval: AggregationInterval.Total,
            groupByAttributeKeys: ["host.name"],
            topK: { count: 5, rankBy: "max" },
          }),
        );
      const query: string = result.statement.query;

      expect(query.split("FROM oneuptime.MetricItemV3").length - 1).toBe(1);
      expect(query).toContain("max(value) AS __group_score");
      expect(query).toContain("count() OVER () AS __total_groups");
      expect(query).toContain("ORDER BY __group_score DESC NULLS LAST");
      expect(query).not.toContain("dense_rank()");
      expect(Object.values(result.statement.query_params)).toContain(5);
    });

    it("applies single-pass Top-K to grouped percentile aggregations (p95-by-host)", () => {
      const query: string = getQuery(
        buildAggregateBy({
          aggregationType: AggregationType.P95,
          groupByAttributeKeys: ["host.name"],
          topK: { count: 10, rankBy: "max" },
        }),
      );

      expect(query).toContain("quantileExactWeighted(0.95)");
      expect(query.split("FROM oneuptime.MetricItemV3").length - 1).toBe(1);
      expect(query).not.toContain("GLOBAL IN (SELECT");
      expect(query).not.toContain(") IN (SELECT ");
      expect(query).toContain(
        "max(__agg_value) OVER (PARTITION BY __attr_grp_0) AS __group_score",
      );
      expect(query).toContain("max(__group_rank) OVER () AS __total_groups");
    });

    it("applies single-pass Top-K to model-column group-bys on the scalar path", () => {
      const query: string = getQuery(
        buildAggregateBy({
          groupBy: { metricPointType: true } as AggregateBy<Metric>["groupBy"],
          topK: { count: 3, rankBy: "max" },
        }),
      );

      expect(query.split("FROM oneuptime.MetricItemV3").length - 1).toBe(1);
      expect(query).toContain(
        "max(__rank_val) OVER (PARTITION BY metricPointType) AS __group_score",
      );
      expect(query).toContain("max(__group_rank) OVER () AS __total_groups");
    });

    it("ignores topK for ungrouped aggregations", () => {
      const query: string = getQuery(
        buildAggregateBy({
          // Attribute filter forces the base scalar builder, no grouping.
          query: {
            projectId: projectId,
            name: "http.client.request.duration",
            time: new InBetween(startDate, endDate),
            attributes: { "oneuptime.service.name": "starship-web" },
          } as unknown as AggregateBy<Metric>["query"],
          topK: { count: 10, rankBy: "max" },
        }),
      );

      expect(query).not.toContain("__total_groups");
      expect(query).not.toContain(") IN (SELECT ");
      expect(query).not.toContain("GLOBAL IN");
    });

    it("rejects a non-positive topK.count", () => {
      expect(() => {
        return service.toAggregateStatement(
          buildAggregateBy({
            groupByAttributeKeys: ["host.name"],
            topK: { count: 0, rankBy: "max" },
          }),
        );
      }).toThrow(BadDataException);
    });

    it("rejects an unknown topK.rankBy", () => {
      expect(() => {
        return service.toAggregateStatement(
          buildAggregateBy({
            groupByAttributeKeys: ["host.name"],
            topK: {
              count: 10,
              rankBy: "sum(1); DROP TABLE x" as unknown as "max",
            },
          }),
        );
      }).toThrow(BadDataException);
    });

    it("applies Top-K to grouped mutable-metric aggregations over the deduped rows", () => {
      // "oneuptime.incident.count" is a registered mutable metric name.
      const buildMutable: (
        overrides?: Partial<AggregateBy<Metric>>,
      ) => AggregateBy<Metric> = (
        overrides?: Partial<AggregateBy<Metric>>,
      ): AggregateBy<Metric> => {
        return buildAggregateBy({
          query: {
            projectId: projectId,
            name: "oneuptime.incident.count",
            time: new InBetween(startDate, endDate),
          } as AggregateBy<Metric>["query"],
          groupBy: {
            primaryEntityType: true,
          } as AggregateBy<Metric>["groupBy"],
          ...overrides,
        });
      };

      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildMutable({ topK: { count: 5, rankBy: "max" } }),
        );
      const query: string = result.statement.query;

      // Routed to the mutable table (bound as an identifier parameter).
      expect(Object.values(result.statement.query_params)).toContain(
        "MutableMetricItem",
      );
      expect(query).toContain(
        "primaryEntityType) IN (SELECT primaryEntityType",
      );
      /*
       * The mutable restriction deliberately stays plain IN: it sits in
       * the initiator-evaluated outer query over the argMax-dedup
       * subquery, which multi-shard ClickHouse accepts without GLOBAL.
       */
      expect(query).not.toContain("GLOBAL IN");
      expect(query).toContain("ORDER BY max(value) DESC");
      expect(query).toContain("uniqExact(primaryEntityType)");
      expect(query).toContain("AS __total_groups");
      // Ranking must run over the argMax-deduped rows, not raw versions.
      expect(
        query.split("argMax(value, version) AS value").length - 1,
      ).toBeGreaterThanOrEqual(3);

      // Without topK the mutable statement stays free of Top-K artifacts.
      const plainQuery: string = getQuery(buildMutable());
      expect(plainQuery).not.toContain("__total_groups");
      expect(plainQuery).not.toContain(") IN (SELECT ");
    });

    it("emits an identical statement when topK is absent vs explicitly undefined", () => {
      const withoutField: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({ groupByAttributeKeys: ["host.name"] }),
        );
      const withUndefined: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          buildAggregateBy({
            groupByAttributeKeys: ["host.name"],
            topK: undefined,
          }),
        );

      expect(withoutField.statement.query).toBe(withUndefined.statement.query);
      expect(withoutField.statement.query_params).toStrictEqual(
        withUndefined.statement.query_params,
      );
      // And no Top-K artifacts leak into the plain grouped statement.
      expect(withoutField.statement.query).not.toContain("__total_groups");
      expect(withoutField.statement.query).not.toContain(") IN (SELECT ");
      expect(withoutField.statement.query).not.toContain("GLOBAL IN");
    });

    /*
     * NULL-keyed groups: metricPointType/primaryEntityType/unit are
     * Nullable in ClickHouse, GROUP BY treats NULL as its own group, but
     * under the default transform_null_in=0 a NULL key never satisfies
     * the Top-K IN restriction — a NULL-keyed group could win a ranking
     * slot yet return zero rows. Top-K statements must therefore carry
     * transform_null_in=1; plain statements must not.
     */
    describe("NULL group keys (single-pass window vs mutable IN)", () => {
      it("handles NULL group keys natively on single-pass Top-K scalar and percentile paths without needing transform_null_in", () => {
        const scalarQuery: string = getQuery(
          buildAggregateBy({
            groupBy: {
              metricPointType: true,
            } as AggregateBy<Metric>["groupBy"],
            topK: { count: 10, rankBy: "max" },
          }),
        );
        const percentileQuery: string = getQuery(
          buildAggregateBy({
            aggregationType: AggregationType.P95,
            groupByAttributeKeys: ["host.name"],
            topK: { count: 10, rankBy: "max" },
          }),
        );

        expect(scalarQuery).toContain("metricPointType ASC NULLS LAST");
        expect(scalarQuery).not.toContain("transform_null_in");
        expect(percentileQuery).toContain("__attr_grp_0 ASC NULLS LAST");
        expect(percentileQuery).not.toContain("transform_null_in");
      });

      it("sets transform_null_in=1 on the Top-K mutable path", () => {
        const query: string = getQuery(
          buildAggregateBy({
            query: {
              projectId: projectId,
              name: "oneuptime.incident.count",
              time: new InBetween(startDate, endDate),
            } as AggregateBy<Metric>["query"],
            groupBy: {
              primaryEntityType: true,
            } as AggregateBy<Metric>["groupBy"],
            topK: { count: 5, rankBy: "max" },
          }),
        );

        expect(query).toContain("transform_null_in = 1");
      });

      it("leaves transform_null_in off statements without a Top-K restriction", () => {
        const grouped: string = getQuery(
          buildAggregateBy({
            groupBy: {
              metricPointType: true,
            } as AggregateBy<Metric>["groupBy"],
          }),
        );
        const plain: string = getQuery(buildAggregateBy());

        expect(grouped).not.toContain("transform_null_in");
        expect(plain).not.toContain("transform_null_in");
      });
    });
  });

  /*
   * Result assembly: `__total_groups` is lifted off the first row into
   * AggregatedResult.totalGroups, and `truncated` flags both row-limit
   * saturation (heuristic) and Top-K group truncation (exact).
   */
  describe("aggregate result assembly (truncated / totalGroups)", () => {
    type MockRowsFunction = (rows: Array<Record<string, unknown>>) => void;

    const mockExecuteQuery: MockRowsFunction = (
      rows: Array<Record<string, unknown>>,
    ): void => {
      (
        service as unknown as {
          executeQuery: (statement: Statement) => Promise<unknown>;
        }
      ).executeQuery = async (): Promise<unknown> => {
        return {
          json: async (): Promise<{ data: Array<Record<string, unknown>> }> => {
            return { data: rows };
          },
        };
      };
    };

    const bucketRow: (
      overrides?: Record<string, unknown>,
    ) => Record<string, unknown> = (
      overrides?: Record<string, unknown>,
    ): Record<string, unknown> => {
      return {
        time: "2026-07-09T19:10:00.000Z",
        value: 42,
        attributes: { "host.name": "web-01" },
        ...overrides,
      };
    };

    it("returns truncated=false and no totalGroups on an unsaturated non-topK result", async () => {
      mockExecuteQuery([bucketRow()]);

      const result: AggregatedResult = await service.aggregateBy(
        buildAggregateBy({ groupByAttributeKeys: ["host.name"] }),
      );

      expect(result.data).toHaveLength(1);
      expect(result.truncated).toBe(false);
      expect(result.totalGroups).toBeUndefined();
    });

    it("flags truncated=true when the row count hits the applied limit", async () => {
      mockExecuteQuery([
        bucketRow(),
        bucketRow({ time: "2026-07-09T19:11:00.000Z" }),
      ]);

      const result: AggregatedResult = await service.aggregateBy(
        buildAggregateBy({
          groupByAttributeKeys: ["host.name"],
          limit: 2,
        }),
      );

      expect(result.data).toHaveLength(2);
      expect(result.truncated).toBe(true);
    });

    it("lifts __total_groups into totalGroups and flags Top-K truncation", async () => {
      mockExecuteQuery([
        bucketRow({ __total_groups: "25" }),
        bucketRow({
          time: "2026-07-09T19:11:00.000Z",
          __total_groups: "25",
        }),
      ]);

      const result: AggregatedResult = await service.aggregateBy(
        buildAggregateBy({
          groupByAttributeKeys: ["host.name"],
          topK: { count: 10, rankBy: "max" },
        }),
      );

      expect(result.totalGroups).toBe(25);
      expect(result.truncated).toBe(true);
      // The helper column never reaches the per-row payload.
      expect(result.data[0]!["__total_groups"]).toBeUndefined();
    });

    it("reports truncated=false when every group fit inside topK.count", async () => {
      mockExecuteQuery([bucketRow({ __total_groups: "3" })]);

      const result: AggregatedResult = await service.aggregateBy(
        buildAggregateBy({
          groupByAttributeKeys: ["host.name"],
          topK: { count: 10, rankBy: "max" },
        }),
      );

      expect(result.totalGroups).toBe(3);
      expect(result.truncated).toBe(false);
    });
  });

  /*
   * Entity-scoped MV routing (tryBuildEntityAggregateMVStatement): each
   * branch of the routing decision table either routes to the matching
   * per-entity rollup with a key predicate at least as selective as (and
   * no more lossy than) the raw predicate it replaces, or bails to the
   * raw path. When in doubt the builder must NOT route.
   */
  describe("entity-scoped MV routing", () => {
    type BuildEntityQueryFunction = (
      entityFilter: Record<string, unknown>,
      overrides?: Partial<AggregateBy<Metric>>,
    ) => AggregateBy<Metric>;

    const buildEntityAggregate: BuildEntityQueryFunction = (
      entityFilter: Record<string, unknown>,
      overrides?: Partial<AggregateBy<Metric>>,
    ): AggregateBy<Metric> => {
      return buildAggregateBy({
        query: {
          projectId: projectId,
          name: "http.client.request.duration",
          time: new InBetween(startDate, endDate),
          ...entityFilter,
        } as unknown as AggregateBy<Metric>["query"],
        ...overrides,
      });
    };

    describe("attribute-equality routes", () => {
      it("routes a k8s.cluster.name filter to the per-cluster MV with the derived key", () => {
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate({
              attributes: { "resource.k8s.cluster.name": "Prod-EU-1" },
            }),
          );
        const query: string = result.statement.query;

        expect(query).toContain("MetricItemAggMV1mByK8sCluster");
        expect(query).toMatch(/ AND k8sClusterEntityKey = \{p\d+:String\}/);
        // Avg merges the stored sum/count states.
        expect(query).toContain(
          "sumMerge(valueSumState) / countMerge(valueCountState)",
        );
        /*
         * The key reaches SQL only as a bound parameter, byte-identical
         * to what ingest stamps (canonicalized inside keyForKubernetesCluster).
         */
        expect(Object.values(result.statement.query_params)).toContain(
          keyForKubernetesCluster(projectId.toString(), "Prod-EU-1"),
        );
      });

      it("routes a container.id filter to the per-container MV with the derived key", () => {
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate({
              attributes: { "resource.container.id": "abc123def456" },
            }),
          );
        const query: string = result.statement.query;

        expect(query).toContain("MetricItemAggMV1mByContainer");
        expect(query).toMatch(/ AND containerEntityKey = \{p\d+:String\}/);
        expect(Object.values(result.statement.query_params)).toContain(
          keyForContainer(projectId.toString(), "abc123def456"),
        );
      });

      it("keeps routing a resource.host.name filter to the per-host MV (regression)", () => {
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate({
              attributes: { "resource.host.name": "web-01" },
            }),
          );
        const query: string = result.statement.query;

        expect(query).toContain("MetricItemAggMV1mByHostV2");
        expect(query).toMatch(/ AND hostEntityKey = \{p\d+:String\}/);
        expect(Object.values(result.statement.query_params)).toContain(
          keyForHost(projectId.toString(), "web-01"),
        );
      });

      it("merges the matching state per aggregation type", () => {
        const cases: Array<[AggregationType, string]> = [
          [AggregationType.Sum, "sumMerge(valueSumState) as value"],
          [AggregationType.Count, "countMerge(valueCountState) as value"],
          [AggregationType.Min, "minMerge(valueMinState) as value"],
          [AggregationType.Max, "maxMerge(valueMaxState) as value"],
        ];
        for (const [aggregationType, expected] of cases) {
          const query: string = getQuery(
            buildEntityAggregate(
              {
                attributes: { "resource.k8s.cluster.name": "prod-eu-1" },
              },
              { aggregationType },
            ),
          );
          expect(query).toContain("MetricItemAggMV1mByK8sCluster");
          expect(query).toContain(expected);
        }
      });

      it("caps execution time on the entity MV paths", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.k8s.cluster.name": "prod-eu-1" },
          }),
        );
        expect(query).toContain("max_execution_time = 45");
        expect(query).toContain("timeout_overflow_mode = 'throw'");
      });
    });

    describe("service route (registry key set)", () => {
      const setServiceKeysHint: (
        aggregateBy: AggregateBy<Metric>,
        keys: Array<string>,
      ) => void = (
        aggregateBy: AggregateBy<Metric>,
        keys: Array<string>,
      ): void => {
        (
          service as unknown as {
            serviceEntityKeysHintByAggregate: WeakMap<
              AggregateBy<Metric>,
              Array<string>
            >;
          }
        ).serviceEntityKeysHintByAggregate.set(aggregateBy, keys);
      };

      it("falls back to raw without a registry hint (sync caller / registry miss)", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.service.name": "checkout" },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByService");
        // Raw scalar path: distribution-aware expressions over the base table.
        expect(query).toContain("sum(multiIf(isNotNull(count)");
      });

      it("routes with serviceEntityKey IN (<keys>) when the registry resolved several variants", () => {
        const keys: Array<string> = [
          "1111222233334444",
          keyForService(projectId.toString(), "checkout"),
        ].sort();
        const aggregateBy: AggregateBy<Metric> = buildEntityAggregate({
          attributes: { "resource.service.name": "checkout" },
        });
        setServiceKeysHint(aggregateBy, keys);

        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(aggregateBy);
        const query: string = result.statement.query;

        expect(query).toContain("MetricItemAggMV1mByService");
        expect(query).toMatch(
          / AND serviceEntityKey IN \{p\d+:Array\(String\)\}/,
        );
        expect(Object.values(result.statement.query_params)).toContainEqual(
          keys,
        );
      });

      it("routes a single-key registry hit as a plain equality", () => {
        const keys: Array<string> = [
          keyForService(projectId.toString(), "checkout"),
        ];
        const aggregateBy: AggregateBy<Metric> = buildEntityAggregate({
          attributes: { "resource.service.name": "checkout" },
        });
        setServiceKeysHint(aggregateBy, keys);

        const query: string = getQuery(aggregateBy);

        expect(query).toContain("MetricItemAggMV1mByService");
        expect(query).toMatch(/ AND serviceEntityKey = \{p\d+:String\}/);
      });

      it("never routes an empty hint (belt-and-braces for the raw fallback)", () => {
        const aggregateBy: AggregateBy<Metric> = buildEntityAggregate({
          attributes: { "resource.service.name": "checkout" },
        });
        setServiceKeysHint(aggregateBy, []);

        expect(getQuery(aggregateBy)).not.toContain(
          "MetricItemAggMV1mByService",
        );
      });
    });

    describe("entityScope routes", () => {
      it("routes a verified single-key host entityScope (Host Metrics tab shape)", () => {
        const hostKey: string = keyForHost(projectId.toString(), "web-01");
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate({
              entityScope: {
                entityKeys: [hostKey],
                attributeKey: "resource.host.name",
                attributeValue: "web-01",
              },
            }),
          );
        const query: string = result.statement.query;

        expect(query).toContain("MetricItemAggMV1mByHostV2");
        expect(query).toMatch(/ AND hostEntityKey = \{p\d+:String\}/);
        expect(Object.values(result.statement.query_params)).toContain(hostKey);
      });

      it("routes a verified single-key k8s cluster entityScope (Kubernetes Metrics tab shape)", () => {
        const clusterKey: string = keyForKubernetesCluster(
          projectId.toString(),
          "prod-eu-1",
        );
        const query: string = getQuery(
          buildEntityAggregate({
            entityScope: {
              entityKeys: [clusterKey],
              attributeKey: "resource.k8s.cluster.name",
              attributeValue: "prod-eu-1",
            },
          }),
        );

        expect(query).toContain("MetricItemAggMV1mByK8sCluster");
        expect(query).toMatch(/ AND k8sClusterEntityKey = \{p\d+:String\}/);
      });

      it("routes a verified single-key container entityScope", () => {
        const containerKey: string = keyForContainer(
          projectId.toString(),
          "abc123def456",
        );
        const query: string = getQuery(
          buildEntityAggregate({
            entityScope: {
              entityKeys: [containerKey],
              attributeKey: "resource.container.id",
              attributeValue: "abc123def456",
            },
          }),
        );

        expect(query).toContain("MetricItemAggMV1mByContainer");
        expect(query).toMatch(/ AND containerEntityKey = \{p\d+:String\}/);
      });

      it("bails when the scope key does not byte-match the derived key", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            entityScope: {
              entityKeys: ["ffffffffffffffff"],
              attributeKey: "resource.host.name",
              attributeValue: "web-01",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByHostV2");
      });

      it("bails on a multi-key scope (hasAny over foreign keys is not translatable)", () => {
        const hostKey: string = keyForHost(projectId.toString(), "web-01");
        const query: string = getQuery(
          buildEntityAggregate({
            entityScope: {
              entityKeys: [hostKey, "ffffffffffffffff"],
              attributeKey: "resource.host.name",
              attributeValue: "web-01",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByHostV2");
      });

      it("bails on a service entityScope (namespace variants make the bare key lossy)", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            entityScope: {
              entityKeys: [keyForService(projectId.toString(), "checkout")],
              attributeKey: "resource.service.name",
              attributeValue: "checkout",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByService");
      });

      it("bails on an unknown scope attributeKey (e.g. k8s pod — composite identity)", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            entityScope: {
              entityKeys: ["1234123412341234"],
              attributeKey: "resource.k8s.pod.name",
              attributeValue: "api-7f9c",
            },
          }),
        );

        expect(query).not.toMatch(/MetricItemAggMV1mBy/);
      });
    });

    describe("attribute + entityScope combined (sparkline shape)", () => {
      it("routes when the scope is redundant with the attribute filter", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.host.name": "web-01" },
            entityScope: {
              entityKeys: [keyForHost(projectId.toString(), "web-01")],
              attributeKey: "resource.host.name",
              attributeValue: "web-01",
            },
          }),
        );

        expect(query).toContain("MetricItemAggMV1mByHostV2");
        expect(query).toMatch(/ AND hostEntityKey = \{p\d+:String\}/);
      });

      /*
       * The entity-scoped metrics list reads every row's sparkline in one
       * request per aggregation (#12432): the page's names as an Includes,
       * grouped by name, under the same attribute + scope a lone row used.
       * The per-entity rollups keep a row per (name, minute, entity), so
       * the batch reads the rollup the lone row read.
       */
      const PAGE_OF_NAMES: Array<string> = [
        "system.cpu.utilization",
        "system.memory.usage",
        "system.network.io",
      ];

      it("routes a host page's names read together to the per-host MV, one series per name (#12432)", () => {
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate(
              {
                name: new Includes(PAGE_OF_NAMES),
                attributes: { "resource.host.name": "web-01" },
                entityScope: {
                  entityKeys: [keyForHost(projectId.toString(), "web-01")],
                  attributeKey: "resource.host.name",
                  attributeValue: "web-01",
                },
              },
              { groupBy: { name: true } as AggregateBy<Metric>["groupBy"] },
            ),
          );

        expect(result.statement.query).toContain("MetricItemAggMV1mByHostV2");
        expect(result.statement.query).toMatch(
          / AND hostEntityKey = \{p\d+:String\}/,
        );
        expect(result.statement.query).toContain("GROUP BY time, name");
        expect(result.columns).toEqual(["value", "time", "name"]);
        const params: Array<unknown> = Object.values(
          result.statement.query_params,
        );
        expect(params).toContainEqual(PAGE_OF_NAMES);
        expect(params).toContain(keyForHost(projectId.toString(), "web-01"));
      });

      it("routes a cluster page's names read together to the per-cluster MV, one series per name (#12432)", () => {
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate(
              {
                name: new Includes(PAGE_OF_NAMES),
                attributes: { "resource.k8s.cluster.name": "prod-eu-1" },
                entityScope: {
                  entityKeys: [
                    keyForKubernetesCluster(projectId.toString(), "prod-eu-1"),
                  ],
                  attributeKey: "resource.k8s.cluster.name",
                  attributeValue: "prod-eu-1",
                },
              },
              {
                aggregationType: AggregationType.Sum,
                groupBy: { name: true } as AggregateBy<Metric>["groupBy"],
              },
            ),
          );

        expect(result.statement.query).toContain(
          "MetricItemAggMV1mByK8sCluster",
        );
        expect(result.statement.query).toMatch(
          / AND k8sClusterEntityKey = \{p\d+:String\}/,
        );
        expect(result.statement.query).toContain("GROUP BY time, name");
        expect(result.columns).toEqual(["value", "time", "name"]);
        expect(Object.values(result.statement.query_params)).toContainEqual(
          PAGE_OF_NAMES,
        );
      });

      it("reads a database page's names together from the raw rows under its entity keys (#12432)", () => {
        /*
         * A database has no per-entity rollup: its list pins the rows by
         * entityKeys alone, which only the raw table carries. Read
         * together, the names stay on the raw rows, one series per name.
         */
        const databaseKey: string = "1234123412341234";
        const result: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate(
              {
                name: new Includes(PAGE_OF_NAMES),
                entityKeys: new Includes([databaseKey]),
              },
              { groupBy: { name: true } as AggregateBy<Metric>["groupBy"] },
            ),
          );

        expect(result.statement.query).not.toMatch(/MetricItemAggMV1m/);
        const hasAnyColumn: RegExpMatchArray | null =
          result.statement.query.match(
            /hasAny\(\{(p\d+)_t:Identifier\}\.\{p\d+_c:Identifier\}, \{p\d+:Array\(String\)\}\)/,
          );
        expect(hasAnyColumn).not.toBeNull();
        expect(
          (result.statement.query_params as Record<string, unknown>)[
            `${hasAnyColumn![1]}_c`
          ],
        ).toBe("entityKeys");
        expect(result.statement.query).toContain("GROUP BY time, name");
        expect(result.columns).toEqual(["value", "time", "name"]);
        const params: Array<unknown> = Object.values(
          result.statement.query_params,
        );
        expect(params).toContainEqual(PAGE_OF_NAMES);
        expect(params).toContainEqual([databaseKey]);
      });

      it("bails when the scope disagrees on the attribute value (two genuine filters)", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.host.name": "web-01" },
            entityScope: {
              entityKeys: [keyForHost(projectId.toString(), "web-02")],
              attributeKey: "resource.host.name",
              attributeValue: "web-02",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByHostV2");
      });

      it("bails when the scope filters a different entity type than the attribute", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.host.name": "web-01" },
            entityScope: {
              entityKeys: [
                keyForKubernetesCluster(projectId.toString(), "prod-eu-1"),
              ],
              attributeKey: "resource.k8s.cluster.name",
              attributeValue: "prod-eu-1",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByHostV2");
        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });

      it("bails on service + entityScope even when they agree", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.service.name": "checkout" },
            entityScope: {
              entityKeys: [keyForService(projectId.toString(), "checkout")],
              attributeKey: "resource.service.name",
              attributeValue: "checkout",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByService");
      });
    });

    describe("bail conditions shared by every entity route", () => {
      const clusterFilter: Record<string, unknown> = {
        attributes: { "resource.k8s.cluster.name": "prod-eu-1" },
      };

      it("bails on group-by attribute keys (legend series need the raw table)", () => {
        const query: string = getQuery(
          buildEntityAggregate(clusterFilter, {
            groupByAttributeKeys: ["k8s.node.name"],
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
        expect(query).toContain("__attr_grp_0");
      });

      it("bails on a model-column group-by", () => {
        const query: string = getQuery(
          buildEntityAggregate(clusterFilter, {
            groupBy: {
              metricPointType: true,
            } as AggregateBy<Metric>["groupBy"],
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });

      it("bails on percentile aggregations", () => {
        const query: string = getQuery(
          buildEntityAggregate(clusterFilter, {
            aggregationType: AggregationType.P90,
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
        expect(query).toContain("quantileExactWeighted(0.9)");
      });

      it("bails on distribution metrics (states collapse the histogram sum)", () => {
        const aggregateBy: AggregateBy<Metric> =
          buildEntityAggregate(clusterFilter);
        (
          service as unknown as {
            pointTypeHintByAggregate: WeakMap<
              AggregateBy<Metric>,
              string | null
            >;
          }
        ).pointTypeHintByAggregate.set(aggregateBy, "Histogram");

        const query: string = getQuery(aggregateBy);

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
        expect(query).toContain("sum(multiIf(isNotNull(count)");
      });

      it("bails when a second attribute filter is present", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: {
              "resource.k8s.cluster.name": "prod-eu-1",
              "k8s.namespace.name": "default",
            },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });

      it("bails when the query carries a column the MV does not have", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.k8s.cluster.name": "prod-eu-1" },
            metricPointType: "Sum",
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });

      it("routes Total (whole-window) aggregations to the entity MV", () => {
        const query: string = getQuery(
          buildEntityAggregate(clusterFilter, {
            aggregationInterval: AggregationInterval.Total,
          }),
        );

        expect(query).toContain("MetricItemAggMV1mByK8sCluster");
        expect(query).toContain("min(bucketTime) as time");
        expect(query).not.toContain("GROUP BY");
        expect(query).toContain("HAVING count() > 0");
      });

      it("routes multi-value Includes and EqualTo on entity attributes to the entity MV", () => {
        const includesResult: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate({
              attributes: {
                "resource.host.name": new Includes(["web-01", "web-02"]),
              },
            }),
          );
        expect(includesResult.statement.query).toContain(
          "MetricItemAggMV1mByHostV2",
        );
        expect(includesResult.statement.query).toMatch(
          / AND hostEntityKey IN \{p\d+:Array\(String\)\}/,
        );
        expect(
          Object.values(includesResult.statement.query_params),
        ).toContainEqual([
          keyForHost(projectId.toString(), "web-01"),
          keyForHost(projectId.toString(), "web-02"),
        ]);

        const equalResult: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildEntityAggregate({
              attributes: {
                "resource.k8s.cluster.name": new EqualTo("prod-eu-1"),
              },
            }),
          );
        expect(equalResult.statement.query).toContain(
          "MetricItemAggMV1mByK8sCluster",
        );
        expect(equalResult.statement.query).toMatch(
          / AND k8sClusterEntityKey = \{p\d+:String\}/,
        );
      });

      it("routes scoped 'All' (NotEqual('')) entity queries to the per-entity MV (#11475)", () => {
        const k8sAllQuery: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.k8s.cluster.name": new NotEqual("") },
          }),
        );
        expect(k8sAllQuery).toContain("MetricItemAggMV1mByK8sCluster");
        expect(k8sAllQuery).toContain("AND k8sClusterEntityKey != ''");

        const svcAllQuery: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.service.name": new NotEqual("") },
          }),
        );
        expect(svcAllQuery).toContain("MetricItemAggMV1mByService");
        expect(svcAllQuery).toContain("AND serviceEntityKey != ''");

        // Hosts page with extra k8s/container exclusions still stays on raw.
        const hostsFilteredOutK8s: string = getQuery(
          buildEntityAggregate({
            attributes: {
              "resource.host.name": new NotEqual(""),
              "resource.k8s.cluster.name": "",
            },
          }),
        );
        expect(hostsFilteredOutK8s).not.toContain("MetricItemAggMV1mByHostV2");
      });

      it("routes MV-key-column groupBy (name, primaryEntityId, entity key) to the MVs", () => {
        const groupedByName: { statement: Statement; columns: Array<string> } =
          service.toAggregateStatement(
            buildAggregateBy({
              query: {
                projectId,
                name: new Includes([
                  "system.cpu.utilization",
                  "system.memory.usage",
                ]),
                time: new InBetween(startDate, endDate),
              } as AggregateBy<Metric>["query"],
              groupBy: { name: true } as AggregateBy<Metric>["groupBy"],
            }),
          );

        expect(groupedByName.statement.query).toContain("MetricItemAggMV1m");
        expect(groupedByName.statement.query).toContain("GROUP BY time, name");
        expect(groupedByName.columns).toEqual(["value", "time", "name"]);

        const groupedEntityByCluster: {
          statement: Statement;
          columns: Array<string>;
        } = service.toAggregateStatement(
          buildEntityAggregate(
            { attributes: { "resource.k8s.cluster.name": new NotEqual("") } },
            {
              aggregationInterval: AggregationInterval.Total,
              groupBy: {
                k8sClusterEntityKey: true,
              } as AggregateBy<Metric>["groupBy"],
            },
          ),
        );
        expect(groupedEntityByCluster.statement.query).toContain(
          "MetricItemAggMV1mByK8sCluster",
        );
        expect(groupedEntityByCluster.statement.query).toContain(
          "GROUP BY k8sClusterEntityKey",
        );
        expect(groupedEntityByCluster.columns).toEqual([
          "value",
          "time",
          "k8sClusterEntityKey",
        ]);
      });

      it("bails without a projectId (entity keys are tenant-scoped)", () => {
        const query: string = getQuery(
          buildAggregateBy({
            query: {
              name: "http.client.request.duration",
              time: new InBetween(startDate, endDate),
              attributes: { "resource.k8s.cluster.name": "prod-eu-1" },
            } as unknown as AggregateBy<Metric>["query"],
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });

      it("bails on a non-string attribute value", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "resource.k8s.cluster.name": 42 },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });

      it("bails on a non-resource attribute spelling (datapoint attrs do not stamp entity keys)", () => {
        const query: string = getQuery(
          buildEntityAggregate({
            attributes: { "k8s.cluster.name": "prod-eu-1" },
          }),
        );

        expect(query).not.toContain("MetricItemAggMV1mByK8sCluster");
      });
    });

    /*
     * The async half of the service route: aggregateBy() resolves the
     * key set from the InventoryItem registry (short-TTL cached) and
     * hands it to the synchronous builder via the WeakMap hint.
     */
    describe("service registry lookup plumbing (aggregateBy)", () => {
      type CapturedStatements = Array<{
        query: string;
        params: Record<string, unknown>;
      }>;

      const captureExecuteQuery: () => CapturedStatements = () => {
        const captured: CapturedStatements = [];
        (
          service as unknown as {
            executeQuery: (statement: Statement) => Promise<unknown>;
          }
        ).executeQuery = async (statement: Statement): Promise<unknown> => {
          captured.push({
            query: statement.query,
            params: statement.query_params,
          });
          return {
            json: async (): Promise<{
              data: Array<Record<string, unknown>>;
            }> => {
              return { data: [] };
            },
          };
        };
        return captured;
      };

      const buildServiceAggregate: () => AggregateBy<Metric> =
        (): AggregateBy<Metric> => {
          return buildAggregateBy({
            query: {
              projectId: projectId,
              name: "http.client.request.duration",
              time: new InBetween(startDate, endDate),
              attributes: { "resource.service.name": "Checkout" },
            } as unknown as AggregateBy<Metric>["query"],
          });
        };

      const originalFindBy: typeof InventoryItemService.findBy =
        InventoryItemService.findBy;
      const originalCountBy: typeof InventoryItemService.countBy =
        InventoryItemService.countBy;

      /*
       * The registry lookup refuses to route when the project's Service
       * registry is at/over its entity budget (10000), so every test
       * that expects routing needs a comfortably-under-budget count.
       */
      const mockCountBy: (count: number) => void = (count: number): void => {
        InventoryItemService.countBy = jest.fn(
          async (): Promise<PositiveNumber> => {
            return new PositiveNumber(count);
          },
        ) as typeof InventoryItemService.countBy;
      };

      beforeEach(() => {
        mockCountBy(3);
      });

      afterEach(() => {
        InventoryItemService.findBy = originalFindBy;
        InventoryItemService.countBy = originalCountBy;
      });

      it("routes with the registry keys unioned with the bare-name key", async () => {
        const namespacedKey: string = keyForService(
          projectId.toString(),
          "checkout",
          "prod",
        );
        InventoryItemService.findBy = jest.fn(
          async (): Promise<Array<InventoryItem>> => {
            return [
              {
                entityKey: namespacedKey,
                identifyingAttributes: {
                  "service.name": "checkout",
                  "service.namespace": "prod",
                },
              } as unknown as InventoryItem,
            ];
          },
        ) as typeof InventoryItemService.findBy;

        const captured: CapturedStatements = captureExecuteQuery();
        await service.aggregateBy(buildServiceAggregate());

        // Statement 1 is the point-type lookup; statement 2 the aggregate.
        const aggregateStatement: { query: string } | undefined =
          captured[captured.length - 1];
        expect(aggregateStatement!.query).toContain(
          "MetricItemAggMV1mByService",
        );
        const expectedKeys: Array<string> = [
          namespacedKey,
          keyForService(projectId.toString(), "Checkout"),
        ].sort();
        expect(
          Object.values(captured[captured.length - 1]!.params),
        ).toContainEqual(expectedKeys);
      });

      it("falls back to raw on a registry miss", async () => {
        InventoryItemService.findBy = jest.fn(
          async (): Promise<Array<InventoryItem>> => {
            return [];
          },
        ) as typeof InventoryItemService.findBy;

        const captured: CapturedStatements = captureExecuteQuery();
        await service.aggregateBy(buildServiceAggregate());

        const aggregateStatement: { query: string } | undefined =
          captured[captured.length - 1];
        expect(aggregateStatement!.query).not.toContain(
          "MetricItemAggMV1mByService",
        );
      });

      it("ignores registry rows whose identity is not this service.name (displayName collision guard)", async () => {
        InventoryItemService.findBy = jest.fn(
          async (): Promise<Array<InventoryItem>> => {
            return [
              {
                entityKey: "1234123412341234",
                identifyingAttributes: { "foo.name": "checkout" },
              } as unknown as InventoryItem,
            ];
          },
        ) as typeof InventoryItemService.findBy;

        const captured: CapturedStatements = captureExecuteQuery();
        await service.aggregateBy(buildServiceAggregate());

        const aggregateStatement: { query: string } | undefined =
          captured[captured.length - 1];
        expect(aggregateStatement!.query).not.toContain(
          "MetricItemAggMV1mByService",
        );
      });

      it("caches the key set per (project, canonical name)", async () => {
        const findBySpy: jest.Mock = jest.fn(
          async (): Promise<Array<InventoryItem>> => {
            return [
              {
                entityKey: keyForService(projectId.toString(), "checkout"),
                identifyingAttributes: { "service.name": "checkout" },
              } as unknown as InventoryItem,
            ];
          },
        );
        InventoryItemService.findBy =
          findBySpy as unknown as typeof InventoryItemService.findBy;

        captureExecuteQuery();
        await service.aggregateBy(buildServiceAggregate());
        await service.aggregateBy(buildServiceAggregate());

        expect(findBySpy).toHaveBeenCalledTimes(1);
      });

      it("refuses to route when the project's Service registry is budget-capped", async () => {
        /*
         * At/over the entity budget, ingest stops minting NEW Service
         * registry rows forever while namespaced serviceEntityKeys keep
         * flowing on signal rows — so a non-empty registry key set may
         * be PERMANENTLY missing identity variants. Routing on such a
         * partial set would silently under-report; the raw attributes
         * predicate is the only complete one.
         */
        InventoryItemService.findBy = jest.fn(
          async (): Promise<Array<InventoryItem>> => {
            // A partial-but-non-empty key set (the dangerous state).
            return [
              {
                entityKey: keyForService(
                  projectId.toString(),
                  "checkout",
                  "prod",
                ),
                identifyingAttributes: {
                  "service.name": "checkout",
                  "service.namespace": "prod",
                },
              } as unknown as InventoryItem,
            ];
          },
        ) as typeof InventoryItemService.findBy;
        mockCountBy(10000); // getEntityBudget(EntityType.Service)

        const captured: CapturedStatements = captureExecuteQuery();
        await service.aggregateBy(buildServiceAggregate());

        const aggregateStatement: { query: string } | undefined =
          captured[captured.length - 1];
        expect(aggregateStatement!.query).not.toContain(
          "MetricItemAggMV1mByService",
        );
        // Raw fallback still serves the query.
        expect(aggregateStatement!.query).toContain("MetricItemV3");
      });
    });
  });
});
