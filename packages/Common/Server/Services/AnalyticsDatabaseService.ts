import { WorkflowHostname } from "../EnvironmentConfig";
import { parseBooleanEnvVar } from "../Utils/EnvParse";
import ClickhouseDatabase, {
  ClickhouseAppInstance,
  ClickhouseClient,
  ClickhouseIngestInstance,
  ClickhouseMigrationInstance,
} from "../Infrastructure/ClickhouseDatabase";
import CountBy from "../Types/AnalyticsDatabase/CountBy";
import ExistsBy from "../Types/AnalyticsDatabase/ExistsBy";
import CreateBy from "../Types/AnalyticsDatabase/CreateBy";
import CreateManyBy from "../Types/AnalyticsDatabase/CreateManyBy";
import DeleteBy from "../Types/AnalyticsDatabase/DeleteBy";
import FindBy from "../Types/AnalyticsDatabase/FindBy";
import FindOneBy from "../Types/AnalyticsDatabase/FindOneBy";
import FindOneByID from "../Types/AnalyticsDatabase/FindOneByID";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import SpanUtil from "../Utils/Telemetry/SpanUtil";
import TelemetryUsageIngestTracker, {
  TelemetryUsageRowSummary,
} from "../Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import SecurityDataArrivals from "../Utils/SecurityEvent/SecurityDataArrivals";
import { EventLoopBudget } from "../Utils/EventLoop";
import {
  DatabaseTriggerType,
  OnCreate,
  OnDelete,
  OnFind,
  OnUpdate,
} from "../Types/AnalyticsDatabase/Hooks";
import ModelPermission, {
  CheckReadPermissionType,
} from "../Types/AnalyticsDatabase/ModelPermission";
import Select from "../Types/AnalyticsDatabase/Select";
import UpdateBy from "../Types/AnalyticsDatabase/UpdateBy";
import RowDeletion, {
  RowDeletionKind,
  RowDeletionStatements,
} from "../Utils/AnalyticsDatabase/RowDeletion";
import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../Utils/AnalyticsDatabase/StatementGenerator";
import {
  getGlobalReadGuardrailSettings,
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
  TimeoutOverflowMode,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import ClickhouseReadResult, {
  ClickhouseReadLimits,
  ClickhouseRowsRead,
} from "../Utils/AnalyticsDatabase/ClickhouseReadResult";
import {
  getDistributedDdlTaskTimeoutSeconds,
  getStorageTableName,
  onClusterClause,
} from "../Utils/AnalyticsDatabase/ClusterConfig";
import logger, { LogAttributes } from "../Utils/Logger";
import Realtime from "../Utils/Realtime";
import {
  RealtimeReadAccess,
  RealtimeReader,
  normalizeRealtimeId,
} from "../Utils/Realtime/RealtimeReadAccess";
import TelemetryReadScopeUtil, {
  TelemetryReadScope,
} from "../Utils/Telemetry/TelemetryReadScope";
import Query from "../Types/AnalyticsDatabase/Query";
import { OwnedThroughMetadata } from "../../Types/Database/AccessControl/OwnedThrough";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import StreamUtil from "../Utils/Stream";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../Utils/AnalyticsDatabase/JsonEachRowBody";
import JsonCompactEachRowBody, {
  JSON_COMPACT_EACH_ROW_INSERT_SETTINGS,
  JSON_COMPACT_EACH_ROW_WITH_NAMES,
  JsonCompactEachRowLines,
  isJsonCompactInsertEnabled,
} from "../Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import {
  InsertBodyCompression,
  compressInsertBody,
  getContentEncoding,
  readInsertBodyCompression,
} from "../Utils/AnalyticsDatabase/InsertBodyCompression";
import BaseService from "./BaseService";
import {
  ClickHouseSettings,
  CommandResult,
  ExecParams,
  ExecResult,
  ResponseJSON,
  ResultSet,
} from "@clickhouse/client";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import { WorkflowRoute } from "../../ServiceRoute";
import Protocol from "../../Types/API/Protocol";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import AnalyticsTableColumn from "../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import DatabaseCommonInteractionPropsUtil from "../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import Exception from "../../Types/Exception/Exception";
import ExceptionCode from "../../Types/Exception/ExceptionCode";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import ServerException from "../../Types/Exception/ServerException";
import QueryTimeoutException from "../../Types/Exception/QueryTimeoutException";
import ServiceUnavailableException from "../../Types/Exception/ServiceUnavailableException";
import { CLICKHOUSE_RECONNECT_INTERVAL_SECONDS } from "../Infrastructure/ClickhouseReconnect";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import Text from "../../Types/Text";
import Typeof from "../../Types/Typeof";
import API from "../../Utils/API";
import { Stream } from "node:stream";
import AggregateBy, {
  AggregateUtil,
} from "../Types/AnalyticsDatabase/AggregateBy";
import AggregationInterval from "../../Types/BaseDatabase/AggregationInterval";
import AggregatedResult from "../../Types/BaseDatabase/AggregatedResult";
import AggregationType from "../../Types/BaseDatabase/AggregationType";
import Sort from "../Types/AnalyticsDatabase/Sort";
import AggregatedModel from "../../Types/BaseDatabase/AggregatedModel";
import ModelEventType from "../../Types/Realtime/ModelEventType";
import CallerPlan from "../Utils/Billing/CallerPlan";
import ProductWriteRefusal from "../Utils/ServerProducts/ProductWriteRefusal";
import DatabaseRequestType from "../Types/BaseDatabase/DatabaseRequestType";
import PlanGates from "../Types/Database/Permissions/PlanGates";

export type Results = ResultSet<"JSON">;

// One window of a countPerWindow.
export interface WindowCount {
  // Where the window starts.
  time: Date;
  count: number;
  /*
   * Asked for with withVisibleUntil: the earliest retentionDate of the rows
   * counted, from which a read of the same rows counts fewer.
   */
  visibleUntil?: Date | undefined;
}

// One window's count of the rows with one value (countPerWindowAndValue).
export interface WindowValueCount extends WindowCount {
  value: string;
}

// A count per window: its statement, and how one of its rows reads.
interface CountPerWindowRead {
  statement: Statement;
  toWindowCount: (row: JSONObject) => WindowCount;
}

// How a read is sent (AnalyticsDatabaseService.toReadRequest).
interface ClickhouseReadRequest {
  client: ClickhouseClient;
  query: string;
  queryParams: Record<string, unknown> | undefined;
  timeLimitInSeconds: number | undefined;
  // The rows and bytes it may read, named when it is refused for its size.
  readLimits: ClickhouseReadLimits;
  clickhouseSettings: ClickHouseSettings | undefined;
}
export type DbJSONResponse = ResponseJSON<{
  data?: Array<JSONObject>;
}>;

/*
 * Re-exported so callers outside Common (e.g. App data migrations) can type
 * per-call settings without depending on @clickhouse/client directly.
 */
export type { ClickHouseSettings } from "@clickhouse/client";

/**
 * Optional per-call knobs for `execute` / `executeQuery`, threaded into
 * `client.exec` / `client.query`. Long-running statements (e.g. the
 * telemetry V3 backfill's INSERT...SELECT chunks) need per-call
 * `clickhouse_settings` — notably `send_progress_in_http_headers`, which
 * keeps the HTTP socket non-idle so the client's `request_timeout`
 * (enforced as a socket *idle* timer, see ClickhouseConfig.ts) never
 * destroys a healthy request — and a deterministic `query_id` so a retry
 * can find a still-running or already-finished predecessor in
 * `system.processes` / `system.query_log`. Additive: callers that pass
 * nothing get the exact pre-existing behavior.
 */
export interface ClickhouseExecuteOptions {
  clickhouseSettings?: ClickHouseSettings | undefined;
  queryId?: string | undefined;
  /**
   * Route this statement through the dedicated migration pool
   * (ClickhouseMigrationInstance) instead of the App pool. The migration pool
   * has a much higher `request_timeout` (socket-idle ceiling) so a long DDL /
   * mutation / INSERT...SELECT is not destroyed at the App pool's 58s. Schema
   * sync and data migrations set this (via MigrationExecuteOptions); the read /
   * write hot path leaves it unset and keeps the 58s App pool.
   */
  useMigrationConnection?: boolean | undefined;
}

/**
 * Standard options for every schema-sync / data-migration statement. Two
 * layers of protection against the socket-idle `request_timeout` killing a
 * long migration:
 *   1. `useMigrationConnection` routes through ClickhouseMigrationInstance
 *      (30-minute idle ceiling) — reliable even for pure-DDL / ON CLUSTER
 *      coordination that streams no bytes at all.
 *   2. `send_progress_in_http_headers` makes the server emit periodic
 *      X-ClickHouse-Progress header lines for data-rewriting statements
 *      (MODIFY COLUMN rewrites, MATERIALIZE, INSERT...SELECT), keeping the
 *      socket non-idle so the request completes instead of timing out.
 * Pass this as the second arg to `execute` / `executeQuery` from migration
 * code. The schema-mutating helpers on this service default to it already.
 */
export const MigrationExecuteOptions: ClickhouseExecuteOptions = {
  useMigrationConnection: true,
  clickhouseSettings: {
    send_progress_in_http_headers: 1,
    /*
     * Emit a progress header every 10s — well under the App pool's 58s and the
     * migration pool's 30-minute idle ceiling.
     */
    http_headers_progress_interval_ms: "10000",
    /*
     * ON CLUSTER DDL is queued in Keeper and executed by each host's DDLWorker
     * sequentially, so on a busy or backlogged cluster a host can be healthy
     * yet not reach the task within the wait window. The server default output
     * mode (`throw`) turns that into TIMEOUT_EXCEEDED (code 159) and aborts
     * the whole migrate run — even though the task stays queued and the hosts
     * execute it in the background (until the DDL queue evicts it:
     * task_max_lifetime, one week, or falling more than max_tasks_in_queue
     * entries behind). `null_status_on_timeout` returns NULL for the hosts
     * that haven't finished yet instead of throwing, while a real DDL failure
     * on any host that did run it within the window still throws. Safe because
     * every schema statement here is idempotent (IF NOT EXISTS / OR REPLACE)
     * and, with the default `distributed_ddl.pool_size = 1`, later DDL queues
     * strictly behind earlier DDL on each host. Migrate.ts additionally warns
     * at end of run when the DDL queue still has unfinished tasks. Note these
     * options are also reused by runtime ALTER ... DELETE mutations (session
     * erasure / pin materialization); timeout-as-success is acceptable there
     * too since a mutation is durable once enqueued. Requires ClickHouse >=
     * 21.4 (older servers reject the setting as unknown).
     */
    distributed_ddl_output_mode: "null_status_on_timeout",
    /*
     * Int64 settings are typed as strings by @clickhouse/client. Read at
     * module load; env is static for the life of the process. The migration
     * pool's socket-idle ceiling scales with this value (ClickhouseConfig.ts)
     * so a raised wait isn't killed client-side.
     */
    distributed_ddl_task_timeout: String(getDistributedDdlTaskTimeoutSeconds()),
  },
};

// How insertJsonRows and insertJsonEachRowLines send an insert.
export interface InsertJsonRowsOptions {
  /**
   * Explicit deduplication token for this insert, which makes it
   * synchronous (getInsertJsonRowsSettings, #11536) - unless the
   * caller asks for an async insert, which is then sent without it.
   * Callers must guarantee the token is stable across retries of the
   * same logical insert and unique otherwise.
   */
  dedupToken?: string | undefined;
  /** Extra per-insert ClickHouse settings, merged last. */
  clickhouseSettings?: ClickHouseSettings | undefined;
}

// An insert's body, in pieces, and the format ClickHouse is to read it as.
interface InsertBody {
  format: string;
  chunks: Array<Buffer>;
}

/*
 * The settings an insertJsonRows sends (#11536). A dedup token rides only a
 * SYNCHRONOUS insert: OneUptime inserts into Distributed tables, and
 * through one an async flush is deduplicated under its first entry's token
 * alone, so a retry under a token that led an earlier flush drops a later
 * flush it leads whole - other inserts' rows with it - while a synchronous
 * insert keeps its own token for its own block, on a local shard and
 * through a batched background send to a remote one (#11441, App's
 * InsertDedupTokensAsyncClickhouse). So:
 *
 *   - an explicit token makes the insert synchronous, carrying it;
 *   - a caller that asks for an async insert (async_insert: 1) - the fan-in
 *     writer always does - is sent without its token: a retry may then land
 *     twice, and never drops anyone else's rows;
 *   - with no token, the insert is async as it always was.
 *
 * Only an explicit token counts. No telemetry job carries one of its own
 * (ProcessTelemetry, #11545), so a job's direct inserts stay async however
 * much it sends. TELEMETRY_WAIT_FOR_ASYNC_INSERT (shouldWaitForAsyncInsert
 * below) is the ack mode of every async insert.
 */
export function getInsertJsonRowsSettings(data: {
  dedupToken?: string | undefined;
  clickhouseSettings?: ClickHouseSettings | undefined;
  waitsForAsyncInsert: boolean;
}): ClickHouseSettings {
  const asked: ClickHouseSettings = data.clickhouseSettings || {};
  const asksForAsync: boolean = String(asked.async_insert) === "1";

  if (data.dedupToken && !asksForAsync) {
    return {
      ...asked,
      async_insert: 0,
      insert_deduplication_token: data.dedupToken,
    };
  }

  const settings: ClickHouseSettings = {
    async_insert: 1,
    wait_for_async_insert: data.waitsForAsyncInsert ? 1 : 0,
    ...asked,
  };

  // Never a token on an async insert, whoever asked for one.
  delete settings.insert_deduplication_token;
  delete settings.async_insert_deduplicate;

  return settings;
}

/*
 * Ack mode for telemetry ClickHouse inserts.
 *
 * Default (true): wait_for_async_insert=1 — an insert is acked once
 * ClickHouse has flushed its async-insert buffer into a part, so an ack
 * means the rows are stored, and a flush that fails (TOO_MANY_PARTS,
 * MEMORY_LIMIT_EXCEEDED) fails the insert that carried them: the fan-in
 * writer retries it, and holds it while ClickHouse keeps refusing (HOLD,
 * DON'T DROP), instead of the rows vanishing after the job completed.
 *
 * Until 2026-11-30 the default was false, fire-and-forget: ClickHouse acked
 * once a batch was in its buffer, and a flush that failed - or a ClickHouse
 * that restarted before flushing - lost rows whose jobs had completed, with
 * nothing but a line in system.asynchronous_insert_log to say so. On
 * 2026-11-27 ClickHouse refused metric inserts for an hour; whatever it
 * refused at flush time is gone without a record.
 *
 * The cost of waiting is time, not throughput: the fan-in writer sends few,
 * large inserts (TelemetryFanInWriter), each insert waits at most the
 * buffer's busy timeout (about a second) for its flush, and a pod never has
 * more than TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS inserts open, so
 * ClickHouse sees at most (pods × that) inserts waiting at once - the
 * telemetry-writer tier makes it (writer pods × that).
 *
 * Every create of an analytics row follows it too (createMany, #11819):
 * audit log entries, incident and alert metrics, the REST API's creates. A
 * create's rows wait in the buffer at most StatementGenerator's
 * CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS (200 ms), and then for their write.
 *
 * TELEMETRY_WAIT_FOR_ASYNC_INSERT=false keeps the fire-and-forget acks, for
 * both.
 */
export function shouldWaitForAsyncInsert(): boolean {
  const raw: string = (process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] || "")
    .trim()
    .toLowerCase();
  return raw !== "false" && raw !== "0";
}

/*
 * How long a count may run. Below the ClickHouse client's 58s
 * request_timeout, so the server answers (or refuses) before the client
 * gives up on it.
 */
const COUNT_MAX_EXECUTION_TIME_IN_SECONDS: number = 45;

/*
 * The names a paged find's statement gives its page bound
 * (AnalyticsDatabaseService.toSortKeyPageBound): the page's own sort-key
 * values with their in-page offset, and the sorted first `skip + limit`
 * values they are cut from. Two underscores, so no model column can ever
 * be shadowed by them (AnalyticsSortKeyPageBoundScope pins that).
 */
export const SORT_KEY_PAGE_BOUND_ALIAS: string = "__sortKeyPage";
export const SORT_KEY_PAGE_VALUES_ALIAS: string = "__sortKeyTopValues";

/*
 * What a paged find adds to its statement to read only the rows its page
 * can hold: a WITH clause in front of the SELECT, a condition on the
 * WHERE, and the OFFSET that replaces `skip`.
 */
export interface SortKeyPageBound {
  withClause: Statement;
  whereCondition: Statement;
  offset: Statement;
}

/*
 * One attribute a usage scan reads its rows by (groupTelemetryUsageByService,
 * getDaysWithRows): the rows whose `attributes` map holds `value` under
 * `key` (isEqual true), or every other row (isEqual false).
 */
export interface TelemetryUsageAttributeFilter {
  key: string;
  value: string;
  isEqual: boolean;
}

/*
 * How many first-row reads one statement joins (readFirstRows). Each read
 * binds its own parameters, up to a dozen, and every parameter is a field
 * of the request's URL, of which ClickHouse 26.7 takes 1,000
 * (http_max_fields): 50 reads stay well inside it.
 */
export const FIRST_ROW_READS_PER_STATEMENT: number = 50;

/*
 * The most rows getProjectIdsWithRows reads in its one read of a page of
 * projects. ClickHouse (26.7) stops a read under max_rows_to_read once it
 * has read that many rows, not when the ranges it opens hold more, so a page
 * holding more costs about this many rows - plus the blocks its threads had
 * started on - before it is asked about project by project instead, each
 * read stopping at the project's first row. 100 million rows of the few
 * narrow columns that read touches take ClickHouse a second or two; past
 * that, asking project by project costs less.
 */
export const PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ: number = 100_000_000;

export default class AnalyticsDatabaseService<
  TBaseModel extends AnalyticsBaseModel,
> extends BaseService {
  public modelType!: { new (): TBaseModel };
  public database!: ClickhouseDatabase;
  public ingestDatabase!: ClickhouseDatabase;
  public migrationDatabase!: ClickhouseDatabase;
  public model!: TBaseModel;
  public databaseClient!: ClickhouseClient | null;
  public ingestDatabaseClient!: ClickhouseClient | null;
  public migrationDatabaseClient!: ClickhouseClient | null;
  public statementGenerator!: StatementGenerator<TBaseModel>;

  public constructor(data: {
    modelType: { new (): TBaseModel };
    database?: ClickhouseDatabase | undefined;
    ingestDatabase?: ClickhouseDatabase | undefined;
  }) {
    super();
    this.modelType = data.modelType;
    this.model = new this.modelType();
    if (data.database) {
      this.database = data.database; // used for testing.
    } else {
      this.database = ClickhouseAppInstance; // default database
    }

    if (data.ingestDatabase) {
      this.ingestDatabase = data.ingestDatabase;
    } else {
      this.ingestDatabase = ClickhouseIngestInstance;
    }

    /*
     * Migrations route through their own pool (higher socket-idle timeout) via
     * MigrationExecuteOptions. In tests `data.database` is the in-test instance,
     * so reuse it there to keep tests on a single mocked client.
     */
    this.migrationDatabase = data.database || ClickhouseMigrationInstance;

    this.databaseClient = this.database.getDataSource();
    this.ingestDatabaseClient = this.ingestDatabase.getDataSource();
    this.migrationDatabaseClient = this.migrationDatabase.getDataSource();

    this.statementGenerator = new StatementGenerator<TBaseModel>({
      modelType: this.modelType,
      database: this.database,
    });
  }

  @CaptureSpan()
  public async insertJsonRows(
    rows: Array<JSONObject>,
    options?: InsertJsonRowsOptions,
  ): Promise<void> {
    if (!rows || rows.length === 0) {
      return;
    }

    /*
     * The rows as JSONCompactEachRowWithNames: the columns named once, on
     * the body's first line, and each row an array of its values. That is a
     * quarter to a half fewer bytes to write, gzip and parse, and ClickHouse
     * stores the same rows (#12225, JsonCompactEachRowBody). Rows that
     * cannot go that way, and every insert while
     * CLICKHOUSE_INSERT_JSON_COMPACT=false, go as JSONEachRow, as before:
     * what client.insert({ table, values: rows, format: "JSONEachRow" })
     * sends. Either way the body is written in pieces rather than as one
     * string of every row, and a row that cannot be written throws before
     * a request is made, as it did in the client's encoder.
     */
    await this.insertBody(
      rows.length,
      (): InsertBody => {
        const compact: Array<Buffer> | null = isJsonCompactInsertEnabled()
          ? JsonCompactEachRowBody.encode(rows, (column: string): boolean => {
              return this.isNullSameAsLeftOut(column);
            })
          : null;

        if (compact) {
          return { format: JSON_COMPACT_EACH_ROW_WITH_NAMES, chunks: compact };
        }

        return { format: "JSONEachRow", chunks: JsonEachRowBody.encode(rows) };
      },
      options,
    );

    // Stored: the security pipeline's crons line their projects up (#12148).
    SecurityDataArrivals.recordRows(this.model.tableName, rows);
  }

  /*
   * Whether a row may write null in `column` where it has no value, in an
   * insert that names its columns once (StatementGenerator
   * .isNullSameAsLeftOut). Only the model's own columns count: a key the
   * model does not declare could be a column the table has, with a DEFAULT.
   */
  private nullSameAsLeftOutColumns: Set<string> | null = null;

  private isNullSameAsLeftOut(column: string): boolean {
    if (!this.nullSameAsLeftOutColumns) {
      const columns: Set<string> = new Set();

      for (const tableColumn of this.model.tableColumns) {
        if (StatementGenerator.isNullSameAsLeftOut(tableColumn)) {
          columns.add(tableColumn.key);
        }
      }

      this.nullSameAsLeftOutColumns = columns;
    }

    return this.nullSameAsLeftOutColumns.has(column);
  }

  // Every column of the model, in the model's order.
  private modelColumnKeys: Array<string> | null = null;

  /*
   * The rows as a worker posts them to the telemetry-writer tier, with their
   * columns named once (#12225). The names line lists every column of the
   * model, in the model's order, whichever keys the rows write. So the
   * batches of every worker on this release get the same line, and the
   * writer inserts them together. Returns null when the rows go as
   * JSONEachRow lines: a row writes a key the model does not declare, or
   * CLICKHOUSE_INSERT_JSON_COMPACT=false.
   */
  public encodeJsonCompactLines(
    rows: ReadonlyArray<JSONObject>,
  ): JsonCompactEachRowLines | null {
    if (!isJsonCompactInsertEnabled()) {
      return null;
    }

    if (!this.modelColumnKeys) {
      this.modelColumnKeys = this.model.tableColumns.map(
        (column: AnalyticsTableColumn): string => {
          return column.key;
        },
      );
    }

    return JsonCompactEachRowBody.encodeUnderNames(
      rows,
      this.modelColumnKeys,
      (column: string): boolean => {
        return this.isNullSameAsLeftOut(column);
      },
    );
  }

  /*
   * Rows already written as JSONEachRow lines - a worker's, posted to the
   * telemetry-writer tier as NDJSON (#12220) - inserted as they are: the
   * request insertJsonRows sends for the rows they were written from as
   * JSONEachRow, with no row parsed or written again.
   */
  @CaptureSpan()
  public async insertJsonEachRowLines(
    lines: JsonEachRowLines,
    options?: InsertJsonRowsOptions,
  ): Promise<void> {
    if (!lines || lines.rowCount === 0) {
      return;
    }

    await this.insertBody(
      lines.rowCount,
      (): InsertBody => {
        return { format: "JSONEachRow", chunks: lines.chunks };
      },
      options,
    );
  }

  /*
   * Rows already written as JSONCompactEachRowWithNames lines, inserted as
   * they are, under the names line they came with (#12225). These are the
   * rows of workers' compact posts to the telemetry-writer tier. No row is
   * parsed or written again, and ClickHouse reads them with the settings
   * insertJsonRows sends for its own compact inserts.
   */
  @CaptureSpan()
  public async insertJsonCompactLines(
    lines: JsonCompactEachRowLines,
    options?: InsertJsonRowsOptions,
  ): Promise<void> {
    if (!lines || lines.rowCount === 0) {
      return;
    }

    await this.insertBody(
      lines.rowCount,
      (): InsertBody => {
        return {
          format: JSON_COMPACT_EACH_ROW_WITH_NAMES,
          chunks: [lines.names, ...lines.chunks],
        };
      },
      options,
    );
  }

  /*
   * The client an insert's body goes through, and how the body is
   * compressed for it (#12228). Normally that is the ingest pool's insert
   * body client, with the compression InsertBodyCompression reads from the
   * environment: zstd by default, and none wherever request compression is
   * off. A client that is not the pool's own, such as a stand-in a test
   * wires in, gets the body as it is and sends it the way it is set up to.
   */
  private getInsertBodyTarget(): {
    client: ClickhouseClient;
    compression: InsertBodyCompression;
  } {
    const ingestClient: ClickhouseClient = this.getIngestClient();

    if (typeof this.ingestDatabase?.getInsertBodyClient !== "function") {
      return { client: ingestClient, compression: "none" };
    }

    const compression: InsertBodyCompression = readInsertBodyCompression();
    const insertBodyClient: ClickhouseClient | null =
      this.ingestDatabase.getInsertBodyClient(
        ingestClient,
        getContentEncoding(compression),
      );

    if (!insertBodyClient) {
      return { client: ingestClient, compression: "none" };
    }

    return { client: insertBodyClient, compression: compression };
  }

  private async insertBody(
    rowCount: number,
    getBody: () => InsertBody,
    options?: InsertJsonRowsOptions,
  ): Promise<void> {
    const { client, compression } = this.getInsertBodyTarget();

    const tableName: string = this.model.tableName;

    if (!tableName) {
      throw new Exception(
        ExceptionCode.BadDataException,
        "Analytics model table name not configured",
      );
    }

    const clickhouseSettings: ClickHouseSettings = getInsertJsonRowsSettings({
      dedupToken: options?.dedupToken,
      clickhouseSettings: options?.clickhouseSettings,
      waitsForAsyncInsert: shouldWaitForAsyncInsert(),
    });

    try {
      const body: InsertBody = getBody();
      let encodedBytes: number = 0;
      for (const chunk of body.chunks) {
        encodedBytes += chunk.byteLength;
      }

      SpanUtil.addAttributesToCurrentSpan({
        "db.collection.name": tableName,
        "db.clickhouse.rows": rowCount,
        "db.clickhouse.bytes": encodedBytes,
        "db.clickhouse.body_compression": compression,
      });

      const result: ExecResult<Stream> = (await client.exec({
        query: `INSERT INTO ${tableName} FORMAT ${body.format}`,
        values: compressInsertBody(
          JsonEachRowBody.toStream(body.chunks),
          compression,
        ),
        clickhouse_settings:
          body.format === JSON_COMPACT_EACH_ROW_WITH_NAMES
            ? {
                ...clickhouseSettings,
                ...JSON_COMPACT_EACH_ROW_INSERT_SETTINGS,
              }
            : clickhouseSettings,
      })) as ExecResult<Stream>;

      // Read to its end, so the connection goes back to the pool.
      await JsonEachRowBody.drain(result.stream);

      try {
        const persistedAttributes: Record<string, string> = {
          "db.collection.name": tableName,
        };
        AppMetrics.getIngestPersistedRowsCounter().add(
          rowCount,
          persistedAttributes,
        );
        if (encodedBytes > 0) {
          AppMetrics.getIngestPersistedBytesCounter().add(
            encodedBytes,
            persistedAttributes,
          );
        }
      } catch {
        // Self-observability metrics must never fail ClickHouse inserts.
      }

      logger.debug(
        `ClickHouse insert succeeded for table ${tableName} (${rowCount} rows, ${encodedBytes} bytes) at ${OneUptimeDate.toString(OneUptimeDate.getCurrentDate())}`,
        { tableName, rows: rowCount, bytes: encodedBytes } as LogAttributes,
      );
    } catch (error) {
      logger.error(
        `ClickHouse insert failed for table ${tableName} at ${OneUptimeDate.toString(OneUptimeDate.getCurrentDate())}`,
        { tableName } as LogAttributes,
      );
      logger.error(error, { tableName } as LogAttributes);
      throw error;
    }
  }

  @CaptureSpan()
  public async doesColumnExistInDatabase(columnName: string): Promise<boolean> {
    const statement: string =
      this.statementGenerator.toDoesColumnExistStatement(columnName);

    const strResult: string = await this.executeAndReadText(statement);

    return strResult.trim().length > 0;
  }

  @CaptureSpan()
  public async getColumnTypeInDatabase(
    column: AnalyticsTableColumn,
  ): Promise<TableColumnType | null> {
    if (!column) {
      return null;
    }

    const columnName: string = column.key;

    if (!(await this.doesColumnExistInDatabase(columnName))) {
      return null;
    }

    const statement: string =
      this.statementGenerator.getColumnTypesStatement(columnName);

    let strResult: string = await this.executeAndReadText(statement);

    /*
     * Unwrap LowCardinality(...) first so dictionary-encoded columns
     * (e.g. LowCardinality(String), LowCardinality(Nullable(String)))
     * map back to their logical type instead of falling through to null.
     */
    if (strResult.includes("LowCardinality(")) {
      const inner: string = strResult.split("LowCardinality(")[1] as string;
      strResult = inner.substring(0, inner.lastIndexOf(")"));
    }

    // if strResult includes Nullable(type) then extract type.

    if (strResult.includes("Nullable")) {
      let type: string = strResult.split("Nullable(")[1] as string;
      type = type.split(")")[0] as string;
      strResult = type;
    }

    return (
      (this.statementGenerator.toTableColumnType(
        strResult.trim(),
      ) as TableColumnType) || null
    );
  }

  @CaptureSpan()
  public async countBy(countBy: CountBy<TBaseModel>): Promise<PositiveNumber> {
    try {
      /*
       * The same rewrite a findBy gets, and before the permission check for
       * the same reason: it turns client-only keys (a telemetry explorer's
       * `resourceFilters`) into the ones the statement compiler reads, and
       * the check refuses any key that is not a column. Without it, counting
       * the rows of a list narrowed by a resource facet failed outright.
       */
      if (!countBy.props?.ignoreHooks) {
        countBy = await this.onBeforeCount(countBy);
      }

      countBy.query = await this.bindReadQueryOf(countBy.query, countBy.props);

      // A grouped count counts the distinct values of its group-by column.
      const checkReadPermissionType: CheckReadPermissionType<TBaseModel> =
        await ModelPermission.checkReadPermission(
          this.modelType,
          countBy.query,
          ModelPermission.getSelectWithGroupBy(
            this.modelType,
            null,
            countBy.groupBy,
          ),
          countBy.props,
        );

      countBy.query = checkReadPermissionType.query;

      const countStatement: Statement = this.toCountStatement(countBy);

      let dbResult: ResultSet<"JSON">;

      try {
        dbResult = await this.executeQuery(countStatement);
      } catch (error) {
        throw this.toCountException(countBy, error);
      }

      logger.debug(`${this.model.tableName} Count Statement executed`, {
        tableName: this.model.tableName,
      } as LogAttributes);
      logger.debug(countStatement, {
        tableName: this.model.tableName,
      } as LogAttributes);

      let countPositive: PositiveNumber = new PositiveNumber(0);
      let hasCount: boolean = false;

      try {
        const resultInJSON: ResponseJSON<JSONObject> =
          await dbResult.json<JSONObject>();

        /*
         * count() is a UInt64, and whether it arrives as a JSON string or a
         * JSON number depends on the server's
         * output_format_json_quote_64bit_integers setting: ClickHouse
         * quoted 64-bit integers by default until 25.x flipped the default
         * to 0 (numbers). Accept both — a string-only check silently read
         * every count as 0 on modern servers, which (among other things)
         * meant telemetry monitors' Log/Span/Exception counts never crossed
         * their criteria thresholds.
         */
        const rawCount: unknown =
          resultInJSON.data && resultInJSON.data[0]
            ? resultInJSON.data[0]["count"]
            : undefined;

        if (typeof rawCount === "string" || typeof rawCount === "number") {
          countPositive = new PositiveNumber(rawCount);
          hasCount = true;
        }
      } catch (error) {
        /*
         * An exact count is a total a person reads, and one the time limit
         * stopped says so (see toCountException) — never "0". Any other
         * failure to read it fails below, as a count without a number.
         */
        if (
          countBy.exact &&
          AnalyticsDatabaseService.isQueryTimeoutError(error)
        ) {
          throw this.toCountException(countBy, error);
        }

        /*
         * The default count runs with timeout_overflow_mode='break', and
         * ClickHouse answers a count it broke off at max_execution_time with
         * an empty body (the aggregation has no partial row to emit). Its
         * callers — telemetry monitors' thresholds, the AI spike detector —
         * read that as "count unavailable", 0, as they always have.
         */
        if (!countBy.exact) {
          logger.warn(
            `${this.model.tableName} count query stopped before it finished, defaulting to 0`,
            { tableName: this.model.tableName } as LogAttributes,
          );
        }
      }

      /*
       * A 0 that stands for "no answer" is fine for a threshold, and wrong
       * for a total a person reads: "0 spans" over a list of spans.
       */
      if (countBy.exact && !hasCount) {
        throw new ServerException(
          `The ${this.model.singularName.toLowerCase()} count came back without a number.`,
        );
      }

      logger.debug(`Result: `, {
        tableName: this.model.tableName,
      } as LogAttributes);
      logger.debug(countPositive.toNumber(), {
        tableName: this.model.tableName,
      } as LogAttributes);

      countPositive = await this.onCountSuccess(countPositive);
      return countPositive;
    } catch (error) {
      await this.onCountError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  /**
   * How many rows match a query in each window of a time range: one
   * `count()` per window of `windowInSeconds`, grouped in ClickHouse, for
   * windows that hold at least one row (the caller fills in the empty
   * ones). A telemetry monitor's rule preview reads it with the monitor's
   * own query, so the counts are the ones the monitor compares.
   *
   * Exact and bounded: the window is a fixed length, the range is the
   * caller's, and the read stops with an error at the interactive time
   * limit (a QueryTimeoutException, answered as 504) rather than return a
   * partial count that would read as quiet windows.
   *
   * The windows start on a multiple of their length since the Unix epoch,
   * or, with `windowsStartAt`, every `windowInSeconds` from that whole
   * second: a rule's preview starts them so the newest ends at now, as the
   * monitor's own check counts (TelemetryRulePreviewUtil.getRange, #7470).
   *
   * With `withVisibleUntil`, each window also says how long its count
   * holds: every read leaves out the rows past their retentionDate
   * (getRetentionReadFilter), so a later read of the same rows counts fewer
   * from the earliest retentionDate among them. A count kept to answer
   * later reads with is good until then (ExceptionIncreaseBaseline, #12242).
   * Nothing for a model without a retentionDate column.
   */
  @CaptureSpan()
  public async countPerWindow(data: {
    query: Query<TBaseModel>;
    timeColumnName: string;
    windowInSeconds: number;
    windowsStartAt?: Date | undefined;
    withVisibleUntil?: boolean | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<WindowCount>> {
    try {
      const read: CountPerWindowRead = await this.toCountPerWindowRead(data);

      const dbResult: ResultSet<"JSON"> = await this.executeQuery(
        read.statement,
      );
      const resultInJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();

      return (resultInJSON.data || []).map(read.toWindowCount);
    } catch (error) {
      throw this.getException(error as Exception);
    }
  }

  /**
   * countPerWindow with each window's rows counted per value of a column
   * too: one count per window and value, handed to onRow as it arrives, in
   * no order. The same read in every other way - the same windows, filters,
   * permission check, retention filter and time limit - so the counts of a
   * window's values add up to its countPerWindow count. An Exceptions
   * monitor reads its occurrences per fingerprint this way, and leaves out
   * those of the exceptions it does not count as it adds them up (#12264).
   */
  @CaptureSpan()
  public async countPerWindowAndValue(data: {
    query: Query<TBaseModel>;
    timeColumnName: string;
    valueColumnName: string;
    windowInSeconds: number;
    windowsStartAt?: Date | undefined;
    withVisibleUntil?: boolean | undefined;
    props: DatabaseCommonInteractionProps;
    onRow: (count: WindowValueCount) => void;
  }): Promise<void> {
    try {
      if (!this.model.getTableColumn(data.valueColumnName)) {
        throw new BadDataException(
          `This table has no column named ${data.valueColumnName}. Name one of its columns.`,
        );
      }

      const read: CountPerWindowRead = await this.toCountPerWindowRead(data);

      await this.readRowsAsTheyArrive({
        statement: read.statement,
        onRow: (row: JSONObject): void => {
          data.onRow({
            ...read.toWindowCount(row),
            value: String(row["countedValue"] ?? ""),
          });
        },
      });
    } catch (error) {
      throw this.getException(error as Exception);
    }
  }

  /*
   * The statement of a count per window - per window and value, with
   * `valueColumnName` - and how one of its rows reads as a WindowCount.
   */
  private async toCountPerWindowRead(data: {
    query: Query<TBaseModel>;
    timeColumnName: string;
    valueColumnName?: string | undefined;
    windowInSeconds: number;
    windowsStartAt?: Date | undefined;
    withVisibleUntil?: boolean | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<CountPerWindowRead> {
    if (!this.model.getTableColumn(data.timeColumnName)) {
      throw new BadDataException(`Invalid time column: ${data.timeColumnName}`);
    }

    if (!Number.isInteger(data.windowInSeconds) || data.windowInSeconds <= 0) {
      throw new BadDataException(
        "windowInSeconds must be a whole number of seconds",
      );
    }

    const windowsStartAtMs: number | undefined = data.windowsStartAt
      ? data.windowsStartAt.getTime()
      : undefined;

    if (
      windowsStartAtMs !== undefined &&
      (!Number.isFinite(windowsStartAtMs) || windowsStartAtMs % 1000 !== 0)
    ) {
      throw new BadDataException(
        "The time the windows start at (windowsStartAt) is not on a whole second. Round it to the second and ask again.",
      );
    }

    const checkReadPermissionType: CheckReadPermissionType<TBaseModel> =
      await ModelPermission.checkReadPermission(
        this.modelType,
        await this.bindReadQueryOf(data.query, data.props),
        null,
        data.props,
      );

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    /*
     * A window from an instant of the caller's is counted in whole seconds
     * from it: the row's second, less the start's, rounded down to the
     * window, read back as the second its window starts on. Plain integer
     * arithmetic, so it reads the same on every ClickHouse version.
     */
    const statement: Statement =
      windowsStartAtMs !== undefined
        ? SQL`
          SELECT
              intDiv(toUnixTimestamp(${data.timeColumnName}) - ${{
                type: TableColumnType.BigNumber,
                value: windowsStartAtMs / 1000,
              }}, ${{
                type: TableColumnType.Number,
                value: data.windowInSeconds,
              }}) * ${{
                type: TableColumnType.Number,
                value: data.windowInSeconds,
              }} + ${{
                type: TableColumnType.BigNumber,
                value: windowsStartAtMs / 1000,
              }} AS windowStart,
              count() AS windowCount`
        : SQL`
          SELECT
              toStartOfInterval(${data.timeColumnName}, INTERVAL ${{
                type: TableColumnType.Number,
                value: data.windowInSeconds,
              }} SECOND) AS windowStart,
              count() AS windowCount`;

    // In whole seconds since the epoch, whatever the server's time zone.
    if (data.withVisibleUntil && this.model.getTableColumn("retentionDate")) {
      statement.append(
        ",\n                toUnixTimestamp(min(retentionDate)) AS windowVisibleUntil",
      );
    }

    if (data.valueColumnName) {
      statement.append(SQL`,
              ${data.valueColumnName} AS countedValue`);
    }

    statement
      .append(
        SQL`
          FROM ${databaseName}.${this.model.tableName}
          WHERE TRUE `,
      )
      .append(
        this.statementGenerator.toWhereStatement(checkReadPermissionType.query),
      )
      .append(this.getReadFilter())
      .append(
        data.valueColumnName
          ? " GROUP BY windowStart, countedValue"
          : " GROUP BY windowStart ORDER BY windowStart ASC",
      )
      .append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return {
      statement,
      toWindowCount: (row: JSONObject): WindowCount => {
        const window: WindowCount = {
          // Seconds since the epoch, or ClickHouse's DateTime text.
          time:
            windowsStartAtMs !== undefined
              ? new Date(Number(row["windowStart"]) * 1000)
              : OneUptimeDate.fromString(row["windowStart"] as string),
          count: Number(row["windowCount"] || 0),
        };

        const visibleUntil: unknown = row["windowVisibleUntil"];

        if (visibleUntil !== undefined && visibleUntil !== null) {
          window.visibleUntil = new Date(Number(visibleUntil) * 1000);
        }

        return window;
      },
    };
  }

  /**
   * How many rows match a query in each of several time windows, for each
   * value of a column: in one statement, what a countBy per value and per
   * window - the query and `valueColumnName = value` and
   * `timeColumnName >= startsAt AND timeColumnName <= endsAt`, both ends in
   * as InBetween has them - would count, read with the same permission
   * check, retention filter and time limit as a count. The AI insight scan
   * counts each exception's occurrences in its two windows this way: one
   * statement a project, not two an exception.
   *
   * A statement that runs out of its time fails (QueryTimeoutException):
   * ClickHouse answers a grouped read it breaks off with an empty or cut-off
   * body (ExplorerReadsStopWithErrorGuard), never with counts to trust. The
   * scan then files nothing from the detector for the project, as when its
   * counts broke off at 0, and reads again on its next tick.
   *
   * Returns, for each value that has a row in any window, its count in each
   * window, in the order the windows were given. A value with no row in any
   * window is not there: its counts are all 0.
   */
  @CaptureSpan()
  public async countPerValueInWindows(data: {
    query: Query<TBaseModel>;
    valueColumnName: string;
    timeColumnName: string;
    windows: Array<{ startsAt: Date; endsAt: Date }>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Map<string, Array<number>>> {
    try {
      const valueColumn: AnalyticsTableColumn | null =
        this.model.getTableColumn(data.valueColumnName);
      const timeColumn: AnalyticsTableColumn | null = this.model.getTableColumn(
        data.timeColumnName,
      );

      if (!valueColumn || !timeColumn) {
        throw new BadDataException(
          `This table has no column named ${valueColumn ? data.timeColumnName : data.valueColumnName}. Name one of its columns.`,
        );
      }

      if (data.windows.length === 0) {
        return new Map<string, Array<number>>();
      }

      const checkReadPermissionType: CheckReadPermissionType<TBaseModel> =
        await ModelPermission.checkReadPermission(
          this.modelType,
          await this.bindReadQueryOf(data.query, data.props),
          null,
          data.props,
        );

      if (!this.database) {
        this.useDefaultDatabase();
      }

      const databaseName: string =
        this.database.getDatasourceOptions().database!;

      const statement: Statement = SQL`
            SELECT
                ${data.valueColumnName} AS countedValue`;

      data.windows.forEach(
        (window: { startsAt: Date; endsAt: Date }, index: number): void => {
          statement
            .append(
              SQL`,
                countIf(${data.timeColumnName} >= ${{
                  value: window.startsAt,
                  type: timeColumn.type,
                }} AND ${data.timeColumnName} <= ${{
                  value: window.endsAt,
                  type: timeColumn.type,
                }})`,
            )
            // The window's place, a number of this method's: never a value sent.
            .append(` AS windowCount${index}`);
        },
      );

      // The rows of every window, and no other: the counts read only these.
      const startsAt: Date = new Date(
        Math.min(
          ...data.windows.map((window: { startsAt: Date }): number => {
            return window.startsAt.getTime();
          }),
        ),
      );
      const endsAt: Date = new Date(
        Math.max(
          ...data.windows.map((window: { endsAt: Date }): number => {
            return window.endsAt.getTime();
          }),
        ),
      );

      statement
        .append(
          SQL`
            FROM ${databaseName}.${this.model.tableName}
            WHERE TRUE `,
        )
        .append(
          this.statementGenerator.toWhereStatement(
            checkReadPermissionType.query,
          ),
        )
        .append(
          SQL` AND ${data.timeColumnName} >= ${{
            value: startsAt,
            type: timeColumn.type,
          }} AND ${data.timeColumnName} <= ${{
            value: endsAt,
            type: timeColumn.type,
          }}`,
        )
        .append(this.getReadFilter())
        .append(" GROUP BY countedValue")
        .append(
          getQuerySettings({
            maxExecutionTimeInSeconds: COUNT_MAX_EXECUTION_TIME_IN_SECONDS,
            timeoutOverflowMode: "throw",
          }),
        );

      const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
      const resultInJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();

      const counts: Map<string, Array<number>> = new Map<
        string,
        Array<number>
      >();

      for (const row of resultInJSON.data || []) {
        // A UInt64 arrives as a JSON string or a number (see countBy).
        counts.set(
          String(row["countedValue"]),
          data.windows.map((_window: unknown, index: number): number => {
            return Number(row[`windowCount${index}`] || 0);
          }),
        );
      }

      return counts;
    } catch (error) {
      throw this.getException(error as Exception);
    }
  }

  /**
   * Returns whether at least one row matches the query, without counting
   * every match. Prefer this over `countBy(...).toNumber() === 0` for
   * existence checks: `count()` scans every matching row, whereas this
   * issues `SELECT 1 ... LIMIT 1`, which lets ClickHouse short-circuit at
   * the first matching granule — dramatically cheaper on large tables
   * (Metric / Span / Log).
   */
  @CaptureSpan()
  public async existsBy(existsBy: ExistsBy<TBaseModel>): Promise<boolean> {
    try {
      const checkReadPermissionType: CheckReadPermissionType<TBaseModel> =
        await ModelPermission.checkReadPermission(
          this.modelType,
          await this.bindReadQueryOf(existsBy.query, existsBy.props),
          null,
          existsBy.props,
        );

      existsBy.query = checkReadPermissionType.query;

      const existsStatement: Statement = this.toExistsStatement(existsBy);

      const dbResult: ResultSet<"JSON"> =
        await this.executeQuery(existsStatement);

      const resultInJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();

      return Boolean(
        resultInJSON.data &&
          Array.isArray(resultInJSON.data) &&
          resultInJSON.data.length > 0,
      );
    } catch (error) {
      await this.onFindError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  @CaptureSpan()
  public async addColumnInDatabase(
    column: AnalyticsTableColumn,
  ): Promise<void> {
    const statement: Statement =
      this.statementGenerator.toAddColumnStatement(column);
    /*
     * Schema-sync / migration-only path: route through the migration pool so a
     * column add that backfills a DEFAULT/MATERIALIZED expression on a large
     * table is not destroyed at the App pool's 58s socket-idle timeout.
     */
    await this.execute(statement, MigrationExecuteOptions);

    // Add skip indexes separately (ClickHouse requires ADD INDEX as a separate ALTER statement)
    for (const index of column.getSkipIndexes()) {
      const indexStatement: Statement | null =
        this.statementGenerator.toAddSkipIndexStatement(column, index);
      if (indexStatement) {
        await this.execute(indexStatement, MigrationExecuteOptions);
      }
    }
  }

  @CaptureSpan()
  public async dropColumnInDatabase(columnName: string): Promise<void> {
    /*
     * Drop any skip index associated with this column before dropping the column itself.
     * ClickHouse will reject a column drop if a skip index depends on it.
     */
    const column: AnalyticsTableColumn | undefined =
      this.model.tableColumns.find((col: AnalyticsTableColumn) => {
        return col.key === columnName;
      });

    for (const index of column ? column.getSkipIndexes() : []) {
      await this.execute(
        this.statementGenerator.toDropSkipIndexStatement(index.name),
        MigrationExecuteOptions,
      );
    }

    await this.execute(
      this.statementGenerator.toDropColumnStatement(columnName),
      MigrationExecuteOptions,
    );
  }

  private getSchemaMetadataQueryOptions():
    | ClickhouseExecuteOptions
    | undefined {
    const hasMigrationClient: boolean = Boolean(
      this.migrationDatabaseClient || this.migrationDatabase?.getDataSource?.(),
    );

    return hasMigrationClient ? MigrationExecuteOptions : undefined;
  }

  public async doesColumnExist(columnName: string): Promise<boolean> {
    // Columns live on the physical (local) storage table in cluster mode.
    const tableName: string = getStorageTableName(this.model.tableName);
    const result: { data: Array<JSONObject> } = await (
      await this.executeQuery(
        `SELECT count() as cnt FROM system.columns WHERE database = currentDatabase() AND table = '${tableName}' AND name = '${columnName}'`,
        this.getSchemaMetadataQueryOptions(),
      )
    ).json();

    const rows: Array<JSONObject> = result.data || [];

    return rows.length > 0 && Number(rows[0]!["cnt"]) > 0;
  }

  public async getColumnCodec(columnName: string): Promise<string> {
    const tableName: string = getStorageTableName(this.model.tableName);
    const result: { data: Array<JSONObject> } = await (
      await this.executeQuery(
        `SELECT compression_codec FROM system.columns WHERE database = currentDatabase() AND table = '${tableName}' AND name = '${columnName}'`,
        this.getSchemaMetadataQueryOptions(),
      )
    ).json();

    const rows: Array<JSONObject> = result.data || [];

    if (rows.length === 0) {
      return "";
    }

    return (rows[0]!["compression_codec"] as string) || "";
  }

  /**
   * The exact ClickHouse type string for a column as stored in the DB
   * (e.g. "String", "Nullable(Int32)", "LowCardinality(Nullable(String))").
   * Returns "" if the column does not exist. Used by migrations that need to
   * re-state a column's type in a MODIFY COLUMN without guessing it.
   */
  public async getColumnDatabaseType(columnName: string): Promise<string> {
    const tableName: string = getStorageTableName(this.model.tableName);
    const result: { data: Array<JSONObject> } = await (
      await this.executeQuery(
        `SELECT type FROM system.columns WHERE database = currentDatabase() AND table = '${tableName}' AND name = '${columnName}'`,
        this.getSchemaMetadataQueryOptions(),
      )
    ).json();

    const rows: Array<JSONObject> = result.data || [];

    if (rows.length === 0) {
      return "";
    }

    return (rows[0]!["type"] as string) || "";
  }

  public async setColumnCodecIfNotSet(data: {
    columnName: string;
    columnType: string;
    codec: string;
    expectedCodecValue: string;
  }): Promise<void> {
    /*
     * MODIFY COLUMN on the local table ON CLUSTER so codec updates propagate
     * across every shard (Keeper only replicates within a single shard).
     */
    const tableName: string = getStorageTableName(this.model.tableName);
    const currentCodec: string = await this.getColumnCodec(data.columnName);

    if (currentCodec === data.expectedCodecValue) {
      logger.info(
        `${tableName}.${data.columnName} already has ${data.expectedCodecValue}, skipping`,
        { tableName } as LogAttributes,
      );
      return;
    }

    await this.execute(
      `ALTER TABLE ${tableName}${onClusterClause()} MODIFY COLUMN ${data.columnName} ${data.columnType} CODEC(${data.codec}) SETTINGS mutations_sync=0`,
      MigrationExecuteOptions,
    );
    logger.info(
      `Applied ${data.codec} codec to ${tableName}.${data.columnName} (async)`,
      { tableName } as LogAttributes,
    );
  }

  @CaptureSpan()
  public async findBy(findBy: FindBy<TBaseModel>): Promise<Array<TBaseModel>> {
    return await this._findBy(findBy);
  }

  /**
   * Group telemetry rows by (primaryEntityId, primaryEntityType) for a project over a
   * time window, returning the row count and an estimate of the ingested
   * byte size (ClickHouse `byteSize(*)`, the uncompressed in-memory size of
   * each row's columns). This is the enumeration source for usage billing:
   * a single aggregation scan surfaces EVERY resource that emitted
   * telemetry — real Services, Hosts, Docker hosts, Kubernetes clusters,
   * Monitors and unattributed (primaryEntityId = projectId) — without needing a
   * Postgres row per resource. The caller decides which serviceTypes to
   * bill and how to attribute retention.
   */
  @CaptureSpan()
  public async groupTelemetryUsageByService(data: {
    projectId: ObjectID;
    timestampColumnName: keyof TBaseModel | string;
    startDate: Date;
    endDate: Date;
    /*
     * Row names left out of the scan entirely, for a table where OneUptime
     * writes its own rows under the same (primaryEntityId, primaryEntityType)
     * as the customer's, so the grouping cannot tell them apart and the
     * caller's entity-type exclusion cannot either - the session replay
     * budget series sit next to a RUM application's web vitals (see
     * TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES). Empty or absent leaves the
     * statement exactly as it was.
     */
    excludeNames?: Array<string> | undefined;
    /*
     * Only the rows whose `attributes` hold - or, with isEqual false, do not
     * hold - this value under this key: for a table that keeps rows two
     * products bill apart, as the exceptions found in spans and in logs are
     * (ExceptionSource). A row without the key reads it as '' and so is
     * never equal to a value. Absent leaves the statement as it was.
     */
    attributeFilter?: TelemetryUsageAttributeFilter | undefined;
  }): Promise<
    Array<{
      primaryEntityId: string;
      primaryEntityType: string | null;
      rowCount: number;
      estimatedBytes: number;
    }>
  > {
    const timestampColumnName: string = data.timestampColumnName.toString();

    if (!this.model.getTableColumn(timestampColumnName)) {
      throw new BadDataException(
        `Invalid timestampColumnName: ${timestampColumnName}`,
      );
    }

    this.assertExcludeNames(data.excludeNames);
    this.assertTelemetryUsageAttributeFilter(data.attributeFilter);

    /*
     * Fast path (#11741): when incremental ingest byte/row tracking has been
     * active for the full UTC day and the Redis daily hash is populated, serve
     * usage directly without running a full-column `sum(byteSize(*))` scan
     * across petabytes of ClickHouse data. Falls back transparently to
     * ClickHouse for historical days, rollout days, partial windows, or when
     * Redis counters are absent.
     */
    const trackedUsage: Array<TelemetryUsageRowSummary> | null =
      await TelemetryUsageIngestTracker.getDailyUsageByService({
        tableName: this.model.tableName,
        projectId: data.projectId,
        startDate: data.startDate,
        endDate: data.endDate,
        excludeNames: data.excludeNames,
        attributeFilter: data.attributeFilter,
      });

    if (trackedUsage !== null) {
      return trackedUsage;
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }
    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    /*
     * Optional operator escape hatch for catch-up / historical days without
     * Redis tracker data: skip `sum(byteSize(*))` so ClickHouse never has to
     * decompress body/attributes/stackTrace/events/links columns; returning 0
     * causes TelemetryUsageBillingService to estimate bytes from
     * `rowCount * Average*RowSizeInBytes`.
     */
    const skipByteSizeScan: boolean = parseBooleanEnvVar(
      "TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN",
      false,
    );

    const statement: Statement = skipByteSizeScan
      ? SQL`SELECT primaryEntityId AS primaryEntityId, primaryEntityType AS primaryEntityType, count() AS rowCount, 0 AS estimatedBytes FROM ${databaseName}.${this.model.tableName} WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: data.projectId,
        }} AND ${timestampColumnName} >= ${{
          type: TableColumnType.DateTime64,
          value: data.startDate,
        }} AND ${timestampColumnName} <= ${{
          type: TableColumnType.DateTime64,
          value: data.endDate,
        }}`
      : SQL`SELECT primaryEntityId AS primaryEntityId, primaryEntityType AS primaryEntityType, count() AS rowCount, sum(byteSize(*)) AS estimatedBytes FROM ${databaseName}.${this.model.tableName} WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: data.projectId,
        }} AND ${timestampColumnName} >= ${{
          type: TableColumnType.DateTime64,
          value: data.startDate,
        }} AND ${timestampColumnName} <= ${{
          type: TableColumnType.DateTime64,
          value: data.endDate,
        }}`;

    /*
     * Inside the WHERE, before the grouping, so an excluded row is never
     * counted or sized. The names travel as one Array(String) parameter,
     * never as SQL text. Resource types are left out after the scan, by
     * TelemetryUsageBillingService, which reads each resource's type.
     */
    this.appendBilledRowsFilter(statement, {
      excludeNames: data.excludeNames,
      attributeFilter: data.attributeFilter,
    });

    statement.append(SQL` GROUP BY primaryEntityId, primaryEntityType`);

    /*
     * Billing scan: deliberately NO timeout_overflow_mode='break'. A
     * partial aggregation here silently undercounts usage (rows that
     * weren't scanned before the cap simply never get billed). Failing
     * loudly lets the staging cron retry instead; the cap is raised to
     * compensate for the full-day scan on large projects.
     */
    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 120 }));

    const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
    const responseJSON: ResponseJSON<JSONObject> =
      await dbResult.json<JSONObject>();
    const items: Array<JSONObject> = responseJSON.data ? responseJSON.data : [];

    const results: Array<{
      primaryEntityId: string;
      primaryEntityType: string | null;
      rowCount: number;
      estimatedBytes: number;
    }> = [];

    for (const item of items) {
      const primaryEntityId: string = (item["primaryEntityId"] as string) || "";
      if (!primaryEntityId) {
        continue;
      }
      const serviceTypeRaw: unknown = item["primaryEntityType"];
      const primaryEntityType: string | null =
        typeof serviceTypeRaw === "string" && serviceTypeRaw.trim()
          ? serviceTypeRaw
          : null;
      results.push({
        primaryEntityId,
        primaryEntityType,
        rowCount: Number(item["rowCount"]) || 0,
        estimatedBytes: Number(item["estimatedBytes"]) || 0,
      });
    }

    return results;
  }

  /**
   * Which of `days` a project has at least one row in this table on, as
   * UTC days (YYYY-MM-DD), oldest first. Usage billing's catch-up asks it
   * which of the days it has yet to stage are worth a usage scan, instead
   * of scanning every one of them for every project.
   *
   * Each day is asked on its own, by a read that stops at the first row it
   * finds (readFirstRows), so the answer costs the same however many rows a
   * project sends: for a day with rows, the block each of ClickHouse's
   * threads had started on; for a day with none, the primary key's index
   * alone; and for a day not asked about, nothing.
   *
   * It used to group every row between the first day and the last by its
   * day, which read the timestamp - and for metrics the name - of each of
   * them: for a project sending a billion metric rows a day, hundreds of
   * GiB a run, stopped at the read's time cap every run, so the project's
   * metrics were never metered (#13448).
   *
   * Only rows the product bills count. A day whose every row is left out -
   * by excludeNames, excludeEntityTypes or attributeFilter - has none, and
   * is not given a usage scan that would stage nothing: such a day's read
   * looks through all of its rows to find that out, the most it can cost,
   * and for an entity type the type's skip index passes over most of them.
   */
  @CaptureSpan()
  public async getDaysWithRows(data: {
    projectId: ObjectID;
    timestampColumnName: keyof TBaseModel | string;
    // The days to ask about, each as any moment of its UTC day.
    days: Array<Date>;
    // Rows never billed, left out as groupTelemetryUsageByService leaves them out.
    excludeNames?: Array<string> | undefined;
    /*
     * The resource types whose rows are never billed (Monitor, Incident,
     * SLO, ...), left out as usage staging leaves them out. A row of no
     * type is a real Service's, and always counts.
     */
    excludeEntityTypes?: Array<string> | undefined;
    // The rows one product bills, as groupTelemetryUsageByService reads them.
    attributeFilter?: TelemetryUsageAttributeFilter | undefined;
  }): Promise<Array<string>> {
    const timestampColumnName: string = data.timestampColumnName.toString();

    if (!this.model.getTableColumn(timestampColumnName)) {
      throw new BadDataException(
        `Invalid timestampColumnName: ${timestampColumnName}`,
      );
    }

    // Same refusals, for the same reasons, as groupTelemetryUsageByService.
    this.assertExcludeNames(data.excludeNames);
    this.assertExcludeEntityTypes(data.excludeEntityTypes);
    this.assertTelemetryUsageAttributeFilter(data.attributeFilter);

    const askedDays: Array<string> = Array.from(
      new Set(
        data.days.map((day: Date): string => {
          return OneUptimeDate.fromString(day).toISOString().slice(0, 10);
        }),
      ),
    ).sort();

    if (askedDays.length === 0) {
      return [];
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }
    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    /*
     * A day's bounds as the usage scan reads the day (stageUsageOfDay, in
     * TelemetryUsageBillingService): a day has rows here exactly when its
     * scan finds rows it bills.
     */
    const reads: Array<Statement> = askedDays.map(
      (askedDay: string): Statement => {
        const dayStart: Date = new Date(`${askedDay}T00:00:00.000Z`);

        const read: Statement = SQL`SELECT toString(toDate(${timestampColumnName}, 'UTC')) AS day FROM ${databaseName}.${this.model.tableName} WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: data.projectId,
        }} AND ${timestampColumnName} >= ${{
          type: TableColumnType.DateTime64,
          value: OneUptimeDate.getStartOfDay(dayStart, "UTC"),
        }} AND ${timestampColumnName} <= ${{
          type: TableColumnType.DateTime64,
          value: OneUptimeDate.getEndOfDay(dayStart, "UTC"),
        }}`;

        this.appendBilledRowsFilter(read, {
          excludeNames: data.excludeNames,
          excludeEntityTypes: data.excludeEntityTypes,
          attributeFilter: data.attributeFilter,
        });

        return read;
      },
    );

    const days: Set<string> = new Set(
      await this.readFirstRows({ reads: reads, column: "day" }),
    );

    return Array.from(days).sort();
  }

  /**
   * Which of `projectIds` have at least one row in this table in a window,
   * as their ids in lower case. The daily usage report asks it which of a
   * page of projects have telemetry it has yet to stage, so that a project
   * with none is not visited at all (MeteredReportVisits, #12340).
   *
   * One read for all of the projects: the project ids of the granules the
   * primary key keeps for them in the window, every granule read once
   * however many of the projects it holds - cheap for projects with little
   * or no telemetry, which are most of the ones the report asks about. That
   * read is held to PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ rows: a page that
   * holds a project sending a lot, one whose usage is not staged (a project
   * that may not pay as it goes, or one whose staging failed), used to have
   * every row of that project's week read, past the read's time cap, and the
   * report then visited the whole page. ClickHouse now stops such a read
   * once it has read that many rows, and each project is asked on its own
   * instead, by a read that stops at its first row (readFirstRows).
   */
  @CaptureSpan()
  public async getProjectIdsWithRows(data: {
    projectIds: Array<ObjectID>;
    timestampColumnName: keyof TBaseModel | string;
    startDate: Date;
    endDate: Date;
    // Rows never billed, left out as getDaysWithRows leaves them out.
    excludeNames?: Array<string> | undefined;
    // Resource types never billed, left out as getDaysWithRows leaves them out.
    excludeEntityTypes?: Array<string> | undefined;
  }): Promise<Set<string>> {
    const timestampColumnName: string = data.timestampColumnName.toString();

    if (!this.model.getTableColumn(timestampColumnName)) {
      throw new BadDataException(
        `${this.model.tableName} has no column ${timestampColumnName} to tell when a row was written, so which projects have rows cannot be read by it.`,
      );
    }

    // Same refusals, for the same reasons, as getDaysWithRows.
    this.assertExcludeNames(data.excludeNames);
    this.assertExcludeEntityTypes(data.excludeEntityTypes);

    const projectIds: Array<string> = Array.from(
      new Set(
        data.projectIds.map((projectId: ObjectID): string => {
          return projectId.toString().toLowerCase();
        }),
      ),
    );

    if (projectIds.length === 0) {
      return new Set<string>();
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }
    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const billedRows: {
      excludeNames: Array<string> | undefined;
      excludeEntityTypes: Array<string> | undefined;
    } = {
      excludeNames: data.excludeNames,
      excludeEntityTypes: data.excludeEntityTypes,
    };

    let foundIds: Array<string>;

    try {
      foundIds = await this.readProjectIdsWithRowsAtOnce({
        databaseName: databaseName,
        projectIds: projectIds,
        timestampColumnName: timestampColumnName,
        startDate: data.startDate,
        endDate: data.endDate,
        billedRows: billedRows,
      });
    } catch (error) {
      if (ClickhouseReadResult.getReadLimit(error) === null) {
        throw error;
      }

      logger.debug(
        `${this.model.tableName}: ${projectIds.length} project(s) hold more rows in the window than one read takes; asking each whether it has one.`,
      );

      foundIds = await this.readFirstRows({
        reads: projectIds.map((projectId: string): Statement => {
          const read: Statement = SQL`SELECT projectId AS projectId FROM ${databaseName}.${this.model.tableName} WHERE projectId = ${{
            type: TableColumnType.Text,
            value: projectId,
          }} AND ${timestampColumnName} >= ${{
            type: TableColumnType.DateTime64,
            value: data.startDate,
          }} AND ${timestampColumnName} <= ${{
            type: TableColumnType.DateTime64,
            value: data.endDate,
          }}`;

          this.appendBilledRowsFilter(read, billedRows);

          return read;
        }),
        column: "projectId",
      });
    }

    const asked: Set<string> = new Set(projectIds);
    const found: Set<string> = new Set<string>();

    for (const projectId of foundIds) {
      const lowerCased: string = projectId.toLowerCase();

      if (asked.has(lowerCased)) {
        found.add(lowerCased);
      }
    }

    return found;
  }

  /*
   * getProjectIdsWithRows' one read of a page: the ids of the projects with
   * a row in the window, held to PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ rows
   * under read_overflow_mode 'throw', so ClickHouse stops reading a page
   * that holds more with TOO_MANY_ROWS, and never answers with part of it.
   * The read has a time limit, so executeQuery has its answer held until
   * the query is done (http_wait_end_of_query): the stop arrives as that
   * error, a QueryTooLargeException, and never as rows cut off.
   */
  private async readProjectIdsWithRowsAtOnce(data: {
    databaseName: string;
    projectIds: Array<string>;
    timestampColumnName: string;
    startDate: Date;
    endDate: Date;
    billedRows: {
      excludeNames: Array<string> | undefined;
      excludeEntityTypes: Array<string> | undefined;
    };
  }): Promise<Array<string>> {
    const statement: Statement = SQL`SELECT DISTINCT projectId AS projectId FROM ${data.databaseName}.${this.model.tableName} WHERE projectId IN ${{
      type: TableColumnType.ArrayText,
      value: data.projectIds,
    }} AND ${data.timestampColumnName} >= ${{
      type: TableColumnType.DateTime64,
      value: data.startDate,
    }} AND ${data.timestampColumnName} <= ${{
      type: TableColumnType.DateTime64,
      value: data.endDate,
    }}`;

    this.appendBilledRowsFilter(statement, data.billedRows);

    /*
     * No timeout_overflow_mode='break', as on getDaysWithRows: a partial
     * answer would pass over a project with usage still to bill.
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 120,
        maxRowsToRead: AnalyticsDatabaseService.getProjectIdsReadMaxRows(),
        readOverflowMode: "throw",
      }),
    );

    const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
    const responseJSON: ResponseJSON<JSONObject> =
      await dbResult.json<JSONObject>();
    const items: Array<JSONObject> = responseJSON.data ? responseJSON.data : [];

    const projectIds: Array<string> = [];

    for (const item of items) {
      const projectId: unknown = item["projectId"];

      if (typeof projectId === "string" && projectId) {
        projectIds.push(projectId);
      }
    }

    return projectIds;
  }

  /*
   * The rows getProjectIdsWithRows reads at once at most: its own bound, or
   * the operator's CLICKHOUSE_READ_MAX_ROWS_TO_READ where that is lower. The
   * bound is written into the statement's SETTINGS, which win over the
   * operator's, sent beside the statement - so the lower of the two is the
   * one written.
   */
  public static getProjectIdsReadMaxRows(): number {
    const operatorMaxRows: number = Number(
      getGlobalReadGuardrailSettings()?.["max_rows_to_read"],
    );

    if (Number.isFinite(operatorMaxRows) && operatorMaxRows > 0) {
      return Math.min(PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ, operatorMaxRows);
    }

    return PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ;
  }

  /*
   * The values `reads` answer: each read a SELECT of one value, named
   * `column`, that is held to its first row (LIMIT 1, added here). Asked
   * that way whether rows exist, ClickHouse stops at the first it finds:
   * where there are rows it reads the block each of its threads had started
   * on, however many rows there are; where the project has none, the
   * primary key's index alone; where it has only rows left out, the
   * granules the resource type's skip index cannot pass over.
   *
   * FIRST_ROW_READS_PER_STATEMENT reads to a statement, joined by UNION ALL
   * inside one SELECT, so the statement's SETTINGS hold for every read of
   * it: one round trip, the reads run side by side, and each stops at its
   * own first row. No timeout_overflow_mode='break': a read stopped part
   * way would answer "no rows" for rows it had not reached yet.
   */
  private async readFirstRows(data: {
    reads: Array<Statement>;
    column: string;
  }): Promise<Array<string>> {
    const values: Array<string> = [];

    for (
      let start: number = 0;
      start < data.reads.length;
      start += FIRST_ROW_READS_PER_STATEMENT
    ) {
      const statement: Statement = SQL`SELECT ${data.column} FROM (`;

      data.reads
        .slice(start, start + FIRST_ROW_READS_PER_STATEMENT)
        .forEach((read: Statement, index: number): void => {
          statement.append(index === 0 ? "(" : " UNION ALL (");
          statement.append(read);
          statement.append(" LIMIT 1)");
        });

      statement.append(")");
      statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 120 }));

      const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
      const responseJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();

      for (const item of responseJSON.data || []) {
        const value: unknown = item[data.column];

        if (typeof value === "string" && value) {
          values.push(value);
        }
      }
    }

    return values;
  }

  /*
   * Names can only be left out of a table whose `name` is a required column.
   * Without one ClickHouse fails on the unknown column mid-billing run; with
   * a Nullable one (Span's), `NULL NOT IN (...)` is not true, so every
   * unnamed row would silently drop out of the bill. Either way the caller
   * has a bug, so it is refused before the read.
   */
  private assertExcludeNames(excludeNames: Array<string> | undefined): void {
    if (
      excludeNames &&
      excludeNames.length > 0 &&
      !this.model.getTableColumn("name")?.required
    ) {
      throw new BadDataException(
        `excludeNames needs a required name column, and ${this.model.tableName} has none`,
      );
    }
  }

  /*
   * Resource types can only be left out of a table that records them
   * (primaryEntityType): on any other ClickHouse fails mid-billing run.
   * Refused before the read, as excludeNames is.
   */
  private assertExcludeEntityTypes(
    excludeEntityTypes: Array<string> | undefined,
  ): void {
    if (
      excludeEntityTypes &&
      excludeEntityTypes.length > 0 &&
      !this.model.getTableColumn("primaryEntityType")
    ) {
      throw new BadDataException(
        `excludeEntityTypes needs a primaryEntityType column, and ${this.model.tableName} has none`,
      );
    }
  }

  /*
   * The rows a product never bills, left out inside the WHERE: the names,
   * the resource types and the attribute filter each a parameter, never
   * SQL. A row with no type (NULL, or empty) is a real Service's, as usage
   * staging takes it (isTelemetryBillingExcludedEntityType), so it is
   * compared as '' and always kept: `primaryEntityType NOT IN (...)` alone
   * is not true of NULL, and would leave those rows out. Written as
   * ifNull(...), the type's set skip index still passes over the granules
   * that hold only types left out - `IS NULL OR NOT IN` reads every one.
   */
  private appendBilledRowsFilter(
    statement: Statement,
    filter: {
      excludeNames?: Array<string> | undefined;
      excludeEntityTypes?: Array<string> | undefined;
      attributeFilter?: TelemetryUsageAttributeFilter | undefined;
    },
  ): void {
    if (filter.excludeNames && filter.excludeNames.length > 0) {
      statement.append(
        SQL` AND name NOT IN ${{
          type: TableColumnType.ArrayText,
          value: filter.excludeNames,
        }}`,
      );
    }

    if (filter.excludeEntityTypes && filter.excludeEntityTypes.length > 0) {
      statement.append(
        SQL` AND ifNull(primaryEntityType, '') NOT IN ${{
          type: TableColumnType.ArrayText,
          value: filter.excludeEntityTypes,
        }}`,
      );
    }

    this.appendTelemetryUsageAttributeFilter(statement, filter.attributeFilter);
  }

  /*
   * A usage scan's attribute filter can only read a table whose `attributes`
   * is a required map of strings: on any other column ClickHouse fails
   * mid-billing run, or a missing map compares as nothing and every row
   * drops out of the bill. Refused before the scan, as excludeNames is.
   */
  private assertTelemetryUsageAttributeFilter(
    filter: TelemetryUsageAttributeFilter | undefined,
  ): void {
    if (!filter) {
      return;
    }

    const column: AnalyticsTableColumn | null =
      this.model.getTableColumn("attributes");

    if (
      !column ||
      !column.required ||
      column.type !== TableColumnType.MapStringString
    ) {
      throw new BadDataException(
        `An attribute filter needs a table with a required attributes map, and ${this.model.tableName} has none.`,
      );
    }

    if (!filter.key) {
      throw new BadDataException("An attribute filter needs a key.");
    }
  }

  // The filter inside the WHERE, its key and value as parameters, never SQL.
  private appendTelemetryUsageAttributeFilter(
    statement: Statement,
    filter: TelemetryUsageAttributeFilter | undefined,
  ): void {
    if (!filter) {
      return;
    }

    statement.append(
      filter.isEqual
        ? SQL` AND attributes[${{
            type: TableColumnType.Text,
            value: filter.key,
          }}] = ${{
            type: TableColumnType.Text,
            value: filter.value,
          }}`
        : SQL` AND attributes[${{
            type: TableColumnType.Text,
            value: filter.key,
          }}] != ${{
            type: TableColumnType.Text,
            value: filter.value,
          }}`,
    );
  }

  @CaptureSpan()
  public async aggregateBy(
    aggregateBy: AggregateBy<TBaseModel>,
  ): Promise<AggregatedResult> {
    return await this._aggregateBy(aggregateBy);
  }

  /*
   * Whether one caller's aggregate may be handed to another whose read the
   * permission check scopes to the same query - BaseAnalyticsAPI's
   * short-lived cache. False for a table that holds what a read answers to
   * its caller beyond that query: the audit log, which holds names and
   * values to what each reader may read of the records (AuditLogService).
   */
  public sharesAggregatesAcrossReaders(): boolean {
    return true;
  }

  private async _aggregateBy(
    aggregateBy: AggregateBy<TBaseModel>,
  ): Promise<AggregatedResult> {
    try {
      if (!aggregateBy.sort || Object.keys(aggregateBy.sort).length === 0) {
        aggregateBy.sort = {
          [aggregateBy.aggregationTimestampColumnName as keyof TBaseModel]:
            SortOrder.Descending,
        } as Sort<TBaseModel>;
      }

      if (!aggregateBy.limit) {
        aggregateBy.limit = 10;
      }

      if (!aggregateBy.aggregationType) {
        throw new BadDataException("aggregationType is required");
      }

      const allowedAggregationTypes: Array<string> =
        Object.values(AggregationType);
      if (!allowedAggregationTypes.includes(aggregateBy.aggregationType)) {
        throw new BadDataException(
          `Invalid aggregationType: ${aggregateBy.aggregationType}. Allowed values: ${allowedAggregationTypes.join(", ")}`,
        );
      }

      if (
        aggregateBy.aggregationInterval !== undefined &&
        !Object.values(AggregationInterval).includes(
          aggregateBy.aggregationInterval,
        )
      ) {
        throw new BadDataException(
          `Invalid aggregationInterval: ${aggregateBy.aggregationInterval}. Allowed values: ${Object.values(AggregationInterval).join(", ")}`,
        );
      }

      /*
       * The reader's zone the day, week, month and year buckets follow
       * (#7277): a name in the Timezone list or nothing, refused with a 400
       * otherwise, before any statement is built.
       */
      AggregateUtil.readTimezone(aggregateBy.timezone);

      if (!aggregateBy.aggregationTimestampColumnName) {
        throw new BadDataException(
          "aggregationTimestampColumnName is required",
        );
      }

      if (!aggregateBy.aggregateColumnName) {
        throw new BadDataException("aggregateColumnName is required");
      }

      if (
        !this.model.getTableColumn(aggregateBy.aggregateColumnName.toString())
      ) {
        throw new BadDataException(
          `Invalid aggregateColumnName: ${aggregateBy.aggregateColumnName.toString()}`,
        );
      }

      if (
        !this.model.getTableColumn(
          aggregateBy.aggregationTimestampColumnName.toString(),
        )
      ) {
        throw new BadDataException(
          `Invalid aggregationTimestampColumnName: ${aggregateBy.aggregationTimestampColumnName.toString()}`,
        );
      }

      /*
       * Every row carries the columns the aggregate groups by, and the rows
       * come in the order its sort asks for: both are held to the caller's
       * read (#8839).
       */
      const result: CheckReadPermissionType<TBaseModel> =
        await ModelPermission.checkReadPermission(
          this.modelType,
          await this.bindReadQueryOf(aggregateBy.query, aggregateBy.props),
          ModelPermission.getSelectWithGroupBy(
            this.modelType,
            {
              [aggregateBy.aggregateColumnName]: true,
              [aggregateBy.aggregationTimestampColumnName]: true,
            } as Select<TBaseModel>,
            aggregateBy.groupBy,
          ),
          aggregateBy.props,
          undefined,
          aggregateBy.sort,
        );

      aggregateBy.query = result.query;

      const findStatement: {
        statement: Statement;
        columns: Array<string>;
      } = this.toAggregateStatement(aggregateBy);

      const aggregatedItems: Array<AggregatedModel> = [];

      // convert date column from string to date.

      const groupByColumnNames: Array<string> = aggregateBy.groupBy
        ? Object.keys(aggregateBy.groupBy)
        : [];

      /*
       * Attribute-key grouping returns the selected keys folded into a
       * single `attributes` map column (see MetricService); carry it
       * onto the aggregated rows so series splitters can read labels.
       */
      if (
        aggregateBy.groupByAttributeKeys &&
        aggregateBy.groupByAttributeKeys.length > 0 &&
        !groupByColumnNames.includes("attributes")
      ) {
        groupByColumnNames.push("attributes");
      }

      /*
       * A grouped read is a row per series and bucket - 40,000 of them for
       * a monitor over 16,000 series (#10108) - so the loop hands the event
       * loop back as it goes.
       */
      const budget: EventLoopBudget = new EventLoopBudget();

      // How many rows ClickHouse answered with, and the first of them.
      const answered: { count: number; first: JSONObject | undefined } = {
        count: 0,
        first: undefined,
      };

      const addItem: (item: JSONObject) => void = (item: JSONObject): void => {
        if (answered.count === 0) {
          answered.first = item;
        }

        answered.count++;

        const aggregatedModel: AggregatedModel | null = this.toAggregatedModel({
          item: item,
          aggregateBy: aggregateBy,
          groupByColumnNames: groupByColumnNames,
        });

        if (aggregatedModel) {
          aggregatedItems.push(aggregatedModel);
        }
      };

      if (this.readsAggregateRowsAsTheyArrive(aggregateBy)) {
        /*
         * A row per series and bucket, read as the rows arrive (#10316):
         * the answer is never held as text or as one document, and no
         * parse of it holds the event loop for longer than the budget.
         */
        await this.readRowsAsTheyArrive({
          statement: findStatement.statement,
          onRow: addItem,
          budget: budget,
        });
      } else {
        const dbResult: ResultSet<"JSON"> = await this.executeQuery(
          findStatement.statement,
        );

        const responseJSON: ResponseJSON<JSONObject> =
          await dbResult.json<JSONObject>();

        const items: Array<JSONObject> = responseJSON.data
          ? responseJSON.data
          : [];

        for (const item of items) {
          if (budget.isSpent()) {
            await budget.handBack();
          }

          addItem(item);
        }
      }

      logger.debug(`${this.model.tableName} Aggregate Statement executed`, {
        tableName: this.model.tableName,
      } as LogAttributes);

      /*
       * Top-K statements (see MetricService) carry the pre-trim group
       * count as a constant `__total_groups` column on every row; lift
       * it off the first row into result metadata. The per-row copy
       * loop above only projects timestamp/value/group-by columns, so
       * the helper column never reaches the rows themselves.
       */
      let totalGroups: number | undefined = undefined;
      const firstItem: JSONObject | undefined = answered.first;
      if (firstItem && firstItem["__total_groups"] !== undefined) {
        const parsedTotalGroups: number = Number(firstItem["__total_groups"]);
        if (Number.isFinite(parsedTotalGroups)) {
          totalGroups = parsedTotalGroups;
        }
      }

      /*
       * Truncation detection. Row-count == LIMIT is a heuristic (an
       * exactly-full window reads as truncated), but a false positive
       * only over-warns; the silent-data-loss case it exists to catch
       * (groups × buckets > limit dropping the oldest buckets) is
       * always flagged. Top-K truncation is exact: the ranking phase
       * counted every matching group.
       */
      const appliedLimit: number = Number(aggregateBy.limit);
      let truncated: boolean =
        Number.isFinite(appliedLimit) &&
        appliedLimit > 0 &&
        answered.count >= appliedLimit;
      if (
        aggregateBy.topK &&
        totalGroups !== undefined &&
        totalGroups > aggregateBy.topK.count
      ) {
        truncated = true;
      }

      return {
        data: aggregatedItems,
        ...(totalGroups !== undefined ? { totalGroups } : {}),
        truncated,
      };
    } catch (error) {
      await this.onFindError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  /*
   * Whether an aggregate's rows are read as they arrive (readRowsAsTheyArrive,
   * #10316) rather than as one FORMAT JSON document: an aggregate grouped by
   * attribute keys, a row per series and bucket - 40,000 rows and 10 MB of
   * JSON a read for a grouped Metrics monitor over 16,000 series (#10108) -
   * whose single JSON.parse was the longest block left in its evaluation.
   * Every other aggregate is a few rows, read as before. Both are turned
   * into aggregated rows by toAggregatedModel, so the result is the same.
   */
  protected readsAggregateRowsAsTheyArrive(
    aggregateBy: AggregateBy<TBaseModel>,
  ): boolean {
    return Boolean(
      aggregateBy.groupByAttributeKeys &&
        aggregateBy.groupByAttributeKeys.length > 0,
    );
  }

  /*
   * One row of an aggregate's answer as an aggregated row, or null for a row
   * with no time, which is left out. The row's value is read as a number
   * when ClickHouse wrote it as text (a 64-bit figure), in place.
   */
  private toAggregatedModel(data: {
    item: JSONObject;
    aggregateBy: AggregateBy<TBaseModel>;
    groupByColumnNames: Array<string>;
  }): AggregatedModel | null {
    const item: JSONObject = data.item;
    const aggregateBy: AggregateBy<TBaseModel> = data.aggregateBy;

    if (!item[aggregateBy.aggregationTimestampColumnName as string]) {
      return null;
    }

    // if value is of type string then convert it to number.

    if (
      typeof item[aggregateBy.aggregateColumnName as string] === Typeof.String
    ) {
      item[aggregateBy.aggregateColumnName as string] = Number.parseFloat(
        item[aggregateBy.aggregateColumnName as string] as string,
      );
    }

    /*
     * Preserve every group-by column on the aggregated row. The
     * previous implementation only copied the first column, which
     * silently dropped the rest when callers grouped by more than
     * one dimension (e.g. attributes + name). `AggregatedModel`'s
     * index signature already accepts arbitrary keys, so existing
     * single-column consumers still work.
     */
    const aggregatedModel: AggregatedModel = {
      timestamp: OneUptimeDate.fromString(
        item[aggregateBy.aggregationTimestampColumnName as string] as string,
      ),
      value: item[aggregateBy.aggregateColumnName as string] as number,
    };

    for (const groupByColumnName of data.groupByColumnNames) {
      aggregatedModel[groupByColumnName] = item[
        groupByColumnName
      ] as AggregatedModel[string];
    }

    return aggregatedModel;
  }

  private async _findBy(
    findBy: FindBy<TBaseModel>,
  ): Promise<Array<TBaseModel>> {
    try {
      // The order the caller asked for, before the model's own is put in.
      const askedSort: Sort<TBaseModel> | undefined = findBy.sort;

      if (!findBy.sort || Object.keys(findBy.sort).length === 0) {
        /*
         * Default sort uses the model's declared `defaultSortColumn`
         * (e.g. `time` for Log, `startTime` for Span) so the query
         * streams from the ClickHouse sort key. The historical
         * fallback of `createdAt` is not in the sort key on most
         * analytics tables, which triggered a full sort even on
         * small LIMITed queries.
         */
        const defaultSortColumn: string =
          this.model.defaultSortColumn || "createdAt";
        findBy.sort = {
          [defaultSortColumn]: SortOrder.Descending,
        } as any;

        if (!findBy.select) {
          findBy.select = {} as any;
        }
      }

      const onFind: OnFind<TBaseModel> = findBy.props.ignoreHooks
        ? { findBy, carryForward: [] }
        : await this.onBeforeFind(findBy);
      const onBeforeFind: FindBy<TBaseModel> = { ...onFind.findBy };
      const carryForward: any = onFind.carryForward;

      onBeforeFind.query = await this.bindReadQueryOf(
        onBeforeFind.query,
        onBeforeFind.props,
      );

      if (
        !onBeforeFind.select ||
        Object.keys(onBeforeFind.select).length === 0
      ) {
        onBeforeFind.select = {} as any;
      }

      /*
       * Derived aggregate targets deliberately omit AnalyticsBaseModel's
       * synthetic `_id`: the aggregation key is the row identity. Only force
       * `_id` into generic reads when the model actually declares it.
       */
      if (
        this.model.tableColumns.some(
          (column: AnalyticsTableColumn): boolean => {
            return column.key === "_id";
          },
        ) &&
        !(onBeforeFind.select as any)["_id"]
      ) {
        (onBeforeFind.select as any)["_id"] = true;
      }

      /*
       * A group by is checked with the select: toFindStatement selects its
       * columns in place of the select. The sort is held to the caller's
       * read of each column it names, as the select is (#8839).
       */
      const result: CheckReadPermissionType<TBaseModel> =
        await ModelPermission.checkReadPermission(
          this.modelType,
          onBeforeFind.query,
          ModelPermission.getSelectWithGroupBy(
            this.modelType,
            onBeforeFind.select || null,
            onBeforeFind.groupBy,
          ),
          onBeforeFind.props,
          undefined,
          askedSort,
        );

      onBeforeFind.query = result.query;
      onBeforeFind.select = result.select || undefined;

      if (!(onBeforeFind.skip instanceof PositiveNumber)) {
        onBeforeFind.skip = new PositiveNumber(onBeforeFind.skip);
      }

      if (!(onBeforeFind.limit instanceof PositiveNumber)) {
        onBeforeFind.limit = new PositiveNumber(onBeforeFind.limit);
      }

      const findStatement: {
        statement: Statement;
        columns: Array<string>;
      } = this.toFindStatement(onBeforeFind);

      const dbResult: ResultSet<"JSON"> = await this.executeQuery(
        findStatement.statement,
      );

      logger.debug(`${this.model.tableName} Find Statement executed`, {
        tableName: this.model.tableName,
      } as LogAttributes);
      logger.debug(findStatement.statement, {
        tableName: this.model.tableName,
      } as LogAttributes);

      const responseJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();

      const jsonItems: Array<JSONObject> = responseJSON.data;

      let items: Array<TBaseModel> =
        AnalyticsBaseModel.fromJSONArray<TBaseModel>(jsonItems, this.modelType);

      if (!findBy.props.ignoreHooks) {
        items = await (
          await this.onFindSuccess({ findBy, carryForward }, items)
        ).carryForward;
      }

      return items;
    } catch (error) {
      await this.onFindError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  public convertSelectReturnedDataToJson(
    strResult: string,
    columns: string[],
  ): JSONObject[] {
    if (!strResult || !strResult.trim()) {
      return [];
    }

    const jsonItems: Array<JSONObject> = [];

    const rows: Array<string> = strResult.split("\n");

    for (const row of rows) {
      if (!row) {
        continue;
      }

      const jsonItem: JSONObject = {};
      const values: Array<string> = row.split("\t");

      for (let i: number = 0; i < columns.length; i++) {
        jsonItem[columns[i]!] = values[i];

        if (values[i] === "NULL") {
          jsonItem[columns[i]!] = null;
        }

        if (values[i] === "\\N") {
          jsonItem[columns[i]!] = null;
        }
      }

      jsonItems.push(jsonItem);
    }

    return jsonItems;
  }

  protected async onBeforeDelete(
    deleteBy: DeleteBy<TBaseModel>,
  ): Promise<OnDelete<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve({ deleteBy, carryForward: null });
  }

  protected async onBeforeUpdate(
    updateBy: UpdateBy<TBaseModel>,
  ): Promise<OnUpdate<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve({ updateBy, carryForward: null });
  }

  protected async onBeforeFind(
    findBy: FindBy<TBaseModel>,
  ): Promise<OnFind<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve({ findBy, carryForward: null });
  }

  /*
   * A place holder method used for overriding. A service whose onBeforeFind
   * rewrites the query must rewrite a count's query the same way, or the
   * count describes different rows than the list it is shown beside.
   */
  protected async onBeforeCount(
    countBy: CountBy<TBaseModel>,
  ): Promise<CountBy<TBaseModel>> {
    return Promise.resolve(countBy);
  }

  /*
   * A read's query as this table's service binds it before it is compiled
   * - a place holder method used for overriding. Every read of the table
   * takes it, after its find or count hook and before its read permission:
   * a list, a count, a grouped count, a count per window, a count per
   * value, an aggregate and an existence check, so they all read the same
   * rows. Logs, spans and exceptions bind a search for an IP address to the
   * project's Hash token for it too (HashedAddressSearch, #10418). A
   * binding widens what a filter matches - never narrows a read - and the
   * permission check still applies to what it hands back. A read that asks
   * for no hooks (props.ignoreHooks) is not bound.
   */
  protected async bindReadQuery(data: {
    query: Query<TBaseModel>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Query<TBaseModel>> {
    return Promise.resolve(data.query);
  }

  // The read's query, bound unless the read asks for no hooks.
  protected async bindReadQueryOf(
    query: Query<TBaseModel>,
    props: DatabaseCommonInteractionProps,
  ): Promise<Query<TBaseModel>> {
    if (!query || props?.ignoreHooks) {
      return query;
    }

    return await this.bindReadQuery({ query, props });
  }

  /*
   * How many distinct values an expression takes over the rows a query
   * matches, '' left out: the query read as countBy reads it - its count
   * hooks, then the read permission - so it counts among exactly the rows
   * a count of the same query would. The expression is SQL written in
   * code, never a request's: a mobile app's install, the first of two
   * attributes with a value (MobileAppTelemetry.STORED_APP_INSTALL_SQL,
   * #9924). Exact, as countBy's exact count is, and stopped as that one is
   * when the time limit passes: with an error, a QueryTimeoutException,
   * never a number counted from part of the rows.
   */
  @CaptureSpan()
  public async countDistinctNonEmpty(input: {
    query: Query<TBaseModel>;
    expression: string;
    props: DatabaseCommonInteractionProps;
  }): Promise<number> {
    let countBy: CountBy<TBaseModel> = {
      query: input.query,
      props: input.props,
      skip: 0,
      limit: 1,
    };

    if (!countBy.props?.ignoreHooks) {
      countBy = await this.onBeforeCount(countBy);
    }

    const permission: CheckReadPermissionType<TBaseModel> =
      await ModelPermission.checkReadPermission(
        this.modelType,
        await this.bindReadQueryOf(countBy.query, countBy.props),
        null,
        countBy.props,
      );

    const dbResult: ResultSet<"JSON"> = await this.executeQuery(
      this.toCountDistinctNonEmptyStatement({
        query: permission.query,
        expression: input.expression,
      }),
    );
    const response: ResponseJSON<JSONObject> =
      await dbResult.json<JSONObject>();
    const raw: unknown = response.data?.[0]?.["count"];
    const count: number =
      typeof raw === "number" || typeof raw === "string" ? Number(raw) : 0;

    return Number.isFinite(count) && count > 0 ? count : 0;
  }

  public toCountDistinctNonEmptyStatement(input: {
    query: Query<TBaseModel>;
    expression: string;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const statement: Statement = new Statement();

    statement.append(
      `SELECT uniqExactIf(${input.expression}, ${input.expression} != '') AS count`,
    );
    statement
      .append(SQL` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `)
      .append(this.statementGenerator.toWhereStatement(input.query))
      .append(this.getReadFilter());

    /*
     * 'throw', as an exact count stops (issue #4707). This count is one side
     * of an Exceptions monitor's share of installs, which the monitor alerts
     * on and shows ("6 of 400 installs"): one side counted from part of its
     * rows makes the share wrong, and a denominator cut short reads more of
     * the installs as crashed than were. 'break' never handed back part of
     * the count anyway: ClickHouse answers a count it broke off with an
     * empty body (see countBy), which executeQuery already reads as a stop.
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: COUNT_MAX_EXECUTION_TIME_IN_SECONDS,
        timeoutOverflowMode: "throw",
      }),
    );

    return statement;
  }

  /*
   * Whether ClickHouse refused to finish a query in the time it was given:
   * TIMEOUT_EXCEEDED (159) once max_execution_time passes with
   * timeout_overflow_mode 'throw', TOO_SLOW (160) when the server estimates
   * up front that it would, or the QueryTimeoutException executeQuery turns
   * either into (see ClickhouseReadResult).
   */
  public static isQueryTimeoutError(error: unknown): boolean {
    return ClickhouseReadResult.isTimeLimitError(error);
  }

  /*
   * What a failed count query is rethrown as. An exact count that ran out of
   * time says so, and says what to do about it, rather than surfacing as an
   * unexplained database error: the explorers that show the total tell the
   * reader to narrow the window.
   */
  private toCountException(
    countBy: CountBy<TBaseModel>,
    error: unknown,
  ): unknown {
    if (countBy.exact && AnalyticsDatabaseService.isQueryTimeoutError(error)) {
      return new QueryTimeoutException(
        `Counting every matching ${this.model.singularName.toLowerCase()} took longer than ${COUNT_MAX_EXECUTION_TIME_IN_SECONDS} seconds. Narrow the time range or add a filter to get an exact total.`,
      );
    }

    return error;
  }

  /**
   * Read-side retention filter. TTL deletes rows by `retentionDate`, and
   * ClickHouse applies it only when it merges: on a table with
   * ttl_only_drop_parts=1 a part survives until EVERY row in it has
   * expired, and on the telemetry tables, whose TTL is rounded up to the
   * midnight after retentionDate (RetentionTtl), an expired row survives
   * until that midnight - up to a day. Either way rows past their
   * retention stay on disk (and were queryable) for a while. For
   * models that carry a retentionDate column, every centrally generated
   * read appends this predicate so expired rows become invisible the
   * moment they expire rather than when they are finally removed.
   *
   * Returns the raw SQL fragment (server-evaluated now(), no parameter)
   * or "" when the model has no retentionDate column.
   */
  protected getRetentionReadFilter(): string {
    if (!this.model.getTableColumn("retentionDate")) {
      return "";
    }
    return " AND retentionDate >= now()";
  }

  /**
   * What every centrally generated read of this model's own table is held
   * to after its query: the retention filter, and whatever else a model
   * leaves out of its reads - a metric's stale markers (MetricService,
   * #11647). Its columns are named through the table, so a SELECT that
   * names an aggregate after a column (`count(...) as count`) cannot
   * shadow them. Returns "" or a fragment that starts with " AND ".
   */
  protected getReadFilter(): string {
    return this.getRetentionReadFilter();
  }

  public toCountStatement(countBy: CountBy<TBaseModel>): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      countBy.query,
    );

    /* eslint-disable prettier/prettier */
    const statement: Statement = SQL`
            SELECT
                count(`;

    if (countBy.groupBy && Object.keys(countBy.groupBy).length > 0) {
      const groupByKey: string = Object.keys(countBy.groupBy)[0] as string;

      statement.append(SQL`DISTINCT ${groupByKey}`);
    }

    statement
      .append(
        SQL`) as count
            FROM ${databaseName}.${this.model.tableName}
            WHERE TRUE `,
      )
      .append(whereStatement)
      .append(this.getReadFilter());

    if (countBy.limit) {
      statement.append(SQL`
            LIMIT ${{
              value: Number(countBy.limit),
              type: TableColumnType.Number,
            }}
            `);
    }

    if (countBy.skip) {
      statement.append(SQL`
            OFFSET ${{
              value: Number(countBy.skip),
              type: TableColumnType.Number,
            }}
            `);
    }

    /*
     * Cap count query runtime below the ClickHouse client's 58s
     * request_timeout. Wide time-range queries on large tables (e.g. Span)
     * can scan billions of rows; without a cap the query runs until the
     * HTTP client disconnects, wasting ClickHouse resources. With 'break'
     * mode ClickHouse returns a partial (lower-bound) count rather than
     * throwing, which is acceptable for a threshold. It is not for an exact
     * count: a partial count printed as a total is a wrong total, so that
     * one fails instead (see countBy).
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: COUNT_MAX_EXECUTION_TIME_IN_SECONDS,
        timeoutOverflowMode: countBy.exact ? "throw" : "break",
      }),
    );

    logger.debug(`${this.model.tableName} Count Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return statement;
  }

  public toExistsStatement(existsBy: ExistsBy<TBaseModel>): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      existsBy.query,
    );

    /*
     * `SELECT 1 ... LIMIT 1` so ClickHouse stops at the first matching
     * row instead of scanning every match like count() does. The
     * max_execution_time cap is defense in depth; unlike the count and
     * find statements we deliberately do NOT set timeout_overflow_mode
     * = 'break' here, because a partial (empty) result would be read as
     * "does not exist" — a false negative that could, for example, let a
     * caller insert a duplicate. A LIMIT 1 over the sort key never gets
     * near this cap in practice; if it ever did, throwing is the safe
     * outcome.
     */
    /* eslint-disable prettier/prettier */
    const statement: Statement = SQL`
            SELECT 1 as existsFlag
            FROM ${databaseName}.${this.model.tableName}
            WHERE TRUE `
      .append(whereStatement)
      .append(this.getReadFilter());

    statement.append(SQL` LIMIT 1`);

    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 45 }));

    logger.debug(`${this.model.tableName} Exists Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return statement;
  }

  /**
   * The timeout_overflow_mode an aggregate statement carries: always
   * 'throw' (issue #4707).
   *
   * Charts used to keep a 'break' default on the understanding that it
   * returns the buckets counted so far. It does not: ClickHouse answers a
   * grouped read it breaks off at max_execution_time with an EMPTY body
   * (measured on 24.8 and 26.7), which failed the chart with a bare "Server
   * Error". Partial buckets that look complete would be no better — a
   * chart missing one end of its window draws a drop that never happened.
   * A chart that runs out of time now says so, the way the alerting callers
   * (the metric-monitor worker) already asked for with
   * `aggregateBy.timeoutOverflowMode = "throw"`.
   *
   * The field is still accepted and no longer needed. It is never passed
   * through: aggregateBy is deserialized wholesale from API clients and this
   * setting is emitted into SQL as a trusted literal (see
   * QuerySettingsHelper).
   */
  protected getTimeoutOverflowMode(
    _aggregateBy: AggregateBy<TBaseModel>,
  ): TimeoutOverflowMode {
    return "throw";
  }

  public toAggregateStatement(aggregateBy: AggregateBy<TBaseModel>): {
    statement: Statement;
    columns: Array<string>;
  } {
    /*
     * Attribute-key grouping needs model-specific SQL over a map column
     * (MetricService builds it); reaching this generic path with keys
     * set would silently return ungrouped results.
     */
    if (
      aggregateBy.groupByAttributeKeys &&
      aggregateBy.groupByAttributeKeys.length > 0
    ) {
      throw new BadDataException(
        `groupByAttributeKeys is not supported for ${this.model.tableName}.`,
      );
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const select: { statement: Statement; columns: Array<string> } =
      this.statementGenerator.toAggregateSelectStatement(aggregateBy);

    /*
     * The aggregate SELECT aliases expressions to real column names
     * (`sum(col) as col`, and `min(ts) as ts` under Total), so the WHERE
     * must table-qualify its column references — unqualified ones would
     * resolve to those aliases (ILLEGAL_AGGREGATION under Total; bucket-
     * snapped time filters otherwise). See toWhereStatement.
     */
    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      aggregateBy.query,
      { tableAlias: this.model.tableName },
    );

    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      aggregateBy.sort!,
    );

    const statement: Statement = SQL``;

    statement.append(SQL`SELECT `.append(select.statement));
    statement.append(SQL` FROM ${databaseName}.${this.model.tableName}`);
    statement
      .append(SQL` WHERE TRUE `)
      .append(whereStatement)
      .append(this.getReadFilter());

    /*
     * The time bucket is a grouping key only when we ARE bucketing by
     * time. For a `Total` (whole-window) aggregation the timestamp is
     * emitted as `min(...)` — an aggregate, not a group key — so it must
     * be left out of GROUP BY. When there is no group-by column either,
     * the GROUP BY clause is omitted entirely (a single global row).
     */
    const resolvedInterval: AggregationInterval =
      AggregateUtil.getAggregationInterval({
        startDate: aggregateBy.startTimestamp!,
        endDate: aggregateBy.endTimestamp!,
        aggregationInterval: aggregateBy.aggregationInterval,
      });
    const bucketByTime: boolean =
      !AggregateUtil.isTotalAggregation(resolvedInterval);
    const hasGroupBy: boolean = Boolean(
      aggregateBy.groupBy && Object.keys(aggregateBy.groupBy).length > 0,
    );

    if (bucketByTime) {
      statement
        .append(SQL` GROUP BY `)
        .append(`${aggregateBy.aggregationTimestampColumnName.toString()}`);
      if (hasGroupBy) {
        statement
          .append(SQL` , `)
          .append(
            this.statementGenerator.toGroupByStatement(aggregateBy.groupBy!),
          );
      }
    } else if (hasGroupBy) {
      statement
        .append(SQL` GROUP BY `)
        .append(
          this.statementGenerator.toGroupByStatement(aggregateBy.groupBy!),
        );
    }

    /*
     * A group-less Total aggregation (`SELECT agg(...), min(ts) ...` with no
     * GROUP BY) returns exactly one row even over an empty window —
     * ClickHouse fills the aggregates with type defaults, so min(ts)
     * surfaces as a 1970 epoch point. Suppress that phantom row. This is a
     * no-op for every bucketed/grouped query (they only ever emit rows for
     * groups that actually have data).
     */
    if (!bucketByTime && !hasGroupBy) {
      statement.append(SQL` HAVING count() > 0`);
    }

    statement.append(SQL` ORDER BY `).append(sortStatement);

    statement.append(
      SQL` LIMIT ${{
        value: Number(aggregateBy.limit),
        type: TableColumnType.Number,
      }}`,
    );

    statement.append(SQL` OFFSET ${{
      value: Number(aggregateBy.skip),
      type: TableColumnType.Number,
    }}
        `);

    /*
     * Aggregation read-path settings.
     *
     * - max_execution_time=45: cap aggregate runtime below the
     *   ClickHouse client's 58s request_timeout, same as the count/find
     *   statements — a wide-window aggregate over a large table would
     *   otherwise run until the HTTP client disconnects. It stops with
     *   'throw', so a chart that runs out of time is told so — see
     *   getTimeoutOverflowMode.
     * - optimize_aggregation_in_order: when GROUP BY is a prefix of the
     *   sort key (we always group by a time bucket and the time column
     *   is at the tail of every analytics primary key), ClickHouse can
     *   stream rows in order and emit aggregates without an in-memory
     *   sort, which is a large speedup on wide time ranges.
     * - optimize_move_to_prewhere: PREWHERE is a default-on optimizer
     *   pass; we set it explicitly so the behavior is independent of
     *   server-side defaults.
     * - max_threads=4: caps per-query parallelism so a single dashboard
     *   load (which fans out to many aggregate calls) does not starve
     *   other tenants on the cluster. Per-query latency is essentially
     *   unchanged at 4 threads for the usual dashboard widget time
     *   ranges, but cluster headroom is preserved under burst.
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: this.getTimeoutOverflowMode(aggregateBy),
        additionalSettings: {
          optimize_aggregation_in_order: 1,
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    logger.debug(`${this.model.tableName} Aggregate Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return { statement, columns: select.columns };
  }

  /**
   * Append the unique `_id` as a final sort key so the ORDER BY is a TOTAL
   * order.
   *
   * `ORDER BY time DESC` alone is not: rows tying on `time` may come back
   * in any order, and ClickHouse is free to order them differently between
   * two executions of the same query (part order, thread scheduling and
   * `optimize_read_in_order` all feed into it). Paging with LIMIT/OFFSET on
   * top of a non-total order silently drops rows at page boundaries and
   * repeats others: a row that sat at offset 49 on page 1 can shift to
   * offset 50 before page 2 is fetched, so nobody ever sees it.
   *
   * Ties are the normal case, not an edge case — a service emitting a burst
   * of logs writes many rows with an identical timestamp.
   *
   * `_id` is stamped per row with `ObjectID.generateTimeOrdered()`, so it is
   * unique and its ordering agrees with time order.
   *
   * Two cases must NOT get the tiebreaker:
   * - GROUP BY queries, where `_id` is neither a grouping key nor an
   *   aggregate, so referencing it is an error.
   * - Models with no `_id` column: derived aggregate targets deliberately
   *   omit it because the aggregation key is the row identity (see _findBy).
   */
  private toPaginationStableSort(
    sort: Sort<TBaseModel>,
    options: { hasGroupBy: boolean },
  ): Sort<TBaseModel> {
    if (options.hasGroupBy) {
      return sort;
    }

    const sortKeys: Array<string> = Object.keys(sort || {});

    // Already a total order; adding `_id` again would be a no-op term.
    if (sortKeys.includes("_id")) {
      return sort;
    }

    const hasIdColumn: boolean = this.model.tableColumns.some(
      (column: AnalyticsTableColumn): boolean => {
        return column.key === "_id";
      },
    );

    if (!hasIdColumn) {
      return sort;
    }

    /*
     * Tie-break in the same direction as the last declared sort key, so a
     * newest-first list stays newest-first within a single timestamp.
     */
    const lastSortKey: string | undefined = sortKeys[sortKeys.length - 1];

    const direction: SortOrder =
      (lastSortKey
        ? ((sort as Record<string, SortOrder | undefined>)[lastSortKey] as
            | SortOrder
            | undefined)
        : undefined) ?? SortOrder.Descending;

    /*
     * `_id` is absent from `sort` (checked above), so spreading appends it
     * last and the caller's own keys keep their relative order.
     */
    return { ...sort, _id: direction } as Sort<TBaseModel>;
  }

  /**
   * Finds a sorted page without sorting every matching row, and without
   * reading the time range twice (issue #4710). Returns null where it cannot
   * help or cannot be proven exact; the find is then sent as written.
   *
   * ClickHouse reads in sorting-key order — and stops early — only when the
   * ORDER BY lines up with the table's physical key. The `_id` tiebreaker
   * appended by `toPaginationStableSort` is deliberately NOT a sorting-key
   * column, so it denies that plan: the engine reads every row matching the
   * WHERE, sorts the lot in memory, then discards all but one page. On the
   * Logs viewer that turned a 100-row page into a full-window scan and tripped
   * the 3 GiB `max_memory_usage` ceiling (Code 241, "Server Error").
   * Weakening the tiebreaker would bring back the skip/repeat paging bug it
   * fixes, so the find is split in two, inside one statement:
   *
   * 1. A narrow read of the leading sort key `k` alone, in key order, that
   *    stops after `skip + limit` matching rows. Sorted, those are the first
   *    `skip + limit` values of k with their repeats — a rank statistic of
   *    k's multiset, the same whichever of several tied rows the read kept.
   *    The scalar subquery hands on only what the page needs: its own
   *    values (positions skip + 1 onwards) and how many of the rows tied
   *    with its first value belong to earlier pages.
   * 2. The wide read, of the rows whose k is one of the page's values —
   *    the primary index skips every granule that holds none of them —
   *    sorted with the tiebreaker, skipping those earlier-page ties.
   *
   * Exact, ties included: in the unbounded order the rows at positions
   * skip + 1 .. skip + limit carry exactly the page's values, every row
   * whose k lies between the page's first and last value carries one of
   * them, and every row before the page that ties with its first value
   * sorts ahead of the page. So the rows step 2 reads, in tiebreaker
   * order, are a stretch of the unbounded order that starts with those
   * earlier-page ties and holds the whole page right after them.
   *
   * It reads no more than the unbounded find, plus the granules that hold
   * the page's own key values (their ties included). The bound it replaces
   * (`k >= min(top values)`) read the whole range a second time when a
   * filter matched few rows spread over it, and when nothing matched at
   * all — min() of no rows is the column default, 1970. Here a page past
   * the last match reads no granule in step 2. Those granules are the one
   * cost left: when a skip index narrows a rare filter to the few granules
   * that hold its matches, step 1 and step 2 both read them — no more than
   * the bound before #4710 read.
   *
   * Measured on ClickHouse 26.7, 16M rows shaped like LogItemV3, a 30-day
   * range, one page of 101: no match 32.0M rows read -> 16.0M (the
   * unbounded find: 16.0M); 60 matches 32.4M -> 17.0M; a 0.1% filter 10,000
   * rows deep 25.9M -> 16.2M; no filter 0.38M either way (unbounded:
   * 10.7M). The same on 24.8, through a Distributed table over two shards,
   * and with the older analyzer a server can still switch to
   * (enable_analyzer = 0). The real-ClickHouse suite (App
   * Tests/Telemetry/PagedFindBoundClickhouse) holds these.
   *
   * Two of the gates below keep it exact: no GROUP BY, whose input it would
   * cut, and no Nullable leading key, because a NULL is never IN a set and
   * the row would be dropped. The rest only decide where it pays.
   */
  private toSortKeyPageBound(
    findBy: FindBy<TBaseModel>,
    sort: Sort<TBaseModel>,
    options: { hasGroupBy: boolean; databaseName: string },
  ): SortKeyPageBound | null {
    /*
     * Under GROUP BY the predicate would restrict the aggregation INPUT
     * rather than the page, so it would change results. Mirrors the
     * tiebreaker's own exemption, leaving grouped finds byte-identical.
     */
    if (options.hasGroupBy) {
      return null;
    }

    /*
     * Without an `_id` column there is no off-key tiebreaker — the six
     * `includeBaseColumns: false` aggregate targets — so the ORDER BY is
     * already key-aligned and the bound would be pure overhead. Same
     * condition toPaginationStableSort bails on.
     */
    const hasIdColumn: boolean = this.model.tableColumns.some(
      (column: AnalyticsTableColumn): boolean => {
        return column.key === "_id";
      },
    );

    if (!hasIdColumn) {
      return null;
    }

    const leadingSortKey: string | undefined = Object.keys(sort || {})[0];

    if (!leadingSortKey) {
      return null;
    }

    /*
     * Only a column in the physical sorting key can be read in order, so
     * only there can the off-key `_id` term have cost anything. Off-key
     * leads (e.g. Log by `severityText`) already plan a bounded top-N and
     * an extra pass would be pure waste.
     */
    if (!this.model.sortKeys.includes(leadingSortKey)) {
      return null;
    }

    /*
     * A non-required column is `Nullable(...)` in the DDL. A NULL key is
     * never IN the page's values (and groupArray leaves it out of them),
     * so the bound would DROP those rows rather than narrow the scan.
     * Fail safe to the unbounded find.
     */
    const leadingSortColumn: AnalyticsTableColumn | null =
      this.model.getTableColumn(leadingSortKey);

    if (!leadingSortColumn || !leadingSortColumn.required) {
      return null;
    }

    /*
     * `findOneById` funnels a point lookup through `findOneBy` carrying the
     * model's default sort. At most one row can match, so bounding it would
     * double a query that has no ordering problem to begin with.
     */
    if ((findBy.query as Record<string, unknown> | undefined)?.["_id"]) {
      return null;
    }

    /*
     * The bound is built from LIMIT and OFFSET themselves: it reads the
     * first `skip + limit` key values and keeps positions skip + 1 onwards.
     * A page that is not a whole, positive number of rows from a whole,
     * non-negative offset (NaN from `new PositiveNumber(undefined)`,
     * Infinity, a fraction, LIMIT 0) is sent unbounded.
     */
    const limit: number = Number(findBy.limit);
    const skip: number = Number(findBy.skip);

    if (
      !Number.isSafeInteger(limit) ||
      !Number.isSafeInteger(skip) ||
      limit < 1 ||
      skip < 0
    ) {
      return null;
    }

    const isDescending: boolean =
      (sort as Record<string, SortOrder | undefined>)[leadingSortKey] !==
      SortOrder.Ascending;

    /*
     * The narrow read must see the same rows the wide one filters, so the
     * WHERE is regenerated rather than shared: appending one Statement in
     * two places would bind its parameters twice.
     */
    const narrowWhereStatement: Statement =
      this.statementGenerator.toWhereStatement(findBy.query);

    /*
     * One scalar subquery, named once, so the narrow read runs once though
     * both the WHERE and the OFFSET use it. The page's values and its
     * offset are worked out inside it, so the OFFSET is a plain number:
     * OFFSET takes only a constant, and ClickHouse does not fold a function
     * whose result is a constant over about 1 MiB into one — counting the
     * ties in a slice of 131,073 DateTime64 values outside the subquery
     * fails with "OFFSET expression must be constant".
     */
    const withClause: Statement = SQL`WITH (SELECT (arraySlice(`;
    withClause.append(SORT_KEY_PAGE_VALUES_ALIAS);
    withClause.append(
      SQL`, ${{ value: skip + 1, type: TableColumnType.Number }}), countEqual(arraySlice(`,
    );
    withClause.append(SORT_KEY_PAGE_VALUES_ALIAS);
    withClause.append(
      SQL`, 1, ${{ value: skip, type: TableColumnType.Number }}), `,
    );
    withClause.append(SORT_KEY_PAGE_VALUES_ALIAS);
    withClause.append(
      SQL`[${{ value: skip + 1, type: TableColumnType.Number }}])) FROM (SELECT `,
    );
    // Sorted in the page's own direction, so position 1 leads the page.
    withClause.append(isDescending ? "arrayReverseSort" : "arraySort");
    withClause.append(SQL`(groupArray(${leadingSortKey})) AS `);
    withClause.append(SORT_KEY_PAGE_VALUES_ALIAS);
    withClause.append(
      SQL` FROM (SELECT ${leadingSortKey} FROM ${options.databaseName}.${this.model.tableName} WHERE TRUE `,
    );
    withClause.append(narrowWhereStatement);
    withClause.append(this.getReadFilter());
    withClause.append(SQL` ORDER BY ${leadingSortKey} `);
    withClause.append(isDescending ? SQL`DESC` : SQL`ASC`);
    withClause.append(
      SQL` LIMIT ${{
        value: skip + limit,
        type: TableColumnType.Number,
      }}))) AS `,
    );
    withClause.append(SORT_KEY_PAGE_BOUND_ALIAS);
    withClause.append(" ");

    /*
     * GLOBAL IN, not IN, and not has(): the table is Distributed, and
     * GLOBAL builds the set once, where the find was sent, and hands it to
     * every shard as a table, so no shard works the page out over its own
     * rows. A set is what the primary index can use on every supported
     * ClickHouse; has() over an array constant prunes on 26.7 but not on
     * 24.8. An empty set (a page past the last match) selects no granule
     * at all.
     */
    const whereCondition: Statement = SQL` AND ${leadingSortKey} GLOBAL IN (SELECT arrayJoin(tupleElement(`;
    whereCondition.append(SORT_KEY_PAGE_BOUND_ALIAS);
    whereCondition.append(", 1)))");

    /*
     * ifNull, though the subquery always answers its one row: ClickHouse
     * types a scalar subquery Nullable (it could answer none), and OFFSET
     * takes no Nullable type. The analyzer ClickHouse uses by default
     * folds the value all the same; the older one, still chosen by a
     * server or profile that sets enable_analyzer = 0, refuses it on 26.7
     * ("Illegal type Nullable(UInt64) of OFFSET expression") and every
     * list would fail. The 0 is never used.
     */
    const offset: Statement = SQL`ifNull(tupleElement(`;
    offset.append(SORT_KEY_PAGE_BOUND_ALIAS);
    offset.append(", 2), 0)");

    return { withClause, whereCondition, offset };
  }

  public toFindStatement(findBy: FindBy<TBaseModel>): {
    statement: Statement;
    columns: Array<string>;
  } {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;
    let groupByStatement: Statement | null = null;

    if (findBy.groupBy && Object.keys(findBy.groupBy).length > 0) {
      // overwrite select object
      findBy.select = {
        ...findBy.groupBy,
      };

      groupByStatement = this.statementGenerator.toGroupByStatement(
        findBy.groupBy,
      );
    }

    const select: { statement: Statement; columns: Array<string> } =
      this.statementGenerator.toSelectStatement(findBy.select!);

    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      findBy.query,
    );

    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      this.toPaginationStableSort(findBy.sort!, {
        hasGroupBy: Boolean(groupByStatement),
      }),
    );

    /*
     * Keeps the `_id` tiebreaker affordable: the page's rows are found by
     * their leading sort key first, and only those are read whole. Exact
     * by construction, so the ORDER BY above is untouched. Null whenever
     * the bound cannot help or cannot be proven exact (issue #4710).
     */
    const pageBound: SortKeyPageBound | null = this.toSortKeyPageBound(
      findBy,
      findBy.sort!,
      {
        hasGroupBy: Boolean(groupByStatement),
        databaseName: databaseName,
      },
    );

    const statement: Statement = SQL``;

    if (pageBound) {
      statement.append(pageBound.withClause);
    }

    statement.append(SQL`SELECT `.append(select.statement));
    statement.append(SQL` FROM ${databaseName}.${this.model.tableName}`);
    statement
      .append(SQL` WHERE TRUE `)
      .append(whereStatement)
      .append(this.getReadFilter());

    if (pageBound) {
      statement.append(pageBound.whereCondition);
    }

    if (groupByStatement) {
      statement.append(SQL` GROUP BY `).append(groupByStatement);
    }

    statement.append(SQL` ORDER BY `).append(sortStatement);

    statement.append(
      SQL` LIMIT ${{
        value: Number(findBy.limit),
        type: TableColumnType.Number,
      }}`,
    );

    /*
     * A bounded page skips only the rows of earlier pages that tie with
     * its first sort-key value: the bound already left out every row
     * ahead of those.
     */
    if (pageBound) {
      statement.append(SQL` OFFSET `).append(pageBound.offset).append(`
        `);
    } else {
      statement.append(SQL` OFFSET ${{
        value: Number(findBy.skip),
        type: TableColumnType.Number,
      }}
        `);
    }

    /*
     * Defense in depth: cap find-query runtime below the ClickHouse
     * client's 58s request_timeout. The LIMIT clause keeps most queries
     * fast, but complex WHERE filters (e.g. parentSpanId IS NULL) on
     * wide time ranges can still cause long scans.
     *
     * 'throw', so a find that runs out of time is reported as exactly that
     * (a QueryTimeoutException, see executeQuery). 'break' was meant to
     * return the rows found so far, but ClickHouse answers a read it breaks
     * off with an empty or cut-off body (measured on 24.8 and 26.7): the
     * explorers' lists failed with a bare "Server Error" (issue #4707). And
     * the rows found so far would not have been the page asked for — a
     * newest-first list missing its newest rows still looks complete.
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: "throw",
      }),
    );

    logger.debug(`${this.model.tableName} Find Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return { statement, columns: select.columns };
  }

  public toDeleteStatement(
    deleteBy: DeleteBy<TBaseModel>,
  ): RowDeletionStatements {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;
    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      deleteBy.query,
    );

    /*
     * Both statements that delete the rows, on the local storage table, ON
     * CLUSTER: a lightweight DELETE, which marks them, and the ALTER ...
     * DELETE mutation, which rewrites their parts - for a table that refuses
     * the first (RowDeletion, #12235). Deletes are rare here (retention is
     * TTL's), so neither fills the mutation queue (number_of_mutations_to_throw).
     */
    const statements: RowDeletionStatements = RowDeletion.toStatements({
      databaseName: databaseName,
      tableName: this.model.tableName,
      where: SQL`TRUE `.append(whereStatement),
    });

    logger.debug(`${this.model.tableName} Delete Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statements.lightweight, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return statements;
  }

  @CaptureSpan()
  public async findOneBy(
    findOneBy: FindOneBy<TBaseModel>,
  ): Promise<TBaseModel | null> {
    const findBy: FindBy<TBaseModel> = findOneBy as FindBy<TBaseModel>;
    findBy.limit = new PositiveNumber(1);
    findBy.skip = new PositiveNumber(0);

    const documents: Array<TBaseModel> = await this._findBy(findBy);

    if (documents && documents[0]) {
      return documents[0];
    }
    return null;
  }

  @CaptureSpan()
  public async deleteBy(deleteBy: DeleteBy<TBaseModel>): Promise<void> {
    return await this._deleteBy(deleteBy);
  }

  private async _deleteBy(deleteBy: DeleteBy<TBaseModel>): Promise<void> {
    try {
      // Refused before any hook runs; see assertCredentialCanWrite.
      DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite(
        deleteBy.props,
      );

      // So is a record of a product switched off on the server (#7479).
      await ProductWriteRefusal.refuseWhileProductIsOff({
        tableName: this.model.tableName,
        props: deleteBy.props,
      });

      const onDelete: OnDelete<TBaseModel> = deleteBy.props.ignoreHooks
        ? { deleteBy, carryForward: [] }
        : await this.onBeforeDelete(deleteBy);

      const beforeDeleteBy: DeleteBy<TBaseModel> = onDelete.deleteBy;

      beforeDeleteBy.query = await ModelPermission.checkDeletePermission(
        this.modelType,
        beforeDeleteBy.query,
        deleteBy.props,
      );

      const select: Select<TBaseModel> = {};

      const tenantColumnName: string | null =
        this.getModel().getTenantColumn()?.key || null;

      if (tenantColumnName) {
        (select as any)[tenantColumnName] = true;
      }

      const deleteStatements: RowDeletionStatements =
        this.toDeleteStatement(beforeDeleteBy);

      const deletedBy: RowDeletionKind = await RowDeletion.run({
        executor: this,
        statements: deleteStatements,
      });

      logger.debug(
        `${this.model.tableName} Delete Statement executed (${deletedBy})`,
        {
          tableName: this.model.tableName,
        } as LogAttributes,
      );
      logger.debug(deleteStatements[deletedBy], {
        tableName: this.model.tableName,
      } as LogAttributes);
    } catch (error) {
      await this.onDeleteError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  @CaptureSpan()
  public async findOneById(
    findOneById: FindOneByID<TBaseModel>,
  ): Promise<TBaseModel | null> {
    if (!findOneById.id) {
      throw new BadDataException("findOneById.id is required");
    }

    return await this.findOneBy({
      query: {
        _id: findOneById.id,
      },
      select: findOneById.select || {},
      props: findOneById.props,
    });
  }

  @CaptureSpan()
  public async updateBy(updateBy: UpdateBy<TBaseModel>): Promise<void> {
    await this._updateBy(updateBy);
  }

  /*
   * Deletes the one row `id` names, when the delete reaches it, and answers
   * how many rows it reached: 1, or 0 for a row that is missing or not one
   * the caller may delete - the rows of resources their delete and read
   * grants both reach (ModelPermission.checkDeletePermission). A ClickHouse
   * delete does not say how many rows it removed, so the row is looked up
   * under the delete's own scope first (isReachedByWrite).
   */
  @CaptureSpan()
  public async deleteOneById(data: {
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<number> {
    if (
      !(await this.isReachedByWrite({
        id: data.id,
        props: data.props,
        type: DatabaseRequestType.Delete,
      }))
    ) {
      return 0;
    }

    await this.deleteBy({
      query: { _id: data.id.toString() } as Query<TBaseModel>,
      props: data.props,
    });

    return 1;
  }

  /*
   * Updates the one row `id` names, when the update reaches it, and answers
   * how many rows it reached: 1, or 0 for a row that is missing or not one
   * the caller may change (ModelPermission.checkUpdatePermissions), as
   * deleteOneById does.
   */
  @CaptureSpan()
  public async updateOneById(data: {
    id: ObjectID;
    data: TBaseModel;
    props: DatabaseCommonInteractionProps;
  }): Promise<number> {
    if (
      !(await this.isReachedByWrite({
        id: data.id,
        props: data.props,
        type: DatabaseRequestType.Update,
        data: data.data,
      }))
    ) {
      return 0;
    }

    await this.updateBy({
      query: { _id: data.id.toString() } as Query<TBaseModel>,
      data: data.data,
      props: data.props,
    });

    return 1;
  }

  /*
   * Whether an update or a delete by `props` reaches the row `id` names:
   * the row looked up under the scope the write itself runs with - the
   * caller's project, and the resources both the write's grants and the
   * read's reach. Refuses as the write would when the caller may not make
   * it on this table at all.
   */
  private async isReachedByWrite(data: {
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
    type: DatabaseRequestType.Update | DatabaseRequestType.Delete;
    data?: TBaseModel | undefined;
  }): Promise<boolean> {
    const query: Query<TBaseModel> = {
      _id: data.id.toString(),
    } as Query<TBaseModel>;

    const scopedQuery: Query<TBaseModel> =
      data.type === DatabaseRequestType.Delete
        ? await ModelPermission.checkDeletePermission(
            this.modelType,
            query,
            data.props,
          )
        : await ModelPermission.checkUpdatePermissions(
            this.modelType,
            query,
            data.data || new this.modelType(),
            data.props,
          );

    return await this.existsBy({
      query: scopedQuery,
      props: { isRoot: true },
    });
  }

  /*
   * Why an update or a delete by id reached nothing (deleteOneById,
   * updateOneById), for a caller that asked for one row: a row the caller
   * may not read is answered as missing, with no word on whether it exists
   * (NotFoundException, 404); one they may read but not change or delete is
   * refused (NotAuthorizedException, 422) - as the database models answer
   * (DatabaseService.getUnwrittenByIdError).
   */
  public async getUnwrittenByIdError(data: {
    id: ObjectID;
    props: DatabaseCommonInteractionProps;
    type: DatabaseRequestType.Update | DatabaseRequestType.Delete;
  }): Promise<Exception> {
    const name: string = this.model.singularName || "Record";

    let isReadable: boolean = false;

    try {
      isReadable = Boolean(
        await this.findOneById({
          id: data.id,
          select: { _id: true } as Select<TBaseModel>,
          props: data.props,
        }),
      );
    } catch (error) {
      /*
       * A read the caller may not make finds nothing for them either. Any
       * other failure is not an answer about the row, and is raised as it
       * is: a 404 would tell a client the row is gone.
       */
      if (
        !(error instanceof NotAuthorizedException) &&
        !(error instanceof NotFoundException)
      ) {
        throw error;
      }

      isReadable = false;
    }

    if (isReadable) {
      return new NotAuthorizedException(
        `You do not have permission to ${data.type} this ${name.toLowerCase()}.`,
      );
    }

    return new NotFoundException(`${name} not found.`);
  }

  private async _updateBy(updateBy: UpdateBy<TBaseModel>): Promise<void> {
    try {
      // Refused before any hook runs; see assertCredentialCanWrite.
      DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite(
        updateBy.props,
      );

      // So is a record of a product switched off on the server (#7479).
      await ProductWriteRefusal.refuseWhileProductIsOff({
        tableName: this.model.tableName,
        props: updateBy.props,
      });

      const onUpdate: OnUpdate<TBaseModel> = updateBy.props.ignoreHooks
        ? { updateBy, carryForward: [] }
        : await this.onBeforeUpdate(updateBy);

      const beforeUpdateBy: UpdateBy<TBaseModel> = onUpdate.updateBy;

      beforeUpdateBy.query = await ModelPermission.checkUpdatePermissions(
        this.modelType,
        beforeUpdateBy.query,
        beforeUpdateBy.data,
        beforeUpdateBy.props,
      );

      const select: Select<TBaseModel> = {};

      const tenantColumnName: string | null =
        this.getModel().getTenantColumn()?.key || null;

      if (tenantColumnName) {
        (select as any)[tenantColumnName] = true;
      }

      const statement: Statement =
        this.statementGenerator.toUpdateStatement(beforeUpdateBy);

      await this.execute(statement);

      logger.debug(`${this.model.tableName} Update Statement executed`, {
        tableName: this.model.tableName,
      } as LogAttributes);
      logger.debug(statement, {
        tableName: this.model.tableName,
      } as LogAttributes);
    } catch (error) {
      await this.onUpdateError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  protected generateDefaultValues(data: TBaseModel): TBaseModel {
    const tableColumns: Array<AnalyticsTableColumn> = data.getTableColumns();

    for (const column of tableColumns) {
      if (column.forceGetDefaultValueOnCreate) {
        data.setColumnValue(column.key, column.forceGetDefaultValueOnCreate());
      }
    }

    return data;
  }

  /*
   * The retentionDate of a row created without one, or null for a table
   * whose rows get none here, so that a create must send it. A telemetry
   * table's service gives its rows the retention of the resource they
   * belong to, as ingest stamps them (TelemetryRowRetention). The row has
   * its createdAt by now.
   */
  protected async getRetentionDateOnCreate(
    _data: TBaseModel,
  ): Promise<Date | null> {
    return null;
  }

  // Whether the row was given its retentionDate here.
  private async setRetentionDateOnCreate(data: TBaseModel): Promise<boolean> {
    if (!data.getTableColumn("retentionDate")) {
      return false;
    }

    const sentRetentionDate: unknown = data.getColumnValue("retentionDate");

    if (sentRetentionDate !== null && sentRetentionDate !== undefined) {
      return false;
    }

    const retentionDate: Date | null =
      await this.getRetentionDateOnCreate(data);

    if (!retentionDate) {
      return false;
    }

    data.setColumnValue("retentionDate", retentionDate);

    return true;
  }

  public useDefaultDatabase(): void {
    this.database = ClickhouseAppInstance;
    this.databaseClient = this.database.getDataSource();
    this.ingestDatabase = ClickhouseIngestInstance;
    this.ingestDatabaseClient = this.ingestDatabase.getDataSource();
    this.migrationDatabase = ClickhouseMigrationInstance;
    this.migrationDatabaseClient = this.migrationDatabase.getDataSource();
  }

  /*
   * Runs a statement whose answer nobody reads - an INSERT ... VALUES, an
   * ALTER ... UPDATE or DELETE, a CREATE, a DROP - and gives its connection
   * back to the pool before it returns.
   *
   * It used to hand back the response stream (client.exec), which no caller
   * read. The HTTP connection stays checked out until its response is read
   * to the end, so each one stayed out until ClickHouse closed the idle
   * keep-alive (30 s on the image's own config) or the client's 58 s idle
   * timer did. A pool has CLICKHOUSE_MAX_OPEN_CONNECTIONS (100) of them: two
   * or three such statements a second - every create, update and delete of
   * an analytics row, such as an incident's or an alert's metrics - held
   * them all, and every read from the pool queued behind them (#6086). On
   * the perf kit's stack, seeding incidents and alerts left 3,317 requests
   * queued for half an hour, among them the telemetry monitor checks, which
   * share the telemetry queue's 100 workers with OTLP ingest and so stopped
   * it too. client.command() reads the answer to its end (and nothing else
   * differs: the same request, settings and query id), so the connection is
   * free when this returns.
   */
  @CaptureSpan()
  public async execute(
    statement: Statement | string,
    options?: ClickhouseExecuteOptions,
  ): Promise<CommandResult> {
    const client: ClickhouseClient = await this.getClientFor(options);
    return await client.command(this.toExecParams(statement, options));
  }

  /*
   * Runs a statement and reads its answer, as text, to the end - which is
   * what gives the connection back. For the few statements whose answer is
   * read (whether a column exists, and its type).
   */
  @CaptureSpan()
  public async executeAndReadText(
    statement: Statement | string,
    options?: ClickhouseExecuteOptions,
  ): Promise<string> {
    const client: ClickhouseClient = await this.getClientFor(options);
    const result: ExecResult<Stream> = (await client.exec(
      this.toExecParams(statement, options),
    )) as ExecResult<Stream>;

    return await StreamUtil.convertStreamToText(result.stream);
  }

  private async getClientFor(
    options?: ClickhouseExecuteOptions,
  ): Promise<ClickhouseClient> {
    if (options?.useMigrationConnection) {
      return await this.getMigrationClient();
    }

    /*
     * execute() / executeAndReadText() run write statements (INSERT, ALTER
     * DELETE/UPDATE, DDL). When ClickhouseAppInstance points at a dedicated
     * read replica (CLICKHOUSE_READ_HOST), route writes to the primary ingest
     * pool instead of the read replica.
     */
    if (
      typeof this.database?.isReadReplicaDatabase === "function" &&
      this.database.isReadReplicaDatabase()
    ) {
      return this.getIngestClient();
    }

    return this.getDatabaseClient();
  }

  private toExecParams(
    statement: Statement | string,
    options?: ClickhouseExecuteOptions,
  ): ExecParams {
    const query: string =
      statement instanceof Statement ? statement.query : statement;
    const queryParams: Record<string, unknown> | undefined =
      statement instanceof Statement ? statement.query_params : undefined;

    return {
      query: query,
      query_params: queryParams || (undefined as any), // undefined is not specified in the type for query_params, but its ok to pass undefined.
      ...(options?.clickhouseSettings
        ? { clickhouse_settings: options.clickhouseSettings }
        : {}),
      ...(options?.queryId ? { query_id: options.queryId } : {}),
    };
  }

  /*
   * Runs a read and hands back its answer, whose json() only ever returns a
   * whole document (issue #4707, see ClickhouseReadResult). A read stopped at
   * its time limit throws a QueryTimeoutException — the API answers 504 with
   * "This query took longer than 45 seconds and was stopped before it
   * finished. Try a shorter time range or more specific filters." — instead
   * of a SyntaxError on an empty or cut-off body.
   */
  @CaptureSpan()
  public async executeQuery(
    statement: Statement | string,
    options?: ClickhouseExecuteOptions,
  ): Promise<ResultSet<"JSON">> {
    const read: ClickhouseReadRequest = await this.toReadRequest(
      statement,
      options,
    );

    let resultSet: ResultSet<"JSON">;

    try {
      resultSet = await read.client.query({
        query: read.query,
        format: "JSON",
        query_params: read.queryParams || (undefined as any), // undefined is not specified in the type for query_params, but its ok to pass undefined.
        ...(read.clickhouseSettings
          ? { clickhouse_settings: read.clickhouseSettings }
          : {}),
        ...(options?.queryId ? { query_id: options.queryId } : {}),
      });
    } catch (error) {
      throw ClickhouseReadResult.toReadError(error, {
        timeLimitInSeconds: read.timeLimitInSeconds,
        readLimits: read.readLimits,
      });
    }

    return ClickhouseReadResult.guard(resultSet, {
      timeLimitInSeconds: read.timeLimitInSeconds,
      readLimits: read.readLimits,
    });
  }

  /*
   * Runs a read and hands each row of its answer to onRow as it arrives,
   * keyed by column as a FORMAT JSON row is (issue #10316): the answer is
   * never held as text or as one document, and the event loop is handed
   * back between rows once the budget is spent (ClickhouseReadResult
   * .readRows). Sent as executeQuery sends a read - the same settings,
   * time limit and query id - and failed the same way: a stop at the time
   * limit is a QueryTimeoutException, an answer that ended early is never
   * passed off as whole. Resolves once every row has been handed on.
   */
  @CaptureSpan()
  public async readRowsAsTheyArrive(data: {
    statement: Statement | string;
    onRow: (row: JSONObject) => void;
    budget?: EventLoopBudget | undefined;
    options?: ClickhouseExecuteOptions | undefined;
  }): Promise<ClickhouseRowsRead> {
    const read: ClickhouseReadRequest = await this.toReadRequest(
      data.statement,
      data.options,
    );

    let result: ExecResult<Stream>;

    try {
      result = (await read.client.exec({
        query: ClickhouseReadResult.withRowsFormat(read.query),
        query_params: read.queryParams || (undefined as any), // undefined is not specified in the type for query_params, but its ok to pass undefined.
        /*
         * Let ClickhouseReadResult.readRows decompress gzip itself (#11983):
         * @clickhouse/client's stream.pipeline(response, gunzip) destroys
         * gunzip as soon as ClickHouse drops the connection after writing a
         * trailing __exception__ block, losing the error inside gunzip's
         * buffered bytes. Response compression stays on over the wire.
         */
        decompress_response_stream: false,
        ...(read.clickhouseSettings
          ? { clickhouse_settings: read.clickhouseSettings }
          : {}),
        ...(data.options?.queryId ? { query_id: data.options.queryId } : {}),
      })) as ExecResult<Stream>;
    } catch (error) {
      throw ClickhouseReadResult.toReadError(error, {
        timeLimitInSeconds: read.timeLimitInSeconds,
        readLimits: read.readLimits,
      });
    }

    const exceptionTag: string | undefined = ClickhouseReadResult.readHeader(
      result.response_headers,
      "x-clickhouse-exception-tag",
    );
    const contentEncoding: string | undefined = ClickhouseReadResult.readHeader(
      result.response_headers,
      "content-encoding",
    );

    return await ClickhouseReadResult.readRows(
      result.stream as unknown as AsyncIterable<unknown>,
      data.onRow,
      {
        timeLimitInSeconds: read.timeLimitInSeconds,
        readLimits: read.readLimits,
        exceptionTag: exceptionTag,
        contentEncoding: contentEncoding,
        budget: data.budget,
      },
    );
  }

  /*
   * How a read is sent, the same for every format: its client, its text and
   * parameters, its time limit and the settings that go with it
   * (getReadSettings).
   */
  private async toReadRequest(
    statement: Statement | string,
    options?: ClickhouseExecuteOptions,
  ): Promise<ClickhouseReadRequest> {
    const client: ClickhouseClient = options?.useMigrationConnection
      ? await this.getMigrationClient()
      : this.getDatabaseClient();

    const query: string =
      statement instanceof Statement ? statement.query : statement;
    const queryParams: Record<string, unknown> | undefined =
      statement instanceof Statement ? statement.query_params : undefined;

    const timeLimitInSeconds: number | undefined =
      ClickhouseReadResult.getTimeLimitInSeconds(
        query,
        options?.clickhouseSettings,
      );

    const clickhouseSettings: ClickHouseSettings | undefined =
      AnalyticsDatabaseService.getReadSettings({
        clickhouseSettings: options?.clickhouseSettings,
        hasTimeLimit: timeLimitInSeconds !== undefined,
        useMigrationConnection: Boolean(options?.useMigrationConnection),
      });

    return {
      client: client,
      query: query,
      queryParams: queryParams,
      timeLimitInSeconds: timeLimitInSeconds,
      readLimits: ClickhouseReadResult.getReadLimits(query, clickhouseSettings),
      clickhouseSettings: clickhouseSettings,
    };
  }

  /*
   * The per-call settings a read is sent with. A read with a time limit also
   * asks ClickHouse to hold its answer until the query is done
   * (http_wait_end_of_query): a read stopped part-way through then answers
   * with the error itself (408, TIMEOUT_EXCEEDED) instead of a 200 whose
   * rows end in a dropped connection, which the client can only report as
   * "aborted". It costs nothing a reader would notice — json() waits for the
   * whole body anyway — and ClickHouse keeps an answer over 1 MiB on disk
   * until it is sent. A read with no time limit streams as before, so a long
   * one keeps the client's 58 s idle timer fed, and a migration's statements
   * are left exactly as their caller sends them.
   */
  public static getReadSettings(data: {
    clickhouseSettings?: ClickHouseSettings | undefined;
    hasTimeLimit: boolean;
    useMigrationConnection: boolean;
  }): ClickHouseSettings | undefined {
    if (data.useMigrationConnection) {
      return data.clickhouseSettings;
    }

    const globalGuardrails: Record<string, string> | undefined =
      getGlobalReadGuardrailSettings();

    if (!data.hasTimeLimit && !globalGuardrails) {
      return data.clickhouseSettings;
    }

    return {
      ...(globalGuardrails || {}),
      ...(data.hasTimeLimit ? { http_wait_end_of_query: 1 } : {}),
      ...(data.clickhouseSettings || {}),
    };
  }

  private getDatabaseClient(): ClickhouseClient {
    /*
     * Refresh the ClickHouse client lazily so services created before the
     * ClickHouse connection was established pick up the live client.
     */
    if (!this.database) {
      this.useDefaultDatabase();
    }

    if (!this.databaseClient && this.database) {
      this.databaseClient = this.database.getDataSource();
    }

    if (!this.databaseClient) {
      throw new ServiceUnavailableException(
        "The ClickHouse client is not connected yet. Try again in a few seconds.",
        CLICKHOUSE_RECONNECT_INTERVAL_SECONDS,
      );
    }

    return this.databaseClient;
  }

  private getIngestClient(): ClickhouseClient {
    if (!this.ingestDatabase) {
      this.useDefaultDatabase();
    }

    if (!this.ingestDatabaseClient && this.ingestDatabase) {
      this.ingestDatabaseClient = this.ingestDatabase.getDataSource();
    }

    if (!this.ingestDatabaseClient) {
      throw new ServiceUnavailableException(
        "The ClickHouse ingest client is not connected yet. Try again in a few seconds.",
        CLICKHOUSE_RECONNECT_INTERVAL_SECONDS,
      );
    }

    return this.ingestDatabaseClient;
  }

  private async getMigrationClient(): Promise<ClickhouseClient> {
    if (!this.migrationDatabase) {
      this.useDefaultDatabase();
    }

    if (!this.migrationDatabaseClient && this.migrationDatabase) {
      this.migrationDatabaseClient = this.migrationDatabase.getDataSource();
    }

    /*
     * Defense-in-depth for runtime processes where ClickhouseAppInstance or
     * ClickhouseIngestInstance is already connected (e.g. non-standard boot
     * entrypoints or non-fatal boot recovery) but ClickhouseMigrationInstance
     * was not yet connected: lazily connect the migration pool once (coalesced
     * by ensureConnected()) instead of failing compliance/retention jobs with
     * "ClickHouse migration client is not connected".
     */
    if (
      !this.migrationDatabaseClient &&
      this.migrationDatabase &&
      typeof this.migrationDatabase.ensureConnected === "function" &&
      (this.database?.isConnected?.() || this.ingestDatabase?.isConnected?.())
    ) {
      this.migrationDatabaseClient =
        await this.migrationDatabase.ensureConnected();
    }

    if (!this.migrationDatabaseClient) {
      throw new ServiceUnavailableException(
        "The ClickHouse migration client is not connected yet. Try again in a few seconds.",
        CLICKHOUSE_RECONNECT_INTERVAL_SECONDS,
      );
    }

    return this.migrationDatabaseClient;
  }

  protected async onUpdateSuccess(
    onUpdate: OnUpdate<TBaseModel>,
    _updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve(onUpdate);
  }

  protected async onUpdateError(error: Exception): Promise<Exception> {
    // A place holder method used for overriding.
    return Promise.resolve(error);
  }

  protected async onDeleteSuccess(
    onDelete: OnDelete<TBaseModel>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve(onDelete);
  }

  protected async onDeleteError(error: Exception): Promise<Exception> {
    // A place holder method used for overriding.
    return Promise.resolve(error);
  }

  protected async onFindSuccess(
    onFind: OnFind<TBaseModel>,
    items: Array<TBaseModel>,
  ): Promise<OnFind<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve({ ...onFind, carryForward: items });
  }

  protected async onFindError(error: Exception): Promise<Exception> {
    // A place holder method used for overriding.
    return Promise.resolve(error);
  }

  protected async onCountSuccess(
    count: PositiveNumber,
  ): Promise<PositiveNumber> {
    // A place holder method used for overriding.
    return Promise.resolve(count);
  }

  protected async onCountError(error: Exception): Promise<Exception> {
    // A place holder method used for overriding.
    return Promise.resolve(error);
  }

  protected async onCreateSuccess(
    _onCreate: OnCreate<TBaseModel>,
    createdItem: TBaseModel,
  ): Promise<TBaseModel> {
    // A place holder method used for overriding.
    return Promise.resolve(createdItem);
  }

  protected async onBeforeCreate(
    createBy: CreateBy<TBaseModel>,
  ): Promise<OnCreate<TBaseModel>> {
    // A place holder method used for overriding.
    return Promise.resolve({
      createBy: createBy as CreateBy<TBaseModel>,
      carryForward: undefined,
    });
  }

  private async _onBeforeCreate(
    createBy: CreateBy<TBaseModel>,
  ): Promise<OnCreate<TBaseModel>> {
    // Private method that runs before create.
    const projectIdColumn: string | null =
      this.model.getTenantColumn()?.key || null;

    if (projectIdColumn && createBy.props.tenantId) {
      (createBy.data as any)[projectIdColumn] = createBy.props.tenantId;
    }

    return await this.onBeforeCreate(createBy);
  }

  @CaptureSpan()
  public async createMany(
    createBy: CreateManyBy<TBaseModel>,
  ): Promise<Array<TBaseModel>> {
    // Refused before any hook runs; see assertCredentialCanWrite.
    DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite(createBy.props);

    // So is a record of a product switched off on the server (#7479).
    await ProductWriteRefusal.refuseWhileProductIsOff({
      tableName: this.model.tableName,
      props: createBy.props,
    });

    /*
     * The project's plan, read once when the props act in it without one and
     * a plan decides the create of any row of the batch (CallerPlan).
     */
    if (CallerPlan.isPlanMissing(createBy.props)) {
      if (
        createBy.items.some((item: TBaseModel): boolean => {
          return PlanGates.isAnalyticsPlanAtStake(
            this.model,
            DatabaseRequestType.Create,
            item,
          );
        })
      ) {
        createBy = {
          ...createBy,
          props: await CallerPlan.withPlan(createBy.props),
        };
      }
    }

    // add tenantId if present.
    const tenantColumnName: string | null =
      this.model.getTenantColumn()?.key || null;

    const items: Array<TBaseModel> = [];
    const carryForwards: Array<any> = [];

    for (const item of createBy.items) {
      let data: TBaseModel = item;

      const onCreate: OnCreate<TBaseModel> = createBy.props.ignoreHooks
        ? {
            createBy: {
              data: data,
              props: createBy.props,
            },
            carryForward: [],
          }
        : await this._onBeforeCreate({
            data: data,
            props: createBy.props,
          });

      data = onCreate.createBy.data;

      const carryForward: any = onCreate.carryForward;

      carryForwards.push(carryForward);

      if (tenantColumnName && createBy.props.tenantId) {
        data.setColumnValue(tenantColumnName, createBy.props.tenantId);
      }

      data = this.sanitizeCreate(data);
      data = this.generateDefaultValues(data);

      /*
       * retentionDate is the server's to write. A row created without one -
       * every create through the REST API, which may not write the column -
       * gets the one its table's retention gives (getRetentionDateOnCreate),
       * which the column check below lets through. One a caller sent is
       * still refused there.
       */
      const columnsSetByServer: Array<string> =
        (await this.setRetentionDateOnCreate(data)) ? ["retentionDate"] : [];

      data = this.checkRequiredFields(data);

      if (!this.isValid(data)) {
        throw new BadDataException("Data is not valid");
      }

      // check total items by

      /*
       * What the hooks and the defaults wrote is held to the plan too: read
       * now if nothing the caller sent needed it (CallerPlan) - never refused
       * as a plan nobody could confirm.
       */
      if (
        CallerPlan.isPlanMissing(createBy.props) &&
        PlanGates.isAnalyticsPlanAtStake(
          this.model,
          DatabaseRequestType.Create,
          data,
        )
      ) {
        createBy = {
          ...createBy,
          props: await CallerPlan.withPlan(createBy.props),
        };
      }

      ModelPermission.checkCreatePermissions(
        this.modelType,
        data,
        createBy.props,
        columnsSetByServer,
      );

      items.push(data);
    }

    /*
     * Every row is of a resource the caller may both create and read rows
     * of (ModelPermission.checkCreateScope), worked out once for the batch.
     */
    await ModelPermission.checkCreateScope(
      this.modelType,
      items,
      createBy.props,
    );

    try {
      /*
       * Acknowledged once ClickHouse has stored the rows, so a create that
       * resolves is stored and one ClickHouse refuses fails here (#11819).
       */
      const insertStatement: string = this.statementGenerator.toCreateStatement(
        {
          item: items,
          waitsForAsyncInsert: shouldWaitForAsyncInsert(),
        },
      );

      await this.execute(insertStatement);

      // Stored: the security pipeline's crons line their projects up (#12148).
      const tenantColumn: string | undefined =
        this.getModel().getTenantColumn()?.key;

      if (tenantColumn && SecurityDataArrivals.isStamped(this.model.tableName)) {
        SecurityDataArrivals.recordProjects(
          this.model.tableName,
          items.map((item: TBaseModel): string | undefined => {
            return item?.getColumnValue<ObjectID>(tenantColumn)?.toString();
          }),
        );
      }

      logger.debug(`${this.model.tableName} Create Statement executed`, {
        tableName: this.model.tableName,
      } as LogAttributes);
      logger.debug(insertStatement, {
        tableName: this.model.tableName,
      } as LogAttributes);

      if (!createBy.props.ignoreHooks) {
        for (let i: number = 0; i < items.length; i++) {
          if (!items[i]) {
            continue;
          }

          items[i] = await this.onCreateSuccess(
            {
              createBy: {
                data: items[i]!,
                props: createBy.props,
              },
              carryForward: carryForwards[i],
            },
            items[i]!,
          );
        }
      }

      // hit workflow.;
      if (this.getModel().enableWorkflowOn?.create) {
        let tenantId: ObjectID | undefined = createBy.props.tenantId;

        for (const item of items) {
          if (!tenantId && this.getModel().getTenantColumn()) {
            tenantId = item.getColumnValue<ObjectID>(
              this.getModel().getTenantColumn()!.key,
            );
          }

          if (tenantId) {
            await this.onTrigger(item.id!, tenantId, "on-create");
          }
        }
      }

      // emit realtime events to the client.
      if (
        this.getModel().enableRealtimeEventsOn?.create &&
        this.model.getTenantColumn()
      ) {
        if (Realtime.isInitialized()) {
          const promises: Array<Promise<void>> = [];

          for (const item of items) {
            const tenantId: ObjectID | null = item.getTenantColumnValue();

            if (!tenantId) {
              continue;
            }

            /*
             * Who may hear about the row: see getRealtimeReadAccess, which
             * answers from the resource the row belongs to, sent with it.
             */
            promises.push(
              Realtime.emitModelEvent({
                modelId: item.id!,
                tenantId: tenantId,
                eventType: ModelEventType.Create,
                modelType: this.modelType,
                access: this.getRealtimeReadAccess(),
                ownerId: this.getRealtimeOwnerId(item),
              }),
            );
          }

          await Promise.allSettled(promises);
        } else {
          logger.warn(
            `Realtime is not initialized. Skipping emitModelEvent for ${
              this.getModel().tableName
            }`,
            { tableName: this.getModel().tableName } as LogAttributes,
          );
        }
      }

      return createBy.items;
    } catch (error) {
      await this.onCreateError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  @CaptureSpan()
  public async create(createBy: CreateBy<TBaseModel>): Promise<TBaseModel> {
    const items: Array<TBaseModel> = await this.createMany({
      props: createBy.props,
      items: [createBy.data],
    });

    const item: TBaseModel | undefined = items[0];

    if (!item) {
      throw new BadDataException("Item not created");
    }

    return item;
  }

  private sanitizeCreate<TBaseModel extends AnalyticsBaseModel>(
    data: TBaseModel,
  ): TBaseModel {
    if (!data.id) {
      data.id = ObjectID.generateTimeOrdered();
    }

    data.createdAt = OneUptimeDate.getCurrentDate();

    return data;
  }

  /*
   * Rethrow hook for the catch blocks below. MUST stay synchronous and
   * `never`-returning: the call sites use `throw this.getException(error)`,
   * so if this were `async` it would return a Promise that `throw` then
   * throws verbatim (never awaited) — the real exception is lost, callers up
   * the stack catch a bare Promise (surfacing as "[object Promise]"), and the
   * un-awaited rejection becomes an unhandled rejection. Throwing directly
   * propagates the original exception on the synchronous throw path.
   */
  protected getException(error: Exception): never {
    throw error;
  }

  protected async onCreateError(error: Exception): Promise<Exception> {
    // A place holder method used for overriding.
    return Promise.resolve(error);
  }

  protected isValid(data: TBaseModel): boolean {
    if (!data) {
      throw new BadDataException("Data cannot be null");
    }

    return true;
  }

  @CaptureSpan()
  public async onTrigger(
    id: ObjectID,
    projectId: ObjectID,
    triggerType: DatabaseTriggerType,
  ): Promise<void> {
    if (this.getModel().enableWorkflowOn) {
      /*
       * No route takes an analytics record's trigger yet, so nothing here
       * presents the cluster key: a route that takes it is one of the
       * cluster-key routes, and its caller presents the key to it alone.
       */
      API.post({
        url: new URL(
          Protocol.HTTP,
          WorkflowHostname,
          new Route(
            `/${WorkflowRoute.toString()}/analytics-model/${projectId.toString()}/${Text.pascalCaseToDashes(
              this.getModel().tableName!,
            )}/${triggerType}`,
          ),
        ),
        data: {
          _id: id.toString(),
        },
      }).catch((error: Error) => {
        logger.error(error, {
          projectId: projectId?.toString(),
          tableName: this.getModel().tableName,
        } as LogAttributes);
      });
    }
  }

  protected checkRequiredFields(data: TBaseModel): TBaseModel {
    // Check required fields.

    for (const columns of data.getRequiredColumns()) {
      const requiredField: string = columns.key;
      const value: unknown = (data as any)[requiredField];

      /*
       * A present value satisfies the requirement — including `false`, `0` and
       * `""`, which are all valid column values. Only a genuinely absent value
       * (null/undefined) triggers a default-fill or a validation error.
       *
       * This deliberately treats booleans like every other type. The previous
       * implementation special-cased booleans with `!val && val !== false`,
       * which can never be true for a real boolean, so it threw for EVERY
       * required boolean (both true and false) — making any required Boolean
       * column impossible to insert via createMany.
       */
      if (value !== null && value !== undefined) {
        continue;
      }

      if (data.isDefaultValueColumn(requiredField)) {
        // add default value.
        data.setColumnValue(
          requiredField,
          data.getDefaultValueForColumn(requiredField),
        );
      } else {
        throw new BadDataException(`${requiredField} is required`);
      }
    }

    return data;
  }

  public getModel(): TBaseModel {
    return this.model;
  }

  private realtimeReadAccess: RealtimeReadAccess | null = null;

  /*
   * The resource a row belongs to (@OwnedThrough), sent with its live
   * update for getRealtimeReadAccess to answer by. Undefined for a row that
   * names none, or a model with no owning resource.
   */
  public getRealtimeOwnerId(item: TBaseModel): string | undefined {
    const ownedThrough: OwnedThroughMetadata | undefined =
      this.getOwnedThrough();

    if (!ownedThrough) {
      return undefined;
    }

    const resourceId: unknown = item.getColumnValue(ownedThrough.fkColumn);

    return resourceId ? String(resourceId) : undefined;
  }

  /*
   * Who may hear about rows of this table (Realtime): whoever their read
   * lets read them. A telemetry row cannot be looked up by id cheaply, so
   * the read is asked the way a telemetry read applies it: the read check
   * itself (ModelPermission.checkReadPermission - the table, a block with
   * no labels, the plan), then the caller's read scope (getReadScope -
   * their label and Owned grants, less what a block with labels takes
   * away), against the resource each row belongs to (@OwnedThrough, sent
   * with the row's event: getRealtimeOwnerId). Both are worked out once
   * per reader and kept with them (RealtimeReader.remember), so the answer
   * needs no read of its own. One access per service, so the events of
   * every insert into the table merge into one delivery.
   *
   * A service that narrows its reads further on its own (onBeforeFind, or a
   * findBy of its own) is not modelled here, so nobody hears about its rows
   * rather than everybody - unless its find hook is one that narrows no
   * one's read (getFindHookThatNarrowsNoRead).
   */
  public getRealtimeReadAccess(): RealtimeReadAccess {
    if (this.realtimeReadAccess) {
      return this.realtimeReadAccess;
    }

    const model: TBaseModel = this.getModel();
    const narrowsReadsOnItsOwn: boolean =
      !this.readsThroughThePermissionCheck();

    const getScope: (
      reader: RealtimeReader,
    ) => Promise<TelemetryReadScope | null> = (
      reader: RealtimeReader,
    ): Promise<TelemetryReadScope | null> => {
      return reader.remember(
        `analytics-read-scope:${model.tableName}`,
        (): Promise<TelemetryReadScope | null> => {
          return this.getRealtimeReadScope(reader.props);
        },
      );
    };

    this.realtimeReadAccess = {
      answersWithoutReading: true,
      readsEveryRecord: async (reader: RealtimeReader): Promise<boolean> => {
        if (narrowsReadsOnItsOwn) {
          return false;
        }

        const scope: TelemetryReadScope | null = await getScope(reader);

        return Boolean(scope && TelemetryReadScopeUtil.isProjectWide(scope));
      },
      getReadableIds: async (
        reader: RealtimeReader,
        modelIds: Array<ObjectID>,
        ownerIds?: ReadonlyMap<string, string> | undefined,
      ): Promise<Array<string>> => {
        if (narrowsReadsOnItsOwn) {
          return [];
        }

        const scope: TelemetryReadScope | null = await getScope(reader);

        if (!scope) {
          return [];
        }

        return modelIds
          .map((modelId: ObjectID): string => {
            return normalizeRealtimeId(modelId);
          })
          .filter((modelId: string): boolean => {
            /*
             * A row of a model with no owning resource is read with the
             * table, and one whose resource is empty (or not sent) matches
             * only a scope that reaches every resource - as the read's own
             * condition on the resource column does.
             */
            return TelemetryReadScopeUtil.isReadable(
              scope,
              ownerIds?.get(modelId) || "",
            );
          });
      },
    };

    return this.realtimeReadAccess;
  }

  private getOwnedThrough(): OwnedThroughMetadata | undefined {
    return (
      this.getModel() as unknown as { ownedThrough?: OwnedThroughMetadata }
    ).ownedThrough;
  }

  /*
   * The reader's telemetry read scope for this model, or null when their
   * read of it is refused.
   */
  private async getRealtimeReadScope(
    props: DatabaseCommonInteractionProps,
  ): Promise<TelemetryReadScope | null> {
    try {
      await ModelPermission.checkReadPermission(
        this.modelType,
        {} as Query<TBaseModel>,
        null,
        props,
      );

      return await ModelPermission.getReadScope(this.modelType, props);
    } catch (err) {
      logger.debug(err, {
        projectId: props.tenantId?.toString(),
      } as LogAttributes);
      return null;
    }
  }

  /*
   * This service's find hook (onBeforeFind), when it narrows no one's read
   * of a row: it keeps rows out of what a read lists, but leaves a read of
   * rows by their _id as it was, so whoever may read a row - the read check
   * and the read scope, which every read is held to after the hook - still
   * reads it by asking. ExceptionInstanceService's keeps a crash's second
   * report out of every list and count, and finds it by its _id or by the
   * report it repeats (#9923). Such a hook changes what a list shows, not
   * who may read a row, so the table's live updates are still decided by
   * the read check and the read scope (getRealtimeReadAccess).
   *
   * Named as the hook itself, so a service that overrides it again narrows
   * its reads on its own once more. Null for a service that keeps the base
   * hook or narrows its reads in it. RealtimeEmitGuard holds every service
   * whose model sends live updates to what its hook does.
   */
  public getFindHookThatNarrowsNoRead():
    | ((findBy: FindBy<TBaseModel>) => Promise<OnFind<TBaseModel>>)
    | null {
    return null;
  }

  /*
   * Whether this service's reads are narrowed by the permission check
   * alone: it adds nothing in onBeforeFind but a hook that narrows no one's
   * read (getFindHookThatNarrowsNoRead), and replaces no read.
   */
  private readsThroughThePermissionCheck(): boolean {
    const service: Record<string, unknown> = this as unknown as Record<
      string,
      unknown
    >;
    const base: Record<string, unknown> =
      AnalyticsDatabaseService.prototype as unknown as Record<string, unknown>;
    const findHookNarrowingNoRead: unknown =
      this.getFindHookThatNarrowsNoRead();

    return [
      "findBy",
      "findOneBy",
      "findOneById",
      "onBeforeFind",
      "onFindSuccess",
    ].every((method: string): boolean => {
      return (
        service[method] === base[method] ||
        (method === "onBeforeFind" &&
          findHookNarrowingNoRead !== null &&
          service[method] === findHookNarrowingNoRead)
      );
    });
  }
}
