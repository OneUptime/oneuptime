import DetectionRule from "../../../../Models/DatabaseModels/DetectionRule";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { DETECTION_MAX_WINDOWS_PER_RUN } from "../../../../Types/SecurityEvent/DetectionFindingConstants";
import { DETECTION_REAL_TIME_RULES_MAX } from "../../../../Types/SecurityEvent/RealTimeDetection";
import {
  DbJSONResponse,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import DetectionRuleService from "../../../Services/DetectionRuleService";
import SecurityEventService from "../../../Services/SecurityEventService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import DetectionRuleEvaluator, {
  DETECTION_RULE_REAL_TIME_SELECT,
  DetectionRuleCountWindow,
} from "../DetectionRuleEvaluator";
import RealTimeDetections, {
  REAL_TIME_TIME_PADDING_MS,
} from "./RealTimeDetections";
import {
  REAL_TIME_EVENTS_PER_JOB,
  REAL_TIME_MAX_ATTEMPTS,
  RealTimeArrival,
  RealTimeCandidate,
  RealTimeJobData,
  RealTimeJobRule,
  RealTimeWindow,
  doesRealTimeJobCountInWindows,
} from "./RealTimeJobs";

/*
 * THE WORKER'S HALF OF A REAL-TIME RULE (RealTimeDetections screens, this
 * confirms): the candidates one write handed the project's real-time rules,
 * confirmed with each rule's own query - exceptions and watchlists included
 * - once they can be read (DetectionRuleEvaluator.evaluateRealTime), which
 * does what a scheduled run does with what matches.
 *
 * One job is for every rule some of its events may match (#12268): the
 * rules are read at once, and one count tells whether the events can all be
 * read yet. A rule that fires on one event then reads just its events, by
 * id, in the seconds the write arrived in (createdAt), so the table's index
 * of arrival seconds skips every granule the write is not in, however far
 * apart its events happened. A rule that counts, and a correlation, read the
 * window of the rule's interval around them instead - every event of it,
 * whenever it arrived - at most DETECTION_MAX_WINDOWS_PER_RUN windows a job,
 * as a scheduled run reads; a job that goes on from this one reads the rest.
 *
 * Kept apart from the screen, so every path that writes security events
 * loads the screen alone and never the engine.
 *
 * A handover (RealTimeJobs) names a window instead: every event that
 * arrived in it is judged, for a rule that has just started to run in real
 * time.
 */

type TimeRange = { startTime: string; endTime: string };

function isRecord(value: unknown): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

/*
 * Two times (ISO 8601), read defensively: the first before the second - or,
 * when `mayBeOneSecond`, no later than it.
 */
function readTimeRange(
  value: unknown,
  mayBeOneSecond: boolean,
): TimeRange | undefined {
  if (!isRecord(value)) {
    return undefined;
  }

  const startTime: unknown = value["startTime"];
  const endTime: unknown = value["endTime"];

  if (typeof startTime !== "string" || typeof endTime !== "string") {
    return undefined;
  }

  const start: number = new Date(startTime).getTime();
  const end: number = new Date(endTime).getTime();

  if (
    Number.isNaN(start) ||
    Number.isNaN(end) ||
    start > end ||
    (start === end && !mayBeOneSecond)
  ) {
    return undefined;
  }

  return { startTime, endTime };
}

// A handover's window: two times, the first before the second.
function readRealTimeWindow(value: unknown): RealTimeWindow | undefined {
  return readTimeRange(value, false);
}

// When a confirmation's events arrived: two whole seconds, which may be the same one.
function readRealTimeArrival(value: unknown): RealTimeArrival | undefined {
  return readTimeRange(value, true);
}

function readRealTimeCandidate(value: unknown): RealTimeCandidate | null {
  if (!isRecord(value)) {
    return null;
  }

  const id: unknown = value["id"];
  const time: unknown = value["time"];

  if (
    typeof id !== "string" ||
    !id ||
    typeof time !== "string" ||
    Number.isNaN(new Date(time).getTime())
  ) {
    return null;
  }

  return { id, time };
}

/*
 * A confirmation's rules, read defensively: each with an id and the places
 * of its events in the job's `events`, as they are read (`placeOf`) - a
 * place no event is left at is dropped, and a rule left with none.
 */
function readRealTimeJobRules(
  value: Array<unknown>,
  placeOf: Map<number, number>,
): Array<RealTimeJobRule> {
  const rules: Array<RealTimeJobRule> = [];
  const seen: Set<string> = new Set();

  for (const item of value) {
    if (rules.length >= DETECTION_REAL_TIME_RULES_MAX) {
      break;
    }

    if (!isRecord(item)) {
      continue;
    }

    const ruleId: unknown = item["ruleId"];

    if (
      typeof ruleId !== "string" ||
      !ObjectID.isValidUUID(ruleId) ||
      seen.has(ruleId)
    ) {
      continue;
    }

    const places: Set<number> = new Set();

    for (const raw of Array.isArray(item["events"]) ? item["events"] : []) {
      const place: number | undefined =
        typeof raw === "number" ? placeOf.get(raw) : undefined;

      if (place !== undefined) {
        places.add(place);
      }
    }

    if (places.size === 0) {
      continue;
    }

    seen.add(ruleId);
    rules.push({
      ruleId,
      events: Array.from(places).sort((a: number, b: number): number => {
        return a - b;
      }),
      ...(item["countsInWindows"] === true ? { countsInWindows: true } : {}),
    });
  }

  return rules;
}

// What a job carries, read defensively: a broken one names nothing.
export function readRealTimeJobData(value: unknown): RealTimeJobData | null {
  if (!isRecord(value)) {
    return null;
  }

  const projectId: unknown = value["projectId"];
  const ruleId: unknown = value["ruleId"];

  if (typeof projectId !== "string" || !ObjectID.isValidUUID(projectId)) {
    return null;
  }

  const hasRuleId: boolean =
    typeof ruleId === "string" && ObjectID.isValidUUID(ruleId);
  const attemptValue: number = Number(value["attempt"]);
  const attempt: number =
    Number.isInteger(attemptValue) && attemptValue > 0 ? attemptValue : 1;
  const window: RealTimeWindow | undefined = readRealTimeWindow(
    value["window"],
  );

  // A handover: its rule, and the window it reads.
  if (window) {
    return hasRuleId
      ? { projectId, ruleId: ruleId as string, events: [], attempt, window }
      : null;
  }

  // The events, and where each one read was in the job: its rules name them by place.
  const rawEvents: Array<unknown> = Array.isArray(value["events"])
    ? value["events"]
    : [];
  const events: Array<RealTimeCandidate> = [];
  const placeOf: Map<number, number> = new Map();

  for (
    let index: number = 0;
    index < rawEvents.length && events.length < REAL_TIME_EVENTS_PER_JOB;
    index++
  ) {
    const candidate: RealTimeCandidate | null = readRealTimeCandidate(
      rawEvents[index],
    );

    if (candidate) {
      placeOf.set(index, events.length);
      events.push(candidate);
    }
  }

  let rules: Array<RealTimeJobRule>;

  if (Array.isArray(value["rules"])) {
    rules = readRealTimeJobRules(value["rules"], placeOf);
  } else if (hasRuleId) {
    // A job queued before #12268: one rule, and every event its own.
    rules =
      events.length > 0
        ? [
            {
              ruleId: ruleId as string,
              events: events.map((_event: RealTimeCandidate, place: number) => {
                return place;
              }),
              ...(value["countsInWindows"] === true
                ? { countsInWindows: true }
                : {}),
            },
          ]
        : [];
  } else {
    return null;
  }

  const arrival: RealTimeArrival | undefined = readRealTimeArrival(
    value["arrival"],
  );
  const continuedValue: number = Number(value["continued"]);

  return {
    projectId,
    events,
    attempt,
    rules,
    ...(arrival ? { arrival } : {}),
    ...(Number.isInteger(continuedValue) && continuedValue > 0
      ? { continued: continuedValue }
      : {}),
  };
}

/*
 * The seconds a job's events arrived in (createdAt, both included): what
 * lets the table's index of arrival seconds (idx_created_at) skip every
 * granule no row of the write is in, however far apart the events happened
 * (#12268). Only for a read of the write's own events: a window's read of a
 * rule that counts needs every event of the window, whenever it arrived.
 */
export function getRealTimeArrivalCondition(
  arrival: RealTimeArrival,
): Statement {
  return SQL`createdAt >= ${{
    type: TableColumnType.Date,
    value: new Date(arrival.startTime),
  }} AND createdAt <= ${{
    type: TableColumnType.Date,
    value: new Date(arrival.endTime),
  }}`;
}

/*
 * A read of just these events: by id, and - when the job knows - in the
 * seconds they arrived in.
 */
export function getRealTimeEventsCondition(data: {
  ids: Array<string>;
  arrival?: RealTimeArrival | undefined;
}): Statement {
  const statement: Statement = SQL`_id IN ${{
    type: TableColumnType.ArrayText,
    value: data.ids,
  }}`;

  if (data.arrival) {
    statement.append(" AND ");
    statement.append(getRealTimeArrivalCondition(data.arrival));
  }

  return statement;
}

// When some events happened, from the first to the last, with room around them.
function getCandidateTimes(candidates: Array<RealTimeCandidate>): {
  startTime: Date;
  endTime: Date;
} {
  const times: Array<number> = candidates.map(
    (candidate: RealTimeCandidate): number => {
      return new Date(candidate.time).getTime();
    },
  );

  return {
    startTime: new Date(Math.min(...times) - REAL_TIME_TIME_PADDING_MS),
    endTime: new Date(Math.max(...times) + REAL_TIME_TIME_PADDING_MS),
  };
}

function getCandidateIds(candidates: Array<RealTimeCandidate>): Array<string> {
  return candidates.map((candidate: RealTimeCandidate): string => {
    return candidate.id;
  });
}

// The events a window of a write holds, by id, as the window names them.
function getWindowEventIds(window: DetectionRuleCountWindow): Array<string> {
  return window.arrival.kind === "run" ? [] : window.arrival.candidateIds;
}

// Where in the job the events these windows hold are, in order.
function getWindowPlaces(
  windows: Array<DetectionRuleCountWindow>,
  placeById: Map<string, number>,
): Array<number> {
  return windows
    .flatMap((window: DetectionRuleCountWindow): Array<string> => {
      return getWindowEventIds(window);
    })
    .map((id: string): number => {
      return placeById.get(id)!;
    })
    .sort((a: number, b: number): number => {
      return a - b;
    });
}

// A rule a job leaves for the one that goes on from it, and the events it is left: their places in the job.
interface LeftRule {
  ruleId: string;
  places: Array<number>;
}

/*
 * The job that goes on from `job` with what it left: those rules' events,
 * in the order the job held them, and the same write's seconds. It counts
 * nothing again: this one did.
 */
function buildContinuation(
  job: RealTimeJobData,
  left: Array<LeftRule>,
): RealTimeJobData {
  const order: Array<number> = Array.from(
    new Set(
      left.flatMap((rule: LeftRule): Array<number> => {
        return rule.places;
      }),
    ),
  ).sort((a: number, b: number): number => {
    return a - b;
  });
  const placeOf: Map<number, number> = new Map();

  order.forEach((place: number, newPlace: number): void => {
    placeOf.set(place, newPlace);
  });

  return {
    projectId: job.projectId,
    events: order.map((place: number): RealTimeCandidate => {
      return job.events[place]!;
    }),
    rules: left.map((rule: LeftRule): RealTimeJobRule => {
      return {
        ruleId: rule.ruleId,
        events: rule.places
          .map((place: number): number => {
            return placeOf.get(place)!;
          })
          .sort((a: number, b: number): number => {
            return a - b;
          }),
        countsInWindows: true,
      };
    }),
    attempt: job.attempt,
    ...(job.arrival ? { arrival: job.arrival } : {}),
    continued: (job.continued || 0) + 1,
  };
}

export default class RealTimeDetectionJob {
  // The events of a job that can be read now: inserts are buffered, so not always all of them.
  public static async countReadable(data: {
    projectId: ObjectID;
    ids: Array<string>;
    startTime: Date;
    endTime: Date;
    // When they arrived, when the job knows: only those seconds are read (#12268).
    arrival?: RealTimeArrival | undefined;
  }): Promise<number> {
    if (!SecurityEventService.database) {
      SecurityEventService.useDefaultDatabase();
    }

    const statement: Statement = SQL`SELECT count() AS readable FROM `;
    statement.append(
      `${SecurityEventService.database.getDatasourceOptions().database!}.${SecurityEventService.model.tableName}`,
    );
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND time >= ${{
        type: TableColumnType.DateTime64,
        value: data.startTime,
      }} AND time < ${{
        type: TableColumnType.DateTime64,
        value: data.endTime,
      }} AND `,
    );
    statement.append(
      getRealTimeEventsCondition({ ids: data.ids, arrival: data.arrival }),
    );
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 30,
        timeoutOverflowMode: "throw",
      }),
    );

    const results: Results = await SecurityEventService.executeQuery(statement);
    const response: DbJSONResponse = await results.json<{
      data?: Array<JSONObject>;
    }>();
    const first: JSONObject | undefined = (
      response.data as unknown as Array<JSONObject> | undefined
    )?.[0];

    return Number(first?.["readable"] || 0);
  }

  /*
   * Confirm one job's candidates, for each of its rules still on and in
   * real time - a rule turned off, or back on its schedule, since they were
   * screened confirms nothing. Events that cannot all be read yet are
   * waited for again, twice as long, at most REAL_TIME_MAX_ATTEMPTS times,
   * and then what can be read is confirmed: one count for every rule.
   *
   * A rule that counts reads its windows only once its own wait is over -
   * a job of rules that fire on one event runs sooner - and at most
   * DETECTION_MAX_WINDOWS_PER_RUN of them for the job, all its rules
   * together. What is left goes on in one more job.
   */
  @CaptureSpan()
  public static async evaluate(job: RealTimeJobData): Promise<void> {
    if (job.window) {
      await this.handOver(job, job.window);
      return;
    }

    if (job.events.length === 0 || !job.rules || job.rules.length === 0) {
      return;
    }

    const projectId: ObjectID = new ObjectID(job.projectId);
    const rules: Map<string, DetectionRule> = await this.findRealTimeRules(
      projectId,
      job.rules,
    );
    const live: Array<RealTimeJobRule> = job.rules.filter(
      (jobRule: RealTimeJobRule): boolean => {
        return rules.has(jobRule.ruleId);
      },
    );

    if (live.length === 0) {
      return;
    }

    if (!job.continued) {
      // The events some rule still on may match, counted once for all of them.
      const counted: Array<RealTimeCandidate> = Array.from(
        new Set(
          live.flatMap((jobRule: RealTimeJobRule): Array<number> => {
            return jobRule.events;
          }),
        ),
      )
        .sort((a: number, b: number): number => {
          return a - b;
        })
        .map((place: number): RealTimeCandidate => {
          return job.events[place]!;
        });

      const readable: number = await this.countReadable({
        projectId,
        ids: getCandidateIds(counted),
        ...getCandidateTimes(counted),
        arrival: job.arrival,
      });

      if (readable < counted.length && job.attempt < REAL_TIME_MAX_ATTEMPTS) {
        await RealTimeDetections.enqueue({ ...job, attempt: job.attempt + 1 });
        return;
      }

      if (readable === 0) {
        const ruleIds: string = live
          .map((jobRule: RealTimeJobRule): string => {
            return jobRule.ruleId;
          })
          .join(", ");

        logger.warn(
          `RealTimeDetectionJob: none of the ${counted.length} events handed to rules ${ruleIds} could be read after ${job.attempt} attempts.`,
        );
        return;
      }
    }

    /*
     * A rule that counts reads what every write before its own brought to
     * the window: its wait is over once a job of only such rules runs, once
     * a job has waited for its events again, or in a job that went on.
     */
    const windowsReady: boolean =
      Boolean(job.continued) ||
      job.attempt > 1 ||
      doesRealTimeJobCountInWindows(job);
    let windowsLeft: number = DETECTION_MAX_WINDOWS_PER_RUN;
    const left: Array<LeftRule> = [];

    for (const jobRule of live) {
      const rule: DetectionRule = rules.get(jobRule.ruleId)!;
      const candidates: Array<RealTimeCandidate> = jobRule.events.map(
        (place: number): RealTimeCandidate => {
          return job.events[place]!;
        },
      );
      let windows: Array<DetectionRuleCountWindow> | null = null;

      try {
        windows = DetectionRuleEvaluator.getRealTimeCountWindows(
          rule,
          candidates,
        );
      } catch {
        // A rule that no longer reads: its run below says so, on the rule, and the job goes on.
        windows = null;
      }

      // A rule that fires on one event: its own events, by id, in the seconds they arrived.
      if (!windows) {
        await DetectionRuleEvaluator.evaluateRealTime(rule, {
          restrictTo: getRealTimeEventsCondition({
            ids: getCandidateIds(candidates),
            arrival: job.arrival,
          }),
          ...getCandidateTimes(candidates),
          candidates,
        });
        continue;
      }

      if (!windowsReady || windowsLeft === 0) {
        left.push({ ruleId: jobRule.ruleId, places: jobRule.events });
        continue;
      }

      const placeById: Map<string, number> = new Map();

      for (const place of jobRule.events) {
        placeById.set(job.events[place]!.id, place);
      }

      const now: Array<number> = getWindowPlaces(
        windows.slice(0, windowsLeft),
        placeById,
      );
      const later: Array<number> = getWindowPlaces(
        windows.slice(windowsLeft),
        placeById,
      );

      windowsLeft -= Math.min(windows.length, windowsLeft);

      const nowCandidates: Array<RealTimeCandidate> = now.map(
        (place: number): RealTimeCandidate => {
          return job.events[place]!;
        },
      );

      /*
       * Each window reads every event of it, whenever it arrived: no
       * seconds of the write's. The ids only hold a read of the events
       * alone, which a rule that counts never makes.
       */
      await DetectionRuleEvaluator.evaluateRealTime(rule, {
        restrictTo: getRealTimeEventsCondition({
          ids: getCandidateIds(nowCandidates),
        }),
        ...getCandidateTimes(nowCandidates),
        candidates: nowCandidates,
      });

      if (later.length > 0) {
        left.push({ ruleId: jobRule.ruleId, places: later });
      }
    }

    if (left.length > 0) {
      await RealTimeDetections.enqueue(buildContinuation(job, left));
    }
  }

  /*
   * The job's rules still on and in real time, by id, in one read: a rule
   * turned off, back on its schedule, or deleted since runs nothing.
   */
  private static async findRealTimeRules(
    projectId: ObjectID,
    jobRules: Array<RealTimeJobRule>,
  ): Promise<Map<string, DetectionRule>> {
    const ruleIds: Array<string> = Array.from(
      new Set(
        jobRules.map((jobRule: RealTimeJobRule): string => {
          return jobRule.ruleId;
        }),
      ),
    );
    const found: Array<DetectionRule> = await DetectionRuleService.findBy({
      query: {
        _id: QueryHelper.any(ruleIds) as never,
        projectId,
      },
      select: DETECTION_RULE_REAL_TIME_SELECT,
      skip: 0,
      limit: ruleIds.length,
      props: {
        isRoot: true,
      },
    });
    const rules: Map<string, DetectionRule> = new Map();

    for (const rule of found) {
      if (!rule || rule.isEnabled === false || rule.isRealTime !== true) {
        continue;
      }

      if (rule.id) {
        rules.set(rule.id.toString(), rule);
      }
    }

    return rules;
  }

  // A handover's rule, while it is on and in real time: a rule turned off, or back on its schedule, since runs nothing.
  private static async findRealTimeRule(
    job: RealTimeJobData,
  ): Promise<DetectionRule | null> {
    const rule: DetectionRule | null = await DetectionRuleService.findOneBy({
      query: {
        _id: job.ruleId,
        projectId: new ObjectID(job.projectId),
      },
      select: DETECTION_RULE_REAL_TIME_SELECT,
      props: {
        isRoot: true,
      },
    });

    if (!rule || rule.isEnabled === false || rule.isRealTime !== true) {
      return null;
    }

    return rule;
  }

  /*
   * A handover: every event that arrived in the window, whenever it
   * happened, judged as a scheduled run judges what arrived - no screen, no
   * ids - for a rule still on and in real time.
   */
  private static async handOver(
    job: RealTimeJobData,
    window: RealTimeWindow,
  ): Promise<void> {
    const rule: DetectionRule | null = await this.findRealTimeRule(job);

    if (!rule) {
      return;
    }

    await DetectionRuleEvaluator.evaluateRealTime(rule, {
      startTime: new Date(window.startTime),
      endTime: new Date(window.endTime),
    });
  }
}
