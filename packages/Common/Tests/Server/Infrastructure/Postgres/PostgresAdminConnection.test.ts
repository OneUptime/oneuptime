import PostgresAdminConnection, {
  DEFAULT_APPLICATION_NAME,
  PostgresConnectionTarget,
} from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import { describe, expect, test } from "@jest/globals";
import { ClientConfig } from "pg";

/*
 * How a connection of its own to OneUptime's PostgreSQL server is opened
 * (PostgresAdminConnection.getClientConfig): the backups' as it always was -
 * named "oneuptime-backup", waiting as long as a statement takes - and a use
 * that says how to name it and how long its client waits gets that, as the
 * ShownImages:RecordMissedDuringUpgrade job's read of a whole table does
 * (#11554).
 */

const TARGET: PostgresConnectionTarget = {
  host: "postgres.example",
  port: 5432,
  user: "postgres",
  password: "secret",
  database: "oneuptimedb",
};

describe("PostgresAdminConnection.getClientConfig", () => {
  test("a backup's connection, as before: its name, and no wait of the client's own", () => {
    const config: ClientConfig =
      PostgresAdminConnection.getClientConfig(TARGET);

    expect(config).toEqual({
      host: "postgres.example",
      port: 5432,
      user: "postgres",
      password: "secret",
      database: "oneuptimedb",
      application_name: "oneuptime-backup",
      connectionTimeoutMillis: 30000,
    });
    expect(DEFAULT_APPLICATION_NAME).toBe("oneuptime-backup");
    expect(config).not.toHaveProperty("query_timeout");
  });

  test("a use's own name, and its client's wait for a statement", () => {
    expect(
      PostgresAdminConnection.getClientConfig(TARGET, {
        applicationName: "oneuptime-shown-images",
        queryTimeoutInMs: 1815000.7,
      }),
    ).toMatchObject({
      application_name: "oneuptime-shown-images",
      query_timeout: 1815000,
    });
  });

  test("a wait that is no positive number is no wait", () => {
    for (const queryTimeoutInMs of [0, -1, Number.NaN, Infinity]) {
      expect(
        PostgresAdminConnection.getClientConfig(TARGET, {
          queryTimeoutInMs: queryTimeoutInMs,
        }),
      ).not.toHaveProperty("query_timeout");
    }
  });

  test("TLS as the app's pool has it", () => {
    expect(
      PostgresAdminConnection.getClientConfig({
        ...TARGET,
        ssl: { rejectUnauthorized: true, ca: "ca" },
      }).ssl,
    ).toEqual({ rejectUnauthorized: true, ca: "ca" });
  });
});
