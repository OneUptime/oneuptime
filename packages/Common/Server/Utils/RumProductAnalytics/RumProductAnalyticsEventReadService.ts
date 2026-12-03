import RumProductAnalyticsEventService from "../../Services/RumProductAnalyticsEventService";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import { ResponseJSON } from "@clickhouse/client";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../AnalyticsDatabase/QuerySettingsHelper";
import CaptureSpan from "../Telemetry/CaptureSpan";
import {
  hasDataStarted,
  keptForApplication,
  ProductAnalyticsRange,
  ProductAnalyticsScope,
  RowsAndTotals,
} from "./RumProductAnalyticsReadService";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import {
  PRODUCT_ANALYTICS_IDENTIFIED_PREFIX,
  PRODUCT_ANALYTICS_VISITOR_PREFIX,
} from "../../../Types/Rum/ProductAnalytics";
import { SESSION_REPLAY_MAX_SESSION_MS } from "../../../Types/Rum/SessionReplay";
import {
  ProductAnalyticsEventKind,
  isProductAnalyticsEventKind,
  toProductAnalyticsPage,
} from "../../../Types/Rum/ProductAnalyticsEvents";
import {
  pathSpellingKeySql,
  samePathStatement,
} from "../AnalyticsDatabase/PathSpelling";
import {
  PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT,
  PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS,
  PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP,
  PRODUCT_ANALYTICS_PROPERTY_KEYS_LIMIT,
  PRODUCT_ANALYTICS_RETENTION_MAX_COHORTS,
  ProductAnalyticsEventBreakdownDto,
  ProductAnalyticsEventBreakdownRowDto,
  ProductAnalyticsEventField,
  ProductAnalyticsEventNameDto,
  ProductAnalyticsEventNamesDto,
  ProductAnalyticsEventPropertiesDto,
  ProductAnalyticsEventRef,
  ProductAnalyticsEventTrendDayDto,
  ProductAnalyticsEventTrendDto,
  ProductAnalyticsFieldRef,
  ProductAnalyticsFunnelDto,
  ProductAnalyticsFunnelStepDto,
  ProductAnalyticsRetentionCohortDto,
  ProductAnalyticsRetentionDto,
  ProductAnalyticsRetentionPeriod,
  ProductAnalyticsSegmentFilter,
  isSameProductAnalyticsEvent,
} from "../../../Types/Rum/ProductAnalyticsEventReads";

/*
 * The reads behind a RUM application's Events, Funnels and Retention pages
 * (issue #6444, part two), over RumProductAnalyticsEventV1: one row per
 * event a recorder sent - a session start, a page view, a track() call.
 *
 * Who did an event is a PERSON, as on the Users page: the signed-in user
 * when the session named one, otherwise the browser's visitor id. A
 * session's events are sent in batches as they happen, so the ones before
 * identify() carry no user and the ones after it do. Every read therefore
 * folds each session first (GROUP BY sessionId) and takes the session's
 * person from the user ANY of its rows named - which is what keeps a funnel
 * whose first step happened before sign-in and whose last happened after
 * it in one piece. That user is read from the events table's projection
 * proj_session_user (sessionUsers, #12241), over a window padded by the
 * longest a session lasts (SESSION_REPLAY_MAX_SESSION_MS) on both sides,
 * so a session that crosses the range's edge gets the same person in every
 * read.
 *
 * Like the part one reads, every statement here is pinned to one project
 * and one application (both bound), binds every value it was given, names
 * its own columns with a `pa` prefix (an alias spelling a physical column
 * would turn a WHERE on that column into a read of the aggregate), and
 * stops with an error - never a partial answer - after
 * INTERACTIVE_READ_TIME_LIMIT. A read that answers rows and their total
 * folds the sessions once, its total the WITH TOTALS row of the same pass
 * (#12251).
 */

const READ_SETTINGS: string = getQuerySettings(INTERACTIVE_READ_TIME_LIMIT);

/* The person of a folded session (paUserKey, paVisitorId), or '' for nobody. */
const PERSON_KEY_SQL: string = `if(paUserKey != '', concat('${PRODUCT_ANALYTICS_IDENTIFIED_PREFIX}', paUserKey), if(paVisitorId != '', concat('${PRODUCT_ANALYTICS_VISITOR_PREFIX}', paVisitorId), ''))`;

/* How far past a range's edges the rows that name a session's user are read. */
const IDENTITY_PAD_MS: number = SESSION_REPLAY_MAX_SESSION_MS;

export interface ProductAnalyticsEventRead extends ProductAnalyticsRange {
  event: ProductAnalyticsEventRef;
  filters: Array<ProductAnalyticsSegmentFilter>;
}

/* ---- Row readers. ---- */

function readNumber(row: JSONObject | undefined, key: string): number {
  if (!row) {
    return 0;
  }

  const parsed: number = Number(row[key]);

  return Number.isFinite(parsed) ? parsed : 0;
}

function readString(row: JSONObject | undefined, key: string): string {
  if (!row) {
    return "";
  }

  const value: unknown = row[key];

  return value === null || value === undefined ? "" : String(value);
}

async function readRows(statement: Statement): Promise<Array<JSONObject>> {
  statement.append(READ_SETTINGS);

  const resultSet: Results =
    await RumProductAnalyticsEventService.executeQuery(statement);

  const response: DbJSONResponse = await resultSet.json<{
    data?: Array<JSONObject>;
  }>();

  return response.data || [];
}

/*
 * A read whose GROUP BY carries WITH TOTALS: its rows, and the totals row
 * ClickHouse computes over every group in the same pass, before ORDER BY
 * and LIMIT cut the rows to a page. Over no rows at all the totals row is
 * there, all zeros.
 */
async function readRowsAndTotals(statement: Statement): Promise<RowsAndTotals> {
  statement.append(READ_SETTINGS);

  const resultSet: Results =
    await RumProductAnalyticsEventService.executeQuery(statement);

  const response: ResponseJSON<JSONObject> = await resultSet.json<JSONObject>();

  return { rows: response.data || [], totals: response.totals };
}

/* ---- Statement pieces. ---- */

function scopeClause(scope: ProductAnalyticsScope): Statement {
  return SQL`projectId = ${{
    type: TableColumnType.ObjectID,
    value: scope.projectId,
  }} AND rumApplicationId = ${{
    type: TableColumnType.ObjectID,
    value: scope.rumApplicationId,
  }}`;
}

function timeWindow(startTime: Date, endTime: Date): Statement {
  return SQL` AND time >= ${{
    type: TableColumnType.DateTime64,
    value: startTime,
  }} AND time <= ${{
    type: TableColumnType.DateTime64,
    value: endTime,
  }}`;
}

function zone(timeZone: string): Statement {
  return SQL`${{ type: TableColumnType.Text, value: timeZone }}`;
}

/*
 * A page view is matched in any spelling of its page (samePathStatement):
 * a row a recorder stored before the ingest wrote one spelling holds
 * "/caf%c3%a9" or "/cafe%CC%81" for the page now stored as "/caf%C3%A9".
 * Any other event is matched by the name it was sent with.
 */
function eventCondition(event: ProductAnalyticsEventRef): Statement {
  const statement: Statement = SQL`kind = ${{
    type: TableColumnType.Text,
    value: event.kind,
  }} AND `;

  if (event.kind === ProductAnalyticsEventKind.Page) {
    statement.append(samePathStatement("name", event.name));
    return statement;
  }

  statement.append(
    SQL`name = ${{
      type: TableColumnType.Text,
      value: event.name,
    }}`,
  );

  return statement;
}

/* What a read groups an event by: a page view by its page's one spelling. */
const EVENT_NAME_KEY_SQL: string = `if(kind = '${ProductAnalyticsEventKind.Page}', ${pathSpellingKeySql("name")}, name)`;

/* What a breakdown by page groups by. */
const PAGE_KEY_SQL: string = pathSpellingKeySql("page");

/* What a field reads off one event row; "" when the event does not carry it. */
export function fieldValueStatement(ref: ProductAnalyticsFieldRef): Statement {
  switch (ref.field) {
    case ProductAnalyticsEventField.DeviceType:
      return SQL`toString(deviceType)`;
    case ProductAnalyticsEventField.Browser:
      return SQL`toString(browserName)`;
    case ProductAnalyticsEventField.OperatingSystem:
      return SQL`toString(osName)`;
    case ProductAnalyticsEventField.Country:
      return SQL`toString(countryCode)`;
    case ProductAnalyticsEventField.AppVersion:
      return SQL`toString(appVersion)`;
    case ProductAnalyticsEventField.Page:
      return SQL`page`;
    case ProductAnalyticsEventField.Property:
      return SQL`properties[${{ type: TableColumnType.Text, value: ref.key }}]`;
    case ProductAnalyticsEventField.UserProperty:
      return SQL`userProperties[${{
        type: TableColumnType.Text,
        value: ref.key,
      }}]`;
    default:
      throw new BadDataException("Unknown product analytics field.");
  }
}

/*
 * " AND <field> = <value>" for every filter of a segment; a page in any
 * of its spellings, as eventCondition matches a page view.
 */
function filtersCondition(
  filters: Array<ProductAnalyticsSegmentFilter>,
): Statement {
  const statement: Statement = SQL``;

  for (const filter of filters) {
    statement.append(" AND ");

    if (filter.field === ProductAnalyticsEventField.Page) {
      statement.append(samePathStatement("page", filter.value));
      continue;
    }

    statement.append(fieldValueStatement(filter));
    statement.append(
      SQL` = ${{ type: TableColumnType.Text, value: filter.value }}`,
    );
  }

  return statement;
}

/* One event of a read, in a window, in a segment: "(kind AND name AND time AND filters)". */
function stepCondition(data: {
  event: ProductAnalyticsEventRef;
  filters: Array<ProductAnalyticsSegmentFilter>;
  startTime: Date;
  endTime: Date;
}): Statement {
  const statement: Statement = SQL`(`;
  statement.append(eventCondition(data.event));
  statement.append(timeWindow(data.startTime, data.endTime));
  statement.append(filtersCondition(data.filters));
  statement.append(")");
  return statement;
}

interface FoldSelector {
  /* What the session collects from each event the condition matches. */
  collect: () => Statement;
  condition: () => Statement;
}

/*
 * The user each session of the scan window named: one row per session that
 * named one, paUserSessionId with paSessionUserKey, the greatest
 * identifiedUserKey of the session's rows (issue #12241).
 *
 * Written as the events table's projection proj_session_user is - the
 * greatest key per session and hour (RumProductAnalyticsEvent) - so
 * ClickHouse answers it from the projection, a row per session and hour,
 * not from every event that names a user. So it reads whole hours: from
 * the one the scan window starts in to the one it ends in. That adds no
 * row of a session the read is about: such a session has an event the
 * read collects, it lasts at most SESSION_REPLAY_MAX_SESSION_MS, the pad
 * on each side of what the read collects, and so all its rows are inside
 * the scan window. A part the projection is not built for yet (an upgrade
 * builds it in the background) is read row by row, to the same answer.
 */
function sessionUsers(data: {
  scope: ProductAnalyticsScope;
  scanStart: Date;
  scanEnd: Date;
}): Statement {
  const statement: Statement = SQL`SELECT sessionId AS paUserSessionId, max(identifiedUserKey) AS paSessionUserKey FROM ${AnalyticsTableName.RumProductAnalyticsEvent} WHERE `;

  statement.append(scopeClause(data.scope));
  statement.append(
    SQL` AND toStartOfHour(time) >= toStartOfHour(${{
      type: TableColumnType.DateTime64,
      value: data.scanStart,
    }}) AND toStartOfHour(time) <= toStartOfHour(${{
      type: TableColumnType.DateTime64,
      value: data.scanEnd,
    }}) GROUP BY sessionId HAVING paSessionUserKey != ''`,
  );

  return statement;
}

/*
 * `sessions` - paSessionId and `columns`, a row per session - with
 * paUserKey: the user the session named (sessionUsers), or '' for one
 * that named nobody. The LEFT join keeps those, and ifNull reads their
 * missing user as '' whether or not the server fills it with NULL
 * (join_use_nulls). sessionUsers has a row per session, so ANY keeps one
 * row of it per key.
 */
function withSessionUsers(data: {
  sessions: Statement;
  columns: Array<string>;
  scope: ProductAnalyticsScope;
  scanStart: Date;
  scanEnd: Date;
}): Statement {
  const statement: Statement = SQL`SELECT paSessionId, ifNull(paSessionUserKey, '') AS paUserKey`;

  for (const column of data.columns) {
    statement.append(`, ${column}`);
  }

  statement.append(" FROM (");
  statement.append(data.sessions);
  statement.append(") AS paSessionRows ANY LEFT JOIN (");
  statement.append(
    sessionUsers({
      scope: data.scope,
      scanStart: data.scanStart,
      scanEnd: data.scanEnd,
    }),
  );
  statement.append(") AS paSessionUserRows ON paSessionId = paUserSessionId");

  return statement;
}

/*
 * One row per session that has an event some selector matches: the
 * session's person parts (paUserKey, from withSessionUsers, and
 * paVisitorId) and, for selector i, the array paS<i> of what it collected.
 *
 * Only the events the selectors match are read, which the table's key -
 * (projectId, rumApplicationId, kind, name, time) - narrows the read to
 * (issue #12241). The rows that name a user used to be read beside them,
 * `AND (identifiedUserKey != '' OR <selector> ...)`, which no key can
 * narrow: a read of one rare event went through every event of the
 * application in the window, and folded every session that named a user.
 *
 * paVisitorId is the matched events' visitor. The person key reads it only
 * for a session that named no user, which has no other rows to take it
 * from, so the person is the same as before.
 */
function foldSessions(data: {
  scope: ProductAnalyticsScope;
  scanStart: Date;
  scanEnd: Date;
  selectors: Array<FoldSelector>;
}): Statement {
  const matched: Statement = SQL`SELECT sessionId AS paSessionId, max(visitorId) AS paVisitorId`;
  const columns: Array<string> = ["paVisitorId"];

  data.selectors.forEach((selector: FoldSelector, index: number): void => {
    matched.append(", groupArrayIf(");
    matched.append(selector.collect());
    matched.append(", ");
    matched.append(selector.condition());
    matched.append(`) AS paS${index}`);
    columns.push(`paS${index}`);
  });

  matched.append(
    SQL` FROM ${AnalyticsTableName.RumProductAnalyticsEvent} WHERE `,
  );
  matched.append(scopeClause(data.scope));
  matched.append(timeWindow(data.scanStart, data.scanEnd));
  matched.append(" AND (");

  data.selectors.forEach((selector: FoldSelector, index: number): void => {
    if (index > 0) {
      matched.append(" OR ");
    }

    matched.append(selector.condition());
  });

  // Every row read is some selector's, so every session has a non-empty paS<i>.
  matched.append(") GROUP BY sessionId");

  return withSessionUsers({
    sessions: matched,
    columns: columns,
    scope: data.scope,
    scanStart: data.scanStart,
    scanEnd: data.scanEnd,
  });
}

/* The folded sessions with their person: paSessionId, paPersonKey and paS<i>. */
function sessionsWithPeople(fold: Statement, selectorCount: number): Statement {
  const statement: Statement = SQL`SELECT paSessionId, `;
  statement.append(`${PERSON_KEY_SQL} AS paPersonKey`);

  for (let index: number = 0; index < selectorCount; index++) {
    statement.append(`, paS${index}`);
  }

  statement.append(" FROM (");
  statement.append(fold);
  statement.append(")");

  return statement;
}

function padded(range: { startTime: Date; endTime: Date }): {
  scanStart: Date;
  scanEnd: Date;
} {
  return {
    scanStart: new Date(range.startTime.getTime() - IDENTITY_PAD_MS),
    scanEnd: new Date(range.endTime.getTime() + IDENTITY_PAD_MS),
  };
}

/* The events of one read, collected as their time (DateTime64), or as `collect`. */
function eventSessions(
  read: ProductAnalyticsEventRead,
  collect?: () => Statement,
): Statement {
  return sessionsWithPeople(
    foldSessions({
      scope: read,
      ...padded(read),
      selectors: [
        {
          collect:
            collect ||
            ((): Statement => {
              return SQL`time`;
            }),
          condition: (): Statement => {
            return stepCondition({
              event: read.event,
              filters: read.filters,
              startTime: read.startTime,
              endTime: read.endTime,
            });
          },
        },
      ],
    }),
    1,
  );
}

/* What a period's first day is, of a DateTime64 or a Date, in a zone. */
function periodStartSql(
  period: ProductAnalyticsRetentionPeriod,
  value: Statement,
  timeZone: string,
): Statement {
  const functionName: string =
    period === ProductAnalyticsRetentionPeriod.Month
      ? "toStartOfMonth"
      : period === ProductAnalyticsRetentionPeriod.Week
        ? "toMonday"
        : "toDate";

  const statement: Statement = SQL``;
  statement.append(`${functionName}(`);
  statement.append(value);
  statement.append(", ");
  statement.append(zone(timeZone));
  statement.append(")");
  return statement;
}

/* Whole periods from one period start (a Date) to another. */
function periodOffsetStatement(
  period: ProductAnalyticsRetentionPeriod,
  from: Statement,
  to: Statement,
): Statement {
  const statement: Statement = SQL``;
  const isWeek: boolean = period === ProductAnalyticsRetentionPeriod.Week;

  if (isWeek) {
    statement.append("intDiv(");
  }

  statement.append(
    period === ProductAnalyticsRetentionPeriod.Month
      ? "dateDiff('month', "
      : "dateDiff('day', ",
  );
  statement.append(from);
  statement.append(", ");
  statement.append(to);
  statement.append(")");

  if (isWeek) {
    statement.append(", 7)");
  }

  return statement;
}

function periodAddFunction(period: ProductAnalyticsRetentionPeriod): string {
  if (period === ProductAnalyticsRetentionPeriod.Month) {
    return "addMonths";
  }

  if (period === ProductAnalyticsRetentionPeriod.Week) {
    return "addWeeks";
  }

  return "addDays";
}

export default class RumProductAnalyticsEventReadService {
  /*
   * The first day (YYYY-MM-DD, in the zone) of every period a range
   * touches, oldest first. A day read of 1 to 3 March is three days, a week
   * read the Mondays of the weeks it touches.
   */
  @CaptureSpan()
  public static async getPeriods(data: {
    startTime: Date;
    endTime: Date;
    timeZone: string;
    period: ProductAnalyticsRetentionPeriod;
  }): Promise<Array<string>> {
    const statement: Statement = SQL`SELECT arrayMap(paN -> toString(`;
    statement.append(`${periodAddFunction(data.period)}(paFirst, paN)), `);
    statement.append("range(toUInt64(greatest(0, ");
    statement.append(
      periodOffsetStatement(data.period, SQL`paFirst`, SQL`paLast`),
    );
    statement.append(") + 1))) AS paPeriods FROM (SELECT ");
    statement.append(
      periodStartSql(
        data.period,
        SQL`${{ type: TableColumnType.DateTime64, value: data.startTime }}`,
        data.timeZone,
      ),
    );
    statement.append(" AS paFirst, ");
    statement.append(
      periodStartSql(
        data.period,
        SQL`${{ type: TableColumnType.DateTime64, value: data.endTime }}`,
        data.timeZone,
      ),
    );
    statement.append(" AS paLast)");

    const row: JSONObject | undefined = (await readRows(statement))[0];
    const periods: unknown = row ? row["paPeriods"] : undefined;

    if (!Array.isArray(periods)) {
      return [];
    }

    return (periods as Array<unknown>).map((value: unknown): string => {
      return String(value);
    });
  }

  /*
   * The events the application sent in a range, the most frequent first,
   * at most PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT, of one kind or of all.
   */
  @CaptureSpan()
  public static async listEventNames(
    request: ProductAnalyticsRange & {
      kind?: ProductAnalyticsEventKind | undefined;
    },
  ): Promise<ProductAnalyticsEventNamesDto> {
    const inRange: () => Statement = (): Statement => {
      return SQL`time >= ${{
        type: TableColumnType.DateTime64,
        value: request.startTime,
      }} AND time <= ${{
        type: TableColumnType.DateTime64,
        value: request.endTime,
      }}`;
    };

    const scan: { scanStart: Date; scanEnd: Date } = padded(request);

    /*
     * Per session and event: how many times it happened in the range and
     * when last, beside the session's visitor. Of one kind, only that
     * kind's events are read, which the table's key narrows the read to
     * (issue #12241); the user each session named comes from
     * withSessionUsers.
     *
     * A page view is one event in every spelling of its page
     * (EVENT_NAME_KEY_SQL): grouped by that, it is named by the least of the
     * spellings it was stored in, and the answer writes that in the page's
     * one spelling (toProductAnalyticsPage).
     */
    const perSessionEvent: Statement = SQL`SELECT sessionId AS paSessionId, toString(kind) AS paRowKind, `;
    perSessionEvent.append(`${EVENT_NAME_KEY_SQL} AS paRowKey`);
    perSessionEvent.append(", min(name) AS paRowName, countIf(");
    perSessionEvent.append(inRange());
    perSessionEvent.append(
      ") AS paRowCount, toUnixTimestamp64Milli(maxIf(time, ",
    );
    perSessionEvent.append(inRange());
    perSessionEvent.append(")) AS paRowLast, max(visitorId) AS paRowVisitorId");
    perSessionEvent.append(
      SQL` FROM ${AnalyticsTableName.RumProductAnalyticsEvent} WHERE `,
    );
    perSessionEvent.append(scopeClause(request));
    perSessionEvent.append(timeWindow(scan.scanStart, scan.scanEnd));

    if (request.kind) {
      perSessionEvent.append(
        SQL` AND kind = ${{
          type: TableColumnType.Text,
          value: request.kind,
        }}`,
      );
    }

    perSessionEvent.append(" GROUP BY sessionId, kind, paRowKey");

    /* Per session that did an event in the range: its visitor and those events. */
    const perSession: Statement = SQL`SELECT paSessionId, max(paRowVisitorId) AS paVisitorId, groupArrayIf((paRowKind, paRowKey, paRowName, paRowCount, paRowLast), paRowCount > 0) AS paItems FROM (`;
    perSession.append(perSessionEvent);
    perSession.append(") GROUP BY paSessionId HAVING notEmpty(paItems)");

    const statement: Statement = SQL`SELECT paKind, min(paName) AS paLabel, toFloat64(sum(paCount)) AS paEvents, toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, toFloat64(max(paLast)) AS paLastSeenAt FROM (SELECT `;
    statement.append(`${PERSON_KEY_SQL} AS paPersonKey`);
    statement.append(
      ", tupleElement(paItem, 1) AS paKind, tupleElement(paItem, 2) AS paKey, tupleElement(paItem, 3) AS paName, tupleElement(paItem, 4) AS paCount, tupleElement(paItem, 5) AS paLast FROM (",
    );
    statement.append(
      withSessionUsers({
        sessions: perSession,
        columns: ["paVisitorId", "paItems"],
        scope: request,
        scanStart: scan.scanStart,
        scanEnd: scan.scanEnd,
      }),
    );
    statement.append(
      ") ARRAY JOIN paItems AS paItem) GROUP BY paKind, paKey ORDER BY paEvents DESC, paKind ASC, paLabel ASC",
    );
    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT + 1,
      }}`,
    );

    const [rows, dataStartedAt]: [Array<JSONObject>, number | null] =
      await Promise.all([readRows(statement), this.getDataStartedAt(request)]);

    const events: Array<ProductAnalyticsEventNameDto> = [];

    for (const row of rows.slice(0, PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT)) {
      const kind: string = readString(row, "paKind");

      if (!isProductAnalyticsEventKind(kind)) {
        continue;
      }

      const name: string = readString(row, "paLabel");

      events.push({
        kind: kind,
        name:
          kind === ProductAnalyticsEventKind.Page
            ? toProductAnalyticsPage(name)
            : name,
        events: readNumber(row, "paEvents"),
        users: readNumber(row, "paUsers"),
        lastSeenAt: readNumber(row, "paLastSeenAt"),
      });
    }

    return {
      events: events,
      hasMore: rows.length > PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT,
      dataStartedAt: dataStartedAt,
    };
  }

  /*
   * When the earliest session the events table still keeps started, or
   * null: every recorder sends a session's start first, so only the
   * session starts are read.
   *
   * A session start's name is always '' (the ingest names none), so kind
   * and name fix the table's key down to the time: read in order,
   * ClickHouse stops at the first granule of each part, where counting the
   * rows read every session start the application has kept (#12251). Kept
   * per application once there is one (hasDataStarted).
   *
   * It is ordered by the whole key, not by the time alone. The new query
   * analyzer rewrites name = '' as empty(name)
   * (optimize_empty_string_comparisons), which no longer fixes the name
   * for reading in order, and ORDER BY time read every session start
   * again. The key's own order needs nothing fixed, under either analyzer.
   */
  @CaptureSpan()
  public static async getDataStartedAt(
    scope: ProductAnalyticsScope,
  ): Promise<number | null> {
    const kept: JSONObject = await keptForApplication<JSONObject>({
      namespace: "rum-product-analytics-event-data-started-at",
      scope: scope,
      work: async (): Promise<JSONObject> => {
        const statement: Statement = SQL`SELECT toFloat64(toUnixTimestamp64Milli(time)) AS paFirst FROM ${AnalyticsTableName.RumProductAnalyticsEvent} WHERE `;
        statement.append(scopeClause(scope));
        statement.append(
          SQL` AND kind = ${{
            type: TableColumnType.Text,
            value: ProductAnalyticsEventKind.Session,
          }}`,
        );
        statement.append(
          " AND name = '' ORDER BY projectId, rumApplicationId, kind, name, time LIMIT 1",
        );

        const row: JSONObject | undefined = (await readRows(statement))[0];

        return { dataStartedAt: row ? readNumber(row, "paFirst") : null };
      },
      shouldCache: hasDataStarted,
    });

    return hasDataStarted(kept) ? (kept["dataStartedAt"] as number) : null;
  }

  /*
   * One event day by day in the reader's zone - how many times it
   * happened and how many people did it - with every day of the range
   * there, and the range's totals (people over the range, not a sum of
   * days), from the same pass (WITH TOTALS).
   *
   * Each session's events are joined out with their position in it:
   * position 1 is one row per session, so paSessions, the rows at position
   * 1, totals the sessions. On a day row it counts only the sessions whose
   * first event fell that day, and is not read there.
   */
  @CaptureSpan()
  public static async getEventTrend(
    request: ProductAnalyticsEventRead & { timeZone: string },
  ): Promise<ProductAnalyticsEventTrendDto> {
    const byDay: Statement = SQL`SELECT toString(toDate(paTime, `;
    byDay.append(zone(request.timeZone));
    byDay.append(
      ")) AS paDayText, toFloat64(count()) AS paEvents, toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, toFloat64(countIf(paEventPosition = 1)) AS paSessions FROM (",
    );
    byDay.append(eventSessions(request));
    byDay.append(
      ") ARRAY JOIN paS0 AS paTime, arrayEnumerate(paS0) AS paEventPosition GROUP BY paDayText WITH TOTALS",
    );

    const [days, answer]: [Array<string>, RowsAndTotals] = await Promise.all([
      this.getPeriods({
        startTime: request.startTime,
        endTime: request.endTime,
        timeZone: request.timeZone,
        period: ProductAnalyticsRetentionPeriod.Day,
      }),
      readRowsAndTotals(byDay),
    ]);

    const counted: Map<string, JSONObject> = new Map<string, JSONObject>();

    for (const row of answer.rows) {
      counted.set(readString(row, "paDayText"), row);
    }

    return {
      timeZone: request.timeZone,
      days: days.map((day: string): ProductAnalyticsEventTrendDayDto => {
        const row: JSONObject | undefined = counted.get(day);

        return {
          day: day,
          events: readNumber(row, "paEvents"),
          users: readNumber(row, "paUsers"),
        };
      }),
      totalEvents: readNumber(answer.totals, "paEvents"),
      totalUsers: readNumber(answer.totals, "paUsers"),
      totalSessions: readNumber(answer.totals, "paSessions"),
    };
  }

  /*
   * One event by one field - what the session ran on, where, the page, one
   * of the event's properties or one of its user properties - the most
   * frequent values first, at most `limit`. A person who did the event with
   * two values counts on both rows, so the people column does not add up
   * to the total, which comes back as well, from the same pass (WITH
   * TOTALS): every event of the range and everyone who did it.
   */
  @CaptureSpan()
  public static async getEventBreakdown(
    request: ProductAnalyticsEventRead & {
      breakdown: ProductAnalyticsFieldRef;
      limit: number;
    },
  ): Promise<ProductAnalyticsEventBreakdownDto> {
    /*
     * A page is one row in every spelling it was stored in: each event
     * collects its page's key (PAGE_KEY_SQL) with the page, the rows are
     * grouped by the key, and each is named by the least of its spellings,
     * which the answer writes in the page's one spelling.
     */
    const isPage: boolean =
      request.breakdown.field === ProductAnalyticsEventField.Page;

    const rows: Statement = SQL`SELECT `;
    rows.append(isPage ? "min(tupleElement(paItem, 2)) AS paValue" : "paValue");
    rows.append(
      ", toFloat64(count()) AS paEvents, toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers FROM (",
    );
    rows.append(
      eventSessions(request, (): Statement => {
        if (isPage) {
          const collected: Statement = SQL`(`;
          collected.append(PAGE_KEY_SQL);
          collected.append(", page)");
          return collected;
        }

        return fieldValueStatement(request.breakdown);
      }),
    );
    rows.append(
      isPage
        ? ") ARRAY JOIN paS0 AS paItem GROUP BY tupleElement(paItem, 1)"
        : ") ARRAY JOIN paS0 AS paValue GROUP BY paValue",
    );
    rows.append(" WITH TOTALS");
    rows.append(
      SQL` ORDER BY paEvents DESC, paUsers DESC, paValue ASC LIMIT ${{
        type: TableColumnType.Number,
        value: request.limit + 1,
      }}`,
    );

    const answer: RowsAndTotals = await readRowsAndTotals(rows);
    const valueRows: Array<JSONObject> = answer.rows;

    return {
      field: request.breakdown.field,
      key: request.breakdown.key,
      rows: valueRows
        .slice(0, request.limit)
        .map((row: JSONObject): ProductAnalyticsEventBreakdownRowDto => {
          const value: string = readString(row, "paValue");

          return {
            value: isPage ? toProductAnalyticsPage(value) : value,
            events: readNumber(row, "paEvents"),
            users: readNumber(row, "paUsers"),
          };
        }),
      hasMore: valueRows.length > request.limit,
      totalEvents: readNumber(answer.totals, "paEvents"),
      totalUsers: readNumber(answer.totals, "paUsers"),
    };
  }

  /*
   * The property keys one event carried in a range, and the user property
   * keys, the most used first: what its breakdown and segments offer.
   */
  @CaptureSpan()
  public static async getEventProperties(
    request: ProductAnalyticsRange & { event: ProductAnalyticsEventRef },
  ): Promise<ProductAnalyticsEventPropertiesDto> {
    const keysOf: (column: "properties" | "userProperties") => Statement = (
      column: "properties" | "userProperties",
    ): Statement => {
      const statement: Statement = SQL`SELECT paKey, toFloat64(count()) AS paCount FROM `;
      statement.append(SQL`${AnalyticsTableName.RumProductAnalyticsEvent}`);
      statement.append(` ARRAY JOIN mapKeys(${column}) AS paKey WHERE `);
      statement.append(scopeClause(request));
      statement.append(" AND ");
      statement.append(eventCondition(request.event));
      statement.append(timeWindow(request.startTime, request.endTime));
      statement.append(
        SQL` GROUP BY paKey ORDER BY paCount DESC, paKey ASC LIMIT ${{
          type: TableColumnType.Number,
          value: PRODUCT_ANALYTICS_PROPERTY_KEYS_LIMIT,
        }}`,
      );
      return statement;
    };

    const [propertyRows, userPropertyRows]: [
      Array<JSONObject>,
      Array<JSONObject>,
    ] = await Promise.all([
      readRows(keysOf("properties")),
      readRows(keysOf("userProperties")),
    ]);

    const toKeys: (rows: Array<JSONObject>) => Array<string> = (
      rows: Array<JSONObject>,
    ): Array<string> => {
      return rows
        .map((row: JSONObject): string => {
          return readString(row, "paKey");
        })
        .filter((key: string): boolean => {
          return key.length > 0;
        });
    };

    return {
      propertyKeys: toKeys(propertyRows),
      userPropertyKeys: toKeys(userPropertyRows),
    };
  }

  /*
   * A funnel: of the people who did the first step in the range, how many
   * then did each next step in order, each within `windowMs` of their first
   * step (so the later steps may fall after the range, up to `now`).
   *
   * For every person, each of their first PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS
   * first-step times starts a chain; each next step is the earliest time of
   * that step after the previous one (strictly after when the two steps are
   * the same event, so one event never counts twice) and inside the window.
   * The person's chain is the one that got furthest, the earliest of those
   * on a tie, and the times between its steps are what the medians read.
   */
  @CaptureSpan()
  public static async getFunnel(
    request: ProductAnalyticsRange & {
      steps: Array<ProductAnalyticsEventRef>;
      filters: Array<ProductAnalyticsSegmentFilter>;
      windowMs: number;
      now: Date;
    },
  ): Promise<ProductAnalyticsFunnelDto> {
    const stepCount: number = request.steps.length;
    const laterEnd: Date = new Date(
      Math.max(
        request.endTime.getTime(),
        Math.min(
          request.endTime.getTime() + request.windowMs,
          request.now.getTime(),
        ),
      ),
    );

    const selectors: Array<FoldSelector> = request.steps.map(
      (step: ProductAnalyticsEventRef, index: number): FoldSelector => {
        return {
          collect: (): Statement => {
            return SQL`toUnixTimestamp64Milli(time)`;
          },
          condition: (): Statement => {
            return stepCondition({
              event: step,
              filters: request.filters,
              startTime: request.startTime,
              endTime: index === 0 ? request.endTime : laterEnd,
            });
          },
        };
      },
    );

    const fold: Statement = foldSessions({
      scope: request,
      ...padded({ startTime: request.startTime, endTime: laterEnd }),
      selectors: selectors,
    });

    /* Per person: the first step's earliest times, and every later step's times. */
    const perPerson: Statement = SQL`SELECT paPersonKey, arraySlice(arraySort(groupArrayArray(paS0)), 1, `;
    perPerson.append(
      SQL`${{
        type: TableColumnType.Number,
        value: PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS,
      }}) AS paStarts`,
    );

    for (let index: number = 1; index < stepCount; index++) {
      perPerson.append(
        `, arraySort(groupArrayArray(paS${index})) AS paAll${index}`,
      );
    }

    perPerson.append(" FROM (");
    perPerson.append(sessionsWithPeople(fold, stepCount));
    perPerson.append(
      ") WHERE paPersonKey != '' GROUP BY paPersonKey HAVING notEmpty(paStarts)",
    );

    /* Only the later times after the first start can be used: keep the first of those. */
    const bounded: Statement = SQL`SELECT paStarts`;

    for (let index: number = 1; index < stepCount; index++) {
      bounded.append(
        `, arraySlice(arrayFilter(paX -> paX >= paStarts[1], paAll${index}), 1, `,
      );
      bounded.append(
        SQL`${{
          type: TableColumnType.Number,
          value: PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP,
        }}`,
      );
      bounded.append(`) AS paT${index}`);
    }

    bounded.append(" FROM (");
    bounded.append(perPerson);
    bounded.append(")");

    /*
     * The chains: paC<k> is, for every start, the time of step k on the
     * chain from it, or 0 where the chain stopped before step k.
     */
    const chains: Statement = SQL`SELECT paStarts`;
    const windowParam: () => Statement = (): Statement => {
      return SQL`${{ type: TableColumnType.BigNumber, value: request.windowMs }}`;
    };

    for (let index: number = 1; index < stepCount; index++) {
      const comparison: string = isSameProductAnalyticsEvent(
        request.steps[index] as ProductAnalyticsEventRef,
        request.steps[index - 1] as ProductAnalyticsEventRef,
      )
        ? ">"
        : ">=";

      if (index === 1) {
        chains.append(
          `, arrayMap(paS -> arrayFirst(paX -> paX ${comparison} paS AND paX <= paS + `,
        );
        chains.append(windowParam());
        chains.append(", paT1), paStarts) AS paC1");
      } else {
        chains.append(
          `, arrayMap((paS, paP) -> if(paP = 0, 0, arrayFirst(paX -> paX ${comparison} paP AND paX <= paS + `,
        );
        chains.append(windowParam());
        chains.append(
          `, paT${index})), paStarts, paC${index - 1}) AS paC${index}`,
        );
      }
    }

    chains.append(" FROM (");
    chains.append(bounded);
    chains.append(")");

    /* Per person: how far their best chain got, and the times between its steps. */
    const chainArguments: Array<string> = [];
    const chainLambdaArguments: Array<string> = [];
    const chainSteps: Array<string> = [];

    for (let index: number = 1; index < stepCount; index++) {
      chainArguments.push(`paC${index}`);
      chainLambdaArguments.push(`paV${index}`);
      chainSteps.push(`(paV${index} != 0)`);
    }

    const lambdaArguments: string =
      chainLambdaArguments.length === 1
        ? (chainLambdaArguments[0] as string)
        : `(${chainLambdaArguments.join(", ")})`;
    const levels: string = `arrayMap(${lambdaArguments} -> toUInt8(1 + ${chainSteps.join(" + ")}), ${chainArguments.join(", ")})`;

    const best: Statement = SQL`SELECT paLevel`;

    for (let index: number = 1; index < stepCount; index++) {
      const previous: string =
        index === 1 ? "paStarts[paBest]" : `paC${index - 1}[paBest]`;
      best.append(`, paC${index}[paBest] - ${previous} AS paD${index}`);
    }

    best.append(
      ` FROM (SELECT *, arrayMax(paLevels) AS paLevel, indexOf(paLevels, paLevel) AS paBest FROM (SELECT *, ${levels} AS paLevels FROM (`,
    );
    best.append(chains);
    best.append(")))");

    const columns: Array<string> = [];

    for (let index: number = 0; index < stepCount; index++) {
      columns.push(
        `toFloat64(countIf(paLevel >= ${index + 1})) AS paPeople${index}`,
      );

      if (index > 0) {
        columns.push(
          `toFloat64(ifNotFinite(quantileIf(0.5)(paD${index}, paLevel >= ${index + 1}), 0)) AS paMedian${index}`,
        );
      }
    }

    const statement: Statement = SQL`SELECT `;
    statement.append(columns.join(", "));
    statement.append(" FROM (");
    statement.append(best);
    statement.append(")");

    const row: JSONObject | undefined = (await readRows(statement))[0];

    const people: Array<number> = request.steps.map(
      (_step: ProductAnalyticsEventRef, index: number): number => {
        return readNumber(row, `paPeople${index}`);
      },
    );
    const firstPeople: number = people[0] || 0;

    return {
      windowMs: request.windowMs,
      steps: request.steps.map(
        (
          step: ProductAnalyticsEventRef,
          index: number,
        ): ProductAnalyticsFunnelStepDto => {
          const reached: number = people[index] || 0;
          const previous: number =
            index === 0 ? reached : people[index - 1] || 0;

          return {
            kind: step.kind,
            name: step.name,
            people: reached,
            conversionFromStart: firstPeople > 0 ? reached / firstPeople : 0,
            conversionFromPrevious:
              index === 0 ? 1 : previous > 0 ? reached / previous : 0,
            droppedOff: index === 0 ? 0 : Math.max(0, previous - reached),
            medianMsFromPrevious:
              index === 0 || reached === 0
                ? null
                : Math.round(readNumber(row, `paMedian${index}`)),
          };
        },
      ),
    };
  }

  /*
   * Retention: people grouped by the first period of the range in which
   * they did the start event (their cohort), and for each period from the
   * cohort's on, how many of them did the return event in it - at or after
   * their first start event. A period that begins after the range's end is
   * null, not 0: nobody could have come back in it yet.
   */
  @CaptureSpan()
  public static async getRetention(
    request: ProductAnalyticsRange & {
      startEvent: ProductAnalyticsEventRef;
      returnEvent: ProductAnalyticsEventRef;
      filters: Array<ProductAnalyticsSegmentFilter>;
      period: ProductAnalyticsRetentionPeriod;
      timeZone: string;
    },
  ): Promise<ProductAnalyticsRetentionDto> {
    const periods: Array<string> = await this.getPeriods({
      startTime: request.startTime,
      endTime: request.endTime,
      timeZone: request.timeZone,
      period: request.period,
    });

    const maxCohorts: number =
      PRODUCT_ANALYTICS_RETENTION_MAX_COHORTS[request.period];

    if (periods.length > maxCohorts) {
      throw new BadDataException(
        `A ${request.period} retention read covers at most ${maxCohorts} ${request.period}s. Choose a shorter range or a longer period.`,
      );
    }

    const fold: Statement = foldSessions({
      scope: request,
      ...padded(request),
      selectors: [request.startEvent, request.returnEvent].map(
        (event: ProductAnalyticsEventRef): FoldSelector => {
          return {
            collect: (): Statement => {
              return SQL`toUnixTimestamp64Milli(time)`;
            },
            condition: (): Statement => {
              return stepCondition({
                event: event,
                filters: request.filters,
                startTime: request.startTime,
                endTime: request.endTime,
              });
            },
          };
        },
      ),
    });

    const perPerson: Statement = SQL`SELECT paPersonKey, arrayMin(groupArrayArray(paS0)) AS paFirstStart, groupArrayArray(paS1) AS paReturns FROM (`;
    perPerson.append(sessionsWithPeople(fold, 2));
    perPerson.append(
      ") WHERE paPersonKey != '' GROUP BY paPersonKey HAVING notEmpty(groupArrayArray(paS0))",
    );

    /*
     * Per person: the cohort (-1) and the offset of every period they did
     * the return event in, at or after their first start event.
     */
    const cohorts: Statement = SQL`SELECT toString(paCohort) AS paCohortText, arrayConcat([-1], arrayDistinct(arrayMap(paT -> toInt64(`;
    cohorts.append(
      periodOffsetStatement(
        request.period,
        SQL`paCohort`,
        periodStartSql(
          request.period,
          SQL`fromUnixTimestamp64Milli(paT)`,
          request.timeZone,
        ),
      ),
    );
    cohorts.append(
      "), arrayFilter(paT -> paT >= paFirstStart, paReturns)))) AS paOffsets FROM (SELECT paPersonKey, paFirstStart, paReturns, ",
    );
    cohorts.append(
      periodStartSql(
        request.period,
        SQL`fromUnixTimestamp64Milli(paFirstStart)`,
        request.timeZone,
      ),
    );
    cohorts.append(" AS paCohort FROM (");
    cohorts.append(perPerson);
    cohorts.append("))");

    const statement: Statement = SQL`SELECT paCohortText, toInt64(paOffset) AS paOffsetValue, toFloat64(count()) AS paPeople FROM (`;
    statement.append(cohorts);
    statement.append(
      ") ARRAY JOIN paOffsets AS paOffset GROUP BY paCohortText, paOffsetValue",
    );

    const rows: Array<JSONObject> = await readRows(statement);

    const counts: Map<string, Map<number, number>> = new Map<
      string,
      Map<number, number>
    >();

    for (const row of rows) {
      const cohort: string = readString(row, "paCohortText");
      const offset: number = readNumber(row, "paOffsetValue");
      const byOffset: Map<number, number> =
        counts.get(cohort) || new Map<number, number>();
      byOffset.set(offset, readNumber(row, "paPeople"));
      counts.set(cohort, byOffset);
    }

    return {
      period: request.period,
      timeZone: request.timeZone,
      cohorts: periods.map(
        (start: string, index: number): ProductAnalyticsRetentionCohortDto => {
          const byOffset: Map<number, number> | undefined = counts.get(start);
          const returning: Array<number | null> = [];

          for (let offset: number = 0; offset < periods.length; offset++) {
            returning.push(
              index + offset < periods.length
                ? byOffset?.get(offset) || 0
                : null,
            );
          }

          return {
            start: start,
            people: byOffset?.get(-1) || 0,
            returning: returning,
          };
        },
      ),
    };
  }
}
