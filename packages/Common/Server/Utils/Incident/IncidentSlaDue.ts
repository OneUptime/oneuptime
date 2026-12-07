import IncidentSla from "../../../Models/DatabaseModels/IncidentSla";
import OneUptimeDate from "../../../Types/Date";
import IncidentSlaStatus from "../../../Types/Incident/IncidentSlaStatus";
import ObjectID from "../../../Types/ObjectID";
import type { IncidentSlaBreachType } from "./IncidentSlaBreachNotice";

/*
 * WHAT AN OPEN SLA HAS DUE, AND WHICH OPEN SLAs HAVE ANYTHING DUE (#12331).
 *
 * Every minute IncidentSla:CheckSlaBreaches moves SLAs on: On Track to At
 * Risk, and either one to a breach. IncidentSla:SendNoteReminders posts the
 * internal and public notes an SLA's rule asks for. Each of the three
 * reads used to take up to 10,000 open SLAs, newest first, and work out
 * in JavaScript which had anything due. That is up to 30,000 rows a minute,
 * for an answer that is usually empty. The reminder reads also scanned
 * every SLA ever written to find the open ones. Past 10,000 open SLAs the
 * oldest were never read: their reminders stopped, and a breach could be
 * missed.
 *
 * Postgres now answers which open SLAs have something due, a page at a time
 * in _id order. It reads them from the index of open SLAs (IncidentSla's
 * partial index on _id): none are read when none is due, and every one is
 * reached however many are open. Each SLA it names is then decided in
 * JavaScript, as it always was (getBreachCheck, isNoteReminderDue). So the
 * SQL only has to name every SLA the JavaScript would act on:
 *
 *   - A breach check is due for an SLA On Track or At Risk when its response
 *     deadline passed unanswered, or its resolution deadline passed. One On
 *     Track is also due when its time to either deadline has run to the
 *     rule's at-risk threshold (80% when the rule gives none). The
 *     JavaScript counts that time in whole minutes, so the SQL reads the
 *     threshold up to a minute early, never late: an SLA may be read a run
 *     before it is due.
 *   - A note reminder is due when the rule gives an interval, and that much
 *     time has passed since the last reminder, or since the SLA started
 *     when none was sent. This is exactly the JavaScript's condition.
 *
 * The rule is joined as the ORM joins it: a rule deleted (soft) reads as no
 * rule.
 */

// The at-risk threshold of a rule that gives none (or 0).
export const DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE: number = 80;

// Which notes a reminder posts: the team's internal notes, or public ones.
export type IncidentSlaNoteKind = "internal" | "public";

// A statement, with its parameters, that reads the ids of open SLAs with something due.
export interface IncidentSlaDueStatement {
  sql: string;
  parameters: Array<unknown>;
}

// What a breach check does to an SLA: its new status, and the breach it tells of.
export interface IncidentSlaBreachCheck {
  newStatus: IncidentSlaStatus;
  // Which deadline was missed, when the SLA is breached now.
  breachType: IncidentSlaBreachType | null;
}

// The columns of a kind of note reminder: the rule's interval, and the SLA's last reminder.
const NOTE_REMINDER_COLUMNS: Record<
  IncidentSlaNoteKind,
  { interval: string; lastSentAt: string }
> = {
  internal: {
    interval: "internalNoteReminderIntervalInMinutes",
    lastSentAt: "lastInternalNoteReminderSentAt",
  },
  public: {
    interval: "publicNoteReminderIntervalInMinutes",
    lastSentAt: "lastPublicNoteReminderSentAt",
  },
};

export default class IncidentSlaDue {
  /*
   * What a breach check does to an open SLA at `now`: null when its status
   * stays as it is. Read with the SLA's status, start, deadlines, whether
   * it was responded to, and its rule's at-risk threshold.
   *
   *   - On Track or At Risk -> Response Breached: its response deadline
   *     passed, and nobody responded.
   *   - On Track or At Risk -> Resolution Breached: its resolution deadline
   *     passed. This takes precedence over a response breach.
   *   - On Track -> At Risk: the time it has run reaches the rule's
   *     threshold of its time to a deadline it can still miss.
   */
  public static getBreachCheck(data: {
    sla: IncidentSla;
    now: Date;
  }): IncidentSlaBreachCheck | null {
    const sla: IncidentSla = data.sla;
    const now: Date = data.now;

    if (!sla.slaStartedAt) {
      return null;
    }

    const atRiskThreshold: number =
      sla.incidentSlaRule?.atRiskThresholdInPercentage ||
      DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE;

    let newStatus: IncidentSlaStatus | null = null;
    let breachType: IncidentSlaBreachType | null = null;

    // Check response deadline first
    if (
      sla.responseDeadline &&
      !sla.respondedAt &&
      sla.status !== IncidentSlaStatus.ResponseBreached
    ) {
      // Check if response deadline is breached
      if (OneUptimeDate.isAfter(now, sla.responseDeadline)) {
        newStatus = IncidentSlaStatus.ResponseBreached;
        breachType = "response";
      } else if (sla.status === IncidentSlaStatus.OnTrack) {
        // Check if at risk for response
        const totalResponseTime: number = OneUptimeDate.getDifferenceInMinutes(
          sla.responseDeadline,
          sla.slaStartedAt,
        );
        const elapsedTime: number = OneUptimeDate.getDifferenceInMinutes(
          now,
          sla.slaStartedAt,
        );
        const percentageElapsed: number =
          (elapsedTime / totalResponseTime) * 100;

        if (percentageElapsed >= atRiskThreshold) {
          newStatus = IncidentSlaStatus.AtRisk;
        }
      }
    }

    // Check resolution deadline (takes precedence over response)
    if (
      sla.resolutionDeadline &&
      sla.status !== IncidentSlaStatus.ResolutionBreached
    ) {
      // Check if resolution deadline is breached
      if (OneUptimeDate.isAfter(now, sla.resolutionDeadline)) {
        newStatus = IncidentSlaStatus.ResolutionBreached;
        breachType = "resolution";
      } else if (
        sla.status === IncidentSlaStatus.OnTrack ||
        sla.status === IncidentSlaStatus.AtRisk
      ) {
        // Check if at risk for resolution (only if not already breached for response)
        if (newStatus !== IncidentSlaStatus.ResponseBreached) {
          const totalResolutionTime: number =
            OneUptimeDate.getDifferenceInMinutes(
              sla.resolutionDeadline,
              sla.slaStartedAt,
            );
          const elapsedTime: number = OneUptimeDate.getDifferenceInMinutes(
            now,
            sla.slaStartedAt,
          );
          const percentageElapsed: number =
            (elapsedTime / totalResolutionTime) * 100;

          if (
            percentageElapsed >= atRiskThreshold &&
            sla.status === IncidentSlaStatus.OnTrack
          ) {
            newStatus = IncidentSlaStatus.AtRisk;
          }
        }
      }
    }

    if (!newStatus || newStatus === sla.status) {
      return null;
    }

    return { newStatus: newStatus, breachType: breachType };
  }

  /*
   * Whether a note reminder is due at `now`: the rule gives an interval
   * (minutes), and that much has passed since the last reminder - or since
   * the SLA started, when none was sent.
   */
  public static isNoteReminderDue(data: {
    intervalInMinutes: number | null | undefined;
    lastSentAt: Date | null | undefined;
    slaStartedAt: Date | null | undefined;
    now: Date;
  }): boolean {
    const interval: number | null | undefined = data.intervalInMinutes;

    if (!interval) {
      return false;
    }

    if (!data.lastSentAt) {
      // Never sent, check if enough time has passed since SLA started
      const timeSinceStart: number = OneUptimeDate.getDifferenceInMinutes(
        data.now,
        data.slaStartedAt!,
      );
      return timeSinceStart >= interval;
    }

    const timeSinceLastReminder: number = OneUptimeDate.getDifferenceInMinutes(
      data.now,
      data.lastSentAt,
    );

    return timeSinceLastReminder >= interval;
  }

  /*
   * The ids of the open SLAs a breach check is due for at `now`, in _id
   * order, after `afterId`: every one getBreachCheck moves on, and the
   * ones a minute or less from their at-risk threshold.
   *
   * At risk, in seconds: the JavaScript compares whole minutes, elapsed
   * (E, floored) against the threshold T (percent) of the time to the
   * deadline (D, floored), both counted from the start. E * 100 >= T * D
   * in whole minutes implies 100 * e >= T * (d - 60) in seconds, for T at
   * least 0 (e and d unfloored). A negative threshold is at risk from the
   * start. The deadline counts only while it can still be missed: a
   * response deadline only until somebody responds.
   */
  public static getBreachCheckStatement(data: {
    now: Date;
    afterId: ObjectID | null;
    limit: number;
  }): IncidentSlaDueStatement {
    const parameters: Array<unknown> = [
      data.now,
      IncidentSlaStatus.OnTrack,
      IncidentSlaStatus.AtRisk,
      DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE,
      data.limit,
    ];
    const afterIdCondition: string = this.getAfterIdCondition(
      parameters,
      data.afterId,
    );

    const threshold: string = `COALESCE(NULLIF("rule"."atRiskThresholdInPercentage", 0), $4)`;
    const elapsed: string = `ABS(EXTRACT(EPOCH FROM ($1::timestamptz - "sla"."slaStartedAt")))`;

    const atRiskOf: (deadline: string) => string = (
      deadline: string,
    ): string => {
      const toDeadline: string = `ABS(EXTRACT(EPOCH FROM ("sla"."${deadline}" - "sla"."slaStartedAt")))`;

      return `("sla"."${deadline}" IS NOT NULL AND (${threshold} < 0 OR 100 * ${elapsed} >= ${threshold} * (${toDeadline} - 60)))`;
    };

    return {
      sql: `SELECT "sla"."_id" AS "_id"
FROM "IncidentSla" "sla"
LEFT JOIN "IncidentSlaRule" "rule"
  ON "rule"."_id" = "sla"."incidentSlaRuleId" AND "rule"."deletedAt" IS NULL
WHERE "sla"."resolvedAt" IS NULL
  AND "sla"."deletedAt" IS NULL
  AND "sla"."status" IN ($2, $3)${afterIdCondition}
  AND (
    ("sla"."respondedAt" IS NULL AND "sla"."responseDeadline" < $1::timestamptz)
    OR "sla"."resolutionDeadline" < $1::timestamptz
    OR (
      "sla"."status" = $2
      AND (
        ("sla"."respondedAt" IS NULL AND ${atRiskOf("responseDeadline")})
        OR ${atRiskOf("resolutionDeadline")}
      )
    )
  )
ORDER BY "sla"."_id" ASC
LIMIT $5`,
      parameters: parameters,
    };
  }

  /*
   * The ids of the open SLAs a note reminder of `kind` is due for at
   * `now`, in _id order, after `afterId`: exactly the ones
   * isNoteReminderDue says are due. The JavaScript compares whole minutes
   * (floored) with a whole number of them, so seconds compare the same. A
   * negative interval is due every minute, as the JavaScript reads it.
   */
  public static getNoteReminderStatement(data: {
    kind: IncidentSlaNoteKind;
    now: Date;
    afterId: ObjectID | null;
    limit: number;
  }): IncidentSlaDueStatement {
    const columns: { interval: string; lastSentAt: string } =
      NOTE_REMINDER_COLUMNS[data.kind];
    const parameters: Array<unknown> = [data.now, data.limit];
    const afterIdCondition: string = this.getAfterIdCondition(
      parameters,
      data.afterId,
    );

    return {
      sql: `SELECT "sla"."_id" AS "_id"
FROM "IncidentSla" "sla"
INNER JOIN "IncidentSlaRule" "rule"
  ON "rule"."_id" = "sla"."incidentSlaRuleId" AND "rule"."deletedAt" IS NULL
WHERE "sla"."resolvedAt" IS NULL
  AND "sla"."deletedAt" IS NULL
  AND "rule"."${columns.interval}" <> 0${afterIdCondition}
  AND (
    "rule"."${columns.interval}" < 0
    OR ABS(EXTRACT(EPOCH FROM ($1::timestamptz - COALESCE("sla"."${columns.lastSentAt}", "sla"."slaStartedAt")))) >= 60 * "rule"."${columns.interval}"
  )
ORDER BY "sla"."_id" ASC
LIMIT $2`,
      parameters: parameters,
    };
  }

  // The condition of a page after the first: ids after the last one read.
  private static getAfterIdCondition(
    parameters: Array<unknown>,
    afterId: ObjectID | null,
  ): string {
    if (!afterId) {
      return "";
    }

    parameters.push(afterId.toString());

    return `\n  AND "sla"."_id" > $${parameters.length}::uuid`;
  }
}
