import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import UserOnCallLog from "../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../Models/DatabaseModels/UserOnCallLogTimeline";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { isOnCallPageAgainRun } from "../../../Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import { isOnCallDirectPage } from "../../../Types/OnCallDutyPolicy/OnCallDirectPage";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import {
  getOnCallEscalationDueAt,
  isOnCallEscalationWaitOver,
} from "../../../Types/OnCallDutyPolicy/OnCallEscalationWait";
import { isOnCallObserverPage } from "../../../Types/OnCallDutyPolicy/OnCallObserverPage";
import { getOnCallRunLaterLevels } from "../../../Types/OnCallDutyPolicy/OnCallRunLevel";
import { isOnCallTestPage } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import {
  isOnCallLevelNotDelivered,
  isOnCallPageNotDelivered,
  OnCallLevelNotification,
  OnCallLevelPage,
} from "../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";
import Redis from "../../Infrastructure/Redis";
import AlertEpisodeService from "../../Services/AlertEpisodeService";
import AlertService from "../../Services/AlertService";
import IncidentEpisodeService from "../../Services/IncidentEpisodeService";
import IncidentService from "../../Services/IncidentService";
import OnCallDutyPolicyExecutionLogService from "../../Services/OnCallDutyPolicyExecutionLogService";
import UserOnCallLogService from "../../Services/UserOnCallLogService";
import UserOnCallLogTimelineService from "../../Services/UserOnCallLogTimelineService";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import OnCallEscalationAdvance, {
  ON_CALL_RUN_MOVE_ON_SELECT,
  OnCallEscalationAdvanceKind,
  OnCallEscalationAdvanceResult,
} from "./OnCallEscalationAdvance";
import OnCallLevelsInFlight from "./OnCallLevelsInFlight";
import OnCallMoveOnsInFlight from "./OnCallMoveOnsInFlight";

/*
 * MOVING A RUN ON AT ONCE FROM A LEVEL WHOSE EVERY PAGE WAS REPORTED
 * UNDELIVERED (#12945).
 *
 * What counts, and why, is in Types/OnCallDutyPolicy/OnCallUndeliveredLevel.
 * This looks at a level again when one of its pages may have stopped being
 * able to reach anybody:
 *
 *  - a notification of it is written as not delivered: a carrier's or a
 *    push service's report (API/SMS.ts, API/Call.ts, API/WhatsApp.ts,
 *    ExpoPushReceiptService), a mail service's bounce (EmailEventRecorder,
 *    #13086), a send refused, a channel switched off
 *    (UserOnCallLogTimelineService's update hook);
 *  - a person's page has sent all it was going to: their notification log
 *    is Completed, or ended in Error (UserOnCallLogService's update hook) -
 *    an SMS reported undelivered while their call was still to come is
 *    looked at again once the call went out and failed too.
 *
 * Both hooks ask in the background (checkInBackground), so a provider's
 * callback and the worker sending a person's notifications wait for
 * nothing. A page that can still reach its person - most pages - is told
 * apart from its own notifications and goes no further, so its run is not
 * even read. Looking again is cheap and safe to repeat: a provider that
 * sends its callback again, two reports landing together, the worker's
 * own tick - the move is claimed (OnCallEscalationAdvance), so the run
 * moves on once, and the level's line is written once.
 *
 * The run moves on only while all of this still holds, read as it is
 * looked at:
 *
 *  - it is paging (Executing): not a test page, a direct page, a page
 *    again or an observers' page - those have their own ends - and not
 *    answered;
 *  - it is still on the level of the page that changed, in the same pass:
 *    a report about a page of an earlier level, or of the same level in an
 *    earlier pass, changes nothing;
 *  - the level's wait has not run out: the worker moves the run on this
 *    minute anyway;
 *  - no page of the level can reach anybody, one was reported undelivered,
 *    and the level reached somebody as it paged (isOnCallLevelNotDelivered)
 *    - a level that reached nobody then moved on at once already;
 *  - a later level of the policy is left in this pass. The last level
 *    waits out its wait, so the policy never starts again, or ends, sooner
 *    than it would have;
 *  - the level is not paging its people still, nor is a move of the run
 *    under way (OnCallLevelsInFlight, OnCallMoveOnsInFlight, kept in the
 *    cache: a cache that is down, or that cannot be read, cannot say, and
 *    leaves every run as it is);
 *  - the record it pages about is neither acknowledged nor resolved (nor
 *    gone): somebody has it, and the run stops at its next tick. Read last,
 *    just before the move.
 *
 * Anything it cannot read leaves the run as it is: it waits out the
 * level's wait, as every run did before.
 */

/*
 * How long before a level's start, by the run's clock, one of its pages may
 * have been written by the database's: the run's moment is written by the
 * server's clock, a page's creation by Postgres'. A page of the same level
 * in the pass before was written at least one worker tick - a minute -
 * earlier.
 */
export const ON_CALL_LEVEL_START_SLACK_MS: number = 30 * 1000;

/*
 * The run, as moving it on reads it, with what says whether it moves on
 * here. Built when it is read, not as the module loads: the services that
 * call here are loaded by the module that moving on comes from.
 */
const getRunSelect: () => Select<OnCallDutyPolicyExecutionLog> =
  (): Select<OnCallDutyPolicyExecutionLog> => {
    return {
      ...ON_CALL_RUN_MOVE_ON_SELECT,
      acknowledgedAt: true,
      isObserverPage: true,
    };
  };

// A person's page whose level is looked at: its run, its level, and when it was written.
interface PageOfLevel {
  runId: ObjectID;
  ruleId: ObjectID;
  pagedAt: Date;
}

export default class OnCallUndeliveredLevel {
  /*
   * Looks again at the levels of these pages - people's notification logs
   * (UserOnCallLog) - in the background: returns at once, never throws.
   */
  public static checkInBackground(data: {
    userOnCallLogIds: Array<ObjectID | null | undefined>;
  }): void {
    const userOnCallLogIds: Array<ObjectID> = OnCallEscalationAdvance.uniqueIds(
      data.userOnCallLogIds,
    );

    if (userOnCallLogIds.length === 0) {
      return;
    }

    this.check({ userOnCallLogIds: userOnCallLogIds }).catch((err: Error) => {
      // check() never rejects; this only keeps a surprise out of the way.
      logger.error(err);
    });
  }

  /*
   * Looks again at the levels of these pages: each run among them, at the
   * level of its pages, moves on at once if every page of that level was
   * reported undelivered. What each move came to, for each run it moved
   * on - a move somebody else claimed first is theirs, and left out. Never
   * throws.
   */
  @CaptureSpan()
  public static async check(data: {
    userOnCallLogIds: Array<ObjectID>;
  }): Promise<Array<OnCallEscalationAdvanceResult>> {
    const results: Array<OnCallEscalationAdvanceResult> = [];

    /*
     * Whether a level is paging still, or a move of its run is under way,
     * is kept in the cache: without it nothing can move on here, and
     * nothing is read.
     */
    if (!Redis.isConnected()) {
      return results;
    }

    let pages: Array<PageOfLevel>;

    try {
      pages = await this.readPagesNotDelivered(data.userOnCallLogIds);
    } catch (err) {
      logger.error(
        "Could not read the on-call pages whose levels were to be looked at again; their runs wait out their levels as they always have.",
      );
      logger.error(err as Error);
      return results;
    }

    for (const page of pages) {
      const result: OnCallEscalationAdvanceResult | null =
        await this.checkLevel(page);

      if (result && result.kind !== OnCallEscalationAdvanceKind.NotClaimed) {
        results.push(result);
      }
    }

    return results;
  }

  /*
   * The levels of those of these pages that can reach their person no more
   * (isOnCallPageNotDelivered), once each: a run, a level of it, and the
   * newest of the pages read on it. Any other page holds its level to its
   * wait, which is the end of it; a page of no policy's level (a direct
   * page) has none.
   */
  private static async readPagesNotDelivered(
    userOnCallLogIds: Array<ObjectID>,
  ): Promise<Array<PageOfLevel>> {
    if (userOnCallLogIds.length === 0) {
      return [];
    }

    const logs: Array<UserOnCallLog> = (
      (await UserOnCallLogService.findBy({
        query: {
          _id: QueryHelper.any(userOnCallLogIds),
        },
        select: {
          _id: true,
          onCallDutyPolicyExecutionLogId: true,
          onCallDutyPolicyEscalationRuleId: true,
          createdAt: true,
          status: true,
          acknowledgedAt: true,
        },
        skip: 0,
        limit: Math.min(userOnCallLogIds.length, LIMIT_PER_PROJECT),
        props: {
          isRoot: true,
        },
      })) || []
    ).filter((log: UserOnCallLog): boolean => {
      // Done and not answered, before its notifications are read.
      return (
        Boolean(
          log.id &&
            log.onCallDutyPolicyExecutionLogId &&
            log.onCallDutyPolicyEscalationRuleId &&
            log.createdAt,
        ) &&
        isOnCallPageNotDelivered({
          status: log.status,
          acknowledgedAt: log.acknowledgedAt,
          notifications: [],
        })
      );
    });

    if (logs.length === 0) {
      return [];
    }

    const notifications: Map<string, Array<OnCallLevelNotification>> | null =
      await this.readNotificationsOf(
        logs.map((log: UserOnCallLog): ObjectID => {
          return log.id!;
        }),
      );

    if (!notifications) {
      return [];
    }

    const byLevel: Map<string, PageOfLevel> = new Map<string, PageOfLevel>();

    for (const log of logs) {
      if (
        !isOnCallPageNotDelivered({
          status: log.status,
          acknowledgedAt: log.acknowledgedAt,
          notifications: notifications.get(this.key(log.id!)) || [],
        })
      ) {
        continue;
      }

      const pagedAt: Date = OneUptimeDate.fromString(log.createdAt!);
      const key: string = `${this.key(log.onCallDutyPolicyExecutionLogId!)}:${this.key(log.onCallDutyPolicyEscalationRuleId!)}`;
      const known: PageOfLevel | undefined = byLevel.get(key);

      if (!known || known.pagedAt.getTime() < pagedAt.getTime()) {
        byLevel.set(key, {
          runId: log.onCallDutyPolicyExecutionLogId!,
          ruleId: log.onCallDutyPolicyEscalationRuleId!,
          pagedAt: pagedAt,
        });
      }
    }

    return Array.from(byLevel.values());
  }

  /*
   * One run, at the level of one of its pages: moved on at once when every
   * page of that level was reported undelivered and all else holds (see
   * above). Null when it was not. Never throws.
   */
  private static async checkLevel(
    page: PageOfLevel,
  ): Promise<OnCallEscalationAdvanceResult | null> {
    try {
      const run: OnCallDutyPolicyExecutionLog | null =
        await OnCallDutyPolicyExecutionLogService.findOneById({
          id: page.runId,
          select: getRunSelect(),
          props: {
            isRoot: true,
          },
        });

      if (!run || !run.id || !this.movesOnWhenNotDelivered(run)) {
        return null;
      }

      const now: Date = OneUptimeDate.getCurrentDate();

      // The level the run is on now, in this pass, its wait still running.
      const since: Date | null = this.getLevelPagesSince({
        run: run,
        page: page,
        now: now,
      });

      const waitEndsAt: Date | undefined = getOnCallEscalationDueAt(run);

      if (!since || !waitEndsAt) {
        return null;
      }

      const pages: Array<OnCallLevelPage> | null = await this.readLevelPages({
        runId: run.id,
        ruleId: page.ruleId,
        since: since,
      });

      if (!pages || !isOnCallLevelNotDelivered(pages)) {
        return null;
      }

      // The level's next in this pass: none, and the run waits out the level.
      const levels: Array<OnCallDutyPolicyEscalationRule> =
        await OnCallEscalationAdvance.readLevels(run);

      if (getOnCallRunLaterLevels({ run: run, levels: levels }).length === 0) {
        logger.debug(
          `On-call execution log ${run.id.toString()}: no page of escalation rule ${page.ruleId.toString()} was delivered, and it is the last level of its pass; it waits out its wait before the policy starts again or ends.`,
          { projectId: run.projectId?.toString() } as LogAttributes,
        );

        return null;
      }

      if (await this.isLevelOrMoveInFlight(run.id)) {
        return null;
      }

      if (await this.isRecordTaken(run)) {
        return null;
      }

      logger.info(
        `On-call execution log ${run.id.toString()}: no page of escalation rule ${page.ruleId.toString()} was delivered; moving on to its next level now rather than at ${waitEndsAt.toISOString()}.`,
        { projectId: run.projectId?.toString() } as LogAttributes,
      );

      return await OnCallEscalationAdvance.advance({
        run: run,
        now: now,
        notDeliveredLevel: {
          ruleId: page.ruleId,
          waitEndsAt: waitEndsAt,
        },
      });
    } catch (err) {
      logger.error(
        `Could not look at whether the pages of escalation rule ${page.ruleId.toString()} of on-call execution log ${page.runId.toString()} were delivered; the run waits out the level as it always has.`,
      );
      logger.error(err as Error);
      return null;
    }
  }

  /*
   * Whether a run is one that moves on when its level's pages are not
   * delivered: paging, not answered, and paging through a policy's levels
   * for a record nobody has yet. A test page, a direct page, a page again
   * and an observers' page each end their own way.
   */
  private static movesOnWhenNotDelivered(
    run: OnCallDutyPolicyExecutionLog,
  ): boolean {
    return (
      run.status === OnCallDutyPolicyStatus.Executing &&
      !run.acknowledgedAt &&
      !isOnCallTestPage(run) &&
      !isOnCallDirectPage(run) &&
      !isOnCallPageAgainRun(run) &&
      !isOnCallObserverPage(run)
    );
  }

  /*
   * When the pages of the level the run is on were written from: its start,
   * less the clocks' slack - or null when the page is not of that level in
   * this pass, or the level's wait has run out, and the worker moves the
   * run on this minute.
   */
  private static getLevelPagesSince(data: {
    run: OnCallDutyPolicyExecutionLog;
    page: PageOfLevel;
    now: Date;
  }): Date | null {
    const run: OnCallDutyPolicyExecutionLog = data.run;

    if (
      !run.lastExecutedEscalationRuleId ||
      this.key(run.lastExecutedEscalationRuleId) !==
        this.key(data.page.ruleId) ||
      !run.lastEscalationRuleExecutedAt
    ) {
      return null;
    }

    const since: Date = new Date(
      OneUptimeDate.fromString(run.lastEscalationRuleExecutedAt).getTime() -
        ON_CALL_LEVEL_START_SLACK_MS,
    );

    if (
      isNaN(since.getTime()) ||
      data.page.pagedAt.getTime() < since.getTime() ||
      isOnCallEscalationWaitOver(run, data.now)
    ) {
      return null;
    }

    return since;
  }

  /*
   * Whether the run's level is paging its people still - or stopped part
   * way, and is resumed by the worker - or a move of the run is under way.
   * Kept in the cache (Redis): one that is not connected, or whose read
   * fails, cannot say, and the level is taken to be paging still - a page
   * of its first person refused as it was sent is not the level's last.
   */
  private static async isLevelOrMoveInFlight(
    runId: ObjectID,
  ): Promise<boolean> {
    if (!Redis.isConnected()) {
      return true;
    }

    const key: string = runId.toString();

    try {
      if (
        (await OnCallLevelsInFlight.read([runId], { throwOnError: true })).has(
          key,
        )
      ) {
        return true;
      }

      return (
        await OnCallMoveOnsInFlight.read([runId], { throwOnError: true })
      ).has(key);
    } catch (err) {
      logger.warn(
        `Could not read whether on-call execution log ${key} is paging a level or moving on; it waits out its level as it always has: ${err}`,
      );

      return true;
    }
  }

  /*
   * Whether somebody has the record the run pages about: it is acknowledged
   * or resolved - or gone, which throws. A run that names no record has
   * nothing to say it is still wanted, and is left as it is.
   */
  private static async isRecordTaken(
    run: OnCallDutyPolicyExecutionLog,
  ): Promise<boolean> {
    const checks: Array<() => Promise<boolean>> = [];

    if (run.triggeredByIncidentId) {
      const incidentId: ObjectID = run.triggeredByIncidentId;
      checks.push(() => {
        return IncidentService.isIncidentAcknowledged({
          incidentId: incidentId,
        });
      });
    }

    if (run.triggeredByAlertId) {
      const alertId: ObjectID = run.triggeredByAlertId;
      checks.push(() => {
        return AlertService.isAlertAcknowledged({ alertId: alertId });
      });
    }

    if (run.triggeredByIncidentEpisodeId) {
      const episodeId: ObjectID = run.triggeredByIncidentEpisodeId;
      checks.push(() => {
        return IncidentEpisodeService.isEpisodeAcknowledged({
          episodeId: episodeId,
        });
      });
    }

    if (run.triggeredByAlertEpisodeId) {
      const episodeId: ObjectID = run.triggeredByAlertEpisodeId;
      checks.push(() => {
        return AlertEpisodeService.isEpisodeAcknowledged({
          episodeId: episodeId,
        });
      });
    }

    if (checks.length === 0) {
      return true;
    }

    for (const check of checks) {
      if (await check()) {
        return true;
      }
    }

    return false;
  }

  /*
   * The pages of the level the run is on, in this pass: every person's
   * notification log written for the level since it started, each with its
   * notifications and its line on the run's timeline. Null when not all of
   * them could be read: nothing to go on.
   */
  private static async readLevelPages(data: {
    runId: ObjectID;
    ruleId: ObjectID;
    since: Date;
  }): Promise<Array<OnCallLevelPage> | null> {
    const logs: Array<UserOnCallLog> =
      (await UserOnCallLogService.findBy({
        query: {
          onCallDutyPolicyExecutionLogId: data.runId,
          onCallDutyPolicyEscalationRuleId: data.ruleId,
          createdAt: QueryHelper.greaterThanEqualTo(data.since),
        },
        select: {
          _id: true,
          status: true,
          acknowledgedAt: true,
          onCallDutyPolicyExecutionLogTimelineId: true,
          onCallDutyPolicyExecutionLogTimeline: {
            status: true,
          },
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      })) || [];

    // None read, or more than one read holds: nothing to go on.
    if (
      logs.length === 0 ||
      logs.length >= LIMIT_PER_PROJECT ||
      logs.some((log: UserOnCallLog): boolean => {
        return !log.id;
      })
    ) {
      return null;
    }

    const notifications: Map<string, Array<OnCallLevelNotification>> | null =
      await this.readNotificationsOf(
        logs.map((log: UserOnCallLog): ObjectID => {
          return log.id!;
        }),
      );

    if (!notifications) {
      return null;
    }

    return logs.map((log: UserOnCallLog): OnCallLevelPage => {
      return {
        status: log.status,
        acknowledgedAt: log.acknowledgedAt,
        lineStatus: log.onCallDutyPolicyExecutionLogTimeline?.status,
        notifications: notifications.get(this.key(log.id!)) || [],
      };
    });
  }

  /*
   * The notifications of these pages, by the page's id - or null when not
   * all of them could be read: a notification not read may be one that
   * arrived.
   */
  private static async readNotificationsOf(
    userOnCallLogIds: Array<ObjectID>,
  ): Promise<Map<string, Array<OnCallLevelNotification>> | null> {
    const rows: Array<UserOnCallLogTimeline> =
      (await UserOnCallLogTimelineService.findBy({
        query: {
          userNotificationLogId: QueryHelper.any(userOnCallLogIds),
        },
        select: {
          _id: true,
          userNotificationLogId: true,
          status: true,
          statusMessage: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      })) || [];

    if (rows.length >= LIMIT_PER_PROJECT) {
      return null;
    }

    const byPage: Map<string, Array<OnCallLevelNotification>> = new Map<
      string,
      Array<OnCallLevelNotification>
    >();

    for (const row of rows) {
      if (!row.userNotificationLogId) {
        continue;
      }

      const key: string = this.key(row.userNotificationLogId);
      const notifications: Array<OnCallLevelNotification> =
        byPage.get(key) || [];

      notifications.push({
        status: row.status,
        statusMessage: row.statusMessage,
      });

      byPage.set(key, notifications);
    }

    return byPage;
  }

  // An id as a key: one spelling, whatever its case.
  private static key(id: ObjectID): string {
    return id.toString().toLowerCase();
  }
}
