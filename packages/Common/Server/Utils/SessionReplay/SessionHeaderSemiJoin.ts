import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { matchUserKeys } from "./UserKeyMatch";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import ObjectID from "../../../Types/ObjectID";

/*
 * A WHERE pre-filter for the reads that collapse RumSession's header
 * versions per session and then filter on the newest one (issue #12240).
 *
 * RumSession is a ReplacingMergeTree, so until a merge runs a session is
 * several rows: a provisional header written on chunk 0, more as later
 * chunks teach it something, and the finalized one. The session list and
 * User Flows therefore GROUP BY sessionId, take argMax(column, version) and
 * judge a filter in HAVING, on the newest version. A WHERE on the raw column
 * would be wrong both ways: it matches a superseded version (the user the
 * page switched away from), and it drops a session whose provisional header
 * was written before the recorder knew the key. But a HAVING prunes
 * nothing: every session in the window is read and aggregated with dozens
 * of argMax columns, though the bloom filter indexes on visitorId,
 * identifiedUserKey, routes and customSignalNames could point at the few
 * granules that hold one visitor's sessions. On a million-session 30-day
 * window "other sessions from this visitor" read all 2M header rows and held
 * 2.5 GB of aggregation state for 16 sessions.
 *
 * So the read also keeps only the sessions of which SOME version matches,
 * found by a narrow read the skip indexes prune:
 *
 *   AND sessionId GLOBAL IN (
 *     SELECT sessionId FROM RumSessionV1
 *     WHERE <the same window> AND visitorId = {v}
 *   )
 *
 * and keeps its HAVING, which still decides. This is exact, not a cheaper
 * approximation of the list:
 *
 *  - Every row of a kept session that the read would have grouped is still
 *    grouped: the subquery's rows are the read's own (the same project,
 *    application, start-time window and retention), and it keeps whole
 *    sessions, so argMax sees the same versions as before and returns the
 *    same values.
 *  - A session it leaves out could never have passed the HAVING: had its
 *    newest version matched, that row would be one the subquery reads, and
 *    a version that matches every predicate at once would put the session
 *    in the set. (argMax picks its row once per session for every column -
 *    each aggregate takes the rows in the same order and keeps the first of
 *    a tie - so the HAVING judges one version, which is a row the subquery
 *    reads.)
 *
 * sessionId alone, not (startTime, sessionId): a session's versions share
 * its start time only while the ingest's Redis memo of it is reachable (its
 * fallback clamps each chunk's start on its own), and the read groups by
 * sessionId, so a version with another start time is still part of the
 * session. The primary key cannot prune by sessionId - it follows startTime
 * - but the bloom filter of sessionId (RUM_SESSION_ID_INDEX_NAME) prunes by
 * the set.
 *
 * GLOBAL, because RumSessionV1 is a Distributed table: on a cluster of more
 * than one shard a plain IN over a Distributed subquery is refused (Code
 * 288, distributed_product_mode = 'deny'). GLOBAL runs the subquery once,
 * where the read was sent, and hands its set to every shard; each session's
 * versions live on one shard (the table shards by projectId and sessionId),
 * so every shard still groups whole sessions.
 *
 * Only predicates whose raw form over one version is the HAVING's form
 * over the newest version belong here, and only ones selective enough to
 * pay for a second read: equality on a key a bloom filter indexes,
 * membership in an indexed array, and "has an error". Not their negations,
 * nor isFinalized: every provisional header has no error and is not
 * finalized, so those match nearly every session and would only add a
 * read.
 */

/*
 * The rows a per-session header read groups: one application's headers that
 * started in a window and are still within retention.
 */
export interface SessionHeaderWindow {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  startTime: Date;
  endTime: Date;
  /*
   * A further inclusive upper bound on startTime: the newest-first list's
   * keyset cursor, which the read applies in its own WHERE too.
   */
  startTimeAtMost?: Date | undefined;
}

/* Exact equality on a bloom-indexed key. */
export type SessionHeaderKeyColumn = "visitorId";

/* Membership in a bloom-indexed array. */
export type SessionHeaderArrayColumn = "routes" | "customSignalNames";

export type SessionHeaderMatch =
  | { kind: "equals"; column: SessionHeaderKeyColumn; value: string }
  /*
   * A person, by identifiedUserKey (bloom-indexed too): equal to their key,
   * or one of their keys while a rotation keeps ENCRYPTION_SECRET_PREVIOUS
   * (UserKeyMatch, #13027).
   */
  | { kind: "userKeys"; identifiedUserKeys: Array<string> }
  | { kind: "has"; column: SessionHeaderArrayColumn; value: string }
  | { kind: "hasError" };

/* Both header reads append the same retention filter to their own WHERE. */
const RETENTION_FILTER: string = " AND retentionDate >= now()";

/*
 * Appends ` AND sessionId GLOBAL IN (...)` for the given matches, ANDed in
 * one subquery: the sessions one version of which matches them all. Appends
 * nothing for no match, so a read with no selective filter is unchanged.
 */
export function appendSessionHeaderSemiJoin(
  statement: Statement,
  window: SessionHeaderWindow,
  matches: Array<SessionHeaderMatch>,
): void {
  if (matches.length === 0) {
    return;
  }

  statement.append(SQL`
        AND sessionId GLOBAL IN (
          SELECT sessionId
          FROM ${AnalyticsTableName.RumSession}
          WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: window.projectId,
          }}
            AND rumApplicationId = ${{
              type: TableColumnType.ObjectID,
              value: window.rumApplicationId,
            }}
            AND startTime >= ${{
              type: TableColumnType.DateTime64,
              value: window.startTime,
            }}
            AND startTime <= ${{
              type: TableColumnType.DateTime64,
              value: window.endTime,
            }}`);

  if (window.startTimeAtMost) {
    statement.append(
      SQL`
            AND startTime <= ${{
              type: TableColumnType.DateTime64,
              value: window.startTimeAtMost,
            }}`,
    );
  }

  statement.append(RETENTION_FILTER);

  for (const match of matches) {
    statement.append(toMatchPredicate(match));
  }

  statement.append(`
        )`);
}

/*
 * One match over the raw column of a single version. The column names come
 * from the closed unions above and go in as trusted SQL; a string through
 * the SQL template would be bound as an Identifier parameter instead.
 */
function toMatchPredicate(match: SessionHeaderMatch): Statement {
  switch (match.kind) {
    case "equals": {
      const predicate: Statement = new Statement([""], []);
      predicate.append(`\n            AND ${match.column} = `);
      predicate.append(
        SQL`${{
          type: TableColumnType.Text,
          value: match.value,
        }}`,
      );
      return predicate;
    }
    case "userKeys": {
      const predicate: Statement = new Statement([""], []);
      predicate.append("\n            AND identifiedUserKey");
      predicate.append(matchUserKeys(match.identifiedUserKeys));
      return predicate;
    }
    case "has": {
      const predicate: Statement = new Statement([""], []);
      predicate.append(`\n            AND has(${match.column}, `);
      predicate.append(
        SQL`${{
          type: TableColumnType.Text,
          value: match.value,
        }})`,
      );
      return predicate;
    }
    case "hasError":
    default:
      return new Statement(["\n            AND hasError = true"], []);
  }
}
