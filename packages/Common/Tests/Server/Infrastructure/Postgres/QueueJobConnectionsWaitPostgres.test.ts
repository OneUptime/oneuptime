import QueueJobConnections, {
  QueueJobConnectionLimits,
  QueueJobConnectionTimeoutError,
} from "../../../../Server/Infrastructure/Postgres/QueueJobConnections";
import KeyedConcurrencyLimiter from "../../../../Server/Utils/KeyedConcurrencyLimiter";
import { afterEach, describe, expect, test } from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * Queue jobs wait their turn for a Postgres connection, on a real pool
 * (#12158).
 *
 * A process runs far more jobs at once than it has connections for them:
 * 365 job slots by default where it serves requests too, sharing 28 of the
 * pool's 50. A job that wanted a connection while the jobs held all of
 * theirs used to fail after a request's acquire timeout
 * (DATABASE_CONNECTION_TIMEOUT_MS, 5 seconds), so a slow database failed
 * jobs that were only waiting their turn. It now waits
 * DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS (30 seconds). A process that
 * serves no requests (the Helm chart's worker pods) had no cap at all: its
 * jobs waited in the pool's own queue and failed after the same 5 seconds.
 * Its jobs now wait in the cap's queue too, capped at the whole pool.
 *
 * Here, a pool of 4 whose checkouts time out after 500 ms stands in for a
 * request's 5 seconds, and jobs that each hold a connection for 300 ms
 * queue up behind each other for well over that.
 *
 * Needs only a bare Postgres, as ConnectionSharesUnderLoadPostgres does,
 * and runs with it: CI's Common test job sets RUN_POSTGRES_CONNECTION_SHARE_TESTS
 * for the one test-setup.sh starts. It creates nothing: the jobs only
 * sleep. The default localhost:5400 endpoint matches
 * Scripts/Dev/docker-compose.dev.yml; set CONNECTION_SHARE_TEST_DATABASE_HOST
 * / _PORT for another. Credentials come from DATABASE_USERNAME,
 * DATABASE_PASSWORD and DATABASE_NAME.
 */
// describe.skip's type is the one both branches share.
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CONNECTION_SHARE_TESTS"] === "true"
    ? describe
    : describe.skip;

const POOL_SIZE: number = 4;
// A request's acquire timeout, as pg-pool applies it.
const REQUEST_ACQUIRE_TIMEOUT_MS: number = 500;
// How long each job holds its connection.
const QUERY_SECONDS: number = 0.3;
// Long enough for every job below to have its turn.
const JOB_WAIT_MS: number = 10_000;

interface Burst {
  outcomes: Array<PromiseSettledResult<unknown>>;
  elapsedMs: number;
  // The most job queries Postgres was running at once.
  mostAtOnce: number;
}

const dataSources: Array<DataSource> = [];

async function openPool(
  options: { max: number; connectionTimeoutMillis: number } = {
    max: POOL_SIZE,
    connectionTimeoutMillis: REQUEST_ACQUIRE_TIMEOUT_MS,
  },
): Promise<DataSource> {
  const dataSource: DataSource = new DataSource({
    type: "postgres",
    host: process.env["CONNECTION_SHARE_TEST_DATABASE_HOST"] || "localhost",
    port: Number(process.env["CONNECTION_SHARE_TEST_DATABASE_PORT"] || "5400"),
    username: process.env["DATABASE_USERNAME"] || "postgres",
    password: process.env["DATABASE_PASSWORD"] || "password",
    database: process.env["DATABASE_NAME"] || "oneuptimedb",
    extra: options,
  });
  await dataSource.initialize();
  dataSources.push(dataSource);
  return dataSource;
}

// The process's own cap, as PostgresDatabase.connect() installs it.
function installCap(
  dataSource: DataSource,
  settings: { maxQueueJobConnections: number; maxWaitMs: number },
): KeyedConcurrencyLimiter {
  const limits: QueueJobConnectionLimits | null = QueueJobConnections.limitsFor(
    {
      runsQueueWorkers: true,
      poolSize: POOL_SIZE,
      maxQueueJobConnections: settings.maxQueueJobConnections,
      maxWaitMs: settings.maxWaitMs,
    },
  );

  expect(limits).not.toBeNull();

  return QueueJobConnections.install(dataSource, limits!);
}

/*
 * `jobs` queue jobs at once, each holding a connection for QUERY_SECONDS,
 * while `observer` - a pool of its own, so it never waits for theirs -
 * counts how many of their queries Postgres runs at once.
 */
async function burst(
  dataSource: DataSource,
  jobs: number,
  tag: string,
): Promise<Burst> {
  const observer: DataSource = await openPool({
    max: 1,
    connectionTimeoutMillis: JOB_WAIT_MS,
  });
  let mostAtOnce: number = 0;
  let sampling: boolean = true;

  const sampler: Promise<void> = (async (): Promise<void> => {
    while (sampling) {
      const rows: Array<{ running: string }> = await observer.query(
        `SELECT count(*) AS running FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1`,
        [`SELECT pg_sleep($1) /* ${tag} */%`],
      );
      mostAtOnce = Math.max(mostAtOnce, Number(rows[0]?.running || 0));
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 25);
      });
    }
  })();

  const startedAt: number = Date.now();

  const outcomes: Array<PromiseSettledResult<unknown>> =
    await Promise.allSettled(
      Array.from({ length: jobs }, (): Promise<unknown> => {
        return QueueJobConnections.runAsQueueJob("Worker", () => {
          return dataSource.query(`SELECT pg_sleep($1) /* ${tag} */`, [
            QUERY_SECONDS,
          ]);
        });
      }),
    );

  const elapsedMs: number = Date.now() - startedAt;
  sampling = false;
  await sampler;

  return { outcomes, elapsedMs, mostAtOnce };
}

function failures(result: Burst): Array<unknown> {
  return result.outcomes
    .filter((outcome: PromiseSettledResult<unknown>): boolean => {
      return outcome.status === "rejected";
    })
    .map((outcome: PromiseSettledResult<unknown>): unknown => {
      return (outcome as PromiseRejectedResult).reason;
    });
}

describePostgres("queue jobs waiting for a Postgres connection", () => {
  afterEach(async () => {
    while (dataSources.length > 0) {
      const dataSource: DataSource = dataSources.pop()!;
      QueueJobConnections.uninstall(dataSource);
      await dataSource.destroy();
    }
  });

  test("a process that serves requests: jobs wait for their share far longer than a request may, and all run, never more at once than the share", async () => {
    const dataSource: DataSource = await openPool();
    installCap(dataSource, {
      maxQueueJobConnections: 2,
      maxWaitMs: JOB_WAIT_MS,
    });

    const result: Burst = await burst(dataSource, 12, "share-of-two");

    expect(failures(result)).toEqual([]);
    // Six turns of two: the last jobs waited 1.5 seconds, past 500 ms.
    expect(result.elapsedMs).toBeGreaterThanOrEqual(
      6 * QUERY_SECONDS * 1000 - 50,
    );
    expect(result.mostAtOnce).toBeGreaterThan(0);
    expect(result.mostAtOnce).toBeLessThanOrEqual(2);
  });

  test("a job that has waited its whole wait fails, saying which wait ran out", async () => {
    const dataSource: DataSource = await openPool();
    installCap(dataSource, {
      maxQueueJobConnections: 2,
      maxWaitMs: REQUEST_ACQUIRE_TIMEOUT_MS,
    });

    const result: Burst = await burst(dataSource, 12, "short-wait");
    const failed: Array<unknown> = failures(result);

    // Two turns of two fit in its 500 ms; the rest ran out of their wait.
    expect(failed.length).toBeGreaterThanOrEqual(4);
    expect(failed.length).toBeLessThan(12);

    for (const error of failed) {
      expect(error).toBeInstanceOf(QueueJobConnectionTimeoutError);
      expect((error as Error).message).toContain(
        `none came free within ${REQUEST_ACQUIRE_TIMEOUT_MS}\u00A0ms (DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS)`,
      );
    }
  });

  test("a process that serves no requests: its jobs keep the whole pool, and wait their turn for it where the pool alone failed them", async () => {
    // Before #12158: no cap, and the pool's own queue.
    const uncapped: DataSource = await openPool();
    const before: Burst = await burst(uncapped, 16, "no-cap");

    const poolTimeouts: Array<unknown> = failures(before);
    expect(poolTimeouts.length).toBeGreaterThan(0);
    for (const error of poolTimeouts) {
      expect((error as Error).message).toContain(
        "timeout exceeded when trying to connect",
      );
      expect(error).not.toBeInstanceOf(QueueJobConnectionTimeoutError);
    }

    // Now: the share is the whole pool, and the jobs wait in its queue.
    const capped: DataSource = await openPool();
    installCap(capped, {
      maxQueueJobConnections: POOL_SIZE,
      maxWaitMs: JOB_WAIT_MS,
    });

    const after: Burst = await burst(capped, 16, "whole-pool");

    expect(failures(after)).toEqual([]);
    expect(after.mostAtOnce).toBeLessThanOrEqual(POOL_SIZE);
  });
});
