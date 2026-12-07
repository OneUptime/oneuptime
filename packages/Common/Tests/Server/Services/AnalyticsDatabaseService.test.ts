import AnalyticsDatabaseService, {
  MigrationExecuteOptions,
} from "../../../Server/Services/AnalyticsDatabaseService";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../Server/Infrastructure/ClickhouseDatabase";
import * as ClusterConfig from "../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { RowDeletionStatements } from "../../../Server/Utils/AnalyticsDatabase/RowDeletion";
import {
  SQL,
  Statement,
} from "../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../Server/Utils/Logger";
import "../TestingUtils/Init";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Route from "../../../Types/API/Route";
import AnalyticsTableEngine from "../../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableColumn from "../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import BadDataException from "../../../Types/Exception/BadDataException";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import GenericObject from "../../../Types/GenericObject";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import PositiveNumber from "../../../Types/PositiveNumber";
import ModelPermission from "../../../Server/Types/AnalyticsDatabase/ModelPermission";
import {
  describe,
  expect,
  beforeEach,
  test,
  afterEach,
  jest,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { Readable } from "stream";

describe("AnalyticsDatabaseService", () => {
  class TestModel extends AnalyticsBaseModel {
    public constructor() {
      super({
        tableName: "<table-name>",
        singularName: "<singular-name>",
        pluralName: "<plural-name>",
        tableColumns: [
          new AnalyticsTableColumn({
            key: `column_ObjectID`,
            title: "<title>",
            description: "<description>",
            required: true,
            type: TableColumnType.ObjectID,
          }),
          new AnalyticsTableColumn({
            key: `column_1`,
            title: "<title>",
            description: "<description>",
            required: false,
            type: TableColumnType.Text,
          }),
          new AnalyticsTableColumn({
            key: `column_2`,
            title: "<title>",
            description: "<description>",
            required: false,
            type: TableColumnType.Number,
          }),
        ],
        crudApiPath: new Route("route"),
        primaryKeys: ["column_ObjectID"],
        sortKeys: ["column_ObjectID"],
        partitionKey: "column_ObjectID",
        tableEngine: AnalyticsTableEngine.MergeTree,
      });
    }
  }

  let service: AnalyticsDatabaseService<TestModel>;
  beforeEach(() => {
    service = new AnalyticsDatabaseService({
      modelType: TestModel,
    });
  });

  describe("toCountStatement", () => {
    beforeEach(() => {
      service.statementGenerator.toWhereStatement = jest.fn(() => {
        return SQL`<where-statement>`;
      });
      jest.spyOn(logger, "debug").mockImplementation(() => {
        return undefined!;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("should return count statement", () => {
      const statement: Statement = service.toCountStatement({
        query: { field: "value" } as GenericObject,
        props: { prop: "test" } as GenericObject,
      });

      expect(service.statementGenerator.toWhereStatement).toBeCalledWith({
        field: "value",
      });

      expect(logger.debug).toHaveBeenCalledTimes(2);
      expect(logger.debug).toHaveBeenNthCalledWith(
        1,
        "<table-name> Count Statement",
        { tableName: "<table-name>" },
      );
      expect(logger.debug).toHaveBeenNthCalledWith(2, statement, {
        tableName: "<table-name>",
      });

      expect(statement.query).toBe(
        "SELECT\n" +
          "    count() as count\n" +
          "FROM {p0:Identifier}.{p1:Identifier}\n" +
          "WHERE TRUE <where-statement>" +
          " SETTINGS max_execution_time = 45, timeout_overflow_mode = 'break', max_memory_usage = 3221225472, max_bytes_before_external_group_by = 1610612736, max_bytes_before_external_sort = 1610612736",
      );
      expect(statement.query_params).toStrictEqual({
        p0: "oneuptime",
        p1: "<table-name>",
      });
    });

    test("optionally adds LIMIT", () => {
      const statement: Statement = service.toCountStatement({
        query: { field: "value" } as GenericObject,
        props: { prop: "test" } as GenericObject,
        limit: 123,
      });

      expect(statement.query).toBe(
        "SELECT\n" +
          "    count() as count\n" +
          "FROM {p0:Identifier}.{p1:Identifier}\n" +
          "WHERE TRUE <where-statement>\n" +
          "LIMIT {p2:Int32}\n" +
          " SETTINGS max_execution_time = 45, timeout_overflow_mode = 'break', max_memory_usage = 3221225472, max_bytes_before_external_group_by = 1610612736, max_bytes_before_external_sort = 1610612736",
      );
      expect(statement.query_params).toStrictEqual({
        p0: "oneuptime",
        p1: "<table-name>",
        p2: 123,
      });
    });

    test("optionally adds OFFSET", () => {
      const statement: Statement = service.toCountStatement({
        query: { field: "value" } as GenericObject,
        props: { prop: "test" } as GenericObject,
        skip: 123,
      });

      expect(statement.query).toBe(
        "SELECT\n" +
          "    count() as count\n" +
          "FROM {p0:Identifier}.{p1:Identifier}\n" +
          "WHERE TRUE <where-statement>\n" +
          "OFFSET {p2:Int32}\n" +
          " SETTINGS max_execution_time = 45, timeout_overflow_mode = 'break', max_memory_usage = 3221225472, max_bytes_before_external_group_by = 1610612736, max_bytes_before_external_sort = 1610612736",
      );
      expect(statement.query_params).toStrictEqual({
        p0: "oneuptime",
        p1: "<table-name>",
        p2: 123,
      });
    });
  });

  describe("toFindStatement", () => {
    beforeEach(() => {
      service.statementGenerator.toSelectStatement = jest.fn(() => {
        return {
          statement: SQL`<select-statement>`,
          columns: ["<column-1>", "<column-2>"],
        };
      });
      service.statementGenerator.toWhereStatement = jest.fn(() => {
        return SQL`<where-statement>`;
      });
      service.statementGenerator.toSortStatement = jest.fn(() => {
        return SQL`<sort-statement>`;
      });
      jest.spyOn(logger, "debug").mockImplementation(() => {
        return undefined!;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("should return find statement", () => {
      const { statement, columns } = service.toFindStatement({
        select: { columns: ["col1", "col2"] } as GenericObject,
        query: { field: "value" } as GenericObject,
        props: { prop: "test" } as GenericObject,
        sort: { field: "asc" } as GenericObject,
        limit: 123,
        skip: 234,
      });

      expect(service.statementGenerator.toSelectStatement).toBeCalledWith({
        columns: ["col1", "col2"],
      });
      expect(service.statementGenerator.toWhereStatement).toBeCalledWith({
        field: "value",
      });
      /*
       * `_id` is appended as a pagination tiebreaker so the ORDER BY is a
       * total order. See the PaginationStableSort suite below.
       */
      expect(service.statementGenerator.toSortStatement).toBeCalledWith({
        field: "asc",
        _id: "asc",
      });

      expect(jest.mocked(logger.debug)).toHaveBeenCalledTimes(2);
      expect(jest.mocked(logger.debug)).toHaveBeenNthCalledWith(
        1,
        "<table-name> Find Statement",
        { tableName: "<table-name>" },
      );
      expect(jest.mocked(logger.debug)).toHaveBeenNthCalledWith(2, statement, {
        tableName: "<table-name>",
      });

      expect(statement.query).toBe(
        "SELECT <select-statement> FROM {p0:Identifier}.{p1:Identifier} WHERE TRUE <where-statement> ORDER BY <sort-statement> LIMIT {p2:Int32} OFFSET {p3:Int32}\n" +
          "SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw', max_memory_usage = 3221225472, max_bytes_before_external_group_by = 1610612736, max_bytes_before_external_sort = 1610612736",
      );
      expect(statement.query_params).toStrictEqual({
        p0: "oneuptime",
        p1: "<table-name>",
        p2: 123, // limit
        p3: 234, // offset
      });
      expect(columns).toStrictEqual(["<column-1>", "<column-2>"]);
    });
  });

  describe("aggregateBy input validation", () => {
    beforeEach(() => {
      jest.spyOn(logger, "error").mockImplementation(() => {
        return undefined!;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    const makeAggregateBy: (overrides?: Record<string, unknown>) => any = (
      overrides: Record<string, unknown> = {},
    ): any => {
      return {
        aggregationType: AggregationType.Sum,
        aggregateColumnName: "column_2",
        aggregationTimestampColumnName: "column_ObjectID",
        startTimestamp: new Date("2024-01-01"),
        endTimestamp: new Date("2024-01-02"),
        query: {},
        limit: 10,
        skip: 0,
        props: {
          isRoot: true,
        },
        ...overrides,
      };
    };

    test("should reject invalid aggregationType (SQL injection payload)", async () => {
      await expect(
        service.aggregateBy(
          makeAggregateBy({
            aggregationType:
              "COUNT) as aggregationResult FROM system.one UNION ALL SELECT name FROM system.tables --",
          }),
        ),
      ).rejects.toThrow(BadDataException);
    });

    test("should reject invalid aggregationType (arbitrary string)", async () => {
      await expect(
        service.aggregateBy(makeAggregateBy({ aggregationType: "INVALID" })),
      ).rejects.toThrow("Invalid aggregationType");
    });

    test("should reject invalid aggregateColumnName", async () => {
      await expect(
        service.aggregateBy(
          makeAggregateBy({ aggregateColumnName: "nonexistent_column" }),
        ),
      ).rejects.toThrow("Invalid aggregateColumnName");
    });

    test("should reject SQL injection in aggregateColumnName", async () => {
      await expect(
        service.aggregateBy(
          makeAggregateBy({
            aggregateColumnName: "col); DROP TABLE logs; --",
          }),
        ),
      ).rejects.toThrow("Invalid aggregateColumnName");
    });

    test("should reject invalid aggregationTimestampColumnName", async () => {
      await expect(
        service.aggregateBy(
          makeAggregateBy({
            aggregationTimestampColumnName: "nonexistent_column",
          }),
        ),
      ).rejects.toThrow("Invalid aggregationTimestampColumnName");
    });

    test("should reject SQL injection in aggregationTimestampColumnName", async () => {
      await expect(
        service.aggregateBy(
          makeAggregateBy({
            aggregationTimestampColumnName:
              "createdAt, INTERVAL 1 hour)) as ts FROM system.one UNION ALL SELECT 1 --",
          }),
        ),
      ).rejects.toThrow("Invalid aggregationTimestampColumnName");
    });

    test("should reject an unrecognized aggregationInterval", async () => {
      await expect(
        service.aggregateBy(
          makeAggregateBy({ aggregationInterval: "NotAnInterval" }),
        ),
      ).rejects.toThrow("Invalid aggregationInterval");
    });
  });

  /*
   * The base AnalyticsDatabaseService.toAggregateStatement is what every
   * analytics model that does NOT override aggregation (Log, AuditLog, …)
   * uses. Exercise its aggregationInterval / Total GROUP BY assembly here,
   * since MetricService's own builders bypass it.
   */
  describe("toAggregateStatement aggregationInterval (base path)", () => {
    beforeEach(() => {
      jest.spyOn(logger, "debug").mockImplementation(() => {
        return undefined!;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    const makeBaseAggregateBy: (overrides?: Record<string, unknown>) => any = (
      overrides: Record<string, unknown> = {},
    ): any => {
      return {
        aggregationType: AggregationType.Sum,
        aggregateColumnName: "column_2",
        aggregationTimestampColumnName: "column_ObjectID",
        startTimestamp: new Date("2024-01-01"),
        endTimestamp: new Date("2024-01-02"),
        query: {},
        sort: { column_ObjectID: SortOrder.Ascending },
        limit: 10,
        skip: 0,
        props: { isRoot: true },
        ...overrides,
      };
    };

    test("derives the window bucket and groups by time when interval is omitted", () => {
      const query: string = service.toAggregateStatement(makeBaseAggregateBy())
        .statement.query;

      /*
       * 1-day window derives a FifteenMinutes bucket (see
       * AggregationIntervalUtil), which compiles through the shared
       * expression map — NOT via lowercasing the enum into date_trunc.
       */
      expect(query).toContain(
        "toStartOfInterval(column_ObjectID, INTERVAL 15 MINUTE) as column_ObjectID",
      );
      expect(query).not.toContain("date_trunc('fifteenminutes'");
      expect(query).toContain("GROUP BY column_ObjectID");
      expect(query).not.toContain("min(column_ObjectID)");
    });

    test("derives an Hour bucket for a 5-day window", () => {
      const query: string = service.toAggregateStatement(
        makeBaseAggregateBy({
          startTimestamp: new Date("2024-01-01"),
          endTimestamp: new Date("2024-01-06"),
        }),
      ).statement.query;

      expect(query).toContain(
        "date_trunc('hour', toStartOfInterval(column_ObjectID, INTERVAL 1 hour))",
      );
      expect(query).toContain("GROUP BY column_ObjectID");
    });

    test("Total with no group-by drops the time bucket and guards empty windows", () => {
      const query: string = service.toAggregateStatement(
        makeBaseAggregateBy({ aggregationInterval: "Total" }),
      ).statement.query;

      expect(query).toContain("min(column_ObjectID) as column_ObjectID");
      expect(query).not.toContain("date_trunc");
      expect(query).not.toContain("GROUP BY");
      expect(query).toContain("HAVING count() > 0");
    });

    test("Total with a model-column group-by keeps the column, drops the time bucket", () => {
      const query: string = service.toAggregateStatement(
        makeBaseAggregateBy({
          aggregationInterval: "Total",
          groupBy: { column_1: true },
        }),
      ).statement.query;

      expect(query).toContain("min(column_ObjectID) as column_ObjectID");
      expect(query).toContain("GROUP BY");
      // The time column must not be a grouping key under Total.
      expect(query).not.toContain("GROUP BY column_ObjectID");
      // A grouped query never needs the empty-window guard.
      expect(query).not.toContain("HAVING count() > 0");
    });

    test("table-qualifies WHERE references so SELECT aliases cannot capture them", () => {
      /*
       * Regression for the Kubernetes Costs page 500: under Total the
       * timestamp is selected as `min(col) as col`, and ClickHouse
       * substitutes that alias into same-level unqualified WHERE
       * references — `WHERE col >= ...` became
       * `WHERE min(col) >= ...` (ILLEGAL_AGGREGATION). Qualified
       * references (`table.col`) always resolve to the real column.
       */
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          makeBaseAggregateBy({
            aggregationInterval: "Total",
            groupBy: { column_1: true },
            query: { column_1: "<cluster>" },
          }),
        );
      const query: string = result.statement.query;

      expect(query).toContain("min(column_ObjectID) as column_ObjectID");
      expect(query).toMatch(
        /AND \{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} = \{p\d+:String\}/,
      );

      const params: Record<string, unknown> = result.statement.query_params;
      const qualifierEntries: Array<[string, unknown]> = Object.entries(
        params,
      ).filter(([key]: [string, unknown]) => {
        return key.endsWith("_t");
      });
      expect(qualifierEntries).toHaveLength(1);
      expect(qualifierEntries[0]![1]).toBe("<table-name>");
    });

    test("bucketed queries qualify the window filter so it reads raw timestamps", () => {
      /*
       * Before qualification the bucket alias (`date_trunc(...) as col`)
       * was substituted into WHERE, silently snapping the window edges
       * to bucket boundaries. The filter must read the real column.
       */
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          makeBaseAggregateBy({
            query: {
              column_ObjectID: new InBetween(
                new Date("2024-01-01"),
                new Date("2024-01-02"),
              ),
            },
          }),
        );
      const query: string = result.statement.query;

      expect(query).toContain("toStartOfInterval(column_ObjectID");
      // Both InBetween bounds reference the qualified real column.
      expect(query).toMatch(
        /AND \{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} >= \{p\d+:String\} AND \{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} <= \{p\d+:String\}/,
      );
      // The GROUP BY / ORDER BY keep targeting the bare bucket alias.
      expect(query).toContain("GROUP BY column_ObjectID");

      const qualifiers: Array<unknown> = Object.entries(
        result.statement.query_params,
      )
        .filter(([key]: [string, unknown]) => {
          return key.endsWith("_t");
        })
        .map(([, value]: [string, unknown]) => {
          return value;
        });
      expect(qualifiers).toStrictEqual(["<table-name>", "<table-name>"]);
    });

    test("filters on the aggregated measure column stay on the real column", () => {
      /*
       * `sum(column_2) as column_2` shadows the measure column too — a
       * WHERE on it would otherwise also become an aggregate reference.
       */
      const result: { statement: Statement; columns: Array<string> } =
        service.toAggregateStatement(
          makeBaseAggregateBy({
            query: { column_2: new GreaterThan(5) },
          }),
        );
      const query: string = result.statement.query;

      expect(query).toContain("sum(column_2) as column_2");
      expect(query).toMatch(
        /AND \{p\d+_t:Identifier\}\.\{p\d+_c:Identifier\} > \{p\d+:Int32\}/,
      );
    });
  });

  describe("toDeleteStatement", () => {
    beforeEach(() => {
      service.statementGenerator.toWhereStatement = jest.fn(() => {
        return SQL`<where-statement>`;
      });
      jest.spyOn(logger, "debug").mockImplementation(() => {
        return undefined!;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("should return delete statement", () => {
      const statements: RowDeletionStatements = service.toDeleteStatement({
        query: { field: "value" } as GenericObject,
        props: { prop: "test" } as GenericObject,
      });

      expect(service.statementGenerator.toWhereStatement).toBeCalledWith({
        field: "value",
      });

      expect(logger.debug).toHaveBeenCalledTimes(2);
      expect(logger.debug).toHaveBeenNthCalledWith(
        1,
        "<table-name> Delete Statement",
        { tableName: "<table-name>" },
      );
      expect(logger.debug).toHaveBeenNthCalledWith(2, statements.lightweight, {
        tableName: "<table-name>",
      });

      /*
       * Cluster mode: both statements go to the local table, dispatched ON
       * CLUSTER (ClickHouse takes no DELETE on a Distributed table). The
       * lightweight DELETE marks the rows; the ALTER ... DELETE mutation,
       * for a table that refuses it, rewrites their parts (#12235).
       */
      expect(statements.table).toBe("oneuptime.<table-name>Local");
      expect(statements.lightweight.query).toBe(
        "DELETE FROM {p0:Identifier}.{p1:Identifier} ON CLUSTER 'oneuptime' WHERE TRUE <where-statement>",
      );
      expect(statements.mutation.query).toBe(
        "ALTER TABLE {p0:Identifier}.{p1:Identifier} ON CLUSTER 'oneuptime' DELETE WHERE TRUE <where-statement>",
      );

      for (const statement of [statements.lightweight, statements.mutation]) {
        expect(statement.query_params).toStrictEqual({
          p0: "oneuptime",
          p1: "<table-name>Local",
        });
      }
    });
  });

  /*
   * Per-call exec options (clickhouse_settings + query_id) added for the
   * telemetry V3 backfill engine — long INSERT...SELECT statements need
   * HTTP progress-header keepalive, dedup tokens and deterministic query
   * ids per call. Must be strictly additive: option-less calls keep the
   * exact pre-existing exec/query payload.
   */
  /*
   * Required-field validation. A required column is satisfied by any present
   * value (including the boolean `false`); only null/undefined triggers a
   * default-fill or a "<field> is required" error. This is regression coverage
   * for the boolean branch that previously rejected every required Boolean
   * column (both true and false), which made models like MutableMetric — whose
   * `isDeleted` tombstone flag is a required Boolean — impossible to insert.
   */
  describe("checkRequiredFields", () => {
    class RequiredFieldsModel extends AnalyticsBaseModel {
      public constructor() {
        super({
          tableName: "<required-fields-table>",
          singularName: "<singular-name>",
          pluralName: "<plural-name>",
          tableColumns: [
            new AnalyticsTableColumn({
              key: "requiredText",
              title: "<title>",
              description: "<description>",
              required: true,
              type: TableColumnType.Text,
            }),
            new AnalyticsTableColumn({
              key: "requiredBoolWithDefault",
              title: "<title>",
              description: "<description>",
              required: true,
              type: TableColumnType.Boolean,
              defaultValue: false,
            }),
          ],
          crudApiPath: new Route("route"),
          primaryKeys: ["requiredText"],
          sortKeys: ["requiredText"],
          partitionKey: "requiredText",
          tableEngine: AnalyticsTableEngine.MergeTree,
        });
      }

      /*
       * checkRequiredFields reads columns via property accessors, so the model
       * must expose getters/setters that delegate to get/setColumnValue (real
       * analytics models do the same for every column).
       */
      public get requiredText(): string | undefined {
        return this.getColumnValue("requiredText") as string | undefined;
      }
      public set requiredText(v: string | undefined) {
        this.setColumnValue("requiredText", v);
      }
      public get requiredBoolWithDefault(): boolean | undefined {
        return this.getColumnValue("requiredBoolWithDefault") as
          | boolean
          | undefined;
      }
      public set requiredBoolWithDefault(v: boolean | undefined) {
        this.setColumnValue("requiredBoolWithDefault", v);
      }
    }

    let requiredFieldsService: AnalyticsDatabaseService<RequiredFieldsModel>;

    beforeEach(() => {
      requiredFieldsService = new AnalyticsDatabaseService({
        modelType: RequiredFieldsModel,
      });
    });

    // Build a model with every required column satisfied except as overridden.
    const buildModel: (
      overrides?: (model: RequiredFieldsModel) => void,
    ) => RequiredFieldsModel = (
      overrides?: (model: RequiredFieldsModel) => void,
    ): RequiredFieldsModel => {
      const model: RequiredFieldsModel = new RequiredFieldsModel();
      // _id and createdAt are required on the base model and carry no default.
      model.setColumnValue("_id", ObjectID.generate());
      model.setColumnValue("createdAt", OneUptimeDate.getCurrentDate());
      model.setColumnValue("requiredText", "value");
      if (overrides) {
        overrides(model);
      }
      return model;
    };

    const check: (model: RequiredFieldsModel) => RequiredFieldsModel = (
      model: RequiredFieldsModel,
    ): RequiredFieldsModel => {
      return (requiredFieldsService as any).checkRequiredFields(model);
    };

    test("accepts a required boolean set to false (regression)", () => {
      const model: RequiredFieldsModel = buildModel(
        (m: RequiredFieldsModel): void => {
          m.setColumnValue("requiredBoolWithDefault", false);
        },
      );

      expect(() => {
        return check(model);
      }).not.toThrow();
      expect(model.getColumnValue("requiredBoolWithDefault")).toBe(false);
    });

    test("accepts a required boolean set to true", () => {
      const model: RequiredFieldsModel = buildModel(
        (m: RequiredFieldsModel): void => {
          m.setColumnValue("requiredBoolWithDefault", true);
        },
      );

      expect(() => {
        return check(model);
      }).not.toThrow();
      expect(model.getColumnValue("requiredBoolWithDefault")).toBe(true);
    });

    test("fills the default when a required boolean is unset", () => {
      const model: RequiredFieldsModel = buildModel();

      expect(() => {
        return check(model);
      }).not.toThrow();
      expect(model.getColumnValue("requiredBoolWithDefault")).toBe(false);
    });

    test("throws when a required column without a default is missing", () => {
      const model: RequiredFieldsModel = new RequiredFieldsModel();
      model.setColumnValue("_id", ObjectID.generate());
      model.setColumnValue("createdAt", OneUptimeDate.getCurrentDate());
      model.setColumnValue("requiredBoolWithDefault", false);
      // requiredText (required, no default) intentionally left unset.

      expect(() => {
        return check(model);
      }).toThrow(BadDataException);
      expect(() => {
        return check(model);
      }).toThrow("requiredText is required");
    });
  });

  /*
   * countBy parses the count() aggregate out of ClickHouse's JSON response.
   * Whether that UInt64 arrives as a JSON string or a JSON number depends on
   * the server's output_format_json_quote_64bit_integers setting — quoted
   * (string) was the default until ClickHouse 25.x flipped it to numbers.
   * A string-only typeof check silently read every count as 0 on modern
   * servers, which made telemetry monitors (Logs / Traces / Exceptions)
   * never meet their count-threshold criteria — monitors stuck "Operational"
   * forever. These tests pin the parsing for both wire formats and every
   * degraded-response shape.
   */
  describe("countBy result parsing", () => {
    let checkReadPermissionMock: jest.Mock;

    const mockCountResponse: (response: unknown) => void = (
      response: unknown,
    ): void => {
      jest.spyOn(service, "executeQuery").mockResolvedValue({
        json: () => {
          return Promise.resolve(response);
        },
      } as never);
    };

    beforeEach(() => {
      checkReadPermissionMock = jest
        .spyOn(ModelPermission, "checkReadPermission")
        .mockImplementation((_modelType: unknown, query: unknown) => {
          return Promise.resolve({
            query,
            select: null,
          } as never);
        }) as unknown as jest.Mock;
      jest.spyOn(logger, "debug").mockImplementation(() => {
        return undefined!;
      });
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined!;
      });
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    const countBy: () => Promise<number> = async (): Promise<number> => {
      const result: PositiveNumber = await service.countBy({
        query: {},
        props: { isRoot: true },
      });
      return result.toNumber();
    };

    test("parses count returned as a JSON number (ClickHouse >= 25.x default)", async () => {
      mockCountResponse({ data: [{ count: 42 }] });
      expect(await countBy()).toBe(42);
    });

    test("parses count returned as a JSON string (quoted 64-bit integers)", async () => {
      mockCountResponse({ data: [{ count: "42" }] });
      expect(await countBy()).toBe(42);
    });

    test("parses a numeric zero count as 0", async () => {
      mockCountResponse({ data: [{ count: 0 }] });
      expect(await countBy()).toBe(0);
    });

    test("parses a string zero count as 0", async () => {
      mockCountResponse({ data: [{ count: "0" }] });
      expect(await countBy()).toBe(0);
    });

    test("parses a count of 1 — the smallest value that can cross a monitor threshold", async () => {
      // The default log-monitor offline criteria is "Log Count >= 1".
      mockCountResponse({ data: [{ count: 1 }] });
      expect(await countBy()).toBe(1);
    });

    test("parses a large count", async () => {
      mockCountResponse({ data: [{ count: "6718284" }] });
      expect(await countBy()).toBe(6718284);
    });

    test("defaults to 0 when the response has no data field", async () => {
      mockCountResponse({});
      expect(await countBy()).toBe(0);
    });

    test("defaults to 0 when the data array is empty", async () => {
      mockCountResponse({ data: [] });
      expect(await countBy()).toBe(0);
    });

    test("defaults to 0 when the row has no count key", async () => {
      mockCountResponse({ data: [{ other: 5 }] });
      expect(await countBy()).toBe(0);
    });

    test("defaults to 0 when the count value is null", async () => {
      mockCountResponse({ data: [{ count: null }] });
      expect(await countBy()).toBe(0);
    });

    test("defaults to 0 (with a warning) when the response body is unparseable", async () => {
      /*
       * The default count runs with timeout_overflow_mode='break', which
       * answers a count it broke off with an empty body — json() then
       * rejects. The default count degrades to 0, as its callers (monitor
       * thresholds) have always read it; an exact count throws instead
       * (AnalyticsDatabaseServiceExactCount).
       */
      jest.spyOn(service, "executeQuery").mockResolvedValue({
        json: () => {
          return Promise.reject(new Error("truncated response"));
        },
      } as never);
      expect(await countBy()).toBe(0);
      expect(logger.warn).toHaveBeenCalled();
    });

    test("uses the permission-checked query for the count statement", async () => {
      mockCountResponse({ data: [{ count: 7 }] });

      // Must be a real model column: the where-statement compiler rejects unknown keys.
      const rewrittenQuery: GenericObject = { column_1: "tenant-scoped" };
      checkReadPermissionMock.mockImplementation(() => {
        return Promise.resolve({
          query: rewrittenQuery,
          select: null,
        } as never);
      });

      const toCountStatementSpy: jest.Mock = jest.spyOn(
        service,
        "toCountStatement",
      ) as unknown as jest.Mock;

      await countBy();

      expect(toCountStatementSpy).toHaveBeenCalledWith(
        expect.objectContaining({ query: rewrittenQuery }),
      );
    });
  });

  describe("execute / executeQuery per-call options", () => {
    let exec: ReturnType<typeof jest.fn>;
    let command: ReturnType<typeof jest.fn>;
    let query: ReturnType<typeof jest.fn>;

    beforeEach(() => {
      exec = jest.fn(() => {
        return Promise.resolve({ stream: Readable.from(["an answer"]) });
      });
      command = jest.fn(() => {
        return Promise.resolve({});
      });
      query = jest.fn(() => {
        return Promise.resolve({});
      });
      (service as any).database = {};
      (service as any).databaseClient = { exec, command, query };
    });

    /*
     * execute() sends what it always sent, through client.command(), which
     * reads the answer to its end and so gives the connection back
     * (AnalyticsExecuteReleasesConnection).
     */
    test("execute threads clickhouse settings and query id into client.command", async () => {
      await service.execute("INSERT INTO Foo SELECT 1", {
        clickhouseSettings: {
          insert_deduplication_token: "v3copy:Foo:1:202601",
          send_progress_in_http_headers: 1,
        },
        queryId: "v3copy:Foo:1:202601:123",
      });

      expect(command).toHaveBeenCalledWith({
        query: "INSERT INTO Foo SELECT 1",
        query_params: undefined,
        clickhouse_settings: {
          insert_deduplication_token: "v3copy:Foo:1:202601",
          send_progress_in_http_headers: 1,
        },
        query_id: "v3copy:Foo:1:202601:123",
      });
      expect(exec).not.toHaveBeenCalled();
    });

    test("execute without options keeps the pre-existing payload", async () => {
      await service.execute("SELECT 1");

      expect(command).toHaveBeenCalledWith({
        query: "SELECT 1",
        query_params: undefined,
      });
      expect(exec).not.toHaveBeenCalled();
    });

    test("executeAndReadText sends the same payload through client.exec and reads the answer", async () => {
      await expect(
        service.executeAndReadText("SELECT 1", { queryId: "q-1" }),
      ).resolves.toBe("an answer");

      expect(exec).toHaveBeenCalledWith({
        query: "SELECT 1",
        query_params: undefined,
        query_id: "q-1",
      });
      expect(command).not.toHaveBeenCalled();
    });

    test("executeQuery threads clickhouse settings into client.query", async () => {
      await service.executeQuery("SELECT 1", {
        clickhouseSettings: { max_execution_time: 1800 },
      });

      /*
       * A read with a time limit also asks ClickHouse to hold its answer
       * until it is done, so a stop arrives as an error (issue #4707).
       */
      expect(query).toHaveBeenCalledWith({
        query: "SELECT 1",
        format: "JSON",
        query_params: undefined,
        clickhouse_settings: {
          http_wait_end_of_query: 1,
          max_execution_time: 1800,
        },
      });
    });

    test("a migration statement is sent exactly as its caller sends it", async () => {
      (service as any).migrationDatabaseClient = { exec, query };

      await service.executeQuery("SELECT 1 SETTINGS max_execution_time = 45", {
        useMigrationConnection: true,
        clickhouseSettings: { send_progress_in_http_headers: 1 },
      });

      expect(query).toHaveBeenCalledWith({
        query: "SELECT 1 SETTINGS max_execution_time = 45",
        format: "JSON",
        query_params: undefined,
        clickhouse_settings: { send_progress_in_http_headers: 1 },
      });
    });

    test("executeQuery without options keeps the pre-existing query payload", async () => {
      await service.executeQuery("SELECT 1");

      expect(query).toHaveBeenCalledWith({
        query: "SELECT 1",
        format: "JSON",
        query_params: undefined,
      });
    });
  });

  describe("MigrationExecuteOptions", () => {
    /*
     * Guards the exact regression a customer hit: ON CLUSTER DDL running with
     * the server-default `throw` output mode aborted the whole migrate Job
     * with TIMEOUT_EXCEEDED (code 159) when 4 of 5 hosts had a backlogged
     * DDL queue — even though the queued task completes in the background.
     */
    test("migration DDL never throws on distributed DDL confirmation timeout", () => {
      expect(MigrationExecuteOptions.useMigrationConnection).toBe(true);
      expect(
        MigrationExecuteOptions.clickhouseSettings?.distributed_ddl_output_mode,
      ).toBe("null_status_on_timeout");
      // Int64 settings travel as strings; default mirrors the server's 180s.
      expect(
        String(
          MigrationExecuteOptions.clickhouseSettings
            ?.distributed_ddl_task_timeout,
        ),
      ).toMatch(/^-?\d+$/);
    });

    test("lazily connects migrationDatabase via ensureConnected() when App pool is connected", async () => {
      const commandMock: Mock<() => Promise<{ query_id: string }>> = jest.fn(
        async () => {
          return { query_id: "mig-cmd" };
        },
      );
      const queryMock: Mock<
        () => Promise<{ json: () => Promise<{ data: Array<unknown> }> }>
      > = jest.fn(async () => {
        return {
          json: async () => {
            return { data: [] };
          },
        };
      });
      const liveMigrationClient: ClickhouseClient = {
        command: commandMock,
        query: queryMock,
      } as unknown as ClickhouseClient;

      let connectedClient: ClickhouseClient | null = null;
      const appDb: ClickhouseDatabase = {
        isConnected: jest.fn(() => {
          return true;
        }),
        getDataSource: jest.fn(() => {
          return {} as ClickhouseClient;
        }),
        getDatasourceOptions: jest.fn(() => {
          return { database: "oneuptime" };
        }),
        isReadReplicaDatabase: jest.fn(() => {
          return false;
        }),
      } as unknown as ClickhouseDatabase;

      const ensureConnectedMock: Mock<() => Promise<ClickhouseClient>> =
        jest.fn(async () => {
          connectedClient = liveMigrationClient;
          return liveMigrationClient;
        });
      const migrationDb: ClickhouseDatabase = {
        isConnected: jest.fn(() => {
          return Boolean(connectedClient);
        }),
        getDataSource: jest.fn(() => {
          return connectedClient;
        }),
        ensureConnected: ensureConnectedMock,
        getDatasourceOptions: jest.fn(() => {
          return { database: "oneuptime" };
        }),
      } as unknown as ClickhouseDatabase;

      const svc: AnalyticsDatabaseService<TestModel> =
        new AnalyticsDatabaseService<TestModel>({
          modelType: TestModel,
          database: appDb,
          ingestDatabase: appDb,
        });
      svc.migrationDatabase = migrationDb;
      svc.migrationDatabaseClient = null;

      await svc.execute(
        "ALTER TABLE oneuptime.TestLocal DELETE WHERE 1 = 0",
        MigrationExecuteOptions,
      );
      expect(ensureConnectedMock).toHaveBeenCalledTimes(1);
      expect(commandMock).toHaveBeenCalledTimes(1);

      // Subsequent query uses the cached migration client without reconnecting.
      await svc.executeQuery("SELECT 1", MigrationExecuteOptions);
      expect(ensureConnectedMock).toHaveBeenCalledTimes(1);
      expect(queryMock).toHaveBeenCalledTimes(1);
    });

    test("throws DatabaseNotConnectedException when neither migration nor primary pools are connected", async () => {
      const ensureConnectedMock: Mock<() => Promise<ClickhouseClient>> =
        jest.fn(async () => {
          return {} as ClickhouseClient;
        });
      const disconnectedDb: ClickhouseDatabase = {
        isConnected: jest.fn(() => {
          return false;
        }),
        getDataSource: jest.fn(() => {
          return null;
        }),
        ensureConnected: ensureConnectedMock,
        getDatasourceOptions: jest.fn(() => {
          return { database: "oneuptime" };
        }),
        isReadReplicaDatabase: jest.fn(() => {
          return false;
        }),
      } as unknown as ClickhouseDatabase;

      const svc: AnalyticsDatabaseService<TestModel> =
        new AnalyticsDatabaseService<TestModel>({
          modelType: TestModel,
          database: disconnectedDb,
          ingestDatabase: disconnectedDb,
        });
      svc.migrationDatabase = disconnectedDb;
      svc.migrationDatabaseClient = null;

      await expect(
        svc.execute("SELECT 1", MigrationExecuteOptions),
      ).rejects.toThrow("ClickHouse migration client is not connected");
      expect(ensureConnectedMock).not.toHaveBeenCalled();
    });

    /*
     * #12925: on a pod that started without ClickHouse, what needs it is
     * answered 503 with Retry-After until ClickHouse connects
     * (ClickhouseReconnect), not 500.
     */
    test("while ClickHouse is not connected, reads, writes and migrations throw a 503 that says to try again in 10 s", async () => {
      const disconnectedDb: ClickhouseDatabase = {
        isConnected: jest.fn(() => {
          return false;
        }),
        getDataSource: jest.fn(() => {
          return null;
        }),
        ensureConnected: jest.fn(),
        getDatasourceOptions: jest.fn(() => {
          return { database: "oneuptime" };
        }),
        isReadReplicaDatabase: jest.fn(() => {
          return false;
        }),
      } as unknown as ClickhouseDatabase;

      const svc: AnalyticsDatabaseService<TestModel> =
        new AnalyticsDatabaseService<TestModel>({
          modelType: TestModel,
          database: disconnectedDb,
          ingestDatabase: disconnectedDb,
        });
      svc.migrationDatabase = disconnectedDb;
      svc.migrationDatabaseClient = null;

      const runs: Array<[string, () => Promise<unknown>]> = [
        [
          "The ClickHouse client is not connected yet. Try again in a few seconds.",
          () => {
            return svc.execute("SELECT 1");
          },
        ],
        [
          "The ClickHouse ingest client is not connected yet. Try again in a few seconds.",
          () => {
            return svc.insertJsonRows([
              { column_ObjectID: ObjectID.generate().toString() },
            ]);
          },
        ],
        [
          "The ClickHouse migration client is not connected yet. Try again in a few seconds.",
          () => {
            return svc.execute("SELECT 1", MigrationExecuteOptions);
          },
        ],
      ];

      for (const [message, run] of runs) {
        const error: unknown = await run().then(
          () => {
            return null;
          },
          (thrown: unknown) => {
            return thrown;
          },
        );

        expect(error).toBeInstanceOf(ServiceUnavailableException);
        expect((error as ServiceUnavailableException).message).toBe(message);
        expect((error as ServiceUnavailableException).code).toBe(503);
        expect((error as ServiceUnavailableException).retryAfterSeconds).toBe(
          10,
        );
      }
    });
  });

  describe("setColumnCodecIfNotSet and schema metadata primary routing", () => {
    const originalClusterEnv: string | undefined =
      process.env["CLICKHOUSE_CLUSTER_NAME"];

    afterEach(() => {
      jest.restoreAllMocks();
      if (originalClusterEnv === undefined) {
        delete process.env["CLICKHOUSE_CLUSTER_NAME"];
      } else {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = originalClusterEnv;
      }
    });

    function buildSplitReplicaService(data?: {
      primaryCodec?: string;
      replicaCodec?: string;
      primaryColumnType?: string;
      primaryColumnCount?: number;
    }): {
      svc: AnalyticsDatabaseService<TestModel>;
      replicaQuery: Mock<() => Promise<unknown>>;
      primaryQuery: Mock<(params: { query: string }) => Promise<unknown>>;
      primaryCommand: Mock<() => Promise<{ query_id: string }>>;
    } {
      const replicaQuery: Mock<() => Promise<unknown>> = jest.fn<
        () => Promise<unknown>
      >(async () => {
        return {
          json: async () => {
            return {
              data: [{ compression_codec: data?.replicaCodec ?? "" }],
            };
          },
        };
      });
      const primaryQuery: Mock<
        (params: { query: string }) => Promise<unknown>
      > = jest.fn<(params: { query: string }) => Promise<unknown>>(
        async (params: { query: string }) => {
          if (params.query.includes("compression_codec")) {
            return {
              json: async () => {
                return {
                  data: [{ compression_codec: data?.primaryCodec ?? "" }],
                };
              },
            };
          }
          if (params.query.includes("SELECT type FROM system.columns")) {
            return {
              json: async () => {
                return {
                  data: [{ type: data?.primaryColumnType ?? "String" }],
                };
              },
            };
          }
          return {
            json: async () => {
              return {
                data: [{ cnt: data?.primaryColumnCount ?? 1 }],
              };
            },
          };
        },
      );
      const primaryCommand: Mock<() => Promise<{ query_id: string }>> = jest.fn(
        async () => {
          return { query_id: "codec-cmd" };
        },
      );

      const replicaDb: ClickhouseDatabase = {
        isConnected: jest.fn(() => {
          return true;
        }),
        isReadReplicaDatabase: jest.fn(() => {
          return true;
        }),
        getDataSource: jest.fn(() => {
          return { query: replicaQuery } as unknown as ClickhouseClient;
        }),
        getDatasourceOptions: jest.fn(() => {
          return { database: "oneuptime" };
        }),
      } as unknown as ClickhouseDatabase;

      const primaryMigrationDb: ClickhouseDatabase = {
        isConnected: jest.fn(() => {
          return true;
        }),
        isReadReplicaDatabase: jest.fn(() => {
          return false;
        }),
        getDataSource: jest.fn(() => {
          return {
            query: primaryQuery,
            command: primaryCommand,
          } as unknown as ClickhouseClient;
        }),
        getDatasourceOptions: jest.fn(() => {
          return { database: "oneuptime" };
        }),
      } as unknown as ClickhouseDatabase;

      const svc: AnalyticsDatabaseService<TestModel> =
        new AnalyticsDatabaseService<TestModel>({
          modelType: TestModel,
          database: replicaDb,
          ingestDatabase: primaryMigrationDb,
        });
      svc.migrationDatabase = primaryMigrationDb;
      svc.migrationDatabaseClient = primaryMigrationDb.getDataSource();

      return { svc, replicaQuery, primaryQuery, primaryCommand };
    }

    test("emits ON CLUSTER on ALTER TABLE MODIFY COLUMN CODEC using default and custom cluster names", async () => {
      delete process.env["CLICKHOUSE_CLUSTER_NAME"];
      const { svc, replicaQuery, primaryQuery, primaryCommand } =
        buildSplitReplicaService({ primaryCodec: "" });

      await svc.setColumnCodecIfNotSet({
        columnName: "column_1",
        columnType: "String",
        codec: "ZSTD(1)",
        expectedCodecValue: "CODEC(ZSTD(1))",
      });

      expect(primaryQuery).toHaveBeenCalledTimes(1);
      expect(replicaQuery).not.toHaveBeenCalled();
      expect(primaryCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          query:
            "ALTER TABLE <table-name>Local ON CLUSTER 'oneuptime' MODIFY COLUMN column_1 String CODEC(ZSTD(1)) SETTINGS mutations_sync=0",
        }),
      );

      process.env["CLICKHOUSE_CLUSTER_NAME"] = "analytics-eu";
      primaryCommand.mockClear();

      await svc.setColumnCodecIfNotSet({
        columnName: "column_2",
        columnType: "String",
        codec: "ZSTD(3)",
        expectedCodecValue: "CODEC(ZSTD(3))",
      });

      expect(primaryCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          query:
            "ALTER TABLE <table-name>Local ON CLUSTER 'analytics-eu' MODIFY COLUMN column_2 String CODEC(ZSTD(3)) SETTINGS mutations_sync=0",
        }),
      );
    });

    test("emits no ON CLUSTER clause when onClusterClause() returns empty string", async () => {
      jest.spyOn(ClusterConfig, "onClusterClause").mockReturnValue("");
      const { svc, primaryCommand } = buildSplitReplicaService({
        primaryCodec: "",
      });

      await svc.setColumnCodecIfNotSet({
        columnName: "column_1",
        columnType: "String",
        codec: "ZSTD(1)",
        expectedCodecValue: "CODEC(ZSTD(1))",
      });

      expect(primaryCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          query:
            "ALTER TABLE <table-name>Local MODIFY COLUMN column_1 String CODEC(ZSTD(1)) SETTINGS mutations_sync=0",
        }),
      );
    });

    test("reads getColumnCodec, getColumnDatabaseType, and doesColumnExist from primary migration pool rather than lagging read replica", async () => {
      const { svc, replicaQuery, primaryQuery, primaryCommand } =
        buildSplitReplicaService({
          primaryCodec: "CODEC(ZSTD(1))",
          replicaCodec: "",
          primaryColumnType: "LowCardinality(String)",
          primaryColumnCount: 1,
        });

      // Primary already has CODEC(ZSTD(1)), even though replica lags with "".
      await svc.setColumnCodecIfNotSet({
        columnName: "column_1",
        columnType: "String",
        codec: "ZSTD(1)",
        expectedCodecValue: "CODEC(ZSTD(1))",
      });
      expect(primaryCommand).not.toHaveBeenCalled();

      expect(await svc.getColumnDatabaseType("column_1")).toBe(
        "LowCardinality(String)",
      );
      expect(await svc.doesColumnExist("column_1")).toBe(true);
      expect(primaryQuery).toHaveBeenCalledTimes(3);
      expect(replicaQuery).not.toHaveBeenCalled();
    });
  });
});
