import IncidentSla from "../../../../Models/DatabaseModels/IncidentSla";
import IncidentSlaRule from "../../../../Models/DatabaseModels/IncidentSlaRule";
import IncidentSlaDue, {
  DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE,
  IncidentSlaDueStatement,
} from "../../../../Server/Utils/Incident/IncidentSlaDue";
import IncidentSlaStatus from "../../../../Types/Incident/IncidentSlaStatus";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT AN OPEN SLA HAS DUE (#12331).
 *
 * The SLA jobs decide each SLA as they always did: getBreachCheck is
 * CheckSlaBreaches' decision, moved here unchanged, and isNoteReminderDue
 * the reminder reads' filter. Postgres now names which SLAs to decide, by
 * the statements here. Whether those name every SLA the decisions act on
 * is shown on Postgres (IncidentSlaDuePostgres.test.ts); what they say, and
 * what they are sent, is shown here.
 */

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * MINUTE;

function at(offsetInMs: number): Date {
  return new Date(NOW.getTime() + offsetInMs);
}

function slaOf(data: {
  status?: IncidentSlaStatus;
  startedAt?: Date | null;
  responseDeadline?: Date;
  resolutionDeadline?: Date;
  respondedAt?: Date;
  threshold?: number;
  hasRule?: boolean;
}): IncidentSla {
  const sla: IncidentSla = new IncidentSla();
  sla.status = data.status || IncidentSlaStatus.OnTrack;

  if (data.startedAt !== null) {
    sla.slaStartedAt = data.startedAt || at(-60 * MINUTE);
  }

  if (data.responseDeadline) {
    sla.responseDeadline = data.responseDeadline;
  }

  if (data.resolutionDeadline) {
    sla.resolutionDeadline = data.resolutionDeadline;
  }

  if (data.respondedAt) {
    sla.respondedAt = data.respondedAt;
  }

  if (data.hasRule !== false) {
    const rule: IncidentSlaRule = new IncidentSlaRule();

    if (data.threshold !== undefined) {
      rule.atRiskThresholdInPercentage = data.threshold;
    }

    sla.incidentSlaRule = rule;
  }

  return sla;
}

describe("IncidentSlaDue.getBreachCheck: the breach check's decision", () => {
  test("a response deadline passed unanswered is a response breach", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({ responseDeadline: at(-MINUTE) }),
        now: NOW,
      }),
    ).toEqual({
      newStatus: IncidentSlaStatus.ResponseBreached,
      breachType: "response",
    });
  });

  test("a response deadline passed after somebody responded is no breach", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          responseDeadline: at(-MINUTE),
          respondedAt: at(-2 * MINUTE),
        }),
        now: NOW,
      }),
    ).toBeNull();
  });

  test("a resolution deadline passed is a resolution breach, which takes precedence over a response breach", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          responseDeadline: at(-2 * MINUTE),
          resolutionDeadline: at(-MINUTE),
        }),
        now: NOW,
      }),
    ).toEqual({
      newStatus: IncidentSlaStatus.ResolutionBreached,
      breachType: "resolution",
    });
  });

  test("an SLA At Risk is breached when its deadline passes", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          status: IncidentSlaStatus.AtRisk,
          resolutionDeadline: at(-MINUTE),
        }),
        now: NOW,
      }),
    ).toEqual({
      newStatus: IncidentSlaStatus.ResolutionBreached,
      breachType: "resolution",
    });
  });

  test("a deadline counts as passed from the second after it", () => {
    const now: Date = new Date("2026-12-03T10:00:00.700Z");

    // Earlier in the same second: not passed yet.
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          status: IncidentSlaStatus.AtRisk,
          resolutionDeadline: at(200),
          startedAt: at(-DAY),
        }),
        now: now,
      }),
    ).toBeNull();
    // In the second before.
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          status: IncidentSlaStatus.AtRisk,
          resolutionDeadline: at(-1),
          startedAt: at(-DAY),
        }),
        now: now,
      })?.newStatus,
    ).toBe(IncidentSlaStatus.ResolutionBreached);
  });

  test("On Track goes At Risk once the time it ran reaches the rule's threshold of its time to respond, in whole minutes", () => {
    // 60 minutes to respond, 80%: at risk from 48 whole minutes in.
    const sla: IncidentSla = slaOf({
      startedAt: at(-48 * MINUTE + 1000),
      responseDeadline: at(12 * MINUTE + 1000),
      threshold: 80,
    });

    expect(IncidentSlaDue.getBreachCheck({ sla: sla, now: NOW })).toBeNull();
    expect(IncidentSlaDue.getBreachCheck({ sla: sla, now: at(1000) })).toEqual({
      newStatus: IncidentSlaStatus.AtRisk,
      breachType: null,
    });
  });

  test("On Track goes At Risk by its time to resolve too", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          startedAt: at(-50 * MINUTE),
          resolutionDeadline: at(50 * MINUTE),
          threshold: 50,
        }),
        now: NOW,
      }),
    ).toEqual({ newStatus: IncidentSlaStatus.AtRisk, breachType: null });
  });

  test("an SLA At Risk stays as it is until a deadline passes", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({
          status: IncidentSlaStatus.AtRisk,
          startedAt: at(-59 * MINUTE),
          resolutionDeadline: at(MINUTE),
        }),
        now: NOW,
      }),
    ).toBeNull();
  });

  test("a rule's threshold of 0, and no rule, read as 80%", () => {
    for (const sla of [slaOf({ threshold: 0 }), slaOf({ hasRule: false })]) {
      sla.slaStartedAt = at(-79 * MINUTE);
      sla.resolutionDeadline = at(21 * MINUTE);
      expect(IncidentSlaDue.getBreachCheck({ sla: sla, now: NOW })).toBeNull();

      sla.slaStartedAt = at(-80 * MINUTE);
      sla.resolutionDeadline = at(20 * MINUTE);
      expect(
        IncidentSlaDue.getBreachCheck({ sla: sla, now: NOW })?.newStatus,
      ).toBe(IncidentSlaStatus.AtRisk);
    }

    expect(DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE).toBe(80);
  });

  test("an SLA with no start, or no deadline, is left as it is", () => {
    expect(
      IncidentSlaDue.getBreachCheck({
        sla: slaOf({ startedAt: null, resolutionDeadline: at(-MINUTE) }),
        now: NOW,
      }),
    ).toBeNull();
    expect(
      IncidentSlaDue.getBreachCheck({ sla: slaOf({}), now: NOW }),
    ).toBeNull();
  });
});

describe("IncidentSlaDue.isNoteReminderDue: the reminder reads' filter", () => {
  test("a rule that gives no interval, or 0, reminds nobody", () => {
    for (const interval of [undefined, null, 0]) {
      expect(
        IncidentSlaDue.isNoteReminderDue({
          intervalInMinutes: interval,
          lastSentAt: null,
          slaStartedAt: at(-DAY),
          now: NOW,
        }),
      ).toBe(false);
    }
  });

  test("the first reminder is due an interval after the SLA started", () => {
    expect(
      IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes: 30,
        lastSentAt: null,
        slaStartedAt: at(-30 * MINUTE),
        now: NOW,
      }),
    ).toBe(true);
    expect(
      IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes: 30,
        lastSentAt: null,
        slaStartedAt: at(-30 * MINUTE + 1),
        now: NOW,
      }),
    ).toBe(false);
  });

  test("the next is due an interval after the last", () => {
    expect(
      IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes: 30,
        lastSentAt: at(-30 * MINUTE),
        slaStartedAt: at(-DAY),
        now: NOW,
      }),
    ).toBe(true);
    expect(
      IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes: 30,
        lastSentAt: at(-29 * MINUTE - 59_999),
        slaStartedAt: at(-DAY),
        now: NOW,
      }),
    ).toBe(false);
  });

  test("a negative interval is due every time", () => {
    expect(
      IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes: -5,
        lastSentAt: NOW,
        slaStartedAt: NOW,
        now: NOW,
      }),
    ).toBe(true);
  });
});

describe("IncidentSlaDue's statements", () => {
  const AFTER_ID: ObjectID = new ObjectID(
    "12331000-0000-4000-8000-0000000000aa",
  );

  function breachCheck(afterId: ObjectID | null): IncidentSlaDueStatement {
    return IncidentSlaDue.getBreachCheckStatement({
      now: NOW,
      afterId: afterId,
      limit: 500,
    });
  }

  test("the breach check reads open SLAs On Track or At Risk, their rule joined as the ORM joins it", () => {
    const statement: IncidentSlaDueStatement = breachCheck(null);

    expect(statement.parameters).toEqual([
      NOW,
      IncidentSlaStatus.OnTrack,
      IncidentSlaStatus.AtRisk,
      80,
      500,
    ]);
    expect(statement.sql).toContain(`FROM "IncidentSla" "sla"`);
    expect(statement.sql).toContain(
      `LEFT JOIN "IncidentSlaRule" "rule"\n  ON "rule"."_id" = "sla"."incidentSlaRuleId" AND "rule"."deletedAt" IS NULL`,
    );
    expect(statement.sql).toContain(
      `WHERE "sla"."resolvedAt" IS NULL\n  AND "sla"."deletedAt" IS NULL\n  AND "sla"."status" IN ($2, $3)`,
    );
    expect(statement.sql).toContain(`ORDER BY "sla"."_id" ASC\nLIMIT $5`);
  });

  test("the breach check names deadlines passed and SLAs On Track at their threshold", () => {
    const sql: string = breachCheck(null).sql;

    expect(sql).toContain(
      `("sla"."respondedAt" IS NULL AND "sla"."responseDeadline" < $1::timestamptz)`,
    );
    expect(sql).toContain(`OR "sla"."resolutionDeadline" < $1::timestamptz`);
    expect(sql).toContain(`"sla"."status" = $2`);
    expect(sql).toContain(
      `COALESCE(NULLIF("rule"."atRiskThresholdInPercentage", 0), $4)`,
    );
    // The threshold read up to a minute early: never late.
    expect(sql).toContain(
      `100 * ABS(EXTRACT(EPOCH FROM ($1::timestamptz - "sla"."slaStartedAt"))) >= COALESCE(NULLIF("rule"."atRiskThresholdInPercentage", 0), $4) * (ABS(EXTRACT(EPOCH FROM ("sla"."responseDeadline" - "sla"."slaStartedAt"))) - 60)`,
    );
    expect(sql).toContain(`"sla"."resolutionDeadline" IS NOT NULL AND`);
  });

  test("a page after the first reads the ids after the last one, sent as a parameter", () => {
    const first: IncidentSlaDueStatement = breachCheck(null);
    const next: IncidentSlaDueStatement = breachCheck(AFTER_ID);

    expect(first.sql).not.toContain(`"sla"."_id" >`);
    expect(next.parameters).toEqual([...first.parameters, AFTER_ID.toString()]);
    expect(next.sql).toContain(`AND "sla"."_id" > $6::uuid`);
    expect(next.sql).not.toContain(AFTER_ID.toString());
  });

  test("a note reminder reads open SLAs whose rule gives its interval, by the kind's own columns", () => {
    const internal: IncidentSlaDueStatement =
      IncidentSlaDue.getNoteReminderStatement({
        kind: "internal",
        now: NOW,
        afterId: null,
        limit: 500,
      });
    const published: IncidentSlaDueStatement =
      IncidentSlaDue.getNoteReminderStatement({
        kind: "public",
        now: NOW,
        afterId: AFTER_ID,
        limit: 250,
      });

    expect(internal.parameters).toEqual([NOW, 500]);
    expect(internal.sql).toContain(
      `INNER JOIN "IncidentSlaRule" "rule"\n  ON "rule"."_id" = "sla"."incidentSlaRuleId" AND "rule"."deletedAt" IS NULL`,
    );
    expect(internal.sql).toContain(
      `"rule"."internalNoteReminderIntervalInMinutes" <> 0`,
    );
    expect(internal.sql).toContain(
      `ABS(EXTRACT(EPOCH FROM ($1::timestamptz - COALESCE("sla"."lastInternalNoteReminderSentAt", "sla"."slaStartedAt")))) >= 60 * "rule"."internalNoteReminderIntervalInMinutes"`,
    );
    expect(internal.sql).not.toContain("public");
    expect(internal.sql).toContain(`ORDER BY "sla"."_id" ASC\nLIMIT $2`);

    expect(published.parameters).toEqual([NOW, 250, AFTER_ID.toString()]);
    expect(published.sql).toContain(
      `COALESCE("sla"."lastPublicNoteReminderSentAt", "sla"."slaStartedAt")`,
    );
    expect(published.sql).toContain(`AND "sla"."_id" > $3::uuid`);
    expect(published.sql).not.toContain("internal");
  });

  test("the moment and the page are sent as parameters, never written into the SQL", () => {
    for (const statement of [
      breachCheck(AFTER_ID),
      IncidentSlaDue.getNoteReminderStatement({
        kind: "internal",
        now: NOW,
        afterId: AFTER_ID,
        limit: 500,
      }),
    ]) {
      expect(statement.sql).not.toContain("2026");
      expect(statement.sql).not.toContain(AFTER_ID.toString());
      expect(statement.sql).not.toContain("500");
    }
  });
});
