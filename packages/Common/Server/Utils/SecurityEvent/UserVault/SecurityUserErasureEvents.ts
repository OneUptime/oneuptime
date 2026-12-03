import { ResponseJSON } from "@clickhouse/client";
import SecurityEventService from "../../../Services/SecurityEventService";
import {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import {
  getStorageTableName,
  onClusterClause,
} from "../../AnalyticsDatabase/ClusterConfig";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { SECURITY_REQUEST_ATTRIBUTES } from "../../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import { SCRUB_HASH_TOKEN_PATTERN } from "../../../../Types/Telemetry/ScrubHashTokenFormat";
import {
  ERASED_USER_ATTRIBUTES,
  HASHED_USER_ATTRIBUTES,
  SCRUBBED_USER_ATTRIBUTES,
  SCRUBBED_USER_ROLES,
  ScrubbedUserRole,
  USER_ERASED_ON_REQUEST,
  USER_HIDDEN_BY_SCRUB_RULE,
} from "../../../../Utils/SecurityEvent/ScrubbedUser";

/*
 * THE EVENTS AN ERASURE PUTS THE TOKEN BACK IN (#10908).
 *
 * When a scan named an event's user by the user vault, it kept what the
 * Hash rule left beside the user, in oneuptime.<role>_user_hashed_as
 * (ScrubbedUser.nameHashedEventUser). That is how an erasure finds the
 * events the vault named a person in, by their tokens alone, and puts each
 * back as it would have been stored had the vault never known them:
 *
 *   - the user (principalUser or targetUser) is what the rule left again;
 *   - among the observables, the token takes the user's place;
 *   - the request's user (enduser.id) too, when it was the user;
 *   - the marker says a scrub rule hid the user, with what it left, as it
 *     did before the vault named them; what the rule left is no longer
 *     kept beside a user, since the event names nobody; and
 *     oneuptime.<role>_user_erased says an erasure request did this.
 *
 * Everything else about the event stays: it is still a record of what
 * happened, a Hash token still stands for one account (rules still count
 * it as one), and no playbook ever acts on a token.
 *
 * Every statement names the project, the tokens and attribute keys only,
 * never the person: ClickHouse keeps a mutation's command (system.mutations,
 * and Keeper's copy of the queued DDL) and a query with its parameters
 * filled in (system.query_log) long after they ran.
 *
 * The update is a mutation on the local table, ON CLUSTER, as every write
 * to an analytics table that already holds rows is
 * (AnalyticsDatabaseService.toDeleteStatement); a lightweight UPDATE cannot
 * run ON CLUSTER either. It matches only events that still keep a token
 * beside a user, so running it again changes nothing.
 */

// The most pairs one read of named users returns, for each role.
export const MAX_NAMED_PAIRS_PER_ROLE: number = 1000;

/*
 * The most hours one read of how many events happened in each hour returns
 * (#12590): past them, a check reads on from the last.
 */
export const MAX_EVENT_HOURS_PER_READ: number = 10000;

const HOUR_MS: number = 60 * 60 * 1000;

/*
 * A stretch of a project's events, by when they happened (#12590): from
 * `fromMs` on, up to `toMs` and not including it, in milliseconds since the
 * epoch. Null for no bound: a stretch with neither is every event.
 */
export interface SecurityEventsStretch {
  fromMs: number | null;
  toMs: number | null;
}

// How many of a project's events happened in one hour, from its start in milliseconds since the epoch.
export interface SecurityEventsHour {
  startMs: number;
  events: number;
}

// The hours a project's events happened in, from a time on, in order.
export interface SecurityEventsByHour {
  hours: Array<SecurityEventsHour>;
  // Whether `hours` holds every hour with an event from that time on, not only the first MAX_EVENT_HOURS_PER_READ.
  isComplete: boolean;
}

// Milliseconds since the epoch, as the nanoseconds an event's time is compared in.
function nanosecondsOf(milliseconds: number): {
  type: TableColumnType;
  value: string;
} {
  return {
    type: TableColumnType.BigNumber,
    value: (BigInt(Math.trunc(milliseconds)) * BigInt(1000000)).toString(),
  };
}

// A stretch's bounds on when an event happened, to go on a WHERE: none for a bound it does not have.
export function appendEventsStretch(
  statement: Statement,
  stretch: SecurityEventsStretch | null | undefined,
): Statement {
  if (stretch && stretch.fromMs !== null) {
    statement.append(
      SQL` AND time >= fromUnixTimestamp64Nano(${nanosecondsOf(stretch.fromMs)})`,
    );
  }

  if (stretch && stretch.toMs !== null) {
    statement.append(
      SQL` AND time < fromUnixTimestamp64Nano(${nanosecondsOf(stretch.toMs)})`,
    );
  }

  return statement;
}

// The hours of a read by hour that end after `fromMs`, in order.
function hoursFrom(
  byHour: SecurityEventsByHour,
  fromMs: number | null,
): Array<SecurityEventsHour> {
  return byHour.hours
    .filter((hour: SecurityEventsHour): boolean => {
      return fromMs === null || hour.startMs + HOUR_MS > fromMs;
    })
    .sort((a: SecurityEventsHour, b: SecurityEventsHour): number => {
      return a.startMs - b.startMs;
    });
}

/*
 * Whether a read by hour can plan the stretch from `fromMs`: it found every
 * hour, or has one left from there. One that stopped at its limit before
 * `fromMs` is read again from there first.
 */
export function canPlanStretchFrom(
  byHour: SecurityEventsByHour,
  fromMs: number | null,
): boolean {
  return byHour.isComplete || hoursFrom(byHour, fromMs).length > 0;
}

/*
 * The next stretch of a project's events a check (#12590) or a tell
 * (#12609) reads: from
 * `fromMs`, as many of the hours `byHour` read as hold at most `maxEvents`
 * events between them - one at least, whatever it holds - up to the next
 * hour with an event. Once it takes the last hour of a read that found
 * every one, it has no end, so an event written since that read is in it,
 * whenever it happened. Each stretch starts where the last one ended, so
 * the stretches of a check leave out no time.
 */
export function planEventsStretch(data: {
  fromMs: number | null;
  byHour: SecurityEventsByHour;
  maxEvents: number;
}): SecurityEventsStretch {
  const hours: Array<SecurityEventsHour> = hoursFrom(data.byHour, data.fromMs);
  let events: number = 0;
  let index: number = 0;

  while (
    index < hours.length &&
    (index === 0 || events + hours[index]!.events <= data.maxEvents)
  ) {
    events += hours[index]!.events;
    index++;
  }

  if (index < hours.length) {
    return { fromMs: data.fromMs, toMs: hours[index]!.startMs };
  }

  if (hours.length === 0 || data.byHour.isComplete) {
    return { fromMs: data.fromMs, toMs: null };
  }

  // The read stopped at its limit: the stretch ends with its last hour, and the next reads on from there.
  return {
    fromMs: data.fromMs,
    toMs: hours[hours.length - 1]!.startMs + HOUR_MS,
  };
}

// A user the vault named, and what the Hash rule had left in their place.
export interface SecurityUserErasurePair {
  // As the events name the user: "alice@example.com", or "auth0|alice@example.com".
  named: string;
  // What the rule left: "[HASHED:...]", or "auth0|[HASHED:...]".
  hashed: string;
}

// The column of an event's user of a role.
export function getEventUserColumn(role: ScrubbedUserRole): string {
  return role === ScrubbedUserRole.Principal ? "principalUser" : "targetUser";
}

function readText(value: JSONValue | undefined): string {
  return typeof value === "string" ? value : "";
}

function erasableTokens(tokens: ReadonlyArray<string>): Array<string> {
  return Array.from(
    new Set<string>(
      tokens.filter((token: string): boolean => {
        return SCRUB_HASH_TOKEN_PATTERN.test(token);
      }),
    ),
  );
}

function text(value: string): { type: TableColumnType; value: string } {
  return { type: TableColumnType.Text, value };
}

function databaseName(): string {
  if (!SecurityEventService.database) {
    SecurityEventService.useDefaultDatabase();
  }

  return SecurityEventService.database.getDatasourceOptions().database!;
}

function eventsTable(): string {
  return `${databaseName()}.${SecurityEventService.model.tableName}`;
}

export default class SecurityUserErasureEvents {
  /*
   * Whether an event's what-the-rule-left of a role holds one of the
   * tokens: a token is a distinctive 25 characters, so finding it in the
   * text is finding it.
   */
  private static holdsToken(data: {
    statement: Statement;
    role: ScrubbedUserRole;
    tokens: Array<string>;
  }): Statement {
    return data.statement.append(
      SQL`multiSearchAny(attributes[${text(HASHED_USER_ATTRIBUTES[data.role])}], ${{
        type: TableColumnType.Text,
        value: new Includes(data.tokens),
      }})`,
    );
  }

  /*
   * The users the vault named in a project's events of a role, from its
   * tokens: in every event, or in a stretch of them (a tell's, #12609).
   */
  public static toNamedPairsStatement(data: {
    projectId: ObjectID;
    role: ScrubbedUserRole;
    tokens: Array<string>;
    stretch?: SecurityEventsStretch | undefined;
  }): Statement {
    const statement: Statement = SQL`SELECT `;
    statement.append(getEventUserColumn(data.role));
    statement.append(
      SQL` AS named, attributes[${text(HASHED_USER_ATTRIBUTES[data.role])}] AS hashed FROM `,
    );
    statement.append(eventsTable());
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}`,
    );
    appendEventsStretch(statement, data.stretch);
    statement.append(" AND ");
    this.holdsToken({ statement, role: data.role, tokens: data.tokens });
    statement.append(
      ` GROUP BY named, hashed ORDER BY named, hashed LIMIT ${MAX_NAMED_PAIRS_PER_ROLE}`,
    );

    return statement;
  }

  /*
   * Who the vault named in a project's events, from its tokens, and what
   * the rule left in each one's place: what an erasure takes the person out
   * of Postgres by, where the events' users were copied. In every event, or
   * in a stretch of them (a tell's, #12609).
   */
  public static async findNamedPairs(data: {
    projectId: ObjectID;
    tokens: ReadonlyArray<string>;
    stretch?: SecurityEventsStretch | undefined;
    // How the reads are sent: on the migration pool with no time limit, unless the caller says (a tell's, #12609).
    executeOptions?: ClickhouseExecuteOptions | undefined;
  }): Promise<Array<SecurityUserErasurePair>> {
    const tokens: Array<string> = erasableTokens(data.tokens);
    const pairs: Map<string, SecurityUserErasurePair> = new Map();

    if (tokens.length === 0) {
      return [];
    }

    for (const role of SCRUBBED_USER_ROLES) {
      const result: Results = await SecurityEventService.executeQuery(
        this.toNamedPairsStatement({
          projectId: data.projectId,
          role,
          tokens,
          stretch: data.stretch,
        }),
        data.executeOptions || MigrationExecuteOptions,
      );
      const response: ResponseJSON<JSONObject> =
        await result.json<JSONObject>();

      for (const row of (response.data || []) as Array<JSONObject>) {
        const named: string = readText(row["named"]).trim();
        const hashed: string = readText(row["hashed"]).trim();

        if (named && hashed && named !== hashed) {
          pairs.set(`${named}\u0000${hashed}`, { named, hashed });
        }
      }
    }

    return Array.from(pairs.values());
  }

  /*
   * How many of a project's events the vault named a user in from its
   * tokens: every event, or a stretch of them (a check's, #12590).
   */
  public static toCountEventsStatement(data: {
    projectId: ObjectID;
    tokens: Array<string>;
    stretch?: SecurityEventsStretch | undefined;
  }): Statement {
    const statement: Statement = SQL`SELECT count() AS namedEvents FROM `;
    statement.append(eventsTable());
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}`,
    );
    appendEventsStretch(statement, data.stretch);
    statement.append(" AND (");

    SCRUBBED_USER_ROLES.forEach(
      (role: ScrubbedUserRole, index: number): void => {
        if (index > 0) {
          statement.append(" OR ");
        }

        this.holdsToken({ statement, role, tokens: data.tokens });
      },
    );

    statement.append(")");

    return statement;
  }

  public static async countNamedEvents(data: {
    projectId: ObjectID;
    tokens: ReadonlyArray<string>;
    // Every event when none is given.
    stretch?: SecurityEventsStretch | undefined;
    /*
     * How the read is sent: on the migration pool with no time limit,
     * unless the caller says (a check's or a tell's time limit, #12246,
     * #12609).
     */
    executeOptions?: ClickhouseExecuteOptions | undefined;
  }): Promise<number> {
    const tokens: Array<string> = erasableTokens(data.tokens);

    if (tokens.length === 0) {
      return 0;
    }

    const result: Results = await SecurityEventService.executeQuery(
      this.toCountEventsStatement({
        projectId: data.projectId,
        tokens,
        stretch: data.stretch,
      }),
      data.executeOptions || MigrationExecuteOptions,
    );
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();
    const row: JSONObject | undefined = (response.data || [])[0] as
      | JSONObject
      | undefined;

    return Number(row?.["namedEvents"] || 0) || 0;
  }

  /*
   * How many of a project's events happened in each hour, from `fromMs` on,
   * the first `limit` hours with any (#12590): what a check and a tell
   * (#12609) plan their stretches by. Reads when the events happened, and
   * nothing else of them.
   */
  public static toEventsByHourStatement(data: {
    projectId: ObjectID;
    fromMs: number | null;
    limit: number;
  }): Statement {
    const statement: Statement = SQL`SELECT `;

    statement.append(
      `intDiv(toUnixTimestamp64Milli(time), ${HOUR_MS}) AS eventsHour, count() AS hourEvents FROM `,
    );
    statement.append(eventsTable());
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}`,
    );
    appendEventsStretch(statement, { fromMs: data.fromMs, toMs: null });
    statement.append(
      SQL` GROUP BY eventsHour ORDER BY eventsHour LIMIT ${{
        type: TableColumnType.Number,
        value: Math.max(1, Math.trunc(data.limit)),
      }}`,
    );

    return statement;
  }

  public static async countEventsByHour(data: {
    projectId: ObjectID;
    fromMs: number | null;
    // How the read is sent: a check's or a tell's time limit (#12246, #12609).
    executeOptions?: ClickhouseExecuteOptions | undefined;
    limit?: number | undefined;
  }): Promise<SecurityEventsByHour> {
    const limit: number = Math.max(
      1,
      Math.trunc(data.limit ?? MAX_EVENT_HOURS_PER_READ),
    );
    const result: Results = await SecurityEventService.executeQuery(
      this.toEventsByHourStatement({
        projectId: data.projectId,
        fromMs: data.fromMs,
        limit,
      }),
      data.executeOptions || MigrationExecuteOptions,
    );
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();
    const rows: Array<JSONObject> = (response.data || []) as Array<JSONObject>;
    const hours: Array<SecurityEventsHour> = [];

    for (const row of rows) {
      const hour: number = Number(row["eventsHour"]);
      const events: number = Number(row["hourEvents"]);

      if (Number.isFinite(hour) && Number.isFinite(events) && events > 0) {
        hours.push({ startMs: hour * HOUR_MS, events });
      }
    }

    return { hours, isComplete: rows.length < limit };
  }

  /*
   * The attributes an event of a role keeps once the token is back: what
   * the rule left is no longer kept beside a user, the marker says a scrub
   * rule hid it, the erased attribute says why, and - for who acted - the
   * request's user is the token again when it was the user. Every
   * reference is to the row as it was: a mutation reads the old values.
   */
  private static appendErasedAttributes(data: {
    statement: Statement;
    role: ScrubbedUserRole;
  }): Statement {
    const statement: Statement = data.statement;
    const hashedAs: string = HASHED_USER_ATTRIBUTES[data.role];
    const marker: { hidden: string; scrubbed: string } =
      SCRUBBED_USER_ATTRIBUTES[data.role];
    const userColumn: string = getEventUserColumn(data.role);

    statement.append("mapUpdate(");

    if (data.role === ScrubbedUserRole.Principal) {
      statement.append(
        SQL`mapApply((attributeKey, attributeValue) -> (attributeKey, if(attributeKey = ${text(SECURITY_REQUEST_ATTRIBUTES.userId)} AND attributeValue = `,
      );
      statement.append(userColumn);
      statement.append(
        SQL`, attributes[${text(hashedAs)}], attributeValue)), mapFilter((attributeKey, attributeValue) -> attributeKey != ${text(hashedAs)}, attributes))`,
      );
    } else {
      statement.append(
        SQL`mapFilter((attributeKey, attributeValue) -> attributeKey != ${text(hashedAs)}, attributes)`,
      );
    }

    statement.append(
      SQL`, map(${text(marker.hidden)}, ${text(USER_HIDDEN_BY_SCRUB_RULE)}, ${text(marker.scrubbed)}, attributes[${text(hashedAs)}], ${text(ERASED_USER_ATTRIBUTES[data.role])}, ${text(USER_ERASED_ON_REQUEST)}))`,
    );

    return statement;
  }

  /*
   * The update that puts the token back in a project's events whose user
   * of a role the vault named from one of the tokens. See the file's
   * comment.
   */
  public static toUnnameEventsStatement(data: {
    projectId: ObjectID;
    role: ScrubbedUserRole;
    tokens: Array<string>;
  }): Statement {
    const hashedAs: string = HASHED_USER_ATTRIBUTES[data.role];
    const userColumn: string = getEventUserColumn(data.role);
    const statement: Statement = SQL`ALTER TABLE `;

    statement.append(
      `${databaseName()}.${getStorageTableName(SecurityEventService.model.tableName)}`,
    );
    statement.append(onClusterClause());
    statement.append(` UPDATE ${userColumn} = `);
    statement.append(SQL`attributes[${text(hashedAs)}]`);
    // The token in the user's place among the observables, once.
    statement.append(
      SQL`, observables = arrayDistinct(arrayConcat(arrayFilter(observable -> lower(observable) != lower(`,
    );
    statement.append(userColumn);
    statement.append(SQL`), observables), [attributes[${text(hashedAs)}]]))`);
    statement.append(", attributes = ");
    this.appendErasedAttributes({ statement, role: data.role });
    statement.append(", attributeKeys = mapKeys(");
    this.appendErasedAttributes({ statement, role: data.role });
    statement.append(
      SQL`) WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND `,
    );
    this.holdsToken({ statement, role: data.role, tokens: data.tokens });

    return statement;
  }

  /*
   * Queues the updates that put the token back in a project's events, one
   * for each role, and returns once ClickHouse holds them: durable from
   * then on, and checked on a later run (countNamedEvents finds none).
   */
  public static async unnameEvents(data: {
    projectId: ObjectID;
    tokens: ReadonlyArray<string>;
  }): Promise<void> {
    const tokens: Array<string> = erasableTokens(data.tokens);

    if (tokens.length === 0) {
      return;
    }

    for (const role of SCRUBBED_USER_ROLES) {
      await SecurityEventService.execute(
        this.toUnnameEventsStatement({
          projectId: data.projectId,
          role,
          tokens,
        }),
        MigrationExecuteOptions,
      );
    }
  }
}
