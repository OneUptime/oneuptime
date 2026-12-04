import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthPostgresSnapshot,
  POSTGRES_XID_WRAPAROUND_LIMIT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import PostgresFindingsUtil, {
  INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS,
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
  INSTALLATION_HEALTH_POSTGRES_QUERIES,
  InstallationHealthPostgresLockWaits,
  InstallationHealthPostgresSession,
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

describe("PostgreSQL's lock waits (#12780)", () => {
  const session: (
    overrides?: Partial<InstallationHealthPostgresSession>,
  ) => InstallationHealthPostgresSession = (
    overrides: Partial<InstallationHealthPostgresSession> = {},
  ): InstallationHealthPostgresSession => {
    return {
      pid: 4123,
      user: "postgres",
      application: "psql",
      clientAddress: "10.0.0.5",
      state: "idle in transaction",
      transactionSeconds: 75,
      isMigration: false,
      ...overrides,
    };
  };

  const lockWaits: (
    overrides?: Partial<InstallationHealthPostgresLockWaits>,
  ) => InstallationHealthPostgresLockWaits = (
    overrides: Partial<InstallationHealthPostgresLockWaits> = {},
  ): InstallationHealthPostgresLockWaits => {
    return {
      waitingLong: 0,
      waitingVeryLong: 0,
      longestWaitSeconds: null,
      blocker: null,
      advisoryWaits: 0,
      advisoryHolder: null,
      ...overrides,
    };
  };

  const lockWaitsFinding: (
    waits: InstallationHealthPostgresLockWaits,
  ) => InstallationHealthFinding | undefined = (
    waits: InstallationHealthPostgresLockWaits,
  ): InstallationHealthFinding | undefined => {
    return findingOf(
      InstallationHealthFindingId.PostgresBlockedQueries,
      findingsOf({ lockWaits: waits }),
    );
  };

  test("five sessions blocked for a minute by an open transaction's row lock are a Fix that names the session holding it", () => {
    const finding: InstallationHealthFinding | undefined = lockWaitsFinding(
      lockWaits({
        waitingLong: 5,
        longestWaitSeconds: 65,
        blocker: session(),
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.title).toBe("PostgreSQL lock waits");
    expect(finding?.words).toBe(
      INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS.session.words,
    );
    expect(finding?.sentence).toBe(
      "PostgreSQL queries have waited more than 30 seconds for a lock: 5 queries, the longest for 1 minute. The session holding the lock is pid 4123 (psql, postgres@10.0.0.5, idle in transaction).",
    );
    expect(finding?.fixSentence).toContain("SELECT pg_terminate_backend(4123)");
    expect(finding?.fixSentence).toContain(
      "never end a session that runs a migration",
    );
    // In the reader's plural, on the card.
    expect(finding?.plurals?.["queries"]).toEqual({
      count: 5,
      ...INSTALLATION_HEALTH_POSTGRES_QUERIES,
    });
    expect(finding?.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
  });

  test("waits shorter than 30 seconds, which the reader does not count, say nothing", () => {
    expect(lockWaitsFinding(lockWaits())).toBeUndefined();
    // Four that lasted, none of them for 5 minutes: under the Fix line, and no Warn.
    expect(
      lockWaitsFinding(
        lockWaits({
          waitingLong: 4,
          longestWaitSeconds: 200,
          blocker: session(),
        }),
      ),
    ).toBeUndefined();
  });

  test("one wait past 5 minutes is worth a look", () => {
    const finding: InstallationHealthFinding | undefined = lockWaitsFinding(
      lockWaits({
        waitingLong: 1,
        waitingVeryLong: 1,
        longestWaitSeconds: 7 * 60 + 5,
        blocker: session(),
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.sentence).toContain("1 query, the longest for 7 minutes");
  });

  test("replicas waiting for the migration lock are no finding at all", () => {
    expect(
      lockWaitsFinding(
        lockWaits({
          advisoryWaits: 3,
          advisoryHolder: session({ pid: 401, isMigration: true }),
        }),
      ),
    ).toBeUndefined();
  });

  test("behind a migration, the waits are a Warn whose fix is to let it finish", () => {
    const finding: InstallationHealthFinding | undefined = lockWaitsFinding(
      lockWaits({
        waitingLong: 8,
        longestWaitSeconds: 95,
        blocker: session({
          application: "oneuptime",
          user: "oneuptime",
          state: "active",
          isMigration: true,
        }),
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.sentence).toContain(
      "The session holding the lock, pid 4123 (oneuptime, oneuptime@10.0.0.5, active), is running a OneUptime migration.",
    );
    expect(finding?.fixSentence).toBe(
      INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS.migration.fix,
    );
    expect(finding?.fixSentence).not.toContain("pg_terminate_backend");
  });

  test("a prepared transaction holding the lock is named as one", () => {
    const finding: InstallationHealthFinding | undefined = lockWaitsFinding(
      lockWaits({
        waitingLong: 5,
        longestWaitSeconds: 40,
        blocker: session({
          pid: 0,
          user: null,
          application: null,
          clientAddress: null,
          state: null,
          transactionSeconds: null,
        }),
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.sentence).toContain(
      "the longest for 40 seconds. A prepared transaction holds the lock.",
    );
    expect(finding?.fixSentence).toContain("ROLLBACK PREPARED");
  });

  test("with no session named, the catalogue's words and fix", () => {
    const finding: InstallationHealthFinding | undefined = lockWaitsFinding(
      lockWaits({ waitingLong: 6, longestWaitSeconds: 3 * 3600 }),
    );
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.PostgresBlockedQueries
      ];

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.words).toBe(catalogue.words);
    expect(finding?.fix).toBe(catalogue.fix);
    expect(finding?.sentence).toBe(
      "PostgreSQL queries have waited more than 30 seconds for a lock: 6 queries, the longest for 3 hours.",
    );
  });

  test("a session is named in PostgreSQL's own terms, with what a client may not put in a finding taken out", () => {
    expect(PostgresFindingsUtil.describeSession(session())).toBe(
      "pid 4123 (psql, postgres@10.0.0.5, idle in transaction)",
    );
    // What a role without pg_read_all_stats is shown of another's session.
    expect(
      PostgresFindingsUtil.describeSession(
        session({ application: null, clientAddress: null, state: null }),
      ),
    ).toBe("pid 4123 (postgres)");
    expect(
      PostgresFindingsUtil.describeSession(
        session({
          user: null,
          application: " ",
          clientAddress: null,
          state: null,
        }),
      ),
    ).toBe("pid 4123");
    expect(
      PostgresFindingsUtil.describeSession(
        session({
          application: `report\u001b[31m${"x".repeat(100)}`,
          state: null,
        }),
      ),
    ).toBe(`pid 4123 (report [31m${"x".repeat(52)}…, postgres@10.0.0.5)`);
  });
});
