import InvestigationCoverage, {
  AlertSignal,
  CoverageOutcome,
  MAX_ALERTS_COVERED_PER_RUN,
} from "../../../../Server/Utils/AI/SRE/InvestigationCoverage";
import InvestigationRules from "../../../../Server/Utils/AI/SRE/InvestigationRules";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AIRunService from "../../../../Server/Services/AIRunService";
import AlertService from "../../../../Server/Services/AlertService";
import ReadAudienceReader from "../../../../Server/Utils/ReadAudience/ReadAudienceReader";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import ObjectID from "../../../../Types/ObjectID";
import timers from "timers";
import {
  connectTestRedis,
  TestRedisClient,
} from "../../TestingUtils/Redis/TestRedisClient";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * A STORM OF ONE SIGNAL, OF ONE CRITERIA'S SERIES OR OF ONE EPISODE, THROUGH
 * THE REAL LOCK (#12350, #12573).
 *
 * The alerts of a storm arrive together: each looks for an investigation of
 * its storm to join before any exists, finds none, and would start one of
 * its own. InvestigationCoverage takes the storm's lock - of the episode,
 * else of the monitor's criteria whatever the series (Semaphore, on
 * Valkey) - to start the first run, and every alert looks again under it.
 * Here the alerts go through the real coverOrEnqueue and the real lock, all
 * at once, against a table of runs and alerts kept in memory that answers
 * after a little while, as the database does, and that joins a run as
 * AIRunService.coverAlert's UPDATE does (AIRunCoverAlertPostgres runs that
 * UPDATE on Postgres). Without the lock's second look, every alert of the
 * storm starts its own run.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310. Locally,
 * a disposable one:
 *
 *   docker run -d --rm -p 16396:6379 valkey/valkey:9.1-alpine
 *   INVESTIGATION_COVERAGE_TEST_REDIS_URL=redis://localhost:16396 \
 *     npx jest Tests/Server/Utils/AI/InvestigationCoverageValkey.test.ts
 *
 * A held lock is kept on a timer redis-semaphore unref()s; jsdom's
 * setInterval returns a bare number with no unref(), so the suite swaps in
 * the real Node timers for its run, as SecurityProjectWorkValkey does.
 */

const redisUrl: string | undefined =
  process.env["INVESTIGATION_COVERAGE_TEST_REDIS_URL"];

// A run of the table: the columns coverage reads and writes.
interface RunRow {
  id: ObjectID;
  monitorId: ObjectID;
  alertId: ObjectID;
  status: "Queued" | "Running" | "Completed";
  coveredAlertIds: Array<string>;
}

const projectId: ObjectID = ObjectID.generate();
const monitorId: ObjectID = ObjectID.generate();

let client: TestRedisClient;
let jsdomSetInterval: typeof globalThis.setInterval;
let jsdomClearInterval: typeof globalThis.clearInterval;
let runs: Array<RunRow> = [];
let alerts: Map<string, Alert> = new Map<string, Alert>();
let runsStarted: number = 0;

// The database's answer comes a little later, and in no set order.
async function databaseLatency(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 1 + Math.floor(Math.random() * 4));
  });
}

function newAlert(signal: AlertSignal): ObjectID {
  const id: ObjectID = ObjectID.generate();

  alerts.set(id.toString(), {
    id,
    monitorId: signal.monitorId,
    createdCriteriaId: signal.criteriaId,
    seriesFingerprint: signal.seriesFingerprint,
    alertEpisodeId: signal.alertEpisodeId,
    isPrivate: false,
    alertNumber: alerts.size + 1,
  } as unknown as Alert);

  return id;
}

// The values a QueryHelper operator binds apart from its SQL.
function boundValues(operator: unknown): Array<string> {
  return Object.values(
    (
      operator as
        | { objectLiteralParameters?: Record<string, unknown> }
        | undefined
    )?.objectLiteralParameters || {},
  )
    .flat()
    .map((value: unknown): string => {
      return String(value);
    });
}

// AIInvestigationQueue.enqueue, as far as coverage goes: a Queued run.
function enqueueFor(alertId: ObjectID): () => Promise<ObjectID | null> {
  return async (): Promise<ObjectID | null> => {
    await databaseLatency();
    const id: ObjectID = ObjectID.generate();
    runs.push({
      id,
      monitorId: alerts.get(alertId.toString())!.monitorId!,
      alertId,
      status: "Queued",
      coveredAlertIds: [],
    });
    runsStarted++;
    await databaseLatency();
    return id;
  };
}

async function storm(
  alertsOfStorm: Array<{ alertId: ObjectID; signal: AlertSignal }>,
): Promise<Array<CoverageOutcome>> {
  return Promise.all(
    alertsOfStorm.map(
      (alert: {
        alertId: ObjectID;
        signal: AlertSignal;
      }): Promise<CoverageOutcome> => {
        return InvestigationCoverage.coverOrEnqueue({
          projectId,
          alertId: alert.alertId,
          signal: alert.signal,
          enqueue: enqueueFor(alert.alertId),
        });
      },
    ),
  );
}

function runOf(alertId: ObjectID): RunRow | undefined {
  return runs.find((run: RunRow): boolean => {
    return run.alertId.toString() === alertId.toString();
  });
}

beforeAll(async () => {
  jsdomSetInterval = globalThis.setInterval;
  jsdomClearInterval = globalThis.clearInterval;
  globalThis.setInterval = timers.setInterval as typeof globalThis.setInterval;
  globalThis.clearInterval =
    timers.clearInterval as typeof globalThis.clearInterval;

  client = await connectTestRedis(redisUrl);
});

afterAll(async () => {
  client.disconnect();
  globalThis.setInterval = jsdomSetInterval;
  globalThis.clearInterval = jsdomClearInterval;
});

beforeEach(() => {
  runs = [];
  alerts = new Map<string, Alert>();
  runsStarted = 0;

  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(client as unknown as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest
    .spyOn(ReadAudienceReader, "readNarrowingPermissions")
    .mockResolvedValue({ ownedOnlyPermissions: [], labelledPermissions: [] });
  // A project with no AI rules: the same (none) decide every alert.
  jest
    .spyOn(InvestigationRules, "getAlertRuleKeys")
    .mockImplementation(
      async (data: {
        alertIds: Array<ObjectID>;
      }): Promise<Map<string, string>> => {
        await databaseLatency();
        return new Map<string, string>(
          data.alertIds.map((id: ObjectID): [string, string] => {
            return [id.toString(), ""];
          }),
        );
      },
    );

  // The runs in flight of a monitor, or of some alerts, oldest first.
  jest.spyOn(AIRunService, "findBy").mockImplementation((async (data: {
    query: { monitorId?: ObjectID; triggeredByAlertId?: unknown };
  }): Promise<Array<AIRun>> => {
    await databaseLatency();
    const ofMonitor: string | undefined = data.query.monitorId?.toString();
    const ofAlerts: Array<string> = ofMonitor
      ? []
      : boundValues(data.query.triggeredByAlertId);

    return runs
      .filter((run: RunRow): boolean => {
        return (
          (ofMonitor
            ? run.monitorId.toString() === ofMonitor
            : ofAlerts.includes(run.alertId.toString())) &&
          (run.status === "Queued" || run.status === "Running")
        );
      })
      .slice(0, 10)
      .map((run: RunRow): AIRun => {
        return {
          id: run.id,
          triggeredByAlertId: run.alertId,
        } as unknown as AIRun;
      });
  }) as unknown as typeof AIRunService.findBy);

  jest.spyOn(AlertService, "findBy").mockImplementation((async (data: {
    query: { _id: unknown; alertEpisodeId?: ObjectID };
    limit: number;
  }): Promise<Array<Alert>> => {
    await databaseLatency();

    // An episode's other alerts (QueryHelper.notEquals), latest first.
    if (data.query.alertEpisodeId) {
      const episodeId: string = data.query.alertEpisodeId.toString();
      const leftOut: Array<string> = boundValues(data.query._id);

      return [...alerts.values()]
        .filter((alert: Alert): boolean => {
          return (
            alert.alertEpisodeId?.toString() === episodeId &&
            !leftOut.includes(alert.id!.toString())
          );
        })
        .reverse()
        .slice(0, data.limit);
    }

    // The alerts QueryHelper.any names.
    return boundValues(data.query._id)
      .map((id: string): Alert | undefined => {
        return alerts.get(id);
      })
      .filter((alert: Alert | undefined): alert is Alert => {
        return alert !== undefined;
      });
  }) as unknown as typeof AlertService.findBy);

  // The join, one statement: the row's conditions and its append at once.
  jest
    .spyOn(AIRunService, "coverAlert")
    .mockImplementation(
      async (data: {
        runId: ObjectID;
        alertId: ObjectID;
        maxCoveredAlerts: number;
      }): Promise<boolean> => {
        await databaseLatency();
        const run: RunRow | undefined = runs.find((row: RunRow): boolean => {
          return row.id.toString() === data.runId.toString();
        });

        if (
          !run ||
          (run.status !== "Queued" && run.status !== "Running") ||
          run.alertId.toString() === data.alertId.toString() ||
          run.coveredAlertIds.length >= data.maxCoveredAlerts ||
          run.coveredAlertIds.includes(data.alertId.toString())
        ) {
          return false;
        }

        run.coveredAlertIds.push(data.alertId.toString());
        return true;
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a storm of alerts of one signal, through the real lock on Valkey", () => {
  const signal: AlertSignal = {
    monitorId,
    criteriaId: "criteria-offline",
    seriesFingerprint: "series-host-a",
  };

  test("50 alerts that arrive together start one investigation, which covers the other 49", async () => {
    const storming: Array<{ alertId: ObjectID; signal: AlertSignal }> =
      Array.from({ length: 50 }, () => {
        return { alertId: newAlert(signal), signal };
      });

    const outcomes: Array<CoverageOutcome> = await storm(storming);

    expect(runsStarted).toBe(1);
    expect(runs).toHaveLength(1);

    const run: RunRow = runs[0]!;
    const started: Array<CoverageOutcome> = outcomes.filter(
      (outcome: CoverageOutcome): boolean => {
        return !outcome.covered;
      },
    );

    expect(started).toEqual([{ covered: false, enqueuedRunId: run.id }]);

    for (const outcome of outcomes) {
      if (outcome.covered) {
        expect(outcome.coveringRun.runId.toString()).toBe(run.id.toString());
        expect(outcome.coveringRun.alertId.toString()).toBe(
          run.alertId.toString(),
        );
      }
    }

    // Every other alert of the storm, each once.
    expect([...run.coveredAlertIds].sort()).toEqual(
      storming
        .map((alert: { alertId: ObjectID }): string => {
          return alert.alertId.toString();
        })
        .filter((id: string): boolean => {
          return id !== run.alertId.toString();
        })
        .sort(),
    );
  });

  test("50 alerts of one criteria on 50 series, within a minute, start one investigation, which covers the other 49 (#12573)", async () => {
    const ofSeries: (index: number) => {
      alertId: ObjectID;
      signal: AlertSignal;
    } = (index: number): { alertId: ObjectID; signal: AlertSignal } => {
      const each: AlertSignal = {
        ...signal,
        seriesFingerprint: `series-host-${index}`,
      };
      return { alertId: newAlert(each), signal: each };
    };

    await storm(
      Array.from({ length: 30 }, (_value: unknown, index: number) => {
        return ofSeries(index);
      }),
    );

    // The run has started by the time the rest of the minute's alerts come.
    expect(runs).toHaveLength(1);
    runs[0]!.status = "Running";

    await storm(
      Array.from({ length: 20 }, (_value: unknown, index: number) => {
        return ofSeries(30 + index);
      }),
    );

    expect(runsStarted).toBe(1);
    expect(runs[0]!.coveredAlertIds).toHaveLength(49);
    // Each of the 50 series, once.
    expect(
      new Set(
        [runs[0]!.alertId.toString(), ...runs[0]!.coveredAlertIds].map(
          (id: string): string | undefined => {
            return alerts.get(id)?.seriesFingerprint;
          },
        ),
      ).size,
    ).toBe(50);
  });

  test("the alerts of two criteria of one monitor, on many series, interleaved, start one investigation each", async () => {
    const storming: Array<{ alertId: ObjectID; signal: AlertSignal }> =
      Array.from({ length: 40 }, (_value: unknown, index: number) => {
        const each: AlertSignal = {
          monitorId,
          criteriaId: index % 2 === 0 ? "criteria-offline" : "criteria-slow",
          seriesFingerprint: `series-host-${index}`,
        };
        return { alertId: newAlert(each), signal: each };
      });

    await storm(storming);

    expect(runs).toHaveLength(2);

    for (const run of runs) {
      const runCriteria: string | undefined = alerts.get(
        run.alertId.toString(),
      )?.createdCriteriaId;

      expect(run.coveredAlertIds).toHaveLength(19);

      for (const id of run.coveredAlertIds) {
        expect(alerts.get(id)?.createdCriteriaId).toBe(runCriteria);
      }
    }
  });

  test("the alerts of one episode, from three monitors, arriving together start one investigation (#12573)", async () => {
    const alertEpisodeId: ObjectID = ObjectID.generate();
    const monitorIds: Array<ObjectID> = [
      monitorId,
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    const storming: Array<{ alertId: ObjectID; signal: AlertSignal }> =
      Array.from({ length: 60 }, (_value: unknown, index: number) => {
        const each: AlertSignal = {
          monitorId: monitorIds[index % 3]!,
          criteriaId: `criteria-${index % 3}`,
          seriesFingerprint: `series-host-${index}`,
          alertEpisodeId,
        };
        return { alertId: newAlert(each), signal: each };
      });

    await storm(storming);

    expect(runsStarted).toBe(1);
    expect(runs[0]!.coveredAlertIds).toHaveLength(59);
  });

  test("a storm larger than one run may cover starts the next run when the first is full", async () => {
    const storming: Array<{ alertId: ObjectID; signal: AlertSignal }> =
      Array.from({ length: MAX_ALERTS_COVERED_PER_RUN + 21 }, () => {
        return { alertId: newAlert(signal), signal };
      });

    await storm(storming);

    expect(runs).toHaveLength(2);
    expect(
      runs
        .map((run: RunRow): number => {
          return run.coveredAlertIds.length;
        })
        .sort((a: number, b: number) => {
          return b - a;
        }),
    ).toEqual([MAX_ALERTS_COVERED_PER_RUN, 19]);
    // No alert is in two runs, and each of the storm's is in one.
    const everyAlert: Array<string> = runs.flatMap(
      (run: RunRow): Array<string> => {
        return [run.alertId.toString(), ...run.coveredAlertIds];
      },
    );

    expect(new Set(everyAlert).size).toBe(storming.length);
    expect(everyAlert).toHaveLength(storming.length);
  }, 60000);

  test("an alert of a signal whose investigation has settled starts a new one, which the next alerts join", async () => {
    const first: ObjectID = newAlert(signal);
    await storm([{ alertId: first, signal }]);
    runOf(first)!.status = "Completed";

    const storming: Array<{ alertId: ObjectID; signal: AlertSignal }> =
      Array.from({ length: 10 }, () => {
        return { alertId: newAlert(signal), signal };
      });

    await storm(storming);

    expect(runs).toHaveLength(2);
    expect(runOf(first)!.coveredAlertIds).toEqual([]);
    expect(runs[1]!.coveredAlertIds).toHaveLength(9);
  });

  test("every lock the storm took is given back", async () => {
    await storm(
      Array.from({ length: 20 }, () => {
        return { alertId: newAlert(signal), signal };
      }),
    );

    // redis-semaphore keeps a mutex at mutex:<namespace>-<key>.
    const key: string = `mutex:InvestigationCoverage-${InvestigationCoverage.getLockKey(
      { projectId, signal },
    )}`;

    await expect(client.exists(key)).resolves.toBe(0);
  });
});
