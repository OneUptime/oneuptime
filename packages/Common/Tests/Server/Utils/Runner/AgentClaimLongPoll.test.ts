import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import EventEmitter from "events";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import GracefulShutdown from "../../../../Server/Utils/GracefulShutdown";
import {
  PendingJobHintScope,
  PendingJobWatch,
  Service as RunnerJobServiceClass,
} from "../../../../Server/Services/RunnerJobService";
import AgentClaimLongPoll, {
  AgentClaimAnswer,
  AgentClaimAttempt,
  MAX_AGENT_CLAIM_WAIT_SECONDS,
} from "../../../../Server/Utils/Runner/AgentClaimLongPoll";
import ObjectID from "../../../../Types/ObjectID";
import FakePendingJobValkey from "../../TestingUtils/Redis/FakePendingJobValkey";

/*
 * AN AI AGENT'S CLAIM THAT WAITS FOR WORK (#12448): AgentClaimLongPoll, the
 * loop both AI agent ingresses run a claim through.
 *
 * Each look (claimOnce) stands for the ingress's own: the idle hint, the
 * claim from Postgres, the checks of the claimed job. A job "is enqueued"
 * the way every enqueue announces one (RunnerJobService.notifyPendingJobHint)
 * on an in-memory Valkey; RunnerJobPendingJobWatch covers the watch itself.
 */

const AGENT: PendingJobHintScope = {
  kind: "k8s-agent",
  agentId: ObjectID.generate().toString(),
};

const OTHER_AGENT: PendingJobHintScope = {
  kind: "k8s-agent",
  agentId: ObjectID.generate().toString(),
};

interface Job {
  id: string;
}

// The looks a claim makes, answered in order (none once they run out).
function looks(...attempts: Array<AgentClaimAttempt<Job>>): {
  claimOnce: () => Promise<AgentClaimAttempt<Job>>;
  count: () => number;
} {
  let made: number = 0;

  return {
    claimOnce: async (): Promise<AgentClaimAttempt<Job>> => {
      const attempt: AgentClaimAttempt<Job> | undefined = attempts[made];
      made++;
      return attempt || { job: null };
    },
    count: (): number => {
      return made;
    },
  };
}

function enqueueAfter(ms: number, scope: PendingJobHintScope = AGENT): void {
  setTimeout((): void => {
    void RunnerJobServiceClass.notifyPendingJobHint(scope);
  }, ms);
}

async function timed<T>(
  work: Promise<T>,
): Promise<{ value: T; elapsedMs: number }> {
  const startedAt: number = Date.now();
  const value: T = await work;
  return { value, elapsedMs: Date.now() - startedAt };
}

describe("AgentClaimLongPoll.readWaitSeconds: how long the agent may be held", () => {
  test.each([
    [{ waitSeconds: 25 }, 25],
    [{ waitSeconds: 10 }, 10],
    [{ waitSeconds: 10.9 }, 10],
    [{ waitSeconds: 1 }, 1],
    // Never past what proxies and load balancers allow.
    [{ waitSeconds: 26 }, MAX_AGENT_CLAIM_WAIT_SECONDS],
    [{ waitSeconds: 3600 }, MAX_AGENT_CLAIM_WAIT_SECONDS],
    // Agents released before #12448 send none: answered at once.
    [{ agentId: "a", agentKey: "k" }, 0],
    [{ waitSeconds: 0 }, 0],
    [{ waitSeconds: 0.5 }, 0],
    [{ waitSeconds: -5 }, 0],
    [{ waitSeconds: "25" }, 0],
    [{ waitSeconds: null }, 0],
    [{ waitSeconds: Number.NaN }, 0],
    [{ waitSeconds: Number.POSITIVE_INFINITY }, 0],
    [null, 0],
    [undefined, 0],
    ["waitSeconds=25", 0],
    [[25], 0],
  ])("%p: %p seconds", (body: unknown, expected: number) => {
    expect(AgentClaimLongPoll.readWaitSeconds(body)).toBe(expected);
  });

  test("the cap is under the 60-second read timeout of nginx and the usual load balancers", () => {
    expect(MAX_AGENT_CLAIM_WAIT_SECONDS).toBe(25);
    expect(MAX_AGENT_CLAIM_WAIT_SECONDS).toBeLessThan(60);
  });
});

describe("AgentClaimLongPoll.toResponseBody: what the agent reads", () => {
  test("a job: { job }, whether or not the claim waited", () => {
    expect(
      AgentClaimLongPoll.toResponseBody({ job: { id: "j" }, waited: true }),
    ).toEqual({ job: { id: "j" } });
    expect(
      AgentClaimLongPoll.toResponseBody({ job: { id: "j" }, waited: false }),
    ).toEqual({ job: { id: "j" } });
  });

  test("no job after a wait: ask again now", () => {
    expect(
      AgentClaimLongPoll.toResponseBody({ job: null, waited: true }),
    ).toEqual({ job: null, pollAfterSeconds: 0 });
  });

  test("no job without a wait: exactly the answer agents always had", () => {
    expect(
      AgentClaimLongPoll.toResponseBody({ job: null, waited: false }),
    ).toStrictEqual({ job: null });
  });
});

describe("AgentClaimLongPoll.claim", () => {
  let valkey: FakePendingJobValkey;
  let watchesOpen: number;

  beforeEach(() => {
    valkey = new FakePendingJobValkey();
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey as unknown as ClientType);

    // Count the watches left open: every claim must close its own.
    watchesOpen = 0;
    const watchPendingJobs: typeof RunnerJobServiceClass.watchPendingJobs =
      RunnerJobServiceClass.watchPendingJobs.bind(RunnerJobServiceClass);
    jest
      .spyOn(RunnerJobServiceClass, "watchPendingJobs")
      .mockImplementation(
        async (scope: PendingJobHintScope): Promise<PendingJobWatch> => {
          const watch: PendingJobWatch = await watchPendingJobs(scope);
          watchesOpen++;

          return {
            wait: watch.wait,
            close: (): void => {
              watchesOpen--;
              watch.close();
            },
          };
        },
      );
  });

  afterEach(async () => {
    RunnerJobServiceClass.resetPendingJobWatchesForTests();
    await RunnerJobServiceClass.disconnectTerminalSubscriber();
    jest.restoreAllMocks();
  });

  test("without a wait: one look, answered at once, and nothing watched (agents before #12448)", async () => {
    const claim: ReturnType<typeof looks> = looks({ job: null });

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 0,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: null, waited: false });
    expect(claim.count()).toBe(1);
    expect(elapsedMs).toBeLessThan(100);
    expect(RunnerJobServiceClass.watchPendingJobs).not.toHaveBeenCalled();
  });

  test("without a wait, a job is served as before", async () => {
    const claim: ReturnType<typeof looks> = looks({ job: { id: "j-1" } });

    expect(
      await AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 0,
        claimOnce: claim.claimOnce,
      }),
    ).toEqual({ job: { id: "j-1" }, waited: false });
  });

  test("a job already pending is served by the first look, without waiting", async () => {
    const claim: ReturnType<typeof looks> = looks({ job: { id: "j-1" } });

    const { value, elapsedMs } = await timed<AgentClaimAnswer<Job>>(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: { id: "j-1" }, waited: true });
    expect(claim.count()).toBe(1);
    expect(elapsedMs).toBeLessThan(100);
    expect(watchesOpen).toBe(0);
  });

  test("a job enqueued while the claim waits is served within a second, after one more look", async () => {
    const claim: ReturnType<typeof looks> = looks(
      { job: null },
      { job: { id: "j-2" } },
    );

    enqueueAfter(150);

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: { id: "j-2" }, waited: true });
    expect(claim.count()).toBe(2);
    expect(elapsedMs).toBeGreaterThanOrEqual(140);
    expect(elapsedMs).toBeLessThan(1_000);
    expect(watchesOpen).toBe(0);
  });

  test("nothing enqueued: one look, then no job when the wait is over", async () => {
    const claim: ReturnType<typeof looks> = looks({ job: null });

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 1,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: null, waited: true });
    // One read of Postgres for the whole wait.
    expect(claim.count()).toBe(1);
    expect(elapsedMs).toBeGreaterThanOrEqual(980);
    expect(elapsedMs).toBeLessThan(2_000);
    expect(watchesOpen).toBe(0);
  });

  test("a job for another agent does not end the wait or cost a look", async () => {
    const claim: ReturnType<typeof looks> = looks({ job: null });

    enqueueAfter(100, OTHER_AGENT);

    const { value } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 1,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: null, waited: true });
    expect(claim.count()).toBe(1);
  });

  test("a job taken by another claim of the agent first: the wait goes on", async () => {
    const claim: ReturnType<typeof looks> = looks(
      { job: null },
      // Woken, but the job was gone (served to the agent's other claim).
      { job: null },
      { job: { id: "j-3" } },
    );

    enqueueAfter(100);
    enqueueAfter(300);

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: { id: "j-3" }, waited: true });
    expect(claim.count()).toBe(3);
    expect(elapsedMs).toBeGreaterThanOrEqual(290);
    expect(elapsedMs).toBeLessThan(1_000);
  });

  test("a job enqueued during the first look is not missed: the claim looks again at once", async () => {
    let made: number = 0;

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: async (): Promise<AgentClaimAttempt<Job>> => {
          made++;

          if (made === 1) {
            // The look read nothing pending; the job lands right after.
            await RunnerJobServiceClass.notifyPendingJobHint(AGENT);
            return { job: null };
          }

          return { job: { id: "j-4" } };
        },
      }),
    );

    expect(value).toEqual({ job: { id: "j-4" }, waited: true });
    expect(made).toBe(2);
    expect(elapsedMs).toBeLessThan(200);
  });

  test("a job failed at the claim (refused): the claim looks again at once, without waiting", async () => {
    const claim: ReturnType<typeof looks> = looks(
      { job: null, lookAgain: true },
      { job: { id: "j-5" } },
    );

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: { id: "j-5" }, waited: true });
    expect(claim.count()).toBe(2);
    expect(elapsedMs).toBeLessThan(200);
  });

  test("a refused job and nothing behind it: the claim then waits as usual", async () => {
    const claim: ReturnType<typeof looks> = looks(
      { job: null, lookAgain: true },
      { job: null },
      { job: { id: "j-6" } },
    );

    enqueueAfter(200);

    const { value } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: { id: "j-6" }, waited: true });
    expect(claim.count()).toBe(3);
  });

  test("without a wait, a refused job is not looked past (as before #12448)", async () => {
    const claim: ReturnType<typeof looks> = looks(
      { job: null, lookAgain: true },
      { job: { id: "j-7" } },
    );

    expect(
      await AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 0,
        claimOnce: claim.claimOnce,
      }),
    ).toEqual({ job: null, waited: false });
    expect(claim.count()).toBe(1);
  });

  test("the agent leaving ends the wait at once, and no more is claimed for it", async () => {
    const controller: AbortController = new AbortController();
    const claim: ReturnType<typeof looks> = looks(
      { job: null },
      { job: { id: "never" } },
    );

    setTimeout((): void => {
      controller.abort();
    }, 100);

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        signal: controller.signal,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: null, waited: true });
    expect(claim.count()).toBe(1);
    expect(elapsedMs).toBeLessThan(1_000);
    expect(watchesOpen).toBe(0);
  });

  test("an agent gone before the claim starts: nothing is claimed", async () => {
    const controller: AbortController = new AbortController();
    controller.abort();
    const claim: ReturnType<typeof looks> = looks({ job: { id: "never" } });

    expect(
      await AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        signal: controller.signal,
        claimOnce: claim.claimOnce,
      }),
    ).toEqual({ job: null, waited: true });
    expect(claim.count()).toBe(0);
    expect(watchesOpen).toBe(0);
  });

  test("shutdown: a waiting claim is answered at once", async () => {
    const claim: ReturnType<typeof looks> = looks({ job: null });

    setTimeout((): void => {
      RunnerJobServiceClass.releasePendingJobWatches();
    }, 100);

    const { value, elapsedMs } = await timed(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: claim.claimOnce,
      }),
    );

    expect(value).toEqual({ job: null, waited: true });
    expect(elapsedMs).toBeLessThan(1_000);
    expect(watchesOpen).toBe(0);
  });

  test("a look that fails ends the claim with its error, and the watch is closed", async () => {
    await expect(
      AgentClaimLongPoll.claim<Job>({
        scope: AGENT,
        waitSeconds: 25,
        claimOnce: async (): Promise<AgentClaimAttempt<Job>> => {
          throw new Error("Postgres is down");
        },
      }),
    ).rejects.toThrow("Postgres is down");
    expect(watchesOpen).toBe(0);
  });

  test("a wait asked past the cap is held at most MAX_AGENT_CLAIM_WAIT_SECONDS", async () => {
    const waits: Array<number> = [];
    const watchPendingJobs: SpyInstance<
      typeof RunnerJobServiceClass.watchPendingJobs
    > = jest.mocked(RunnerJobServiceClass.watchPendingJobs) as never;
    const realWatch: (scope: PendingJobHintScope) => Promise<PendingJobWatch> =
      watchPendingJobs.getMockImplementation()!;

    watchPendingJobs.mockImplementation(
      async (scope: PendingJobHintScope): Promise<PendingJobWatch> => {
        const watch: PendingJobWatch = await realWatch(scope);

        return {
          wait: (timeoutMs: number): Promise<boolean> => {
            waits.push(timeoutMs);
            // Answer as if the time were up, without waiting it out.
            return watch.wait(0);
          },
          close: watch.close,
        };
      },
    );

    await AgentClaimLongPoll.claim<Job>({
      scope: AGENT,
      waitSeconds: 3600,
      claimOnce: looks({ job: null }).claimOnce,
    });

    expect(waits).toHaveLength(1);
    expect(waits[0]!).toBeLessThanOrEqual(MAX_AGENT_CLAIM_WAIT_SECONDS * 1000);
    expect(waits[0]!).toBeGreaterThan(
      MAX_AGENT_CLAIM_WAIT_SECONDS * 1000 - 1000,
    );
    expect(watchesOpen).toBe(0);
  });
});

describe("AgentClaimLongPoll.abortWhenClientLeaves", () => {
  class FakeResponse extends EventEmitter {
    public writableFinished: boolean = false;
  }

  test("the agent's connection closing before the answer aborts the claim", () => {
    const res: FakeResponse = new FakeResponse();
    const signal: AbortSignal = AgentClaimLongPoll.abortWhenClientLeaves(res);

    expect(signal.aborted).toBe(false);
    res.emit("close");
    expect(signal.aborted).toBe(true);
  });

  test("the connection closing after the answer was sent is not the agent leaving", () => {
    const res: FakeResponse = new FakeResponse();
    const signal: AbortSignal = AgentClaimLongPoll.abortWhenClientLeaves(res);

    res.writableFinished = true;
    res.emit("close");
    expect(signal.aborted).toBe(false);
  });
});

describe("AgentClaimLongPoll.closeConnectionWhenShuttingDown", () => {
  afterEach(() => {
    RunnerJobServiceClass.resetPendingJobWatchesForTests();
    jest.restoreAllMocks();
  });

  function headersSet(): Record<string, string> {
    const headers: Record<string, string> = {};

    AgentClaimLongPoll.closeConnectionWhenShuttingDown({
      setHeader: (name: string, value: string): void => {
        headers[name] = value;
      },
    });

    return headers;
  }

  test("a server that is not stopping keeps the agent's connection alive", () => {
    jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(false);

    expect(headersSet()).toEqual({});
  });

  test("once the claims are released at shutdown, the answer closes the connection", () => {
    jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(false);
    RunnerJobServiceClass.releasePendingJobWatches();

    expect(headersSet()).toEqual({ Connection: "close" });
  });

  test("as soon as the shutdown begins, even before the release", () => {
    jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(true);

    expect(headersSet()).toEqual({ Connection: "close" });
  });
});
