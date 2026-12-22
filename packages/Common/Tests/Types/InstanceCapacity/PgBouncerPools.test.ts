import {
  INSTALLATION_HEALTH_PGBOUNCER_SENTENCES,
  InstanceCapacityPgBouncerReading,
  isPgBouncerNearLimit,
  isPostgresBehindPgBouncer,
  PGBOUNCER_WAIT_CRITICAL_MS,
  PGBOUNCER_WAIT_NEAR_LIMIT_MS,
} from "../../../Types/InstanceCapacity/PgBouncerPools";
import { describe, expect, test } from "@jest/globals";

/*
 * PostgreSQL's connections behind PgBouncer (#12913): whether OneUptime
 * reaches PostgreSQL through it, and when its pools are near their limit.
 */

const reading: (
  clientsWaiting: Array<number>,
  maxWaitMs: number,
) => InstanceCapacityPgBouncerReading = (
  clientsWaiting: Array<number>,
  maxWaitMs: number,
): InstanceCapacityPgBouncerReading => {
  return {
    clientsWaiting,
    maxWaitMs,
    serverConnections: 180,
    poolSize: 180,
  };
};

describe("whether OneUptime reaches PostgreSQL through PgBouncer", () => {
  test("the chart says so on every service it points at PgBouncer", () => {
    expect(isPostgresBehindPgBouncer({ DATABASE_POOLER: "pgbouncer" })).toBe(
      true,
    );
    expect(
      isPostgresBehindPgBouncer({
        DATABASE_POOLER: "pgbouncer",
        DATABASE_HOST: "ou-pgbouncer.oneuptime.svc.cluster.local",
      }),
    ).toBe(true);
  });

  test("Docker Compose points the app at it by its name", () => {
    expect(isPostgresBehindPgBouncer({ DATABASE_HOST: "pgbouncer" })).toBe(
      true,
    );
    expect(isPostgresBehindPgBouncer({ DATABASE_HOST: " PgBouncer " })).toBe(
      true,
    );
  });

  test("PostgreSQL reached directly, or a pooler that is not PgBouncer, is not", () => {
    expect(isPostgresBehindPgBouncer({})).toBe(false);
    expect(isPostgresBehindPgBouncer({ DATABASE_HOST: "postgres" })).toBe(
      false,
    );
    expect(
      isPostgresBehindPgBouncer({
        DATABASE_POOLER: "none",
        DATABASE_HOST: "pgbouncer",
      }),
    ).toBe(false);
  });
});

describe("when PgBouncer's pools are near their limit", () => {
  test("full pools with no client waiting are not", () => {
    expect(
      isPgBouncerNearLimit({
        reading: reading([0, 0], 0),
        wasNearLimit: false,
      }),
    ).toBe(false);
  });

  test("a client that has waited a second is", () => {
    expect(PGBOUNCER_WAIT_NEAR_LIMIT_MS).toBe(1000);
    expect(PGBOUNCER_WAIT_CRITICAL_MS).toBe(10 * 1000);
    expect(
      isPgBouncerNearLimit({
        reading: reading([0, 3], 1000),
        wasNearLimit: false,
      }),
    ).toBe(true);
    expect(
      isPgBouncerNearLimit({
        reading: reading([0, 3], 999),
        wasNearLimit: false,
      }),
    ).toBe(false);
  });

  test("clients waiting at both reads are, however briefly each waits", () => {
    expect(
      isPgBouncerNearLimit({
        reading: reading([2, 5], 300),
        wasNearLimit: false,
      }),
    ).toBe(true);
    expect(
      isPgBouncerNearLimit({ reading: reading([4], 300), wasNearLimit: false }),
    ).toBe(false);
  });

  test("once near, until no client waits at either read", () => {
    expect(
      isPgBouncerNearLimit({
        reading: reading([1, 0], 200),
        wasNearLimit: true,
      }),
    ).toBe(true);
    expect(
      isPgBouncerNearLimit({ reading: reading([0, 0], 0), wasNearLimit: true }),
    ).toBe(false);
  });
});

describe("OneUptime Health's fix behind PgBouncer", () => {
  test("never tells an install that runs PgBouncer to turn it on", () => {
    for (const sentence of INSTALLATION_HEALTH_PGBOUNCER_SENTENCES) {
      expect(sentence).not.toMatch(/enable pgbouncer|turn on pgbouncer/i);
      expect(sentence).not.toContain("pgbouncer.enabled");
      expect(sentence).not.toContain("--profile pgbouncer");
      expect(sentence.endsWith(".")).toBe(true);
    }
  });
});
