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
  INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS,
  INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS,
  INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS,
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
  INSTALLATION_HEALTH_POSTGRES_QUERIES,
  INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS,
  INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS,
  INSTALLATION_HEALTH_POSTGRES_WORDS,
  InstallationHealthPostgresBloatedTable,
  InstallationHealthPostgresLockWaits,
  InstallationHealthPostgresSession,
  InstallationHealthPostgresTransactionHolder,
  InstallationHealthPostgresVacuumHolders,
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

describe("What holds PostgreSQL's vacuum back (#12771)", () => {
  const holder: (
    overrides?: Partial<InstallationHealthPostgresTransactionHolder>,
  ) => InstallationHealthPostgresTransactionHolder = (
    overrides: Partial<InstallationHealthPostgresTransactionHolder> = {},
  ): InstallationHealthPostgresTransactionHolder => {
    return {
      pid: 4123,
      user: "postgres",
      application: "psql",
      clientAddress: "10.0.0.5",
      state: "idle in transaction",
      transactionSeconds: 3700,
      xminAge: 12_000,
      isMigration: false,
      ...overrides,
    };
  };

  const holders: (
    overrides?: Partial<InstallationHealthPostgresVacuumHolders>,
  ) => InstallationHealthPostgresVacuumHolders = (
    overrides: Partial<InstallationHealthPostgresVacuumHolders> = {},
  ): InstallationHealthPostgresVacuumHolders => {
    return {
      oldestTransaction: null,
      oldestSnapshot: null,
      oldestPrepared: null,
      oldestSlot: null,
      ...overrides,
    };
  };

  const longTransactionOf: (
    vacuumHolders: InstallationHealthPostgresVacuumHolders,
  ) => InstallationHealthFinding | undefined = (
    vacuumHolders: InstallationHealthPostgresVacuumHolders,
  ): InstallationHealthFinding | undefined => {
    return findingOf(
      InstallationHealthFindingId.PostgresLongTransaction,
      findingsOf({ vacuumHolders: vacuumHolders }),
    );
  };

  test("a session idle in a transaction for an hour is worth a look, named by its pid and application", () => {
    const finding: InstallationHealthFinding | undefined = longTransactionOf(
      holders({ oldestTransaction: holder(), oldestSnapshot: holder() }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.title).toBe("PostgreSQL long transactions");
    expect(finding?.words).toBe(
      INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.session.words,
    );
    expect(finding?.sentence).toBe(
      "A PostgreSQL transaction has been open for 1 hour, so vacuum cannot remove the rows it may still see: pid 4123 (psql, postgres@10.0.0.5, idle in transaction).",
    );
    expect(finding?.fixSentence).toBe(
      "End it with SELECT pg_terminate_backend(4123), which rolls back its transaction. If a tool of yours left it open, such as psql or a reporting tool, have it commit or roll back its transactions.",
    );
    // In the reader's plural, on the card.
    expect(finding?.plurals?.["open"]?.count).toBe(1);
    expect(finding?.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
  });

  test("past 6 hours, or holding vacuum back by more than 100 million transaction IDs, it is a Fix", () => {
    expect(
      longTransactionOf(
        holders({
          oldestTransaction: holder({ transactionSeconds: 7 * 3600 }),
        }),
      )?.level,
    ).toBe(InstallationHealthLevel.Fix);
    expect(
      longTransactionOf(
        holders({
          oldestTransaction: holder({
            transactionSeconds: 2 * 3600,
            xminAge: 150_000_000,
          }),
        }),
      )?.level,
    ).toBe(InstallationHealthLevel.Fix);
  });

  test("a transaction open less than an hour, or none, says nothing", () => {
    expect(longTransactionOf(holders())).toBeUndefined();
    expect(
      longTransactionOf(
        holders({
          oldestTransaction: holder({ transactionSeconds: 3599 }),
          oldestSnapshot: holder({ transactionSeconds: 3599 }),
        }),
      ),
    ).toBeUndefined();
    // An older reader, which read none of it.
    expect(
      findingOf(
        InstallationHealthFindingId.PostgresLongTransaction,
        findingsOf({ maxConnections: 100 }),
      ),
    ).toBeUndefined();
  });

  test("a backup is said to be one, so it is not ended blindly", () => {
    for (const application of ["pg_dump", "oneuptime-backup"]) {
      const finding: InstallationHealthFinding | undefined = longTransactionOf(
        holders({
          oldestTransaction: holder({
            application: application,
            state: "active",
            transactionSeconds: 7 * 3600,
          }),
        }),
      );

      expect(finding?.level).toBe(InstallationHealthLevel.Fix);
      expect(finding?.sentence).toBe(
        `A PostgreSQL backup or restore has held its transaction open for 7 hours, so vacuum cannot remove the rows it may still see: pid 4123 (${application}, postgres@10.0.0.5, active).`,
      );
      expect(finding?.fixSentence).toBe(
        "It is a backup or a restore: let it finish if it is still running, since ending it with SELECT pg_terminate_backend(4123) makes it fail. End it only if it is stuck.",
      );
    }
  });

  test("a migration stays a Warn, whose fix is to let it finish", () => {
    const finding: InstallationHealthFinding | undefined = longTransactionOf(
      holders({
        oldestTransaction: holder({
          application: "oneuptime",
          state: "active",
          transactionSeconds: 8 * 3600,
          isMigration: true,
        }),
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.sentence).toBe(
      "A OneUptime migration has held a PostgreSQL transaction open for 8 hours, so vacuum cannot remove the rows it may still see: pid 4123 (oneuptime, postgres@10.0.0.5, active).",
    );
    expect(finding?.fixSentence).toBe(
      "Let the migration finish, and do not end its session: a migration ended halfway starts over on the next start.",
    );
    expect(finding?.fixSentence).not.toContain("pg_terminate_backend");
  });

  test("a session whose transaction start is hidden from OneUptime's role is named by how far it holds vacuum back", () => {
    const hidden: InstallationHealthPostgresTransactionHolder = holder({
      application: "pg_dump",
      clientAddress: null,
      state: null,
      transactionSeconds: null,
      xminAge: 123_456_789,
    });
    const finding: InstallationHealthFinding | undefined = longTransactionOf(
      holders({ oldestSnapshot: hidden }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.sentence).toBe(
      "A PostgreSQL session holds back vacuum by 123.5 million transaction IDs, so vacuum cannot remove the rows it may still see: pid 4123 (pg_dump, postgres).",
    );
    expect(finding?.plurals?.["xids"]).toEqual({
      count: 123.5,
      ...INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS,
    });
    // Still a backup, which is not ended blindly.
    expect(finding?.fixSentence).toContain("It is a backup or a restore");

    // A hidden one that holds vacuum back less is not judged.
    expect(
      longTransactionOf(
        holders({ oldestSnapshot: { ...hidden, xminAge: 90_000_000 } }),
      ),
    ).toBeUndefined();
  });

  test("a prepared transaction is named by its gid, quoted as COMMIT PREPARED takes it", () => {
    const finding: InstallationHealthFinding | undefined = longTransactionOf(
      holders({
        oldestPrepared: {
          gid: "invoice's-42",
          preparedSeconds: 2 * 3600,
          xminAge: 5_000,
        },
      }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.sentence).toBe(
      "A PostgreSQL prepared transaction, 'invoice''s-42', has been open for 2 hours, so vacuum cannot remove the rows it may still see.",
    );
    expect(finding?.fixSentence).toBe(
      "Commit or roll it back as the application that prepared it would: COMMIT PREPARED 'invoice''s-42', or ROLLBACK PREPARED 'invoice''s-42'.",
    );

    // Whole, as COMMIT PREPARED matches it: not trimmed.
    expect(
      longTransactionOf(
        holders({
          oldestPrepared: {
            gid: " tx 42 ",
            preparedSeconds: 7 * 3600,
            xminAge: null,
          },
        }),
      )?.values["gid"],
    ).toBe("' tx 42 '");
  });

  test("a replication slot is a Fix once it holds vacuum back by 100 million transaction IDs", () => {
    const finding: InstallationHealthFinding | undefined = longTransactionOf(
      holders({ oldestSlot: { name: "standby_1", xminAge: 150_000_000 } }),
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.sentence).toBe(
      "PostgreSQL replication slot standby_1 holds back vacuum by 150 million transaction IDs, so vacuum cannot remove the rows changed since its standby or consumer last caught up.",
    );
    expect(finding?.fixSentence).toBe(
      "If that standby or consumer is gone, drop the slot with SELECT pg_drop_replication_slot('standby_1'). If it is still in use, find out why it has fallen behind.",
    );
    expect(
      longTransactionOf(
        holders({ oldestSlot: { name: "standby_1", xminAge: 50_000_000 } }),
      ),
    ).toBeUndefined();
  });

  test("names one: a Fix before a Warn, then what holds vacuum back most", () => {
    // The slot's Fix before the session's Warn.
    expect(
      longTransactionOf(
        holders({
          oldestTransaction: holder(),
          oldestSlot: { name: "standby_1", xminAge: 150_000_000 },
        }),
      )?.values["slot"],
    ).toBe("standby_1");

    // Two Warns: the session holding vacuum back by more, though open less long.
    expect(
      longTransactionOf(
        holders({
          oldestTransaction: holder({
            pid: 101,
            transactionSeconds: 3 * 3600,
            xminAge: null,
          }),
          oldestSnapshot: holder({
            pid: 202,
            transactionSeconds: 2 * 3600,
            xminAge: 40_000,
          }),
        }),
      )?.values["pid"],
    ).toBe("202");
  });

  const table: (
    overrides?: Partial<InstallationHealthPostgresBloatedTable>,
  ) => InstallationHealthPostgresBloatedTable = (
    overrides: Partial<InstallationHealthPostgresBloatedTable> = {},
  ): InstallationHealthPostgresBloatedTable => {
    return {
      table: 'public."MonitorProbe"',
      deadRows: 5_000_000,
      liveRows: 1_000_000,
      vacuumedSecondsAgo: 26 * 3600,
      ...overrides,
    };
  };

  const bloatOf: (
    postgres: InstallationHealthPostgresSnapshot,
  ) => InstallationHealthFinding | undefined = (
    postgres: InstallationHealthPostgresSnapshot,
  ): InstallationHealthFinding | undefined => {
    return findingOf(
      InstallationHealthFindingId.PostgresTableBloat,
      findingsOf(postgres),
    );
  };

  test("a table with 5 million dead rows and no vacuum for a day is worth a look, with the VACUUM that cleans it", () => {
    const finding: InstallationHealthFinding | undefined = bloatOf({
      bloatedTable: table(),
    });
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.PostgresTableBloat];

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.title).toBe("PostgreSQL table bloat");
    expect(finding?.words).toBe(catalogue.words);
    expect(finding?.fix).toBe(catalogue.fix);
    expect(finding?.sentence).toBe(
      'PostgreSQL table public."MonitorProbe" holds 5 million dead rows, more than a fifth of its live rows, and has not been vacuumed for 26 hours.',
    );
    expect(finding?.fixSentence).toBe(
      'Run VACUUM (VERBOSE, ANALYZE) public."MonitorProbe" to remove them, and check that autovacuum is on and keeping up.',
    );
    expect(finding?.plurals?.["rows"]).toEqual({
      count: 5,
      ...INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS,
    });
  });

  test("a table PostgreSQL has no record of vacuuming is said to be one", () => {
    expect(
      bloatOf({ bloatedTable: table({ vacuumedSecondsAgo: null }) })?.sentence,
    ).toBe(
      'PostgreSQL table public."MonitorProbe" holds 5 million dead rows, more than a fifth of its live rows, and PostgreSQL has no record of vacuuming it.',
    );
  });

  test("a table vacuumed within the day, with fewer dead rows, or few beside its live rows, says nothing", () => {
    expect(
      bloatOf({ bloatedTable: table({ vacuumedSecondsAgo: 2 * 3600 }) }),
    ).toBeUndefined();
    expect(
      bloatOf({ bloatedTable: table({ deadRows: 900_000 }) }),
    ).toBeUndefined();
    expect(
      bloatOf({
        bloatedTable: table({ deadRows: 2_000_000, liveRows: 20_000_000 }),
      }),
    ).toBeUndefined();
    expect(bloatOf({ bloatedTable: null })).toBeUndefined();
  });

  test("names what holds vacuum back, which a VACUUM would not get past", () => {
    const bySession: InstallationHealthFinding | undefined = bloatOf({
      bloatedTable: table(),
      vacuumHolders: holders({
        oldestTransaction: holder({ transactionSeconds: 30 * 3600 }),
      }),
    });

    // A Warn, while what holds vacuum back is a Fix of its own.
    expect(bySession?.level).toBe(InstallationHealthLevel.Warn);
    expect(bySession?.fixSentence).toBe(
      'Vacuum cannot remove them while pid 4123 (psql, postgres@10.0.0.5, idle in transaction) holds its transaction open. Once it has ended, run VACUUM (VERBOSE, ANALYZE) public."MonitorProbe" to remove them.',
    );

    expect(
      bloatOf({
        bloatedTable: table(),
        vacuumHolders: holders({
          oldestPrepared: {
            gid: "tx-42",
            preparedSeconds: 2 * 3600,
            xminAge: null,
          },
        }),
      })?.fixSentence,
    ).toBe(
      "Vacuum cannot remove them while the prepared transaction 'tx-42' is open. Once it is committed or rolled back, run VACUUM (VERBOSE, ANALYZE) public.\"MonitorProbe\" to remove them.",
    );

    expect(
      bloatOf({
        bloatedTable: table(),
        vacuumHolders: holders({
          oldestSlot: { name: "standby_1", xminAge: 150_000_000 },
        }),
      })?.fixSentence,
    ).toBe(
      'Vacuum cannot remove them while replication slot standby_1 holds them back. Once its standby or consumer has caught up, or the slot is dropped, run VACUUM (VERBOSE, ANALYZE) public."MonitorProbe" to remove them.',
    );

    // A transaction open a few minutes holds nothing worth naming.
    expect(
      bloatOf({
        bloatedTable: table(),
        vacuumHolders: holders({
          oldestTransaction: holder({ transactionSeconds: 120 }),
        }),
      })?.fix,
    ).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.PostgresTableBloat]
        .fix,
    );
  });

  test("every sentence is one the Admin Dashboard's locales hold", () => {
    for (const variant of Object.values(
      INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS,
    )) {
      expect(INSTALLATION_HEALTH_POSTGRES_WORDS).toContain(variant.words);
      expect(INSTALLATION_HEALTH_POSTGRES_WORDS).toContain(variant.fix);
    }

    expect(INSTALLATION_HEALTH_POSTGRES_WORDS).toContain(
      INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.neverVacuumed,
    );

    for (const fix of Object.values(
      INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy,
    )) {
      expect(INSTALLATION_HEALTH_POSTGRES_WORDS).toContain(fix);
    }

    expect(new Set(INSTALLATION_HEALTH_POSTGRES_WORDS).size).toBe(
      INSTALLATION_HEALTH_POSTGRES_WORDS.length,
    );
  });
});
