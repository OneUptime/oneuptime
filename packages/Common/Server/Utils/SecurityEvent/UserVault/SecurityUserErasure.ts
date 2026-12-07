import SecurityUserErasureRequest from "../../../../Models/DatabaseModels/SecurityUserErasureRequest";
import ProjectService from "../../../Services/ProjectService";
import SecurityUserErasureRequestService, {
  SecurityUserErasureCounts,
  readErasureRequestNames,
  readErasureRequestProgress,
  readErasureRequestTokens,
} from "../../../Services/SecurityUserErasureRequestService";
import AnalyticsDatabaseService, {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "../../../Services/AnalyticsDatabaseService";
import SecurityEventService from "../../../Services/SecurityEventService";
import SecurityUserVaultService, {
  SecurityUserVaultEntry,
} from "../../../Services/SecurityUserVaultService";
import PartialEntity from "../../../../Types/Database/PartialEntity";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityUserErasureRequestStatus,
  getErasureSpellings,
} from "../../../../Types/SecurityEvent/SecurityUserErasure";
import { ErasedName } from "../../../../Utils/SecurityEvent/SecurityUserErasureUnnaming";
import { getStorageTableName } from "../../AnalyticsDatabase/ClusterConfig";
import JobDeadline, { JOB_DEADLINE_GRACE_MS } from "../../JobDeadline";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import ScrubHashToken from "../../Telemetry/ScrubHashToken";
import { SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS } from "../SecurityProjectWork";
import { ERASED_TOKENS_CACHE_TTL_MS } from "./SecurityUserErasedTokens";
import SecurityUserErasureEvents, {
  SecurityEventsByHour,
  SecurityEventsStretch,
  SecurityUserErasurePair,
  canPlanStretchFrom,
  planEventsStretch,
} from "./SecurityUserErasureEvents";
import SecurityUserErasureFindings, {
  FindingsScanProgress,
  FindingsScanStep,
} from "./SecurityUserErasureFindings";
import SecurityUserErasureMutations from "./SecurityUserErasureMutations";
import {
  SecurityUserErasureCheckPass,
  SecurityUserErasureFindingsPass,
  SecurityUserErasureProgress,
  SecurityUserErasureTellPass,
  SecurityUserErasureTellStep,
  getEventsUnnamed,
} from "./SecurityUserErasureProgress";
import SecurityUserErasureRecords, {
  SecurityUserErasureRecordCounts,
} from "./SecurityUserErasureRecords";
import SecurityUserErasureThreatStamps, {
  MAX_STAMPS_PER_RUN,
} from "./SecurityUserErasureThreatStamps";

/*
 * THE ERASURE WORKER (#10908): carries out the erasure requests filed to
 * take one person out of Security Events' user vault
 * (Models/DatabaseModels/SecurityUserErasureRequest).
 *
 * A request moves on its own, run after run of the cron
 * (Workers/Jobs/SecurityEvents/EraseSecurityUsers):
 *
 *   Pending. The vault refuses the person's tokens from the moment the
 *     request is filed (SecurityUserErasedTokens): ingest keeps them no
 *     more and no scan names them. Each process hears of it within
 *     ERASED_TOKENS_CACHE_TTL_MS, so the worker waits SUPPRESSION_SETTLE_MS
 *     before it deletes anything - a row written by a process that had not
 *     heard yet is deleted with the rest, never after them.
 *
 *   InProgress. Claimed (one worker does it), then told (runErasure):
 *     1. who the vault named: what the requester typed, the vault's own
 *        rows of the tokens, the users the events it named hold - the
 *        names Security Events may have copied onward - and the names an
 *        earlier run kept on the request. The events are read a stretch at
 *        a time, and each name is kept on the request as it is found;
 *     2. Postgres: the person taken out of detections, cases, entity risk
 *        and proposals, and every fingerprint of a value that named them
 *        rewritten - a detection's, an alert's, an incident's, a firing's
 *        (SecurityUserErasureRecords, #11130). Synchronous, and the counts
 *        kept at once, so a run that fails later loses none. The names are
 *        kept on the request with them, encrypted (namesToErase): the
 *        vault's rows and the events that hold them go with this run, and
 *        later runs need them (#11044);
 *     3. ClickHouse: the threat intel stamps on the person's events - the
 *        address a feed lists, and the feed's indicator - rewritten
 *        (SecurityUserErasureThreatStamps, #11230) and the events the vault
 *        named counted, a stretch of the events at a time; then the token
 *        put back in those events (SecurityUserErasureEvents), and the
 *        vault's rows of the tokens counted and deleted. Queued mutations,
 *        durable from then on.
 *     Each of the tell's reads of the events is of one stretch of them, held
 *     to its time limit (#12609): a project with more events than one run
 *     reads is told over several runs, each going on from where the last
 *     one stopped (`progress.tell`).
 *     Then, this run and every one after it, the project's Detection
 *     Findings are read and changed (SecurityUserErasureFindings: they
 *     carry no token to be found by), in passes from the first to the last,
 *     each run going on where the last one stopped (#11160,
 *     SecurityUserErasureProgress) - so a project too large to read in one
 *     run is read over several, and never fails for it.
 *
 *   While ClickHouse applies what it was told - each change is a mutation
 *     it queues - nothing about the request is read (#12246): every
 *     mutation names the request's tokens, so a run reads system.mutations
 *     for them (SecurityUserErasureMutations), which reads no event, and
 *     moves on while one is left. Once none is, whether anything in the
 *     vault or the events still names the person is checked once: something
 *     left is checked again only once it is time to tell ClickHouse again;
 *     nothing left stays so until the request completes, which checks it
 *     once more, as a scan that named the person before every process
 *     refused the tokens may still have written an event naming them after
 *     the first check. A check reads every event of the project, a stretch
 *     of them at a time by when they happened (#12590), each read held to
 *     its time limit: a project with more events than one run reads is
 *     checked over several, each going on from where the last one stopped.
 *
 *   Completed, once a pass of the findings that started after no vault row
 *     and no event had named the person for DETECTION_TURN_SETTLE_MS - no
 *     detection that read the name before it went can still be writing - has
 *     read every one and found nothing to change. Postgres is gone through
 *     once more first, for a detection a rule wrote from the events before
 *     they lost the name. What the requester typed, and the names, are
 *     wiped. A request whose vault rows or events are still not done
 *     RESUBMIT_AFTER_MS after ClickHouse was told is told again: every step
 *     finds only what still names the person.
 *
 *   Failed, after MAX_ERASURE_ATTEMPTS failed runs, spaced out
 *     (RETRY_BACKOFF_MS more each time): the project's owners are emailed,
 *     because a right-to-erasure obligation must not die on a log line.
 *     What the requester typed is wiped; the tokens are still refused. A
 *     run that fails keeps where its read of the findings got to, and the
 *     next run goes on from there.
 *
 * Every ClickHouse statement names tokens, never the person
 * (SecurityUserVaultService says why): the findings are matched to the
 * names here, in the worker, and changed by their ids.
 *
 * A run that runs out of the cron job's time (its deadline) stops where it
 * is, with nothing counted against the request: what it read of the
 * findings is kept, and the next run carries on.
 */

// How many failed runs a request survives before it is marked Failed.
export const MAX_ERASURE_ATTEMPTS: number = 5;

// How long one run of the cron may take (Workers/Jobs/SecurityEvents/EraseSecurityUsers).
export const ERASURE_RUN_TIME_LIMIT_MS: number = 10 * 60 * 1000;

/*
 * How long each read of a check of whether anything still names the person
 * may run (#12246), and each read of the events a tell makes (#12609). No
 * read has a cap on how much it reads: past one it would either fail on
 * every stretch larger than the cap, or stop early and could read as clean.
 * A read is of one stretch of the project's events
 * (ERASURE_CHECK_EVENTS_PER_READ, #12590), which takes seconds, so one that
 * runs out of its time is a ClickHouse that is struggling: it fails its run
 * (SecurityUserErasureReadTimeout).
 */
export const ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS: number = 2 * 60;

/*
 * How many of the project's events one read of a check (#12590) or a tell
 * (#12609) reads, at most: each plans its stretches by the hours the events
 * happened in, so a stretch holds more only when one hour alone does.
 */
export const ERASURE_CHECK_EVENTS_PER_READ: number = 10 * 1000 * 1000;

/*
 * How much of its time a run must have left to read the next stretch of a
 * check: its three reads - when the events happened, then the named events
 * and the threat intel stamps in the stretch - each at its time limit, so a
 * check never outlives its run. A run with less leaves the rest to a later
 * one. A tell's stretch takes as many (#12609): when the events happened,
 * then who they name as each role, or their stamps and how many name the
 * person.
 */
export const ERASURE_CHECK_ROOM_MS: number =
  3 * ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS * 1000;

// How a check's reads, and a tell's of the events, are sent: on the migration pool, as every read of the erasure is, with their time limit.
export const ERASURE_CHECK_EXECUTE_OPTIONS: ClickhouseExecuteOptions = {
  ...MigrationExecuteOptions,
  clickhouseSettings: {
    ...MigrationExecuteOptions.clickhouseSettings,
    max_execution_time: ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS,
    timeout_overflow_mode: "throw",
  },
};

/*
 * A read that ran out of its time (ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS):
 * the request's failure, even when the run's own time ran out too, so a
 * project whose check or tell can never finish is reported - Failed after
 * MAX_ERASURE_ATTEMPTS, with the project's owners emailed - rather than read
 * again and again.
 */
export class SecurityUserErasureReadTimeout extends Error {}

// A read of a check that ran out of its time (#12246).
export class SecurityUserErasureCheckTimeout extends SecurityUserErasureReadTimeout {}

// A read of the events a tell makes that ran out of its time (#12609).
export class SecurityUserErasureTellTimeout extends SecurityUserErasureReadTimeout {}

// What a check of whether anything still names the person found (#12246).
export enum ErasureCheck {
  Clean = "Clean",
  NotClean = "NotClean",
  // Not read to the end: the run has too little time left, and a later run goes on with it.
  Later = "Later",
}

// The most requests one run works on, oldest first.
export const MAX_ERASURE_REQUESTS_PER_RUN: number = 50;

/*
 * How long after a request is filed its rows are first deleted: every
 * process refuses the tokens by then (twice the time it takes one to hear).
 */
export const SUPPRESSION_SETTLE_MS: number = 2 * ERASED_TOKENS_CACHE_TTL_MS;

/*
 * How long a started request waits for ClickHouse to apply what it was
 * told before it is told again: mutations on a busy cluster take a while,
 * and telling it again changes nothing that was done.
 */
export const RESUBMIT_AFTER_MS: number = 30 * 60 * 1000;

// How much longer each failed run waits than the one before it: 10, 20, 30... minutes.
export const RETRY_BACKOFF_MS: number = 10 * 60 * 1000;

/*
 * How long after no event names the person the final read of the findings
 * starts: a detection turn - a rule's or a feed's, scheduled or in real
 * time - that read the events before they lost the name may write a finding
 * naming the person until its job's time is up (SecurityProjectWork's
 * timeout, and the grace to finish what is in flight). One that starts
 * after they lost it reads none.
 */
export const DETECTION_TURN_SETTLE_MS: number =
  SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS + JOB_DEADLINE_GRACE_MS;

// What one run of a request found and changed.
export interface SecurityUserErasureRunResult {
  names: Array<ErasedName>;
  counts: SecurityUserErasureCounts;
}

function getErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

// Whether a run has `roomMs` of its time left: none has passed its deadline, and one with no deadline always has.
function hasRoomFor(deadline: JobDeadline, roomMs: number): boolean {
  if (deadline.hasPassed()) {
    return false;
  }

  const remaining: number | null = deadline.getRemainingMs();

  return remaining === null || remaining >= roomMs;
}

function timeOf(value: Date | string | undefined | null): number {
  if (!value) {
    return 0;
  }

  const time: number = new Date(value).getTime();

  return Number.isNaN(time) ? 0 : time;
}

// Each name once, and only names that are not what the rule left.
function distinctNames(names: Array<ErasedName>): Array<ErasedName> {
  const seen: Map<string, ErasedName> = new Map<string, ErasedName>();

  for (const name of names) {
    const named: string = (name.named || "").trim();
    const hashed: string = (name.hashed || "").trim();

    if (named && hashed && named !== hashed) {
      seen.set(`${named}\u0000${hashed}`, { named, hashed });
    }
  }

  return Array.from(seen.values());
}

// A request's counts as they stand.
function countsOf(
  request: SecurityUserErasureRequest,
): SecurityUserErasureCounts {
  return {
    vaultEntriesDeleted: request.vaultEntriesDeleted || 0,
    eventsUnnamed: request.eventsUnnamed || 0,
    casesUnnamed: request.casesUnnamed || 0,
    proposalsWithdrawn: request.proposalsWithdrawn || 0,
  };
}

export default class SecurityUserErasure {
  /*
   * One run: every open request, oldest first, each on its own. Never
   * throws for one request's failure.
   */
  @CaptureSpan()
  public static async processOpenRequests(
    now: Date = OneUptimeDate.getCurrentDate(),
    deadline: JobDeadline = JobDeadline.none(),
  ): Promise<void> {
    const requests: Array<SecurityUserErasureRequest> =
      await SecurityUserErasureRequestService.getOpenRequests({
        limit: MAX_ERASURE_REQUESTS_PER_RUN,
      });

    for (const request of requests) {
      // Out of time: the rest wait for the next run.
      if (deadline.hasPassed()) {
        return;
      }

      await this.processRequest({ request, now, deadline });
    }
  }

  // Whether the request's last run failed: a run that succeeds clears why.
  public static didLastRunFail(request: SecurityUserErasureRequest): boolean {
    return Boolean((request.failureReason || "").trim());
  }

  // Whether a request whose last run failed waits out its backoff on this run.
  public static isBackingOff(
    request: SecurityUserErasureRequest,
    now: Date,
  ): boolean {
    const attempts: number = Math.max(1, request.attempts || 0);

    return (
      this.didLastRunFail(request) &&
      timeOf(request.updatedAt) + attempts * RETRY_BACKOFF_MS > now.getTime()
    );
  }

  // Moves one request on, as far as it can on this run. See the file's comment.
  @CaptureSpan()
  public static async processRequest(data: {
    request: SecurityUserErasureRequest;
    now: Date;
    deadline?: JobDeadline | undefined;
  }): Promise<void> {
    const request: SecurityUserErasureRequest = data.request;
    const deadline: JobDeadline = data.deadline || JobDeadline.none();

    if (!request.id || !request.projectId) {
      return;
    }

    if (this.isBackingOff(request, data.now)) {
      return;
    }

    try {
      if (request.status === SecurityUserErasureRequestStatus.Pending) {
        if (
          timeOf(request.requestedAt) + SUPPRESSION_SETTLE_MS >
          data.now.getTime()
        ) {
          return;
        }

        const isClaimed: boolean =
          await SecurityUserErasureRequestService.compareAndSetColumnsByIdWithoutHooks(
            {
              id: request.id,
              data: {
                status: SecurityUserErasureRequestStatus.InProgress,
              } as unknown as PartialEntity<SecurityUserErasureRequest>,
              expectedData: {
                status: SecurityUserErasureRequestStatus.Pending,
              } as unknown as PartialEntity<SecurityUserErasureRequest>,
            },
          );

        if (!isClaimed) {
          return;
        }

        await this.runErasure(request, deadline, data.now);

        return;
      }

      if (request.status !== SecurityUserErasureRequestStatus.InProgress) {
        return;
      }

      const progress: SecurityUserErasureProgress =
        readErasureRequestProgress(request);

      /*
       * Its last run failed, and its backoff is over: run it again. A tell
       * a run left part read goes on from where it got to (#12609), before
       * anything else is read about the request.
       */
      if (this.didLastRunFail(request) || progress.tell) {
        await this.runErasure(request, deadline, data.now);

        return;
      }

      // ClickHouse is still applying what it was told: nothing is read until it has (#12246).
      if (await this.isApplyingChanges(request)) {
        return;
      }

      /*
       * A request from before #11160 kept no time it was told: its last
       * run's, kept from its first check on (checkNow).
       */
      const toldAt: number = timeOf(progress.toldAt || request.updatedAt);
      const isTimeToTellAgain: boolean =
        toldAt + RESUBMIT_AFTER_MS <= data.now.getTime();
      let isClean: boolean = Boolean(progress.cleanSince);
      let isCheckedNow: boolean = false;

      /*
       * Checked once a tell (#12246): once ClickHouse has applied it, and
       * again only once it is time to tell it again - a check a run left
       * part read goes on (#12590). Clean stays clean until the request
       * completes, which checks once more (confirmClean).
       */
      if (
        !isClean &&
        (isTimeToTellAgain ||
          timeOf(progress.checkedAt) <= toldAt ||
          progress.check !== null)
      ) {
        const found: ErasureCheck = await this.checkNow({
          request,
          progress,
          toldAt,
          now: data.now,
          deadline,
        });

        isCheckedNow = found !== ErasureCheck.Later;
        isClean = found === ErasureCheck.Clean;

        // Not applied yet, and it has had long enough: told again.
        if (found === ErasureCheck.NotClean && isTimeToTellAgain) {
          await this.runErasure(request, deadline, data.now);

          return;
        }
      }

      await this.continueFindings({
        request,
        names: this.getKeptNames(request),
        progress,
        counts: countsOf(request),
        isClean,
        now: data.now,
        deadline,
        confirmClean:
          isClean && !isCheckedNow
            ? async (): Promise<ErasureCheck> => {
                return await this.checkNow({
                  request,
                  progress,
                  toldAt,
                  now: data.now,
                  deadline,
                });
              }
            : undefined,
      });
    } catch (error) {
      /*
       * The run's own time ran out, not the request: a later run carries
       * on. A read of a check or a tell that ran out of its own time is the
       * request's.
       */
      if (
        deadline.hasPassed() &&
        !(error instanceof SecurityUserErasureReadTimeout)
      ) {
        logger.info(
          `SecurityUserErasure: erasure request ${request.id.toString()} stopped when the run ran out of time; a later run carries on.`,
        );

        return;
      }

      await this.recordFailure({ request, error });
    }
  }

  /*
   * Checked done: Postgres gone through once more, for a detection a rule
   * wrote from the events before they lost the name - none can be written
   * after, as no event names the person and no detection that read them
   * before is still running - then the request marked Completed, with what
   * was typed and the names wiped.
   */
  private static async complete(data: {
    request: SecurityUserErasureRequest;
    names: ReadonlyArray<ErasedName>;
    counts: SecurityUserErasureCounts;
    deadline: JobDeadline;
  }): Promise<void> {
    const records: SecurityUserErasureRecordCounts =
      await SecurityUserErasureRecords.unnameRecords({
        projectId: data.request.projectId!,
        names: data.names,
        deadline: data.deadline,
      });

    await SecurityUserErasureRequestService.markCompleted({
      requestId: data.request.id!,
      counts: {
        ...data.counts,
        casesUnnamed: data.counts.casesUnnamed + records.cases,
        proposalsWithdrawn: data.counts.proposalsWithdrawn + records.proposals,
      },
    });

    logger.info(
      `SecurityUserErasure: erasure request ${data.request.id!.toString()} is complete.`,
    );
  }

  /*
   * The names a request goes on looking for once the vault's rows and the
   * events that held them may be gone: each spelling of what was typed,
   * with its own token, and the names a run kept on the request (#11044).
   */
  public static getKeptNames(
    request: SecurityUserErasureRequest,
  ): Array<ErasedName> {
    return distinctNames([
      ...this.getTypedNames({
        projectId: request.projectId!,
        userToErase: request.userToErase,
      }),
      ...readErasureRequestNames(request),
    ]);
  }

  // Each spelling of what the requester typed, with the token a Hash rule makes of exactly it.
  private static getTypedNames(data: {
    projectId: ObjectID;
    userToErase?: string | undefined;
  }): Array<ErasedName> {
    return getErasureSpellings(data.userToErase || "").map(
      (spelling: string): ErasedName => {
        return {
          named: spelling,
          hashed: ScrubHashToken.ofValue({
            projectId: data.projectId,
            value: spelling,
          }),
        };
      },
    );
  }

  /*
   * Who the vault named the person as, and what the rule left in each
   * name's place, outside the events: each spelling of what the requester
   * typed, the names an earlier run kept, and the vault's own rows of the
   * tokens. The users the events it named hold are read by a tell, a
   * stretch of the events at a time (#12609).
   */
  public static async findNames(data: {
    projectId: ObjectID;
    tokens: Array<string>;
    userToErase?: string | undefined;
    // The names an earlier run of the request kept on it (#11044).
    keptNames?: ReadonlyArray<ErasedName> | undefined;
  }): Promise<Array<ErasedName>> {
    const names: Array<ErasedName> = [
      ...this.getTypedNames(data),
      ...(data.keptNames || []),
    ];

    const entries: Array<SecurityUserVaultEntry> =
      await SecurityUserVaultService.findEntriesOfTokens({
        projectId: data.projectId,
        tokens: data.tokens,
      });

    for (const entry of entries) {
      names.push({ named: entry.user, hashed: entry.token });
    }

    return distinctNames(names);
  }

  // How many events one read of a tell reads at most: as many as a check's (ERASURE_CHECK_EVENTS_PER_READ).
  public static getEventsPerTellRead(): number {
    return ERASURE_CHECK_EVENTS_PER_READ;
  }

  // Whether the run has the time the next stretch of a tell takes (ERASURE_CHECK_ROOM_MS): a tell never outlives its run.
  public static hasRoomToTell(deadline: JobDeadline): boolean {
    return hasRoomFor(deadline, ERASURE_CHECK_ROOM_MS);
  }

  /*
   * One step of a tell, a stretch of the project's events at a time, on
   * from where it got to (`tell.readFrom`, #12609): `readStretch` reads a
   * stretch, then `keep` keeps where the step got to. The stretches are
   * planned as a check's are (planEventsStretch), and each read is held to
   * its time limit. True once the step has read the last stretch; false
   * when the run has too little time left for the next one, and a later run
   * goes on from where it got to. A read that runs out of its time is the
   * request's failure (SecurityUserErasureTellTimeout).
   */
  private static async readTellStretches(data: {
    request: SecurityUserErasureRequest;
    tell: SecurityUserErasureTellPass;
    deadline: JobDeadline;
    readStretch: (stretch: SecurityEventsStretch) => Promise<void>;
    keep: () => Promise<void>;
  }): Promise<boolean> {
    const tell: SecurityUserErasureTellPass = data.tell;
    let byHour: SecurityEventsByHour | null = null;
    let stretches: number = 0;

    try {
      for (;;) {
        if (!this.hasRoomToTell(data.deadline)) {
          logger.info(
            `SecurityUserErasure: erasure request ${data.request.id!.toString()} read ${stretches} stretch(es) of its project's events for its tell's ${tell.step} step, up to ${tell.readFrom || "the first event"}; a later run goes on from there.`,
          );

          return false;
        }

        const fromMs: number | null = tell.readFrom
          ? timeOf(tell.readFrom)
          : null;

        if (!byHour || !canPlanStretchFrom(byHour, fromMs)) {
          byHour = await SecurityUserErasureEvents.countEventsByHour({
            projectId: data.request.projectId!,
            fromMs,
            executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
          });
        }

        const stretch: SecurityEventsStretch = planEventsStretch({
          fromMs,
          byHour,
          maxEvents: this.getEventsPerTellRead(),
        });

        await data.readStretch(stretch);
        stretches++;

        if (stretch.toMs === null) {
          return true;
        }

        tell.readFrom = new Date(stretch.toMs).toISOString();
        await data.keep();
      }
    } catch (error) {
      if (AnalyticsDatabaseService.isQueryTimeoutError(error)) {
        throw new SecurityUserErasureTellTimeout(
          "Telling ClickHouse to take the person out of Security Events ran out of its time limit before it read a stretch of the project's events.",
        );
      }

      throw error;
    }
  }

  /*
   * Telling the erasure, the first time and every time it is told again,
   * over as many runs as it takes (#12609): who the vault named the person
   * as, read a stretch of the events at a time; Postgres, by those names;
   * the threat intel stamps on the person's events and how many events
   * name them, read a stretch at a time again; then ClickHouse told to put
   * the token back in the events and delete the vault's rows. The counts
   * are kept as each part is done, then the findings are read on from
   * where their read got to. A run with too little time left for the next
   * stretch keeps where the tell got to (`progress.tell`), and a later run
   * goes on from there. The request stays InProgress; a later run checks it
   * is done.
   */
  @CaptureSpan()
  public static async runErasure(
    request: SecurityUserErasureRequest,
    deadline: JobDeadline = JobDeadline.none(),
    now: Date = OneUptimeDate.getCurrentDate(),
  ): Promise<SecurityUserErasureRunResult> {
    const requestId: ObjectID = request.id!;
    const projectId: ObjectID = request.projectId!;
    const tokens: Array<string> = readErasureRequestTokens(request);
    const progress: SecurityUserErasureProgress =
      readErasureRequestProgress(request);
    const counts: SecurityUserErasureCounts = countsOf(request);

    if (!progress.tell) {
      progress.tell = {
        startedAt: now.toISOString(),
        step: SecurityUserErasureTellStep.Names,
        readFrom: null,
        namedEvents: 0,
        stamps: 0,
      };

      // Kept at once: a run that stops before it reads a stretch leaves the tell to the next one.
      await SecurityUserErasureRequestService.markProgress({
        requestId,
        progress,
      });
    }

    const tell: SecurityUserErasureTellPass = progress.tell;
    let names: Array<ErasedName> = this.getKeptNames(request);

    if (tell.step === SecurityUserErasureTellStep.Names) {
      const found: Array<ErasedName> = await this.findNames({
        projectId,
        tokens,
        userToErase: request.userToErase,
        keptNames: readErasureRequestNames(request),
      });

      /*
       * The users the events the vault named hold, a stretch at a time,
       * each name kept as it is found: a later run goes on from where this
       * one got to, with every name found before it.
       */
      const isRead: boolean = await this.readTellStretches({
        request,
        tell,
        deadline,
        readStretch: async (stretch: SecurityEventsStretch): Promise<void> => {
          const pairs: Array<SecurityUserErasurePair> =
            await SecurityUserErasureEvents.findNamedPairs({
              projectId,
              tokens,
              stretch,
              executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
            });

          for (const pair of pairs) {
            found.push({ named: pair.named, hashed: pair.hashed });
          }
        },
        keep: async (): Promise<void> => {
          await SecurityUserErasureRequestService.markInProgress({
            requestId,
            counts,
            names: distinctNames(found),
            progress,
          });
        },
      });

      names = distinctNames(found);

      if (!isRead) {
        return { names, counts };
      }

      tell.step = SecurityUserErasureTellStep.Records;
      tell.readFrom = null;
    }

    if (tell.step === SecurityUserErasureTellStep.Records) {
      /*
       * And each correlation's group value that holds one of them (#11130):
       * once its detection is un-named nothing else says what it was, and
       * the alerts, incidents and risk carrying its fingerprint are found by
       * it.
       */
      names = distinctNames([
        ...names,
        ...(await SecurityUserErasureRecords.findCorrelationValues({
          projectId,
          names,
        })),
      ]);

      /*
       * The names are kept before anything changes: once Postgres has, and
       * the vault's rows and the events in ClickHouse, nothing else says who
       * the findings name or what a correlation's value was.
       */
      await SecurityUserErasureRequestService.markInProgress({
        requestId,
        counts,
        names,
        progress,
      });

      const records: SecurityUserErasureRecordCounts =
        await SecurityUserErasureRecords.unnameRecords({
          projectId,
          names,
          deadline,
        });

      // Kept at once: Postgres is done, and a retry would find nothing left to count.
      counts.casesUnnamed += records.cases;
      counts.proposalsWithdrawn += records.proposals;
      tell.step = SecurityUserErasureTellStep.Events;
      tell.readFrom = null;

      logger.info(
        `SecurityUserErasure: erasure request ${requestId.toString()} took the person out of ${records.cases} case(s) and ${records.proposals} proposal(s); its project's events are read next for the threat intel stamps on theirs and how many name them.`,
      );

      await SecurityUserErasureRequestService.markInProgress({
        requestId,
        counts,
        progress,
      });
    }

    const isRead: boolean = await this.readTellStretches({
      request,
      tell,
      deadline,
      readStretch: async (stretch: SecurityEventsStretch): Promise<void> => {
        /*
         * The threat intel stamps on the person's events first (#11230): the
         * address a feed lists, and the feed's indicator, where the enricher
         * stamped an event the vault named them in. Read while the events
         * still name their users, so each stamp is matched to its own
         * event's user. At most MAX_STAMPS_PER_RUN a tell: the next tell
         * rewrites the rest.
         */
        if (tell.stamps < MAX_STAMPS_PER_RUN) {
          tell.stamps += await SecurityUserErasureThreatStamps.rewriteStamps({
            projectId,
            tokens,
            names,
            stretch,
            maxRewrites: MAX_STAMPS_PER_RUN - tell.stamps,
            executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
          });
        }

        /*
         * Counted before ClickHouse is told to put the token back, as it
         * answers a mutation with no count. A tell again after one that was
         * told counts what is still there, so the larger of the two is
         * kept, never their sum.
         */
        tell.namedEvents += await SecurityUserErasureEvents.countNamedEvents({
          projectId,
          tokens,
          stretch,
          executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
        });
      },
      keep: async (): Promise<void> => {
        await SecurityUserErasureRequestService.markInProgress({
          requestId,
          counts,
          progress,
        });
      },
    });

    if (!isRead) {
      return { names, counts };
    }

    const stamps: number = tell.stamps;
    const events: number = tell.namedEvents;

    await SecurityUserErasureEvents.unnameEvents({ projectId, tokens });

    const vaultRows: number = await SecurityUserVaultService.countRowsOfTokens({
      projectId,
      tokens,
    });

    await SecurityUserVaultService.eraseTokens({ projectId, tokens });

    progress.toldAt = now.toISOString();
    progress.tell = null;
    // A check part read read the events as they were before this tell: the next starts from the first event.
    progress.check = null;
    progress.namedEvents = Math.max(progress.namedEvents, events);
    counts.eventsUnnamed = Math.max(
      counts.eventsUnnamed,
      getEventsUnnamed(progress),
    );
    counts.vaultEntriesDeleted = Math.max(
      counts.vaultEntriesDeleted,
      vaultRows,
    );

    await SecurityUserErasureRequestService.markInProgress({
      requestId,
      counts,
      progress,
    });

    logger.info(
      `SecurityUserErasure: erasure request ${requestId.toString()} queued the token back into ${events} event(s), into the threat intel stamps of ${stamps} event(s), and the delete of ${vaultRows} vault row(s); its Detection Findings are read next.`,
    );

    // Nothing named the person here before it was told: nothing does now.
    await this.continueFindings({
      request,
      names,
      progress,
      counts,
      isClean: events === 0 && vaultRows === 0 && stamps === 0,
      now,
      deadline,
    });

    return { names, counts };
  }

  // The local tables an erasure changes: the events' (their stamps and findings too) and the vault's.
  public static getChangedTables(): Array<string> {
    return [
      getStorageTableName(SecurityEventService.model.tableName),
      getStorageTableName(SecurityUserVaultService.model.tableName),
    ];
  }

  /*
   * Whether ClickHouse is still applying a change the request queued
   * (SecurityUserErasureMutations, #12246): one queued at most as long ago
   * as a request waits before it is told again (RESUBMIT_AFTER_MS). One
   * waiting longer is not waited for: the request is checked, and told
   * again if anything is left.
   */
  public static async isApplyingChanges(
    request: SecurityUserErasureRequest,
  ): Promise<boolean> {
    return await SecurityUserErasureMutations.isAnyPending({
      tables: this.getChangedTables(),
      tokens: readErasureRequestTokens(request),
      maxAgeInSeconds: RESUBMIT_AFTER_MS / 1000,
    });
  }

  // Whether the run has the time the next stretch of a check takes (ERASURE_CHECK_ROOM_MS): a check never outlives its run.
  public static hasRoomToCheck(deadline: JobDeadline): boolean {
    return hasRoomFor(deadline, ERASURE_CHECK_ROOM_MS);
  }

  // How many events one read of a check reads at most (ERASURE_CHECK_EVENTS_PER_READ).
  public static getEventsPerCheckRead(): number {
    return ERASURE_CHECK_EVENTS_PER_READ;
  }

  /*
   * Whether anything in the vault or the events still names the person
   * (#12246), checked from where the check got to (`progress.check`,
   * #12590): the vault first, then the project's events a stretch at a
   * time, by when they happened, each read held to its time limit
   * (ERASURE_CHECK_EXECUTE_OPTIONS). It stops at the first thing it finds.
   * When it is done, when it was done is kept on the request (checkedAt) -
   * with the time it was told, for a request from before #11160 that kept
   * none. Later when the run has too little time left for the next
   * stretch: where it got to is kept, and a later run goes on from there.
   * A read that runs out of its time is the request's failure
   * (SecurityUserErasureCheckTimeout).
   */
  public static async checkNow(data: {
    request: SecurityUserErasureRequest;
    progress: SecurityUserErasureProgress;
    toldAt: number;
    now: Date;
    deadline: JobDeadline;
  }): Promise<ErasureCheck> {
    if (!this.hasRoomToCheck(data.deadline)) {
      return ErasureCheck.Later;
    }

    /*
     * A request from before #11160 kept no time it was told, read from its
     * updatedAt instead: kept from here on, as keeping where the check got
     * to changes updatedAt.
     */
    data.progress.toldAt =
      data.progress.toldAt || new Date(data.toldAt).toISOString();

    let found: ErasureCheck;

    try {
      found = await this.readCheck(data);
    } catch (error) {
      if (AnalyticsDatabaseService.isQueryTimeoutError(error)) {
        throw new SecurityUserErasureCheckTimeout(
          "The check that nothing in Security Events still names the person ran out of its time limit before it read a stretch of the project's events.",
        );
      }

      throw error;
    }

    if (found === ErasureCheck.Later) {
      return found;
    }

    data.progress.check = null;
    data.progress.checkedAt = data.now.toISOString();

    await SecurityUserErasureRequestService.markProgress({
      requestId: data.request.id!,
      progress: data.progress,
    });

    return found;
  }

  /*
   * The check's reads, on from where it got to: a new one reads the vault,
   * then each stretch goes on from where the last one ended, its end kept
   * on the request once nothing in it names the person. The stretches are
   * planned by how many events happened in each hour, read once a run and
   * again once the run has read past what that read found.
   */
  private static async readCheck(data: {
    request: SecurityUserErasureRequest;
    progress: SecurityUserErasureProgress;
    now: Date;
    deadline: JobDeadline;
  }): Promise<ErasureCheck> {
    const request: SecurityUserErasureRequest = data.request;
    const progress: SecurityUserErasureProgress = data.progress;

    if (readErasureRequestTokens(request).length === 0) {
      return ErasureCheck.Clean;
    }

    if (!progress.check) {
      if (!(await this.isVaultClean(request))) {
        return ErasureCheck.NotClean;
      }

      progress.check = { startedAt: data.now.toISOString(), readFrom: null };
    }

    const check: SecurityUserErasureCheckPass = progress.check;
    let byHour: SecurityEventsByHour | null = null;
    let stretches: number = 0;

    for (;;) {
      const fromMs: number | null = check.readFrom
        ? timeOf(check.readFrom)
        : null;

      if (!byHour || !canPlanStretchFrom(byHour, fromMs)) {
        byHour = await SecurityUserErasureEvents.countEventsByHour({
          projectId: request.projectId!,
          fromMs,
          executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
        });
      }

      const stretch: SecurityEventsStretch = planEventsStretch({
        fromMs,
        byHour,
        maxEvents: this.getEventsPerCheckRead(),
      });

      stretches++;

      if (!(await this.isStretchClean({ request, stretch }))) {
        return ErasureCheck.NotClean;
      }

      if (stretch.toMs === null) {
        return ErasureCheck.Clean;
      }

      check.readFrom = new Date(stretch.toMs).toISOString();

      await SecurityUserErasureRequestService.markProgress({
        requestId: request.id!,
        progress,
      });

      if (!this.hasRoomToCheck(data.deadline)) {
        logger.info(
          `SecurityUserErasure: erasure request ${request.id!.toString()} checked ${stretches} stretch(es) of its project's events, up to ${check.readFrom}, and found nothing naming the person; a later run checks on from there.`,
        );

        return ErasureCheck.Later;
      }
    }
  }

  // Whether no vault row of the request's tokens is left, at any age: read by the vault's key.
  public static async isVaultClean(
    request: SecurityUserErasureRequest,
  ): Promise<boolean> {
    const tokens: Array<string> = readErasureRequestTokens(request);

    return (
      tokens.length === 0 ||
      (await SecurityUserVaultService.countRowsOfTokens({
        projectId: request.projectId!,
        tokens,
      })) === 0
    );
  }

  /*
   * Whether nothing in a stretch of the project's events names the person
   * any more (#12590): no event the vault named through the tokens, and no
   * threat intel stamp of theirs (#11230). Read by the tokens alone, each
   * read held to a check's time limit; a stamp is matched to the names in
   * the worker.
   */
  public static async isStretchClean(data: {
    request: SecurityUserErasureRequest;
    stretch: SecurityEventsStretch;
  }): Promise<boolean> {
    const projectId: ObjectID = data.request.projectId!;
    const tokens: Array<string> = readErasureRequestTokens(data.request);

    if (tokens.length === 0) {
      return true;
    }

    if (
      (await SecurityUserErasureEvents.countNamedEvents({
        projectId,
        tokens,
        stretch: data.stretch,
        executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
      })) > 0
    ) {
      return false;
    }

    return !(await SecurityUserErasureThreatStamps.hasStampsLeft({
      projectId,
      tokens,
      names: this.getKeptNames(data.request),
      stretch: data.stretch,
      executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
    }));
  }

  /*
   * Whether a pass of the findings started now would be the final check:
   * nothing in the vault or the events has named the person for as long as
   * a detection that read them before could still be writing a finding.
   */
  public static canStartFinalPass(data: {
    progress: SecurityUserErasureProgress;
    isClean: boolean;
    now: Date;
  }): boolean {
    return (
      data.isClean &&
      Boolean(data.progress.cleanSince) &&
      timeOf(data.progress.cleanSince) + DETECTION_TURN_SETTLE_MS <=
        data.now.getTime()
    );
  }

  /*
   * The read of the project's findings, on from where it got to (#11160,
   * SecurityUserErasureProgress says how): this run's share of the pass it
   * is in, or the next pass once one can be the final check - and the
   * request completed when a final pass found nothing to change.
   */
  public static async continueFindings(data: {
    request: SecurityUserErasureRequest;
    names: ReadonlyArray<ErasedName>;
    progress: SecurityUserErasureProgress;
    counts: SecurityUserErasureCounts;
    isClean: boolean;
    now: Date;
    deadline: JobDeadline;
    /*
     * For a request clean since an earlier run: the check it takes once
     * more before it is marked done (#12246). None when `isClean` was
     * checked on this run, or worked out from what this run's tell counted.
     */
    confirmClean?: (() => Promise<ErasureCheck>) | undefined;
  }): Promise<void> {
    const request: SecurityUserErasureRequest = data.request;
    const progress: SecurityUserErasureProgress = data.progress;
    const cleanSince: string | null = data.isClean
      ? progress.cleanSince || data.now.toISOString()
      : null;
    const isCleanSinceNew: boolean = cleanSince !== progress.cleanSince;

    progress.cleanSince = cleanSince;

    const save: () => Promise<void> = async (): Promise<void> => {
      await SecurityUserErasureRequestService.markProgress({
        requestId: request.id!,
        progress,
        eventsUnnamed: Math.max(
          data.counts.eventsUnnamed,
          getEventsUnnamed(progress),
        ),
      });
    };

    // The names the request keeps, with each correlation's value the read finds.
    let kept: Array<ErasedName> = [...data.names];

    const complete: () => Promise<void> = async (): Promise<void> => {
      /*
       * Clean since an earlier run: checked once more first. Something that
       * names the person again keeps it from completing, and it waits to
       * be told again; a run with no time left for the check, or for the
       * rest of it, leaves it to the next (#12590).
       */
      if (data.confirmClean) {
        const found: ErasureCheck = await data.confirmClean();

        if (found !== ErasureCheck.Clean) {
          if (found === ErasureCheck.NotClean) {
            progress.cleanSince = null;
          }

          await save();

          return;
        }
      }

      await save();
      await this.complete({
        request,
        names: kept,
        counts: {
          ...data.counts,
          eventsUnnamed: Math.max(
            data.counts.eventsUnnamed,
            getEventsUnnamed(progress),
          ),
        },
        deadline: data.deadline,
      });
    };

    // Nothing a finding could name the person by: done once ClickHouse is.
    if (data.names.length === 0) {
      if (data.isClean) {
        await complete();
      } else if (isCleanSinceNew) {
        await save();
      }

      return;
    }

    let pass: SecurityUserErasureFindingsPass | null = progress.findings;

    if (pass && pass.endedAt) {
      if (pass.isFinal && pass.changed === 0 && data.isClean) {
        await complete();

        return;
      }

      // The next pass waits until it can be the final check.
      if (!this.canStartFinalPass(data)) {
        if (isCleanSinceNew) {
          await save();
        }

        return;
      }

      pass = this.startPass({ number: pass.number + 1, ...data });
    } else if (!pass) {
      pass = this.startPass({ number: 1, ...data });
    }

    progress.findings = pass;

    const startedWith: { changed: number; unnamed: number } = {
      changed: pass.changed,
      unnamed: pass.unnamed,
    };
    const current: SecurityUserErasureFindingsPass = pass;

    const step: FindingsScanStep =
      await SecurityUserErasureFindings.scanFindings({
        projectId: request.projectId!,
        names: data.names,
        tokens: readErasureRequestTokens(request),
        after: current.after,
        deadline: data.deadline,
        onChangesFound: async (
          correlationValues: Array<ErasedName>,
        ): Promise<void> => {
          const more: Array<ErasedName> = distinctNames([
            ...kept,
            ...correlationValues,
          ]);

          if (more.length > kept.length) {
            kept = more;
            await SecurityUserErasureRequestService.markNames({
              requestId: request.id!,
              names: kept,
            });
          }
        },
        onProgress: async (scanned: FindingsScanProgress): Promise<void> => {
          // What else carries the fingerprint of a correlation's values the batch changed.
          if (scanned.correlationValues.length > 0) {
            await SecurityUserErasureRecords.rewriteFingerprints({
              projectId: request.projectId!,
              groupValues: scanned.correlationValues,
              deadline: data.deadline,
            });
          }

          current.after = scanned.after;
          current.changed = startedWith.changed + scanned.changed;
          current.unnamed = startedWith.unnamed + scanned.unnamed;

          await save();
        },
      });

    logger.info(
      `SecurityUserErasure: erasure request ${request.id!.toString()} read its project's Detection Findings (pass ${current.number}${current.isFinal ? ", the final check" : ""}) and queued a change for ${step.changed} of them${step.isAtEnd ? ", to the last one" : `; it stopped (${step.stoppedBy || "early"}) and a later run goes on from there`}.`,
    );

    if (!step.isAtEnd) {
      return;
    }

    current.endedAt = OneUptimeDate.getCurrentDate().toISOString();
    progress.unnamedFindings = Math.max(
      progress.unnamedFindings,
      current.unnamed,
    );

    if (current.isFinal && current.changed === 0 && data.isClean) {
      await complete();

      return;
    }

    await save();
  }

  // A new pass of the findings, from the first; the final check when it can be.
  private static startPass(data: {
    number: number;
    progress: SecurityUserErasureProgress;
    isClean: boolean;
    now: Date;
  }): SecurityUserErasureFindingsPass {
    return {
      number: data.number,
      startedAt: data.now.toISOString(),
      after: null,
      changed: 0,
      unnamed: 0,
      isFinal: this.canStartFinalPass(data),
      endedAt: null,
    };
  }

  /*
   * A run that failed: tried again later while attempts remain, else
   * Failed, with the project's owners told. Never throws.
   */
  private static async recordFailure(data: {
    request: SecurityUserErasureRequest;
    error: unknown;
  }): Promise<void> {
    const request: SecurityUserErasureRequest = data.request;
    const requestId: ObjectID = request.id!;
    const reason: string = getErrorMessage(data.error);
    const attempts: number = (request.attempts || 0) + 1;

    logger.error(
      `SecurityUserErasure: erasure request ${requestId.toString()} failed (attempt ${attempts} of ${MAX_ERASURE_ATTEMPTS}): ${reason}`,
    );

    try {
      if (attempts < MAX_ERASURE_ATTEMPTS) {
        await SecurityUserErasureRequestService.markAttemptFailed({
          requestId,
          // Claimed already when the run failed: its next run runs it again.
          status: SecurityUserErasureRequestStatus.InProgress,
          attempts,
          failureReason: reason,
        });

        return;
      }

      await SecurityUserErasureRequestService.markFailed({
        requestId,
        attempts,
        failureReason: reason,
      });
    } catch (error) {
      logger.error(
        `SecurityUserErasure: could not record the failure of erasure request ${requestId.toString()}.`,
      );
      logger.error(error);

      return;
    }

    // A legal obligation that could not be met reaches a person, not only a log line.
    try {
      await ProjectService.sendEmailToProjectOwners(
        request.projectId!,
        "A Security Events erasure request could not be completed",
        `An erasure request in Security Events (id ${requestId.toString()}) failed ${MAX_ERASURE_ATTEMPTS} times and has been marked as failed. Last error: ${reason}. ` +
          `The user vault still refuses the person's tokens, so it never names them again, but some of what named them may remain. Review it under Security Events > Settings > Erasure Requests, and file the request again to retry: erasure requests carry a compliance deadline.`,
      );
    } catch (error) {
      logger.error(
        `SecurityUserErasure: could not tell the Project Owners about failed erasure request ${requestId.toString()}: ${getErrorMessage(error)}`,
      );
    }
  }
}
