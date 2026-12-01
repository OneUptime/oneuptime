import PostgresAppInstance from "../../../Infrastructure/PostgresDatabase";
import AlertFeedService from "../../../Services/AlertFeedService";
import AlertService from "../../../Services/AlertService";
import IncidentFeedService from "../../../Services/IncidentFeedService";
import IncidentService from "../../../Services/IncidentService";
import IncidentSlaService from "../../../Services/IncidentSlaService";
import SecurityCaseFeedService from "../../../Services/SecurityCaseFeedService";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import { IncidentFeedEventType } from "../../../../Models/DatabaseModels/IncidentFeed";
import SecurityCasePriority from "../../../../Models/DatabaseModels/SecurityCasePriority";
import { SecurityCaseFeedEventType } from "../../../../Models/DatabaseModels/SecurityCaseFeed";
import { Gray500 } from "../../../../Types/BrandColors";
import ObjectID from "../../../../Types/ObjectID";
import SecurityDetectionSource from "../../../../Types/SecurityCase/SecurityDetectionSource";
import OcsfSeverity from "../../../../Types/SecurityEvent/OcsfSeverity";
import {
  ERASED_THREAT_INTEL_SEVERITY,
  ocsfSeverityForConfidence,
} from "../../../../Types/SecurityEvent/ThreatIntelConstants";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import SecurityCasePriorities from "../../../../Utils/SecurityCase/SecurityCasePriorities";
import {
  getDueTimesAfterPriorityChange,
  getTargetBookkeeping,
  SecurityCaseTargetMoments,
  SecurityCaseTargetWrite,
} from "../../../../Utils/SecurityCase/SecurityCaseTargets";
import SecurityCaseValues, {
  ProjectSecurityCaseValues,
} from "../../SecurityCase/SecurityCaseValues";
import logger from "../../Logger";
import {
  resolveAlertSeverityIdForProject,
  resolveIncidentSeverityIdForProject,
} from "../SecurityEventAlerting";

/*
 * WHAT AN ERASED MATCH'S CONFIDENCE ALSO DECIDED (#11535).
 *
 * Since #11447 an erasure drops a threat intel indicator's confidence from
 * the person's records, and gives their Detection Finding and case
 * detection the severity a match on an unscored indicator reads
 * (ERASED_THREAT_INTEL_SEVERITY): in a small feed whose addresses each have
 * a confidence of their own, the score - or the band of it a severity is
 * (ocsfSeverityForConfidence) - can point back at one address. Three more
 * values were worked out from the same score, and still said it:
 *
 *   - a case's priority: the most urgent its detections' severities give
 *     (SecurityCaseIngest), with the priority people were told about it at
 *     (notifiedSecurityCasePriorityId) and the due times of its response
 *     targets, which its priority sets;
 *   - the severity of an alert or an incident the match opened: the
 *     project's severity for the band (ThreatIntelMatcher), named in the
 *     line that announced it, with an incident's SLA deadlines and either's
 *     reminders, which follow it.
 *
 * Each is worked out again as if the match had no score, where nobody set
 * it by hand:
 *
 *   - a case opened by a person, or whose priority a person, a playbook or
 *     OneUptime AI changed (its feed says so), keeps it; any other takes the
 *     most urgent priority its detections give now. Its notified priority
 *     never stays more urgent than that, and its due times not met or
 *     missed yet move as a change of priority moves them. A line on its
 *     feed says why, never what it was;
 *   - an alert or an incident keeps its severity when a change of it is on
 *     its feed, when its feed names a severity of its own, or when it is
 *     not the one the band gave; otherwise it takes the one a match with no
 *     score gets, the line that announced it says that one, and a line on
 *     its feed says why. Its reminders and an incident's SLA deadlines
 *     follow, as for any change of severity - and nobody is told: no
 *     on-call policy runs again and nothing is posted.
 *
 * Written with SQL of their own, as the rest of the erasure is, so the
 * audit log keeps no trace of what they were. Every step finds only what
 * still differs, so running it again changes nothing more.
 */

// The most cases or records one erasure works out again, per kind.
export const MAX_REDERIVED_PER_KIND: number = 5000;

// A case's line, beside what it says: OneUptime's own, never a person's choice.
export const ERASED_CASE_PRIORITY_LINE_START: string = "🚩 Priority set to";

// What a detection's own rise of a case's priority says: no person, no playbook, no OneUptime AI.
const DETECTION_RISE_PATTERN: RegExp =
  /^🚩 Priority changed from \*\*[\s\S]*\*\* to \*\*[\s\S]*\*\*\.$/;
const CHANGED_BY_ACTOR_PATTERN: RegExp = /\((?:playbook|by) \*\*/;

// A change of an alert's or an incident's severity, as their feeds write one.
export const ALERT_SEVERITY_CHANGE_MARKER: string = "**⚠️ Alert Severity**";
export const INCIDENT_SEVERITY_CHANGE_MARKER: string =
  "**⚠️ Incident Severity**";

// The confidence an indicator's line states: "(email-addr, confidence 80)".
const STATED_CONFIDENCE_PATTERN: RegExp = /, confidence (\d{1,3})\)/;

export interface PriorityChangeLine {
  userId?: string | null | undefined;
  markdown?: string | null | undefined;
}

/*
 * Whether a line of a case's feed is a change of its priority nobody chose:
 * a detection raising it, or an erasure working it out again. A person's,
 * a playbook's or OneUptime AI's says who made it.
 */
export function isPriorityChangeNobodyChose(line: PriorityChangeLine): boolean {
  if (line.userId) {
    return false;
  }

  const markdown: string = (line.markdown || "").trim();

  if (markdown.startsWith(ERASED_CASE_PRIORITY_LINE_START)) {
    return true;
  }

  return (
    DETECTION_RISE_PATTERN.test(markdown) &&
    !CHANGED_BY_ACTOR_PATTERN.test(markdown)
  );
}

/*
 * The priority a case's detections give: the most urgent of what each
 * one's severity opens a case at - the priority a case only ever rises to
 * with its detections (SecurityCaseIngest).
 */
export function getPriorityOfSeverities<T>(
  priorities: ReadonlyArray<T>,
  severities: ReadonlyArray<string | null | undefined>,
): T | null {
  let derived: T | null = null;

  for (const severity of severities) {
    const priority: T | null = SecurityCasePriorities.getPriorityForSeverity(
      priorities,
      severity,
    );
    const priorityId: string | undefined = (
      priority as unknown as { id?: ObjectID | null } | null
    )?.id?.toString();
    const derivedId: string | undefined = (
      derived as unknown as { id?: ObjectID | null } | null
    )?.id?.toString();

    if (
      priority &&
      priorityId &&
      (!derived ||
        SecurityCasePriorities.isMoreUrgent(priorities, priorityId, derivedId))
    ) {
      derived = priority;
    }
  }

  return derived;
}

// The band of the confidence an alert's or an incident's description states, or null for none.
export function getStatedConfidenceBand(
  description: string | null | undefined,
): OcsfSeverity | null {
  const stated: RegExpMatchArray | null = (description || "").match(
    STATED_CONFIDENCE_PATTERN,
  );

  if (!stated) {
    return null;
  }

  return ocsfSeverityForConfidence(Number(stated[1]));
}

// Whether a band takes a project's most severe severity, as the matcher picks one.
export function isSevereBand(severity: OcsfSeverity): boolean {
  return severity === OcsfSeverity.Critical || severity === OcsfSeverity.High;
}

/*
 * A case's line once its priority is worked out again. It names the
 * priority it takes, never the one it had.
 */
export function erasedCasePriorityMarkdown(data: {
  priorityName: string;
}): string {
  return mdText`${ERASED_CASE_PRIORITY_LINE_START} **${data.priorityName}**: a threat intel match in this case was about a person erased from Security Events on request, and the indicator's confidence went with them, so the case takes the priority its detections give without it.`.toString();
}

// An alert's or an incident's line once its severity is worked out again: the one it takes, never the one it had.
export function erasedSeverityMarkdown(data: {
  severityName: string;
  record: "alert" | "incident";
}): string {
  return mdText`⚠️ Severity set to **${data.severityName}**: this ${data.record} is about a threat intel match on a person erased from Security Events on request, and the indicator's confidence went with them, so it takes the severity a match with no confidence has. Nobody was notified.`.toString();
}

/*
 * The line an alert's or an incident's announcement names its severity
 * in, as AlertService and IncidentService write it.
 */
export function createdSeverityLine(severityName: string): string {
  return mdText`⚠️ **Severity**: ${severityName} \n\n`.toString();
}

interface CaseRow {
  _id: string;
  source: string | null;
  securityCasePriorityId: string | null;
  notifiedSecurityCasePriorityId: string | null;
  createdAt: Date | null;
  acknowledgedAt: Date | null;
  containedAt: Date | null;
  closedAt: Date | null;
  acknowledgeDueAt: Date | null;
  containDueAt: Date | null;
  acknowledgeWarnedAt: Date | null;
  acknowledgeMissedAt: Date | null;
  containWarnedAt: Date | null;
  containMissedAt: Date | null;
  nextDueAt: Date | null;
  nextTargetCheckAt: Date | null;
}

// One alert or incident a match opened, as the erasure reads it before it cuts the score out.
export interface MatchSeriesRecord {
  id: string;
  // The feed that opened it: "<kind>:<feed id>:<fingerprint>"'s feed id.
  feedId: string;
  description: string | null;
}

const TABLE_WORDS: Readonly<
  Record<
    "Alert" | "Incident",
    {
      severityColumn: string;
      severityTable: string;
      feedTable: string;
      feedIdColumn: string;
      feedTypeColumn: string;
      createdType: string;
      updatedType: string;
      changeMarker: string;
      feedSeverityColumn: string;
      record: "alert" | "incident";
    }
  >
> = {
  Alert: {
    severityColumn: "alertSeverityId",
    severityTable: "AlertSeverity",
    feedTable: "AlertFeed",
    feedIdColumn: "alertId",
    feedTypeColumn: "alertFeedEventType",
    createdType: AlertFeedEventType.AlertCreated,
    updatedType: AlertFeedEventType.AlertUpdated,
    changeMarker: ALERT_SEVERITY_CHANGE_MARKER,
    feedSeverityColumn: "alertSeverityId",
    record: "alert",
  },
  Incident: {
    severityColumn: "incidentSeverityId",
    severityTable: "IncidentSeverity",
    feedTable: "IncidentFeed",
    feedIdColumn: "incidentId",
    feedTypeColumn: "incidentFeedEventType",
    createdType: IncidentFeedEventType.IncidentCreated,
    updatedType: IncidentFeedEventType.IncidentUpdated,
    changeMarker: INCIDENT_SEVERITY_CHANGE_MARKER,
    feedSeverityColumn: "incidentSeverityId",
    record: "incident",
  },
};

function isUuid(value: string | null | undefined): boolean {
  return Boolean(value) && ObjectID.isValidUUID(String(value));
}

function sameId(
  a: ObjectID | string | null | undefined,
  b: ObjectID | string | null | undefined,
): boolean {
  return (
    Boolean(a) &&
    Boolean(b) &&
    String(a).toLowerCase() === String(b).toLowerCase()
  );
}

export default class SecurityUserErasureRederive {
  private static async query(
    sql: string,
    parameters: Array<unknown>,
  ): Promise<Array<Record<string, unknown>>> {
    const result: unknown = await PostgresAppInstance.getDataSource()!.query(
      sql,
      parameters,
    );

    // An UPDATE ... RETURNING comes back as [the rows it returned, how many it changed].
    if (
      Array.isArray(result) &&
      result.length === 2 &&
      Array.isArray(result[0]) &&
      typeof result[1] === "number"
    ) {
      return result[0] as Array<Record<string, unknown>>;
    }

    return (result as Array<Record<string, unknown>>) || [];
  }

  /*
   * The cases of a person's threat intel matches, each given the priority
   * its detections give now, where nobody set it by hand. Returns how many
   * moved. Never throws: the person is out of the records either way, and
   * the next run of the erasure works out what is left.
   */
  public static async rederiveCasePriorities(data: {
    projectId: ObjectID;
    caseIds: ReadonlyArray<string>;
    now: Date;
  }): Promise<number> {
    const ids: Array<string> = Array.from(
      new Set(
        data.caseIds.filter(isUuid).map((id: string): string => {
          return id.toLowerCase();
        }),
      ),
    ).slice(0, MAX_REDERIVED_PER_KIND);

    if (ids.length === 0) {
      return 0;
    }

    let values: ProjectSecurityCaseValues;
    let cases: Array<CaseRow>;

    try {
      values = await SecurityCaseValues.getForProject(data.projectId);
      cases = (await this.query(
        `SELECT "_id", "source", "securityCasePriorityId", "notifiedSecurityCasePriorityId", "createdAt", "acknowledgedAt", "containedAt", "closedAt", "acknowledgeDueAt", "containDueAt", "acknowledgeWarnedAt", "acknowledgeMissedAt", "containWarnedAt", "containMissedAt", "nextDueAt", "nextTargetCheckAt" FROM "SecurityCase" WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL`,
        [data.projectId.toString(), ids],
      )) as unknown as Array<CaseRow>;
    } catch (error) {
      logger.error(
        `SecurityUserErasureRederive: could not read the cases of project ${data.projectId.toString()} to work out their priority again; the next run does:`,
      );
      logger.error(error);
      return 0;
    }

    let moved: number = 0;

    for (const securityCase of cases) {
      try {
        if (
          await this.rederiveCasePriority({
            projectId: data.projectId,
            securityCase,
            values,
            now: data.now,
          })
        ) {
          moved++;
        }
      } catch (error) {
        // One case that cannot be worked out never stops the others; the next run tries it again.
        logger.error(
          `SecurityUserErasureRederive: could not work out the priority of case ${String(securityCase._id)} again:`,
        );
        logger.error(error);
      }
    }

    return moved;
  }

  private static async rederiveCasePriority(data: {
    projectId: ObjectID;
    securityCase: CaseRow;
    values: ProjectSecurityCaseValues;
    now: Date;
  }): Promise<boolean> {
    const securityCase: CaseRow = data.securityCase;
    const caseId: string = String(securityCase._id);

    /*
     * A person opened it, at the priority they chose; or it has a priority
     * no detection's severity gives - one of the project's own, or one the
     * project no longer has - which someone chose, not a detection.
     */
    if (
      securityCase.source === SecurityDetectionSource.Manual ||
      !securityCase.securityCasePriorityId ||
      SecurityCasePriorities.getLevel(
        data.values.priorities,
        securityCase.securityCasePriorityId,
      ) === null
    ) {
      return false;
    }

    const severities: Array<string> = (
      await this.query(
        `SELECT DISTINCT "severity" FROM "SecurityDetection" WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL`,
        [data.projectId.toString(), caseId],
      )
    ).map((row: Record<string, unknown>): string => {
      return String(row["severity"] || "");
    });
    const derived: SecurityCasePriority | null = getPriorityOfSeverities(
      data.values.priorities,
      severities,
    );

    if (
      !derived?.id ||
      sameId(derived.id, securityCase.securityCasePriorityId)
    ) {
      return false;
    }

    // A person, a playbook or OneUptime AI changed it: theirs, left as it is.
    const lines: Array<Record<string, unknown>> = await this.query(
      `SELECT "userId", "feedInfoInMarkdown" FROM "SecurityCaseFeed" WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "securityCaseFeedEventType" = $3`,
      [
        data.projectId.toString(),
        caseId,
        SecurityCaseFeedEventType.PriorityChanged,
      ],
    );

    if (
      !lines.every((line: Record<string, unknown>): boolean => {
        return isPriorityChangeNobodyChose({
          userId: line["userId"] ? String(line["userId"]) : null,
          markdown: line["feedInfoInMarkdown"]
            ? String(line["feedInfoInMarkdown"])
            : null,
        });
      })
    ) {
      return false;
    }

    const priorities: Array<SecurityCasePriority> = data.values.priorities;
    const isRising: boolean = SecurityCasePriorities.isMoreUrgent(
      priorities,
      derived.id,
      securityCase.securityCasePriorityId,
    );
    const moments: SecurityCaseTargetMoments = {
      createdAt: securityCase.createdAt,
      acknowledgedAt: securityCase.acknowledgedAt,
      containedAt: securityCase.containedAt,
      closedAt: securityCase.closedAt,
      acknowledgeDueAt: securityCase.acknowledgeDueAt,
      containDueAt: securityCase.containDueAt,
      acknowledgeWarnedAt: securityCase.acknowledgeWarnedAt,
      acknowledgeMissedAt: securityCase.acknowledgeMissedAt,
      containWarnedAt: securityCase.containWarnedAt,
      containMissedAt: securityCase.containMissedAt,
    };
    // Its targets move as any change of priority moves them; met or missed ones stay.
    const targets: SecurityCaseTargetWrite = getDueTimesAfterPriorityChange({
      securityCase: moments,
      newPriority: derived,
      isRising,
      now: data.now,
    });
    const bookkeeping: {
      nextDueAt: Date | null;
      nextTargetCheckAt: Date | null;
    } = getTargetBookkeeping({
      securityCase: { ...moments, ...targets },
      priority: derived,
    });
    const set: Record<string, unknown> = {
      securityCasePriorityId: derived.id.toString(),
      ...targets,
      nextDueAt: bookkeeping.nextDueAt,
      nextTargetCheckAt: bookkeeping.nextTargetCheckAt,
    };

    // People were told about it at no priority more urgent than it has now.
    if (
      securityCase.notifiedSecurityCasePriorityId &&
      SecurityCasePriorities.isMoreUrgent(
        priorities,
        securityCase.notifiedSecurityCasePriorityId,
        derived.id,
      )
    ) {
      set["notifiedSecurityCasePriorityId"] = derived.id.toString();
    }

    const entries: Array<[string, unknown]> = Object.entries(set);
    const assignments: string = entries
      .map(([column]: [string, unknown], index: number): string => {
        return `"${column}" = $${index + 4}`;
      })
      .join(", ");
    // Only while it still has the priority it was read with: a change made meanwhile stands.
    const written: Array<Record<string, unknown>> = await this.query(
      `UPDATE "SecurityCase" SET ${assignments}, "updatedAt" = now(), "version" = "version" + 1 WHERE "_id" = $1 AND "projectId" = $2 AND "securityCasePriorityId" IS NOT DISTINCT FROM $3 RETURNING "_id"`,
      [
        caseId,
        data.projectId.toString(),
        securityCase.securityCasePriorityId,
        ...entries.map(([, value]: [string, unknown]): unknown => {
          return value;
        }),
      ],
    );

    if (written.length === 0) {
      return false;
    }

    await SecurityCaseFeedService.createSecurityCaseFeedItem({
      projectId: data.projectId,
      securityCaseId: new ObjectID(caseId),
      feedInfoInMarkdown: erasedCasePriorityMarkdown({
        priorityName: derived.name || "",
      }),
      eventType: SecurityCaseFeedEventType.PriorityChanged,
      displayColor: Gray500,
    });

    return true;
  }

  /*
   * One alert or incident a match on the person opened, given the severity
   * a match with no score gets, where nobody set it by hand. Called before
   * its description loses the score, which says what its band was: a run
   * that stops in between finds it again. Never throws; true when it moved.
   */
  public static async rederiveSeriesSeverity(data: {
    projectId: ObjectID;
    table: "Alert" | "Incident";
    record: MatchSeriesRecord;
  }): Promise<boolean> {
    try {
      return await this.rederiveOne(data);
    } catch (error) {
      logger.error(
        `SecurityUserErasureRederive: could not work out the severity of ${data.table} ${data.record.id} again:`,
      );
      logger.error(error);
      return false;
    }
  }

  private static async rederiveOne(data: {
    projectId: ObjectID;
    table: "Alert" | "Incident";
    record: MatchSeriesRecord;
  }): Promise<boolean> {
    const words: (typeof TABLE_WORDS)["Alert"] = TABLE_WORDS[data.table];
    const band: OcsfSeverity | null = getStatedConfidenceBand(
      data.record.description,
    );

    // No score stated: the match had none, or it went already.
    if (
      !band ||
      band === ERASED_THREAT_INTEL_SEVERITY ||
      !isUuid(data.record.id)
    ) {
      return false;
    }

    // The severity the feed names, which every match it opens takes whatever its score.
    const feeds: Array<Record<string, unknown>> = isUuid(data.record.feedId)
      ? await this.query(
          `SELECT "${words.feedSeverityColumn}" FROM "ThreatIntelFeed" WHERE "_id" = $1 AND "projectId" = $2`,
          [data.record.feedId, data.projectId.toString()],
        )
      : [];
    const explicitSeverityId: ObjectID | undefined = feeds[0]?.[
      words.feedSeverityColumn
    ]
      ? new ObjectID(String(feeds[0]![words.feedSeverityColumn]))
      : undefined;
    const resolve: typeof resolveAlertSeverityIdForProject =
      data.table === "Alert"
        ? resolveAlertSeverityIdForProject
        : resolveIncidentSeverityIdForProject;
    const [fromBand, unscored]: [ObjectID | null, ObjectID | null] =
      await Promise.all([
        resolve({
          projectId: data.projectId,
          explicitSeverityId,
          severityLabel: band,
          isSevere: isSevereBand(band),
        }),
        resolve({
          projectId: data.projectId,
          explicitSeverityId,
          severityLabel: ERASED_THREAT_INTEL_SEVERITY,
          isSevere: isSevereBand(ERASED_THREAT_INTEL_SEVERITY),
        }),
      ]);

    if (!fromBand || !unscored || sameId(fromBand, unscored)) {
      return false;
    }

    const records: Array<Record<string, unknown>> = await this.query(
      `SELECT "${words.severityColumn}" FROM "${data.table}" WHERE "_id" = $1 AND "projectId" = $2`,
      [data.record.id, data.projectId.toString()],
    );
    const severityId: string | null = records[0]?.[words.severityColumn]
      ? String(records[0]![words.severityColumn])
      : null;

    // Not the one the band gave: somebody, or something, set it.
    if (!sameId(severityId, fromBand)) {
      return false;
    }

    // A change of its severity on its feed: set by hand.
    const changes: Array<Record<string, unknown>> = await this.query(
      `SELECT "_id" FROM "${words.feedTable}" WHERE "projectId" = $1 AND "${words.feedIdColumn}" = $2 AND "${words.feedTypeColumn}" = $3 AND strpos(COALESCE("feedInfoInMarkdown", ''), $4) > 0 LIMIT 1`,
      [
        data.projectId.toString(),
        data.record.id,
        words.updatedType,
        words.changeMarker,
      ],
    );

    if (changes.length > 0) {
      return false;
    }

    const written: Array<Record<string, unknown>> = await this.query(
      `UPDATE "${data.table}" SET "${words.severityColumn}" = $3 WHERE "_id" = $1 AND "projectId" = $2 AND "${words.severityColumn}" = $4 RETURNING "_id"`,
      [
        data.record.id,
        data.projectId.toString(),
        unscored.toString(),
        fromBand.toString(),
      ],
    );

    if (written.length === 0) {
      return false;
    }

    const names: Map<string, string> = new Map(
      (
        await this.query(
          `SELECT "_id", "name" FROM "${words.severityTable}" WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[])`,
          [
            data.projectId.toString(),
            [fromBand.toString(), unscored.toString()],
          ],
        )
      ).map((row: Record<string, unknown>): [string, string] => {
        return [String(row["_id"]).toLowerCase(), String(row["name"] || "")];
      }),
    );
    const fromName: string = names.get(fromBand.toString().toLowerCase()) || "";
    const unscoredName: string =
      names.get(unscored.toString().toLowerCase()) || "";

    // The line that announced it names the severity it has now.
    if (fromName && unscoredName) {
      await this.query(
        `UPDATE "${words.feedTable}" SET "feedInfoInMarkdown" = replace("feedInfoInMarkdown", $4, $5) WHERE "projectId" = $1 AND "${words.feedIdColumn}" = $2 AND "${words.feedTypeColumn}" = $3 AND strpos(COALESCE("feedInfoInMarkdown", ''), $4) > 0 RETURNING "_id"`,
        [
          data.projectId.toString(),
          data.record.id,
          words.createdType,
          createdSeverityLine(fromName),
          createdSeverityLine(unscoredName),
        ],
      );
    }

    await this.afterSeverityRederived({
      projectId: data.projectId,
      table: data.table,
      id: new ObjectID(data.record.id),
      severityName: unscoredName,
    });

    return true;
  }

  /*
   * What follows a change of severity and tells nobody: a line on the
   * record's feed posted nowhere, its reminders on its new severity's rule,
   * and an incident's SLA deadlines. No on-call policy runs again.
   */
  private static async afterSeverityRederived(data: {
    projectId: ObjectID;
    table: "Alert" | "Incident";
    id: ObjectID;
    severityName: string;
  }): Promise<void> {
    const markdown: string = erasedSeverityMarkdown({
      severityName: data.severityName,
      record: TABLE_WORDS[data.table].record,
    });

    if (data.table === "Alert") {
      await AlertFeedService.createAlertFeedItem({
        alertId: data.id,
        projectId: data.projectId,
        alertFeedEventType: AlertFeedEventType.AlertUpdated,
        displayColor: Gray500,
        feedInfoInMarkdown: markdown,
      });

      try {
        await AlertService.refreshReminderSchedule({
          alertId: data.id,
          projectId: data.projectId,
        });
      } catch (error) {
        logger.error(
          `SecurityUserErasureRederive: could not move alert ${data.id.toString()}'s reminders onto its new severity:`,
        );
        logger.error(error);
      }

      return;
    }

    await IncidentFeedService.createIncidentFeedItem({
      incidentId: data.id,
      projectId: data.projectId,
      incidentFeedEventType: IncidentFeedEventType.IncidentUpdated,
      displayColor: Gray500,
      feedInfoInMarkdown: markdown,
    });

    for (const [what, step] of [
      [
        "reminders",
        (): Promise<void> => {
          return IncidentService.refreshReminderSchedule({
            incidentId: data.id,
            projectId: data.projectId,
          });
        },
      ],
      [
        "SLA deadlines",
        (): Promise<void> => {
          return IncidentSlaService.recalculateDeadlines({
            incidentId: data.id,
          });
        },
      ],
    ] as Array<[string, () => Promise<void>]>) {
      try {
        await step();
      } catch (error) {
        logger.error(
          `SecurityUserErasureRederive: could not move incident ${data.id.toString()}'s ${what} onto its new severity:`,
        );
        logger.error(error);
      }
    }
  }
}
