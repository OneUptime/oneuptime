import ObjectID from "../../../Types/ObjectID";

/*
 * WHEN A PROBE'S NEXT ROW COMES DUE, ONCE ITS CLAIM HAS FOUND NOTHING DUE
 * (OneUptime issue #12300).
 *
 * A probe that is told it has no work of a feature waiting skips its polls
 * of that feature until its fallback poll (ProbePendingWorkGate), so a
 * vCenter collected every 2 minutes was collected every 5. The work route
 * reads, after a claim that handed out nothing, when the probe's first
 * claimable row comes due next, and the hints pass that on: the probe polls
 * then.
 *
 * Per source of the probe's rows, its upcoming rows - due after $2, the
 * time the poll started, in the order of the (probe, due) index the claim
 * reads - judged by the claim's own rule, and the first claimable one
 * kept. The first claimable row stops the read, so the common probe reads
 * one row.
 *
 * At most $3 rows (NEXT_DUE_ROWS_READ) are judged per source, so a probe
 * with many rows nothing may claim costs the same as any other. When none
 * of them is claimable and there are that many, the last one read is the
 * due time: the probe polls then and the read goes on from there. A long
 * run of rows the claim passes over - a blocked project's, whose due times
 * pass within an interval - costs a poll, never a due time missed. With
 * fewer, none claimable, there is no due time: nothing upcoming is
 * claimable, and the probe keeps its fallback poll for rows that become
 * so.
 *
 * Rows due by $2 are not looked at: the claim saw them, and handed them
 * out, set them aside, or passed over a row its probe is still working on
 * - which the probe asks for again once that work is done.
 *
 * Read-only and lock-free: a row a claim is moving is read as it was.
 *
 * Parameters: $1 the probe, $2 when the poll started, $3 NEXT_DUE_ROWS_READ,
 * and the rule's own from $4 (NEXT_DUE_FIRST_RULE_PARAMETER) - see
 * getClaimNextDueParameters.
 */
export const NEXT_DUE_FIRST_RULE_PARAMETER: number = 4;
export const NEXT_DUE_ROWS_READ: number = 50;

/*
 * Where a probe's rows are, as the claim reads them: FROM, with every join
 * the rule reads, and which of the rows are the probe's (bound as $1).
 */
export interface ClaimNextDueSource {
  from: string;
  where: string;
}

export interface ClaimNextDue {
  // The due column, with its table's alias: `vc."nextCollectionAt"`.
  due: string;
  sources: Array<ClaimNextDueSource>;
  /*
   * The claim's rule - the very SQL its claim keeps rows by - with its
   * parameters numbered from NEXT_DUE_FIRST_RULE_PARAMETER.
   */
  claimable: string;
}

export function getClaimNextDueStatement(nextDue: ClaimNextDue): string {
  /*
   * COALESCE evaluates its second subquery only when the first answers
   * none: the read of the $3-th row is paid for by a probe whose upcoming
   * rows were all passed over, and by no other.
   */
  const firsts: Array<string> = nextDue.sources.map(
    (source: ClaimNextDueSource): string => {
      return `(
          SELECT COALESCE(
            (
              SELECT "upcoming"."dueAt"
              FROM (
                SELECT ${nextDue.due} AS "dueAt",
                  (${nextDue.claimable}) IS TRUE AS "isClaimable"
                FROM ${source.from}
                WHERE ${source.where}
                  AND ${nextDue.due} > $2
                ORDER BY ${nextDue.due} ASC
                LIMIT $3
              ) AS "upcoming"
              WHERE "upcoming"."isClaimable"
              ORDER BY "upcoming"."dueAt" ASC
              LIMIT 1
            ),
            (
              SELECT ${nextDue.due}
              FROM ${source.from}
              WHERE ${source.where}
                AND ${nextDue.due} > $2
              ORDER BY ${nextDue.due} ASC
              OFFSET ($3::integer - 1)
              LIMIT 1
            )
          ) AS "dueAt"
        )`;
    },
  );

  return `
      SELECT MIN("first"."dueAt") AS "nextDueAt"
      FROM (
        ${firsts.join("\n        UNION ALL\n        ")}
      ) AS "first"
    `;
}

// What getClaimNextDueStatement binds, the rule's own parameters last.
export function getClaimNextDueParameters(data: {
  probeId: ObjectID;
  after: Date;
  ruleParameters: Array<unknown>;
}): Array<unknown> {
  return [
    data.probeId.toString(),
    data.after,
    NEXT_DUE_ROWS_READ,
    ...data.ruleParameters,
  ];
}

// The due time the statement answers; null when it answers none.
export function readClaimNextDue(rows: unknown): Date | null {
  if (!Array.isArray(rows) || rows.length === 0) {
    return null;
  }

  const value: unknown = (rows[0] as { nextDueAt?: unknown } | undefined)
    ?.nextDueAt;

  if (value === null || value === undefined) {
    return null;
  }

  const nextDueAt: Date =
    value instanceof Date ? value : new Date(value as string);

  return Number.isNaN(nextDueAt.getTime()) ? null : nextDueAt;
}
