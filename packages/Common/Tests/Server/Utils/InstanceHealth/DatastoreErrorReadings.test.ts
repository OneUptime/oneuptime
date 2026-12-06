import {
  CONNECTION_STRING_REPLACEMENT,
  DatastoreErrorReading,
  PostgresDoctorConnection,
  PostgresDoctorConnectionTimeoutError,
  getDatastoreErrorLine,
  isPostgresPoolFull,
  openPostgresDoctorConnection,
  readDatastoreError,
  scrubDatastoreErrorLine,
} from "../../../../Server/Utils/InstanceHealth/DatastoreErrorReadings";
import { Datastore } from "../../../../Server/Infrastructure/DatastoreFailure";
import { PostgresConnectionTarget } from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import { InstallationHealthDatastoreErrorKind } from "../../../../Types/InstallationHealth/DatastoreErrors";
import { afterEach, describe, expect, test } from "@jest/globals";
import net from "net";

/*
 * #12767: why a datastore did not answer the doctor - the kind of its
 * error, its code and its first line, without a connection string or a
 * secret - and the doctor's own connection to PostgreSQL, outside
 * OneUptime's pool, which tells a full pool from a PostgreSQL that does not
 * answer. A run against a real PostgreSQL is
 * DatastoreErrorReadingsPostgres.test.ts.
 */

function withCode(message: string, code: string): Error {
  return Object.assign(new Error(message), { code: code });
}

describe("why a ping failed (readDatastoreError)", () => {
  test("PostgreSQL's errors, as node-postgres throws them", () => {
    expect(
      readDatastoreError(
        Datastore.Postgres,
        withCode('password authentication failed for user "postgres"', "28P01"),
      ),
    ).toEqual({
      kind: InstallationHealthDatastoreErrorKind.Authentication,
      code: "28P01",
      // Its reason, not a password: the support bundle's scrubber read it as one.
      error: 'password authentication failed for user "postgres"',
    });

    const kinds: Array<[Error, InstallationHealthDatastoreErrorKind]> = [
      [
        withCode("sorry, too many clients already", "53300"),
        InstallationHealthDatastoreErrorKind.TooManyConnections,
      ],
      [
        withCode("the database system is starting up", "57P03"),
        InstallationHealthDatastoreErrorKind.Starting,
      ],
      [
        withCode(
          'could not extend file "base/16384/2619": No space left on device',
          "53100",
        ),
        InstallationHealthDatastoreErrorKind.DiskFull,
      ],
      [
        withCode('database "oneuptimedb" does not exist', "3D000"),
        InstallationHealthDatastoreErrorKind.DatabaseMissing,
      ],
      [
        withCode("getaddrinfo ENOTFOUND postgres", "ENOTFOUND"),
        InstallationHealthDatastoreErrorKind.HostNotFound,
      ],
      [
        new Error("self-signed certificate in certificate chain"),
        InstallationHealthDatastoreErrorKind.Tls,
      ],
    ];

    for (const [error, kind] of kinds) {
      expect({
        error: error.message,
        kind: readDatastoreError(Datastore.Postgres, error).kind,
      }).toEqual({ error: error.message, kind });
    }
  });

  test("a refused connection to a host with two addresses: Node's AggregateError, whose own message is empty", () => {
    // Its shape, as this package's TypeScript lib has no AggregateError type.
    const refused: Error = Object.assign(new Error(""), {
      name: "AggregateError",
      errors: [
        withCode("connect ECONNREFUSED 172.18.0.3:5432", "ECONNREFUSED"),
        withCode("connect ECONNREFUSED ::1:5432", "ECONNREFUSED"),
      ],
      code: "ECONNREFUSED",
    });

    expect(readDatastoreError(Datastore.Postgres, refused)).toEqual({
      kind: InstallationHealthDatastoreErrorKind.Refused,
      code: "ECONNREFUSED",
      error: "connect ECONNREFUSED 172.18.0.3:5432",
    });
  });

  test("ClickHouse's and Valkey's", () => {
    expect(
      readDatastoreError(
        Datastore.ClickHouse,
        Object.assign(
          new Error(
            "oneuptime: Authentication failed: password is incorrect, or there is no user with such name.",
          ),
          { code: "516", type: "AUTHENTICATION_FAILED" },
        ),
      ),
    ).toMatchObject({
      kind: InstallationHealthDatastoreErrorKind.Authentication,
      code: "AUTHENTICATION_FAILED",
    });
    expect(
      readDatastoreError(
        Datastore.ClickHouse,
        Object.assign(new Error("Too many simultaneous queries."), {
          code: "202",
          type: "TOO_MANY_SIMULTANEOUS_QUERIES",
        }),
      ).kind,
    ).toBe(InstallationHealthDatastoreErrorKind.TooManyConnections);
    expect(
      readDatastoreError(
        Datastore.ClickHouse,
        Object.assign(new Error("Database oneuptime does not exist."), {
          code: "81",
          type: "UNKNOWN_DATABASE",
        }),
      ).kind,
    ).toBe(InstallationHealthDatastoreErrorKind.DatabaseMissing);

    const valkey: Array<[string, InstallationHealthDatastoreErrorKind]> = [
      [
        "NOAUTH Authentication required.",
        InstallationHealthDatastoreErrorKind.Authentication,
      ],
      [
        "WRONGPASS invalid username-password pair or user is disabled.",
        InstallationHealthDatastoreErrorKind.Authentication,
      ],
      [
        "LOADING Valkey is loading the dataset in memory",
        InstallationHealthDatastoreErrorKind.Starting,
      ],
      [
        "MISCONF Valkey is configured to save RDB snapshots, but it's currently unable to persist to disk.",
        InstallationHealthDatastoreErrorKind.DiskFull,
      ],
    ];

    for (const [message, kind] of valkey) {
      const reading: DatastoreErrorReading = readDatastoreError(
        Datastore.Valkey,
        new Error(message),
      );

      expect({ message, kind: reading.kind, error: reading.error }).toEqual({
        message,
        kind,
        error: message,
      });
    }
  });

  test("an error none of these: Unknown, with its line", () => {
    expect(
      readDatastoreError(
        Datastore.ClickHouse,
        new Error("Unexpected end of JSON input\n    at JSON.parse"),
      ),
    ).toEqual({
      kind: InstallationHealthDatastoreErrorKind.Unknown,
      code: null,
      error: "Unexpected end of JSON input",
    });
    expect(
      readDatastoreError(Datastore.Valkey, "nothing at all"),
    ).toMatchObject({
      kind: InstallationHealthDatastoreErrorKind.Unknown,
      error: "nothing at all",
    });
  });
});

describe("an error's line holds no secret and no connection string", () => {
  test("a connection string is said as none at all, with its password and its options", () => {
    const line: string = getDatastoreErrorLine(
      new Error(
        "could not connect to postgres://oneuptime:hunter2@db.internal:5432/oneuptimedb?sslmode=require (timeout)",
      ),
    );

    expect(line).toBe(
      `could not connect to ${CONNECTION_STRING_REPLACEMENT} (timeout)`,
    );
    expect(line).not.toContain("hunter2");
    expect(line).not.toContain("postgres://");

    for (const url of [
      "redis://:hunter2@valkey:6379/0",
      "rediss://default:hunter2@valkey:6380",
      "clickhouse://oneuptime:hunter2@clickhouse:9000/oneuptime",
      "https://oneuptime:hunter2@clickhouse.example.com:8443",
    ]) {
      const scrubbed: string = scrubDatastoreErrorLine(
        `failed: ${url} refused`,
      );

      expect({ url, scrubbed }).toEqual({
        url,
        scrubbed: `failed: ${CONNECTION_STRING_REPLACEMENT} refused`,
      });
    }

    // A URL with no user is an address, and is said.
    expect(
      scrubDatastoreErrorLine("request to http://clickhouse:8123/ failed"),
    ).toBe("request to http://clickhouse:8123/ failed");
  });

  test("a password, a token or a key given as a setting, or as SQL's quoted literal", () => {
    expect(
      scrubDatastoreErrorLine(
        "bad options: host=db password=hunter2 token: abc123 api_key='k-123'",
      ),
    ).toBe("bad options: host=db password=*** token: *** api_key=***");
    expect(
      scrubDatastoreErrorLine("syntax error near PASSWORD 'hunter2'"),
    ).toBe("syntax error near PASSWORD ***");
    // Their reasons, which name a password but hold none, are said as they are.
    expect(
      scrubDatastoreErrorLine(
        'password authentication failed for user "postgres"',
      ),
    ).toBe('password authentication failed for user "postgres"');
    expect(
      scrubDatastoreErrorLine(
        "WRONGPASS invalid username-password pair or user is disabled.",
      ),
    ).toBe("WRONGPASS invalid username-password pair or user is disabled.");
  });

  test("its first line only, and at most 300 characters", () => {
    expect(
      getDatastoreErrorLine(new Error("\n  first line \nsecond line")),
    ).toBe("first line");

    const long: string = getDatastoreErrorLine(new Error("x".repeat(1000)));

    expect(long).toHaveLength(300);
    expect(long.endsWith("…")).toBe(true);
  });
});

describe("OneUptime's pool (isPostgresPoolFull)", () => {
  test("full when a query waits, or when as many are open as it may hold and none is idle", () => {
    expect(
      isPostgresPoolFull({ max: 50, total: 50, idle: 0, waiting: 3 }),
    ).toBe(true);
    expect(
      isPostgresPoolFull({ max: 50, total: 50, idle: 0, waiting: 0 }),
    ).toBe(true);
    expect(
      isPostgresPoolFull({ max: null, total: 12, idle: 0, waiting: 1 }),
    ).toBe(true);
  });

  test("not full with room, an idle connection, or nothing read", () => {
    expect(
      isPostgresPoolFull({ max: 50, total: 49, idle: 0, waiting: 0 }),
    ).toBe(false);
    expect(
      isPostgresPoolFull({ max: 50, total: 50, idle: 1, waiting: 0 }),
    ).toBe(false);
    expect(
      isPostgresPoolFull({ max: null, total: 50, idle: 0, waiting: 0 }),
    ).toBe(false);
    expect(isPostgresPoolFull(null)).toBe(false);
  });
});

describe("the doctor's own connection (openPostgresDoctorConnection)", () => {
  const servers: Array<net.Server> = [];

  afterEach(async () => {
    for (const server of servers.splice(0)) {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    }
  });

  // A port nothing listens on: one a server had, and let go.
  const closedPort: () => Promise<number> = async (): Promise<number> => {
    const server: net.Server = net.createServer();

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    const port: number = (server.address() as net.AddressInfo).port;

    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });

    return port;
  };

  const target: (port: number) => PostgresConnectionTarget = (
    port: number,
  ): PostgresConnectionTarget => {
    return {
      host: "127.0.0.1",
      port: port,
      user: "oneuptime",
      password: "not-a-real-password",
      database: "oneuptimedb",
    };
  };

  test("nothing listening: it throws the refusal, which reads as one", async () => {
    let thrown: unknown = null;

    try {
      await openPostgresDoctorConnection({
        timeoutInMs: 2000,
        closeAfterInMs: 5000,
        target: target(await closedPort()),
      });
    } catch (err) {
      thrown = err;
    }

    expect(readDatastoreError(Datastore.Postgres, thrown).kind).toBe(
      InstallationHealthDatastoreErrorKind.Refused,
    );
  });

  test("a server that takes the connection and never answers: it gives up in its time, says so, and lets the connection go", async () => {
    let letGo: Promise<void> = Promise.resolve();
    const server: net.Server = net.createServer((socket: net.Socket) => {
      // Takes the connection, reads what it is sent, and says nothing.
      letGo = new Promise<void>((resolve: () => void) => {
        socket.once("close", () => {
          resolve();
        });
      });
      socket.resume();
    });

    servers.push(server);
    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    const startedAt: number = Date.now();
    let thrown: unknown = null;
    let connection: PostgresDoctorConnection | null = null;

    try {
      connection = await openPostgresDoctorConnection({
        timeoutInMs: 300,
        closeAfterInMs: 5000,
        target: target((server.address() as net.AddressInfo).port),
      });
    } catch (err) {
      thrown = err;
    }

    expect(connection).toBeNull();
    expect(thrown).toBeInstanceOf(PostgresDoctorConnectionTimeoutError);
    expect(Date.now() - startedAt).toBeLessThan(2000);

    // The doctor's side closes the connection: the server sees it go.
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;
    const outcome: string = await Promise.race([
      letGo.then((): string => {
        return "closed";
      }),
      new Promise<string>((resolve: (value: string) => void) => {
        timer = setTimeout(() => {
          resolve("still open");
        }, 3000);
      }),
    ]);

    clearTimeout(timer);
    expect(outcome).toBe("closed");
  });
});
