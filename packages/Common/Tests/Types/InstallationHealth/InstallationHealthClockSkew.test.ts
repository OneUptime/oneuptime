import { describe, expect, test } from "@jest/globals";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  CLOCK_SKEW_BEHIND_WORDS,
  ClockReading,
  ClockSource,
} from "../../../Types/InstallationHealth/ClockSkew";

/*
 * WHETHER THE CLOCKS ONEUPTIME COMPARES AGREE, AS A FINDING (#12781): the
 * app that checked against each datastore it reached, worth a look past
 * 2 s apart and something to fix past 30 s, naming the app and the
 * datastore and by how much. On the Health page's list of what needs
 * attention, in `npm run doctor` and in diagnose.sh.
 */

const NOW: string = "2026-12-04T12:00:00.000Z";

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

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

const reading: (
  source: ClockSource,
  offsetMs: number,
  roundTripMs?: number,
) => ClockReading = (
  source: ClockSource,
  offsetMs: number,
  roundTripMs: number = 4,
): ClockReading => {
  return { source: source, offsetMs: offsetMs, roundTripMs: roundTripMs };
};

// Every datastore's clock agreeing with the app's to within a few milliseconds.
const SYNCED: Array<ClockReading> = [
  reading(ClockSource.Postgres, 3),
  reading(ClockSource.Clickhouse, -12, 20),
  reading(ClockSource.Valkey, 1, 2),
];

const evaluate: (
  clockReadings: Array<ClockReading> | null | undefined,
  overrides?: Partial<InstallationHealthFacts>,
) => Array<InstallationHealthFinding> = (
  clockReadings: Array<ClockReading> | null | undefined,
  overrides: Partial<InstallationHealthFacts> = {},
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(
    facts({ clockReadings: clockReadings, ...overrides }),
  );
};

describe("clocks that agree", () => {
  test("synced clocks have no finding", () => {
    expect(evaluate(SYNCED)).toEqual([]);
  });

  test("a slow read never makes clocks that agree look apart", () => {
    // 2.5 s apart by the reading, but it took 1.5 s: proven only 1.75 s apart.
    expect(evaluate([reading(ClockSource.Postgres, 2500, 1500)])).toEqual([]);
  });

  test("a reader that does not ask is told nothing", () => {
    expect(evaluate(undefined)).toEqual([]);
  });

  test("the answer says the clocks were checked", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({ clockReadings: SYNCED }),
      addressProof: null,
      checkedAt: NOW,
    });

    expect(answer.checked).toContain(InstallationHealthCheck.Clocks);
  });
});

describe("clocks apart", () => {
  test("with the app's clock 45 s ahead of PostgreSQL's, the card shows clock-skew as a fix naming both", () => {
    const findings: Array<InstallationHealthFinding> = evaluate([
      reading(ClockSource.Postgres, -45_000),
      reading(ClockSource.Valkey, 2),
    ]);

    expect(findings).toHaveLength(1);

    const skew: InstallationHealthFinding = findings[0]!;

    expect(skew.id).toBe(InstallationHealthFindingId.ClockSkew);
    expect(skew.level).toBe(InstallationHealthLevel.Fix);
    expect(skew.title).toBe("Clocks disagree");
    expect(skew.sentence).toBe(
      "The clock of the OneUptime app that checked is 45 seconds ahead of PostgreSQL's. OneUptime compares the times both write, so monitors and probes can look late or offline, and charts and monitors can miss data.",
    );
    expect(skew.fixSentence).toBe(
      "Turn on time sync, with chrony or systemd-timesyncd, on the host that runs OneUptime on Docker Compose or on every node on Kubernetes, and on PostgreSQL's host if it runs elsewhere.",
    );
    expect(skew.values).toEqual({
      datastore: "PostgreSQL",
      amount: "45 seconds",
    });
    expect(skew.plurals).toEqual({
      amount: {
        count: 45,
        one: "{{count}} second",
        other: "{{count}} seconds",
      },
    });
  });

  test("a few seconds apart is worth a look, and says which clock is behind", () => {
    const findings: Array<InstallationHealthFinding> = evaluate([
      reading(ClockSource.Valkey, 5_200),
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(CLOCK_SKEW_BEHIND_WORDS);
    expect(findings[0]!.sentence).toContain("is 5 seconds behind Valkey's.");
  });

  test("only the pair furthest apart is named", () => {
    const findings: Array<InstallationHealthFinding> = evaluate([
      reading(ClockSource.Postgres, 3_500),
      reading(ClockSource.Clickhouse, -190_000, 30),
      reading(ClockSource.Valkey, 2_600),
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.sentence).toContain(
      "is 3 minutes ahead of ClickHouse's.",
    );
    expect(findings[0]!.plurals?.["amount"]).toEqual({
      count: 3,
      one: "{{count}} minute",
      other: "{{count}} minutes",
    });
  });

  test("a separate queue Valkey is named as such", () => {
    expect(
      evaluate([reading(ClockSource.QueueValkey, -40_000)], {
        isQueueValkeySeparate: true,
        isQueueValkeyConnected: true,
      })[0]!.values["datastore"],
    ).toBe("Queue Valkey");
  });

  test("past 2 s by what the reading proves is worth a look; past 30 s, something to fix", () => {
    const levelOf: (offsetMs: number) => string | null = (
      offsetMs: number,
    ): string | null => {
      const findings: Array<InstallationHealthFinding> = evaluate([
        reading(ClockSource.Postgres, offsetMs, 0),
      ]);

      return findings[0]?.level || null;
    };

    expect(levelOf(2_000)).toBeNull();
    expect(levelOf(2_001)).toBe(InstallationHealthLevel.Warn);
    expect(levelOf(-30_000)).toBe(InstallationHealthLevel.Warn);
    expect(levelOf(-30_001)).toBe(InstallationHealthLevel.Fix);
  });
});

describe("clocks that could not be read", () => {
  test("are said, never taken for clocks that agree", () => {
    const findings: Array<InstallationHealthFinding> = evaluate([]);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.ClockSkewUnchecked,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ClockSkewUnchecked]
        .words,
    );
  });

  test("a read that failed outright is said the same way", () => {
    expect(
      evaluate(null).map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.ClockSkewUnchecked]);
  });

  test("while no datastore answers, their own findings say why", () => {
    expect(
      InstallationHealthUtil.clockFindings(
        facts({
          isPostgresConnected: false,
          isClickhouseConnected: false,
          isValkeyConnected: false,
          clockReadings: [],
        }),
      ),
    ).toEqual([]);
  });

  test("a reading of another shape is left out", () => {
    expect(
      InstallationHealthUtil.clockFindings(
        facts({
          clockReadings: [
            { source: "mongo", offsetMs: -90_000, roundTripMs: 1 },
            reading(ClockSource.Valkey, 1),
          ] as unknown as Array<ClockReading>,
        }),
      ),
    ).toEqual([]);
  });
});

describe("npm run doctor", () => {
  test("prints the finding with its fix", () => {
    const doctor: {
      serverFindings: (
        response: unknown,
        publicUrl: string,
      ) => Array<{ level: string; message: string; fix: string | null }>;
    } = requireScript("Scripts/Install/Doctor.js");

    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        clockReadings: [reading(ClockSource.Postgres, -45_000)],
      }),
      addressProof: null,
      checkedAt: NOW,
    });

    const printed: Array<{
      level: string;
      message: string;
      fix: string | null;
    }> = doctor.serverFindings(
      { status: 200, json: JSON.parse(JSON.stringify(answer)) },
      "https://oneuptime.example.com",
    );

    const skew: { level: string; message: string; fix: string | null } =
      printed.find((line: { message: string }): boolean => {
        return line.message.startsWith("Clocks disagree: ");
      })!;

    expect(skew.level).toBe("fix");
    expect(skew.message).toContain("45 seconds ahead of PostgreSQL's");
    expect(skew.fix).toContain("chrony or systemd-timesyncd");
  });

  test("an answer read back in a browser keeps it", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        clockReadings: [reading(ClockSource.Valkey, 7_000)],
      }),
      addressProof: null,
      checkedAt: NOW,
    });

    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read!.findings).toEqual(answer.findings);
  });
});
