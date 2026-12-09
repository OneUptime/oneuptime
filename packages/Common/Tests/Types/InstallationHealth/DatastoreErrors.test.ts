import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthCheck,
  InstallationHealthDatastoreError,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import DatastoreErrorsUtil, {
  INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES,
  INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS,
  InstallationHealthDatastoreErrorKind,
  InstallationHealthPingedDatastore,
  InstallationHealthPostgresPool,
} from "../../../Types/InstallationHealth/DatastoreErrors";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * #12767: a datastore that did not answer was "check that it is running,
 * and read its log", whatever the reason. Its finding now says why - a
 * wrong password, nothing listening, OneUptime's own pool full while
 * PostgreSQL answers - with the error's first line, and names the settings
 * of this install. It stays something to fix, whatever the reason.
 */

// A server with nothing else wrong, and the datastores as the overrides say.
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

const findingOf: (
  id: InstallationHealthFindingId,
  overrides: Partial<InstallationHealthFacts>,
) => InstallationHealthFinding | undefined = (
  id: InstallationHealthFindingId,
  overrides: Partial<InstallationHealthFacts>,
): InstallationHealthFinding | undefined => {
  return InstallationHealthUtil.evaluate(facts(overrides)).find(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id === id;
    },
  );
};

// PostgreSQL down, for the reason given.
const postgresDown: (
  error: InstallationHealthDatastoreError,
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFinding | undefined = (
  error: InstallationHealthDatastoreError,
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFinding | undefined => {
  return findingOf(InstallationHealthFindingId.Postgres, {
    isPostgresConnected: false,
    datastoreErrors: [error],
    ...overrides,
  });
};

const WRONG_PASSWORD: InstallationHealthDatastoreError = {
  check: InstallationHealthCheck.Postgres,
  kind: InstallationHealthDatastoreErrorKind.Authentication,
  code: "28P01",
  error: 'password authentication failed for user "postgres"',
};

const FULL_POOL: InstallationHealthPostgresPool = {
  max: 50,
  total: 50,
  idle: 0,
  waitingAtStart: 3,
  waiting: 4,
};

describe("why a datastore did not answer (#12767)", () => {
  test("a wrong password: authentication failed, naming the setting, never 'check that it is running'", () => {
    const finding: InstallationHealthFinding | undefined = postgresDown(
      WRONG_PASSWORD,
      { installKind: ServerInstallKind.DockerCompose },
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.title).toBe("PostgreSQL");
    expect(finding?.sentence).toBe(
      'PostgreSQL authentication failed: it turned down the user name or password OneUptime connects with (password authentication failed for user "postgres").',
    );
    expect(finding?.fixSentence).toBe(
      "Set DATABASE_USERNAME, DATABASE_PASSWORD in config.env to the user name and password PostgreSQL holds, then run npm start.",
    );
    expect(finding?.fixSentence).not.toContain("is running");
  });

  test("the settings are this install's: the Helm values on Kubernetes, both where the server cannot tell", () => {
    expect(
      postgresDown(WRONG_PASSWORD, {
        installKind: ServerInstallKind.Kubernetes,
      })?.fixSentence,
    ).toBe(
      "Set postgresql.auth.postgresPassword, externalPostgres.username, externalPostgres.password, externalPostgres.existingSecret in your Helm values to the user name and password PostgreSQL holds, then run helm upgrade.",
    );

    const unknown: string | null | undefined = postgresDown(WRONG_PASSWORD, {
      installKind: ServerInstallKind.Unknown,
    })?.fixSentence;

    expect(unknown).toContain("DATABASE_PASSWORD (config.env)");
    expect(unknown).toContain("externalPostgres.password");
    expect(unknown).toContain("(Helm)");
  });

  test("PostgreSQL stopped: the connection was refused", () => {
    const finding: InstallationHealthFinding | undefined = postgresDown(
      {
        check: InstallationHealthCheck.Postgres,
        kind: InstallationHealthDatastoreErrorKind.Refused,
        code: "ECONNREFUSED",
        error: "connect ECONNREFUSED 172.18.0.3:5432",
      },
      { installKind: ServerInstallKind.Kubernetes },
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(finding?.sentence).toBe(
      "PostgreSQL refused the connection: nothing listens at the address OneUptime connects to (connect ECONNREFUSED 172.18.0.3:5432).",
    );
    expect(finding?.fixSentence).toBe(
      "Check that the PostgreSQL pod is running and ready with kubectl get pods. If it runs outside the cluster, set externalPostgres.host, externalPostgres.port in your Helm values to its address, then run helm upgrade.",
    );
  });

  test("OneUptime's pool full while PostgreSQL answers: said so, and where to look, never PgBouncer to turn on", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
    ]) {
      const finding: InstallationHealthFinding | undefined = postgresDown(
        {
          check: InstallationHealthCheck.Postgres,
          kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
          code: null,
          error: "PostgreSQL did not answer within 3 seconds.",
        },
        { installKind: installKind, postgresPool: FULL_POOL },
      );

      expect(finding?.level).toBe(InstallationHealthLevel.Fix);
      expect(finding?.sentence).toBe(
        "OneUptime's pool is full while PostgreSQL answers: all 50 connections this process may open are in use, so its queries wait for one and fail.",
      );
      expect(finding?.fixSentence).toContain(
        "OneUptime Health's PostgreSQL lock waits and long transactions",
      );
      expect(finding?.fixSentence?.toLowerCase()).not.toContain("pgbouncer");
    }

    expect(
      postgresDown(
        {
          check: InstallationHealthCheck.Postgres,
          kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
          error: "",
        },
        { installKind: ServerInstallKind.Kubernetes },
      )?.fixSentence,
    ).toContain("deployment.databaseMaxOpenConnections");
    expect(
      postgresDown(
        {
          check: InstallationHealthCheck.Postgres,
          kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
          error: "",
        },
        { installKind: ServerInstallKind.DockerCompose },
      ),
    ).toMatchObject({
      sentence:
        "OneUptime's pool is full while PostgreSQL answers: every connection this process may open is in use, so its queries wait for one and fail.",
    });
  });

  test("an error that cannot be placed says its line, with the datastore's own fix", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      InstallationHealthFindingId.Clickhouse,
      {
        isClickhouseConnected: false,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.Clickhouse,
            kind: InstallationHealthDatastoreErrorKind.Unknown,
            code: null,
            error: "Unexpected end of JSON input",
          },
        ],
      },
    );

    expect(finding?.sentence).toBe(
      "ClickHouse did not answer: Unexpected end of JSON input.",
    );
    expect(finding?.fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.Clickhouse].fix,
    );
  });

  test("too many clients: each datastore's own limit, and what OneUptime opens", () => {
    expect(
      findingOf(InstallationHealthFindingId.Clickhouse, {
        isClickhouseConnected: false,
        installKind: ServerInstallKind.DockerCompose,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.Clickhouse,
            kind: InstallationHealthDatastoreErrorKind.TooManyConnections,
            code: "TOO_MANY_SIMULTANEOUS_QUERIES",
            error:
              "Too many simultaneous queries. Maximum: 100. (TOO_MANY_SIMULTANEOUS_QUERIES)",
          },
        ],
      })?.fixSentence,
    ).toBe(
      "Raise ClickHouse's max_concurrent_queries with CLICKHOUSE_MAX_CONCURRENT_QUERIES in config.env, or lower the queries each OneUptime container runs at once with CLICKHOUSE_MAX_OPEN_CONNECTIONS, then run npm start.",
    );
    expect(
      postgresDown(
        {
          check: InstallationHealthCheck.Postgres,
          kind: InstallationHealthDatastoreErrorKind.TooManyConnections,
          code: "53300",
          error: "sorry, too many clients already",
        },
        { installKind: ServerInstallKind.Kubernetes },
      )?.fixSentence,
    ).toContain("deployment.databaseMaxOpenConnections");
  });

  test("Valkey's wrong password and full disk, and the queues' own Valkey's settings", () => {
    expect(
      findingOf(InstallationHealthFindingId.Valkey, {
        isValkeyConnected: false,
        installKind: ServerInstallKind.DockerCompose,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.Valkey,
            kind: InstallationHealthDatastoreErrorKind.Authentication,
            code: "WRONGPASS",
            error:
              "WRONGPASS invalid username-password pair or user is disabled.",
          },
        ],
      }),
    ).toMatchObject({
      sentence:
        "Valkey authentication failed: it turned down the user name or password OneUptime connects with (WRONGPASS invalid username-password pair or user is disabled).",
      fixSentence:
        "Set VALKEY_USERNAME, VALKEY_PASSWORD in config.env to the user name and password Valkey holds, then run npm start.",
    });
    expect(
      findingOf(InstallationHealthFindingId.Valkey, {
        isValkeyConnected: false,
        installKind: ServerInstallKind.Kubernetes,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.Valkey,
            kind: InstallationHealthDatastoreErrorKind.DiskFull,
            code: "MISCONF",
            error: "MISCONF Valkey is configured to save RDB snapshots",
          },
        ],
      })?.fixSentence,
    ).toContain("valkey.master.persistence.size");
    expect(
      findingOf(InstallationHealthFindingId.QueueValkey, {
        isQueueValkeySeparate: true,
        isQueueValkeyConnected: false,
        installKind: ServerInstallKind.DockerCompose,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.QueueValkey,
            kind: InstallationHealthDatastoreErrorKind.Refused,
            code: "ECONNREFUSED",
            error: "connect ECONNREFUSED 10.0.0.9:6379",
          },
        ],
      })?.fixSentence,
    ).toContain("VALKEY_QUEUE_HOST, VALKEY_QUEUE_PORT");
  });

  test("a datastore that answers says nothing of an error, and a slow ping with no error is said as slow", () => {
    expect(
      findingOf(InstallationHealthFindingId.Postgres, {
        datastoreErrors: [WRONG_PASSWORD],
      }),
    ).toBeUndefined();
    expect(
      findingOf(InstallationHealthFindingId.Postgres, {
        isPostgresConnected: false,
        slowPings: [{ check: InstallationHealthCheck.Postgres, seconds: 3 }],
      })?.sentence,
    ).toBe("PostgreSQL took more than 3 seconds to answer a ping.");
  });

  test("a kind this server does not know is read as one it cannot place", () => {
    expect(DatastoreErrorsUtil.readKind("disk-on-fire")).toBe(
      InstallationHealthDatastoreErrorKind.Unknown,
    );
    expect(
      postgresDown({
        ...WRONG_PASSWORD,
        kind: "disk-on-fire" as InstallationHealthDatastoreErrorKind,
      })?.sentence,
    ).toBe(
      'PostgreSQL did not answer: password authentication failed for user "postgres".',
    );
  });

  test("every kind, datastore and install fills every placeholder of its words and fix", () => {
    const datastores: Array<{
      check: InstallationHealthCheck;
      id: InstallationHealthFindingId;
      down: Partial<InstallationHealthFacts>;
    }> = [
      {
        check: InstallationHealthCheck.Postgres,
        id: InstallationHealthFindingId.Postgres,
        down: { isPostgresConnected: false },
      },
      {
        check: InstallationHealthCheck.Clickhouse,
        id: InstallationHealthFindingId.Clickhouse,
        down: { isClickhouseConnected: false },
      },
      {
        check: InstallationHealthCheck.Valkey,
        id: InstallationHealthFindingId.Valkey,
        down: { isValkeyConnected: false },
      },
      {
        check: InstallationHealthCheck.QueueValkey,
        id: InstallationHealthFindingId.QueueValkey,
        down: { isQueueValkeySeparate: true, isQueueValkeyConnected: false },
      },
    ];

    for (const datastore of datastores) {
      for (const kind of Object.values(InstallationHealthDatastoreErrorKind)) {
        for (const installKind of Object.values(ServerInstallKind)) {
          const finding: InstallationHealthFinding | undefined = findingOf(
            datastore.id,
            {
              ...datastore.down,
              installKind: installKind,
              postgresPool: FULL_POOL,
              datastoreErrors: [
                { check: datastore.check, kind: kind, error: "it broke" },
              ],
            },
          );

          expect({
            check: datastore.check,
            kind,
            installKind,
            level: finding?.level,
            unfilled: `${finding?.sentence} ${finding?.fixSentence}`.includes(
              "{{",
            ),
          }).toEqual({
            check: datastore.check,
            kind,
            installKind,
            level: InstallationHealthLevel.Fix,
            unfilled: false,
          });
        }
      }
    }
  });

  test("each sentence is one, and each is listed for the Admin Dashboard's locales", () => {
    expect(new Set(INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES).size).toBe(
      INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES.length,
    );

    for (const words of Object.values(
      INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS,
    )) {
      expect(INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES).toContain(words);
      expect(words.endsWith(".")).toBe(true);
    }

    for (const sentence of INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES) {
      expect(sentence.endsWith(".")).toBe(true);
    }
  });

  test("the settings name config.env's settings on Docker Compose and Helm values on Kubernetes", () => {
    // config.env's names, and the Helm chart's dotted values.
    const composeNames: RegExp = /^[A-Z_, ]+$/;
    const helmValue: RegExp = /^[a-z][A-Za-z]*(\.[A-Za-z]+)+$/;

    for (const datastore of Object.values(InstallationHealthPingedDatastore)) {
      for (const kind of [
        InstallationHealthDatastoreErrorKind.Refused,
        InstallationHealthDatastoreErrorKind.Authentication,
        InstallationHealthDatastoreErrorKind.Tls,
        InstallationHealthDatastoreErrorKind.DatabaseMissing,
      ]) {
        const compose: string = DatastoreErrorsUtil.getSettings({
          datastore,
          kind,
          installKind: ServerInstallKind.DockerCompose,
        });
        const kubernetes: string = DatastoreErrorsUtil.getSettings({
          datastore,
          kind,
          installKind: ServerInstallKind.Kubernetes,
        });

        expect({
          datastore,
          kind,
          compose: composeNames.test(compose),
        }).toEqual({ datastore, kind, compose: true });
        expect({
          datastore,
          kind,
          kubernetes: kubernetes.split(", ").every((name: string): boolean => {
            return helmValue.test(name);
          }),
        }).toEqual({ datastore, kind, kubernetes: true });
      }
    }
  });
});

describe("OneUptime's pool, full as the check began and as it ended (#12767)", () => {
  test("is worth a look while PostgreSQL answers, with how many queries waited", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      InstallationHealthFindingId.PostgresPoolExhausted,
      {
        postgresPool: FULL_POOL,
        installKind: ServerInstallKind.Kubernetes,
      },
    );

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);
    expect(finding?.title).toBe("PostgreSQL connection pool");
    expect(finding?.sentence).toBe(
      "OneUptime's PostgreSQL pool was full as this check began and as it ended: all 50 connections this process may open were in use, and 4 queries waited for one.",
    );
    expect(finding?.fixSentence).toContain(
      "deployment.databaseMaxOpenConnections",
    );
  });

  test("says nothing of a burst - one wait, at the start or at the end - or while PostgreSQL does not answer", () => {
    expect(
      findingOf(InstallationHealthFindingId.PostgresPoolExhausted, {
        postgresPool: { ...FULL_POOL, waitingAtStart: 0 },
      }),
    ).toBeUndefined();
    expect(
      findingOf(InstallationHealthFindingId.PostgresPoolExhausted, {
        postgresPool: { ...FULL_POOL, waiting: 0 },
      }),
    ).toBeUndefined();
    expect(
      findingOf(InstallationHealthFindingId.PostgresPoolExhausted, {
        isPostgresConnected: false,
        postgresPool: FULL_POOL,
      }),
    ).toBeUndefined();
  });

  test("one query waiting is said as one", () => {
    expect(
      findingOf(InstallationHealthFindingId.PostgresPoolExhausted, {
        postgresPool: { ...FULL_POOL, waiting: 1 },
      })?.sentence,
    ).toContain("and 1 query waited for one.");
  });
});
