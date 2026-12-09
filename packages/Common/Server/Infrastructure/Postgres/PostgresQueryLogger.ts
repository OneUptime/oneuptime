import {
  AdvancedConsoleLogger,
  LogMessage,
  LoggerOptions,
  QueryRunner,
} from "typeorm";
import { SeverityNumber } from "@opentelemetry/api-logs";
import EventLoopStalls from "../../Utils/EventLoopStalls";
import { redactLogString } from "../../Utils/LogRedaction";
import Telemetry from "../../Utils/Telemetry";
import AppMetrics from "../../Utils/Telemetry/AppMetrics";
import { DatabaseSystemName } from "../../Utils/Telemetry/DatabaseClientSpan";
import TelemetryContext from "../../Utils/Telemetry/TelemetryContext";
import PostgresDiskFullWrites from "../../Utils/InstanceHealth/PostgresDiskFullWrites";

/*
 * TYPEORM'S SLOW-QUERY LOG, SAYING WHAT WAS SLOW (issue #10108).
 *
 * TypeORM times a statement from when it is sent to when its answer has been
 * read, and logs one over maxQueryExecutionTime as "query is slow". The
 * answer is read only when this process's event loop gets to it, so while a
 * piece of work held the loop - a grouped monitor's evaluation, for 20 to 30
 * seconds - every statement in flight was "slow": a one-row SELECT or DELETE
 * by id at 2.5 to 2.8 seconds, sent to look into Postgres when Postgres had
 * answered at once.
 *
 * The time the answer can have waited for the loop is known
 * (EventLoopStalls: how long the loop had been blocked right before the
 * answer was read), so the time Postgres took is at least the rest:
 *
 *   - when that rest is over the threshold, Postgres was slow: the line is
 *     TypeORM's "query is slow" as before, saying how much of the time, if
 *     any, the loop was blocked;
 *   - when it is not, the statement may only have waited for the loop: the
 *     line says so instead ("query waited for the event loop"), with both
 *     times, so nobody looks for it in Postgres.
 *
 * Everything else is TypeORM's AdvancedConsoleLogger, as before.
 */
const MAX_LOGGED_QUERY_LENGTH: number = 4_000;
const MAX_LOGGED_PARAMETERS: number = 50;
const MAX_LOGGED_PARAM_STRING_LENGTH: number = 200;

export default class PostgresQueryLogger extends AdvancedConsoleLogger {
  private readonly slowQueryThresholdMs: number;

  public constructor(data: {
    options?: LoggerOptions | undefined;
    // TypeORM's maxQueryExecutionTime: what counts as slow.
    slowQueryThresholdMs: number;
  }) {
    super(data.options);
    this.slowQueryThresholdMs = data.slowQueryThresholdMs;
  }

  /*
   * Called before every statement, logged or not: the event loop is watched
   * from the first one on, so its stalls are known when one is slow. Not
   * when the slow-query log is off (a threshold of 0): TypeORM then never
   * calls logQuerySlow, and the watch's ticks would serve nothing (#12178).
   */
  public override logQuery(
    query: string,
    parameters?: Array<unknown>,
    queryRunner?: QueryRunner,
  ): void {
    if (this.slowQueryThresholdMs > 0) {
      EventLoopStalls.start();
    }

    super.logQuery(query, parameters, queryRunner);
  }

  /*
   * Called for every statement that failed, logged or not: one PostgreSQL
   * refused because its disk is full is kept for OneUptime Health to say
   * (PostgresDiskFullWrites, #12766). Never waits, and never throws. TypeORM
   * hands the error itself, though AbstractLogger types it as a string.
   */
  public override logQueryError(
    error: string,
    query: string,
    parameters?: Array<unknown>,
    queryRunner?: QueryRunner,
  ): void {
    PostgresDiskFullWrites.record({ error: error });

    super.logQueryError(error, query, parameters, queryRunner);
  }

  public override logQuerySlow(
    time: number,
    query: string,
    parameters?: Array<unknown>,
    queryRunner?: QueryRunner,
  ): void {
    const safeQuery: string = PostgresQueryLogger.truncateQuery(query);
    const safeParameters: Array<unknown> | undefined =
      PostgresQueryLogger.truncateParameters(parameters);

    const blockedMs: number = Math.min(
      time,
      Math.max(0, Math.round(EventLoopStalls.getBlockedStretchBefore())),
    );
    const databaseAtLeastMs: number = time - blockedMs;
    const isDatabaseSlow: boolean =
      databaseAtLeastMs > this.slowQueryThresholdMs;
    const cause: "database" | "event_loop" = isDatabaseSlow
      ? "database"
      : "event_loop";

    PostgresQueryLogger.recordSlowQueryObservability({
      cause,
      time,
      blockedMs,
      databaseAtLeastMs,
      query: safeQuery,
    });

    if (isDatabaseSlow) {
      if (blockedMs === 0) {
        super.logQuerySlow(time, safeQuery, safeParameters, queryRunner);
        return;
      }

      this.writeLog(
        "warn",
        [
          PostgresQueryLogger.statementLine({
            prefix: "query is slow",
            query: safeQuery,
            parameters: safeParameters,
            time,
          }),
          {
            type: "query-slow",
            prefix: "execution time",
            message: `${time} ms, of which this process's event loop was blocked for up to ${blockedMs} ms: Postgres took at least ${databaseAtLeastMs} ms`,
          },
        ],
        queryRunner,
      );
      return;
    }

    this.writeLog(
      "warn",
      [
        PostgresQueryLogger.statementLine({
          prefix: "query waited for the event loop",
          query: safeQuery,
          parameters: safeParameters,
          time,
        }),
        {
          type: "query-slow",
          prefix: "execution time",
          message: `${time} ms, of which this process's event loop was blocked for up to ${blockedMs} ms and could not read the answer: Postgres took at least ${databaseAtLeastMs} ms, which is not slow`,
        },
      ],
      queryRunner,
    );
  }

  /*
   * Emit the slow-query metric and export a redacted, trace-correlated OTLP
   * log record without duplicating TypeORM's stdout console output.
   */
  private static recordSlowQueryObservability(data: {
    cause: "database" | "event_loop";
    time: number;
    blockedMs: number;
    databaseAtLeastMs: number;
    query: string;
  }): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getDbSlowQueryCounter === "function"
      ) {
        AppMetrics.getDbSlowQueryCounter().add(1, {
          "db.system.name": DatabaseSystemName.Postgres,
          cause: data.cause,
        });
      }
    } catch {
      // Metrics must never disrupt query logging.
    }

    try {
      if (
        typeof Telemetry.isLogExportEnabled === "function" &&
        Telemetry.isLogExportEnabled()
      ) {
        const otelLogger: ReturnType<typeof Telemetry.getLogger> =
          Telemetry.getLogger();
        if (otelLogger) {
          const redactedQuery: string = redactLogString(data.query);
          const body: string =
            data.cause === "database"
              ? `Postgres query is slow (${data.time} ms, event loop blocked up to ${data.blockedMs} ms, Postgres >= ${data.databaseAtLeastMs} ms): ${redactedQuery}`
              : `Postgres query waited for the event loop (${data.time} ms, event loop blocked up to ${data.blockedMs} ms, Postgres >= ${data.databaseAtLeastMs} ms): ${redactedQuery}`;

          otelLogger.emit({
            severityNumber: SeverityNumber.WARN,
            severityText: "WARN",
            body,
            attributes: {
              ...TelemetryContext.getAttributes(),
              "db.system.name": DatabaseSystemName.Postgres,
              "db.slow_query.cause": data.cause,
              "db.slow_query.duration_ms": data.time,
              "db.slow_query.event_loop_blocked_ms": data.blockedMs,
            },
          });
        }
      }
    } catch {
      // OTLP log export must never disrupt query logging.
    }
  }

  private static truncateQuery(query: string): string {
    if (query.length <= MAX_LOGGED_QUERY_LENGTH) {
      return query;
    }

    return `${query.slice(0, MAX_LOGGED_QUERY_LENGTH)}... [truncated ${
      query.length - MAX_LOGGED_QUERY_LENGTH
    } chars]`;
  }

  private static truncateParameters(
    parameters: Array<unknown> | undefined,
  ): Array<unknown> | undefined {
    if (!parameters || parameters.length === 0) {
      return parameters;
    }

    const total: number = parameters.length;
    const limit: number = Math.min(total, MAX_LOGGED_PARAMETERS);
    let modified: boolean = total > MAX_LOGGED_PARAMETERS;

    if (!modified) {
      for (let i: number = 0; i < limit; i++) {
        const p: unknown = parameters[i];
        if (
          (typeof p === "string" &&
            p.length > MAX_LOGGED_PARAM_STRING_LENGTH) ||
          Buffer.isBuffer(p)
        ) {
          modified = true;
          break;
        }
      }
    }

    if (!modified) {
      return parameters;
    }

    const result: Array<unknown> = [];

    for (let i: number = 0; i < limit; i++) {
      const p: unknown = parameters[i];

      if (typeof p === "string" && p.length > MAX_LOGGED_PARAM_STRING_LENGTH) {
        result.push(
          `${p.slice(0, MAX_LOGGED_PARAM_STRING_LENGTH)}... [${p.length} chars]`,
        );
      } else if (Buffer.isBuffer(p)) {
        result.push(`<Buffer ${p.length} bytes>`);
      } else {
        result.push(p);
      }
    }

    if (total > MAX_LOGGED_PARAMETERS) {
      result.push(`... [+${total - MAX_LOGGED_PARAMETERS} more parameters]`);
    }

    return result;
  }

  // The statement's line, as TypeORM writes a slow statement's.
  private static statementLine(data: {
    prefix: string;
    query: string;
    parameters?: Array<unknown> | undefined;
    time: number;
  }): LogMessage {
    return {
      type: "query-slow",
      prefix: data.prefix,
      message: data.query,
      format: "sql",
      ...(data.parameters ? { parameters: data.parameters } : {}),
      additionalInfo: { time: data.time },
    };
  }
}
