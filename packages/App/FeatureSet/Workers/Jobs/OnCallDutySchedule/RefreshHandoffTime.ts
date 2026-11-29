import ObjectID from "Common/Types/ObjectID";
import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleService from "Common/Server/Services/OnCallDutyPolicyScheduleService";

const BATCH_SIZE: number = 500;

RunCron(
  "OnCallDutySchedule:RefreshHandoffTime",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    logger.debug("Starting cron job: OnCallDutySchedule:RefreshHandoffTime");

    const now: Date = OneUptimeDate.getCurrentDate();

    /*
     * Three predicates find schedules needing a handoff refresh, including
     * schedules whose roster resolved to all-null (except while Terraform /
     * API layer edits wait on rosterRefreshDueAt, #7813). Each predicate is
     * keyset-paginated in bounded batches so large tenants neither load all
     * schedules at once nor miss schedules past LIMIT_MAX.
     */
    const scheduleQueries: Array<Query<OnCallDutyPolicySchedule>> = [
      {
        rosterHandoffAt: QueryHelper.lessThanEqualTo(now),
      },
      {
        rosterNextStartAt: QueryHelper.lessThanEqualTo(now),
        rosterHandoffAt: QueryHelper.isNull(),
      },
      {
        currentUserIdOnRoster: QueryHelper.isNull(),
        rosterHandoffAt: QueryHelper.isNull(),
        rosterNextStartAt: QueryHelper.isNull(),
        rosterRefreshDueAt: QueryHelper.isNull(),
      },
    ];

    /*
     * Dedup by id across all three predicates so a schedule matching more than
     * one predicate is refreshed at most once per tick.
     */
    const seenScheduleIds: Set<string> = new Set<string>();
    let processedCount: number = 0;

    for (const baseQuery of scheduleQueries) {
      if (deadline.hasPassed()) {
        break;
      }

      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const batch: Array<OnCallDutyPolicySchedule> =
          await OnCallDutyPolicyScheduleService.findAllBy({
            query: {
              ...baseQuery,
              ...(afterId
                ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
                : {}),
            },
            select: {
              _id: true,
              name: true,
              currentUserIdOnRoster: true,
              rosterStartAt: true,
              rosterHandoffAt: true,
              rosterNextStartAt: true,
              rosterNextHandoffAt: true,
              nextUserIdOnRoster: true,
            },
            sort: {
              _id: SortOrder.Ascending,
            },
            limit: BATCH_SIZE,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

        if (batch.length === 0) {
          break;
        }

        for (const onCallSchedule of batch) {
          if (deadline.hasPassed()) {
            break;
          }

          const scheduleId: string | undefined = onCallSchedule.id?.toString();
          if (!scheduleId || seenScheduleIds.has(scheduleId)) {
            continue;
          }
          seenScheduleIds.add(scheduleId);
          processedCount++;

          try {
            logger.debug(`Processing schedule with ID: ${scheduleId}`);
            await OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule(
              onCallSchedule.id!,
            );
            logger.debug(
              `Successfully refreshed schedule with ID: ${scheduleId}`,
            );
          } catch (err) {
            logger.error(
              `Error refreshing current user and handoff time for schedule: ${scheduleId}`,
            );
            logger.error(err);
          }
        }

        const lastId: string | undefined =
          batch[batch.length - 1]?.id?.toString() ||
          batch[batch.length - 1]?._id?.toString();

        if (batch.length < BATCH_SIZE || !lastId) {
          break;
        }

        afterId = lastId;
      }
    }

    logger.debug(
      `Completed cron job: OnCallDutySchedule:RefreshHandoffTime (processed ${processedCount} schedule(s))`,
    );
  },
);
