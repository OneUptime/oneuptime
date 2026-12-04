import {
  POSTGRES_CONNECTION_COUNTS_SQL,
  POSTGRES_WRAPAROUND_AGES_SQL,
  PostgresQuery,
  readPostgresConnectionCounts,
  readPostgresWraparoundAges,
} from "../../../../Server/Utils/InstanceHealth/PostgresReadings";
import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * WHAT ONEUPTIME READS OF ITS POSTGRESQL, ONE WAY EVERYWHERE (#12770): the
 * doctor, Health > Capacity, the master admins' alerts and the Enterprise
 * check ask these, so they count connections and wraparound alike.
 */

// A query that answers `rows` to every statement, and keeps them.
const answering: (rows: unknown) => Mock<PostgresQuery> = (
  rows: unknown,
): Mock<PostgresQuery> => {
  return jest.fn<PostgresQuery>(async (): Promise<unknown> => {
    return rows;
  });
};

describe("PostgreSQL's connections", () => {
  test("are every role's backends, which pg_stat_activity masks from a role without pg_read_all_stats", async () => {
    /*
     * OneUptime holds 25 connections, and the managed service's monitoring
     * and replication roles 20 more, whose backend type pg_stat_activity
     * masks: numbackends counts all 45.
     */
    const query: Mock<PostgresQuery> = answering([
      { max_connections: 100, reserved_connections: 3, backends: "45" },
    ]);

    expect(await readPostgresConnectionCounts(query)).toEqual({
      maxConnections: 100,
      reservedConnections: 3,
      usableConnections: 97,
      backends: 45,
    });

    const sql: string = String(query.mock.calls[0]![0]);

    expect(sql).toBe(POSTGRES_CONNECTION_COUNTS_SQL);
    expect(sql).toContain("sum(numbackends)");
    expect(sql).toContain("FROM pg_stat_database");
    // No count by backend type, which another role's masked backends drop out of.
    expect(sql).not.toContain("backend_type");
    expect(sql).not.toContain("pg_stat_activity");
  });

  test("are a share of what a role that is not a superuser can open", async () => {
    // A managed service that keeps 3 slots for superusers and, on 16, 10 for its own roles.
    const query: Mock<PostgresQuery> = answering([
      { max_connections: "100", reserved_connections: "13", backends: "80" },
    ]);

    const counts: Awaited<ReturnType<typeof readPostgresConnectionCounts>> =
      await readPostgresConnectionCounts(query);

    expect(counts.usableConnections).toBe(87);
    expect((counts.backends! / counts.usableConnections!) * 100).toBeCloseTo(
      91.95,
      1,
    );

    const sql: string = String(query.mock.calls[0]![0]);

    expect(sql).toContain("'superuser_reserved_connections'");
    // From PostgreSQL 16; before, the setting is not there and counts as none.
    expect(sql).toContain(
      "COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0)",
    );
  });

  test("leave at least one connection to share, however many are reserved", async () => {
    expect(
      await readPostgresConnectionCounts(
        answering([
          { max_connections: "5", reserved_connections: "8", backends: "2" },
        ]),
      ),
    ).toMatchObject({ usableConnections: 1 });
  });

  test("say what could not be read as null, never as none", async () => {
    expect(
      await readPostgresConnectionCounts(
        answering([
          { max_connections: null, reserved_connections: null, backends: "" },
        ]),
      ),
    ).toEqual({
      maxConnections: null,
      reservedConnections: 0,
      usableConnections: null,
      backends: null,
    });

    expect(await readPostgresConnectionCounts(answering(undefined))).toEqual({
      maxConnections: null,
      reservedConnections: 0,
      usableConnections: null,
      backends: null,
    });
  });

  test("throw what the query throws, for the caller to say why", async () => {
    await expect(
      readPostgresConnectionCounts(async (): Promise<unknown> => {
        throw new Error("permission denied for table pg_settings");
      }),
    ).rejects.toThrow("permission denied for table pg_settings");
  });
});

describe("PostgreSQL's wraparound", () => {
  test("is read by transaction ID and by multixact ID age", async () => {
    const query: Mock<PostgresQuery> = answering([
      { max_xid_age: "1000", max_mxid_age: "1610612736" },
    ]);

    expect(await readPostgresWraparoundAges(query)).toEqual({
      transactionIdAge: 1000,
      multiXactIdAge: 1610612736,
    });

    const sql: string = String(query.mock.calls[0]![0]);

    expect(sql).toBe(POSTGRES_WRAPAROUND_AGES_SQL);
    expect(sql).toContain("max(age(datfrozenxid))");
    expect(sql).toContain("max(mxid_age(datminmxid))");
  });

  test("an age that could not be read is null", async () => {
    expect(
      await readPostgresWraparoundAges(
        answering([{ max_xid_age: null, max_mxid_age: "x" }]),
      ),
    ).toEqual({ transactionIdAge: null, multiXactIdAge: null });
  });
});
