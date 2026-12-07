import InvestigationCoverage, {
  AlertSignal,
  CoverageOutcome,
  CoveringRun,
  INVESTIGATION_COVERAGE_LOCK_NAMESPACE,
  MAX_ALERTS_COVERED_PER_RUN,
  MAX_COVERING_RUNS_READ,
  MAX_EPISODE_ALERTS_READ,
} from "../../../../Server/Utils/AI/SRE/InvestigationCoverage";
import InvestigationRules from "../../../../Server/Utils/AI/SRE/InvestigationRules";
import RemediationHandoff from "../../../../Server/Utils/AI/SRE/RemediationHandoff";
import { MarkdownText } from "../../../../Utils/Markdown/FeedMarkdown";
import AIRunService from "../../../../Server/Services/AIRunService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import ReadAudienceReader from "../../../../Server/Utils/ReadAudience/ReadAudienceReader";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * ONE INVESTIGATION OF A SIGNAL, OR OF A STORM, AT A TIME (#12350, #12573).
 *
 * A new alert of a signal OneUptime AI is already investigating - an alert
 * investigation of the same monitor, criteria and series, Queued or
 * Running - joins that run instead of starting its own, and so does an
 * alert of another series of the same criteria, or of the same alert
 * episode, that the same AI rules decide; when the run completes its report
 * is posted on every alert it covers, opened by a line that names that
 * alert's series, and when it settles every one of them is handed to auto
 * remediation. Here, with the
 * database, the lock and the read narrowing stubbed: which runs may cover
 * an alert, when the lock is taken, what falls back to the alert's own run,
 * and what a settled run does for the alerts it covers.
 * InvestigationCoverageValkey runs a storm of alerts through the real lock;
 * AIRunCoverAlertPostgres runs the join's UPDATE on Postgres.
 */

const projectId: ObjectID = ObjectID.generate();
const monitorId: ObjectID = ObjectID.generate();

// A find's arguments, as the services take them.
interface FindRead {
  query: Record<string, unknown>;
  [key: string]: unknown;
}

// A QueryHelper operator: SQL from a column alias, values bound apart.
interface RawOperator {
  objectLiteralParameters?: Record<string, unknown> | undefined;
  getSql: (alias: string) => string;
}

const COLUMN: string = '"AIRun"."column"';

function sqlOf(operator: unknown): string {
  return (operator as RawOperator).getSql(COLUMN);
}

function boundValues(operator: unknown): Array<unknown> {
  return Object.values((operator as RawOperator).objectLiteralParameters || {});
}

const signal: AlertSignal = {
  monitorId,
  criteriaId: "criteria-offline",
  seriesFingerprint: "series-host-a",
};

function aRun(alertId: ObjectID): AIRun {
  return {
    id: ObjectID.generate(),
    triggeredByAlertId: alertId,
  } as unknown as AIRun;
}

function anAlert(data: {
  id: ObjectID;
  monitorId?: ObjectID | undefined;
  criteriaId?: string | undefined;
  seriesFingerprint?: string | undefined;
  seriesLabels?: Record<string, string> | undefined;
  alertEpisodeId?: ObjectID | undefined;
  isPrivate?: boolean | undefined;
  alertNumber?: number | undefined;
  alertNumberWithPrefix?: string | undefined;
}): Alert {
  return {
    id: data.id,
    monitorId: "monitorId" in data ? data.monitorId : monitorId,
    createdCriteriaId: data.criteriaId,
    seriesFingerprint: data.seriesFingerprint,
    seriesLabels: data.seriesLabels,
    alertEpisodeId: data.alertEpisodeId,
    isPrivate: data.isPrivate,
    alertNumber: data.alertNumber,
    alertNumberWithPrefix: data.alertNumberWithPrefix,
  } as unknown as Alert;
}

// An alert of the signal, and its run in flight.
function inFlight(overrides: Partial<Parameters<typeof anAlert>[0]> = {}): {
  run: AIRun;
  alert: Alert;
} {
  const alertId: ObjectID = ObjectID.generate();

  return {
    run: aRun(alertId),
    alert: anAlert({
      id: alertId,
      criteriaId: signal.criteriaId,
      seriesFingerprint: signal.seriesFingerprint,
      isPrivate: false,
      alertNumber: 42,
      ...overrides,
    }),
  };
}

function mockInFlight(runs: Array<{ run: AIRun; alert: Alert }>): {
  findRuns: jest.SpyInstance;
  findAlerts: jest.SpyInstance;
} {
  const findRuns: jest.SpyInstance = jest
    .spyOn(AIRunService, "findBy")
    .mockResolvedValue(
      runs.map((entry: { run: AIRun; alert: Alert }): AIRun => {
        return entry.run;
      }),
    );
  const findAlerts: jest.SpyInstance = jest
    .spyOn(AlertService, "findBy")
    .mockResolvedValue(
      runs.map((entry: { run: AIRun; alert: Alert }): Alert => {
        return entry.alert;
      }),
    );

  return { findRuns, findAlerts };
}

function mockNarrowing(data: {
  ownedOnly?: Array<string>;
  labelled?: Array<string>;
}): jest.SpyInstance {
  return jest
    .spyOn(ReadAudienceReader, "readNarrowingPermissions")
    .mockResolvedValue({
      ownedOnlyPermissions: data.ownedOnly || [],
      labelledPermissions: data.labelled || [],
    });
}

function mockLock(): { lock: jest.SpyInstance; release: jest.SpyInstance } {
  const lock: jest.SpyInstance = jest
    .spyOn(Semaphore, "lock")
    .mockResolvedValue({} as unknown as SemaphoreMutex);
  const release: jest.SpyInstance = jest
    .spyOn(Semaphore, "release")
    .mockResolvedValue(undefined);

  return { lock, release };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("InvestigationCoverage.findCoveringRuns", () => {
  const alertId: ObjectID = ObjectID.generate();

  test("reads the signal's alert investigations in flight, oldest first, of the alert's provider pick", async () => {
    const { findRuns } = mockInFlight([]);
    const llmProviderId: ObjectID = ObjectID.generate();

    await InvestigationCoverage.findCoveringRuns({
      projectId,
      alertId,
      signal,
      llmProviderId,
    });

    const read: FindRead = findRuns.mock.calls[0]![0] as FindRead;

    expect(read).toMatchObject({
      select: { _id: true, triggeredByAlertId: true },
      sort: { createdAt: SortOrder.Ascending },
      limit: MAX_COVERING_RUNS_READ,
      skip: 0,
      props: { isRoot: true },
    });
    expect(Object.keys(read.query).sort()).toEqual(
      [
        "llmProviderId",
        "monitorId",
        "projectId",
        "runType",
        "status",
        "triggeredByAlertId",
        "triggeredByIncidentId",
      ].sort(),
    );
    expect(read.query["projectId"]).toBe(projectId);
    expect(read.query["monitorId"]).toBe(monitorId);
    expect(read.query["runType"]).toBe(AIRunType.Investigation);
    expect(read.query["llmProviderId"]).toBe(llmProviderId);
    expect(boundValues(read.query["status"])).toEqual([
      [AIRunStatus.Queued, AIRunStatus.Running],
    ]);
    expect(sqlOf(read.query["triggeredByAlertId"])).toBe(
      `(${COLUMN} IS NOT NULL)`,
    );
    expect(sqlOf(read.query["triggeredByIncidentId"])).toBe(
      `(${COLUMN} IS NULL)`,
    );
  });

  test("an alert no rule picks a provider for joins only a run with no pick either", async () => {
    const { findRuns } = mockInFlight([]);

    await InvestigationCoverage.findCoveringRuns({
      projectId,
      alertId,
      signal,
    });

    expect(
      sqlOf((findRuns.mock.calls[0]![0] as FindRead).query["llmProviderId"]),
    ).toBe(`(${COLUMN} IS NULL)`);
  });

  test("keeps the runs of the same criteria and series, numbered as the Dashboard numbers alerts", async () => {
    const prefixed: { run: AIRun; alert: Alert } = inFlight({
      alertNumberWithPrefix: "ALT-7",
    });
    const plain: { run: AIRun; alert: Alert } = inFlight({ alertNumber: 9 });
    mockInFlight([prefixed, plain]);

    const runs: Array<CoveringRun> =
      await InvestigationCoverage.findCoveringRuns({
        projectId,
        alertId,
        signal,
      });

    expect(runs).toEqual([
      {
        runId: prefixed.run.id,
        alertId: prefixed.alert.id,
        alertNumber: "ALT-7",
        coverage: "signal",
      },
      {
        runId: plain.run.id,
        alertId: plain.alert.id,
        alertNumber: "#9",
        coverage: "signal",
      },
    ]);
  });

  test("another criteria, another monitor or a private alert is another report", async () => {
    mockInFlight([
      inFlight({ criteriaId: "criteria-slow" }),
      inFlight({ monitorId: ObjectID.generate() }),
      inFlight({ isPrivate: true }),
    ]);

    await expect(
      InvestigationCoverage.findCoveringRuns({ projectId, alertId, signal }),
    ).resolves.toEqual([]);
  });

  test("another series of the same criteria is a run of the storm (#12573)", async () => {
    const hostB: { run: AIRun; alert: Alert } = inFlight({
      seriesFingerprint: "series-host-b",
    });
    const noSeries: { run: AIRun; alert: Alert } = inFlight({
      seriesFingerprint: undefined,
    });
    mockInFlight([hostB, noSeries]);

    const runs: Array<CoveringRun> =
      await InvestigationCoverage.findCoveringRuns({
        projectId,
        alertId,
        signal,
      });

    expect(
      runs.map((run: CoveringRun): [string, string] => {
        return [run.runId.toString(), run.coverage];
      }),
    ).toEqual([
      [hostB.run.id!.toString(), "series"],
      [noSeries.run.id!.toString(), "series"],
    ]);
  });

  test("an alert no criteria opened is not of a storm: another series is another report", async () => {
    mockInFlight([
      inFlight({ criteriaId: undefined, seriesFingerprint: "series-host-b" }),
    ]);

    await expect(
      InvestigationCoverage.findCoveringRuns({
        projectId,
        alertId,
        signal: { monitorId, seriesFingerprint: "series-host-a" },
      }),
    ).resolves.toEqual([]);
  });

  test("an alert of an episode looks for the runs of the episode's latest alerts too, of any monitor, after its monitor's", async () => {
    const alertEpisodeId: ObjectID = ObjectID.generate();
    const ofMonitor: { run: AIRun; alert: Alert } = inFlight();
    const ofEpisode: { run: AIRun; alert: Alert } = inFlight({
      monitorId: ObjectID.generate(),
      criteriaId: "criteria-db-down",
      seriesFingerprint: undefined,
      alertEpisodeId,
    });
    const ofAnotherEpisode: { run: AIRun; alert: Alert } = inFlight({
      monitorId: ObjectID.generate(),
      alertEpisodeId: ObjectID.generate(),
    });

    const findRuns: jest.SpyInstance = jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValueOnce([ofMonitor.run])
      .mockResolvedValueOnce([
        ofMonitor.run,
        ofEpisode.run,
        ofAnotherEpisode.run,
      ]);
    const findAlerts: jest.SpyInstance = jest
      .spyOn(AlertService, "findBy")
      .mockResolvedValueOnce([ofEpisode.alert, ofAnotherEpisode.alert])
      .mockResolvedValueOnce([
        ofMonitor.alert,
        ofEpisode.alert,
        ofAnotherEpisode.alert,
      ]);

    const runs: Array<CoveringRun> =
      await InvestigationCoverage.findCoveringRuns({
        projectId,
        alertId,
        signal: { ...signal, alertEpisodeId },
      });

    expect(
      runs.map((run: CoveringRun): [string, string] => {
        return [run.runId.toString(), run.coverage];
      }),
    ).toEqual([
      [ofMonitor.run.id!.toString(), "signal"],
      [ofEpisode.run.id!.toString(), "episode"],
    ]);

    // The episode's latest other alerts, then their runs in flight.
    const episodeRead: FindRead = findAlerts.mock.calls[0]![0] as FindRead;

    expect(episodeRead).toMatchObject({
      select: { _id: true },
      limit: MAX_EPISODE_ALERTS_READ,
      props: { isRoot: true },
    });
    expect(episodeRead.query["projectId"]).toBe(projectId);
    expect(episodeRead.query["alertEpisodeId"]).toBe(alertEpisodeId);
    expect(boundValues(episodeRead.query["_id"])).toEqual([alertId.toString()]);

    const episodeRuns: FindRead = findRuns.mock.calls[1]![0] as FindRead;

    expect(episodeRuns.query["monitorId"]).toBeUndefined();
    expect(episodeRuns.query["llmProviderId"]).toBeDefined();
    expect(boundValues(episodeRuns.query["triggeredByAlertId"])).toEqual([
      [ofEpisode.alert.id!.toString(), ofAnotherEpisode.alert.id!.toString()],
    ]);
  });

  test("an alert in no episode reads no episode: its monitor's runs, and their alerts", async () => {
    const { findRuns, findAlerts } = mockInFlight([inFlight()]);

    await InvestigationCoverage.findCoveringRuns({
      projectId,
      alertId,
      signal,
    });

    expect(findRuns).toHaveBeenCalledTimes(1);
    expect(findAlerts).toHaveBeenCalledTimes(1);
    expect(
      (findAlerts.mock.calls[0]![0] as FindRead).query["alertEpisodeId"],
    ).toBeUndefined();
  });

  test("an alert with no criteria and no series is the signal of another such alert", async () => {
    const bare: { run: AIRun; alert: Alert } = inFlight({
      criteriaId: undefined,
      seriesFingerprint: undefined,
    });
    mockInFlight([bare]);

    const runs: Array<CoveringRun> =
      await InvestigationCoverage.findCoveringRuns({
        projectId,
        alertId,
        signal: { monitorId },
      });

    expect(
      runs.map((run: CoveringRun): string => {
        return run.runId.toString();
      }),
    ).toEqual([bare.run.id!.toString()]);
  });

  test("never the alert's own run, and reads no alert when no other run is in flight", async () => {
    const own: AIRun = aRun(alertId);
    const { findAlerts } = mockInFlight([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([own]);

    await expect(
      InvestigationCoverage.findCoveringRuns({ projectId, alertId, signal }),
    ).resolves.toEqual([]);
    expect(findAlerts).not.toHaveBeenCalled();
  });
});

describe("InvestigationCoverage.coverOrEnqueue", () => {
  const alertId: ObjectID = ObjectID.generate();

  function coverOrEnqueue(
    enqueue: () => Promise<ObjectID | null>,
  ): Promise<CoverageOutcome> {
    return InvestigationCoverage.coverOrEnqueue({
      projectId,
      alertId,
      signal,
      enqueue,
    });
  }

  test("a run of the signal in flight covers the alert: no lock, no run of its own", async () => {
    const covering: { run: AIRun; alert: Alert } = inFlight({
      alertNumberWithPrefix: "ALT-42",
    });
    mockInFlight([covering]);
    mockNarrowing({});
    const { lock } = mockLock();
    const ruleKeys: jest.SpyInstance = jest.spyOn(
      InvestigationRules,
      "getAlertRuleKeys",
    );
    const coverAlert: jest.SpyInstance = jest
      .spyOn(AIRunService, "coverAlert")
      .mockResolvedValue(true);
    const enqueue: jest.Mock = jest.fn();

    const outcome: CoverageOutcome = await coverOrEnqueue(
      enqueue as unknown as () => Promise<ObjectID | null>,
    );

    expect(outcome).toEqual({
      covered: true,
      coveringRun: {
        runId: covering.run.id,
        alertId: covering.alert.id,
        alertNumber: "ALT-42",
        coverage: "signal",
      },
    });
    expect(coverAlert).toHaveBeenCalledWith({
      runId: covering.run.id,
      projectId,
      alertId,
      maxCoveredAlerts: MAX_ALERTS_COVERED_PER_RUN,
    });
    expect(enqueue).not.toHaveBeenCalled();
    expect(lock).not.toHaveBeenCalled();
    // Its own signal: the run's rules are its own, as before #12573.
    expect(ruleKeys).not.toHaveBeenCalled();
  });

  test("a run of another series covers the alert when the same AI rules decide both (#12573)", async () => {
    const covering: { run: AIRun; alert: Alert } = inFlight({
      seriesFingerprint: "series-host-b",
    });
    mockInFlight([covering]);
    mockNarrowing({});
    const { lock } = mockLock();
    const ruleKeys: jest.SpyInstance = jest
      .spyOn(InvestigationRules, "getAlertRuleKeys")
      .mockImplementation(
        async (data: {
          alertIds: Array<ObjectID>;
        }): Promise<Map<string, string>> => {
          return new Map<string, string>(
            data.alertIds.map((id: ObjectID): [string, string] => {
              return [id.toString(), "rule-1,rule-2"];
            }),
          );
        },
      );
    jest.spyOn(AIRunService, "coverAlert").mockResolvedValue(true);
    const enqueue: jest.Mock = jest.fn();

    const outcome: CoverageOutcome = await coverOrEnqueue(
      enqueue as unknown as () => Promise<ObjectID | null>,
    );

    expect(outcome).toMatchObject({
      covered: true,
      coveringRun: { runId: covering.run.id, coverage: "series" },
    });
    expect(ruleKeys).toHaveBeenCalledWith({
      projectId,
      alertIds: [alertId, covering.alert.id],
    });
    expect(enqueue).not.toHaveBeenCalled();
    expect(lock).not.toHaveBeenCalled();
  });

  test.each([
    [
      "other AI rules decide its alert",
      (ids: Array<ObjectID>): Map<string, string> | null => {
        return new Map<string, string>([
          [ids[0]!.toString(), "rule-1"],
          [ids[1]!.toString(), "rule-1,rule-2"],
        ]);
      },
    ],
    [
      "the AI rules cannot be read",
      (): Map<string, string> | null => {
        return null;
      },
    ],
    [
      "its alert cannot be read",
      (ids: Array<ObjectID>): Map<string, string> | null => {
        return new Map<string, string>([[ids[0]!.toString(), ""]]);
      },
    ],
  ])(
    "a run of another series is passed over when %s: the alert starts its own run, reading the rules once",
    async (
      _why: string,
      keysOf: (ids: Array<ObjectID>) => Map<string, string> | null,
    ) => {
      mockInFlight([inFlight({ seriesFingerprint: "series-host-b" })]);
      mockNarrowing({});
      const { lock } = mockLock();
      const ruleKeys: jest.SpyInstance = jest
        .spyOn(InvestigationRules, "getAlertRuleKeys")
        .mockImplementation(
          async (data: {
            alertIds: Array<ObjectID>;
          }): Promise<Map<string, string> | null> => {
            return keysOf(data.alertIds);
          },
        );
      const coverAlert: jest.SpyInstance = jest.spyOn(
        AIRunService,
        "coverAlert",
      );
      const runId: ObjectID = ObjectID.generate();

      await expect(
        coverOrEnqueue(async (): Promise<ObjectID | null> => {
          return runId;
        }),
      ).resolves.toEqual({ covered: false, enqueuedRunId: runId });
      expect(coverAlert).not.toHaveBeenCalled();
      expect(lock).toHaveBeenCalledTimes(1);
      // Looked twice, before the lock and under it; the rules read once.
      expect(ruleKeys).toHaveBeenCalledTimes(1);
    },
  );

  test("with no run in flight, the alert's own run starts under the signal's lock, after one more look", async () => {
    const { findRuns } = mockInFlight([]);
    const narrowing: jest.SpyInstance = mockNarrowing({});
    const { lock, release } = mockLock();
    const runId: ObjectID = ObjectID.generate();
    const order: Array<string> = [];
    lock.mockImplementation(async (): Promise<SemaphoreMutex> => {
      order.push("lock");
      return {} as unknown as SemaphoreMutex;
    });
    release.mockImplementation(async (): Promise<void> => {
      order.push("release");
    });
    const enqueue: () => Promise<ObjectID | null> =
      async (): Promise<ObjectID | null> => {
        order.push("enqueue");
        return runId;
      };

    await expect(coverOrEnqueue(enqueue)).resolves.toEqual({
      covered: false,
      enqueuedRunId: runId,
    });
    expect(order).toEqual(["lock", "enqueue", "release"]);
    expect(lock).toHaveBeenCalledWith({
      key: InvestigationCoverage.getLockKey({ projectId, signal }),
      namespace: INVESTIGATION_COVERAGE_LOCK_NAMESPACE,
      lockTimeout: 30 * 1000,
      acquireTimeout: 10 * 1000,
    });
    // Looked before the lock and again under it; nothing to join, no narrowing read.
    expect(findRuns).toHaveBeenCalledTimes(2);
    expect(narrowing).not.toHaveBeenCalled();
  });

  test("a run another alert of the storm started while this one waited for the lock covers it", async () => {
    const covering: { run: AIRun; alert: Alert } = inFlight();
    jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([covering.run]);
    jest.spyOn(AlertService, "findBy").mockResolvedValue([covering.alert]);
    mockNarrowing({});
    const { release } = mockLock();
    jest.spyOn(AIRunService, "coverAlert").mockResolvedValue(true);
    const enqueue: jest.Mock = jest.fn();

    const outcome: CoverageOutcome = await coverOrEnqueue(
      enqueue as unknown as () => Promise<ObjectID | null>,
    );

    expect(outcome.covered).toBe(true);
    expect(enqueue).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("a run that covers as many alerts as it may is passed over for the next one", async () => {
    const full: { run: AIRun; alert: Alert } = inFlight();
    const next: { run: AIRun; alert: Alert } = inFlight();
    mockInFlight([full, next]);
    mockNarrowing({});
    mockLock();
    const coverAlert: jest.SpyInstance = jest
      .spyOn(AIRunService, "coverAlert")
      .mockImplementation(async (data: { runId: ObjectID }) => {
        return data.runId.toString() === next.run.id!.toString();
      });

    const outcome: CoverageOutcome = await coverOrEnqueue(jest.fn());

    expect(coverAlert).toHaveBeenCalledTimes(2);
    expect(outcome).toMatchObject({
      covered: true,
      coveringRun: { runId: next.run.id },
    });
  });

  test("when every run in flight is full, or settled under it, the alert starts its own run under the lock", async () => {
    mockInFlight([inFlight()]);
    mockNarrowing({});
    const { lock } = mockLock();
    jest.spyOn(AIRunService, "coverAlert").mockResolvedValue(false);
    const runId: ObjectID = ObjectID.generate();

    await expect(
      coverOrEnqueue(async (): Promise<ObjectID | null> => {
        return runId;
      }),
    ).resolves.toEqual({ covered: false, enqueuedRunId: runId });
    expect(lock).toHaveBeenCalledTimes(1);
  });

  test.each([
    ["by owner", { ownedOnly: ["ReadAlert"] }],
    ["by label", { labelled: ["ReadAlert"] }],
  ])(
    "a project that narrows somebody's reads %s investigates each alert: no join, no lock",
    async (
      _how: string,
      narrowing: { ownedOnly?: Array<string>; labelled?: Array<string> },
    ) => {
      mockInFlight([inFlight()]);
      mockNarrowing(narrowing);
      const { lock } = mockLock();
      const coverAlert: jest.SpyInstance = jest.spyOn(
        AIRunService,
        "coverAlert",
      );
      const runId: ObjectID = ObjectID.generate();

      await expect(
        coverOrEnqueue(async (): Promise<ObjectID | null> => {
          return runId;
        }),
      ).resolves.toEqual({ covered: false, enqueuedRunId: runId });
      expect(coverAlert).not.toHaveBeenCalled();
      expect(lock).not.toHaveBeenCalled();
    },
  );

  test("a lock that cannot be taken leaves the alert to start its own run", async () => {
    mockInFlight([]);
    jest
      .spyOn(Semaphore, "lock")
      .mockRejectedValue(new Error("Redis client is not connected"));
    const runId: ObjectID = ObjectID.generate();

    await expect(
      coverOrEnqueue(async (): Promise<ObjectID | null> => {
        return runId;
      }),
    ).resolves.toEqual({ covered: false, enqueuedRunId: runId });
  });

  test("a look that fails leaves the alert to start its own run, without the lock", async () => {
    jest.spyOn(AIRunService, "findBy").mockRejectedValue(new Error("db down"));
    const { lock } = mockLock();
    const runId: ObjectID = ObjectID.generate();

    await expect(
      coverOrEnqueue(async (): Promise<ObjectID | null> => {
        return runId;
      }),
    ).resolves.toEqual({ covered: false, enqueuedRunId: runId });
    expect(lock).not.toHaveBeenCalled();
  });

  test("a look that fails under the lock starts the alert's own run, and the lock is released", async () => {
    jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValueOnce([])
      .mockRejectedValueOnce(new Error("db down"));
    const { release } = mockLock();
    const runId: ObjectID = ObjectID.generate();

    await expect(
      coverOrEnqueue(async (): Promise<ObjectID | null> => {
        return runId;
      }),
    ).resolves.toEqual({ covered: false, enqueuedRunId: runId });
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("an own run the queue does not take is no run, and the lock is released", async () => {
    mockInFlight([]);
    const { release } = mockLock();

    await expect(
      coverOrEnqueue(async (): Promise<ObjectID | null> => {
        return null;
      }),
    ).resolves.toEqual({ covered: false, enqueuedRunId: null });
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("the lock is the criteria's, whatever the series: another criteria is another lock", () => {
    const key: string = InvestigationCoverage.getLockKey({
      projectId,
      signal,
    });

    expect(
      key.startsWith(`${projectId.toString()}-${monitorId.toString()}-`),
    ).toBe(true);
    expect(
      InvestigationCoverage.getLockKey({
        projectId,
        signal: { ...signal },
      }),
    ).toBe(key);
    expect(
      InvestigationCoverage.getLockKey({
        projectId,
        signal: { ...signal, seriesFingerprint: "series-host-b" },
      }),
    ).toBe(key);
    expect(
      InvestigationCoverage.getLockKey({
        projectId,
        signal: { ...signal, criteriaId: "criteria-slow" },
      }),
    ).not.toBe(key);
  });

  test("an alert no criteria opened takes its series' lock, and an alert of an episode the episode's", () => {
    const bareA: string = InvestigationCoverage.getLockKey({
      projectId,
      signal: { monitorId, seriesFingerprint: "series-host-a" },
    });

    expect(
      InvestigationCoverage.getLockKey({
        projectId,
        signal: { monitorId, seriesFingerprint: "series-host-b" },
      }),
    ).not.toBe(bareA);
    expect(
      InvestigationCoverage.getLockKey({
        projectId,
        signal: { monitorId, seriesFingerprint: "series-host-a" },
      }),
    ).toBe(bareA);

    const alertEpisodeId: ObjectID = ObjectID.generate();
    const episodeKey: string = InvestigationCoverage.getLockKey({
      projectId,
      signal: { ...signal, alertEpisodeId },
    });

    expect(episodeKey).toBe(
      `${projectId.toString()}-episode-${alertEpisodeId.toString()}`,
    );
    // Any monitor, criteria or series of the episode.
    expect(
      InvestigationCoverage.getLockKey({
        projectId,
        signal: { monitorId: ObjectID.generate(), alertEpisodeId },
      }),
    ).toBe(episodeKey);
  });
});

describe("what a settled run does for the alerts it covers", () => {
  const runId: ObjectID = ObjectID.generate();
  const coveringAlertId: ObjectID = ObjectID.generate();
  const coveredA: ObjectID = ObjectID.generate();
  const coveredB: ObjectID = ObjectID.generate();

  function mockRun(coveredAlertIds: Array<unknown>): jest.SpyInstance {
    return jest.spyOn(AIRunService, "findOneById").mockResolvedValue({
      projectId,
      triggeredByAlertId: coveringAlertId,
      coveredAlertIds,
    } as unknown as AIRun);
  }

  function mockAlerts(privacy: Record<string, boolean>): jest.SpyInstance {
    return jest.spyOn(AlertService, "findBy").mockResolvedValue(
      Object.entries(privacy).map(
        ([id, isPrivate]: [string, boolean]): Alert => {
          return anAlert({ id: new ObjectID(id), isPrivate });
        },
      ),
    );
  }

  test("reads each covered alert once, and leaves out what is no alert id", async () => {
    mockRun([
      coveredA.toString(),
      coveredA.toString().toUpperCase(),
      coveredB.toString(),
      42,
      "not an id",
    ]);

    const coverage: Awaited<
      ReturnType<typeof InvestigationCoverage.getCoverage>
    > = await InvestigationCoverage.getCoverage({ projectId, runId });

    expect(coverage.coveringAlertId?.toString()).toBe(
      coveringAlertId.toString(),
    );
    expect(
      coverage.coveredAlertIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([coveredA.toString(), coveredB.toString()]);
  });

  test("a run of another project covers nothing", async () => {
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue({
      projectId: ObjectID.generate(),
      triggeredByAlertId: coveringAlertId,
      coveredAlertIds: [coveredA.toString()],
    } as unknown as AIRun);

    await expect(
      InvestigationCoverage.getCoverage({ projectId, runId }),
    ).resolves.toEqual({ coveringAlertId: null, coveredAlertIds: [] });
  });

  test("the report goes on each covered alert's timeline as the run's, without Slack or Teams", async () => {
    mockRun([coveredA.toString(), coveredB.toString()]);
    mockNarrowing({});
    mockAlerts({
      [coveringAlertId.toString()]: false,
      [coveredA.toString()]: false,
      [coveredB.toString()]: false,
    });
    const post: jest.SpyInstance = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined);

    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "## AI — Automated Root Cause Analysis\n\nDisk full.",
    });

    expect(post).toHaveBeenCalledTimes(2);

    for (const [index, alertId] of [coveredA, coveredB].entries()) {
      const data: Record<string, unknown> = post.mock.calls[index]![0];

      expect(data).toMatchObject({
        alertId,
        projectId,
        aiRunId: runId,
        alertFeedEventType: AlertFeedEventType.RootCause,
        feedInfoInMarkdown:
          "## AI — Automated Root Cause Analysis\n\nDisk full.",
      });
      expect(data["workspaceNotification"]).toBeUndefined();
    }
  });

  test("with the runner's lead, each covered alert's report opens with a line that names its series (#12573)", async () => {
    const coveredC: ObjectID = ObjectID.generate();
    const coveredD: ObjectID = ObjectID.generate();
    mockRun([
      coveredA.toString(),
      coveredB.toString(),
      coveredC.toString(),
      coveredD.toString(),
    ]);
    mockNarrowing({});
    const ofCriteria: (
      id: ObjectID,
      host: string | undefined,
      overrides?: Partial<Parameters<typeof anAlert>[0]>,
    ) => Alert = (
      id: ObjectID,
      host: string | undefined,
      overrides: Partial<Parameters<typeof anAlert>[0]> = {},
    ): Alert => {
      return anAlert({
        id,
        criteriaId: "criteria-cpu",
        seriesFingerprint: host ? `series-${host}` : undefined,
        seriesLabels: host ? { "host.name": host } : undefined,
        isPrivate: false,
        ...overrides,
      });
    };
    jest.spyOn(AlertService, "findBy").mockResolvedValue([
      ofCriteria(coveringAlertId, "web-1", {
        alertNumberWithPrefix: "ALT-1",
      }),
      ofCriteria(coveredA, "web-7"),
      ofCriteria(coveredB, "web-9"),
      ofCriteria(coveredC, "web-1"),
      ofCriteria(coveredD, undefined),
    ]);
    const post: jest.SpyInstance = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined);

    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "report",
      buildReportWithLead: (lead: MarkdownText): string => {
        return `LEAD ${lead.toString()}\n\nreport`;
      },
      // coveredB joined after the report was being written.
      briefedAlertIds: new Set<string>([
        coveredA.toString(),
        coveredD.toString(),
      ]),
    });

    const posted: Map<string, string> = new Map<string, string>(
      post.mock.calls.map(
        (
          call: Array<{ alertId: ObjectID; feedInfoInMarkdown: string }>,
        ): [string, string] => {
          return [call[0]!.alertId.toString(), call[0]!.feedInfoInMarkdown];
        },
      ),
    );

    // Another series, named to the model: the report says which holds where.
    expect(posted.get(coveredA.toString())).toContain(
      "**Covered** by the investigation of alert ALT-1, which looked at this alert's series `Host: web-7` along with the other series it covers. The report below says which findings hold for which series.",
    );
    // Another series that joined too late: said so.
    expect(posted.get(coveredB.toString())).toContain(
      "which was writing its report when this alert's series `Host: web-9` joined it: the findings below are about the other series it covers.",
    );
    // The run's own signal: about its series already.
    expect(posted.get(coveredC.toString())).toContain(
      "**Covered** by the investigation of alert ALT-1, which is about this alert's series too: `Host: web-1`.",
    );
    // Another series with no labels to name.
    expect(posted.get(coveredD.toString())).toContain(
      "which looked at this alert along with the other series it covers.",
    );

    for (const markdown of posted.values()) {
      expect(markdown.startsWith("LEAD ")).toBe(true);
      expect(markdown.endsWith("\n\nreport")).toBe(true);
    }
  });

  test("an alert of the run's own signal with no series gets the report as it is", async () => {
    mockRun([coveredA.toString()]);
    mockNarrowing({});
    mockAlerts({
      [coveringAlertId.toString()]: false,
      [coveredA.toString()]: false,
    });
    const post: jest.SpyInstance = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined);
    const buildReportWithLead: jest.Mock = jest.fn();

    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "report",
      buildReportWithLead,
      briefedAlertIds: new Set<string>(),
    });

    expect(buildReportWithLead).not.toHaveBeenCalled();
    expect(post.mock.calls[0]![0]).toMatchObject({
      alertId: coveredA,
      feedInfoInMarkdown: "report",
    });
  });

  test("an alert made private since is left out, and a covering alert made private keeps its report", async () => {
    mockRun([coveredA.toString(), coveredB.toString()]);
    mockNarrowing({});
    const post: jest.SpyInstance = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined);

    mockAlerts({
      [coveringAlertId.toString()]: false,
      [coveredA.toString()]: true,
      [coveredB.toString()]: false,
    });
    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "report",
    });

    expect(
      post.mock.calls.map((call: Array<{ alertId: ObjectID }>): string => {
        return call[0]!.alertId.toString();
      }),
    ).toEqual([coveredB.toString()]);

    post.mockClear();
    mockAlerts({
      [coveringAlertId.toString()]: true,
      [coveredA.toString()]: false,
      [coveredB.toString()]: false,
    });
    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "report",
    });

    expect(post).not.toHaveBeenCalled();
  });

  test("a project that has come to narrow somebody's reads posts the report to no covered alert", async () => {
    mockRun([coveredA.toString()]);
    mockNarrowing({ labelled: ["ReadAlert"] });
    const findAlerts: jest.SpyInstance = jest.spyOn(AlertService, "findBy");
    const post: jest.SpyInstance = jest.spyOn(
      AlertFeedService,
      "createAlertFeedItem",
    );

    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "report",
    });

    expect(findAlerts).not.toHaveBeenCalled();
    expect(post).not.toHaveBeenCalled();
  });

  test("a run that covers nothing posts nothing and reads nothing else", async () => {
    mockRun([]);
    const narrowing: jest.SpyInstance = mockNarrowing({});
    const post: jest.SpyInstance = jest.spyOn(
      AlertFeedService,
      "createAlertFeedItem",
    );

    await InvestigationCoverage.postReportToCoveredAlerts({
      projectId,
      runId,
      analysisMarkdown: "report",
    });

    expect(narrowing).not.toHaveBeenCalled();
    expect(post).not.toHaveBeenCalled();
  });

  test("never throws when the post fails", async () => {
    jest
      .spyOn(AIRunService, "findOneById")
      .mockRejectedValue(new Error("db down"));

    await expect(
      InvestigationCoverage.postReportToCoveredAlerts({
        projectId,
        runId,
        analysisMarkdown: "report",
      }),
    ).resolves.toBeUndefined();
  });

  test("every covered alert is handed to auto remediation, whatever their privacy", async () => {
    mockRun([coveredA.toString(), coveredB.toString()]);
    const handOff: jest.SpyInstance = jest
      .spyOn(RemediationHandoff, "runForSettledInvestigation")
      .mockResolvedValue(undefined);

    await InvestigationCoverage.handOffCoveredAlerts({ projectId, runId });

    expect(handOff.mock.calls).toEqual([
      [{ projectId, alertId: coveredA }],
      [{ projectId, alertId: coveredB }],
    ]);
  });

  test("the hand-off never throws", async () => {
    jest
      .spyOn(AIRunService, "findOneById")
      .mockRejectedValue(new Error("db down"));

    await expect(
      InvestigationCoverage.handOffCoveredAlerts({ projectId, runId }),
    ).resolves.toBeUndefined();
  });
});
