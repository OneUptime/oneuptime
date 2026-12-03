import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  DETECTION_EVALUATION_DELAY_IN_SECONDS,
  DETECTION_MAX_LOOKBACK_IN_MINUTES,
} from "../../../../Types/SecurityEvent/DetectionFindingConstants";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../Infrastructure/Queue";

/*
 * The jobs a real-time rule runs on (Types/SecurityEvent/RealTimeDetection):
 * RealTimeDetections queues them, RealTimeDetectionJob runs them. Kept apart
 * from both, so the rule's own service can queue one without loading either.
 *
 *   - A confirmation: the events one write handed the project's real-time
 *     rules, by id, with every rule some of them may match (#12268). One
 *     count tells whether they can all be read yet, for every rule; then
 *     each rule reads its own, kept to the seconds the write arrived in
 *     (`arrival`). A rule that counts, and a correlation, read the window
 *     of its interval around them instead, as it stood when they arrived
 *     (countsInWindows): never sooner than REAL_TIME_WINDOWED_FIRST_DELAY_MS
 *     after the write, and at most DETECTION_MAX_WINDOWS_PER_RUN windows a
 *     job, as a scheduled run reads. What a job leaves - a rule that counts
 *     whose wait is not over, the windows past that many - a job that goes
 *     on from it reads, without counting the events again (`continued`).
 *   - A handover: every event that arrived in a window, for a rule that has
 *     just started to run in real time. Until every process has read the
 *     rule again (REAL_TIME_RULES_CACHE_TTL_MS), the events it writes are
 *     screened without it; and a rule taken off its schedule last judged
 *     what had arrived by its last run. The handover judges both - what
 *     arrived from where the schedule stopped until every process screens
 *     for it, whenever it happened - once every event stamped by then is in
 *     the table, as a scheduled run judges what arrived (#10337).
 */

export const REAL_TIME_DETECTION_JOB: string =
  "DetectionRules:EvaluateRealTime";

// How long a project's real-time rules are kept before they are read again.
export const REAL_TIME_RULES_CACHE_TTL_MS: number = 30 * 1000;

// The most events one job confirms: more candidates make more jobs.
export const REAL_TIME_EVENTS_PER_JOB: number = 500;

// A job waits this long for its events to be readable, then twice as long, at most this many times.
export const REAL_TIME_FIRST_DELAY_MS: number = 5 * 1000;
export const REAL_TIME_MAX_ATTEMPTS: number = 5;

/*
 * ...and a job of a rule that counts waits longer at first: it reads what
 * every write before its own brought to the window, and the ingest API's
 * writer holds a batch for up to five seconds before it is written.
 */
export const REAL_TIME_WINDOWED_FIRST_DELAY_MS: number = 10 * 1000;

// A handover reads this much past the time every process screens for the rule.
export const REAL_TIME_HANDOVER_MARGIN_MS: number = 5 * 1000;

// An event a job names: the row's id, and when it happened (ISO 8601).
export interface RealTimeCandidate {
  id: string;
  time: string;
}

// A rule a confirmation is for, and the events its screen let through: their places in the job's `events`.
export interface RealTimeJobRule {
  ruleId: string;
  events: Array<number>;
  // The rule counts in windows (Types/SecurityEvent/RealTimeDetection), as the screen read it.
  countsInWindows?: boolean | undefined;
}

/*
 * When a confirmation's events arrived (createdAt, ISO 8601, in whole
 * seconds as createdAt is): from the first second to the last, both
 * included.
 */
export interface RealTimeArrival {
  startTime: string;
  endTime: string;
}

// The window a handover reads (ISO 8601), by when its events arrived.
export interface RealTimeWindow {
  startTime: string;
  endTime: string;
}

export interface RealTimeJobData {
  projectId: string;
  events: Array<RealTimeCandidate>;
  attempt: number;
  // A confirmation's rules, each with the events it may match.
  rules?: Array<RealTimeJobRule> | undefined;
  // When a confirmation's events arrived, when every row said.
  arrival?: RealTimeArrival | undefined;
  // How many jobs went on from the first one to this: one that goes on reads its events without counting them.
  continued?: number | undefined;
  // A handover's rule, and its window: every event of it, rather than `events`.
  ruleId?: string | undefined;
  window?: RealTimeWindow | undefined;
}

/*
 * Where a rule starting in real time at `now` hands over from: its last
 * scheduled run, or - a rule that never ran - the interval a scheduled
 * rule's first run reads; at most DETECTION_MAX_LOOKBACK_IN_MINUTES back,
 * as a run reads. Until the time every process screens for it.
 */
export function getRealTimeHandoverWindow(data: {
  now: Date;
  lastEvaluatedAt?: Date | null | undefined;
  evaluationIntervalInMinutes?: number | null | undefined;
}): { startTime: Date; endTime: Date } {
  const endTime: Date = new Date(
    data.now.getTime() +
      REAL_TIME_RULES_CACHE_TTL_MS +
      REAL_TIME_HANDOVER_MARGIN_MS,
  );
  const earliest: Date = OneUptimeDate.addRemoveMinutes(
    endTime,
    -DETECTION_MAX_LOOKBACK_IN_MINUTES,
  );
  const startTime: Date = data.lastEvaluatedAt
    ? new Date(data.lastEvaluatedAt)
    : OneUptimeDate.addRemoveMinutes(
        OneUptimeDate.addRemoveSeconds(
          data.now,
          -DETECTION_EVALUATION_DELAY_IN_SECONDS,
        ),
        -Math.max(1, data.evaluationIntervalInMinutes || 1),
      );

  return {
    startTime: startTime.getTime() < earliest.getTime() ? earliest : startTime,
    endTime,
  };
}

/*
 * When a confirming job runs: a few seconds after its write - longer when
 * every rule it is for counts in windows - then twice as long for each
 * attempt. A job that goes on from another waits the difference between
 * the two first waits: what is left of a rule that counts' own, when the
 * job before it ran at the shorter one.
 */
export function getRealTimeJobDelayInMs(job: {
  attempt: number;
  countsInWindows?: boolean | undefined;
  continued?: number | undefined;
}): number {
  if (job.continued) {
    return REAL_TIME_WINDOWED_FIRST_DELAY_MS - REAL_TIME_FIRST_DELAY_MS;
  }

  const first: number = job.countsInWindows
    ? REAL_TIME_WINDOWED_FIRST_DELAY_MS
    : REAL_TIME_FIRST_DELAY_MS;

  return first * Math.pow(2, Math.max(1, job.attempt) - 1);
}

// Whether every rule a confirmation is for counts in windows: then it waits as long as they do from the start.
export function doesRealTimeJobCountInWindows(job: RealTimeJobData): boolean {
  const rules: Array<RealTimeJobRule> = job.rules || [];

  return (
    rules.length > 0 &&
    rules.every((rule: RealTimeJobRule): boolean => {
      return rule.countsInWindows === true;
    })
  );
}

// A confirming job as the queue takes it: later for every attempt, the first after a few seconds, then twice as long.
function getRealTimeQueueJob(job: RealTimeJobData): QueueBulkJobInput {
  return {
    // The first event, the attempt and how far it went on: never two jobs for the same work.
    jobId: `real-time-detection-${job.events[0]?.id || "none"}-${job.attempt}-${job.continued || 0}`,
    jobName: REAL_TIME_DETECTION_JOB,
    data: job as unknown as JSONObject,
    options: {
      delayInMs: getRealTimeJobDelayInMs({
        attempt: job.attempt,
        countsInWindows: doesRealTimeJobCountInWindows(job),
        continued: job.continued,
      }),
      attempts: 1,
    },
  };
}

export default class RealTimeJobs {
  // A confirming job: its next attempt, or the job that goes on from it.
  public static async enqueue(job: RealTimeJobData): Promise<void> {
    await this.enqueueAll([job]);
  }

  /*
   * Confirming jobs, together: a write's, one for each
   * REAL_TIME_EVENTS_PER_JOB of its events, in one call (Queue.addJobs).
   * It looks for no stored job: the same work added again - its first
   * event, attempt and how far it went on - finds its job stored, waiting,
   * running or done, and BullMQ keeps that job and adds nothing. So a job
   * that is running never stops the rest, and none is run twice (#12586).
   */
  public static async enqueueAll(jobs: Array<RealTimeJobData>): Promise<void> {
    if (jobs.length === 0) {
      return;
    }

    await Queue.addJobs(QueueName.Worker, jobs.map(getRealTimeQueueJob));
  }

  /*
   * A handover (getRealTimeHandoverWindow), run once every event that
   * arrived in its window is in the table: DETECTION_EVALUATION_DELAY_IN_SECONDS
   * after its end, as a scheduled run judges what arrived.
   */
  public static async enqueueHandover(data: {
    projectId: ObjectID;
    ruleId: ObjectID;
    startTime: Date;
    endTime: Date;
  }): Promise<void> {
    const job: RealTimeJobData = {
      projectId: data.projectId.toString(),
      ruleId: data.ruleId.toString(),
      events: [],
      attempt: 1,
      window: {
        startTime: data.startTime.toISOString(),
        endTime: data.endTime.toISOString(),
      },
    };

    await Queue.addJob(
      QueueName.Worker,
      // The rule and the window's end: one handover for each time it starts.
      `real-time-handover-${job.ruleId}-${data.endTime.getTime()}`,
      REAL_TIME_DETECTION_JOB,
      job as unknown as JSONObject,
      {
        delayInMs:
          Math.max(
            0,
            data.endTime.getTime() - OneUptimeDate.getCurrentDate().getTime(),
          ) +
          DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
        attempts: 1,
      },
    );
  }
}
