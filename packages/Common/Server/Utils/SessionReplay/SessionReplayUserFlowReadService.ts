import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import RumSessionService from "../../Services/RumSessionService";
import RumSessionChunkService from "../../Services/RumSessionChunkService";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SessionReplaySealedReason } from "../../../Types/Rum/SessionReplay";
import {
  USER_FLOW_DEFAULT_MAX_SESSIONS,
  USER_FLOW_MAX_PAGES_PER_JOURNEY,
  USER_FLOW_MAX_SESSIONS,
  UserFlowJourneysResponseDto,
  UserFlowScopeDto,
  UserFlowSessionDto,
} from "../../../Types/Rum/UserFlow";
import CaptureSpan from "../Telemetry/CaptureSpan";
import {
  appendSessionHeaderSemiJoin,
  SessionHeaderMatch,
} from "./SessionHeaderSemiJoin";
import { matchUserKeys } from "./UserKeyMatch";
import SessionReplayReadService, {
  NewestSessions,
} from "./SessionReplayReadService";

/*
 * The read behind the User Flows page: the ordered page journey of every
 * recorded session in a window.
 *
 * Where the order comes from. The session header's routes[] is a sorted
 * SET (the finalizer sorts it so re-finalization is byte-stable), so it
 * cannot say "/cart came before /checkout". Each CHUNK row, though, carries
 * the pages visited while it was open, in the order they were visited.
 * Chunks sorted by start time (tabs interleave by wall clock, which is how
 * one person lived them) and flattened give the journey; back-to-back
 * repeats are collapsed in the same statement, so the payload is one short
 * array per session rather than one row per chunk.
 *
 * Every chunk's list is closed with the page the chunk was flushed from.
 * Recordings from before the recorders kept returns hold each page of a
 * chunk once, in first-seen order, so A -> B -> A in a session's last chunk
 * would otherwise read as leaving from B. Inside a chunk of such a recording
 * a return that was not the last page is still lost, which is why the map
 * says "journeys" and never claims an exact page-view count.
 *
 * Nothing here names the `payload` column; everything comes from the
 * manifest-level columns the session list already exposes, which is why the
 * route is guarded by the list permission, not the payload one.
 *
 * Two statements run side by side, plus a count:
 *  - headers: the newest N sessions that started in the window (the sort
 *    key prefix projectId, rumApplicationId, startTime prunes this), with
 *    the device facts the page filters on.
 *  - chunks: the same N sessions' chunk rows, selected by `sessionId IN
 *    (<the same header query>)` - sessionId is the chunk table's second
 *    key column, so this reads only those sessions' granules instead of
 *    scanning a table that has no time in its key.
 * A session that started between the two reads is simply absent from the
 * chunk side and falls back to its entry URL, so the race costs nothing.
 *
 * A read over everyone first finds the window's newest sessions in the sort
 * key, and the two statements then take only the sessions that read reached
 * (#12538, readJourneys): grouping every session of a busy week, twice, to
 * keep N of them held gigabytes.
 *
 * A read can be narrowed to one person or one session (UserFlowJourneysScope):
 * every statement takes the same narrowing, so the three still agree. Only a
 * narrowed read names who the sessions belong to - a read over everyone has
 * no use for it - and the label among those columns only for a caller who may
 * read it.
 */

const RETENTION_FILTER: string = " AND retentionDate >= now()";

const READ_QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: 30,
  timeoutOverflowMode: "throw",
});

/*
 * A per-session bound on the flattened route list before repeats are
 * collapsed, so one pathological session (a page that rewrites its URL on
 * every keystroke) cannot make the array function quadratic.
 */
const MAX_RAW_ROUTES_PER_SESSION: number = 2000;

export type UserFlowJourneysScope =
  /*
   * A person, by every key their sessions may carry: their reference's, and
   * while a rotation keeps ENCRYPTION_SECRET_PREVIOUS the one it made
   * (SessionReplayIdentity.buildUserKeys, #13027). The first is the one
   * the read answers with. Never empty.
   */
  | { kind: "user"; identifiedUserKeys: Array<string> }
  | { kind: "visitor"; visitorId: string }
  | { kind: "session"; sessionId: string };

export interface UserFlowJourneysRequest {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  startTime: Date;
  endTime: Date;
  maxSessions?: number | undefined;
  /* Absent reads everyone in the window. */
  scope?: UserFlowJourneysScope | undefined;
  /*
   * The label has a narrower ACL than the rest of the header, and this
   * raw-SQL path never invokes ModelPermission, so the handler decides and
   * the column is simply not named when it is not permitted.
   */
  includeIdentifiedUserLabel?: boolean | undefined;
}

interface HeaderRow {
  sessionId: string;
  startUnixMs: number;
  deviceType: string;
  browserName: string;
  countryCode: string;
  entryUrl: string;
  /* Read on a narrowed read only, like everything below. */
  identifiedUserKey?: string | undefined;
  visitorId?: string | undefined;
  identifiedUserLabel?: string | undefined;
  hasRecording?: boolean | undefined;
}

interface ChunkRollupRow {
  pages: Array<string>;
  signals: Array<[string, number, number]>;
  errorCount: number;
  frustrationCount: number;
  spanMs: number;
}

function readString(row: JSONObject, key: string): string {
  const value: unknown = row[key];

  return value === null || value === undefined ? "" : String(value);
}

function readNumber(row: JSONObject, key: string): number {
  const parsed: number = Number(row[key]);

  return Number.isFinite(parsed) ? parsed : 0;
}

function readBoolean(row: JSONObject, key: string): boolean {
  const value: unknown = row[key];

  return value === true || value === 1 || value === "1" || value === "true";
}

function readStringArray(row: JSONObject, key: string): Array<string> {
  const value: unknown = row[key];

  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .map((entry: unknown): string => {
      return typeof entry === "string" ? entry : String(entry ?? "");
    })
    .filter((entry: string): boolean => {
      return entry.length > 0;
    });
}

/* ClickHouse JSON renders a Tuple as an array. */
function readSignalTuples(
  row: JSONObject,
  key: string,
): Array<[string, number, number]> {
  const value: unknown = row[key];

  if (!Array.isArray(value)) {
    return [];
  }

  const tuples: Array<[string, number, number]> = [];

  for (const entry of value) {
    if (!Array.isArray(entry) || entry.length < 3) {
      continue;
    }

    const url: string = typeof entry[0] === "string" ? entry[0] : "";
    const errors: number = Number(entry[1]);
    const frustration: number = Number(entry[2]);

    if (!url) {
      continue;
    }

    tuples.push([
      url,
      Number.isFinite(errors) ? errors : 0,
      Number.isFinite(frustration) ? frustration : 0,
    ]);
  }

  return tuples;
}

export function clampUserFlowMaxSessions(value: number | undefined): number {
  if (value === undefined || !Number.isFinite(value)) {
    return USER_FLOW_DEFAULT_MAX_SESSIONS;
  }

  return Math.max(1, Math.min(Math.floor(value), USER_FLOW_MAX_SESSIONS));
}

/*
 * The session list's own rule (getSessionReplayPlayability): a lost recording
 * has nothing to play, and neither has a finalized session that stored no
 * chunks. An unfinalized header's zero only means "not counted yet".
 */
function readHasRecording(row: JSONObject): boolean {
  if (
    readString(row, "flowSealedReason") ===
    SessionReplaySealedReason.RecordingLost
  ) {
    return false;
  }

  return (
    !readBoolean(row, "flowIsFinalized") ||
    readNumber(row, "flowChunkCount") > 0
  );
}

/*
 * Whether the newest maxSessions of the sessions a read over everyone's key
 * read reached are the window's (readJourneys): as many as it asked for, the
 * last of them starting at the millisecond that read stopped at or later.
 */
function isNewestOfTheWindow(
  headers: Array<HeaderRow>,
  maxSessions: number,
  sessionsStartedSince: Date,
): boolean {
  const last: HeaderRow | undefined = headers[maxSessions - 1];

  return (
    headers.length === maxSessions &&
    last !== undefined &&
    last.startUnixMs >= sessionsStartedSince.getTime()
  );
}

export default class SessionReplayUserFlowReadService {
  /*
   * WHERE for the header table: the sort-key prefix plus retention. Shared
   * by the header read, the chunk read's IN-subquery and the count so the
   * three can never disagree about which sessions are in the window.
   *
   * A session id never changes between header versions, so it is safe here,
   * and it is the end of the sort key. A person is not: see appendScopeHaving,
   * which decides. A read narrowed to a person also keeps only the sessions
   * some version of which names them (SessionHeaderSemiJoin): their bloom
   * filter index finds those granules, where the HAVING alone read and
   * aggregated every session in the window to find one person's few.
   */
  private static appendHeaderWindow(
    statement: Statement,
    request: UserFlowJourneysRequest,
  ): void {
    statement.append(SQL`
        FROM ${AnalyticsTableName.RumSession}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: request.projectId,
        }}
          AND rumApplicationId = ${{
            type: TableColumnType.ObjectID,
            value: request.rumApplicationId,
          }}
          AND startTime >= ${{
            type: TableColumnType.DateTime64,
            value: request.startTime,
          }}
          AND startTime <= ${{
            type: TableColumnType.DateTime64,
            value: request.endTime,
          }}`);

    if (request.scope?.kind === "session") {
      statement.append(
        SQL`
          AND sessionId = ${{
            type: TableColumnType.Text,
            value: request.scope.sessionId,
          }}`,
      );
    }

    statement.append(RETENTION_FILTER);

    appendSessionHeaderSemiJoin(
      statement,
      {
        projectId: request.projectId,
        rumApplicationId: request.rumApplicationId,
        startTime: request.startTime,
        endTime: request.endTime,
      },
      SessionReplayUserFlowReadService.getScopeSemiJoinMatches(request.scope),
    );
  }

  /*
   * The person a narrowed read is about, in its raw form over one header
   * version: what the semi-join pre-filters by. appendScopeHaving keeps the
   * same test over the newest version. A session scope is already one
   * session id in the WHERE, and a read over everyone has nothing to match.
   */
  public static getScopeSemiJoinMatches(
    scope: UserFlowJourneysScope | undefined,
  ): Array<SessionHeaderMatch> {
    if (scope?.kind === "user") {
      return [
        { kind: "userKeys", identifiedUserKeys: scope.identifiedUserKeys },
      ];
    }

    if (scope?.kind === "visitor") {
      return [{ kind: "equals", column: "visitorId", value: scope.visitorId }];
    }

    return [];
  }

  /*
   * After GROUP BY sessionId: whose session it is, judged on the newest
   * header version. Never a WHERE on the raw columns, which would match a
   * superseded version, and miss a session whose provisional header was
   * written before the recorder's first meta chunk carried the identity.
   */
  private static appendScopeHaving(
    statement: Statement,
    request: UserFlowJourneysRequest,
  ): void {
    if (request.scope?.kind === "user") {
      statement
        .append(
          `
        HAVING argMax(identifiedUserKey, version)`,
        )
        .append(matchUserKeys(request.scope.identifiedUserKeys));
    }

    if (request.scope?.kind === "visitor") {
      statement.append(
        SQL`
        HAVING argMax(visitorId, version) = ${{
          type: TableColumnType.Text,
          value: request.scope.visitorId,
        }}`,
      );
    }
  }

  /*
   * The newest-N selection, as a statement fragment returning one column,
   * sessionId. Ordered by the argMax'd start so a provisional and a
   * finalized header row of one session count once.
   */
  private static appendNewestSessionIds(
    statement: Statement,
    request: UserFlowJourneysRequest,
    maxSessions: number,
  ): void {
    statement.append(`
      SELECT sessionId FROM (
        SELECT sessionId, argMax(startTime, version) AS flowNewestStart`);
    SessionReplayUserFlowReadService.appendHeaderWindow(statement, request);
    statement.append(`
        GROUP BY sessionId`);
    SessionReplayUserFlowReadService.appendScopeHaving(statement, request);
    statement.append(`
        ORDER BY flowNewestStart DESC, sessionId DESC`);
    statement.append(
      SQL`
        LIMIT ${{
          type: TableColumnType.Number,
          value: maxSessions,
        }}`,
    );
    statement.append(`
      )`);
  }

  /*
   * The sessions with a version that started from `since` to the window's
   * end, as a statement fragment returning one column, sessionId: those a
   * read over everyone's key read reached (readJourneys). A plain read of
   * rows the sort key holds together, with no grouping.
   */
  private static appendSessionIdsStartedSince(
    statement: Statement,
    request: UserFlowJourneysRequest,
    since: Date,
  ): void {
    statement.append(`
      SELECT sessionId`);
    SessionReplayUserFlowReadService.appendHeaderWindow(statement, {
      ...request,
      startTime: since,
    });
  }

  /*
   * sessionsStartedSince narrows the read to the sessions with a version
   * from that instant on (readJourneys). Each is still grouped over every
   * version it has in the window, so its start and facts are the ones the
   * whole window's read gives it.
   */
  public static buildHeaderStatement(
    request: UserFlowJourneysRequest,
    maxSessions: number,
    sessionsStartedSince?: Date | undefined,
  ): Statement {
    /*
     * Aliases avoid every physical column name: see the ILLEGAL_AGGREGATION
     * note in SessionReplayReadService.
     */
    const statement: Statement = SQL`
      SELECT
        sessionId AS flowSessionId,
        toFloat64(toUnixTimestamp64Milli(argMax(startTime, version))) AS flowStartUnixMs,
        argMax(deviceType, version) AS flowDeviceType,
        argMax(browserName, version) AS flowBrowserName,
        argMax(countryCode, version) AS flowCountryCode,
        argMax(entryUrl, version) AS flowEntryUrl`;

    if (request.scope) {
      statement.append(`,
        argMax(identifiedUserKey, version) AS flowIdentifiedUserKey,
        argMax(visitorId, version) AS flowVisitorId,
        argMax(isFinalized, version) AS flowIsFinalized,
        argMax(chunkCount, version) AS flowChunkCount,
        argMax(sealedReason, version) AS flowSealedReason`);

      if (request.includeIdentifiedUserLabel) {
        statement.append(`,
        argMax(identifiedUserLabel, version) AS flowIdentifiedUserLabel`);
      }
    }

    SessionReplayUserFlowReadService.appendHeaderWindow(statement, request);

    if (sessionsStartedSince) {
      /*
       * GLOBAL for the reason the chunk read's IN is (#12485): on a sharded
       * install a plain IN over the Distributed header table is refused.
       */
      statement.append(`
        AND sessionId GLOBAL IN (`);
      SessionReplayUserFlowReadService.appendSessionIdsStartedSince(
        statement,
        request,
        sessionsStartedSince,
      );
      statement.append(`
        )`);
    }

    statement.append(`
        GROUP BY sessionId`);
    SessionReplayUserFlowReadService.appendScopeHaving(statement, request);
    statement.append(`
        ORDER BY flowStartUnixMs DESC, flowSessionId DESC`);
    statement.append(
      SQL`
        LIMIT ${{
          type: TableColumnType.Number,
          value: maxSessions,
        }}`,
    );
    statement.append(READ_QUERY_SETTINGS);

    return statement;
  }

  public static buildCountStatement(
    request: UserFlowJourneysRequest,
  ): Statement {
    if (request.scope) {
      /* One row per session first: the narrowing is judged per session. */
      const narrowed: Statement = SQL`
      SELECT toFloat64(count()) AS flowSessionCount
      FROM (
        SELECT sessionId`;

      SessionReplayUserFlowReadService.appendHeaderWindow(narrowed, request);
      narrowed.append(`
        GROUP BY sessionId`);
      SessionReplayUserFlowReadService.appendScopeHaving(narrowed, request);
      narrowed.append(`
      )`);
      narrowed.append(READ_QUERY_SETTINGS);

      return narrowed;
    }

    /*
     * Each session id counted by a 64-bit hash of it. uniqExact of a string
     * keeps a 128-bit hash of each, so this holds half the state: on a week
     * of 1.4M sessions 191 MB instead of 448 MB, and 0.56 s of CPU instead of
     * 1.18 s (#12538). Two ids share a 64-bit hash about once in 20 million
     * such weeks, and the count is then one short.
     */
    const statement: Statement = SQL`
      SELECT toFloat64(uniqExact(cityHash64(sessionId))) AS flowSessionCount`;

    SessionReplayUserFlowReadService.appendHeaderWindow(statement, request);
    statement.append(READ_QUERY_SETTINGS);

    return statement;
  }

  /*
   * sessionsStartedSince reads the chunks of every session with a version
   * from that instant on (readJourneys) in place of the window's newest
   * maxSessions: the header read's sessions are among them.
   */
  public static buildChunkStatement(
    request: UserFlowJourneysRequest,
    maxSessions: number,
    sessionsStartedSince?: Date | undefined,
  ): Statement {
    /*
     * Inner: one row per chunk (the newest delivery of each; pinned copies
     * and retried deliveries collapse), manifest columns only, with each
     * chunk's route list closed by the page it was flushed from.
     * Middle: per session, chunks sorted by (start, tab, index) and their
     * route lists flattened; signal-bearing chunks kept with the page they
     * were flushed from; totals and the recorded span.
     * Outer: back-to-back repeats collapsed and the journey capped, one
     * page over the cap, which is how toResponse knows the journey was cut.
     */
    const statement: Statement = SQL`
      SELECT
        flowSessionId,
        arraySlice(
          arrayFilter(
            (flowRoute, flowAt) -> flowAt = 1 OR flowRoute != flowRawRoutes[flowAt - 1],
            flowRawRoutes,
            arrayEnumerate(flowRawRoutes)
          ),
          1,
          ${{
            type: TableColumnType.Number,
            value: USER_FLOW_MAX_PAGES_PER_JOURNEY + 1,
          }}
        ) AS flowPages,
        flowSignals,
        flowErrorTotal,
        flowFrustrationTotal,
        flowSpanMs
      FROM (
        SELECT
          sessionId AS flowSessionId,
          arraySlice(
            arrayFilter(
              flowRoute -> flowRoute != '',
              arrayFlatten(
                arrayMap(
                  flowChunk -> flowChunk.4,
                  arraySort(
                    flowChunk -> (flowChunk.1, flowChunk.2, flowChunk.3),
                    groupArray((chunkStartTime, tabId, chunkIndex, flowChunkRoutes))
                  )
                )
              )
            ),
            1,
            ${{
              type: TableColumnType.Number,
              value: MAX_RAW_ROUTES_PER_SESSION,
            }}
          ) AS flowRawRoutes,
          groupArrayIf(
            (url, toFloat64(errorCount), toFloat64(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount)),
            url != '' AND (errorCount + rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount) > 0
          ) AS flowSignals,
          toFloat64(sum(errorCount)) AS flowErrorTotal,
          toFloat64(sum(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount)) AS flowFrustrationTotal,
          toFloat64(toUnixTimestamp64Milli(max(chunkEndTime)) - toUnixTimestamp64Milli(min(chunkStartTime))) AS flowSpanMs
        FROM (
          SELECT
            sessionId,
            tabId,
            chunkIndex,
            chunkStartTime,
            chunkEndTime,
            url,
            if(url = '' OR routes[-1] = url, routes, arrayPushBack(routes, url)) AS flowChunkRoutes,
            errorCount,
            rageClickCount,
            deadClickCount,
            errorClickCount,
            refreshRageCount,
            /*
             * The application's own signals set to count as frustration
             * (issue #6443), so a page where they fire is a frustrating
             * page here as it is on the session list.
             */
            customSignalFrustrationCount
          FROM ${AnalyticsTableName.RumSessionChunk}
          WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: request.projectId,
          }}
            AND rumApplicationId = ${{
              type: TableColumnType.ObjectID,
              value: request.rumApplicationId,
            }}
            AND sessionId GLOBAL IN (`;

    /*
     * GLOBAL: on a sharded install both tables are Distributed, and a plain
     * IN whose subquery reads another Distributed table is refused there
     * (Code 288, DISTRIBUTED_IN_JOIN_SUBQUERY_DENIED, under the default
     * distributed_product_mode = 'deny'). That failed the whole User Flows
     * request (#12485). GLOBAL picks the window's newest sessions once,
     * across every shard, on the node that runs the read, and sends that set
     * to each shard, which reads its own chunks of exactly those sessions.
     * Run on each shard instead, as distributed_product_mode = 'local'
     * would, the subquery would pick each shard's own newest sessions. On
     * one shard the set and the rows are the same.
     */
    if (sessionsStartedSince) {
      SessionReplayUserFlowReadService.appendSessionIdsStartedSince(
        statement,
        request,
        sessionsStartedSince,
      );
    } else {
      SessionReplayUserFlowReadService.appendNewestSessionIds(
        statement,
        request,
        maxSessions,
      );
    }

    statement.append(`
            )`);
    statement.append(RETENTION_FILTER);
    statement.append(`
          ORDER BY version DESC
          LIMIT 1 BY sessionId, tabId, chunkIndex
        )
        GROUP BY sessionId
      )`);
    statement.append(READ_QUERY_SETTINGS);

    return statement;
  }

  /*
   * A read over everyone finds the window's newest sessions in the sort key
   * first (#12538), as the session list does: findNewestSessions reads
   * (startTime, sessionId) newest first and stops past the window's newest
   * maxSessions sessions, a few granules of each part. Grouping every
   * session of the window to keep them - once for the headers, again for
   * the chunk read's set - held 1.7 GB and 0.9 GB at once on a week of 1.4M
   * sessions, and took 9.5 s of CPU. Found this way, the newest 5,000 take
   * the key read and the two reads about 0.1 GB each, and 0.65 s of CPU.
   *
   * The headers are then grouped only for the sessions with a version from
   * the millisecond the key read stopped at (boundaryStartMs), each over
   * every version it has in the window, and the chunks are read for those
   * sessions alone. That answers what the whole window's statements answer:
   *
   *  - Every session the key read did not reach has all its rows before
   *    that millisecond, so its newest version starts before it.
   *  - Each session grouped is grouped as the whole window's read groups it,
   *    so its start, facts and journey are the same.
   *  - So when the newest maxSessions of the sessions grouped all start at
   *    that millisecond or later, no other session can be among them.
   *
   * They do not when a session's newest version starts before that
   * millisecond while an older one starts after it: the ingest gave its
   * versions different starts while its start memo was out of reach. Then
   * the window is read whole, as before.
   *
   * A window the key read reads to its start holds fewer rows than it asked
   * for: the whole window's statements read it, and its count is the
   * sessions the key read found. A narrowed read already reads only the
   * person's or the session's granules, and reads as it did.
   */
  @CaptureSpan()
  public static async readJourneys(
    request: UserFlowJourneysRequest,
  ): Promise<UserFlowJourneysResponseDto> {
    const maxSessions: number = clampUserFlowMaxSessions(request.maxSessions);

    const newest: NewestSessions | null = request.scope
      ? null
      : await SessionReplayReadService.findNewestSessions(request, maxSessions);

    if (newest && newest.sessionIds.length === 0) {
      // Nothing started in the window.
      return SessionReplayUserFlowReadService.toResponse({
        headers: [],
        chunks: new Map<string, ChunkRollupRow>(),
        sessionsInWindow: 0,
        maxSessions: maxSessions,
        request: request,
      });
    }

    const sessionsStartedSince: Date | undefined =
      newest && newest.boundaryStartMs !== null
        ? new Date(newest.boundaryStartMs)
        : undefined;

    const [headers, chunks, sessionsInWindow]: [
      Array<HeaderRow>,
      Map<string, ChunkRollupRow>,
      number,
    ] = await Promise.all([
      SessionReplayUserFlowReadService.readHeaders(
        request,
        maxSessions,
        sessionsStartedSince,
      ),
      SessionReplayUserFlowReadService.readChunks(
        request,
        maxSessions,
        sessionsStartedSince,
      ),
      newest && !sessionsStartedSince
        ? Promise.resolve(newest.sessionIds.length)
        : SessionReplayUserFlowReadService.readSessionCount(request),
    ]);

    if (
      sessionsStartedSince &&
      !isNewestOfTheWindow(headers, maxSessions, sessionsStartedSince)
    ) {
      const [wholeHeaders, wholeChunks]: [
        Array<HeaderRow>,
        Map<string, ChunkRollupRow>,
      ] = await Promise.all([
        SessionReplayUserFlowReadService.readHeaders(request, maxSessions),
        SessionReplayUserFlowReadService.readChunks(request, maxSessions),
      ]);

      return SessionReplayUserFlowReadService.toResponse({
        headers: wholeHeaders,
        chunks: wholeChunks,
        sessionsInWindow: sessionsInWindow,
        maxSessions: maxSessions,
        request: request,
      });
    }

    return SessionReplayUserFlowReadService.toResponse({
      headers: headers,
      chunks: chunks,
      sessionsInWindow: sessionsInWindow,
      maxSessions: maxSessions,
      request: request,
    });
  }

  private static async readHeaders(
    request: UserFlowJourneysRequest,
    maxSessions: number,
    sessionsStartedSince?: Date | undefined,
  ): Promise<Array<HeaderRow>> {
    const result: Results = await RumSessionService.executeQuery(
      SessionReplayUserFlowReadService.buildHeaderStatement(
        request,
        maxSessions,
        sessionsStartedSince,
      ),
    );
    const json: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (json.data || []).map((row: JSONObject): HeaderRow => {
      return {
        sessionId: readString(row, "flowSessionId"),
        startUnixMs: readNumber(row, "flowStartUnixMs"),
        deviceType: readString(row, "flowDeviceType"),
        browserName: readString(row, "flowBrowserName"),
        countryCode: readString(row, "flowCountryCode"),
        entryUrl: readString(row, "flowEntryUrl"),
        ...(request.scope && {
          identifiedUserKey: readString(row, "flowIdentifiedUserKey"),
          visitorId: readString(row, "flowVisitorId"),
          identifiedUserLabel: readString(row, "flowIdentifiedUserLabel"),
          hasRecording: readHasRecording(row),
        }),
      };
    });
  }

  private static async readChunks(
    request: UserFlowJourneysRequest,
    maxSessions: number,
    sessionsStartedSince?: Date | undefined,
  ): Promise<Map<string, ChunkRollupRow>> {
    const result: Results = await RumSessionChunkService.executeQuery(
      SessionReplayUserFlowReadService.buildChunkStatement(
        request,
        maxSessions,
        sessionsStartedSince,
      ),
    );
    const json: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    const chunks: Map<string, ChunkRollupRow> = new Map<
      string,
      ChunkRollupRow
    >();

    for (const row of json.data || []) {
      chunks.set(readString(row, "flowSessionId"), {
        pages: readStringArray(row, "flowPages"),
        signals: readSignalTuples(row, "flowSignals"),
        errorCount: readNumber(row, "flowErrorTotal"),
        frustrationCount: readNumber(row, "flowFrustrationTotal"),
        spanMs: readNumber(row, "flowSpanMs"),
      });
    }

    return chunks;
  }

  private static async readSessionCount(
    request: UserFlowJourneysRequest,
  ): Promise<number> {
    const result: Results = await RumSessionService.executeQuery(
      SessionReplayUserFlowReadService.buildCountStatement(request),
    );
    const json: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return readNumber((json.data || [])[0] || {}, "flowSessionCount");
  }

  /*
   * Rows -> the dictionary-encoded wire shape. Exposed for tests; no I/O.
   */
  public static toResponse(data: {
    headers: Array<HeaderRow>;
    chunks: Map<string, ChunkRollupRow>;
    sessionsInWindow: number;
    maxSessions: number;
    request: UserFlowJourneysRequest;
  }): UserFlowJourneysResponseDto {
    const pages: Array<string> = [];
    const pageIndex: Map<string, number> = new Map<string, number>();

    const indexOf: (url: string) => number = (url: string): number => {
      let index: number | undefined = pageIndex.get(url);

      if (index === undefined) {
        index = pages.length;
        pages.push(url);
        pageIndex.set(url, index);
      }

      return index;
    };

    const sessions: Array<UserFlowSessionDto> = [];

    for (const header of data.headers) {
      if (!header.sessionId) {
        continue;
      }

      const rollup: ChunkRollupRow | undefined = data.chunks.get(
        header.sessionId,
      );

      /*
       * A header without chunk rows (the session started between the two
       * reads, or its chunks were erased) still has a landing page.
       */
      const urls: Array<string> =
        rollup && rollup.pages.length > 0
          ? rollup.pages
          : header.entryUrl
            ? [header.entryUrl]
            : [];

      if (urls.length === 0) {
        continue;
      }

      /* The journey first, so the dictionary reads in visiting order. */
      const pageIndexes: Array<number> = urls
        .slice(0, USER_FLOW_MAX_PAGES_PER_JOURNEY)
        .map((url: string): number => {
          return indexOf(url);
        });

      /* Several chunks flushed from one page fold into one entry. */
      const signalsByPage: Map<number, [number, number]> = new Map<
        number,
        [number, number]
      >();

      for (const [url, errors, frustration] of rollup?.signals || []) {
        const index: number = indexOf(url);
        const current: [number, number] = signalsByPage.get(index) || [0, 0];

        signalsByPage.set(index, [
          current[0] + errors,
          current[1] + frustration,
        ]);
      }

      sessions.push({
        sessionId: header.sessionId,
        startUnixMs: header.startUnixMs,
        durationMs: Math.max(0, rollup?.spanMs || 0),
        deviceType: header.deviceType,
        browserName: header.browserName,
        countryCode: header.countryCode,
        errorCount: rollup?.errorCount || 0,
        frustrationCount: rollup?.frustrationCount || 0,
        pages: pageIndexes,
        pageSignals: Array.from(signalsByPage.entries()).map(
          ([index, [errors, frustration]]: [number, [number, number]]): [
            number,
            number,
            number,
          ] => {
            return [index, errors, frustration];
          },
        ),
        ...(urls.length > USER_FLOW_MAX_PAGES_PER_JOURNEY && {
          isTruncated: true,
        }),
        ...(header.hasRecording !== undefined && {
          hasRecording: header.hasRecording,
        }),
      });
    }

    return {
      pages: pages,
      sessions: sessions,
      sessionsInWindow: Math.max(data.sessionsInWindow, sessions.length),
      isSampled: data.sessionsInWindow > data.headers.length,
      maxSessions: data.maxSessions,
      startUnixMs: data.request.startTime.getTime(),
      endUnixMs: data.request.endTime.getTime(),
      scope: SessionReplayUserFlowReadService.toScope(
        data.request,
        data.headers,
      ),
    };
  }

  /*
   * What the read was narrowed to, and who that is. Headers are newest first,
   * so the first one that says is the latest word on it: a session recorded
   * before identify() has no label to give.
   */
  private static toScope(
    request: UserFlowJourneysRequest,
    headers: Array<HeaderRow>,
  ): UserFlowScopeDto | null {
    const scope: UserFlowJourneysScope | undefined = request.scope;

    if (!scope) {
      return null;
    }

    const label: { identifiedUserLabel?: string } =
      request.includeIdentifiedUserLabel && scope.kind !== "visitor"
        ? {
            identifiedUserLabel:
              headers.find((header: HeaderRow): boolean => {
                return Boolean(header.identifiedUserLabel);
              })?.identifiedUserLabel ?? "",
          }
        : {};

    switch (scope.kind) {
      case "user":
        return {
          kind: "user",
          identifiedUserKey: scope.identifiedUserKeys[0] ?? "",
          visitorId: "",
          sessionId: "",
          ...label,
        };
      case "visitor":
        return {
          kind: "visitor",
          identifiedUserKey: "",
          visitorId: scope.visitorId,
          sessionId: "",
        };
      case "session":
        return {
          kind: "session",
          identifiedUserKey: headers[0]?.identifiedUserKey ?? "",
          visitorId: headers[0]?.visitorId ?? "",
          sessionId: scope.sessionId,
          ...label,
        };
    }
  }
}
