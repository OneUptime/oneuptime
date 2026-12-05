import type RedisType from "../../../Server/Infrastructure/Redis";
import type {
  PendingJobHintScope,
  Service as RunnerJobServiceType,
} from "../../../Server/Services/RunnerJobService";
import type AgentClaimLongPollType from "../../../Server/Utils/Runner/AgentClaimLongPoll";
import type {
  AgentClaimAnswer,
  AgentClaimAttempt,
} from "../../../Server/Utils/Runner/AgentClaimLongPoll";
import ObjectID from "../../../Types/ObjectID";
import getTestRedisConnectionOptions from "../TestingUtils/Redis/TestRedisOptions";
import { getJestSpyOn } from "../../Spy";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { Redis as RedisClient } from "ioredis";

/*
 * TWO SERVERS, ONE VALKEY: a job enqueued on one server answers an AI
 * agent's claim waiting on another (#12448).
 *
 * An agent's claim is held by whichever server its request reached; the
 * job it waits for is enqueued wherever the AI run happens to be. Each
 * "server" here is its own copy of the modules (jest.isolateModules) with
 * its own Valkey connection, as two app servers have: server B holds the
 * claim (AgentClaimLongPoll over RunnerJobService.watchPendingJobs), server
 * A announces the job the way every enqueue does
 * (RunnerJobService.notifyPendingJobHint), and B's claim looks again.
 *
 * The looks use the real idle hint in Valkey: B's first look finds nothing
 * and marks the agent idle; A's announcement must clear that before B
 * looks again, or B would answer "nothing" from the hint.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16448:6379 valkey/valkey:9.1-alpine
 *   GLOBAL_CACHE_TEST_REDIS_URL=redis://localhost:16448 \
 *     npx jest Tests/Server/Services/RunnerJobPendingJobWatchValkey.test.ts
 */

interface Server {
  redis: typeof RedisType;
  service: typeof RunnerJobServiceType;
  longPoll: typeof AgentClaimLongPollType;
  client: RedisClient;
}

const redisUrl: string | undefined = process.env["GLOBAL_CACHE_TEST_REDIS_URL"];

function connection(): RedisClient {
  return redisUrl
    ? new RedisClient(redisUrl, { lazyConnect: true })
    : new RedisClient(getTestRedisConnectionOptions());
}

async function startServer(): Promise<Server> {
  let server: Server | null = null;

  jest.isolateModules((): void => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const redis: typeof RedisType =
      require("../../../Server/Infrastructure/Redis").default;
    const service: typeof RunnerJobServiceType =
      require("../../../Server/Services/RunnerJobService").Service;
    const longPoll: typeof AgentClaimLongPollType =
      require("../../../Server/Utils/Runner/AgentClaimLongPoll").default;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

    const client: RedisClient = connection();

    getJestSpyOn(redis, "getClient").mockReturnValue(client);
    getJestSpyOn(redis, "isConnected").mockReturnValue(true);

    server = { redis, service, longPoll, client };
  });

  await server!.client.connect();

  return server!;
}

function agentScope(): PendingJobHintScope {
  return { kind: "resource-agent", agentId: ObjectID.generate().toString() };
}

/*
 * The ingress's look, against a list standing in for Postgres: the idle
 * hint first, then the claim, and the hint set when there is nothing.
 */
function looksAt(data: {
  server: Server;
  scope: PendingJobHintScope;
  pending: Array<string>;
}): {
  claimOnce: () => Promise<AgentClaimAttempt<string>>;
  count: () => number;
} {
  let made: number = 0;

  return {
    claimOnce: async (): Promise<AgentClaimAttempt<string>> => {
      made++;

      const { isIdle, seqBefore } = await data.server.service.checkIdleHint(
        data.scope,
      );

      if (isIdle) {
        return { job: null };
      }

      const job: string | undefined = data.pending.shift();

      if (!job) {
        await data.server.service.markIdleHintIfUnchanged(
          data.scope,
          seqBefore,
        );
        return { job: null };
      }

      return { job };
    },
    count: (): number => {
      return made;
    },
  };
}

describe("a claim waiting on one server is answered by a job enqueued on another", () => {
  let serverA: Server;
  let serverB: Server;
  const scopes: Array<PendingJobHintScope> = [];

  function scope(): PendingJobHintScope {
    const created: PendingJobHintScope = agentScope();
    scopes.push(created);
    return created;
  }

  beforeAll(async () => {
    serverA = await startServer();
    serverB = await startServer();
  }, 30_000);

  afterAll(async () => {
    for (const server of [serverA, serverB]) {
      if (!server) {
        continue;
      }

      server.service.resetPendingJobWatchesForTests();
      await server.service.disconnectTerminalSubscriber();
    }

    if (serverA) {
      for (const created of scopes) {
        const { idleKey, seqKey } = serverA.service.getIdleHintKeys(created);
        await serverA.client.del(idleKey, seqKey);
      }
    }

    for (const server of [serverA, serverB]) {
      server?.client.disconnect();
    }
  });

  test("the job is served within a second of its enqueue, though B had marked the agent idle", async () => {
    const agent: PendingJobHintScope = scope();
    const pending: Array<string> = [];
    const looks: ReturnType<typeof looksAt> = looksAt({
      server: serverB,
      scope: agent,
      pending,
    });

    const claim: Promise<AgentClaimAnswer<string>> =
      serverB.longPoll.claim<string>({
        scope: agent,
        waitSeconds: 25,
        claimOnce: looks.claimOnce,
      });

    // B looked, found nothing and marked the agent idle; then A enqueues.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 300);
    });
    expect((await serverB.service.checkIdleHint(agent)).isIdle).toBe(true);

    const enqueuedAt: number = Date.now();
    pending.push("job-1");
    await serverA.service.notifyPendingJobHint(agent);

    const answer: AgentClaimAnswer<string> = await claim;

    expect(answer).toEqual({ job: "job-1", waited: true });
    expect(Date.now() - enqueuedAt).toBeLessThan(1_000);
    expect(looks.count()).toBe(2);
  }, 30_000);

  test("a job for another agent does not end the wait, nor cost a look", async () => {
    const agent: PendingJobHintScope = scope();
    const other: PendingJobHintScope = scope();
    const looks: ReturnType<typeof looksAt> = looksAt({
      server: serverB,
      scope: agent,
      pending: [],
    });

    const startedAt: number = Date.now();
    const claim: Promise<AgentClaimAnswer<string>> =
      serverB.longPoll.claim<string>({
        scope: agent,
        waitSeconds: 2,
        claimOnce: looks.claimOnce,
      });

    setTimeout((): void => {
      void serverA.service.notifyPendingJobHint(other);
    }, 300);

    expect(await claim).toEqual({ job: null, waited: true });
    expect(Date.now() - startedAt).toBeGreaterThanOrEqual(1_900);
    expect(looks.count()).toBe(1);
  }, 30_000);

  test("claims of several agents on several servers: each is answered by its own job only", async () => {
    const first: PendingJobHintScope = scope();
    const second: PendingJobHintScope = scope();
    const firstPending: Array<string> = [];
    const secondPending: Array<string> = [];

    const onB: Promise<AgentClaimAnswer<string>> =
      serverB.longPoll.claim<string>({
        scope: first,
        waitSeconds: 25,
        claimOnce: looksAt({
          server: serverB,
          scope: first,
          pending: firstPending,
        }).claimOnce,
      });
    const onA: Promise<AgentClaimAnswer<string>> =
      serverA.longPoll.claim<string>({
        scope: second,
        waitSeconds: 25,
        claimOnce: looksAt({
          server: serverA,
          scope: second,
          pending: secondPending,
        }).claimOnce,
      });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 200);
    });

    // Enqueued on the server that does not hold the claim, each time.
    firstPending.push("for-first");
    await serverA.service.notifyPendingJobHint(first);
    secondPending.push("for-second");
    await serverB.service.notifyPendingJobHint(second);

    expect(await onB).toEqual({ job: "for-first", waited: true });
    expect(await onA).toEqual({ job: "for-second", waited: true });
  }, 30_000);
});
