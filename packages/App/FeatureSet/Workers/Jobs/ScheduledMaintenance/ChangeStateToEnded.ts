import ObjectID from "Common/Types/ObjectID";
import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "Common/Server/Services/ScheduledMaintenanceStateService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Query from "Common/Server/Types/Database/Query";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStartUtil from "Common/Utils/ScheduledMaintenanceStart";

const BATCH_SIZE: number = 500;

/*
 * Ends every event in progress whose end time has passed: moves it into its
 * project's ended state - the first from the top flagged ended
 * (ScheduledMaintenanceStartUtil.getEndedState), read once per project on
 * each run. In progress is the one rule
 * (Common/Utils/ScheduledMaintenanceStart): in the project's ongoing state,
 * or in a state of the project's own placed between Ongoing and Ended, such
 * as "Verifying" - an event moved on to one of those is ended at its end
 * time as much as one left ongoing. The state service names the states to
 * ask for (getInProgressEventQueriesOfEveryProject).
 *
 * The move does the rest, as any end does
 * (ScheduledMaintenanceStateTimelineService): it puts the monitors the event
 * holds back to operational and probes them again, reading them as they are
 * stored at that moment. So the job reads only what the move needs - not
 * the event's monitors, nor the status it changed them to.
 */
RunCron(
  "ScheduledMaintenance:ChangeStateToEnded",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    const inProgressQueries: Array<Query<ScheduledMaintenance>> =
      await ScheduledMaintenanceStateService.getInProgressEventQueriesOfEveryProject();

    const now: Date = OneUptimeDate.getCurrentDate();

    const eventIdsRead: Set<string> = new Set<string>();
    const endedStateByProjectId: Map<string, ScheduledMaintenanceState | null> =
      new Map<string, ScheduledMaintenanceState | null>();

    for (const inProgressQuery of inProgressQueries) {
      if (deadline.hasPassed()) {
        break;
      }

      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const overdueEvents: Array<ScheduledMaintenance> =
          await ScheduledMaintenanceService.findAllBy({
            query: {
              ...inProgressQuery,
              endsAt: QueryHelper.lessThan(now),
              ...(afterId
                ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
                : {}),
            },
            props: {
              isRoot: true,
            },
            select: {
              _id: true,
              projectId: true,
              shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded:
                true,
            },
            sort: {
              _id: SortOrder.Ascending,
            },
            limit: BATCH_SIZE,
            skip: 0,
          });

        if (overdueEvents.length === 0) {
          break;
        }

        for (const event of overdueEvents) {
          if (deadline.hasPassed()) {
            break;
          }

          const eventId: string = event.id?.toString() || "";

          if (!eventId || eventIdsRead.has(eventId)) {
            continue;
          }

          eventIdsRead.add(eventId);

          const projectKey: string = event.projectId?.toString() || "";

          if (!endedStateByProjectId.has(projectKey)) {
            endedStateByProjectId.set(
              projectKey,
              ScheduledMaintenanceStartUtil.getEndedState({
                states:
                  await ScheduledMaintenanceStateService.getAllScheduledMaintenanceStates(
                    {
                      projectId: event.projectId!,
                      props: {
                        isRoot: true,
                      },
                    },
                  ),
              }),
            );
          }

          const scheduledMaintenanceState: ScheduledMaintenanceState | null =
            endedStateByProjectId.get(projectKey) || null;

          if (!scheduledMaintenanceState || !scheduledMaintenanceState.id) {
            continue;
          }

          await ScheduledMaintenanceService.changeScheduledMaintenanceState({
            projectId: event.projectId!,
            scheduledMaintenanceId: event.id!,
            scheduledMaintenanceStateId: scheduledMaintenanceState.id,
            shouldNotifyStatusPageSubscribers: Boolean(
              event.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded,
            ),
            isSubscribersNotified: false,
            notifyOwners: true,
            props: {
              isRoot: true,
            },
          });
        }

        const lastId: string | undefined =
          overdueEvents[overdueEvents.length - 1]?.id?.toString() ||
          overdueEvents[overdueEvents.length - 1]?._id?.toString();

        if (overdueEvents.length < BATCH_SIZE || !lastId) {
          break;
        }

        afterId = lastId;
      }
    }
  },
);
