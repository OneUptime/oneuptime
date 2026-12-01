import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";
import {
  DatabaseCall,
  DatabaseServer,
  DatabaseSystemName,
  StatementSummary,
  summarizeStatement,
  traceDatabaseCall,
} from "./DatabaseClientSpan";

/*
 * A CLIENT span for every statement OneUptime sends its own Postgres:
 * "SELECT Monitor", "INSERT TelemetryAttribute", "START TRANSACTION", under
 * the request or job that sent it. See DatabaseClientSpan for the rules
 * every such span follows.
 *
 * It wraps TypeORM's query runner, the one road every repository call, query
 * builder and dataSource.query() takes, so it sees exactly OneUptime's own
 * data sources - never the pg clients the probe's database monitors and the
 * Postgres data sources open to customers' databases. And it starts before
 * the runner borrows a connection from the pool: a statement that waited for
 * a free connection shows that wait in its span, where the pool being too
 * small for the load can be seen.
 *
 * The text recorded is the statement as TypeORM sends it, with $1, $2 in
 * place of every value; the values themselves are never recorded.
 */

const WRAPPED_QUERY: unique symbol = Symbol("oneuptime.postgresQuerySpans");

type QueryFunction = (
  this: PostgresQueryRunner,
  query: string,
  parameters?: Array<unknown>,
  useStructuredResult?: boolean,
) => Promise<unknown>;

type WrappedQueryFunction = QueryFunction & {
  [WRAPPED_QUERY]?: QueryFunction | undefined;
};

// TypeORM's PostgresQueryRunner, or a stand-in with its query().
export interface QueryRunnerClass {
  prototype: { query: WrappedQueryFunction };
}

interface PostgresConnectionCredentials {
  host?: unknown;
  port?: unknown;
  database?: unknown;
  url?: unknown;
}

interface PostgresConnectionOptions extends PostgresConnectionCredentials {
  replication?:
    | {
        master?: PostgresConnectionCredentials | undefined;
        slaves?: Array<PostgresConnectionCredentials> | undefined;
      }
    | undefined;
}

// Where a runner's statements go, from its data source's options and mode.
export function getPostgresServer(
  options: unknown,
  mode?: string | undefined,
): DatabaseServer {
  const connectionOptions: PostgresConnectionOptions = (options ||
    {}) as PostgresConnectionOptions;

  const replicatedTarget: PostgresConnectionCredentials | undefined =
    mode === "slave"
      ? connectionOptions.replication?.slaves?.[0]
      : connectionOptions.replication?.master;

  const source: PostgresConnectionCredentials =
    replicatedTarget || connectionOptions;

  let address: string | undefined =
    typeof source.host === "string" && source.host
      ? source.host
      : typeof connectionOptions.host === "string" && connectionOptions.host
        ? connectionOptions.host
        : undefined;
  let port: number | undefined =
    typeof source.port === "number"
      ? source.port
      : typeof connectionOptions.port === "number"
        ? connectionOptions.port
        : undefined;
  let namespace: string | undefined =
    typeof source.database === "string" && source.database
      ? source.database
      : typeof connectionOptions.database === "string" &&
          connectionOptions.database
        ? connectionOptions.database
        : undefined;

  const rawUrl: unknown = source.url ?? connectionOptions.url;

  if (typeof rawUrl === "string" && rawUrl) {
    try {
      const url: URL = new URL(rawUrl);
      address = address || url.hostname || undefined;
      port = port || (url.port ? Number(url.port) : undefined);
      namespace = namespace || url.pathname.replace(/^\//, "") || undefined;
    } catch {
      // A URL TypeORM could connect with but URL cannot read: keep the rest.
    }
  }

  return {
    address: address,
    port: port || 5432,
    namespace: namespace,
  };
}

export function describePostgresStatement(
  options: unknown,
  query: string,
  mode?: string | undefined,
): DatabaseCall {
  const summary: StatementSummary = summarizeStatement(query);
  const connectionOptions: PostgresConnectionOptions = (options ||
    {}) as PostgresConnectionOptions;
  const hasReplica: boolean = Boolean(
    connectionOptions.replication?.slaves &&
      connectionOptions.replication.slaves.length > 0,
  );
  const poolRole: string | undefined =
    mode === "slave" ? "replica" : hasReplica ? "primary" : undefined;

  return {
    system: DatabaseSystemName.Postgres,
    server: getPostgresServer(options, mode),
    operation: summary.operation,
    collection: summary.collection,
    queryText: typeof query === "string" ? query : undefined,
    ...(poolRole ? { poolRole } : {}),
  };
}

export default class PostgresQuerySpans {
  /*
   * Wrap the query runner's query() once per process. PostgresDatabase.connect
   * calls this before it opens the pool, so the schema migration runner's and
   * the failure diagnosis' data sources - built inside connect() - are
   * covered too.
   */
  public static install(
    queryRunnerClass: QueryRunnerClass = PostgresQueryRunner as unknown as QueryRunnerClass,
  ): void {
    const prototype: QueryRunnerClass["prototype"] = queryRunnerClass.prototype;
    const original: WrappedQueryFunction = prototype.query;

    if (original[WRAPPED_QUERY]) {
      return;
    }

    const query: WrappedQueryFunction = function (
      this: PostgresQueryRunner,
      statement: string,
      parameters?: Array<unknown>,
      useStructuredResult?: boolean,
    ): Promise<unknown> {
      return traceDatabaseCall(
        () => {
          const runner: {
            driver?: { options?: unknown };
            mode?: string | undefined;
          } = this as unknown as {
            driver?: { options?: unknown };
            mode?: string | undefined;
          };
          return describePostgresStatement(
            runner.driver?.options,
            statement,
            runner.mode,
          );
        },
        () => {
          return original.call(
            this,
            statement,
            parameters,
            useStructuredResult,
          );
        },
      );
    };

    query[WRAPPED_QUERY] = original;
    prototype.query = query;
  }

  public static isInstalled(
    queryRunnerClass: QueryRunnerClass = PostgresQueryRunner as unknown as QueryRunnerClass,
  ): boolean {
    return Boolean(queryRunnerClass.prototype.query[WRAPPED_QUERY]);
  }

  // Test seam: put back the query() install() wrapped.
  public static uninstall(
    queryRunnerClass: QueryRunnerClass = PostgresQueryRunner as unknown as QueryRunnerClass,
  ): void {
    const original: QueryFunction | undefined =
      queryRunnerClass.prototype.query[WRAPPED_QUERY];

    if (original) {
      queryRunnerClass.prototype.query = original;
    }
  }
}
