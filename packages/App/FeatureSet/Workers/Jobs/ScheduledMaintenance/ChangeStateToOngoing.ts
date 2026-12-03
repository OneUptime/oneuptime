import ObjectID from "Common/Types/ObjectID";
import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "Common/Server/Services/ScheduledMaintenanceStateService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStartUtil from "Common/Utils/ScheduledMaintenanceStart";
import ScheduledMaintenanceStateChangeFailures, {
  ScheduledMaintenanceStateChange,
} from "Common/Server/Utils/ScheduledMaintenance/ScheduledMaintenanceStateChangeFailures";

const BATCH_SIZE: number = 500;

/*
 * Starts every event waiting for its start time once that time has passed:
 * moves it into its project's ongoing state. Waiting is the one rule
 * (Common/Utils/ScheduledMaintenanceStart.isWaitingToStart): in the
 * project's scheduled state, or in a state of the project's own placed after
 * Scheduled and before Ongoing, such as "Confirmed" - an event moved on to
 * one of those is started at its time as much as one left scheduled. A
 * state placed before Scheduled, a draft or an approval step, waits for a
 * person instead. The state service names the states to ask for
 * (getWaitingToStartEventQueriesOfEveryProject).
 *
 * The move does the rest, as any start does
 * (ScheduledMaintenanceStateTimelineService): it stops probing the event's
 * monitors and changes them to the event's Change Monitor Status to, read
 * as it is stored at that moment. That status can be changed until the
 * event starts, so it is not read here, up to a minute before.
 *
 * The ongoing state is the project's - the first from the top flagged
 * ongoing (ScheduledMaintenanceStartUtil.getOngoingState) - read once per
 * project on each run.
 *
 * The events are read in id order across every project, so one event that
 * failed used to stop the run, and fail first again on every run after it:
 * no later event was started. Each is started on its own now - one that
 * fails is logged and counted (ScheduledMaintenanceStateChangeFailures), and
 * tried again on the next run.
 */
RunCron(
  "ScheduledMaintenance:ChangeStateToOngoing",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    const waitingQueries: Array<Query<ScheduledMaintenance>> =
      await ScheduledMaintenanceStateService.getWaitingToStartEventQueriesOfEveryProject();

    const now: Date = OneUptimeDate.getCurrentDate();

    const eventIdsRead: Set<string> = new Set<string>();
    const ongoingStateByProjectId: Map<
      string,
      ScheduledMaintenanceState | null
    > = new Map<string, ScheduledMaintenanceState | null>();

    for (const waitingQuery of waitingQueries) {
      if (deadline.hasPassed()) {
        break;
      }

      let afterId: string | null = null;

      while (!deadline.hasPassed()) {
        const dueEvents: Array<ScheduledMaintenance> =
          await ScheduledMaintenanceService.findAllBy({
            query: {
              ...waitingQuery,
              startsAt: QueryHelper.lessThan(now),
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
              shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
                true,
            },
            sort: {
              _id: SortOrder.Ascending,
            },
            limit: BATCH_SIZE,
            skip: 0,
          });

        if (dueEvents.length === 0) {
          break;
        }

        for (const event of dueEvents) {
          if (deadline.hasPassed()) {
            break;
          }

          const eventId: string = event.id?.toString() || "";

          if (!eventId || eventIdsRead.has(eventId)) {
            continue;
          }

          eventIdsRead.add(eventId);

          /*
           * Each event is started on its own: one that fails - its
           * project's states could not be read, its move threw - is logged
           * and counted, and tried again on the next run, while the events
           * after it, of every project, are still started.
           */
          try {
            const projectKey: string = event.projectId?.toString() || "";

            if (!ongoingStateByProjectId.has(projectKey)) {
              ongoingStateByProjectId.set(
                projectKey,
                ScheduledMaintenanceStartUtil.getOngoingState({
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
              ongoingStateByProjectId.get(projectKey) || null;

            if (!scheduledMaintenanceState || !scheduledMaintenanceState.id) {
              continue;
            }

            await ScheduledMaintenanceService.changeScheduledMaintenanceState({
              projectId: event.projectId!,
              scheduledMaintenanceId: event.id!,
              scheduledMaintenanceStateId: scheduledMaintenanceState.id,
              shouldNotifyStatusPageSubscribers: Boolean(
                event.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing,
              ),
              isSubscribersNotified: false,
              notifyOwners: true,
              props: {
                isRoot: true,
              },
            });
          } catch (error) {
            ScheduledMaintenanceStateChangeFailures.report({
              change: ScheduledMaintenanceStateChange.Ongoing,
              eventId: eventId,
              projectId: event.projectId,
              error: error,
            });
          }
        }

        const lastId: string | undefined =
          dueEvents[dueEvents.length - 1]?.id?.toString() ||
          dueEvents[dueEvents.length - 1]?._id?.toString();

        if (dueEvents.length < BATCH_SIZE || !lastId) {
          break;
        }

        afterId = lastId;
      }
    }
  },
);
