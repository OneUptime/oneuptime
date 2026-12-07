import { ResponseJSON } from "@clickhouse/client";
import SecurityEventService from "../../../Services/SecurityEventService";
import { Results } from "../../../Services/AnalyticsDatabaseService";
import { getClickhouseClusterName } from "../../AnalyticsDatabase/ClusterConfig";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import logger from "../../Logger";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../../Types/JSON";
import { isErasureToken } from "../../../../Types/SecurityEvent/SecurityUserErasure";

/*
 * WHETHER CLICKHOUSE IS STILL APPLYING WHAT AN ERASURE TOLD IT (#12246).
 *
 * Everything an erasure changes in ClickHouse is a mutation it queues on a
 * local table: the token put back in the events
 * (SecurityUserErasureEvents), the vault's rows deleted
 * (SecurityUserVaultService.eraseTokens), the threat intel stamps
 * (SecurityUserErasureThreatStamps) and the Detection Findings
 * (SecurityUserErasureFindings) rewritten. ClickHouse applies each one a
 * while after it holds it: seconds on a quiet server, a quarter of an hour
 * or more on a busy cluster. Until a replica has applied one to every part
 * it holds, it lists it in system.mutations with is_done = 0.
 *
 * Until then, a read of whether anything still names the person goes
 * through every event of the project only to find what is about to
 * change. So the worker reads this first, which reads no event:
 * system.mutations on every replica (clusterAllReplicas), for the tables
 * the erasure changes, a mutation neither done nor being killed. Each
 * mutation of a request names the request's tokens in its command, which
 * ClickHouse keeps with its parameters filled in, so the tokens find them;
 * only another request for the same person names them too. The read names
 * the tokens and the tables, never the person, as every statement of the
 * erasure does.
 *
 * A mutation queued longer ago than the caller allows is not waited for:
 * one that never finishes, such as one that fails on a part for good, must
 * not hold a request for ever. The request then goes on as it would
 * without this read: it is checked, and told again if anything is left.
 */

// How long the read may run: a small system table on each replica.
export const PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS: number = 30;

// The most tokens one read looks for: multiSearchAny takes fewer than 256 needles.
export const MAX_PENDING_MUTATION_TOKENS: number = 255;

// The database the erasure's tables are in: the one Security Events' service reads.
function databaseName(): string {
  if (!SecurityEventService.database) {
    SecurityEventService.useDefaultDatabase();
  }

  return SecurityEventService.database.getDatasourceOptions().database!;
}

function erasableTokens(tokens: ReadonlyArray<string>): Array<string> {
  return Array.from(
    new Set<string>(
      tokens.filter((token: string): boolean => {
        return isErasureToken(token);
      }),
    ),
  ).slice(0, MAX_PENDING_MUTATION_TOKENS);
}

export default class SecurityUserErasureMutations {
  /*
   * How many mutations naming one of the tokens the replicas have yet to
   * apply, on the tables given, queued at most `maxAgeInSeconds` ago: one
   * for each replica that lists one. The age is read by ClickHouse's own
   * clock, which stamped create_time.
   */
  public static toPendingStatement(data: {
    tables: Array<string>;
    tokens: Array<string>;
    maxAgeInSeconds: number;
  }): Statement {
    const statement: Statement = SQL`SELECT count() AS pendingMutations FROM clusterAllReplicas(${{
      type: TableColumnType.Text,
      value: getClickhouseClusterName(),
    }}, system.mutations) WHERE database = ${{
      type: TableColumnType.Text,
      value: databaseName(),
    }} AND table IN (${{
      type: TableColumnType.Text,
      value: new Includes(data.tables),
    }}) AND is_done = 0 AND is_killed = 0 AND create_time > now() - toIntervalSecond(${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.maxAgeInSeconds)),
    }}) AND multiSearchAny(command, ${{
      type: TableColumnType.Text,
      value: new Includes(data.tokens),
    }})`;

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS,
        timeoutOverflowMode: "throw",
      }),
    );

    return statement;
  }

  /*
   * Whether a replica has yet to apply a mutation naming one of the
   * tokens, on the tables given, queued at most `maxAgeInSeconds` ago.
   * False when the read fails: the request then goes on as it would
   * without it.
   */
  public static async isAnyPending(data: {
    tables: Array<string>;
    tokens: ReadonlyArray<string>;
    maxAgeInSeconds: number;
  }): Promise<boolean> {
    const tokens: Array<string> = erasableTokens(data.tokens);

    if (tokens.length === 0 || data.tables.length === 0) {
      return false;
    }

    try {
      const result: Results = await SecurityEventService.executeQuery(
        this.toPendingStatement({
          tables: data.tables,
          tokens,
          maxAgeInSeconds: data.maxAgeInSeconds,
        }),
      );
      const response: ResponseJSON<JSONObject> =
        await result.json<JSONObject>();
      const row: JSONObject | undefined = (response.data || [])[0] as
        | JSONObject
        | undefined;

      return (Number(row?.["pendingMutations"] || 0) || 0) > 0;
    } catch (error) {
      logger.warn(
        "SecurityUserErasureMutations: could not read whether ClickHouse is still applying an erasure, so the request is checked as if it were not.",
      );
      logger.warn(error);

      return false;
    }
  }
}
