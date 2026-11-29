import { KeyedConcurrencyRelease } from "../../../../Server/Utils/KeyedConcurrencyLimiter";
import {
  PROBE_SCHEDULING_METRICS_KEY,
  ProbeSchedulingFleetClient,
  ProbeSchedulingFleetMetrics,
  ProbeSchedulingFleetView,
  STALE_AFTER_MS,
  getWorkRefusals,
} from "../../../../Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import ProbeSchedulingLane from "../../../../Server/Utils/Probe/ProbeSchedulingLane";
import {
  ProbeSchedulingBusyError,
  ProbeSchedulingLimiter,
  monitorTestLaneLimits,
} from "../../../../Server/Utils/Probe/ProbeSchedulingLimiter";
import {
  ProbeSchedulingMetrics,
  ProbeSchedulingMetricsSnapshot,
} from "../../../../Server/Utils/Probe/ProbeSchedulingMetrics";
import { ProbeWorkRefusals } from "../../../../Types/Probe/ProbeWorkRefusals";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHICH APP REPLICAS REFUSE THE PROBES THEIR WORK, FROM ANY ONE OF THEM
 * (OneUptime issues #11322 and #11323).
 *
 * Each replica's limiter keeps its refusal alarm's episodes; its metrics
 * put them in the view it writes to Valkey, and readWorkRefusals reads
 * every replica's - by name, with this replica's taken live - for a
 * probe's page, the master admins and OneUptime Health. The view
 * /metrics/probe-scheduling answers with, which nobody signs in to read,
 * names no replica and carries no episode. A view an older replica wrote
 * has none, a stale one is dropped, a garbled one ignored, and with Valkey
 * unreachable nothing is known.
 */

jest.mock("../../../../Server/Utils/Logger");

const MINUTE: number = 60 * 1000;
const START: number = Date.parse("2026-11-27T04:09:00.000Z");

// An in-memory hash, as the Valkey client answers.
class FakeValkey implements ProbeSchedulingFleetClient {
  public hashes: Map<string, Map<string, string>> = new Map<
    string,
    Map<string, string>
  >();
  public failing: boolean = false;

  private hash(key: string): Map<string, string> {
    if (this.failing) {
      throw new Error("Valkey is unreachable");
    }

    let hash: Map<string, string> | undefined = this.hashes.get(key);

    if (!hash) {
      hash = new Map<string, string>();
      this.hashes.set(key, hash);
    }

    return hash;
  }

  public async hset(
    key: string,
    field: string,
    value: string,
  ): Promise<number> {
    this.hash(key).set(field, value);
    return 1;
  }

  public async hgetall(key: string): Promise<Record<string, string>> {
    return Object.fromEntries(this.hash(key).entries());
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<number> {
    for (const field of fields) {
      this.hash(key).delete(field);
    }

    return fields.length;
  }

  public async expire(): Promise<number> {
    return 1;
  }
}

interface Replica {
  name: string;
  limiter: ProbeSchedulingLimiter;
  metrics: ProbeSchedulingMetrics;
  fleet: ProbeSchedulingFleetMetrics;
}

let valkey: FakeValkey = new FakeValkey();

const now: () => number = (): number => {
  return Date.now();
};

/*
 * An App replica: one work slot and no queue, so a request that finds the
 * slot taken is answered busy at once.
 */
function replica(name: string): Replica {
  const metrics: ProbeSchedulingMetrics = new ProbeSchedulingMetrics({
    replica: name,
    now: now,
  });
  const limiter: ProbeSchedulingLimiter = new ProbeSchedulingLimiter(
    {
      maxRunning: 1,
      maxRunningPerKey: 1,
      maxWaiting: 0,
      maxWaitingPerKey: 0,
      maxWaitMs: 5000,
    },
    monitorTestLaneLimits(1),
    metrics,
  );

  return {
    name: name,
    limiter: limiter,
    metrics: metrics,
    fleet: new ProbeSchedulingFleetMetrics(
      metrics,
      (): ProbeSchedulingFleetClient => {
        return valkey;
      },
      now,
    ),
  };
}

/*
 * Its slot lost two minutes before START: taken, and never given back
 * (27 November 2026).
 */
async function loseItsSlot(app: Replica): Promise<void> {
  jest.setSystemTime(START - 2 * MINUTE);
  await app.limiter.acquire("a request whose answer never went");
}

/*
 * `minutes` minutes of requests from `from`, `perMinute` a minute from the
 * probes taking turns: refused while its slot is lost, handed out (and the
 * slot given back) otherwise.
 */
async function ask(
  app: Replica,
  data: {
    from: number;
    minutes: number;
    probes: number;
    perMinute?: number | undefined;
  },
): Promise<{ refused: number; granted: number }> {
  const perMinute: number = data.perMinute ?? 30;
  let refused: number = 0;
  let granted: number = 0;

  for (let minute: number = 0; minute < data.minutes; minute++) {
    for (let request: number = 0; request < perMinute; request++) {
      jest.setSystemTime(
        data.from +
          minute * MINUTE +
          Math.floor((request * MINUTE) / perMinute),
      );

      try {
        const release: KeyedConcurrencyRelease = await app.limiter.acquire(
          `probe-${request % data.probes}`,
        );
        release();
        granted++;
      } catch (error) {
        expect(error).toBeInstanceOf(ProbeSchedulingBusyError);
        refused++;
      }
    }
  }

  return { refused, granted };
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(START);
  valkey = new FakeValkey();
});

afterEach(() => {
  jest.useRealTimers();
});

describe("a replica's refusals reach the others through Valkey", () => {
  test("a replica whose slot is lost puts its work lane's episode in its view, and any replica reads it by name, refusing now", async () => {
    const app: Replica = replica("oneuptime-app-7f9c5d8b4-x2kqp:1");
    const reader: Replica = replica("oneuptime-app-7f9c5d8b4-hm2zs:1");

    await loseItsSlot(app);

    const asked: { refused: number; granted: number } = await ask(app, {
      from: START,
      minutes: 5,
      probes: 4,
    });

    expect(asked).toEqual({ refused: 150, granted: 0 });

    await app.fleet.publish();

    const refusals: ProbeWorkRefusals | null =
      await reader.fleet.readWorkRefusals();

    expect(refusals).toEqual({
      replicas: [
        {
          replica: "oneuptime-app-7f9c5d8b4-x2kqp:1",
          since: new Date(START).toISOString(),
          // The fifth minute is still open: the fourth's end.
          lastRefusingAt: new Date(START + 4 * MINUTE).toISOString(),
          isRefusingNow: true,
          asked: 120,
          refused: 120,
          probes: 4,
        },
      ],
      replicasReporting: 2,
    });
  });

  test("a replica reads its own episode live, without waiting for its next write", async () => {
    const app: Replica = replica("app-a:1");

    await loseItsSlot(app);
    await ask(app, { from: START, minutes: 4, probes: 2 });

    const refusals: ProbeWorkRefusals | null =
      await app.fleet.readWorkRefusals();

    expect(
      refusals?.replicas.map((refusal: { replica: string }): string => {
        return refusal.replica;
      }),
    ).toEqual(["app-a:1"]);
    // Nothing written: its own view was read live.
    expect(valkey.hashes.get(PROBE_SCHEDULING_METRICS_KEY)?.size ?? 0).toBe(0);
  });

  test("replicas that hand out their work, and one that refused for two minutes, are in no episode", async () => {
    const healthy: Replica = replica("app-a:1");
    const burst: Replica = replica("app-b:1");
    const reader: Replica = replica("app-c:1");

    await ask(healthy, { from: START, minutes: 10, probes: 3 });

    const slot: KeyedConcurrencyRelease = await burst.limiter.acquire("held");
    await ask(burst, { from: START, minutes: 2, probes: 3 });
    slot();
    await ask(burst, { from: START + 2 * MINUTE, minutes: 3, probes: 3 });

    await healthy.fleet.publish();
    await burst.fleet.publish();

    expect(await reader.fleet.readWorkRefusals()).toEqual({
      replicas: [],
      replicasReporting: 3,
    });
  });

  test("/metrics/probe-scheduling's view, read by anyone, names no replica and carries no episode", async () => {
    const app: Replica = replica("oneuptime-app-7f9c5d8b4-x2kqp:1");
    const reader: Replica = replica("oneuptime-app-7f9c5d8b4-hm2zs:1");

    await loseItsSlot(app);
    await ask(app, { from: START, minutes: 5, probes: 4 });
    await app.fleet.publish();

    const view: ProbeSchedulingFleetView = await reader.fleet.read();
    const json: string = JSON.stringify(view);

    expect(view.replicasReporting).toBe(2);
    expect(view.refusalsPerMinute).toBeGreaterThan(0);
    expect(json).not.toContain("x2kqp");
    expect(json).not.toContain("hm2zs");
    expect(json).not.toContain("refusalEpisodes");
    expect(json).not.toContain("isRefusingNow");
  });

  test("with Valkey unreachable nothing is known of the others: null, even of a replica that refuses", async () => {
    const app: Replica = replica("app-a:1");

    await loseItsSlot(app);
    await ask(app, { from: START, minutes: 5, probes: 2 });

    valkey.failing = true;

    expect(await app.fleet.readWorkRefusals()).toBeNull();
  });
});

// A view as a replica writes it, with the given refusal episodes.
function view(data: {
  replica: string;
  at: number;
  refusalEpisodes?: unknown;
}): ProbeSchedulingMetricsSnapshot {
  const snapshot: ProbeSchedulingMetricsSnapshot = new ProbeSchedulingMetrics({
    replica: data.replica,
    now: (): number => {
      return data.at;
    },
  }).snapshot();

  if (data.refusalEpisodes === undefined) {
    delete snapshot.refusalEpisodes;
  } else {
    (snapshot as unknown as { refusalEpisodes: unknown }).refusalEpisodes =
      data.refusalEpisodes;
  }

  return snapshot;
}

function workEpisode(data: {
  since: number;
  lastRefusingAt?: number;
  isRefusingNow?: boolean;
  probes?: number;
  lane?: string;
}): Record<string, unknown> {
  return {
    lane: data.lane || ProbeSchedulingLane.Work,
    since: data.since,
    lastRefusingAt: data.lastRefusingAt ?? data.since + 5 * MINUTE,
    isRefusingNow: data.isRefusingNow ?? true,
    asked: 300,
    refused: 290,
    probes: data.probes ?? 12,
  };
}

describe("the views, read strictly", () => {
  test("each replica in an episode, the one that began first first", () => {
    const refusals: ProbeWorkRefusals = getWorkRefusals([
      view({
        replica: "app-b:1",
        at: START + 20 * MINUTE,
        refusalEpisodes: [workEpisode({ since: START + 2 * MINUTE })],
      }),
      view({ replica: "app-c:1", at: START + 20 * MINUTE }),
      view({
        replica: "app-a:1",
        at: START + 20 * MINUTE,
        refusalEpisodes: [
          workEpisode({
            since: START,
            isRefusingNow: false,
            probes: 3,
          }),
        ],
      }),
    ]);

    expect(refusals.replicasReporting).toBe(3);
    expect(refusals.replicas).toEqual([
      {
        replica: "app-a:1",
        since: new Date(START).toISOString(),
        lastRefusingAt: new Date(START + 5 * MINUTE).toISOString(),
        isRefusingNow: false,
        asked: 300,
        refused: 290,
        probes: 3,
      },
      {
        replica: "app-b:1",
        since: new Date(START + 2 * MINUTE).toISOString(),
        lastRefusingAt: new Date(START + 7 * MINUTE).toISOString(),
        isRefusingNow: true,
        asked: 300,
        refused: 290,
        probes: 12,
      },
    ]);
  });

  test("a view an older replica wrote, the Test Monitor lane's episode, and anything garbled are no work refused", () => {
    const refusals: ProbeWorkRefusals = getWorkRefusals([
      view({ replica: "older:1", at: START }),
      view({
        replica: "tests:1",
        at: START,
        refusalEpisodes: [
          workEpisode({
            since: START,
            lane: ProbeSchedulingLane.MonitorTests,
          }),
        ],
      }),
      view({ replica: "garbled-1:1", at: START, refusalEpisodes: "yes" }),
      view({
        replica: "garbled-2:1",
        at: START,
        refusalEpisodes: [null, 7, { lane: ProbeSchedulingLane.Work }],
      }),
      view({
        replica: "garbled-3:1",
        at: START,
        refusalEpisodes: [{ ...workEpisode({ since: START }), probes: -1 }],
      }),
      view({
        replica: "garbled-4:1",
        at: START,
        refusalEpisodes: [
          { ...workEpisode({ since: START }), since: "yesterday" },
        ],
      }),
    ]);

    expect(refusals).toEqual({ replicas: [], replicasReporting: 6 });
  });

  test("a replica that stopped writing drops out, its episode with it", async () => {
    const reader: Replica = replica("app-c:1");

    jest.setSystemTime(START + 40 * MINUTE);

    for (const [name, at] of [
      ["gone:1", START + 40 * MINUTE - STALE_AFTER_MS - 1],
      ["fresh:1", START + 40 * MINUTE - 1000],
    ] as Array<[string, number]>) {
      await valkey.hset(
        PROBE_SCHEDULING_METRICS_KEY,
        name,
        JSON.stringify(
          view({
            replica: name,
            at: at,
            refusalEpisodes: [workEpisode({ since: START })],
          }),
        ),
      );
    }

    const refusals: ProbeWorkRefusals | null =
      await reader.fleet.readWorkRefusals();

    expect(
      refusals?.replicas.map((refusal: { replica: string }): string => {
        return refusal.replica;
      }),
    ).toEqual(["fresh:1"]);
    expect(
      Array.from(valkey.hashes.get(PROBE_SCHEDULING_METRICS_KEY)!.keys()),
    ).toEqual(["fresh:1"]);
  });
});
