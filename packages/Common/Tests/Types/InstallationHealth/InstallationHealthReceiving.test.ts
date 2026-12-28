import { describe, expect, test } from "@jest/globals";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import ReceivingHistoryUtil, {
  NOT_RECEIVING_WORDS,
  RECEIVING_HISTORY_GUIDE,
  ReceivingHistory,
  ReceivingHistoryLossRecord,
  TELEMETRY_LOST_QUEUES_WORDS,
  TELEMETRY_LOST_WORDS,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import {
  TelemetryIngestLossReason,
  countLostBatches,
} from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { ReceivingPeriod } from "../../../Utils/Telemetry/ReceivingGaps";

/*
 * TELEMETRY ONEUPTIME ACCEPTED AND LOST, AND THE TIMES IT WAS NOT RECEIVING,
 * AS FINDINGS (#12761): on the Health page's list of what needs attention,
 * in `npm run doctor` and in diagnose.sh, for a day after each.
 */

const MINUTE: number = 60_000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

const at: (offsetMs: number) => Date = (offsetMs: number): Date => {
  return new Date(NOW.getTime() + offsetMs);
};

// "2026-12-04 10:00 UTC", as a terminal reads a time.
const utc: (offsetMs: number) => string = (offsetMs: number): string => {
  return InstallationHealthUtil.formatTime(at(offsetMs).toISOString());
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
) => ReceivingHistoryLossRecord = (
  fromMs: number,
  toMs: number,
  reasons: Partial<Record<TelemetryIngestLossReason, number>> | null,
): ReceivingHistoryLossRecord => {
  return {
    startedAt: at(fromMs),
    lastLostAt: at(toMs),
    lostBatches: reasons ? countLostBatches(reasons) : null,
    reasons: reasons,
  };
};

// The last day of both records, as GET /admin/health/doctor reads them.
const history: (data: {
  periods?: Array<ReceivingPeriod>;
  losses?: Array<ReceivingHistoryLossRecord>;
}) => ReceivingHistory = (data: {
  periods?: Array<ReceivingPeriod>;
  losses?: Array<ReceivingHistoryLossRecord>;
}): ReceivingHistory => {
  const periods: Array<ReceivingPeriod> = data.periods || [period(-3 * DAY, 0)];

  return ReceivingHistoryUtil.fromLedgers({
    days: 1,
    now: NOW,
    periods: periods,
    latestReceivingAt:
      periods.length > 0 ? periods[periods.length - 1]!.lastReceivingAt : null,
    losses: data.losses || [],
  });
};

// A server with nothing else wrong.
const facts: (
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
};

const receiving: (
  overrides: Partial<InstallationHealthFacts>,
) => Array<InstallationHealthFinding> = (
  overrides: Partial<InstallationHealthFacts>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.receivingFindings(facts(overrides));
};

const only: (
  findings: Array<InstallationHealthFinding>,
) => InstallationHealthFinding = (
  findings: Array<InstallationHealthFinding>,
): InstallationHealthFinding => {
  expect(findings).toHaveLength(1);

  return findings[0]!;
};

describe("nothing to say", () => {
  test("an empty record, or one with nothing in the last day, is no finding", () => {
    expect(receiving({ receivingHistory: history({}) })).toEqual([]);
    expect(
      receiving({
        receivingHistory: history({
          periods: [period(-3 * DAY, -30 * HOUR), period(-29 * HOUR, 0)],
          losses: [
            loss(-30 * HOUR, -25 * HOUR, {
              [TelemetryIngestLossReason.StorageRefused]: 3,
            }),
          ],
        }),
      }),
    ).toEqual([]);
  });

  test("a reader that did not ask, or a server whose PostgreSQL does not answer, says nothing of it", () => {
    expect(receiving({})).toEqual([]);
    expect(
      receiving({ isPostgresConnected: false, receivingHistory: null }),
    ).toEqual([]);
  });

  test("it is among what a server is checked for", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({ receivingHistory: history({}) }),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    expect(answer.checked).toContain(InstallationHealthCheck.Receiving);
  });
});

describe("a record that could not be read", () => {
  test("says so, never nothing", () => {
    const finding: InstallationHealthFinding = only(
      receiving({ receivingHistory: null }),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.ReceivingUnchecked);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ReceivingUnchecked]
        .words,
    );
    expect(finding.guidePath).toBe(RECEIVING_HISTORY_GUIDE);
  });
});

describe("telemetry OneUptime accepted and lost", () => {
  test("ClickHouse refusing it until OneUptime gave up names when, and sends to the ClickHouse findings", () => {
    const finding: InstallationHealthFinding = only(
      receiving({
        receivingHistory: history({
          losses: [
            loss(-2 * HOUR, -20 * MINUTE, {
              [TelemetryIngestLossReason.StorageRefused]: 4210,
            }),
          ],
        }),
      }),
    );

    expect(finding.id).toBe("telemetry-lost-storage-refused");
    // Under half an hour ago: something to fix.
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.title).toBe("Lost telemetry");
    expect(finding.sentence).toBe(
      `OneUptime accepted telemetry between ${utc(-2 * HOUR)} and ${utc(-20 * MINUTE)} and could not store it: ClickHouse refused it until OneUptime gave up.`,
    );
    expect(finding.fixSentence).toContain("ClickHouse findings");
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse);
    expect(finding.times).toEqual({
      from: at(-2 * HOUR).toISOString(),
      to: at(-20 * MINUTE).toISOString(),
    });
  });

  test("what an older release lost with its Valkey names when and why, and that nothing is left to do (#17287)", () => {
    const finding: InstallationHealthFinding = only(
      receiving({
        receivingHistory: history({
          losses: [
            loss(-5 * HOUR, -5 * HOUR + MINUTE, {
              [TelemetryIngestLossReason.QueueLost]: 2,
            }),
          ],
        }),
      }),
    );

    expect(finding.id).toBe("telemetry-lost-queue-lost");
    // Over half an hour ago: worth a look, for a day after it.
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toContain(utc(-5 * HOUR));
    expect(finding.sentence).toContain(
      "the release that ran then kept it in Valkey, which lost what it held",
    );
    expect(finding.fixSentence).toContain("Nothing is left to do");
    // No setting of Valkey's keeps telemetry or jobs any more: none is there.
    expect(finding.fixSentence).not.toMatch(/VALKEY_|valkey\./);
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);
  });

  /*
   * #12773: a release before 18.8.0 kept every queue in Valkey, so the jobs
   * waiting in each went with the telemetry - notifications not yet sent,
   * workflow runs. The record names them, with the most each held, and so
   * does the finding.
   */
  test("a queue loss that names the queues holding jobs then says which work was lost, the most jobs first", () => {
    const finding: InstallationHealthFinding = only(
      receiving({
        receivingHistory: history({
          losses: [
            {
              ...loss(-5 * HOUR, -5 * HOUR + MINUTE, {
                [TelemetryIngestLossReason.QueueLost]: 1,
              }),
              lostQueues: { Workflow: 3, WorkerNotifications: 40 },
            },
            // Another process saw the same loss, a little later.
            {
              ...loss(-5 * HOUR + 30_000, -5 * HOUR + MINUTE + 30_000, {
                [TelemetryIngestLossReason.QueueLost]: 1,
              }),
              lostQueues: { WorkerNotifications: 42, RecordCreatedFollowUp: 2 },
            },
          ],
        }),
      }),
    );

    expect(finding.id).toBe("telemetry-lost-queue-lost");
    expect(finding.words).toBe(TELEMETRY_LOST_QUEUES_WORDS);
    expect(finding.sentence).toBe(
      `Valkey lost what it held between ${utc(-5 * HOUR)} and ${utc(-5 * HOUR + MINUTE + 30_000)}, as when it restarts without keeping its data. The release that ran then kept its queues there: the jobs waiting in them were lost, by queue WorkerNotifications (42), Workflow (3), RecordCreatedFollowUp (2), and so was any telemetry OneUptime had accepted and not yet stored.`,
    );
    expect(finding.fix).toBe(
      TELEMETRY_LOST_WORDS[TelemetryIngestLossReason.QueueLost].fix,
    );
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);
  });

  test("each reason is its own finding, the latest first, with its own page", () => {
    const findings: Array<InstallationHealthFinding> = receiving({
      receivingHistory: history({
        losses: [
          loss(-10 * HOUR, -9 * HOUR, {
            [TelemetryIngestLossReason.BodyExpired]: 12,
          }),
          loss(-3 * HOUR, -2 * HOUR, {
            [TelemetryIngestLossReason.ScrubRulesUnreadable]: 1,
          }),
          loss(-20 * HOUR, -19 * HOUR, null),
        ],
      }),
    });

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.adminPath];
      }),
    ).toEqual([
      [
        "telemetry-lost-scrub-rules-unreadable",
        INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
      ],
      ["telemetry-lost-body-expired", INSTALLATION_HEALTH_ADMIN_PATHS.queues],
      [InstallationHealthFindingId.TelemetryLost, null],
    ]);
    expect(findings[2]!.sentence).toBe(
      `OneUptime accepted telemetry between ${utc(-20 * HOUR)} and ${utc(-19 * HOUR)} and lost it before it was stored.`,
    );
  });

  test("every reason has its own words, filled with no placeholder left", () => {
    for (const reason of Object.values(TelemetryIngestLossReason)) {
      const finding: InstallationHealthFinding = only(
        receiving({
          receivingHistory: history({
            losses: [loss(-2 * HOUR, -HOUR, { [reason]: 1 })],
          }),
        }),
      );

      expect(finding.words).toBe(TELEMETRY_LOST_WORDS[reason].words);
      expect(finding.fix).toBe(TELEMETRY_LOST_WORDS[reason].fix);
      expect(finding.sentence).not.toContain("{{");
      expect(finding.fixSentence).not.toContain("{{");
      expect(finding.adminPath).not.toBe(null);
    }
  });
});

describe("the times OneUptime was not receiving", () => {
  test("ten minutes with every process down is a finding for a day, with how long", () => {
    const down: Array<ReceivingPeriod> = [
      period(-3 * DAY, -23 * HOUR),
      period(-23 * HOUR + 10 * MINUTE, 0),
    ];

    const finding: InstallationHealthFinding = only(
      receiving({ receivingHistory: history({ periods: down }) }),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.NotReceiving);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      `OneUptime was not receiving data from ${utc(-23 * HOUR)} to ${utc(-23 * HOUR + 10 * MINUTE)}, for 10 minutes: no process could take it in and store it, as during a restart or an upgrade.`,
    );
    expect(finding.plurals).toEqual({
      duration: {
        count: 10,
        one: "{{count}} minute",
        other: "{{count}} minutes",
      },
    });
    expect(finding.guidePath).toBe(RECEIVING_HISTORY_GUIDE);

    // A day after it ended, it is no longer a finding.
    expect(
      receiving({
        receivingHistory: ReceivingHistoryUtil.fromLedgers({
          days: 1,
          now: at(2 * HOUR),
          periods: [
            period(-3 * DAY, -23 * HOUR),
            period(-23 * HOUR + 10 * MINUTE, 2 * HOUR),
          ],
          latestReceivingAt: at(2 * HOUR),
          losses: [],
        }),
      }),
    ).toEqual([]);
  });

  test("several in the day are one finding, with how many and how long in all", () => {
    const finding: InstallationHealthFinding = only(
      receiving({
        receivingHistory: history({
          periods: [
            period(-3 * DAY, -10 * HOUR),
            period(-10 * HOUR + 5 * MINUTE, -2 * HOUR),
            period(-2 * HOUR + 20 * MINUTE, 0),
          ],
        }),
      }),
    );

    expect(finding.words).toBe(NOT_RECEIVING_WORDS.several);
    expect(finding.sentence).toBe(
      `OneUptime was not receiving data 2 times between ${utc(-10 * HOUR)} and ${utc(-2 * HOUR + 20 * MINUTE)}, for 25 minutes in all: no process could take it in and store it, as during a restart or an upgrade.`,
    );
  });

  test("one going on now is something to fix, naming the datastores that do not answer", () => {
    const stopped: ReceivingHistory = history({
      periods: [period(-3 * DAY, -40 * MINUTE)],
    });

    const finding: InstallationHealthFinding = only(
      receiving({ receivingHistory: stopped, isClickhouseConnected: false }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      `No OneUptime process has been able to take in and store data since ${utc(-40 * MINUTE)}, for 40 minutes, so telemetry and heartbeats sent now are lost unless their senders send them again.`,
    );
    expect(finding.fixSentence).toBe(
      "Fix the datastores that do not answer first: ClickHouse. OneUptime takes in data only while PostgreSQL, ClickHouse and Valkey answer.",
    );

    expect(only(receiving({ receivingHistory: stopped })).fixSentence).toBe(
      NOT_RECEIVING_WORDS.ongoingFix,
    );
  });

  test("lost telemetry comes before the times it was not receiving", () => {
    const findings: Array<InstallationHealthFinding> = receiving({
      receivingHistory: history({
        periods: [period(-3 * DAY, -3 * HOUR), period(-2 * HOUR, 0)],
        losses: [
          loss(-3 * HOUR, -3 * HOUR + MINUTE, {
            [TelemetryIngestLossReason.QueueLost]: 1,
          }),
        ],
      }),
    });

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual(["telemetry-lost-queue-lost", "not-receiving"]);
  });
});

describe("npm run doctor", () => {
  test("prints the same findings, with the page each is fixed on", () => {
    const doctor: {
      serverFindings: (
        response: unknown,
        publicUrl: string,
      ) => Array<{ level: string; message: string; fix: string | null }>;
    } = requireScript("Scripts/Install/Doctor.js");

    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        receivingHistory: history({
          periods: [
            period(-3 * DAY, -6 * HOUR),
            period(-6 * HOUR + 10 * MINUTE, 0),
          ],
          losses: [
            loss(-6 * HOUR, -6 * HOUR + 2 * MINUTE, {
              [TelemetryIngestLossReason.QueueLost]: 1,
            }),
          ],
        }),
      }),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    const printed: Array<{
      level: string;
      message: string;
      fix: string | null;
    }> = doctor.serverFindings(
      { status: 200, json: JSON.parse(JSON.stringify(answer)) },
      "https://oneuptime.example.com",
    );

    const lost: { level: string; message: string; fix: string | null } =
      printed.find((line: { message: string }): boolean => {
        return line.message.startsWith("Lost telemetry: ");
      })!;

    expect(lost.level).toBe("warn");
    expect(lost.message).toContain(utc(-6 * HOUR));
    expect(lost.message).toContain(
      "kept it in Valkey, which lost what it held",
    );
    expect(lost.fix).toContain("Nothing is left to do");
    expect(lost.fix).toContain(
      `https://oneuptime.example.com${INSTALLATION_HEALTH_ADMIN_PATHS.redis}`,
    );

    const down: { level: string; message: string; fix: string | null } =
      printed.find((line: { message: string }): boolean => {
        return line.message.startsWith("Not receiving: ");
      })!;

    expect(down.level).toBe("warn");
    expect(down.message).toContain("for 10 minutes");
    expect(down.fix).toContain(RECEIVING_HISTORY_GUIDE);
  });

  test("an answer read back in a browser keeps them", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        receivingHistory: history({
          losses: [
            loss(-2 * HOUR, -HOUR, {
              [TelemetryIngestLossReason.StorageRefused]: 2,
            }),
          ],
        }),
      }),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read!.findings).toEqual(answer.findings);
  });
});
