import SecurityEventConnectionRunService, {
  SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS,
} from "../../../Server/Services/SecurityEventConnectionRunService";
import OlderRowsPurge from "../../../Server/Utils/Retention/OlderRowsPurge";
import {
  SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES,
  isSecurityEventConnectionRunActive,
} from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import { describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * HOW LONG A SECURITY EVENT CONNECTION'S RUNS ARE KEPT (#12204).
 *
 * A connection gets a run every time it is polled - 288 a day at the
 * default five minutes - and every test, preview and import is one too.
 * They were kept for good, on every install. Now the daily purge by age
 * deletes those made more than 30 days ago, and never one still queued or
 * running. SecurityEventConnectionRunsPostgres.test.ts runs the purge on
 * Postgres; AddSecurityEventConnectionRunInFlightIndexMigration.test.ts
 * pins the index of the runs in flight.
 */

describe("a security event connection's runs", () => {
  test("are queued or running while in flight; a success, empty, partial or failed run is over", () => {
    expect([...SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES]).toEqual([
      "queued",
      "running",
    ]);

    expect(isSecurityEventConnectionRunActive("queued")).toBe(true);
    expect(isSecurityEventConnectionRunActive("running")).toBe(true);

    for (const status of ["success", "empty", "partial", "failed", "", "x"]) {
      expect([status, isSecurityEventConnectionRunActive(status)]).toEqual([
        status,
        false,
      ]);
    }

    expect(isSecurityEventConnectionRunActive(undefined)).toBe(false);
    expect(isSecurityEventConnectionRunActive(null)).toBe(false);
  });

  test("are kept 30 days by when each was made, on every install: the daily purge by age reads them", () => {
    expect(SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS).toBe(30);
    expect(SecurityEventConnectionRunService.hardDeleteItemByColumnName).toBe(
      "createdAt",
    );
    expect(SecurityEventConnectionRunService.hardDeleteItemsOlderThanDays).toBe(
      SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS,
    );

    // A test runs without billing, as a self-hosted server does.
    expect(OlderRowsPurge.isPurged(SecurityEventConnectionRunService)).toBe(
      true,
    );
    expect(OlderRowsPurge.getWindow(SecurityEventConnectionRunService)).toEqual(
      {
        columnName: "createdAt",
        days: SECURITY_EVENT_CONNECTION_RUN_RETENTION_IN_DAYS,
      },
    );
  });

  test("the purge by age leaves every run still in flight, however old", () => {
    const kept: Record<
      string,
      FindOperator<unknown>
    > = (SecurityEventConnectionRunService.getRowsPurgedByAge() ||
      {}) as Record<string, FindOperator<unknown>>;

    expect(Object.keys(kept)).toEqual(["status"]);
    expect(Object.values(kept["status"]!.objectLiteralParameters!)[0]).toEqual([
      ...SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES,
    ]);
  });
});
