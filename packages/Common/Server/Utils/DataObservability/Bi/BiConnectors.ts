import {
  DataBiDatasetFacts,
  DataBiSource,
  DataDashboardDataset,
  DataDashboardUpstream,
} from "../../../../Types/DataObservability/DataBiLineage";
import { DataBiDatasetRead } from "../../../../Types/DataObservability/DataBiRefreshAlert";
import DataBiTool from "../../../../Types/DataObservability/DataBiTool";
import { DataDashboardRefreshHistory } from "../../../../Types/DataObservability/DataDashboardActivity";
import { JSONObject } from "../../../../Types/JSON";
import RetryAfter from "../../../../Utils/RetryAfter";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../DataSource/HttpFetch";
import BiRequestError from "./BiRequestError";
import {
  BiSourceRead,
  BiSourceReader,
  buildBiDashboardUpstream,
  collectBiSources,
  getNamedBiTableSource,
} from "./BiSources";
import {
  BiTableRef,
  MAX_BI_NAME_LENGTH,
  readQualifiedName,
  readSqlTables,
  uniqueTables,
} from "./BiTables";
import { BiUsageRead } from "./BiUsage";
import { PowerBiUsageCursor, readPowerBiUsage } from "./PowerBiActivity";
import {
  combineRefreshHistories,
  PowerBiRefreshRead,
  PowerBiRefreshTarget,
  readPowerBiRefreshes,
} from "./PowerBiRefreshes";
import { PowerBiDataflowsRead, readPowerBiDataflows } from "./PowerBiDataflows";
import { BiReadKeptStateError } from "./BiReadState";
import {
  getPowerBiPickUps,
  getPowerBiWorkspacesToScan,
  mergePowerBiWorkspaces,
  planPowerBiScan,
  POWER_BI_READ_STATE_VERSION,
  PowerBiReadState,
  PowerBiScanMerge,
  PowerBiScanPlan,
  readPowerBiReadState,
  writePowerBiReadState,
} from "./PowerBiReadState";
import {
  composePowerBiScan,
  getChartedDataflowEntities,
  getPowerBiDatasetFacts,
  getPowerBiTables,
  getPowerBiUpstream,
  indexWorkspaceDataflows,
  PowerBiDataset,
  PowerBiItem,
  PowerBiScanRead,
  PowerBiWorkspaceRead,
  readPowerBiWorkspaces,
} from "./PowerBiScan";
import {
  describeRunningScans,
  describeUnscannedWorkspaces,
  listPowerBiWorkspaces,
  POWER_BI_ASKED_SCAN_WAIT_IN_MS,
  POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
  PowerBiPendingScan,
  PowerBiScannerApi,
  PowerBiScanOutcome,
  PowerBiScanRun,
  PowerBiScanTiming,
  PowerBiUnscanned,
  runPowerBiScans,
  settlePowerBiScans,
} from "./PowerBiScanner";

/*
 * EACH BI TOOL'S DASHBOARDS, AND THE TABLES BEHIND THEM.
 *
 * One reader per tool, over its own API, with credentials that may read
 * its dashboards and what they query:
 *
 *   - Metabase: an API key (or a user and password). Every table it knows
 *     (/api/table), every dashboard, and each card's table, or the tables
 *     its native SQL names.
 *   - Superset: a user and password. Every dashboard, and the datasets each
 *     one charts: a table, or a virtual dataset's SQL.
 *   - Tableau: a personal access token. The Metadata API names each
 *     dashboard's upstream tables itself.
 *   - Looker: an API client ID and secret. Each dashboard's tiles query an
 *     explore, whose base view's sql_table_name is the table.
 *   - Power BI: a service principal allowed to use the admin APIs. A scan
 *     of the workspaces says each dataset's tables, from their Power Query
 *     sources; a report charts its dataset, and a dashboard its tiles'.
 *     Each read scans only the workspaces that changed since the last; the
 *     hourly read lists the whole tenant once a day, which drops what is
 *     gone, and scans again what changed or is a week old
 *     (PowerBiReadState), at most 16 scans at once, each waited for
 *     patiently (PowerBiScanner).
 *     Each also says how often it is viewed, from the activity log
 *     (PowerBiActivity), and how fresh its datasets are, from their
 *     refreshes (PowerBiRefreshes); the datasets themselves are read with
 *     their refreshes, for the alerts on failed ones (DataBiRefreshAlert).
 *   - Hightouch: an API key. Each sync's model is a table, or SQL naming them.
 *   - Census: a workspace API key. Each sync's source is a table.
 *
 * A reverse ETL tool's sync is read as one more thing that depends on a table:
 * its name says where the rows go.
 *
 * A table is named as the tool names it - its database, schema and name,
 * and the engine when the tool says - and matched to a watched table
 * afterwards (BiMatching). Only names and links are read, never a row.
 */

export interface BiDashboardRead {
  externalId: string;
  name: string;
  url: string | null;
  folder: string | null;
  owner: string | null;
  changedAt: Date | null;
  tables: Array<BiTableRef>;
  /*
   * The refreshes of the data it charts, where its tool says (Power BI):
   * null when it has none, and left out when they were not read, so what
   * was read before is kept.
   */
  refresh?: DataDashboardRefreshHistory | null | undefined;
  /*
   * What it is built on, where its tool says: its datasets, explores or
   * models, and where their data comes from. Left out where the tool does
   * not say.
   */
  upstream?: DataDashboardUpstream | undefined;
}

// What a tool says: its dashboards, the views read with them, and what could not be read.
export interface BiToolRead {
  dashboards: Array<BiDashboardRead>;
  // The views read this time, where the tool says (Power BI); null otherwise.
  usage: BiUsageRead | null;
  // What was not read while the dashboards were: views or refreshes.
  warnings: Array<string>;
  /*
   * The datasets behind its dashboards, each with its refreshes, where the
   * tool says (Power BI); left out otherwise.
   */
  datasets?: Array<DataBiDatasetRead> | undefined;
  // What the tool said of those datasets' tables (Power BI); left out otherwise.
  datasetFacts?: DataBiDatasetFacts | undefined;
  /*
   * Where those datasets' data comes from (Power BI), each source with how
   * many datasets read it and the tables read from it; left out otherwise.
   */
  sources?: Array<BiSourceRead> | undefined;
  /*
   * What the reader keeps so its next read reads less (Power BI: each
   * workspace's scan, its dataflows' definitions); null to keep nothing,
   * and left out by a tool that keeps nothing.
   */
  readState?: JSONObject | null | undefined;
}

export type BiTransport = (
  request: DataSourceHttpRequest,
) => Promise<DataSourceHttpResponse>;

export interface BiReadInput {
  baseUrl: string;
  credentials: JSONObject;
  transport?: BiTransport | undefined;
  // The hours of views read already (Power BI): the read goes on from them.
  usageCursor?: PowerBiUsageCursor | undefined;
  // What the last read kept (Power BI's workspaces and dataflows): this one reads less for it.
  readState?: JSONObject | null | undefined;
  /*
   * The hourly read, not one someone asked for: it scans the whole tenant
   * when that is due, and waits longer for a slow scan.
   */
  isScheduled?: boolean | undefined;
  now?: Date | undefined;
}

// The most dashboards read from one tool, and tables kept of one.
export const MAX_BI_DASHBOARDS: number = 2_000;
const REQUEST_TIMEOUT_IN_MS: number = 30_000;
const POWER_BI_API: string = "https://api.powerbi.com/v1.0/myorg";
const HIGHTOUCH_API: string = "https://api.hightouch.com/api/v1";
const HIGHTOUCH_PAGE_SIZE: number = 100;
const CENSUS_API: string = "https://app.getcensus.com/api/v1";
const CENSUS_EU_API: string = "https://app-eu.getcensus.com/api/v1";
const CENSUS_PAGE_SIZE: number = 100;
const REVERSE_ETL_FOLDER: string = "Reverse ETL";

function readText(
  value: unknown,
  maxLength: number = MAX_BI_NAME_LENGTH,
): string {
  return typeof value === "string" || typeof value === "number"
    ? String(value).trim().slice(0, maxLength)
    : "";
}

function readObject(value: unknown): JSONObject {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as JSONObject)
    : {};
}

function readArray(value: unknown): Array<unknown> {
  return Array.isArray(value) ? value : [];
}

function readDate(value: unknown): Date | null {
  if (typeof value !== "string" && typeof value !== "number") {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date;
}

function requireText(
  credentials: JSONObject,
  key: string,
  tool: string,
): string {
  const value: string = readText(credentials[key], 4_096);

  if (!value) {
    throw new Error(`The ${tool} credentials need "${key}".`);
  }

  return value;
}

// One JSON request to a tool: its body, or an error naming the tool and status.
async function requestJson(data: {
  transport: BiTransport;
  tool: string;
  method: "GET" | "POST";
  url: string;
  headers?: Record<string, string> | undefined;
  body?: string | Record<string, string> | undefined;
  formUrlEncoded?: boolean | undefined;
}): Promise<unknown> {
  const response: DataSourceHttpResponse = await data.transport({
    method: data.method,
    url: data.url,
    headers: { Accept: "application/json", ...(data.headers || {}) },
    ...(data.body !== undefined ? { body: data.body } : {}),
    ...(data.formUrlEncoded ? { formUrlEncoded: true } : {}),
    timeoutInMs: REQUEST_TIMEOUT_IN_MS,
    acceptAnyStatus: true,
  } as DataSourceHttpRequest);

  if (response.statusCode >= 400) {
    const body: JSONObject = readObject(response.bodyJson);
    const message: string =
      readText(body["message"], 300) ||
      readText(body["error_description"], 300) ||
      readText(readObject(body["error"])["message"], 300) ||
      readText(body["error"], 300) ||
      (response.bodyText || "").slice(0, 200);

    throw new BiRequestError(
      `${data.tool} answered ${response.statusCode}: ${message}`,
      response.statusCode,
      RetryAfter.parseMs(RetryAfter.readHeader(response.headers)),
    );
  }

  // A file's JSON can start with a byte order mark (a dataflow's exported definition).
  if (
    response.bodyJson === undefined &&
    (response.bodyText || "").startsWith("\uFEFF")
  ) {
    try {
      return JSON.parse(response.bodyText.slice(1));
    } catch {
      return undefined;
    }
  }

  return response.bodyJson;
}

function transportOf(input: BiReadInput): BiTransport {
  return input.transport || DataSourceHttpFetch.fetch.bind(DataSourceHttpFetch);
}

// The database a Metabase database's details name: its dbname, db, catalog or project.
function readMetabaseDatabase(database: JSONObject): string | null {
  const details: JSONObject = readObject(database["details"]);

  return (
    readText(details["dbname"]) ||
    readText(details["db"]) ||
    readText(details["catalog"]) ||
    readText(details["project-id"]) ||
    readText(database["name"]) ||
    null
  );
}

export class MetabaseConnector {
  public static async read(
    input: BiReadInput,
  ): Promise<Array<BiDashboardRead>> {
    const transport: BiTransport = transportOf(input);
    const base: string = input.baseUrl;
    const tool: string = DataBiTool.Metabase;
    let headers: Record<string, string>;

    if (readText(input.credentials["apiKey"], 4_096)) {
      headers = { "x-api-key": readText(input.credentials["apiKey"], 4_096) };
    } else {
      const session: JSONObject = readObject(
        await requestJson({
          transport,
          tool,
          method: "POST",
          url: `${base}/api/session`,
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            username: requireText(input.credentials, "username", tool),
            password: requireText(input.credentials, "password", tool),
          }),
        }),
      );

      headers = { "X-Metabase-Session": readText(session["id"], 200) };
    }

    const get: (path: string) => Promise<unknown> = (
      path: string,
    ): Promise<unknown> => {
      return requestJson({
        transport,
        tool,
        method: "GET",
        url: `${base}${path}`,
        headers,
      });
    };

    // Newer versions wrap lists in { data }.
    const listOf: (value: unknown) => Array<unknown> = (
      value: unknown,
    ): Array<unknown> => {
      return Array.isArray(value)
        ? value
        : readArray(readObject(value)["data"]);
    };

    const databases: Map<
      string,
      { database: string | null; engine: string | null; host: string | null }
    > = new Map();

    for (const value of listOf(await get("/api/database"))) {
      const database: JSONObject = readObject(value);

      databases.set(readText(database["id"]), {
        database: readMetabaseDatabase(database),
        engine: readText(database["engine"]) || null,
        host: readText(readObject(database["details"])["host"]) || null,
      });
    }

    const tables: Map<string, BiTableRef> = new Map();

    for (const value of listOf(await get("/api/table"))) {
      const table: JSONObject = readObject(value);
      const database:
        | {
            database: string | null;
            engine: string | null;
            host: string | null;
          }
        | undefined = databases.get(readText(table["db_id"]));
      const name: string = readText(table["name"]);

      if (name) {
        tables.set(readText(table["id"]), {
          database: database?.database || null,
          schema: readText(table["schema"]) || null,
          table: name,
          engine: database?.engine || null,
          host: database?.host || null,
        });
      }
    }

    const collections: Map<string, string> = new Map();

    try {
      for (const value of listOf(await get("/api/collection"))) {
        const collection: JSONObject = readObject(value);

        collections.set(
          readText(collection["id"]),
          readText(collection["name"]),
        );
      }
    } catch {
      // A key that may not list collections still reads dashboards.
    }

    const dashboards: Array<BiDashboardRead> = [];

    for (const value of listOf(await get("/api/dashboard/")).slice(
      0,
      MAX_BI_DASHBOARDS,
    )) {
      const summary: JSONObject = readObject(value);
      const id: string = readText(summary["id"]);

      if (!id || summary["archived"] === true) {
        continue;
      }

      const dashboard: JSONObject = readObject(
        await get(`/api/dashboard/${encodeURIComponent(id)}`),
      );
      const refs: Array<BiTableRef> = [];
      const cardSources: Array<DataBiSource> = [];

      for (const dashcard of [
        ...readArray(dashboard["dashcards"]),
        ...readArray(dashboard["ordered_cards"]),
      ]) {
        const card: JSONObject = readObject(readObject(dashcard)["card"]);
        const query: JSONObject = readObject(card["dataset_query"]);
        const table: BiTableRef | undefined = tables.get(
          readText(card["table_id"]),
        );

        if (table) {
          refs.push(table);
        }

        const queryDatabase:
          | {
              database: string | null;
              engine: string | null;
              host: string | null;
            }
          | undefined = databases.get(readText(query["database"]));

        if (queryDatabase) {
          const source: DataBiSource | null = getNamedBiTableSource({
            database: queryDatabase.database,
            schema: null,
            table: "",
            engine: queryDatabase.engine,
            host: queryDatabase.host,
          });

          if (source) {
            cardSources.push(source);
          }
        }

        const native: string = readText(
          readObject(query["native"])["query"],
          100_000,
        );

        if (native) {
          refs.push(...readSqlTables(native, queryDatabase || {}));
        }
      }

      const uniqueRefs: Array<BiTableRef> = uniqueTables(refs);
      const upstream: DataDashboardUpstream | undefined =
        buildBiDashboardUpstream({
          tables: uniqueRefs,
          sources: cardSources,
        });

      dashboards.push({
        externalId: id,
        name:
          readText(dashboard["name"] ?? summary["name"]) || `Dashboard ${id}`,
        url: `${base}/dashboard/${encodeURIComponent(id)}`,
        folder:
          collections.get(
            readText(dashboard["collection_id"] ?? summary["collection_id"]),
          ) || null,
        owner:
          readText(readObject(dashboard["creator"])["common_name"]) ||
          readText(readObject(summary["creator"])["common_name"]) ||
          null,
        changedAt: readDate(dashboard["updated_at"] ?? summary["updated_at"]),
        tables: uniqueRefs,
        ...(upstream ? { upstream } : {}),
      });
    }

    return dashboards;
  }
}

export class SupersetConnector {
  public static async read(
    input: BiReadInput,
  ): Promise<Array<BiDashboardRead>> {
    const transport: BiTransport = transportOf(input);
    const base: string = input.baseUrl;
    const tool: string = DataBiTool.Superset;
    const login: JSONObject = readObject(
      await requestJson({
        transport,
        tool,
        method: "POST",
        url: `${base}/api/v1/security/login`,
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          username: requireText(input.credentials, "username", tool),
          password: requireText(input.credentials, "password", tool),
          provider: readText(input.credentials["provider"]) || "db",
          refresh: false,
        }),
      }),
    );
    const headers: Record<string, string> = {
      Authorization: `Bearer ${readText(login["access_token"], 8_192)}`,
    };
    const dashboards: Array<BiDashboardRead> = [];

    for (let page: number = 0; dashboards.length < MAX_BI_DASHBOARDS; page++) {
      const list: JSONObject = readObject(
        await requestJson({
          transport,
          tool,
          method: "GET",
          url: `${base}/api/v1/dashboard/?q=${encodeURIComponent(`(page:${page},page_size:100)`)}`,
          headers,
        }),
      );
      const rows: Array<unknown> = readArray(list["result"]);

      for (const value of rows) {
        const dashboard: JSONObject = readObject(value);
        const id: string = readText(dashboard["id"]);

        if (!id) {
          continue;
        }

        const datasets: JSONObject = readObject(
          await requestJson({
            transport,
            tool,
            method: "GET",
            url: `${base}/api/v1/dashboard/${encodeURIComponent(id)}/datasets`,
            headers,
          }),
        );
        const refs: Array<BiTableRef> = [];
        const upstreamDatasets: Array<DataDashboardDataset> = [];
        const seenDatasets: Set<string> = new Set();

        for (const datasetValue of readArray(datasets["result"])) {
          const dataset: JSONObject = readObject(datasetValue);
          const database: JSONObject = readObject(dataset["database"]);
          const defaults: { database: string | null; engine: string | null } = {
            database: readText(database["database_name"]) || null,
            engine: readText(database["backend"]) || null,
          };
          const datasetTables: Array<BiTableRef> = [];
          const sql: string = readText(dataset["sql"], 100_000);
          const tableName: string = readText(dataset["table_name"]);
          const schemaName: string | null = readText(dataset["schema"]) || null;

          if (sql) {
            datasetTables.push(...readSqlTables(sql, defaults));
          } else if (tableName) {
            datasetTables.push({
              ...defaults,
              schema: schemaName,
              table: tableName,
              host: null,
            });
          }

          refs.push(...datasetTables);

          if (tableName) {
            const datasetId: string = readText(dataset["id"]);
            const workspace: string | null = schemaName || defaults.database;
            const key: string = datasetId
              ? `superset:${datasetId.toLowerCase()}`
              : `${(workspace || "").toLowerCase()}|${tableName.toLowerCase()}`;

            if (!seenDatasets.has(key)) {
              seenDatasets.add(key);
              const baseSource: DataBiSource | null = getNamedBiTableSource({
                database: defaults.database,
                schema: null,
                table: "",
                engine: defaults.engine,
                host: null,
              });
              const datasetSources: Array<DataBiSource> = [
                ...(baseSource ? [baseSource] : []),
                ...datasetTables
                  .map(getNamedBiTableSource)
                  .filter(
                    (source: DataBiSource | null): source is DataBiSource => {
                      return source !== null;
                    },
                  ),
              ];

              upstreamDatasets.push({
                id: datasetId ? `superset:${datasetId.toLowerCase()}` : null,
                name: tableName,
                workspace,
                sources: datasetSources,
              });
            }
          }
        }

        const owners: Array<string> = readArray(dashboard["owners"]).map(
          (owner: unknown): string => {
            const value: JSONObject = readObject(owner);

            return `${readText(value["first_name"])} ${readText(value["last_name"])}`.trim();
          },
        );
        const path: string = readText(dashboard["url"], 1_000);
        const uniqueRefs: Array<BiTableRef> = uniqueTables(refs);
        const upstream: DataDashboardUpstream | undefined =
          buildBiDashboardUpstream({
            datasets: upstreamDatasets,
            tables: uniqueRefs,
          });

        dashboards.push({
          externalId: id,
          name: readText(dashboard["dashboard_title"]) || `Dashboard ${id}`,
          url: path
            ? `${base}${path.startsWith("/") ? path : `/${path}`}`
            : `${base}/superset/dashboard/${encodeURIComponent(id)}/`,
          folder: null,
          owner: owners.filter(Boolean)[0] || null,
          changedAt: readDate(dashboard["changed_on_utc"]),
          tables: uniqueRefs,
          ...(upstream ? { upstream } : {}),
        });
      }

      if (rows.length < 100) {
        break;
      }
    }

    return dashboards.slice(0, MAX_BI_DASHBOARDS);
  }
}

const TABLEAU_API_VERSION: string = "3.19";
const TABLEAU_DASHBOARDS_QUERY: string = `query OneUptimeDashboards($after: String) {
  dashboardsConnection(first: 100, after: $after) {
    nodes {
      luid
      name
      path
      updatedAt
      workbook { name projectName owner { name } }
      upstreamTables { name schema fullName database { name connectionType } }
    }
    pageInfo { hasNextPage endCursor }
  }
}`;

export class TableauConnector {
  public static async read(
    input: BiReadInput,
  ): Promise<Array<BiDashboardRead>> {
    const transport: BiTransport = transportOf(input);
    const base: string = input.baseUrl;
    const tool: string = DataBiTool.Tableau;
    const site: string = readText(input.credentials["site"]);
    const signIn: JSONObject = readObject(
      readObject(
        await requestJson({
          transport,
          tool,
          method: "POST",
          url: `${base}/api/${TABLEAU_API_VERSION}/auth/signin`,
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            credentials: {
              personalAccessTokenName: requireText(
                input.credentials,
                "tokenName",
                tool,
              ),
              personalAccessTokenSecret: requireText(
                input.credentials,
                "tokenSecret",
                tool,
              ),
              site: { contentUrl: site },
            },
          }),
        }),
      )["credentials"],
    );
    const headers: Record<string, string> = {
      "X-Tableau-Auth": readText(signIn["token"], 8_192),
      "Content-Type": "application/json",
    };
    const dashboards: Array<BiDashboardRead> = [];
    let after: string | null = null;

    do {
      const body: JSONObject = readObject(
        await requestJson({
          transport,
          tool,
          method: "POST",
          url: `${base}/api/metadata/graphql`,
          headers,
          body: JSON.stringify({
            query: TABLEAU_DASHBOARDS_QUERY,
            variables: { after },
          }),
        }),
      );
      const errors: Array<unknown> = readArray(body["errors"]);

      if (errors.length > 0 && !body["data"]) {
        throw new Error(
          `Tableau's Metadata API answered: ${readText(readObject(errors[0])["message"], 300)}`,
        );
      }

      const connection: JSONObject = readObject(
        readObject(body["data"])["dashboardsConnection"],
      );

      for (const value of readArray(connection["nodes"])) {
        const dashboard: JSONObject = readObject(value);
        const workbook: JSONObject = readObject(dashboard["workbook"]);
        const path: string = readText(dashboard["path"], 2_000);
        const id: string = readText(dashboard["luid"]) || path;

        if (!id) {
          continue;
        }

        const uniqueRefs: Array<BiTableRef> = uniqueTables(
          readArray(dashboard["upstreamTables"])
            .map((tableValue: unknown): BiTableRef | null => {
              const table: JSONObject = readObject(tableValue);
              const database: JSONObject = readObject(table["database"]);
              const name: string = readText(table["name"]);

              return name
                ? {
                    database: readText(database["name"]) || null,
                    schema: readText(table["schema"]) || null,
                    table: name,
                    engine: readText(database["connectionType"]) || null,
                    host: null,
                  }
                : null;
            })
            .filter((ref: BiTableRef | null): ref is BiTableRef => {
              return ref !== null;
            }),
        );
        const upstream: DataDashboardUpstream | undefined =
          buildBiDashboardUpstream({ tables: uniqueRefs });

        dashboards.push({
          externalId: id,
          name: readText(dashboard["name"]) || id,
          url: path
            ? `${base}/#/${site ? `site/${encodeURIComponent(site)}/` : ""}views/${path}`
            : null,
          folder: readText(workbook["projectName"]) || null,
          owner: readText(readObject(workbook["owner"])["name"]) || null,
          changedAt: readDate(dashboard["updatedAt"]),
          tables: uniqueRefs,
          ...(upstream ? { upstream } : {}),
        });
      }

      const pageInfo: JSONObject = readObject(connection["pageInfo"]);

      after =
        pageInfo["hasNextPage"] === true &&
        dashboards.length < MAX_BI_DASHBOARDS
          ? readText(pageInfo["endCursor"], 1_000) || null
          : null;
    } while (after);

    return dashboards.slice(0, MAX_BI_DASHBOARDS);
  }
}

export class LookerConnector {
  public static async read(
    input: BiReadInput,
  ): Promise<Array<BiDashboardRead>> {
    const transport: BiTransport = transportOf(input);
    const base: string = input.baseUrl;
    const tool: string = DataBiTool.Looker;
    const login: JSONObject = readObject(
      await requestJson({
        transport,
        tool,
        method: "POST",
        url: `${base}/api/4.0/login`,
        body: {
          client_id: requireText(input.credentials, "clientId", tool),
          client_secret: requireText(input.credentials, "clientSecret", tool),
        },
        formUrlEncoded: true,
      }),
    );
    const headers: Record<string, string> = {
      Authorization: `token ${readText(login["access_token"], 8_192)}`,
    };
    const get: (path: string) => Promise<unknown> = (
      path: string,
    ): Promise<unknown> => {
      return requestJson({
        transport,
        tool,
        method: "GET",
        url: `${base}${path}`,
        headers,
      });
    };
    const explores: Map<string, BiTableRef | null> = new Map();
    const exploreTable: (
      model: string,
      explore: string,
    ) => Promise<BiTableRef | null> = async (
      model: string,
      explore: string,
    ): Promise<BiTableRef | null> => {
      const key: string = `${model}\u0000${explore}`;

      if (!explores.has(key)) {
        try {
          const found: JSONObject = readObject(
            await get(
              `/api/4.0/lookml_models/${encodeURIComponent(model)}/explores/${encodeURIComponent(explore)}?fields=sql_table_name`,
            ),
          );
          const sqlTableName: string = readText(found["sql_table_name"], 1_000);

          explores.set(
            key,
            sqlTableName ? readQualifiedName(sqlTableName) : null,
          );
        } catch {
          explores.set(key, null);
        }
      }

      return explores.get(key) || null;
    };
    const dashboards: Array<BiDashboardRead> = [];

    for (const value of readArray(
      await get("/api/4.0/dashboards?fields=id,title"),
    ).slice(0, MAX_BI_DASHBOARDS)) {
      const id: string = readText(readObject(value)["id"]);

      if (!id) {
        continue;
      }

      const dashboard: JSONObject = readObject(
        await get(
          `/api/4.0/dashboards/${encodeURIComponent(id)}?fields=id,title,folder(name),user_name,updated_at,dashboard_elements(query(model,view),look(query(model,view)),result_maker(query(model,view)))`,
        ),
      );
      const refs: Array<BiTableRef> = [];
      const seenExplores: Map<string, DataDashboardDataset> = new Map();

      for (const elementValue of readArray(dashboard["dashboard_elements"])) {
        const element: JSONObject = readObject(elementValue);

        for (const query of [
          readObject(element["query"]),
          readObject(readObject(element["look"])["query"]),
          readObject(readObject(element["result_maker"])["query"]),
        ]) {
          const model: string = readText(query["model"]);
          const explore: string = readText(query["view"]);

          if (model && explore) {
            const ref: BiTableRef | null = await exploreTable(model, explore);

            if (ref) {
              refs.push(ref);
            }

            const exploreKey: string = `${model.toLowerCase()}\u0000${explore.toLowerCase()}`;

            if (!seenExplores.has(exploreKey)) {
              const source: DataBiSource | null = ref
                ? getNamedBiTableSource(ref)
                : null;

              seenExplores.set(exploreKey, {
                id: `looker:${model.toLowerCase()}/${explore.toLowerCase()}`,
                name: explore,
                workspace: model,
                sources: source ? [source] : [],
              });
            }
          }
        }
      }

      const uniqueRefs: Array<BiTableRef> = uniqueTables(refs);
      const upstream: DataDashboardUpstream | undefined =
        buildBiDashboardUpstream({
          datasets: Array.from(seenExplores.values()),
          tables: uniqueRefs,
        });

      dashboards.push({
        externalId: id,
        name: readText(dashboard["title"]) || `Dashboard ${id}`,
        url: `${base}/dashboards/${encodeURIComponent(id)}`,
        folder: readText(readObject(dashboard["folder"])["name"]) || null,
        owner: readText(dashboard["user_name"]) || null,
        changedAt: readDate(dashboard["updated_at"]),
        tables: uniqueRefs,
        ...(upstream ? { upstream } : {}),
      });
    }

    return dashboards;
  }
}

export class PowerBiConnector {
  public static async read(
    input: BiReadInput & {
      // How the read waits between asks of a scan's status, and tells the time: replaced in tests.
      wait?: ((ms: number) => Promise<void>) | undefined;
      clock?: (() => number) | undefined;
    },
  ): Promise<BiToolRead> {
    const transport: BiTransport = transportOf(input);
    const tool: string = DataBiTool.PowerBI;
    const tenantId: string = requireText(input.credentials, "tenantId", tool);
    const token: JSONObject = readObject(
      await requestJson({
        transport,
        tool,
        method: "POST",
        url: `https://login.microsoftonline.com/${encodeURIComponent(tenantId)}/oauth2/v2.0/token`,
        body: {
          grant_type: "client_credentials",
          client_id: requireText(input.credentials, "clientId", tool),
          client_secret: requireText(input.credentials, "clientSecret", tool),
          scope: "https://analysis.windows.net/powerbi/api/.default",
        },
        formUrlEncoded: true,
      }),
    );
    const headers: Record<string, string> = {
      Authorization: `Bearer ${readText(token["access_token"], 8_192)}`,
      "Content-Type": "application/json",
    };
    const get: (path: string) => Promise<unknown> = (
      path: string,
    ): Promise<unknown> => {
      return requestJson({
        transport,
        tool,
        method: "GET",
        url: `${POWER_BI_API}${path}`,
        headers,
      });
    };
    const now: Date = input.now || new Date();
    const timing: PowerBiScanTiming = {
      wait:
        input.wait ||
        ((ms: number): Promise<void> => {
          return new Promise((resolve: () => void) => {
            setTimeout(resolve, ms);
          });
        }),
      clock:
        input.clock ||
        ((): number => {
          return Date.now();
        }),
    };
    const api: PowerBiScannerApi = {
      get,
      post: (path: string, body: JSONObject): Promise<unknown> => {
        return requestJson({
          transport,
          tool,
          method: "POST",
          url: `${POWER_BI_API}${path}`,
          headers,
          body: JSON.stringify(body),
        });
      },
    };
    /*
     * Only the workspaces that changed since the last read, and those it
     * could not scan (PowerBiReadState, #9552). The whole tenant is listed
     * when nothing is kept, and once a day for the hourly read, which drops
     * what is gone; that read asks for the changes too, and scans again
     * only those, what is new, and what is a week old (#9901). The scans
     * earlier reads stopped waiting for are picked up first, while Power BI
     * keeps their results (#9697).
     */
    const kept: PowerBiReadState | null = readPowerBiReadState(input.readState);
    const plan: PowerBiScanPlan = planPowerBiScan({
      state: kept,
      now,
      isScheduled: Boolean(input.isScheduled),
    });
    const listed: Array<string> = await listPowerBiWorkspaces({
      api,
      modifiedSince: plan.isFull ? null : plan.modifiedSince,
      timing,
    });
    /*
     * A whole read's changes, one more of Power BI's 30 listings an hour:
     * what it scans again. Without them it scans every workspace, as it did
     * before #9901.
     */
    let changed: Array<string> | null = null;

    if (plan.isFull && plan.modifiedSince) {
      try {
        changed = await listPowerBiWorkspaces({
          api,
          modifiedSince: plan.modifiedSince,
          timing,
        });
      } catch {
        changed = null;
      }
    }

    const pickUps: ReturnType<typeof getPowerBiPickUps> = getPowerBiPickUps({
      state: kept,
      now,
    });
    const requestedIds: Array<string> = getPowerBiWorkspacesToScan({
      state: kept,
      plan,
      listedIds: listed,
      changedIds: changed,
      pickUp: pickUps.pickUp,
      expiredWorkspaceIds: pickUps.expiredWorkspaceIds,
      now,
    });
    const waitInMs: number = input.isScheduled
      ? POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS
      : POWER_BI_ASKED_SCAN_WAIT_IN_MS;
    const run: PowerBiScanRun = await runPowerBiScans({
      api,
      workspaceIds: requestedIds,
      pickUp: pickUps.pickUp,
      timing,
      waitInMs,
    });
    const merged: ReturnType<typeof mergePowerBiWorkspaces> =
      mergePowerBiWorkspaces({
        kept: kept?.workspaces || [],
        isFull: plan.isFull,
        listedIds: listed,
        scans: run.outcomes.map(
          (outcome: PowerBiScanOutcome): PowerBiScanMerge => {
            if (outcome.kind === "scanned") {
              return {
                workspaceIds: outcome.workspaceIds,
                // Each with when its scan started: how old it is, for the daily read.
                read: readPowerBiWorkspaces([outcome.result]).map(
                  (workspace: PowerBiWorkspaceRead): PowerBiWorkspaceRead => {
                    return { ...workspace, scannedAt: outcome.startedAt };
                  },
                ),
              };
            }

            return outcome.kind === "running"
              ? {
                  workspaceIds: outcome.workspaceIds,
                  pending: {
                    scanId: outcome.scanId,
                    workspaceIds: outcome.workspaceIds,
                    startedAt: outcome.startedAt,
                  },
                }
              : { workspaceIds: outcome.workspaceIds };
          },
        ),
      });
    /*
     * What the next read starts from, kept even when this one shows nothing
     * yet. Every workspace listed is in it - read, kept, or still to scan -
     * unless the tenant is too big to keep, which lets go of what shows
     * least (writePowerBiReadState, #9901).
     */
    const nextState: (
      dataflows: Pick<PowerBiReadState, "dataflows" | "dataflowExports">,
    ) => JSONObject | null = (
      dataflows: Pick<PowerBiReadState, "dataflows" | "dataflowExports">,
    ): JSONObject | null => {
      return writePowerBiReadState(
        {
          version: POWER_BI_READ_STATE_VERSION,
          scannedFrom: now.toISOString(),
          fullScanAt:
            plan.isFull || !kept ? now.toISOString() : kept.fullScanAt,
          pendingWorkspaceIds: merged.pendingWorkspaceIds,
          pendingScans: merged.pendingScans,
          workspaces: merged.workspaces,
          hasEveryWorkspace: true,
          ...dataflows,
        },
        MAX_BI_DASHBOARDS,
      );
    };
    const settled: {
      unscanned: Array<PowerBiUnscanned>;
      running: Array<PowerBiPendingScan>;
    } = settlePowerBiScans(run.outcomes);

    /*
     * Nothing read, and nothing kept to stand in for it - a first read, or
     * one of a tenant too big to keep any workspace of (#9901): the read
     * fails, with Power BI's reason, and changes no dashboard. Scans still
     * running are kept all the same, so the next read picks them up rather
     * than starting over.
     */
    if (
      (!kept || !kept.hasEveryWorkspace) &&
      run.scanned.length === 0 &&
      merged.workspaces.length === 0 &&
      (settled.unscanned.length > 0 || settled.running.length > 0)
    ) {
      if (settled.running.length > 0) {
        throw new BiReadKeptStateError(
          describeRunningScans(settled.running, waitInMs, {
            isFirstRead: !kept,
          })!,
          nextState({
            dataflows: kept?.dataflows || new Map(),
            dataflowExports: kept?.dataflowExports || [],
          }),
        );
      }

      throw new Error(settled.unscanned[0]!.reason);
    }
    /*
     * The dataflows the charted datasets read: each one's definition, kept
     * or exported now within Power BI's hourly limit, says which tables its
     * entities read (PowerBiDataflows, #9551).
     */
    const dataflowRead: PowerBiDataflowsRead = await readPowerBiDataflows({
      entities: getChartedDataflowEntities(
        composePowerBiScan(
          merged.workspaces,
          MAX_BI_DASHBOARDS,
          kept?.dataflows,
        ),
      ),
      index: indexWorkspaceDataflows(merged.workspaces),
      kept: kept?.dataflows || new Map(),
      exportedAt: kept?.dataflowExports || [],
      now,
      exportDefinition: (dataflowId: string): Promise<unknown> => {
        return get(`/admin/dataflows/${encodeURIComponent(dataflowId)}/export`);
      },
    });
    const scanned: PowerBiScanRead = composePowerBiScan(
      merged.workspaces,
      MAX_BI_DASHBOARDS,
      dataflowRead.definitions,
    );
    const scanWarnings: Array<string> = [
      describeUnscannedWorkspaces(settled.unscanned),
      describeRunningScans(settled.running, waitInMs),
    ].filter((warning: string | null): warning is string => {
      return Boolean(warning);
    });
    const datasets: Map<string, PowerBiDataset> = scanned.datasets;
    const items: Array<{ read: BiDashboardRead; datasetIds: Array<string> }> =
      scanned.items.map(
        (
          item: PowerBiItem,
        ): { read: BiDashboardRead; datasetIds: Array<string> } => {
          return {
            read: {
              externalId: item.externalId,
              name: item.name,
              url: item.url,
              folder: item.folder,
              owner: item.owner,
              changedAt: item.changedAt,
              tables: getPowerBiTables(datasets, item.datasetIds),
              upstream: getPowerBiUpstream(datasets, item.datasetIds),
            },
            datasetIds: item.datasetIds,
          };
        },
      );
    // Every dataset a report or dashboard read charts, in lower case.
    const chartedIds: Array<string> = Array.from(
      new Set(
        items.flatMap(
          (item: {
            read: BiDashboardRead;
            datasetIds: Array<string>;
          }): Array<string> => {
            return item.datasetIds;
          },
        ),
      ),
    );
    const warnings: Array<string> = [];
    let refreshRead: PowerBiRefreshRead = {
      refreshes: new Map(),
      warnings: [],
    };

    try {
      refreshRead = await readPowerBiRefreshes({
        get,
        datasets: chartedIds
          .map((datasetId: string): PowerBiRefreshTarget | null => {
            const dataset: PowerBiDataset | undefined = datasets.get(datasetId);

            return dataset
              ? {
                  datasetId: dataset.datasetId,
                  workspaceId: dataset.workspaceId,
                  onCapacity: dataset.onCapacity,
                }
              : null;
          })
          .filter(
            (
              target: PowerBiRefreshTarget | null,
            ): target is PowerBiRefreshTarget => {
              return target !== null;
            },
          ),
        now,
      });
    } catch (error) {
      warnings.push(
        `Refreshes were not read: ${error instanceof Error ? error.message : String(error)}`,
      );
    }

    for (const item of items) {
      item.read.refresh = combineRefreshHistories(
        item.datasetIds.map(
          (
            datasetId: string,
          ): DataDashboardRefreshHistory | null | undefined => {
            return refreshRead.refreshes.has(datasetId)
              ? refreshRead.refreshes.get(datasetId)
              : undefined;
          },
        ),
      );
    }

    const dashboards: Array<BiDashboardRead> = items.map(
      (item: { read: BiDashboardRead }): BiDashboardRead => {
        return item.read;
      },
    );
    const chartedDatasets: Array<PowerBiDataset> = chartedIds
      .map((datasetId: string): PowerBiDataset | undefined => {
        return datasets.get(datasetId);
      })
      .filter(
        (dataset: PowerBiDataset | undefined): dataset is PowerBiDataset => {
          return dataset !== undefined;
        },
      );
    // Each charted dataset with its refreshes: undefined where they were not read.
    const datasetReads: Array<DataBiDatasetRead> = chartedDatasets.map(
      (dataset: PowerBiDataset): DataBiDatasetRead => {
        const datasetId: string = dataset.datasetId.toLowerCase();

        return {
          datasetId,
          name: dataset.name,
          workspace: dataset.workspace,
          refresh: refreshRead.refreshes.has(datasetId)
            ? refreshRead.refreshes.get(datasetId)
            : undefined,
        };
      },
    );
    let usage: BiUsageRead | null = null;

    try {
      const usageRead: Awaited<ReturnType<typeof readPowerBiUsage>> =
        await readPowerBiUsage({
          get,
          cursor: input.usageCursor || { from: null, until: null },
          now,
          items: new Map(
            dashboards.map((dashboard: BiDashboardRead): [string, string] => {
              return [dashboard.externalId.toLowerCase(), dashboard.externalId];
            }),
          ),
        });

      usage = usageRead.usage;

      if (usageRead.warning) {
        warnings.push(usageRead.warning);
      }
    } catch (error) {
      warnings.push(
        `Views were not read: ${error instanceof Error ? error.message : String(error)}`,
      );
    }

    return {
      dashboards,
      usage,
      warnings: [...scanWarnings, ...refreshRead.warnings, ...warnings],
      datasets: datasetReads,
      datasetFacts: getPowerBiDatasetFacts(chartedDatasets),
      sources: collectBiSources(
        chartedDatasets.map((dataset: PowerBiDataset): BiSourceReader => {
          return { sources: dataset.sources, tables: dataset.tables };
        }),
      ),
      // What the next read starts from: null for a tenant too big to keep, scanned whole each time.
      readState: nextState({
        dataflows: dataflowRead.kept,
        dataflowExports: dataflowRead.exportedAt,
      }),
    };
  }
}

// A tool's dashboards, by the tool's own reader.
/*
 * Hightouch: a sync copies a model into a destination. A model is a table, or
 * SQL naming its tables; a dbt or visual model says neither, so it names none.
 */
export class HightouchConnector {
  public static async read(
    input: BiReadInput,
  ): Promise<Array<BiDashboardRead>> {
    const apiKey: string = requireText(
      input.credentials,
      "apiKey",
      "Hightouch",
    );
    const transport: BiTransport = transportOf(input);
    const list: (path: string) => Promise<Array<JSONObject>> = async (
      path: string,
    ): Promise<Array<JSONObject>> => {
      const items: Array<JSONObject> = [];

      for (let offset: number = 0; offset < MAX_BI_DASHBOARDS; ) {
        const page: JSONObject = readObject(
          await requestJson({
            transport,
            tool: "Hightouch",
            method: "GET",
            url: `${HIGHTOUCH_API}/${path}?limit=${HIGHTOUCH_PAGE_SIZE}&offset=${offset}`,
            headers: { Authorization: `Bearer ${apiKey}` },
          }),
        );
        const data: Array<unknown> = readArray(page["data"]);

        items.push(...data.map(readObject));
        offset += HIGHTOUCH_PAGE_SIZE;

        if (page["hasMore"] !== true || data.length === 0) {
          break;
        }
      }

      return items;
    };
    const byId: (items: Array<JSONObject>) => Map<string, JSONObject> = (
      items: Array<JSONObject>,
    ): Map<string, JSONObject> => {
      return new Map(
        items.map((item: JSONObject): [string, JSONObject] => {
          return [readText(item["id"]), item];
        }),
      );
    };
    const [syncs, models, destinations]: [
      Array<JSONObject>,
      Map<string, JSONObject>,
      Map<string, JSONObject>,
    ] = [
      await list("syncs"),
      byId(await list("models")),
      byId(await list("destinations")),
    ];

    return syncs.map((sync: JSONObject): BiDashboardRead => {
      const model: JSONObject =
        models.get(readText(sync["modelId"])) || ({} as JSONObject);
      const destination: JSONObject =
        destinations.get(readText(sync["destinationId"])) || ({} as JSONObject);
      const modelName: string = readText(model["name"]);
      const modelId: string = readText(model["id"]);
      const from: string = modelName || readText(sync["slug"]);
      const to: string = readText(destination["name"]);
      const uniqueRefs: Array<BiTableRef> = uniqueTables(
        readHightouchModelTables(model),
      );
      const modelSources: Array<DataBiSource> = uniqueRefs
        .map(getNamedBiTableSource)
        .filter((source: DataBiSource | null): source is DataBiSource => {
          return source !== null;
        });
      const upstream: DataDashboardUpstream | undefined =
        buildBiDashboardUpstream({
          datasets: modelName
            ? [
                {
                  id: modelId ? `hightouch:${modelId.toLowerCase()}` : null,
                  name: modelName,
                  workspace: null,
                  sources: modelSources,
                },
              ]
            : [],
          tables: uniqueRefs,
        });

      return {
        externalId: readText(sync["id"]),
        name: to ? `${from} to ${to}` : from,
        url: null,
        folder: REVERSE_ETL_FOLDER,
        owner: null,
        changedAt: readDate(sync["lastRunAt"]),
        tables: uniqueRefs,
        ...(upstream ? { upstream } : {}),
      };
    });
  }
}

export function readHightouchModelTables(model: JSONObject): Array<BiTableRef> {
  const table: string = readText(readObject(model["table"])["name"]);

  if (table) {
    const ref: BiTableRef | null = readQualifiedName(table);

    return ref ? [ref] : [];
  }

  const sql: string = readText(readObject(model["raw"])["sql"], 100_000);

  return sql ? readSqlTables(sql) : [];
}

// Census: a sync's source is a table, its destination an object in another tool.
export class CensusConnector {
  public static async read(
    input: BiReadInput,
  ): Promise<Array<BiDashboardRead>> {
    const apiKey: string = requireText(input.credentials, "apiKey", "Census");
    const transport: BiTransport = transportOf(input);
    const api: string =
      readText(input.credentials["region"]).toLowerCase() === "eu"
        ? CENSUS_EU_API
        : CENSUS_API;
    const dashboards: Array<BiDashboardRead> = [];

    for (let page: number | null = 1; page; ) {
      const answer: JSONObject = readObject(
        await requestJson({
          transport,
          tool: "Census",
          method: "GET",
          url: `${api}/syncs?page=${page}&per_page=${CENSUS_PAGE_SIZE}`,
          headers: { Authorization: `Bearer ${apiKey}` },
        }),
      );

      for (const raw of readArray(answer["data"])) {
        dashboards.push(readCensusSync(readObject(raw)));
      }

      const next: unknown = readObject(answer["pagination"])["next_page"];

      page =
        typeof next === "number" && dashboards.length < MAX_BI_DASHBOARDS
          ? next
          : null;
    }

    return dashboards;
  }
}

export function readCensusSync(sync: JSONObject): BiDashboardRead {
  const source: JSONObject = readObject(
    readObject(sync["source_attributes"])["object"],
  );
  const table: string = readText(source["table_name"]);
  const to: string = readText(
    readObject(sync["destination_attributes"])["object"],
  );
  const tables: Array<BiTableRef> = table
    ? [
        {
          database: readText(source["table_catalog"]) || null,
          schema: readText(source["table_schema"]) || null,
          table,
          engine: null,
          host: null,
        },
      ]
    : [];
  const sourceType: string = readText(source["type"]).toLowerCase();
  const modelName: string =
    !table && sourceType === "model" ? readText(source["name"]) : "";
  const upstream: DataDashboardUpstream | undefined = buildBiDashboardUpstream({
    datasets: modelName
      ? [{ id: null, name: modelName, workspace: null, sources: [] }]
      : [],
    tables,
  });

  return {
    externalId: readText(sync["id"]),
    name: readText(sync["label"]) || (to ? `${table} to ${to}` : table),
    url: null,
    folder: REVERSE_ETL_FOLDER,
    owner: null,
    changedAt: readDate(sync["updated_at"]),
    tables,
    ...(upstream ? { upstream } : {}),
  };
}

// A tool's dashboards, read by the tool's own reader, with its views and what could not be read.
export async function readBiTool(
  tool: DataBiTool,
  input: BiReadInput,
): Promise<BiToolRead> {
  const dashboardsOnly: (dashboards: Array<BiDashboardRead>) => BiToolRead = (
    dashboards: Array<BiDashboardRead>,
  ): BiToolRead => {
    return { dashboards, usage: null, warnings: [] };
  };

  switch (tool) {
    case DataBiTool.Metabase:
      return dashboardsOnly(await MetabaseConnector.read(input));
    case DataBiTool.Superset:
      return dashboardsOnly(await SupersetConnector.read(input));
    case DataBiTool.Tableau:
      return dashboardsOnly(await TableauConnector.read(input));
    case DataBiTool.Looker:
      return dashboardsOnly(await LookerConnector.read(input));
    case DataBiTool.PowerBI:
      return await PowerBiConnector.read(input);
    case DataBiTool.Hightouch:
      return dashboardsOnly(await HightouchConnector.read(input));
    case DataBiTool.Census:
      return dashboardsOnly(await CensusConnector.read(input));
    default:
      throw new Error(`OneUptime cannot read ${String(tool)} yet.`);
  }
}

export async function readBiDashboards(
  tool: DataBiTool,
  input: BiReadInput,
): Promise<Array<BiDashboardRead>> {
  return (await readBiTool(tool, input)).dashboards;
}
