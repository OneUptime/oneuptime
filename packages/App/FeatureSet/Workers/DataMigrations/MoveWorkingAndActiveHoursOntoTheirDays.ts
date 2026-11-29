import DataMigrationBase from "./DataMigrationBase";
import { describeWindows } from "./MoveWeeklyWindowsOntoTheirDays";
import { countWrittenRows } from "./RepairScheduleLayerRestrictionTypes";
import { MonitorFeedEventType } from "Common/Models/DatabaseModels/MonitorFeed";
import { OnCallDutyPolicyFeedEventType } from "Common/Models/DatabaseModels/OnCallDutyPolicyFeed";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "Common/Server/Services/DatabaseService";
import MonitorFeedService from "Common/Server/Services/MonitorFeedService";
import MonitorService from "Common/Server/Services/MonitorService";
import OnCallDutyPolicyFeedService from "Common/Server/Services/OnCallDutyPolicyFeedService";
import logger from "Common/Server/Utils/Logger";
import { Yellow500 } from "Common/Types/BrandColors";
import { JSONObject, ObjectType } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays, {
  StoredWindowRepair,
  StoredWindowState,
  StoredWindowsRepair,
} from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "Common/Types/OnCallDutyPolicy/WorkingHours";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "Common/Utils/Markdown/FeedMarkdown";

/*
 * ON-CALL RULES' WORKING HOURS AND MONITOR CRITERIA'S ACTIVE HOURS STORED ON
 * OTHER DAYS THAN THEY NAME, PUT ON THEIR DAYS WHERE THAT IS CLEARLY WHAT
 * WAS MEANT (#11522).
 *
 * A weekly window of an on-call rule's working hours, or of a monitor
 * criteria's active hours, is { startDay, startTime, endDay, endTime },
 * read in the rule's or the criteria's zone. It was read on the weekdays its
 * times fall on there, and startDay and endDay were never read: a rule
 * whose hours named Monday with a time on a Wednesday waited for Wednesday,
 * and a criteria was judged on Wednesdays. Writes are now held to the days
 * they name (OnCallRuleWhenToPageCheck, MonitorStepsActiveHoursDays). For
 * the windows already stored, once, as the server is upgraded, by the rule
 * schedule layers were repaired by in #11455
 * (WeeklyWindowDays.getStoredWindowRepair, MoveWeeklyWindowsOntoTheirDays):
 *
 *   - a day left out, or written another way (" monday"), is filled in from
 *     its time. It pages, or is judged, exactly as before: stored with no
 *     new version, and nobody told.
 *
 *   - a time on another day than its window names, and on that day in no
 *     time zone - a Monday dated on a Wednesday - was dated wrong: no writer
 *     OneUptime ships dates one so (the forms and Terraform date every time
 *     on the day it names), so an API, Terraform or MCP write took the date
 *     for a placeholder. The day it names is what was chosen, so the time
 *     is moved onto it, at the same time of day. It pages on its days from
 *     now on - which moves someone's paging hours, so it is never done in
 *     silence: the row gets a new version and updatedAt, the server logs
 *     it, and it is said on the record - on a monitor's feed, and for an
 *     on-call rule, which has no feed, on the feed of every on-call policy
 *     it pages, whose people are the ones paged at other times now. Each
 *     says which windows moved, from which days to which, and what to do
 *     if the old days were meant. The release notes say so too.
 *
 *   - a time on another day than its window names here, but on that day in
 *     another time zone, could have been dated there - by a client in
 *     another zone, or before the zone was changed through the API, which
 *     did not move the hours then. Whether the day or the moment was meant
 *     cannot be told, and moving it onto its day at the time it reads now
 *     would land on hours nobody picked. It is left as it pages, and logged;
 *     the rule's and the criteria's forms mark it to be checked, with the
 *     days it names and the days it is on.
 *
 * Hours in a zone OneUptime does not know are read on no clock - a rule
 * waits for none, a criteria is judged at every check - so they are left
 * alone. Monitor templates are read the same way, as every monitor made or
 * synced from one takes its steps; a template pages nobody, so its repair is
 * logged and not posted. A monitor test's steps are a run's, not kept.
 *
 * Each row is written only while it still holds what was read (a row saved
 * since keeps the save). Paged on the id, PAGE_SIZE rows a read. Safe to run
 * again, and two at once: a second run finds nothing to move or fill in.
 */

// How many rows a page reads.
export const PAGE_SIZE: number = 500;

// Below every id: where the first page starts.
export const FIRST_ID: string = "00000000-0000-0000-0000-000000000000";

const NAME: string = "MoveWorkingAndActiveHoursOntoTheirDays";

// One kind of on-call rule: its table, and where it names the policies it pages.
export interface RuleTable {
  table: string;
  // What the rule is called in words: "alert on-call rule".
  kind: string;
  policiesTable: string;
  ruleColumn: string;
}

export const RULE_TABLES: ReadonlyArray<RuleTable> = [
  {
    table: "AlertOnCallRule",
    kind: "alert on-call rule",
    policiesTable: "AlertOnCallRuleOnCallDutyPolicy",
    ruleColumn: "alertOnCallRuleId",
  },
  {
    table: "IncidentOnCallRule",
    kind: "incident on-call rule",
    policiesTable: "IncidentOnCallRuleOnCallDutyPolicy",
    ruleColumn: "incidentOnCallRuleId",
  },
  {
    table: "AlertEpisodeOnCallRule",
    kind: "alert episode on-call rule",
    policiesTable: "AlertEpisodeOnCallRuleOnCallDutyPolicy",
    ruleColumn: "alertEpisodeOnCallRuleId",
  },
  {
    table: "IncidentEpisodeOnCallRule",
    kind: "incident episode on-call rule",
    policiesTable: "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
    ruleColumn: "incidentEpisodeOnCallRuleId",
  },
];

// A page of rules ($1 the id after which it starts, $2 its size), not deleted, with hours.
export function readRulesSql(rules: RuleTable): string {
  return `SELECT "_id" AS "id", "projectId" AS "projectId", "name" AS "name", "workingHours" AS "workingHours", "workingHoursTimezone" AS "timezone" FROM "${rules.table}" WHERE "_id" > $1::uuid AND "deletedAt" IS NULL AND "workingHours" IS NOT NULL ORDER BY "_id" ASC LIMIT $2`;
}

/*
 * A rule ($1) stored with its days filled in ($2), while it still holds
 * what was read ($3): it pages as before - no version or updatedAt.
 */
export function fillInRuleDaysSql(rules: RuleTable): string {
  return `UPDATE "${rules.table}" SET "workingHours" = $2::jsonb WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "workingHours" = $3::jsonb RETURNING "_id" AS "id"`;
}

// The same, for a rule whose windows move onto their days: a new version and updatedAt.
export function moveRuleOntoDaysSql(rules: RuleTable): string {
  return `UPDATE "${rules.table}" SET "workingHours" = $2::jsonb, "updatedAt" = now(), "version" = "version" + 1 WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "workingHours" = $3::jsonb RETURNING "_id" AS "id"`;
}

// The policies a rule ($1) pages.
export function readRulePoliciesSql(rules: RuleTable): string {
  return `SELECT "onCallDutyPolicyId" AS "id" FROM "${rules.policiesTable}" WHERE "${rules.ruleColumn}" = $1::uuid ORDER BY "onCallDutyPolicyId" ASC`;
}

// One table of monitor steps: monitors, which have a feed, and templates.
export interface StepsTable {
  table: string;
  nameColumn: string;
  isPosted: boolean;
}

export const MONITORS: StepsTable = {
  table: "Monitor",
  nameColumn: "name",
  isPosted: true,
};

export const MONITOR_TEMPLATES: StepsTable = {
  table: "MonitorTemplate",
  nameColumn: "templateName",
  isPosted: false,
};

export function readStepsSql(steps: StepsTable): string {
  return `SELECT "_id" AS "id", "projectId" AS "projectId", "${steps.nameColumn}" AS "name", "monitorSteps" AS "monitorSteps" FROM "${steps.table}" WHERE "_id" > $1::uuid AND "deletedAt" IS NULL AND "monitorSteps" IS NOT NULL ORDER BY "_id" ASC LIMIT $2`;
}

export function fillInStepsDaysSql(steps: StepsTable): string {
  return `UPDATE "${steps.table}" SET "monitorSteps" = $2::jsonb WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "monitorSteps" = $3::jsonb RETURNING "_id" AS "id"`;
}

export function moveStepsOntoDaysSql(steps: StepsTable): string {
  return `UPDATE "${steps.table}" SET "monitorSteps" = $2::jsonb, "updatedAt" = now(), "version" = "version" + 1 WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "monitorSteps" = $3::jsonb RETURNING "_id" AS "id"`;
}

// What reading stored hours again comes to.
export interface StoredHoursRead {
  // As they are to be stored, or null when they are to be left as they are.
  stored: JSONObject | null;
  // Whether a window moves onto its days: it pages otherwise from now on.
  pagesOtherwise: boolean;
  repair: StoredWindowsRepair;
  timezone: string;
}

function isObject(value: unknown): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

/*
 * Stored hours read again in their zone: null for hours that are not
 * Weekly RestrictionTimes, or in no zone OneUptime knows. What is stored is
 * the value as it was, but for its windows: every other key - the type
 * under either spelling - is kept.
 */
export function readStoredHours(
  raw: unknown,
  timezone: string | null | undefined,
): StoredHoursRead | null {
  if (
    !isObject(raw) ||
    raw["_type"] !== ObjectType.RestrictionTimes ||
    !isObject(raw["value"]) ||
    !WorkingHours.isKnownTimezone(timezone)
  ) {
    return null;
  }

  let restriction: RestrictionTimes;

  try {
    restriction = RestrictionTimes.fromJSON(raw);
  } catch {
    return null;
  }

  if (
    restriction.restrictionType !== RestrictionType.Weekly ||
    !Array.isArray(restriction.weeklyRestrictionTimes)
  ) {
    return null;
  }

  const zone: string = timezone!.trim();
  const repair: StoredWindowsRepair = WeeklyWindowDays.getStoredWindowsRepair(
    restriction,
    zone,
  );

  if (!repair.isChanged) {
    return {
      stored: null,
      pagesOtherwise: false,
      repair: repair,
      timezone: zone,
    };
  }

  return {
    stored: {
      ...raw,
      value: {
        ...(raw["value"] as JSONObject),
        weeklyRestrictionTimes: JSONFunctions.serialize({
          windows: repair.windows as unknown as Array<JSONObject>,
        })["windows"] as Array<JSONObject>,
      },
    },
    pagesOtherwise: repair.pagesOtherwise,
    repair: repair,
    timezone: zone,
  };
}

// One criteria of stored steps, its hours read again.
export interface StoredCriteriaRead {
  name: string;
  read: StoredHoursRead;
}

export interface StoredStepsRead {
  // The steps as they are to be stored, or null when they stay as they are.
  stored: JSONObject | null;
  pagesOtherwise: boolean;
  criteria: Array<StoredCriteriaRead>;
}

// The value of a typed JSON object ({_type, value}) as stored, else null.
function valueOf(raw: unknown, type: string): JSONObject | null {
  return isObject(raw) && raw["_type"] === type && isObject(raw["value"])
    ? (raw["value"] as JSONObject)
    : null;
}

/*
 * A monitor's or a template's stored steps read again, criteria by
 * criteria, each in its own zone. The steps are walked as they are stored -
 * MonitorSteps, MonitorStep, MonitorCriteria, MonitorCriteriaInstance - and
 * only a criteria's activeHours is replaced, so nothing else of them moves.
 */
export function readStoredSteps(raw: unknown): StoredStepsRead | null {
  const steps: JSONObject | null = valueOf(raw, ObjectType.MonitorSteps);

  if (!steps || !Array.isArray(steps["monitorStepsInstanceArray"])) {
    return null;
  }

  const copy: JSONObject = JSON.parse(JSON.stringify(raw)) as JSONObject;
  const copiedSteps: Array<unknown> = (copy["value"] as JSONObject)[
    "monitorStepsInstanceArray"
  ] as Array<unknown>;

  const criteria: Array<StoredCriteriaRead> = [];
  let isChanged: boolean = false;

  for (const step of copiedSteps) {
    const monitorCriteria: JSONObject | null = valueOf(
      valueOf(step, ObjectType.MonitorStep)?.["monitorCriteria"],
      ObjectType.MonitorCriteria,
    );
    const instances: unknown =
      monitorCriteria?.["monitorCriteriaInstanceArray"];

    if (!Array.isArray(instances)) {
      continue;
    }

    for (const instance of instances) {
      const value: JSONObject | null = valueOf(
        instance,
        ObjectType.MonitorCriteriaInstance,
      );

      if (!value || !value["activeHours"]) {
        continue;
      }

      const read: StoredHoursRead | null = readStoredHours(
        value["activeHours"],
        typeof value["activeHoursTimezone"] === "string"
          ? (value["activeHoursTimezone"] as string)
          : null,
      );

      if (!read) {
        continue;
      }

      criteria.push({ name: String(value["name"] || ""), read: read });

      if (read.stored) {
        value["activeHours"] = read.stored;
        isChanged = true;
      }
    }
  }

  return {
    stored: isChanged ? copy : null,
    pagesOtherwise: criteria.some((one: StoredCriteriaRead): boolean => {
      return one.read.pagesOtherwise;
    }),
    criteria: criteria,
  };
}

/*
 * The windows of a read that moved, in words a feed reads: "named Monday to
 * Monday, on Wednesday to Wednesday until now".
 */
export function getMovedWindowsMarkdown(
  repair: StoredWindowsRepair,
): MarkdownText {
  return FeedMarkdown.bulletList(
    repair.repairs
      .filter((window: StoredWindowRepair): boolean => {
        return window.state === StoredWindowState.MovedOntoItsDays;
      })
      .map((window: StoredWindowRepair): MarkdownText => {
        return mdText`named **${window.start.dayAsRead || ""}** to **${window.end.dayAsRead || ""}**, on ${window.start.fallsOn || ""} to ${window.end.fallsOn || ""} until now`;
      }),
  );
}

// What a monitor's feed says of the criteria whose active hours moved.
export function getMonitorFeedMarkdown(
  criteria: Array<StoredCriteriaRead>,
): MarkdownText {
  const moved: Array<MarkdownText> = criteria
    .filter((one: StoredCriteriaRead): boolean => {
      return one.read.pagesOtherwise;
    })
    .map((one: StoredCriteriaRead): MarkdownText => {
      return mdText`Criteria **${one.name}**, in ${one.read.timezone}:

${getMovedWindowsMarkdown(one.read.repair)}`;
    });

  return mdText`📅 **Active hours now judged on the days they name.**

A criteria's active hours were judged on the days their times fell on, not the days they named. Upgrading OneUptime moved these onto the days they name, at the same times of day:

${FeedMarkdown.join(moved, "\n\n")}

If you meant the days they were on, pick them in the criteria's settings.`;
}

// What an on-call policy's feed says of a rule that pages it whose working hours moved.
export function getPolicyFeedMarkdown(data: {
  ruleName: string;
  kind: string;
  read: StoredHoursRead;
}): MarkdownText {
  return mdText`📅 **The working hours of ${data.kind} ${data.ruleName} are now on the days they name.**

It held its pages until the days its working hours' times fell on in ${data.read.timezone}, not the days they named. Upgrading OneUptime moved them onto the days they name, at the same times of day, so it pages this policy then:

${getMovedWindowsMarkdown(data.read.repair)}

If you meant the days they were on, pick them in the rule's working hours.`;
}

// A row of a page, as read.
interface RuleRow {
  id: string;
  projectId: string | null;
  name: string | null;
  workingHours: unknown;
  timezone: string | null;
}

interface StepsRow {
  id: string;
  projectId: string | null;
  name: string | null;
  monitorSteps: unknown;
}

// What a run did: how many rows of each kind, for its last line.
export interface MigrationCounts {
  moved: number;
  filledIn: number;
  toCheck: number;
}

type ModelRepository = ReturnType<DatabaseService<BaseModel>["getRepository"]>;

export default class MoveWorkingAndActiveHoursOntoTheirDays extends DataMigrationBase {
  public constructor() {
    super(NAME);
  }

  public override async migrate(): Promise<void> {
    const repository: ModelRepository = (
      MonitorService as unknown as DatabaseService<BaseModel>
    ).getRepository();

    const rules: MigrationCounts = { moved: 0, filledIn: 0, toCheck: 0 };

    for (const table of RULE_TABLES) {
      await MoveWorkingAndActiveHoursOntoTheirDays.migrateRules({
        repository: repository,
        rules: table,
        counts: rules,
      });
    }

    const monitors: MigrationCounts = { moved: 0, filledIn: 0, toCheck: 0 };
    const templates: MigrationCounts = { moved: 0, filledIn: 0, toCheck: 0 };

    await MoveWorkingAndActiveHoursOntoTheirDays.migrateSteps({
      repository: repository,
      steps: MONITORS,
      counts: monitors,
    });
    await MoveWorkingAndActiveHoursOntoTheirDays.migrateSteps({
      repository: repository,
      steps: MONITOR_TEMPLATES,
      counts: templates,
    });

    logger.info(
      `${NAME}: on-call rules: ${rules.moved} moved onto the days their working hours name, ${rules.filledIn} had days filled in, paging as before, ${rules.toCheck} have windows to check, left as they page. Monitors: ${monitors.moved} moved onto the days their criteria's active hours name, ${monitors.filledIn} filled in, ${monitors.toCheck} to check. Monitor templates: ${templates.moved} moved, ${templates.filledIn} filled in, ${templates.toCheck} to check.`,
      { service: "workers" },
    );
  }

  private static async migrateRules(data: {
    repository: ModelRepository;
    rules: RuleTable;
    counts: MigrationCounts;
  }): Promise<void> {
    let after: string = FIRST_ID;

    for (;;) {
      const rows: Array<RuleRow> = (await data.repository.manager.query(
        readRulesSql(data.rules),
        [after, PAGE_SIZE],
      )) as Array<RuleRow>;

      if (rows.length === 0) {
        break;
      }

      for (const row of rows) {
        const read: StoredHoursRead | null = readStoredHours(
          row.workingHours,
          row.timezone,
        );

        if (!read) {
          continue;
        }

        const toCheck: string = describeWindows(
          read.repair,
          StoredWindowState.ToCheck,
        );

        if (toCheck) {
          data.counts.toCheck++;

          logger.info(
            `${NAME}: ${data.rules.kind} ${row.id} (project ${row.projectId}) keeps working hours whose times fall on other days than they name in ${read.timezone}, but on those days in another zone: left as they page, and marked in the rule's form to be checked: ${toCheck}.`,
            { service: "workers", projectId: row.projectId || undefined },
          );
        }

        if (!read.stored) {
          continue;
        }

        const written: number = countWrittenRows(
          await data.repository.manager.query(
            read.pagesOtherwise
              ? moveRuleOntoDaysSql(data.rules)
              : fillInRuleDaysSql(data.rules),
            [
              row.id,
              JSON.stringify(read.stored),
              JSON.stringify(row.workingHours),
            ],
          ),
        );

        // Saved since it was read: the save stands.
        if (written === 0) {
          continue;
        }

        if (!read.pagesOtherwise) {
          data.counts.filledIn++;
          continue;
        }

        data.counts.moved++;

        logger.info(
          `${NAME}: moved the working hours of ${data.rules.kind} ${row.id} (project ${row.projectId}) onto the days they name, in ${read.timezone}: ${describeWindows(read.repair, StoredWindowState.MovedOntoItsDays)}.`,
          { service: "workers", projectId: row.projectId || undefined },
        );

        await MoveWorkingAndActiveHoursOntoTheirDays.tellRulePolicies({
          repository: data.repository,
          rules: data.rules,
          row: row,
          read: read,
        });
      }

      after = rows[rows.length - 1]!.id;

      if (rows.length < PAGE_SIZE) {
        break;
      }
    }
  }

  private static async migrateSteps(data: {
    repository: ModelRepository;
    steps: StepsTable;
    counts: MigrationCounts;
  }): Promise<void> {
    let after: string = FIRST_ID;

    for (;;) {
      const rows: Array<StepsRow> = (await data.repository.manager.query(
        readStepsSql(data.steps),
        [after, PAGE_SIZE],
      )) as Array<StepsRow>;

      if (rows.length === 0) {
        break;
      }

      for (const row of rows) {
        const read: StoredStepsRead | null = readStoredSteps(row.monitorSteps);

        if (!read) {
          continue;
        }

        const toCheck: Array<string> = read.criteria
          .map((one: StoredCriteriaRead): string => {
            const windows: string = describeWindows(
              one.read.repair,
              StoredWindowState.ToCheck,
            );

            return windows
              ? `criteria "${one.name}" in ${one.read.timezone}: ${windows}`
              : "";
          })
          .filter((line: string): boolean => {
            return Boolean(line);
          });

        if (toCheck.length > 0) {
          data.counts.toCheck++;

          logger.info(
            `${NAME}: ${data.steps.table} ${row.id} (project ${row.projectId}) keeps active hours whose times fall on other days than they name, but on those days in another zone: left as they are judged, and marked in the criteria's form to be checked: ${toCheck.join("; ")}.`,
            { service: "workers", projectId: row.projectId || undefined },
          );
        }

        if (!read.stored) {
          continue;
        }

        const written: number = countWrittenRows(
          await data.repository.manager.query(
            read.pagesOtherwise
              ? moveStepsOntoDaysSql(data.steps)
              : fillInStepsDaysSql(data.steps),
            [
              row.id,
              JSON.stringify(read.stored),
              JSON.stringify(row.monitorSteps),
            ],
          ),
        );

        if (written === 0) {
          continue;
        }

        if (!read.pagesOtherwise) {
          data.counts.filledIn++;
          continue;
        }

        data.counts.moved++;

        logger.info(
          `${NAME}: moved the active hours of ${data.steps.table} ${row.id} (project ${row.projectId}) onto the days they name: ${read.criteria
            .filter((one: StoredCriteriaRead): boolean => {
              return one.read.pagesOtherwise;
            })
            .map((one: StoredCriteriaRead): string => {
              return `criteria "${one.name}" in ${one.read.timezone}: ${describeWindows(one.read.repair, StoredWindowState.MovedOntoItsDays)}`;
            })
            .join("; ")}.`,
          { service: "workers", projectId: row.projectId || undefined },
        );

        if (data.steps.isPosted && row.projectId) {
          await MoveWorkingAndActiveHoursOntoTheirDays.tellMonitor({
            row: row,
            read: read,
          });
        }
      }

      after = rows[rows.length - 1]!.id;

      if (rows.length < PAGE_SIZE) {
        break;
      }
    }
  }

  /*
   * A moved monitor says so on its feed. Best effort: its steps are moved
   * whether or not its feed takes the word, and the server's log has it.
   */
  private static async tellMonitor(data: {
    row: StepsRow;
    read: StoredStepsRead;
  }): Promise<void> {
    try {
      await MonitorFeedService.createMonitorFeedItem({
        monitorId: new ObjectID(data.row.id),
        projectId: new ObjectID(data.row.projectId!),
        monitorFeedEventType: MonitorFeedEventType.MonitorUpdated,
        displayColor: Yellow500,
        feedInfoInMarkdown: getMonitorFeedMarkdown(
          data.read.criteria,
        ).toString(),
      });
    } catch (err) {
      logger.error(`${NAME}: could not tell monitor ${data.row.id}'s feed:`, {
        service: "workers",
      });
      logger.error(err, { service: "workers" });
    }
  }

  /*
   * A moved rule says so on the feed of each policy it pages: a rule has no
   * feed, and those policies' people are paged at other times now. Best
   * effort, as for a monitor.
   */
  private static async tellRulePolicies(data: {
    repository: ModelRepository;
    rules: RuleTable;
    row: RuleRow;
    read: StoredHoursRead;
  }): Promise<void> {
    if (!data.row.projectId) {
      return;
    }

    try {
      const policies: Array<{ id: string }> =
        (await data.repository.manager.query(readRulePoliciesSql(data.rules), [
          data.row.id,
        ])) as Array<{ id: string }>;

      for (const policy of policies) {
        await OnCallDutyPolicyFeedService.createOnCallDutyPolicyFeedItem({
          onCallDutyPolicyId: new ObjectID(policy.id),
          projectId: new ObjectID(data.row.projectId),
          onCallDutyPolicyFeedEventType:
            OnCallDutyPolicyFeedEventType.OnCallRuleChanged,
          displayColor: Yellow500,
          feedInfoInMarkdown: getPolicyFeedMarkdown({
            ruleName: data.row.name || "",
            kind: data.rules.kind,
            read: data.read,
          }).toString(),
        });
      }
    } catch (err) {
      logger.error(
        `${NAME}: could not tell the policies of ${data.rules.kind} ${data.row.id}:`,
        { service: "workers" },
      );
      logger.error(err, { service: "workers" });
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Nothing to undo: rolled back, these windows would again be on other
     * days than they name.
     */
    return;
  }
}
