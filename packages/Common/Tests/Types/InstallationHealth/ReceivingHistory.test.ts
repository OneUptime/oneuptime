import { describe, expect, test } from "@jest/globals";
import ReceivingHistoryUtil, {
  NOT_RECEIVING_WORDS,
  NotReceivingVerdict,
  RECEIVING_FINDING_WINDOW_MS,
  RECEIVING_HISTORY_CARD_DAYS,
  RECEIVING_HISTORY_MAX_DAYS,
  ReceivingHistory,
  ReceivingHistoryAnswer,
  ReceivingHistoryLoss,
  ReceivingHistoryLossRecord,
  TELEMETRY_LOST_FIX_WITHIN_MS,
  TELEMETRY_LOST_QUEUES_WORDS,
  TELEMETRY_LOST_WORDS,
  TelemetryLostVerdict,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import { JSONObject } from "../../../Types/JSON";
import {
  LOST_QUEUES_MAX,
  LostQueueJobs,
  TelemetryIngestLossReason,
  addLostQueueJobs,
  countLostBatches,
  describeLostQueueJobs,
  isBatchCountOf,
  isTelemetryIngestLossReason,
  joinLostQueueJobs,
  readLostQueueJobs,
} from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import {
  OPEN_GAP_MAX_TRUST_MS,
  ReceivingPeriod,
} from "../../../Utils/Telemetry/ReceivingGaps";

/*
 * WHEN ONEUPTIME WAS NOT RECEIVING, AND THE TELEMETRY IT LOST (#12761), AS
 * PURE RULES: what the two records OneUptime keeps of itself say, over a
 * window of days, and what of them is a finding.
 */

const MINUTE: number = 60_000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const at: (offsetMs: number) => Date = (offsetMs: number): Date => {
  return new Date(NOW.getTime() + offsetMs);
};

const period: (fromMs: number, toMs: number) => ReceivingPeriod = (
  fromMs: number,
  toMs: number,
): ReceivingPeriod => {
  return { startedAt: at(fromMs), lastReceivingAt: at(toMs) };
};

const loss: (
  fromMs: number,
  toMs: number,
  reasons: Partial<Record<TelemetryIngestLossReason, number>> | null,
  lostBatches?: number | null,
) => ReceivingHistoryLossRecord = (
  fromMs: number,
  toMs: number,
  reasons: Partial<Record<TelemetryIngestLossReason, number>> | null,
  lostBatches?: number | null,
): ReceivingHistoryLossRecord => {
  return {
    startedAt: at(fromMs),
    lastLostAt: at(toMs),
    lostBatches:
      lostBatches === undefined
        ? reasons
          ? countLostBatches(reasons)
          : null
        : lostBatches,
    reasons: reasons,
  };
};

const historyOf: (data: {
  periods?: Array<ReceivingPeriod>;
  latestReceivingAt?: Date | null;
  losses?: Array<ReceivingHistoryLossRecord>;
  days?: number;
}) => ReceivingHistory = (data: {
  periods?: Array<ReceivingPeriod>;
  latestReceivingAt?: Date | null;
  losses?: Array<ReceivingHistoryLossRecord>;
  days?: number;
}): ReceivingHistory => {
  const periods: Array<ReceivingPeriod> = data.periods || [
    period(-10 * DAY, 0),
  ];

  return ReceivingHistoryUtil.fromLedgers({
    days: data.days || RECEIVING_HISTORY_CARD_DAYS,
    now: NOW,
    periods: periods,
    latestReceivingAt:
      data.latestReceivingAt !== undefined
        ? data.latestReceivingAt
        : periods.reduce(
            (latest: Date | null, entry: ReceivingPeriod): Date | null => {
              return !latest || entry.lastReceivingAt > latest
                ? entry.lastReceivingAt
                : latest;
            },
            null,
          ),
    losses: data.losses || [],
  });
};

describe("the reasons a loss is recorded for", () => {
  test("every one but the queue's counts batches", () => {
    expect(isBatchCountOf(TelemetryIngestLossReason.StorageRefused)).toBe(true);
    expect(isBatchCountOf(TelemetryIngestLossReason.BodyExpired)).toBe(true);
    expect(isBatchCountOf(TelemetryIngestLossReason.ScrubRulesUnreadable)).toBe(
      true,
    );
    expect(isBatchCountOf(TelemetryIngestLossReason.QueueLost)).toBe(false);

    expect(
      countLostBatches({
        [TelemetryIngestLossReason.StorageRefused]: 40,
        [TelemetryIngestLossReason.BodyExpired]: 2,
        [TelemetryIngestLossReason.QueueLost]: 3,
      }),
    ).toBe(42);
  });

  test("a name that is none of them is not one", () => {
    expect(isTelemetryIngestLossReason("storage-refused")).toBe(true);
    expect(isTelemetryIngestLossReason("disk-full")).toBe(false);
    expect(isTelemetryIngestLossReason(3)).toBe(false);
  });
});

// #12773: the jobs a loss of the queue's Valkey took, by queue.
describe("the queues a loss took jobs from", () => {
  test("are read from an object or its JSON: queue names with whole counts of at least one", () => {
    expect(
      readLostQueueJobs({
        WorkerNotifications: 42,
        Workflow: "3",
        Runbook: 2.7,
        Worker: 0,
        Telemetry: -1,
        "bull:Worker:wait": 5,
        MonitorIngest: "many",
      }),
    ).toEqual({ WorkerNotifications: 42, Workflow: 3, Runbook: 2 });
    expect(readLostQueueJobs('{"Workflow": 3}')).toEqual({ Workflow: 3 });

    for (const value of [null, undefined, "", "not json", "[1]", [1], 3, {}]) {
      expect(readLostQueueJobs(value)).toBeNull();
    }

    // At most LOST_QUEUES_MAX of them.
    expect(
      Object.keys(
        readLostQueueJobs(
          Object.fromEntries(
            Array.from(
              { length: LOST_QUEUES_MAX + 10 },
              (_: unknown, i: number) => {
                return [`Queue${i}`, 1];
              },
            ),
          ),
        ) || {},
      ),
    ).toHaveLength(LOST_QUEUES_MAX);
  });

  test("two processes' counts of one loss are joined by the most each saw; two losses' are added", () => {
    const first: LostQueueJobs = { WorkerNotifications: 40, Workflow: 3 };
    const second: LostQueueJobs = { WorkerNotifications: 42, Runbook: 1 };

    expect(joinLostQueueJobs(first, second)).toEqual({
      WorkerNotifications: 42,
      Workflow: 3,
      Runbook: 1,
    });
    expect(addLostQueueJobs(first, second)).toEqual({
      WorkerNotifications: 82,
      Workflow: 3,
      Runbook: 1,
    });
    expect(joinLostQueueJobs(null, undefined)).toBeNull();
    expect(addLostQueueJobs(null, first)).toEqual(first);
  });

  test("are told the most jobs first, then by name", () => {
    expect(
      describeLostQueueJobs({
        Workflow: 3,
        Runbook: 3,
        WorkerNotifications: 42,
      }),
    ).toBe("WorkerNotifications (42), Runbook (3), Workflow (3)");
  });
});

describe("a window of days", () => {
  test("is a whole number of days, at least one and at most the most", () => {
    expect(ReceivingHistoryUtil.readDays("30", 7)).toBe(30);
    expect(ReceivingHistoryUtil.readDays(1, 7)).toBe(1);
    expect(ReceivingHistoryUtil.readDays("1000", 7)).toBe(
      RECEIVING_HISTORY_MAX_DAYS,
    );
    expect(ReceivingHistoryUtil.readDays("0", 7)).toBe(7);
    expect(ReceivingHistoryUtil.readDays("-3", 7)).toBe(7);
    expect(ReceivingHistoryUtil.readDays("2.5", 7)).toBe(7);
    expect(ReceivingHistoryUtil.readDays(["3"], 7)).toBe(7);
    expect(ReceivingHistoryUtil.readDays(undefined, 7)).toBe(7);
  });

  test("ends at the database's clock and starts that many days before", () => {
    const history: ReceivingHistory = historyOf({ days: 7 });

    expect(history.readAt).toEqual(NOW);
    expect(history.startsAt).toEqual(at(-7 * DAY));
    expect(history.days).toBe(7);
  });
});

describe("the times OneUptime was not receiving", () => {
  test("a restart of ten minutes is one time, with its true start and end, and not the reconnecting after it", () => {
    const history: ReceivingHistory = historyOf({
      periods: [
        period(-3 * DAY, -2 * HOUR),
        period(-2 * HOUR + 10 * MINUTE, 0),
      ],
    });

    expect(history.outages).toEqual([
      {
        startsAt: at(-2 * HOUR),
        endsAt: at(-2 * HOUR + 10 * MINUTE),
        isOngoing: false,
      },
    ]);
  });

  test("a restart shorter than a gap is none", () => {
    const history: ReceivingHistory = historyOf({
      periods: [period(-3 * DAY, -HOUR), period(-HOUR + MINUTE, 0)],
    });

    expect(history.outages).toEqual([]);
  });

  test("one that has not ended runs to now, past the hour the checks believe it", () => {
    const history: ReceivingHistory = historyOf({
      periods: [period(-3 * DAY, -3 * HOUR)],
    });

    expect(3 * HOUR).toBeGreaterThan(OPEN_GAP_MAX_TRUST_MS);
    expect(history.outages).toEqual([
      { startsAt: at(-3 * HOUR), endsAt: NOW, isOngoing: true },
    ]);
  });

  test("one that ended before the window is left out; one that crosses its start keeps its true start", () => {
    const history: ReceivingHistory = historyOf({
      days: 7,
      periods: [
        period(-20 * DAY, -12 * DAY),
        period(-12 * DAY + HOUR, -8 * DAY),
        period(-6 * DAY, 0),
      ],
    });

    expect(history.outages).toEqual([
      { startsAt: at(-8 * DAY), endsAt: at(-6 * DAY), isOngoing: false },
    ]);
  });

  test("the record covers the window when it began before it, from its first period when inside it, and nothing when empty", () => {
    expect(
      historyOf({ periods: [period(-10 * DAY, 0)] }).recordStartsAt,
    ).toEqual(at(-7 * DAY));
    expect(
      historyOf({ periods: [period(-2 * DAY, 0)] }).recordStartsAt,
    ).toEqual(at(-2 * DAY));
    expect(
      historyOf({ periods: [], latestReceivingAt: null }).recordStartsAt,
    ).toBe(null);
    expect(historyOf({ periods: [], latestReceivingAt: null }).outages).toEqual(
      [],
    );
  });
});

describe("the telemetry OneUptime accepted and lost", () => {
  test("is listed with its batches and why, oldest first", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        loss(-2 * HOUR, -90 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 4210,
        }),
        loss(-5 * DAY, -5 * DAY + 5 * MINUTE, {
          [TelemetryIngestLossReason.QueueLost]: 2,
        }),
      ],
    });

    expect(history.losses).toEqual([
      {
        startsAt: at(-5 * DAY),
        endsAt: at(-5 * DAY + 5 * MINUTE),
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 2 },
      },
      {
        startsAt: at(-2 * HOUR),
        endsAt: at(-90 * MINUTE),
        lostBatches: 4210,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 4210 },
      },
    ]);
  });

  test("two stretches that overlap, as two workers start them, are one, their counts added", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        loss(-HOUR, -10 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 30,
        }),
        loss(-50 * MINUTE, -5 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 12,
          [TelemetryIngestLossReason.BodyExpired]: 1,
        }),
      ],
    });

    expect(history.losses).toEqual([
      {
        startsAt: at(-HOUR),
        endsAt: at(-5 * MINUTE),
        lostBatches: 43,
        reasons: {
          [TelemetryIngestLossReason.StorageRefused]: 42,
          [TelemetryIngestLossReason.BodyExpired]: 1,
        },
      },
    ]);
  });

  test("two stretches of one loss of the queue's Valkey name each queue once, with the most it held (#12773)", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        {
          ...loss(-HOUR, -HOUR + MINUTE, {
            [TelemetryIngestLossReason.QueueLost]: 1,
          }),
          lostQueues: { WorkerNotifications: 40, Workflow: 3 },
        },
        {
          ...loss(-HOUR + 30_000, -HOUR + 2 * MINUTE, {
            [TelemetryIngestLossReason.QueueLost]: 1,
          }),
          lostQueues: { WorkerNotifications: 42 },
        },
        // A stretch of its own, which names none.
        loss(-10 * MINUTE, -5 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 4,
        }),
      ],
    });

    expect(history.losses).toEqual([
      {
        startsAt: at(-HOUR),
        endsAt: at(-HOUR + 2 * MINUTE),
        lostBatches: 0,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 2 },
        lostQueues: { WorkerNotifications: 42, Workflow: 3 },
      },
      {
        startsAt: at(-10 * MINUTE),
        endsAt: at(-5 * MINUTE),
        lostBatches: 4,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 4 },
      },
    ]);
    expect(history.losses[1]).not.toHaveProperty("lostQueues");

    // The queue's verdict names them; no other reason's does.
    const verdicts: Array<TelemetryLostVerdict> =
      ReceivingHistoryUtil.getTelemetryLost(history);

    expect(
      verdicts.map((verdict: TelemetryLostVerdict) => {
        return [verdict.reason, verdict.lostQueues];
      }),
    ).toEqual([
      [TelemetryIngestLossReason.StorageRefused, undefined],
      [
        TelemetryIngestLossReason.QueueLost,
        { WorkerNotifications: 42, Workflow: 3 },
      ],
    ]);
  });

  test("two separate losses of the queue's Valkey each took their own jobs: the verdict adds them up", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        {
          ...loss(-5 * HOUR, -5 * HOUR + MINUTE, {
            [TelemetryIngestLossReason.QueueLost]: 1,
          }),
          lostQueues: { WorkerNotifications: 40, Workflow: 3 },
        },
        {
          ...loss(-HOUR, -HOUR + MINUTE, {
            [TelemetryIngestLossReason.QueueLost]: 1,
          }),
          lostQueues: { WorkerNotifications: 2 },
        },
      ],
    });

    // Each stretch keeps its own.
    expect(
      history.losses.map((each: ReceivingHistoryLoss) => {
        return each.lostQueues;
      }),
    ).toEqual([
      { WorkerNotifications: 40, Workflow: 3 },
      { WorkerNotifications: 2 },
    ]);

    const [verdict] = ReceivingHistoryUtil.getTelemetryLost(history);

    expect(verdict!.stretchCount).toBe(2);
    expect(verdict!.lostQueues).toEqual({
      WorkerNotifications: 42,
      Workflow: 3,
    });
  });

  test("a stretch recorded before the counts were kept has none, and joined with one that has, the batches are not known", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        loss(-HOUR, -10 * MINUTE, null),
        loss(-20 * MINUTE, -5 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 12,
        }),
      ],
    });

    expect(history.losses).toHaveLength(1);
    expect(history.losses[0]!.lostBatches).toBe(null);
    expect(history.losses[0]!.reasons).toEqual({
      [TelemetryIngestLossReason.StorageRefused]: 12,
    });
  });

  test("a stretch that ended before the window, or a malformed one, is left out", () => {
    const history: ReceivingHistory = historyOf({
      days: 7,
      losses: [
        loss(-9 * DAY, -8 * DAY, {
          [TelemetryIngestLossReason.StorageRefused]: 1,
        }),
        {
          startedAt: new Date("not a date"),
          lastLostAt: NOW,
          lostBatches: 1,
          reasons: null,
        },
      ],
    });

    expect(history.losses).toEqual([]);
  });
});

describe("what of them is a finding", () => {
  test("a loss in the last half hour is recent; one older, until a day after it, is not; older still is nothing", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        loss(-40 * MINUTE, -10 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 5,
        }),
        loss(-5 * HOUR, -4 * HOUR, {
          [TelemetryIngestLossReason.QueueLost]: 1,
        }),
        loss(-3 * DAY, -RECEIVING_FINDING_WINDOW_MS - MINUTE, {
          [TelemetryIngestLossReason.BodyExpired]: 9,
        }),
      ],
    });

    const verdicts: Array<TelemetryLostVerdict> =
      ReceivingHistoryUtil.getTelemetryLost(history);

    expect(
      verdicts.map((verdict: TelemetryLostVerdict) => {
        return [verdict.reason, verdict.isRecent];
      }),
    ).toEqual([
      [TelemetryIngestLossReason.StorageRefused, true],
      [TelemetryIngestLossReason.QueueLost, false],
    ]);
    expect(TELEMETRY_LOST_FIX_WITHIN_MS).toBe(30 * MINUTE);
  });

  test("a reason's stretches in the day are one verdict, from the first to the last", () => {
    const verdicts: Array<TelemetryLostVerdict> =
      ReceivingHistoryUtil.getTelemetryLost(
        historyOf({
          losses: [
            loss(-10 * HOUR, -9 * HOUR, {
              [TelemetryIngestLossReason.StorageRefused]: 5,
            }),
            loss(-3 * HOUR, -2 * HOUR, {
              [TelemetryIngestLossReason.StorageRefused]: 7,
            }),
          ],
        }),
      );

    expect(verdicts).toEqual([
      {
        reason: TelemetryIngestLossReason.StorageRefused,
        startsAt: at(-10 * HOUR),
        endsAt: at(-2 * HOUR),
        stretchCount: 2,
        isRecent: false,
      },
    ]);
  });

  test("a stretch whose reasons were not kept is a verdict with no reason", () => {
    const verdicts: Array<TelemetryLostVerdict> =
      ReceivingHistoryUtil.getTelemetryLost(
        historyOf({ losses: [loss(-2 * HOUR, -HOUR, null)] }),
      );

    expect(verdicts).toHaveLength(1);
    expect(verdicts[0]!.reason).toBe(null);
  });

  test("an empty record is no verdict", () => {
    const history: ReceivingHistory = historyOf({});

    expect(ReceivingHistoryUtil.getTelemetryLost(history)).toEqual([]);
    expect(ReceivingHistoryUtil.getNotReceiving(history)).toBe(null);
  });

  test("a time not receiving is one for a day after it ended", () => {
    const within: NotReceivingVerdict | null =
      ReceivingHistoryUtil.getNotReceiving(
        historyOf({
          periods: [
            period(-3 * DAY, -24 * HOUR + 5 * MINUTE),
            period(-24 * HOUR + 15 * MINUTE, 0),
          ],
        }),
      );
    const after: NotReceivingVerdict | null =
      ReceivingHistoryUtil.getNotReceiving(
        historyOf({
          periods: [
            period(-3 * DAY, -24 * HOUR - 20 * MINUTE),
            period(-24 * HOUR - 10 * MINUTE, 0),
          ],
        }),
      );

    expect(within).toEqual({
      isOngoing: false,
      startsAt: at(-24 * HOUR + 5 * MINUTE),
      endsAt: at(-24 * HOUR + 15 * MINUTE),
      count: 1,
      totalMs: 10 * MINUTE,
    });
    expect(after).toBe(null);
  });

  test("several in the day are one verdict, with how many and how long in all", () => {
    const verdict: NotReceivingVerdict | null =
      ReceivingHistoryUtil.getNotReceiving(
        historyOf({
          periods: [
            period(-3 * DAY, -10 * HOUR),
            period(-10 * HOUR + 5 * MINUTE, -2 * HOUR),
            period(-2 * HOUR + 20 * MINUTE, 0),
          ],
        }),
      );

    expect(verdict).toEqual({
      isOngoing: false,
      startsAt: at(-10 * HOUR),
      endsAt: at(-2 * HOUR + 20 * MINUTE),
      count: 2,
      totalMs: 25 * MINUTE,
    });
  });

  test("one going on now is the verdict, whatever else ended", () => {
    const verdict: NotReceivingVerdict | null =
      ReceivingHistoryUtil.getNotReceiving(
        historyOf({
          periods: [
            period(-3 * DAY, -10 * HOUR),
            period(-10 * HOUR + 5 * MINUTE, -5 * MINUTE),
          ],
        }),
      );

    expect(verdict).toEqual({
      isOngoing: true,
      startsAt: at(-5 * MINUTE),
      endsAt: NOW,
      count: 1,
      totalMs: 5 * MINUTE,
    });
  });
});

describe("the words", () => {
  test("each reason says when, and its fix ends a sentence", () => {
    for (const reason of Object.values(TelemetryIngestLossReason)) {
      const words: { words: string; fix: string } =
        TELEMETRY_LOST_WORDS[reason];

      expect(getTemplatePlaceholders(words.words).sort()).toEqual([
        "from",
        "to",
      ]);
      expect(getTemplatePlaceholders(words.fix)).toEqual([]);
      expect(words.words.endsWith(".")).toBe(true);
      expect(words.fix.endsWith(".")).toBe(true);
    }
  });

  test("the queue's says what was lost, and that nothing is left to do", () => {
    expect(
      TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.QueueLost].words,
    ).toContain("kept it in Valkey, which lost what it held");
    expect(
      TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.QueueLost].fix,
    ).toContain("a restart of Valkey loses neither");
  });

  test("the queue's, naming the queues, says when, which, and that telemetry went too (#12773)", () => {
    expect(getTemplatePlaceholders(TELEMETRY_LOST_QUEUES_WORDS).sort()).toEqual(
      ["from", "queues", "to"],
    );
    expect(TELEMETRY_LOST_QUEUES_WORDS).toContain("Valkey lost what it held");
    expect(TELEMETRY_LOST_QUEUES_WORDS).toContain(
      "The release that ran then kept its queues there",
    );
    expect(TELEMETRY_LOST_QUEUES_WORDS).toContain("telemetry");
  });

  test("the not-receiving variants use only what they are given", () => {
    expect(getTemplatePlaceholders(NOT_RECEIVING_WORDS.several).sort()).toEqual(
      ["duration", "from", "times", "to"],
    );
    expect(getTemplatePlaceholders(NOT_RECEIVING_WORDS.ongoing).sort()).toEqual(
      ["duration", "from"],
    );
    expect(
      getTemplatePlaceholders(NOT_RECEIVING_WORDS.ongoingDatastoresFix),
    ).toEqual(["datastores"]);
    expect(getTemplatePlaceholders(NOT_RECEIVING_WORDS.ongoingFix)).toEqual([]);
  });
});

describe("the answer, read back in a browser", () => {
  test("round-trips", () => {
    const history: ReceivingHistory = historyOf({
      periods: [
        period(-10 * DAY, -2 * HOUR),
        period(-2 * HOUR + 10 * MINUTE, -3 * MINUTE),
      ],
      losses: [
        loss(-HOUR, -50 * MINUTE, {
          [TelemetryIngestLossReason.StorageRefused]: 7,
          [TelemetryIngestLossReason.QueueLost]: 1,
        }),
        loss(-30 * MINUTE, -20 * MINUTE, null),
      ],
    });

    const read: ReceivingHistoryAnswer | null =
      ReceivingHistoryUtil.parseAnswer(
        JSON.parse(JSON.stringify(ReceivingHistoryUtil.toJSON(history))),
      );

    expect(read).toEqual({ checked: true, history: history });
  });

  test("an answer that could not read the records says so", () => {
    expect(
      ReceivingHistoryUtil.parseAnswer(
        JSON.parse(JSON.stringify(ReceivingHistoryUtil.uncheckedJSON(30))),
      ),
    ).toEqual({ checked: false, days: 30 });
  });

  test("the queues a loss of the queue's Valkey took jobs from round-trip too, and what is no queue is left out (#12773)", () => {
    const history: ReceivingHistory = historyOf({
      losses: [
        {
          ...loss(-HOUR, -50 * MINUTE, {
            [TelemetryIngestLossReason.QueueLost]: 1,
          }),
          lostQueues: { WorkerNotifications: 42, Workflow: 3 },
        },
      ],
    });

    const json: JSONObject = ReceivingHistoryUtil.toJSON(history);

    expect((json["losses"] as Array<JSONObject>)[0]!["lostQueues"]).toEqual({
      WorkerNotifications: 42,
      Workflow: 3,
    });
    expect(
      ReceivingHistoryUtil.parseAnswer(JSON.parse(JSON.stringify(json))),
    ).toEqual({ checked: true, history: history });

    const read: ReceivingHistoryAnswer | null =
      ReceivingHistoryUtil.parseAnswer({
        ...JSON.parse(JSON.stringify(json)),
        losses: [
          {
            startsAt: at(-HOUR).toISOString(),
            endsAt: NOW.toISOString(),
            lostBatches: 0,
            reasons: { "queue-lost": 1 },
            lostQueues: {
              Workflow: "3",
              "bull:Workflow:wait": 5,
              Telemetry: 0,
              Runbook: -2,
            },
          },
        ],
      });

    expect(read?.checked && read.history.losses[0]!.lostQueues).toEqual({
      Workflow: 3,
    });
  });

  test("what is not an answer is null, and what is not an entry is left out", () => {
    expect(ReceivingHistoryUtil.parseAnswer(null)).toBe(null);
    expect(ReceivingHistoryUtil.parseAnswer("<html>")).toBe(null);
    expect(ReceivingHistoryUtil.parseAnswer({ checked: true })).toBe(null);

    const read: ReceivingHistoryAnswer | null =
      ReceivingHistoryUtil.parseAnswer({
        checked: true,
        readAt: NOW.toISOString(),
        startsAt: at(-7 * DAY).toISOString(),
        days: 7,
        recordStartsAt: at(-7 * DAY).toISOString(),
        outages: [
          "junk",
          { startsAt: "nope", endsAt: NOW.toISOString() },
          { startsAt: NOW.toISOString(), endsAt: at(-HOUR).toISOString() },
        ],
        losses: [
          {
            startsAt: at(-HOUR).toISOString(),
            endsAt: NOW.toISOString(),
            lostBatches: -3,
            reasons: {
              "storage-refused": 2,
              "disk-full": 4,
              "body-expired": -1,
            },
          },
        ],
      });

    expect(read?.checked).toBe(true);

    if (read?.checked) {
      expect(read.history.outages).toEqual([]);
      expect(read.history.losses).toEqual([
        {
          startsAt: at(-HOUR),
          endsAt: NOW,
          lostBatches: null,
          reasons: { [TelemetryIngestLossReason.StorageRefused]: 2 },
        },
      ]);
    }
  });
});
