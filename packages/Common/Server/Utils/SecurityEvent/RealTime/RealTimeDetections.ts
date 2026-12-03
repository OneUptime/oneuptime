import DetectionRule from "../../../../Models/DatabaseModels/DetectionRule";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  DETECTION_REAL_TIME_RULES_MAX,
  doesRealTimeRuleCountInWindows,
  getDetectionDefinitionRules,
} from "../../../../Types/SecurityEvent/RealTimeDetection";
import {
  DetectionRuleDefinition,
  SigmaRuleReferenceResolver,
} from "../../../../Types/SecurityEvent/SigmaCorrelation";
import SigmaRule from "../../../../Types/SecurityEvent/SigmaRule";
import SigmaRuleSetParser from "../../../../Utils/SecurityEvent/Sigma/SigmaRuleSetParser";
import DetectionRuleService from "../../../Services/DetectionRuleService";
import ProjectSigmaRules from "../Correlation/ProjectSigmaRules";
import { EventLoopBudget } from "../../EventLoop";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import { screenSecurityEventRow } from "./RealTimeEventScreen";
import RealTimeJobs, {
  REAL_TIME_EVENTS_PER_JOB,
  REAL_TIME_RULES_CACHE_TTL_MS,
  RealTimeArrival,
  RealTimeCandidate,
  RealTimeJobData,
  RealTimeJobRule,
} from "./RealTimeJobs";
import OldestKeyMap from "../../../../Utils/OldestKeyMap";

// The jobs are RealTimeJobs': named here too, for the paths that write events and the Worker.
export {
  REAL_TIME_DETECTION_JOB,
  REAL_TIME_EVENTS_PER_JOB,
  REAL_TIME_FIRST_DELAY_MS,
  REAL_TIME_MAX_ATTEMPTS,
  REAL_TIME_RULES_CACHE_TTL_MS,
} from "./RealTimeJobs";
export type {
  RealTimeArrival,
  RealTimeCandidate,
  RealTimeJobData,
  RealTimeJobRule,
} from "./RealTimeJobs";

/*
 * REAL-TIME DETECTION RULES (Types/SecurityEvent/RealTimeDetection): a rule
 * checks events as they reach OneUptime.
 *
 * Every path that writes security events from a source - the ingest API,
 * the connections, Your logs, Your OneUptime data, Data Security's changes -
 * hands the rows it just wrote to `screen`. It reads the project's real-time
 * rules (kept for REAL_TIME_RULES_CACHE_TTL_MS, so a rule turned on or off
 * takes effect within half a minute) and screens every row against each in
 * memory (RealTimeEventScreen), never throwing into the write: a single
 * rule against its own detection, a correlation against each rule it reads.
 * The events some rule may match get a job, a few seconds later
 * (RealTimeDetectionJob), with every rule they may match (#12268): one count
 * of whether they can be read yet, then each rule's own query, which does
 * what a scheduled run does with what matches: an alert, an incident if
 * asked for, a finding, a case, risk. A rule that fires on one event reads
 * just its events, by id, in the seconds the write arrived in; one that
 * counts, and a correlation, read the window of its interval they fall in,
 * as it stood when they arrived.
 *
 * The engine's own findings are written past this - a finding is not an
 * event a source sent - and so is the setup test's attack, which runs every
 * rule over its own events (SecuritySetup).
 *
 * A rule that starts to run in real time gets a handover (RealTimeJobs):
 * one read of what arrived since its schedule stopped, until every
 * process screens for it.
 */

// The most projects whose rules one process keeps; the oldest go first.
export const REAL_TIME_RULES_CACHE_MAX_PROJECTS: number = 10000;

// The most candidates one rule takes from one write; a rule that matches more is too noisy for real time.
export const REAL_TIME_MAX_CANDIDATES_PER_WRITE: number = 5000;

// Room around the events' own times for the confirming read.
export const REAL_TIME_TIME_PADDING_MS: number = 1000;

/*
 * When these rows arrived (createdAt), from the first second to the last;
 * undefined when one of them does not say, as a read by it would leave
 * that one out.
 */
export function getRealTimeArrival(
  rows: Array<JSONObject>,
): RealTimeArrival | undefined {
  let firstMs: number | null = null;
  let lastMs: number | null = null;

  for (const row of rows) {
    const createdAt: Date | null = readRowTime(row["createdAt"]);

    if (!createdAt) {
      return undefined;
    }

    const ms: number = createdAt.getTime();

    firstMs = firstMs === null ? ms : Math.min(firstMs, ms);
    lastMs = lastMs === null ? ms : Math.max(lastMs, ms);
  }

  if (firstMs === null || lastMs === null) {
    return undefined;
  }

  // Whole seconds, as createdAt keeps them: the first down, the last up.
  return {
    startTime: new Date(Math.floor(firstMs / 1000) * 1000).toISOString(),
    endTime: new Date(Math.ceil(lastMs / 1000) * 1000).toISOString(),
  };
}

export interface RealTimeRule {
  id: string;
  // What a row is screened against: the rule, or every rule a correlation reads.
  rules: Array<SigmaRule>;
  // A correlation, or a rule that waits for a count: it reads a window around its events.
  countsInWindows: boolean;
}

interface CachedProject {
  loadedAtMs: number;
  rules: Array<RealTimeRule>;
}

// A row's time as it is written for ClickHouse ("2026-10-30 09:00:00.000"), as a Date.
export function readRowTime(value: JSONValue | undefined): Date | null {
  const text: string = typeof value === "string" ? value.trim() : "";

  if (!text) {
    return null;
  }

  const date: Date = new Date(
    text.includes("T") ? text : `${text.replace(" ", "T")}Z`,
  );

  return Number.isNaN(date.getTime()) ? null : date;
}

export default class RealTimeDetections {
  private static cache: OldestKeyMap<string, CachedProject> =
    new OldestKeyMap();
  private static loading: Map<string, Promise<Array<RealTimeRule>>> = new Map();

  // Forget every project's rules: tests, and nothing else.
  public static clearCache(): void {
    this.cache.clear();
    this.loading.clear();
  }

  // The project's real-time rules, from the cache while it is fresh.
  public static async getRules(
    projectId: ObjectID,
  ): Promise<Array<RealTimeRule>> {
    const key: string = projectId.toString();
    const cached: CachedProject | undefined = this.cache.get(key);
    const now: number = OneUptimeDate.getCurrentDate().getTime();

    if (cached && now - cached.loadedAtMs < REAL_TIME_RULES_CACHE_TTL_MS) {
      return cached.rules;
    }

    // One read at a time per project, however many writes arrive meanwhile.
    let load: Promise<Array<RealTimeRule>> | undefined = this.loading.get(key);

    if (!load) {
      load = this.loadRules(projectId).finally((): void => {
        this.loading.delete(key);
      });
      this.loading.set(key, load);
    }

    const rules: Array<RealTimeRule> = await load;

    this.cache.delete(key);

    // The oldest project's rules make room: a Map keeps the order they were set in.
    while (this.cache.size >= REAL_TIME_RULES_CACHE_MAX_PROJECTS) {
      const oldest: string | undefined = this.cache.oldestKey();

      if (oldest === undefined) {
        break;
      }

      this.cache.delete(oldest);
    }

    this.cache.set(key, { loadedAtMs: now, rules });

    return rules;
  }

  private static async loadRules(
    projectId: ObjectID,
  ): Promise<Array<RealTimeRule>> {
    const rules: Array<DetectionRule> = await DetectionRuleService.findBy({
      query: {
        projectId,
        isEnabled: true,
        isRealTime: true,
      },
      select: {
        _id: true,
        projectId: true,
        sigmaRuleYaml: true,
        matchCountThreshold: true,
        distinctCountField: true,
      },
      skip: 0,
      limit: DETECTION_REAL_TIME_RULES_MAX,
      props: {
        isRoot: true,
      },
    });

    const parsed: Array<RealTimeRule> = [];

    for (const rule of rules) {
      try {
        // A correlation naming a rule the project no longer has does not read: it is left out.
        const definition: DetectionRuleDefinition =
          await this.readDefinition(rule);

        if (rule.id) {
          parsed.push({
            id: rule.id.toString(),
            rules: getDetectionDefinitionRules(definition),
            countsInWindows: doesRealTimeRuleCountInWindows({
              definition,
              matchCountThreshold: rule.matchCountThreshold,
              distinctCountField: rule.distinctCountField,
            }),
          });
        }
      } catch (error) {
        logger.error(
          `RealTimeDetections: rule ${rule.id?.toString() || ""} could not be read:`,
        );
        logger.error(error);
      }
    }

    return parsed;
  }

  /*
   * A rule's YAML, parsed: a correlation that names rules its file does not
   * hold reads them from the project's other rules, as its runs do.
   */
  private static async readDefinition(
    rule: DetectionRule,
  ): Promise<DetectionRuleDefinition> {
    const definition: DetectionRuleDefinition = SigmaRuleSetParser.parse(
      rule.sigmaRuleYaml || "",
    );

    if (
      definition.kind === "single" ||
      definition.unresolvedReferences.length === 0 ||
      !rule.projectId
    ) {
      return definition;
    }

    const resolveReference: SigmaRuleReferenceResolver =
      await ProjectSigmaRules.load(rule.projectId, {
        excludeRuleId: rule.id || undefined,
      });

    return SigmaRuleSetParser.parse(rule.sigmaRuleYaml || "", {
      resolveReference,
    });
  }

  /*
   * A write's half: the rows it just stored, screened against the
   * project's real-time rules, and a confirming job queued for the events
   * some rule may match - every rule they may match in the one job, its
   * events in chunks of REAL_TIME_EVENTS_PER_JOB (#12268), queued together
   * (RealTimeJobs.enqueueAll, #12586). Returns how many jobs were queued.
   * Never throws: a write is never failed for a detection.
   */
  @CaptureSpan()
  public static async screen(data: {
    projectId: ObjectID;
    rows: Array<JSONObject>;
  }): Promise<number> {
    try {
      if (data.rows.length === 0) {
        return 0;
      }

      const rules: Array<RealTimeRule> = await this.getRules(data.projectId);

      if (rules.length === 0) {
        return 0;
      }

      /*
       * The event loop is handed back by the time the screening took, not
       * every so many rows: a row's screening grows with the rule's
       * detection and the row's fields, so a count held the loop for as
       * long as that many of the costliest took. One budget for the write,
       * asked before each row of each rule (EventLoop.ts, #8925).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();
      // The rows some rule may match, by their place in the write, as the events a job names.
      const candidates: Map<number, RealTimeCandidate> = new Map();
      // Each rule with candidates, and theirs: the rows' places in the write, in order.
      const screened: Array<{ rule: RealTimeRule; rows: Array<number> }> = [];

      for (const rule of rules) {
        const ruleRows: Array<number> = [];

        for (let index: number = 0; index < data.rows.length; index++) {
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }

          if (ruleRows.length >= REAL_TIME_MAX_CANDIDATES_PER_WRITE) {
            break;
          }

          const row: JSONObject = data.rows[index]!;
          const mayMatch: boolean = rule.rules.some(
            (screenedRule: SigmaRule): boolean => {
              return screenSecurityEventRow(screenedRule, row) !== "no";
            },
          );

          if (!mayMatch) {
            continue;
          }

          if (!candidates.has(index)) {
            const id: JSONValue | undefined = row["_id"];
            const time: Date | null = readRowTime(row["time"]);

            if (typeof id !== "string" || !id || !time) {
              continue;
            }

            candidates.set(index, { id, time: time.toISOString() });
          }

          ruleRows.push(index);
        }

        if (ruleRows.length > 0) {
          screened.push({ rule, rows: ruleRows });
        }
      }

      // The candidates in the order the write holds them, a job's worth at a time.
      const order: Array<number> = Array.from(candidates.keys()).sort(
        (a: number, b: number): number => {
          return a - b;
        },
      );
      const jobs: Array<RealTimeJobData> = [];

      for (
        let offset: number = 0;
        offset < order.length;
        offset += REAL_TIME_EVENTS_PER_JOB
      ) {
        const chunk: Array<number> = order.slice(
          offset,
          offset + REAL_TIME_EVENTS_PER_JOB,
        );
        const placeOf: Map<number, number> = new Map();

        chunk.forEach((index: number, place: number): void => {
          placeOf.set(index, place);
        });

        const jobRules: Array<RealTimeJobRule> = [];

        for (const entry of screened) {
          const places: Array<number> = [];

          for (const index of entry.rows) {
            const place: number | undefined = placeOf.get(index);

            if (place !== undefined) {
              places.push(place);
            }
          }

          if (places.length > 0) {
            jobRules.push({
              ruleId: entry.rule.id,
              events: places,
              ...(entry.rule.countsInWindows ? { countsInWindows: true } : {}),
            });
          }
        }

        const arrival: RealTimeArrival | undefined = getRealTimeArrival(
          chunk.map((index: number): JSONObject => {
            return data.rows[index]!;
          }),
        );

        jobs.push({
          projectId: data.projectId.toString(),
          events: chunk.map((index: number): RealTimeCandidate => {
            return candidates.get(index)!;
          }),
          rules: jobRules,
          attempt: 1,
          ...(arrival ? { arrival } : {}),
        });
      }

      await RealTimeJobs.enqueueAll(jobs);

      return jobs.length;
    } catch (error) {
      logger.error(
        `RealTimeDetections: events of project ${data.projectId.toString()} could not be screened:`,
      );
      logger.error(error);
      return 0;
    }
  }

  // A confirming job (RealTimeJobs.enqueue).
  public static async enqueue(job: RealTimeJobData): Promise<void> {
    await RealTimeJobs.enqueue(job);
  }
}
