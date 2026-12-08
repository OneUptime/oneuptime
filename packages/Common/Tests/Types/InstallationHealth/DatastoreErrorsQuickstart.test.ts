import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  InstallationHealthCheck,
  InstallationHealthDatastoreError,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import DatastoreErrorsUtil, {
  INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES,
  INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES,
  INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES,
  INSTALLATION_HEALTH_POSTGRES_POOL_FIX,
  InstallationHealthDatastoreErrorKind,
  InstallationHealthDatastoreErrorVerdict,
  InstallationHealthPingedDatastore,
  InstallationHealthPostgresPool,
} from "../../../Types/InstallationHealth/DatastoreErrors";
import {
  InstallKindWords,
  getInstallKindWords,
} from "../../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * A DATASTORE THAT DID NOT ANSWER, IN THE STANDALONE QUICKSTART'S OWN WORDS
 * (#13059).
 *
 * The quickstart (compose.quickstart.yml) has no config.env, no npm start
 * and no Helm values: its settings go in the .env beside
 * compose.quickstart.yml, and docker compose -f compose.quickstart.yml up -d
 * applies them. Its datastores are its postgres, clickhouse and valkey
 * services, or ones of your own its .env points at. Every fix it shows for
 * a datastore that did not answer names its steps, with config.env's names
 * of the settings, which compose.quickstart.yml reads from its .env, while
 * Docker Compose, Kubernetes and a server that cannot tell read what they
 * read before.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

/*
 * What the quickstart has none of: config.env, npm, the full install's
 * compose files, profiles and diagnose.sh, Helm and kubectl, a bare docker
 * compose that does not name its file, and a Helm value's camelCase or
 * dotted path.
 */
const NOT_THE_QUICKSTARTS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

// A setting's name, as config.env and the quickstart's .env write it.
const SETTING_NAME: RegExp = /\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const COMPOSE_QUICKSTART: string = fs.readFileSync(
  path.join(REPOSITORY_ROOT, "compose.quickstart.yml"),
  "utf8",
);

const COMPOSE_QUICKSTART_LINES: Array<string> = COMPOSE_QUICKSTART.split(
  "\n",
).map((line: string): string => {
  return line.trim();
});

/*
 * Whether compose.quickstart.yml reads a setting from its .env: as
 * ${NAME:-default} or ${NAME}, or a name it gives alone (NAME: null), which
 * Compose fills from .env when .env sets it.
 */
const isReadByTheQuickstart: (name: string) => boolean = (
  name: string,
): boolean => {
  return (
    COMPOSE_QUICKSTART.includes(`\${${name}:`) ||
    COMPOSE_QUICKSTART.includes(`\${${name}}`) ||
    COMPOSE_QUICKSTART_LINES.includes(`${name}: null`)
  );
};

// Each datastore's name, as its finding's title says it.
const NAMES: Readonly<Record<InstallationHealthPingedDatastore, string>> = {
  [InstallationHealthPingedDatastore.Postgres]: "PostgreSQL",
  [InstallationHealthPingedDatastore.Clickhouse]: "ClickHouse",
  [InstallationHealthPingedDatastore.Valkey]: "Valkey",
  [InstallationHealthPingedDatastore.QueueValkey]: "Queue Valkey",
};

// The datastore's own fix, which a kind with none keeps, as the catalogue words it.
const OWN_FIX: string =
  "Check that it is running, and read its log for the reason.";

const FULL_POOL: InstallationHealthPostgresPool = {
  max: 50,
  total: 50,
  idle: 0,
  waitingAtStart: 3,
  waiting: 4,
};

// The kinds fixed with settings: each names its datastore's.
const KINDS_WITH_SETTINGS: ReadonlyArray<InstallationHealthDatastoreErrorKind> =
  [
    InstallationHealthDatastoreErrorKind.Refused,
    InstallationHealthDatastoreErrorKind.HostNotFound,
    InstallationHealthDatastoreErrorKind.Tls,
    InstallationHealthDatastoreErrorKind.Authentication,
    InstallationHealthDatastoreErrorKind.DatabaseMissing,
    InstallationHealthDatastoreErrorKind.DiskFull,
  ];

type DatastoreFix = {
  both: string;
  byInstallKind?: InstallKindWords | undefined;
};

// Every fix of a kind, and of too many clients by datastore.
const EVERY_FIX: ReadonlyArray<DatastoreFix> = [
  ...Object.values(INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES),
  ...Object.values(INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES),
].filter((fix: DatastoreFix | undefined): fix is DatastoreFix => {
  return Boolean(fix);
});

// What a datastore's finding says on an install, for a kind of error.
const verdictOn: (data: {
  datastore: InstallationHealthPingedDatastore;
  kind: InstallationHealthDatastoreErrorKind;
  installKind: ServerInstallKind | null | undefined;
}) => InstallationHealthDatastoreErrorVerdict | null = (data: {
  datastore: InstallationHealthPingedDatastore;
  kind: InstallationHealthDatastoreErrorKind;
  installKind: ServerInstallKind | null | undefined;
}): InstallationHealthDatastoreErrorVerdict | null => {
  return DatastoreErrorsUtil.getVerdict({
    datastore: data.datastore,
    name: NAMES[data.datastore],
    kind: data.kind,
    error: "it broke",
    installKind: data.installKind,
    unknownFix: OWN_FIX,
    pool: FULL_POOL,
  });
};

// The fix a datastore's finding says on an install, filled.
const fixSentenceOn: (data: {
  datastore: InstallationHealthPingedDatastore;
  kind: InstallationHealthDatastoreErrorKind;
  installKind: ServerInstallKind | null | undefined;
}) => string | null = (data: {
  datastore: InstallationHealthPingedDatastore;
  kind: InstallationHealthDatastoreErrorKind;
  installKind: ServerInstallKind | null | undefined;
}): string | null => {
  const verdict: InstallationHealthDatastoreErrorVerdict | null =
    verdictOn(data);

  return verdict ? fillTemplate(verdict.fix, verdict.values) : null;
};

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

const WRONG_PASSWORD: InstallationHealthDatastoreError = {
  check: InstallationHealthCheck.Postgres,
  kind: InstallationHealthDatastoreErrorKind.Authentication,
  code: "28P01",
  error: 'password authentication failed for user "postgres"',
};

describe("a datastore that did not answer, on the standalone quickstart (#13059)", () => {
  test("every fix, filled, names none of config.env, npm, Helm and kubectl, and leaves no placeholder", () => {
    for (const datastore of Object.values(InstallationHealthPingedDatastore)) {
      for (const kind of Object.values(InstallationHealthDatastoreErrorKind)) {
        const fix: string | null = fixSentenceOn({
          datastore,
          kind,
          installKind: QUICKSTART,
        });

        if (fix === null) {
          // Only PostgreSQL has OneUptime's pool.
          expect({ datastore, kind }).toEqual({
            datastore,
            kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
          });
          expect(datastore).not.toBe(
            InstallationHealthPingedDatastore.Postgres,
          );
          continue;
        }

        expect({
          datastore,
          kind,
          named: NOT_THE_QUICKSTARTS.exec(fix)?.[0],
          unfilled: fix.includes("{{"),
        }).toEqual({ datastore, kind, named: undefined, unfilled: false });
      }
    }
  });

  test("each fix whose steps differ by install names the quickstart's: its .env, and docker compose -f compose.quickstart.yml", () => {
    const ownSteps: Array<
      [InstallationHealthPingedDatastore, InstallationHealthDatastoreErrorKind]
    > = [
      ...[
        InstallationHealthDatastoreErrorKind.Refused,
        InstallationHealthDatastoreErrorKind.HostNotFound,
        InstallationHealthDatastoreErrorKind.Tls,
        InstallationHealthDatastoreErrorKind.Authentication,
        InstallationHealthDatastoreErrorKind.DatabaseMissing,
      ].flatMap(
        (
          kind: InstallationHealthDatastoreErrorKind,
        ): Array<
          [
            InstallationHealthPingedDatastore,
            InstallationHealthDatastoreErrorKind,
          ]
        > => {
          return Object.values(InstallationHealthPingedDatastore).map(
            (
              datastore: InstallationHealthPingedDatastore,
            ): [
              InstallationHealthPingedDatastore,
              InstallationHealthDatastoreErrorKind,
            ] => {
              return [datastore, kind];
            },
          );
        },
      ),
      [
        InstallationHealthPingedDatastore.Postgres,
        InstallationHealthDatastoreErrorKind.PoolExhausted,
      ],
      [
        InstallationHealthPingedDatastore.Postgres,
        InstallationHealthDatastoreErrorKind.TooManyConnections,
      ],
      [
        InstallationHealthPingedDatastore.Clickhouse,
        InstallationHealthDatastoreErrorKind.TooManyConnections,
      ],
    ];

    for (const [datastore, kind] of ownSteps) {
      const fix: string = fixSentenceOn({
        datastore,
        kind,
        installKind: QUICKSTART,
      })!;

      expect({ datastore, kind, fix }).toEqual({
        datastore,
        kind,
        fix: expect.stringContaining("in .env beside compose.quickstart.yml"),
      });
      expect({ datastore, kind, fix }).toEqual({
        datastore,
        kind,
        fix: expect.stringContaining(
          "run docker compose -f compose.quickstart.yml up -d",
        ),
      });
    }
  });

  test("a full disk reads as on Docker Compose: Docker keeps the quickstart's volumes on the server's disk too", () => {
    for (const datastore of Object.values(InstallationHealthPingedDatastore)) {
      const quickstart: string = DatastoreErrorsUtil.getFix({
        datastore,
        kind: InstallationHealthDatastoreErrorKind.DiskFull,
        installKind: QUICKSTART,
      });

      expect(quickstart).toBe(
        DatastoreErrorsUtil.getFix({
          datastore,
          kind: InstallationHealthDatastoreErrorKind.DiskFull,
          installKind: ServerInstallKind.DockerCompose,
        }),
      );
      expect(
        fixSentenceOn({
          datastore,
          kind: InstallationHealthDatastoreErrorKind.DiskFull,
          installKind: QUICKSTART,
        }),
      ).toBe(
        `Free space on this host's disk, where Docker keeps the ${NAMES[datastore]} volume (docker system df shows what Docker holds), and read its log for what it could not write.`,
      );
    }
  });

  test("each of its sentences has the placeholders of the words for both, is its own where the others have theirs, and is listed for the locales", () => {
    for (const fix of EVERY_FIX) {
      const quickstart: string = getInstallKindWords({
        installKind: QUICKSTART,
        both: fix.both,
        byInstallKind: fix.byInstallKind,
      });

      expect({
        both: fix.both,
        placeholders: getTemplatePlaceholders(quickstart).sort(),
      }).toEqual({
        both: fix.both,
        placeholders: getTemplatePlaceholders(fix.both).sort(),
      });
      // Never the words for both where it has words of each: those name config.env and the Helm values.
      expect({ both: fix.both, isBoth: quickstart === fix.both }).toEqual({
        both: fix.both,
        isBoth: !fix.byInstallKind,
      });
      expect({
        quickstart,
        named: NOT_THE_QUICKSTARTS.exec(quickstart)?.[0],
      }).toEqual({ quickstart, named: undefined });
      expect(quickstart.endsWith(".")).toBe(true);
      expect(INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES).toContain(
        quickstart,
      );
    }

    expect(new Set(INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES).size).toBe(
      INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES.length,
    );
  });

  test("the settings it names are config.env's names, each of which compose.quickstart.yml reads from its .env", () => {
    for (const datastore of Object.values(InstallationHealthPingedDatastore)) {
      for (const kind of KINDS_WITH_SETTINGS) {
        const quickstart: string = DatastoreErrorsUtil.getSettings({
          datastore,
          kind,
          installKind: QUICKSTART,
        });

        expect({ datastore, kind, quickstart }).toEqual({
          datastore,
          kind,
          quickstart: DatastoreErrorsUtil.getSettings({
            datastore,
            kind,
            installKind: ServerInstallKind.DockerCompose,
          }),
        });

        for (const name of quickstart.split(", ").filter(Boolean)) {
          expect({
            datastore,
            kind,
            name,
            read: isReadByTheQuickstart(name),
          }).toEqual({ datastore, kind, name, read: true });
        }
      }
    }

    // And the settings its own sentences name, such as POSTGRES_MAX_CONNECTIONS.
    const named: Array<string> = EVERY_FIX.flatMap(
      (fix: DatastoreFix): Array<string> => {
        return (
          getInstallKindWords({
            installKind: QUICKSTART,
            both: fix.both,
            byInstallKind: fix.byInstallKind,
          }).match(SETTING_NAME) || []
        );
      },
    );

    expect(named).toEqual(
      expect.arrayContaining([
        "DATABASE_MAX_OPEN_CONNECTIONS",
        "POSTGRES_MAX_CONNECTIONS",
        "CLICKHOUSE_MAX_CONCURRENT_QUERIES",
        "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
      ]),
    );

    for (const name of named) {
      expect({ name, read: isReadByTheQuickstart(name) }).toEqual({
        name,
        read: true,
      });
    }
  });

  test("its findings: a wrong password, PostgreSQL stopped, and OneUptime's pool full", () => {
    const wrongPassword: InstallationHealthFinding | undefined = findingOf(
      InstallationHealthFindingId.Postgres,
      {
        isPostgresConnected: false,
        installKind: QUICKSTART,
        datastoreErrors: [WRONG_PASSWORD],
      },
    );

    expect(wrongPassword?.level).toBe(InstallationHealthLevel.Fix);
    // The password reaches the app and the ingress through the server-secrets volume, read as they start.
    expect(wrongPassword?.fixSentence).toBe(
      "Set DATABASE_USERNAME, DATABASE_PASSWORD in .env beside compose.quickstart.yml to the user name and password PostgreSQL holds, then run docker compose -f compose.quickstart.yml up -d --force-recreate app ingress.",
    );

    expect(
      findingOf(InstallationHealthFindingId.Postgres, {
        isPostgresConnected: false,
        installKind: QUICKSTART,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.Postgres,
            kind: InstallationHealthDatastoreErrorKind.Refused,
            code: "ECONNREFUSED",
            error: "connect ECONNREFUSED 172.18.0.3:5432",
          },
        ],
      })?.fixSentence,
    ).toBe(
      "Start PostgreSQL with docker compose -f compose.quickstart.yml up -d, which starts every OneUptime container that has stopped. If it runs elsewhere, set DATABASE_HOST, DATABASE_PORT in .env beside compose.quickstart.yml to its address, then run docker compose -f compose.quickstart.yml up -d.",
    );

    // The pool full while PostgreSQL does not answer, and the catalogue's postgres-pool-exhausted.
    const poolFix: string = getInstallKindWords({
      installKind: QUICKSTART,
      both: INSTALLATION_HEALTH_POSTGRES_POOL_FIX.both,
      byInstallKind: INSTALLATION_HEALTH_POSTGRES_POOL_FIX.byInstallKind,
    });

    expect(poolFix).toBe(
      "Find what holds them: OneUptime Health's PostgreSQL lock waits and long transactions name the sessions in their way. If OneUptime needs more connections, raise DATABASE_MAX_OPEN_CONNECTIONS in .env beside compose.quickstart.yml, within PostgreSQL's max_connections (POSTGRES_MAX_CONNECTIONS), then run docker compose -f compose.quickstart.yml up -d.",
    );
    expect(
      findingOf(InstallationHealthFindingId.Postgres, {
        isPostgresConnected: false,
        installKind: QUICKSTART,
        postgresPool: FULL_POOL,
        datastoreErrors: [
          {
            check: InstallationHealthCheck.Postgres,
            kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
            error: "PostgreSQL did not answer within 3 seconds.",
          },
        ],
      })?.fixSentence,
    ).toBe(poolFix);
    expect(
      findingOf(InstallationHealthFindingId.PostgresPoolExhausted, {
        installKind: QUICKSTART,
        postgresPool: FULL_POOL,
      })?.fixSentence,
    ).toBe(poolFix);
  });

  test("every datastore's finding, for every kind, names none of the other installs' steps", () => {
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
        const finding: InstallationHealthFinding | undefined = findingOf(
          datastore.id,
          {
            ...datastore.down,
            installKind: QUICKSTART,
            postgresPool: FULL_POOL,
            datastoreErrors: [
              { check: datastore.check, kind: kind, error: "it broke" },
            ],
          },
        );
        const fix: string = finding?.fixSentence || "";

        expect({
          check: datastore.check,
          kind,
          level: finding?.level,
          named: NOT_THE_QUICKSTARTS.exec(fix)?.[0],
          unfilled: fix.includes("{{"),
        }).toEqual({
          check: datastore.check,
          kind,
          level: InstallationHealthLevel.Fix,
          named: undefined,
          unfilled: false,
        });
      }
    }
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose: config.env and npm start", () => {
    expect(
      fixSentenceOn({
        datastore: InstallationHealthPingedDatastore.Postgres,
        kind: InstallationHealthDatastoreErrorKind.Refused,
        installKind: ServerInstallKind.DockerCompose,
      }),
    ).toBe(
      "Start PostgreSQL with npm start, which starts every OneUptime container that has stopped. If it runs elsewhere, set DATABASE_HOST, DATABASE_PORT in config.env to its address, then run npm start.",
    );
    expect(
      fixSentenceOn({
        datastore: InstallationHealthPingedDatastore.Valkey,
        kind: InstallationHealthDatastoreErrorKind.Authentication,
        installKind: ServerInstallKind.DockerCompose,
      }),
    ).toBe(
      "Set VALKEY_USERNAME, VALKEY_PASSWORD in config.env to the user name and password Valkey holds, then run npm start.",
    );
    expect(
      fixSentenceOn({
        datastore: InstallationHealthPingedDatastore.Postgres,
        kind: InstallationHealthDatastoreErrorKind.TooManyConnections,
        installKind: ServerInstallKind.DockerCompose,
      }),
    ).toBe(
      "Raise PostgreSQL's max_connections with POSTGRES_MAX_CONNECTIONS in config.env, or lower the connections each OneUptime container opens with DATABASE_MAX_OPEN_CONNECTIONS, then run npm start.",
    );
    expect(
      fixSentenceOn({
        datastore: InstallationHealthPingedDatastore.Postgres,
        kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
        installKind: ServerInstallKind.DockerCompose,
      }),
    ).toBe(
      "Find what holds them: OneUptime Health's PostgreSQL lock waits and long transactions name the sessions in their way. If OneUptime needs more connections, raise DATABASE_MAX_OPEN_CONNECTIONS in config.env, within PostgreSQL's max_connections (POSTGRES_MAX_CONNECTIONS), then run npm start.",
    );
  });

  test("Kubernetes: the Helm values and kubectl", () => {
    expect(
      fixSentenceOn({
        datastore: InstallationHealthPingedDatastore.Clickhouse,
        kind: InstallationHealthDatastoreErrorKind.HostNotFound,
        installKind: ServerInstallKind.Kubernetes,
      }),
    ).toBe(
      "Set externalClickhouse.host, externalClickhouse.port in your Helm values to a host name that resolves, then run helm upgrade. For the ClickHouse the chart runs, check that its Service exists with kubectl get svc.",
    );
    expect(
      fixSentenceOn({
        datastore: InstallationHealthPingedDatastore.Valkey,
        kind: InstallationHealthDatastoreErrorKind.DiskFull,
        installKind: ServerInstallKind.Kubernetes,
      }),
    ).toBe(
      "Grow the Valkey volume: raise valkey.master.persistence.size in your Helm values, on a StorageClass that allows volume expansion, then run helm upgrade. Its log says what it could not write.",
    );
  });

  test("a server that cannot tell, or a caller that does not say: both installs' settings, each with where it is set", () => {
    for (const installKind of [ServerInstallKind.Unknown, undefined, null]) {
      expect(
        fixSentenceOn({
          datastore: InstallationHealthPingedDatastore.Postgres,
          kind: InstallationHealthDatastoreErrorKind.Authentication,
          installKind,
        }),
      ).toBe(
        "Set DATABASE_USERNAME, DATABASE_PASSWORD (config.env); postgresql.auth.postgresPassword, externalPostgres.username, externalPostgres.password, externalPostgres.existingSecret (Helm) to the user name and password PostgreSQL holds, and restart OneUptime.",
      );
      expect(
        fixSentenceOn({
          datastore: InstallationHealthPingedDatastore.Valkey,
          kind: InstallationHealthDatastoreErrorKind.DiskFull,
          installKind,
        }),
      ).toBe(
        "Free space on the disk Valkey writes to, or move it to a larger one, and read its log for what it could not write.",
      );
      expect(
        DatastoreErrorsUtil.getSettings({
          datastore: InstallationHealthPingedDatastore.Clickhouse,
          kind: InstallationHealthDatastoreErrorKind.DiskFull,
          installKind,
        }),
      ).toBe("clickhouse.persistence.size (Helm)");
    }

    for (const fix of EVERY_FIX) {
      for (const installKind of [ServerInstallKind.Unknown, undefined, null]) {
        expect(
          getInstallKindWords({
            installKind,
            both: fix.both,
            byInstallKind: fix.byInstallKind,
          }),
        ).toBe(fix.both);
      }
    }
  });
});
