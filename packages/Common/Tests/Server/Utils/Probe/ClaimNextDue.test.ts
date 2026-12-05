import {
  NEXT_DUE_FIRST_RULE_PARAMETER,
  NEXT_DUE_ROWS_READ,
  getClaimNextDueParameters,
  getClaimNextDueStatement,
  readClaimNextDue,
} from "../../../../Server/Utils/Probe/ClaimNextDue";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * The statement that reads when a probe's next row comes due, after a claim
 * that found nothing (OneUptime issue #12300). Run on Postgres by
 * ProbeClaimNextDuePostgres.
 */

const WHITESPACE: RegExp = /\s+/g;

function flat(sql: string): string {
  return sql.replace(WHITESPACE, " ").trim();
}

describe("ClaimNextDue", () => {
  test("per source: the upcoming rows in due order, at most $3 of them, judged by the rule, the first claimable kept, else the $3-th row's", () => {
    const sql: string = flat(
      getClaimNextDueStatement({
        due: `vc."nextCollectionAt"`,
        sources: [
          {
            from: `"VMwareVCenter" vc INNER JOIN "Project" p ON vc."projectId" = p."_id"`,
            where: `vc."collectionProbeId" = $1`,
          },
        ],
        claimable: `vc."deletedAt" IS NULL AND p."isBlocked" = $4`,
      }),
    );

    expect(sql).toBe(
      flat(`
      SELECT MIN("first"."dueAt") AS "nextDueAt"
      FROM ( (
          SELECT COALESCE(
            (
              SELECT "upcoming"."dueAt"
              FROM (
                SELECT vc."nextCollectionAt" AS "dueAt",
                  (vc."deletedAt" IS NULL AND p."isBlocked" = $4) IS TRUE AS "isClaimable"
                FROM "VMwareVCenter" vc INNER JOIN "Project" p ON vc."projectId" = p."_id"
                WHERE vc."collectionProbeId" = $1
                  AND vc."nextCollectionAt" > $2
                ORDER BY vc."nextCollectionAt" ASC
                LIMIT $3
              ) AS "upcoming"
              WHERE "upcoming"."isClaimable"
              ORDER BY "upcoming"."dueAt" ASC
              LIMIT 1
            ),
            (
              SELECT vc."nextCollectionAt"
              FROM "VMwareVCenter" vc INNER JOIN "Project" p ON vc."projectId" = p."_id"
              WHERE vc."collectionProbeId" = $1
                AND vc."nextCollectionAt" > $2
              ORDER BY vc."nextCollectionAt" ASC
              OFFSET ($3::integer - 1)
              LIMIT 1
            )
          ) AS "dueAt"
        ) ) AS "first"
    `),
    );
    // Read-only: nothing is locked or written.
    expect(sql).not.toContain("FOR ");
    expect(sql).not.toContain("UPDATE");
  });

  test("two sources are each read on their own and the earlier answer kept", () => {
    const sql: string = flat(
      getClaimNextDueStatement({
        due: `ck."nextApiCheckAt"`,
        sources: [
          { from: `"OpenStackCloudCheck" ck`, where: `ck."probeId" = $1` },
          {
            from: `"OpenStackCloud" c INNER JOIN "OpenStackCloudCheck" ck ON ck."openStackCloudId" = c."_id"`,
            where: `c."collectionProbeId" = $1 AND ck."probeId" IS NULL`,
          },
        ],
        claimable: `ck."deletedAt" IS NULL`,
      }),
    );

    expect(sql.match(/UNION ALL/g)).toHaveLength(1);
    expect(sql.match(/LIMIT \$3/g)).toHaveLength(2);
    expect(sql.match(/COALESCE/g)).toHaveLength(2);
    expect(sql.match(/OFFSET \(\$3::integer - 1\)/g)).toHaveLength(2);
    expect(sql.match(/LIMIT 1\b/g)).toHaveLength(4);
    expect(sql.startsWith(`SELECT MIN("first"."dueAt") AS "nextDueAt"`)).toBe(
      true,
    );
  });

  test("binds the probe, the time the poll started and the read bound, then the rule's own", () => {
    const probeId: ObjectID = ObjectID.generate();
    const after: Date = new Date("2026-12-03T10:00:00.000Z");

    expect(NEXT_DUE_FIRST_RULE_PARAMETER).toBe(4);
    expect(
      getClaimNextDueParameters({
        probeId,
        after,
        ruleParameters: ["Probe", ["active"], true],
      }),
    ).toEqual([
      probeId.toString(),
      after,
      NEXT_DUE_ROWS_READ,
      "Probe",
      ["active"],
      true,
    ]);
  });

  test("reads the answer: a date, a date string, or none", () => {
    const dueAt: Date = new Date("2026-12-03T10:02:00.000Z");

    expect(readClaimNextDue([{ nextDueAt: dueAt }])).toEqual(dueAt);
    expect(readClaimNextDue([{ nextDueAt: dueAt.toISOString() }])).toEqual(
      dueAt,
    );
    expect(readClaimNextDue([{ nextDueAt: null }])).toBeNull();
    expect(readClaimNextDue([{ nextDueAt: "not a date" }])).toBeNull();
    expect(readClaimNextDue([])).toBeNull();
    expect(readClaimNextDue(undefined)).toBeNull();
  });
});
