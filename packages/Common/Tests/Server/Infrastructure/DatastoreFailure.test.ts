import DatastoreFailures, {
  Datastore,
  DatastoreFailure,
  DatastoreFailureKind,
} from "../../../Server/Infrastructure/DatastoreFailure";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import { describe, expect, test } from "@jest/globals";

/*
 * #12920: a datastore that is still starting, one that is not there, one
 * reached with a wrong password and one that needs TLS all looked the same
 * as the App started. Each failed attempt is now sorted into what it is, from
 * the errors the drivers really throw, and comes with the setting to check.
 */

function socketError(code: string, message?: string): Error {
  return Object.assign(new Error(message || `connect ${code} 10.0.0.5:5432`), {
    code: code,
  });
}

function classify(datastore: Datastore, error: unknown): DatastoreFailure {
  return DatastoreFailures.classify(datastore, error);
}

describe("DatastoreFailures.classify", () => {
  describe("a socket that could not connect, for every datastore", () => {
    for (const datastore of [
      Datastore.Postgres,
      Datastore.Valkey,
      Datastore.ClickHouse,
    ]) {
      test(`${datastore}: refused, unknown host, timed out, unreachable`, () => {
        expect(classify(datastore, socketError("ECONNREFUSED"))).toEqual({
          kind: DatastoreFailureKind.Refused,
          reason: "connection refused",
          code: "ECONNREFUSED",
        });
        expect(classify(datastore, socketError("ENOTFOUND"))).toEqual({
          kind: DatastoreFailureKind.HostNotFound,
          reason: "host name not found",
          code: "ENOTFOUND",
        });
        expect(classify(datastore, socketError("EAI_AGAIN")).kind).toBe(
          DatastoreFailureKind.HostNotFound,
        );
        expect(classify(datastore, socketError("ETIMEDOUT"))).toEqual({
          kind: DatastoreFailureKind.Unreachable,
          reason: "connection timed out",
          code: "ETIMEDOUT",
        });
        expect(classify(datastore, socketError("EHOSTUNREACH")).reason).toBe(
          "host unreachable",
        );
      });
    }

    test("an AggregateError, as Node throws for a host with an IPv4 and an IPv6 address", () => {
      const aggregate: Error = Object.assign(new Error(""), {
        errors: [socketError("ECONNREFUSED"), socketError("ECONNREFUSED")],
      });

      expect(classify(Datastore.Postgres, aggregate).kind).toBe(
        DatastoreFailureKind.Refused,
      );
    });

    test("a certificate the client does not trust is TLS", () => {
      expect(
        classify(
          Datastore.Postgres,
          socketError(
            "SELF_SIGNED_CERT_IN_CHAIN",
            "self-signed certificate in certificate chain",
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Tls,
        reason: "TLS failed",
        code: "SELF_SIGNED_CERT_IN_CHAIN",
      });
      expect(
        classify(
          Datastore.Postgres,
          new Error("The server does not support SSL connections"),
        ).kind,
      ).toBe(DatastoreFailureKind.Tls);
    });
  });

  describe("PostgreSQL", () => {
    function pgError(code: string, message: string): Error {
      return Object.assign(new Error(message), { code: code });
    }

    test("a wrong password, a missing database, too many connections, still starting", () => {
      expect(
        classify(
          Datastore.Postgres,
          pgError(
            "28P01",
            'password authentication failed for user "postgres"',
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Authentication,
        reason: "authentication failed",
        code: "28P01",
      });
      expect(
        classify(
          Datastore.Postgres,
          pgError("3D000", 'database "oneuptimedb" does not exist'),
        ).kind,
      ).toBe(DatastoreFailureKind.DatabaseMissing);
      expect(
        classify(
          Datastore.Postgres,
          pgError("53300", "sorry, too many clients already"),
        ).kind,
      ).toBe(DatastoreFailureKind.TooManyConnections);
      expect(
        classify(
          Datastore.Postgres,
          pgError("57P03", "the database system is starting up"),
        ).kind,
      ).toBe(DatastoreFailureKind.Starting);
    });

    test("a disk that is full (#12767)", () => {
      expect(
        classify(
          Datastore.Postgres,
          pgError(
            "53100",
            'could not extend file "base/16384/2619": No space left on device',
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.DiskFull,
        reason: "disk full",
        code: "53100",
      });
      expect(
        classify(
          Datastore.Postgres,
          new Error(
            'could not write to file "pg_wal/xlogtemp.27": No space left on device',
          ),
        ).kind,
      ).toBe(DatastoreFailureKind.DiskFull);
    });

    test("pg_hba.conf turning the client away is told apart from a wrong role", () => {
      expect(
        classify(
          Datastore.Postgres,
          pgError(
            "28000",
            'no pg_hba.conf entry for host "10.0.0.7", user "postgres", database "oneuptimedb", no encryption',
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Authentication,
        reason: "not allowed by pg_hba.conf",
        code: "28000",
      });
    });

    test("PgBouncer's errors, which all come as class 08", () => {
      expect(
        classify(
          Datastore.Postgres,
          pgError(
            "08P01",
            "server login has been failing, try again later (server_login_retry)",
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Unreachable,
        reason: "PgBouncer cannot reach PostgreSQL",
        code: "08P01",
      });
      expect(
        classify(
          Datastore.Postgres,
          pgError("08P01", "password authentication failed"),
        ).kind,
      ).toBe(DatastoreFailureKind.Authentication);
      expect(
        classify(
          Datastore.Postgres,
          pgError("08P01", "no more connections allowed (max_client_conn)"),
        ).kind,
      ).toBe(DatastoreFailureKind.TooManyConnections);
    });

    test("TypeORM's driverError is read", () => {
      const wrapped: Error = Object.assign(new Error("query failed"), {
        driverError: pgError("28P01", "password authentication failed"),
      });

      expect(classify(Datastore.Postgres, wrapped).kind).toBe(
        DatastoreFailureKind.Authentication,
      );
    });

    test("node-postgres' own timeout and a dropped connection", () => {
      expect(
        classify(
          Datastore.Postgres,
          new Error("Connection terminated due to connection timeout"),
        ).kind,
      ).toBe(DatastoreFailureKind.Unreachable);
      expect(
        classify(
          Datastore.Postgres,
          new Error("Connection terminated unexpectedly"),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Unreachable,
        reason: "connection closed",
        code: null,
      });
    });

    test("a failed migration is no datastore that is away: Unknown", () => {
      const failure: DatastoreFailure = classify(
        Datastore.Postgres,
        pgError("42703", 'column "archivedAt" does not exist'),
      );

      expect(failure.kind).toBe(DatastoreFailureKind.Unknown);
      expect(DatastoreFailures.isWorthWaitingFor(failure)).toBe(false);
      expect(failure.reason).toBe(
        'unexpected error: column "archivedAt" does not exist',
      );
    });
  });

  describe("Valkey", () => {
    test("a wrong password (WRONGPASS) and none at all (NOAUTH)", () => {
      expect(
        classify(
          Datastore.Valkey,
          new Error(
            "WRONGPASS invalid username-password pair or user is disabled.",
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Authentication,
        reason: "authentication failed",
        code: "WRONGPASS",
      });
      expect(
        classify(Datastore.Valkey, new Error("NOAUTH Authentication required."))
          .code,
      ).toBe("NOAUTH");
    });

    test("unable to save to its disk: MISCONF, which it answers PING with too (#12767)", () => {
      expect(
        classify(
          Datastore.Valkey,
          new Error(
            "MISCONF Valkey is configured to save RDB snapshots, but it's currently unable to persist to disk. Commands that may modify the data set are disabled.",
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.DiskFull,
        reason: "it cannot save to disk",
        code: "MISCONF",
      });
    });

    test("loading its data, out of clients, no Sentinel", () => {
      expect(
        classify(
          Datastore.Valkey,
          new Error("LOADING Valkey is loading the dataset in memory"),
        ).kind,
      ).toBe(DatastoreFailureKind.Starting);
      expect(
        classify(
          Datastore.Valkey,
          new Error("ERR max number of clients reached"),
        ).kind,
      ).toBe(DatastoreFailureKind.TooManyConnections);
      expect(
        classify(
          Datastore.Valkey,
          new Error(
            "All sentinels are unreachable. Retrying from scratch after 10ms.",
          ),
        ).reason,
      ).toBe("no Sentinel answers");
    });
  });

  describe("ClickHouse", () => {
    function clickhouseError(code: string, type: string): Error {
      return Object.assign(
        new Error(`Code: ${code}. DB::Exception: something. (${type})`),
        { code: code, type: type },
      );
    }

    test("its error codes, named by their type", () => {
      expect(
        classify(
          Datastore.ClickHouse,
          clickhouseError("516", "AUTHENTICATION_FAILED"),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Authentication,
        reason: "authentication failed",
        code: "AUTHENTICATION_FAILED",
      });
      expect(
        classify(
          Datastore.ClickHouse,
          clickhouseError("81", "UNKNOWN_DATABASE"),
        ).kind,
      ).toBe(DatastoreFailureKind.DatabaseMissing);
      expect(
        classify(Datastore.ClickHouse, clickhouseError("225", "NO_ZOOKEEPER")),
      ).toEqual({
        kind: DatastoreFailureKind.Starting,
        reason: "its Keeper is not ready",
        code: "NO_ZOOKEEPER",
      });
      // Its disk full (#12767).
      expect(
        classify(
          Datastore.ClickHouse,
          clickhouseError("243", "NOT_ENOUGH_SPACE"),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.DiskFull,
        reason: "disk full",
        code: "NOT_ENOUGH_SPACE",
      });
    });

    test("its error codes in a message, when the error carries none", () => {
      expect(
        classify(
          Datastore.ClickHouse,
          new Error(
            "Code: 516. DB::Exception: oneuptime: Authentication failed: password is incorrect, or there is no user with such name. (AUTHENTICATION_FAILED) (version 25.3.2.39 (official build))",
          ),
        ),
      ).toEqual({
        kind: DatastoreFailureKind.Authentication,
        reason: "authentication failed",
        code: "AUTHENTICATION_FAILED",
      });
    });

    test("a ping that failed: the reason is the cause of 'not connected'", () => {
      const notConnected: Error = Object.assign(
        new DatabaseNotConnectedException(
          "Clickhouse Database is not connected",
        ),
        { cause: socketError("ECONNREFUSED") },
      );

      expect(classify(Datastore.ClickHouse, notConnected).kind).toBe(
        DatastoreFailureKind.Refused,
      );
    });

    test("the client's own request timeout", () => {
      expect(
        classify(Datastore.ClickHouse, new Error("Timeout error.")).reason,
      ).toBe("no answer in time");
    });

    test("a SQLSTATE-looking code is not read as ClickHouse's, nor the reverse", () => {
      // 81 is UNKNOWN_DATABASE in ClickHouse, and nothing in PostgreSQL.
      expect(
        classify(
          Datastore.Postgres,
          Object.assign(new Error("x"), { code: "81" }),
        ).kind,
      ).toBe(DatastoreFailureKind.Unknown);
    });
  });

  test("an unknown failure's message is kept, on one line and without sentence breaks", () => {
    const failure: DatastoreFailure = classify(
      Datastore.Valkey,
      new Error("Something odd. Another sentence.\nstack line"),
    );

    expect(failure).toEqual({
      kind: DatastoreFailureKind.Unknown,
      reason: "unexpected error: Something odd; Another sentence",
      code: null,
    });
  });

  test("something that is not an error at all", () => {
    expect(classify(Datastore.Postgres, "boom")).toEqual({
      kind: DatastoreFailureKind.Unknown,
      reason: "unexpected error: boom",
      code: null,
    });
  });
});

describe("DatastoreFailures.describe and getHint", () => {
  test("the reason with its code", () => {
    expect(
      DatastoreFailures.describe({
        kind: DatastoreFailureKind.Authentication,
        reason: "authentication failed",
        code: "WRONGPASS",
      }),
    ).toBe("authentication failed (WRONGPASS)");
  });

  test("each authentication hint names the password setting, in config.env and in the Helm chart", () => {
    expect(
      DatastoreFailures.getHint(
        Datastore.Valkey,
        DatastoreFailureKind.Authentication,
      ),
    ).toBe(
      "Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).",
    );
    expect(
      DatastoreFailures.getHint(
        Datastore.Postgres,
        DatastoreFailureKind.Authentication,
      ),
    ).toContain("DATABASE_PASSWORD in config.env");
    expect(
      DatastoreFailures.getHint(
        Datastore.ClickHouse,
        DatastoreFailureKind.Authentication,
      ),
    ).toContain("CLICKHOUSE_PASSWORD in config.env");
  });

  test("the ClickHouse read replica's hints name its own settings", () => {
    expect(
      DatastoreFailures.getHint(
        Datastore.ClickHouse,
        DatastoreFailureKind.Refused,
        { isReadReplica: true },
      ),
    ).toContain("CLICKHOUSE_READ_HOST");
  });

  test("Valkey through Sentinel names the Sentinel settings", () => {
    expect(
      DatastoreFailures.getHint(
        Datastore.Valkey,
        DatastoreFailureKind.Refused,
        { isSentinel: true },
      ),
    ).toContain("VALKEY_SENTINELS");
  });

  test("nothing to check while it starts, or for a failure that cannot be placed", () => {
    for (const datastore of [
      Datastore.Postgres,
      Datastore.Valkey,
      Datastore.ClickHouse,
    ]) {
      expect(
        DatastoreFailures.getHint(datastore, DatastoreFailureKind.Starting),
      ).toBe("");
      expect(
        DatastoreFailures.getHint(datastore, DatastoreFailureKind.Unknown),
      ).toBe("");
    }
  });

  test("each hint is one sentence that starts with 'Check', as npm run doctor and diagnose.sh read it", () => {
    for (const datastore of [
      Datastore.Postgres,
      Datastore.Valkey,
      Datastore.ClickHouse,
    ]) {
      for (const options of [
        {},
        { isReadReplica: true },
        { isSentinel: true },
      ]) {
        for (const kind of Object.values(DatastoreFailureKind)) {
          const hint: string = DatastoreFailures.getHint(
            datastore,
            kind,
            options,
          );
          const shape: Record<string, unknown> = {
            datastore,
            kind,
            options,
            startsWithCheck: !hint || hint.startsWith("Check "),
            endsWithItsOnlySentenceBreak:
              !hint || (hint.endsWith(".") && !hint.includes(". ")),
          };

          expect(shape).toEqual({
            datastore,
            kind,
            options,
            startsWithCheck: true,
            endsWithItsOnlySentenceBreak: true,
          });
        }
      }
    }
  });

  test("distinguishes transient startup waits from misconfigurations and disk/unknown failures", () => {
    for (const kind of [
      DatastoreFailureKind.Starting,
      DatastoreFailureKind.Refused,
      DatastoreFailureKind.Unreachable,
      DatastoreFailureKind.HostNotFound,
      DatastoreFailureKind.TooManyConnections,
    ]) {
      expect(
        DatastoreFailures.isTransientStartupFailure({
          kind,
          reason: "test",
          code: null,
        }),
      ).toBe(true);
    }

    for (const kind of [
      DatastoreFailureKind.Authentication,
      DatastoreFailureKind.Tls,
      DatastoreFailureKind.DatabaseMissing,
      DatastoreFailureKind.DiskFull,
      DatastoreFailureKind.Unknown,
    ]) {
      expect(
        DatastoreFailures.isTransientStartupFailure({
          kind,
          reason: "test",
          code: null,
        }),
      ).toBe(false);
    }
  });
});
