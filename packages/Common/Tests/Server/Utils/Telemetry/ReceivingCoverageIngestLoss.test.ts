import ReceivingCoverage, {
  TELEMETRY_EVALUATION_MAX_DEFERRAL_MS,
  TelemetryEvaluationPlan,
} from "../../../../Server/Utils/Telemetry/ReceivingCoverage";
import InstanceReceivingPeriodService, {
  ReceivingLedgerRead,
} from "../../../../Server/Services/InstanceReceivingPeriodService";
import InstanceIngestLossPeriodService, {
  IngestLossPeriod,
} from "../../../../Server/Services/InstanceIngestLossPeriodService";
import TelemetryIngestBacklog from "../../../../Server/Utils/Telemetry/TelemetryIngestBacklog";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import {
  ReceivingGap,
  ReceivingGapReason,
  ReceivingPeriod,
} from "../../../../Utils/Telemetry/ReceivingGaps";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Telemetry OneUptime answered 2xx and then lost (2026-11-27) reads as time
 * it was not receiving: a telemetry check whose window holds it waits, a
 * "silent for N minutes" sweep does not count it, and the availability
 * charts shade it. On 2026-11-27 nothing recorded the loss, and heartbeat
 * monitors and Host monitors paged for services that were up.
 */

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const SECOND: number = 1_000;
const MINUTE: number = 60 * SECOND;
const DAY: number = 24 * 60 * MINUTE;

const NOW: Date = new Date("2026-11-27T23:30:00.000Z");

function ago(ms: number): Date {
  return new Date(NOW.getTime() - ms);
}

let readLossPeriods: SpyInstance<
  typeof InstanceIngestLossPeriodService.readLossPeriods
>;

function givenLosses(
  stretches: Array<[startedAgoMs: number, lastAgoMs: number]>,
): void {
  const periods: Array<IngestLossPeriod> = stretches.map(
    ([startedAgoMs, lastAgoMs]: [number, number]): IngestLossPeriod => {
      return { startedAt: ago(startedAgoMs), lastLostAt: ago(lastAgoMs) };
    },
  );
  readLossPeriods.mockResolvedValue(periods);
}

beforeEach(() => {
  ReceivingCoverage.clearCache();
  jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

  // Up throughout: one receiving stretch from ten days ago to now.
  const receiving: Array<ReceivingPeriod> = [
    { startedAt: ago(10 * DAY), lastReceivingAt: ago(10 * SECOND) },
  ];
  jest
    .spyOn(InstanceReceivingPeriodService, "readLedger")
    .mockImplementation(async (): Promise<ReceivingLedgerRead> => {
      return {
        periods: receiving,
        latestReceivingAt: ago(10 * SECOND),
        now: NOW,
      };
    });
  jest
    .spyOn(TelemetryIngestBacklog, "getOldestWaitingSince")
    .mockResolvedValue(null);
  readLossPeriods = jest.spyOn(
    InstanceIngestLossPeriodService,
    "readLossPeriods",
  );
  givenLosses([]);
});

afterEach(() => {
  ReceivingCoverage.clearCache();
  jest.restoreAllMocks();
});

describe("ReceivingCoverage.withLossGaps", () => {
  test("no loss leaves the receiving ledger's gaps as they are", () => {
    const gaps: Array<ReceivingGap> = [
      {
        startsAt: ago(30 * MINUTE),
        endsAt: ago(20 * MINUTE),
        reason: ReceivingGapReason.Reconnecting,
      },
    ];

    expect(ReceivingCoverage.withLossGaps(gaps, [])).toBe(gaps);
  });

  test("a loss stretch is time OneUptime was not receiving, merged with the gaps it overlaps", () => {
    const merged: Array<ReceivingGap> = ReceivingCoverage.withLossGaps(
      [
        {
          startsAt: ago(30 * MINUTE),
          endsAt: ago(20 * MINUTE),
          reason: ReceivingGapReason.CatchingUp,
        },
      ],
      [{ startedAt: ago(25 * MINUTE), lastLostAt: ago(5 * MINUTE) }],
    );

    expect(merged).toEqual([
      {
        startsAt: ago(30 * MINUTE),
        endsAt: ago(25 * MINUTE),
        reason: ReceivingGapReason.CatchingUp,
      },
      {
        startsAt: ago(25 * MINUTE),
        endsAt: ago(5 * MINUTE),
        reason: ReceivingGapReason.NotReceiving,
      },
    ]);
  });
});

describe("lost telemetry in the live verdicts", () => {
  test("the gaps of a window hold the stretch whose batches were lost", async () => {
    givenLosses([[40 * MINUTE, 2 * MINUTE]]);

    const gaps: Array<ReceivingGap> = await ReceivingCoverage.getGaps({
      startsAt: ago(60 * MINUTE),
      endsAt: NOW,
      now: NOW,
    });

    expect(gaps).toEqual([
      {
        startsAt: ago(40 * MINUTE),
        endsAt: ago(2 * MINUTE),
        reason: ReceivingGapReason.NotReceiving,
      },
    ]);
  });

  /*
   * A heartbeat monitor: a sample count over the past five minutes,
   * "no data" opens an incident. The samples sent from 23:15 were lost.
   */
  test("a telemetry check whose window holds lost data waits instead of finding it silent", async () => {
    givenLosses([[15 * MINUTE, MINUTE]]);

    const plan: TelemetryEvaluationPlan =
      await ReceivingCoverage.planTelemetryEvaluation({
        windowInMs: 5 * MINUTE,
        now: NOW,
      });

    expect(plan.evaluate).toBe(false);
    expect(plan.deferredBecause).toBe(ReceivingGapReason.NotReceiving);
  });

  test("once the lost stretch is behind the window, the check runs on fresh data", async () => {
    givenLosses([[40 * MINUTE, 6 * MINUTE]]);

    const plan: TelemetryEvaluationPlan =
      await ReceivingCoverage.planTelemetryEvaluation({
        windowInMs: 5 * MINUTE,
        now: NOW,
      });

    expect(plan.evaluate).toBe(true);
  });

  test("a check never waits longer than the deferral cap after the loss ended", async () => {
    // A day-long window still holds a loss that ended twenty minutes ago.
    givenLosses([[60 * MINUTE, 20 * MINUTE]]);
    expect(20 * MINUTE).toBeGreaterThan(TELEMETRY_EVALUATION_MAX_DEFERRAL_MS);

    const plan: TelemetryEvaluationPlan =
      await ReceivingCoverage.planTelemetryEvaluation({
        windowInMs: DAY,
        now: NOW,
      });

    expect(plan.evaluate).toBe(true);
  });

  /*
   * Host monitors: "Host Stopped Reporting" once a host has been silent
   * for its threshold of time OneUptime was receiving.
   */
  test("a silence sweep does not count the time whose data was lost", async () => {
    givenLosses([[30 * MINUTE, 2 * MINUTE]]);

    const cutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: 15,
      now: NOW,
    });

    // Fifteen minutes of receiving time: two now, thirteen before the loss.
    expect(cutoff).toEqual(ago(43 * MINUTE));
  });

  test("an ingest-loss ledger that cannot be read adds nothing, and judges as before it existed", async () => {
    readLossPeriods.mockRejectedValue(
      new Error('relation "InstanceIngestLossPeriod" does not exist'),
    );

    const cutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: 15,
      now: NOW,
    });

    expect(cutoff).toEqual(ago(15 * MINUTE));
  });
});
