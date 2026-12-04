import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthPostgresSnapshot,
  POSTGRES_XID_WRAPAROUND_LIMIT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import PostgresFindingsUtil, {
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
} from "../../../Types/InstallationHealth/PostgresFindings";

/*
 * WHAT ONEUPTIME HEALTH SAYS OF POSTGRESQL, from what the doctor read of it
 * (Server/Utils/InstanceHealth/PostgresReadings).
 */

// A server with nothing else wrong, and PostgreSQL as `postgres` says.
const facts: (
  postgres: InstallationHealthPostgresSnapshot,
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  postgres: InstallationHealthPostgresSnapshot,
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    postgresHealth: postgres,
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

const findingsOf: (
  postgres: InstallationHealthPostgresSnapshot,
  overrides?: Partial<InstallationHealthFacts>,
) => Array<InstallationHealthFinding> = (
  postgres: InstallationHealthPostgresSnapshot,
  overrides?: Partial<InstallationHealthFacts>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(facts(postgres, overrides));
};

const findingOf: (
  id: InstallationHealthFindingId,
  findings: Array<InstallationHealthFinding>,
) => InstallationHealthFinding | undefined = (
  id: InstallationHealthFindingId,
  findings: Array<InstallationHealthFinding>,
): InstallationHealthFinding | undefined => {
  return findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === id;
  });
};

describe("PostgreSQL's connections (#12770)", () => {
  test("are a share of what OneUptime's role can open, not of max_connections", () => {
    /*
     * 88 of max_connections 100 is 88%, under the Fix line; with 10 slots
     * kept for superusers and reserved roles, OneUptime is refused at 90:
     * 88 of 90 is 98%.
     */
    const finding: InstallationHealthFinding | undefined = findingOf(
      InstallationHealthFindingId.PostgresConnections,
      findingsOf({
        totalConnections: 88,
        maxConnections: 100,
        usableConnections: 90,
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.values).toMatchObject({
      active: "88",
      max: "90",
      percent: "98",
    });
  });

  test("count every role's backends the doctor read, masked ones too", () => {
    // 60 of OneUptime's own and 20 a monitoring role holds, of 97.
    expect(
      findingOf(
        InstallationHealthFindingId.PostgresConnections,
        findingsOf({
          totalConnections: 80,
          maxConnections: 100,
          usableConnections: 97,
        }),
      )?.level,
    ).toBe(InstallationHealthLevel.Warn);
  });

  test("from an older reader, without the reserved slots, are a share of max_connections", () => {
    expect(
      findingOf(
        InstallationHealthFindingId.PostgresConnections,
        findingsOf({ totalConnections: 88, maxConnections: 100 }),
      )?.level,
    ).toBe(InstallationHealthLevel.Warn);
  });
});

describe("PostgreSQL's wraparound (#12770)", () => {
  const ageAt: (percent: number) => number = (percent: number): number => {
    return Math.round((POSTGRES_XID_WRAPAROUND_LIMIT * percent) / 100);
  };

  test("a multixact ID age past 75% of the limit is a Fix that names multixacts", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      InstallationHealthFindingId.PostgresWraparound,
      findingsOf({ maxXidAge: ageAt(10), maxMultiXactIdAge: ageAt(76) }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.words).toBe(
      INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
    );
    expect(finding?.sentence).toContain("multixact ID age is at 76%");
    expect(finding?.fixSentence).toContain("VACUUM FREEZE");
  });

  test("a multixact ID age past 50% is worth a look, as transaction ID age is", () => {
    expect(
      findingOf(
        InstallationHealthFindingId.PostgresWraparound,
        findingsOf({ maxMultiXactIdAge: ageAt(55) }),
      )?.level,
    ).toBe(InstallationHealthLevel.Warn);
  });

  test("names transaction IDs when they are the older", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      InstallationHealthFindingId.PostgresWraparound,
      findingsOf({ maxXidAge: ageAt(80), maxMultiXactIdAge: ageAt(60) }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.PostgresWraparound]
        .words,
    );
    expect(finding?.sentence).toContain("transaction ID age is at 80%");
  });

  test("young ages, or none read, say nothing", () => {
    expect(
      findingOf(
        InstallationHealthFindingId.PostgresWraparound,
        findingsOf({ maxXidAge: ageAt(20), maxMultiXactIdAge: ageAt(49) }),
      ),
    ).toBeUndefined();
    expect(
      PostgresFindingsUtil.getWraparound({
        transactionIdAge: null,
        multiXactIdAge: undefined,
        limit: POSTGRES_XID_WRAPAROUND_LIMIT,
      }),
    ).toBeNull();
  });
});
