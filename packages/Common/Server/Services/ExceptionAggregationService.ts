import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import HashedAddressSearch, {
  HashedAddressTokens,
} from "../Utils/Telemetry/HashedAddressSearch";
import TelemetryHistogramBuckets from "../Utils/Telemetry/TelemetryHistogramBuckets";
import Timezone from "../../Types/Timezone";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "./ExceptionInstanceService";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import BadDataException from "../../Types/Exception/BadDataException";
import Includes from "../../Types/BaseDatabase/Includes";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import {
  primaryEntityTypeIs,
  primaryEntityTypeIsAnyOf,
  primaryEntityTypeIsService,
} from "../Utils/Telemetry/PrimaryEntityTypeCondition";
import { SERVICE_FACET_KEYS } from "../../Types/Telemetry/ResourceEntityFacet";
import TelemetryReadScopeUtil from "../Utils/Telemetry/TelemetryReadScope";
import { DbJSONResponse, Results } from "./AnalyticsDatabaseService";
import ServiceType from "../../Types/Telemetry/ServiceType";
import { getResourceFacetServiceTypeMap } from "../../Types/Telemetry/ResourceFacetCatalog";
import { STORED_APP_INSTALL_SQL } from "../../Types/Rum/MobileAppTelemetry";

/*
 * The install an occurrence names (#9716, #9924): its app.installation.id,
 * else its device.id, which ingest copies onto it from its span's or log's
 * resource. Constant keys, written inline.
 */
const INSTALL_EXPRESSION: string = STORED_APP_INSTALL_SQL;

export interface HistogramBucket {
  time: string;
  series: string;
  count: number;
}

export interface ExceptionFilters {
  serviceIds?: Array<ObjectID> | undefined;
  // Resources whose rows are left out whatever else matches.
  excludedServiceIds?: Array<ObjectID> | undefined;
  exceptionTypes?: Array<string> | undefined;
  environments?: Array<string> | undefined;
  /*
   * What the reader left out (an explorer's "Exception Type is not
   * TypeError"): rows holding one of these are dropped, whatever else
   * matches.
   */
  excludedExceptionTypes?: Array<string> | undefined;
  excludedEnvironments?: Array<string> | undefined;
  fingerprints?: Array<string> | undefined;
  traceIds?: Array<string> | undefined;
  escaped?: boolean | undefined;
  messageSearchText?: string | undefined;
  /*
   * The project's IP Address Hash tokens, when the request's free text
   * names an address and the project hashes addresses out of its logs or
   * spans: the message search then matches an address's token too
   * (HashedAddressSearch, #10418). Set by the server, never sent.
   */
  hashedAddresses?: HashedAddressTokens | undefined;
}

export interface HistogramRequest extends ExceptionFilters {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  bucketSizeInMinutes: number;
  /*
   * The reader's zone (a name the Timezone list holds): a bar of a day
   * starts at its midnight, not UTC's (TelemetryHistogramBuckets, #7923).
   * Every shorter bar, and a day bar without it, is counted from the epoch.
   */
  timezone?: Timezone | undefined;
}

/*
 * How many sessions the matching exceptions happened in, over a window: a
 * mobile app's sessions a crash ended, for its crash-free share (#9588).
 */
export interface SessionCountRequest extends ExceptionFilters {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  /*
   * Count the installs too (#9716): the distinct `app.installation.id` an
   * occurrence's span or log named, which ingest keeps on the occurrence.
   */
  countInstalls?: boolean | undefined;
}

export interface SessionCountResult {
  // The distinct session ids; an occurrence with none ('') is no session.
  sessions: number;
  // Every matching occurrence, with a session or not.
  occurrences: number;
  // The distinct installs, when asked for; an occurrence with none is no install.
  installs?: number | undefined;
  /*
   * The occurrences that name their install, when asked for: fewer than
   * every occurrence means some installs could not be told.
   */
  occurrencesWithInstall?: number | undefined;
}

export interface FacetValue {
  value: string;
  count: number;
  displayName?: string | undefined;
}

export interface FacetRequest extends ExceptionFilters {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  facetKey: string;
  limit?: number | undefined;
}

// Resource facets counted by one read (getResourceFacetValues).
export interface ResourceFacetsRequest extends ExceptionFilters {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  // The Services facet (primaryEntityId, or serviceId), and catalog keys.
  facetKeys: Array<string>;
  // The most ids each facet answers, the busiest first.
  limit?: number | undefined;
}

/*
 * The owner type a Service's rows are counted under by the shared read: its
 * rows are typed OpenTelemetry or '', and the read groups both as ''.
 */
const SERVICES_OWNER_TYPE: string = "";

export class ExceptionAggregationService {
  private static readonly DEFAULT_FACET_LIMIT: number = 500;
  private static readonly TABLE_NAME: string =
    AnalyticsTableName.ExceptionInstance;
  private static readonly TOP_LEVEL_COLUMNS: Set<string> = new Set([
    "primaryEntityId",
    "exceptionType",
    "environment",
    "fingerprint",
    "traceId",
    "spanId",
    "escaped",
    "release",
  ]);
  /*
   * Virtual facet keys — same scheme as TraceAggregationService /
   * LogAggregationService. The `primaryEntityId` slot is reused for every
   * non-Service resource id (host / docker host / k8s cluster / ... — one
   * entry per ResourceFacetCatalog type), disambiguated by the
   * `primaryEntityType` discriminator column on each ExceptionInstance row.
   */
  private static readonly RESOURCE_FACET_KEYS: Map<string, ServiceType> =
    getResourceFacetServiceTypeMap();
  private static readonly ATTRIBUTE_KEY_PATTERN: RegExp = /^[a-zA-Z0-9._:/-]+$/;
  private static readonly MAX_FACET_KEY_LENGTH: number = 256;

  @CaptureSpan()
  public static async getHistogram(
    request: HistogramRequest,
  ): Promise<Array<HistogramBucket>> {
    const statement: Statement =
      ExceptionAggregationService.buildHistogramStatement(request);

    const dbResult: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    return rows.map((row: JSONObject): HistogramBucket => {
      return {
        time: String(row["bucket"] || ""),
        series: ExceptionAggregationService.mapEscapedToSeries(row["escaped"]),
        count: Number(row["cnt"] || 0),
      };
    });
  }

  /*
   * The sessions the matching exceptions happened in, and how many
   * occurrences matched (SessionCountResult): one row, through the same
   * filters as the histogram, so "unhandled, ANRs left out" counts the
   * sessions a crash ended.
   */
  @CaptureSpan()
  public static async getSessionCount(
    request: SessionCountRequest,
  ): Promise<SessionCountResult> {
    const statement: Statement =
      ExceptionAggregationService.buildSessionCountStatement(request);

    const dbResult: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject = (response.data || [])[0] || {};

    return {
      sessions: Number(row["sessions"] || 0),
      occurrences: Number(row["cnt"] || 0),
      ...(request.countInstalls
        ? {
            installs: Number(row["installs"] || 0),
            occurrencesWithInstall: Number(row["withInstall"] || 0),
          }
        : {}),
    };
  }

  /*
   * `uniqIf`, as TraceAggregationService counts a scope's sessions and
   * installs, so the two counts a crash-free share divides are made the
   * same way.
   */
  public static buildSessionCountStatement(
    request: SessionCountRequest,
  ): Statement {
    const statement: Statement = new Statement();

    statement.append(
      "SELECT uniqIf(sessionId, sessionId != '') AS sessions, count() AS cnt",
    );

    if (request.countInstalls) {
      statement.append(
        `, uniqIf(${INSTALL_EXPRESSION}, ${INSTALL_EXPRESSION} != '') AS installs, countIf(${INSTALL_EXPRESSION} != '') AS withInstall`,
      );
    }

    statement.append(SQL`
      FROM ${ExceptionAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}
    `);

    statement.append(" AND retentionDate >= now()");

    ExceptionAggregationService.appendCommonFilters(statement, request);

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  @CaptureSpan()
  public static async getFacetValues(
    request: FacetRequest,
  ): Promise<Array<FacetValue>> {
    const statement: Statement =
      ExceptionAggregationService.buildFacetStatement(request);

    const dbResult: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    return rows
      .map((row: JSONObject): FacetValue => {
        return {
          value: String(row["val"] || ""),
          count: Number(row["cnt"] || 0),
        };
      })
      .filter((facet: FacetValue): boolean => {
        return facet.value.length > 0;
      });
  }

  /*
   * Resource facets - Services and every resource type asked for - counted
   * by ONE read of the window (#12274), facet key -> its values. Each facet
   * answers what its own read answers (getFacetValues): the ids of its rows,
   * at most `limit` of them, the busiest first. A read per type read the
   * window again for each: the table is sorted by time, so every type with
   * exceptions all day lies in nearly every granule. On a day of 1.45M
   * exceptions, Services and three types read 5.8M rows that way; this
   * read reads 1.45M once.
   */
  @CaptureSpan()
  public static async getResourceFacetValues(
    request: ResourceFacetsRequest,
  ): Promise<Record<string, Array<FacetValue>>> {
    const ownerTypes: Map<string, string> =
      ExceptionAggregationService.getResourceFacetOwnerTypes(request.facetKeys);

    if (ownerTypes.size === 0) {
      return {};
    }

    const statement: Statement =
      ExceptionAggregationService.buildResourceFacetsStatement(
        request,
        Array.from(new Set(ownerTypes.values())),
      );

    const dbResult: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    // The busiest first: the read's order, kept within each type.
    const valuesByOwnerType: Map<string, Array<FacetValue>> = new Map();

    for (const row of rows) {
      const value: string = String(row["val"] || "");

      if (value.length === 0) {
        continue;
      }

      const ownerType: string = String(row["ownerType"] ?? "");
      const values: Array<FacetValue> = valuesByOwnerType.get(ownerType) || [];

      values.push({ value, count: Number(row["cnt"] || 0) });
      valuesByOwnerType.set(ownerType, values);
    }

    return Object.fromEntries(
      Array.from(ownerTypes.entries()).map(
        ([facetKey, ownerType]: [string, string]): [
          string,
          Array<FacetValue>,
        ] => {
          return [facetKey, valuesByOwnerType.get(ownerType) || []];
        },
      ),
    );
  }

  /*
   * Each resource facet key, in request order, with the owner type its ids
   * are counted under: SERVICES_OWNER_TYPE for the Services facet, the
   * catalog's ServiceType for the others. Any other key is no resource facet.
   */
  private static getResourceFacetOwnerTypes(
    facetKeys: Array<string>,
  ): Map<string, string> {
    const ownerTypes: Map<string, string> = new Map<string, string>();

    for (const facetKey of facetKeys) {
      if (SERVICE_FACET_KEYS.includes(facetKey)) {
        ownerTypes.set(facetKey, SERVICES_OWNER_TYPE);
        continue;
      }

      const serviceType: ServiceType | undefined =
        ExceptionAggregationService.RESOURCE_FACET_KEYS.get(facetKey);

      if (!serviceType) {
        throw new BadDataException(
          `The Exceptions explorer has no resource facet named ${facetKey}. Ask for Services or one of the resource types it lists.`,
        );
      }

      ownerTypes.set(facetKey, serviceType);
    }

    return ownerTypes;
  }

  /*
   * The rows of the owner types asked for, by type and id. A Service's rows
   * are typed OpenTelemetry or '', grouped as one. LIMIT BY keeps the
   * busiest `limit` ids of each type, as each type's own read did.
   */
  private static buildResourceFacetsStatement(
    request: ResourceFacetsRequest,
    ownerTypes: Array<string>,
  ): Statement {
    const limit: number =
      request.limit ?? ExceptionAggregationService.DEFAULT_FACET_LIMIT;

    const statement: Statement = SQL`SELECT if(assumeNotNull(primaryEntityType) = ${{
      type: TableColumnType.Text,
      value: ServiceType.OpenTelemetry,
    }}, '', assumeNotNull(primaryEntityType)) AS ownerType, toString(primaryEntityId) AS val, count() AS cnt FROM ${ExceptionAggregationService.TABLE_NAME} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: request.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: request.startTime,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: request.endTime,
    }}`;

    // Written so idx_service_type skips the granules of no type asked for.
    statement.append(" AND ");
    statement.append(
      primaryEntityTypeIsAnyOf({
        services: ownerTypes.includes(SERVICES_OWNER_TYPE),
        types: ownerTypes.filter((ownerType: string): boolean => {
          return ownerType !== SERVICES_OWNER_TYPE;
        }) as Array<ServiceType>,
      }),
    );

    statement.append(" AND retentionDate >= now()");

    ExceptionAggregationService.appendCommonFilters(statement, request);

    statement.append(
      SQL` GROUP BY ownerType, val ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }} BY ownerType`,
    );

    // As each facet's own read: a stop at the limit throws (timedOutFacets).
    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  private static mapEscapedToSeries(raw: unknown): string {
    // ClickHouse returns booleans as 0/1
    if (raw === true || raw === 1 || raw === "1" || raw === "true") {
      return "unhandled";
    }
    return "handled";
  }

  private static buildHistogramStatement(request: HistogramRequest): Statement {
    // A day from the reader's midnight, when the request names their zone.
    const statement: Statement = SQL`
      SELECT
        `;

    statement.append(
      TelemetryHistogramBuckets.buildBucketStatement({
        timestampExpression: "time",
        bucketSizeInMinutes: request.bucketSizeInMinutes,
        timezone: request.timezone,
      }),
    );

    statement.append(SQL` AS bucket,
        escaped,
        count() AS cnt
      FROM ${ExceptionAggregationService.TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND time >= ${{
          type: TableColumnType.Date,
          value: request.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.Date,
          value: request.endTime,
        }}
    `);

    /*
     * Read-side retention filter: rows past their per-service retention
     * stay on disk until the midnight after it (RetentionTtl).
     */
    statement.append(" AND retentionDate >= now()");

    ExceptionAggregationService.appendCommonFilters(statement, request);

    statement.append(" GROUP BY bucket, escaped ORDER BY bucket ASC");

    /*
     * Defense in depth: cap histogram runtime below nginx's 60s
     * proxy_read_timeout, and say so when it is reached (see
     * INTERACTIVE_READ_TIME_LIMIT) rather than draw a chart that looks
     * complete.
     */
    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  private static buildFacetStatement(request: FacetRequest): Statement {
    // Pre-rename alias from stale clients; the V3 column is primaryEntityId.
    if (request.facetKey === "serviceId") {
      request.facetKey = "primaryEntityId";
    }

    const limit: number =
      request.limit ?? ExceptionAggregationService.DEFAULT_FACET_LIMIT;

    ExceptionAggregationService.validateFacetKey(request.facetKey);

    const resourceServiceType: ServiceType | undefined =
      ExceptionAggregationService.RESOURCE_FACET_KEYS.get(request.facetKey);
    const isResourceFacet: boolean = resourceServiceType !== undefined;
    const isTopLevelColumn: boolean =
      isResourceFacet ||
      ExceptionAggregationService.isTopLevelColumn(request.facetKey);

    const statement: Statement = new Statement();

    if (isResourceFacet) {
      /*
       * Virtual facet — group primaryEntityId values whose row carries the
       * matching ServiceType discriminator (Host / DockerHost /
       * KubernetesCluster / ... — see ResourceFacetCatalog).
       */
      statement.append(
        SQL`SELECT toString(primaryEntityId) AS val, count() AS cnt FROM ${ExceptionAggregationService.TABLE_NAME}`,
      );
    } else if (isTopLevelColumn) {
      statement.append(
        SQL`SELECT toString(${request.facetKey}) AS val, count() AS cnt FROM ${ExceptionAggregationService.TABLE_NAME}`,
      );
    } else {
      statement.append(
        SQL`SELECT attributes[${{
          type: TableColumnType.Text,
          value: request.facetKey,
        }}] AS val, count() AS cnt FROM ${ExceptionAggregationService.TABLE_NAME}`,
      );
    }

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: request.startTime,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: request.endTime,
      }}`,
    );

    if (isResourceFacet) {
      // Written so idx_service_type skips the granules of other types (#12641).
      statement.append(" AND ");
      statement.append(primaryEntityTypeIs(resourceServiceType!));
    } else if (request.facetKey === "primaryEntityId") {
      /*
       * Constrain the canonical Services facet to rows that actually
       * belong to a Service. NULL / empty primaryEntityType covers legacy
       * rows ingested before the discriminator existed.
       */
      statement.append(" AND ");
      statement.append(primaryEntityTypeIsService());
    } else if (!isTopLevelColumn) {
      statement.append(
        SQL` AND has(attributeKeys, ${{
          type: TableColumnType.Text,
          value: request.facetKey,
        }}) AND mapContains(attributes, ${{
          type: TableColumnType.Text,
          value: request.facetKey,
        }})`,
      );
    }

    statement.append(" AND retentionDate >= now()");

    ExceptionAggregationService.appendCommonFilters(statement, request);

    statement.append(
      SQL` GROUP BY val ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: limit,
      }}`,
    );

    /*
     * Defense in depth: cap individual facet query runtime below nginx's
     * 60s proxy_read_timeout so a slow facet never starves the endpoint. A
     * facet stopped at the limit is named in the facets endpoint's
     * timedOutFacets.
     */
    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  private static appendCommonFilters(
    statement: Statement,
    request: ExceptionFilters,
  ): void {
    TelemetryReadScopeUtil.appendServiceFilter(statement, request);

    // One crash, counted once (ExceptionInstanceService, #9923).
    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);

    if (request.exceptionTypes && request.exceptionTypes.length > 0) {
      statement.append(
        SQL` AND exceptionType IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.exceptionTypes),
        }})`,
      );
    }

    if (request.environments && request.environments.length > 0) {
      statement.append(
        SQL` AND environment IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.environments),
        }})`,
      );
    }

    if (
      request.excludedExceptionTypes &&
      request.excludedExceptionTypes.length > 0
    ) {
      statement.append(
        SQL` AND exceptionType NOT IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.excludedExceptionTypes),
        }})`,
      );
    }

    if (
      request.excludedEnvironments &&
      request.excludedEnvironments.length > 0
    ) {
      statement.append(
        SQL` AND environment NOT IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.excludedEnvironments),
        }})`,
      );
    }

    if (request.fingerprints && request.fingerprints.length > 0) {
      statement.append(
        SQL` AND fingerprint IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.fingerprints),
        }})`,
      );
    }

    if (request.traceIds && request.traceIds.length > 0) {
      statement.append(
        SQL` AND traceId IN (${{
          type: TableColumnType.Text,
          value: new Includes(request.traceIds),
        }})`,
      );
    }

    if (request.escaped !== undefined) {
      statement.append(
        SQL` AND escaped = ${{
          type: TableColumnType.Boolean,
          value: request.escaped,
        }}`,
      );
    }

    if (
      request.messageSearchText &&
      request.messageSearchText.trim().length > 0
    ) {
      /*
       * Escaped so a message containing `%` or `_` matches literally. The
       * list query escapes centrally (Statement.serializseValue); without the
       * same treatment here a "disk 100% full" filter counted every exception
       * in the chart while the table below it showed only the matching ones.
       */
      statement.append(" AND ").append(
        HashedAddressSearch.containsCondition({
          column: "message",
          text: request.messageSearchText.trim(),
          tokens: request.hashedAddresses,
        }),
      );
    }
  }

  private static isTopLevelColumn(key: string): boolean {
    return ExceptionAggregationService.TOP_LEVEL_COLUMNS.has(key);
  }

  private static validateFacetKey(
    facetKey: unknown,
  ): asserts facetKey is string {
    if (typeof facetKey !== "string") {
      throw new BadDataException("Invalid facetKey");
    }

    if (
      facetKey.length === 0 ||
      facetKey.length > ExceptionAggregationService.MAX_FACET_KEY_LENGTH
    ) {
      throw new BadDataException("Invalid facetKey");
    }

    if (
      ExceptionAggregationService.isTopLevelColumn(facetKey) ||
      ExceptionAggregationService.RESOURCE_FACET_KEYS.has(facetKey)
    ) {
      return;
    }

    if (!ExceptionAggregationService.ATTRIBUTE_KEY_PATTERN.test(facetKey)) {
      throw new BadDataException("Invalid facetKey");
    }
  }
}

export default ExceptionAggregationService;
