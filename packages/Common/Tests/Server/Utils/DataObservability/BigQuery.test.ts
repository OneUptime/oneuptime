import { afterEach, describe, expect, jest, test } from "@jest/globals";
import crypto from "crypto";
import BigQueryApi, {
  BigQueryConnection,
  buildBigQueryConnectionString,
  readBigQueryConnection,
  readBigQueryRows,
} from "../../../../Server/Utils/DataObservability/BigQueryApi";
import {
  collectTableHealth,
  readBigQueryKind,
  readBigQueryViewLineage,
  TableHealthSnapshot,
} from "../../../../Server/Utils/DataObservability/TableHealthCollector";
import { readConnectionTarget } from "../../../../Server/Utils/DataObservability/TableHealthTarget";
import { buildDataCheckStatement } from "../../../../Server/Utils/DataObservability/DataCheckSql";
import { matchDataset } from "../../../../Server/Utils/DataObservability/DatasetMatching";
import {
  UsageAsset,
  UsageStore,
} from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../Server/Utils/DataSource/HttpFetch";
import { DataCheckType } from "../../../../Types/DataObservability/DataCheckType";
import DataAssetKind from "../../../../Types/DataObservability/DataAssetKind";
import DataAssetLineageSource from "../../../../Types/DataObservability/DataAssetLineageSource";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../../Types/JSON";

/*
 * A BigQuery dataset is collected with a service account - its Google Cloud
 * connection's, or one given by hand - as query jobs followed to their last
 * page; its tables match OpenLineage and dbt names by project, dataset and
 * table, whichever of a project's datasets holds them.
 */

const SERVICE_ACCOUNT: JSONObject = {
  type: "service_account",
  client_email: "oneuptime@my-project.iam.gserviceaccount.com",
  private_key: crypto.generateKeyPairSync("rsa", {
    modulusLength: 2048,
    privateKeyEncoding: { type: "pkcs8", format: "pem" },
    publicKeyEncoding: { type: "spki", format: "pem" },
  }).privateKey,
  token_uri: "https://oauth2.googleapis.com/token",
};

function connection(): BigQueryConnection {
  return {
    projectId: "my-project",
    dataset: "analytics",
    location: "US",
    serviceAccountJson: JSON.stringify(SERVICE_ACCOUNT),
  };
}

function answer(body: JSONObject): DataSourceHttpResponse {
  return { statusCode: 200, bodyText: JSON.stringify(body), bodyJson: body };
}

describe("readBigQueryConnection", () => {
  test("reads the JSON, its key as an object or as text", () => {
    const fromObject: BigQueryConnection = readBigQueryConnection(
      JSON.stringify({
        projectId: "my-project",
        dataset: "analytics",
        location: "US",
        serviceAccountJson: SERVICE_ACCOUNT,
      }),
    );

    expect(fromObject).toEqual(connection());
    expect(
      readBigQueryConnection(buildBigQueryConnectionString(connection())),
    ).toEqual(connection());
  });

  test("says what is missing", () => {
    expect(() => {
      return readBigQueryConnection("{}");
    }).toThrow("projectId");
    expect(() => {
      return readBigQueryConnection(
        JSON.stringify({ projectId: "my-project", dataset: "analytics" }),
      );
    }).toThrow("service account key");
  });
});

describe("BigQueryApi", () => {
  test("a query's rows, keyed by field", () => {
    expect(
      readBigQueryRows({
        schema: { fields: [{ name: "table_id" }, { name: "row_count" }] },
        rows: [{ f: [{ v: "orders" }, { v: "120" }] }],
      }),
    ).toEqual([{ table_id: "orders", row_count: "120" }]);
  });

  test("signs in as the service account, waits for the job, and reads every page", async () => {
    const sent: Array<DataSourceHttpRequest> = [];
    const answers: Array<DataSourceHttpResponse> = [
      answer({ access_token: "token-1", expires_in: 3600 }),
      answer({
        jobComplete: false,
        jobReference: { jobId: "job-1", location: "US" },
      }),
      answer({
        jobComplete: true,
        jobReference: { jobId: "job-1", location: "US" },
        schema: { fields: [{ name: "value" }] },
        rows: [{ f: [{ v: "1" }] }],
        pageToken: "page-2",
      }),
      answer({ jobComplete: true, rows: [{ f: [{ v: "2" }] }] }),
    ];
    const api: BigQueryApi = new BigQueryApi({
      connection: connection(),
      transport: async (
        request: DataSourceHttpRequest,
      ): Promise<DataSourceHttpResponse> => {
        sent.push(request);
        return answers.shift()!;
      },
    });

    const rows: Array<Record<string, unknown>> = await api.query({
      statement:
        "SELECT COUNT(*) AS value FROM `analytics`.`orders` WHERE s = ?",
      params: ["paid"],
    });

    expect(rows).toEqual([{ value: "1" }, { value: "2" }]);
    expect(sent[0]!.url).toBe("https://oauth2.googleapis.com/token");
    expect(sent[1]!.url).toBe(
      "https://bigquery.googleapis.com/bigquery/v2/projects/my-project/queries",
    );
    expect(sent[1]!.headers?.["Authorization"]).toBe("Bearer token-1");
    expect(JSON.parse(String(sent[1]!.body))).toMatchObject({
      useLegacySql: false,
      location: "US",
      parameterMode: "POSITIONAL",
      queryParameters: [
        {
          parameterType: { type: "STRING" },
          parameterValue: { value: "paid" },
        },
      ],
    });
    expect(sent[3]!.url).toContain("pageToken=page-2");
  });
});

describe("the BigQuery catalog", () => {
  test("__TABLES__ types: 1 a table, 2 a view, the rest not watched", () => {
    expect(readBigQueryKind("1")).toBe(DataAssetKind.Table);
    expect(readBigQueryKind(2)).toBe(DataAssetKind.View);
    expect(readBigQueryKind("3")).toBe(null);
  });

  test("the target is the project, never the key", () => {
    const target: unknown = readConnectionTarget({
      engine: "bigquery",
      connectionString: buildBigQueryConnectionString(connection()),
    });

    expect(target).toEqual({
      databaseName: "my-project",
      host: null,
      port: null,
    });
    expect(JSON.stringify(target)).not.toContain("PRIVATE");
  });

  test("a check's names in backticks, its values by position, a pattern searched", () => {
    const statement: { sql: string; params: Array<string> } =
      buildDataCheckStatement("bigquery", {
        type: DataCheckType.FormatMismatchPercent,
        schemaName: "analytics",
        tableName: "orders",
        columnName: "email",
        pattern: "@",
      });

    expect(statement.sql).toContain(
      "NOT REGEXP_CONTAINS(CAST(`email` AS STRING), ?)",
    );
    expect(statement.sql).toContain("FROM `analytics`.`orders`");
    expect(statement.params).toEqual(["@"]);
  });
});

describe("matching a project's datasets", () => {
  const stores: Array<UsageStore> = [
    {
      dataStoreId: "store-analytics",
      kind: DataStoreKind.GcpBigQueryDataset,
      databaseName: "my-project",
      serverAddress: null,
    },
    {
      dataStoreId: "store-raw",
      kind: DataStoreKind.GcpBigQueryDataset,
      databaseName: "my-project",
      serverAddress: null,
    },
  ];
  const assets: Array<UsageAsset> = [
    {
      dataAssetId: "asset-orders",
      dataStoreId: "store-analytics",
      schemaName: "analytics",
      name: "orders",
    },
    {
      dataAssetId: "asset-events",
      dataStoreId: "store-raw",
      schemaName: "raw",
      name: "events",
    },
  ];

  test("each dataset is a store of the project: the table decides which", () => {
    expect(
      matchDataset({
        dataset: { namespace: "bigquery", name: "my-project.analytics.orders" },
        stores,
        assets,
      })?.dataAssetId,
    ).toBe("asset-orders");
    expect(
      matchDataset({
        dataset: { namespace: "bigquery", name: "my-project.raw.events" },
        stores,
        assets,
      })?.dataAssetId,
    ).toBe("asset-events");
    expect(
      matchDataset({
        dataset: { namespace: "bigquery", name: "other-project.raw.events" },
        stores,
        assets,
      }),
    ).toBe(null);
  });
});

describe("BigQuery view lineage", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("extracts same-dataset, cross-dataset, and cross-project upstream tables from SQL views", () => {
    const edges: ReturnType<typeof readBigQueryViewLineage> =
      readBigQueryViewLineage(
        [
          {
            table_schema: "analytics",
            table_name: "orders_summary",
            view_definition: `
              WITH recent AS (SELECT * FROM orders)
              SELECT r.*, c.name, ext.rate
              FROM recent r
              JOIN \`my-project.raw.customers\` c ON c.id = r.customer_id
              JOIN \`other-project.finance.fx_rates\` ext ON ext.currency = r.currency
              JOIN analytics.orders_summary self_ref ON false
            `,
          },
        ],
        { projectId: "my-project", dataset: "analytics" },
      );

    expect(edges).toEqual([
      {
        source: DataAssetLineageSource.ViewDefinition,
        upstreamDatabase: null,
        upstreamSchema: "analytics",
        upstreamTable: "orders",
        downstreamSchema: "analytics",
        downstreamTable: "orders_summary",
        secondsSinceSeen: null,
        seenBy: null,
      },
      {
        source: DataAssetLineageSource.ViewDefinition,
        upstreamDatabase: "my-project",
        upstreamSchema: "raw",
        upstreamTable: "customers",
        downstreamSchema: "analytics",
        downstreamTable: "orders_summary",
        secondsSinceSeen: null,
        seenBy: null,
      },
      {
        source: DataAssetLineageSource.ViewDefinition,
        upstreamDatabase: "other-project",
        upstreamSchema: "finance",
        upstreamTable: "fx_rates",
        downstreamSchema: "analytics",
        downstreamTable: "orders_summary",
        secondsSinceSeen: null,
        seenBy: null,
      },
    ]);
  });

  test("collects view lineage even when INFORMATION_SCHEMA.JOBS access is denied", async () => {
    const statements: Array<string> = [];

    jest
      .spyOn(DataSourceHttpFetch, "fetch")
      .mockImplementation(
        async (
          request: DataSourceHttpRequest,
        ): Promise<DataSourceHttpResponse> => {
          if (request.url === "https://oauth2.googleapis.com/token") {
            return answer({ access_token: "tok", expires_in: 3600 });
          }

          const body: JSONObject = JSON.parse(String(request.body || "{}"));
          const sql: string = String(body["query"] || "");

          statements.push(sql);

          if (sql.includes("FROM `my-project`.`analytics`.__TABLES__")) {
            return answer({
              jobComplete: true,
              schema: {
                fields: [
                  { name: "table_id" },
                  { name: "type" },
                  { name: "row_count" },
                  { name: "size_bytes" },
                  { name: "last_modified_time" },
                ],
              },
              rows: [
                {
                  f: [
                    { v: "orders" },
                    { v: "1" },
                    { v: "50" },
                    { v: "1024" },
                    { v: String(Date.now()) },
                  ],
                },
                {
                  f: [
                    { v: "orders_v" },
                    { v: "2" },
                    { v: null },
                    { v: null },
                    { v: null },
                  ],
                },
              ],
            });
          }

          if (sql.includes("INFORMATION_SCHEMA.COLUMNS")) {
            return answer({
              jobComplete: true,
              schema: { fields: [{ name: "table_name" }] },
              rows: [],
            });
          }

          if (sql.includes("INFORMATION_SCHEMA.VIEWS")) {
            return answer({
              jobComplete: true,
              schema: {
                fields: [
                  { name: "table_schema" },
                  { name: "table_name" },
                  { name: "view_definition" },
                ],
              },
              rows: [
                {
                  f: [
                    { v: "analytics" },
                    { v: "orders_v" },
                    { v: "SELECT * FROM `my-project.analytics.orders`" },
                  ],
                },
              ],
            });
          }

          if (sql.includes("INFORMATION_SCHEMA.JOBS")) {
            return {
              statusCode: 403,
              bodyText: JSON.stringify({
                error: { message: "Access Denied: bigquery.jobs.listAll" },
              }),
              bodyJson: {
                error: { message: "Access Denied: bigquery.jobs.listAll" },
              },
            };
          }

          return answer({
            jobComplete: true,
            schema: { fields: [] },
            rows: [],
          });
        },
      );

    const snapshot: TableHealthSnapshot = await collectTableHealth(
      {
        engine: "bigquery",
        connectionString: buildBigQueryConnectionString(connection()),
      },
      {
        maxTables: 1000,
        maxColumns: 5000,
        exclusions: [],
        queryHistoryLookbackInSeconds: 3600,
      },
    );

    expect(
      statements.some((sql: string) => {
        return sql.includes("INFORMATION_SCHEMA.VIEWS");
      }),
    ).toBe(true);
    expect(snapshot.isViewLineageComplete).toBe(true);
    expect(snapshot.lineage).toEqual([
      {
        source: DataAssetLineageSource.ViewDefinition,
        upstreamDatabase: null,
        upstreamSchema: "analytics",
        upstreamTable: "orders",
        downstreamSchema: "analytics",
        downstreamTable: "orders_v",
        secondsSinceSeen: null,
        seenBy: null,
      },
    ]);
    expect(
      snapshot.warnings.some((warning: string) => {
        return warning.includes("query history");
      }),
    ).toBe(true);
  });

  test("skips INFORMATION_SCHEMA.VIEWS when the dataset has no views", async () => {
    const statements: Array<string> = [];

    jest
      .spyOn(DataSourceHttpFetch, "fetch")
      .mockImplementation(
        async (
          request: DataSourceHttpRequest,
        ): Promise<DataSourceHttpResponse> => {
          if (request.url === "https://oauth2.googleapis.com/token") {
            return answer({ access_token: "tok", expires_in: 3600 });
          }

          const body: JSONObject = JSON.parse(String(request.body || "{}"));
          const sql: string = String(body["query"] || "");

          statements.push(sql);

          if (sql.includes("FROM `my-project`.`analytics`.__TABLES__")) {
            return answer({
              jobComplete: true,
              schema: {
                fields: [
                  { name: "table_id" },
                  { name: "type" },
                  { name: "row_count" },
                  { name: "size_bytes" },
                  { name: "last_modified_time" },
                ],
              },
              rows: [
                {
                  f: [
                    { v: "orders" },
                    { v: "1" },
                    { v: "50" },
                    { v: "1024" },
                    { v: String(Date.now()) },
                  ],
                },
              ],
            });
          }

          return answer({
            jobComplete: true,
            schema: { fields: [] },
            rows: [],
          });
        },
      );

    await collectTableHealth({
      engine: "bigquery",
      connectionString: buildBigQueryConnectionString(connection()),
    });

    expect(
      statements.some((sql: string) => {
        return sql.includes("INFORMATION_SCHEMA.VIEWS");
      }),
    ).toBe(false);
  });
});
