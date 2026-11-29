import ObjectID from "Common/Types/ObjectID";
import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import WorkspaceSummaryScheduleUtil from "Common/Utils/Workspace/WorkspaceSummarySchedule";
import { WorkspaceSummaryNotSendableException } from "Common/Utils/Workspace/WorkspaceSummarySetup";
import WorkspaceNotificationSummaryService from "Common/Server/Services/WorkspaceNotificationSummaryService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import WorkspaceNotificationSummary from "Common/Models/DatabaseModels/WorkspaceNotificationSummary";

const BATCH_SIZE: number = 500;

RunCron(
  "WorkspaceNotificationSummary:SendSummary",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    let afterId: string | null = null;

    while (!deadline.hasPassed()) {
      const summariesToSend: Array<WorkspaceNotificationSummary> =
        await WorkspaceNotificationSummaryService.findAllBy({
          query: {
            isEnabled: true,
            nextSendAt: QueryHelper.lessThan(OneUptimeDate.getCurrentDate()),
            ...(afterId
              ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
              : {}),
          },
          props: {
            isRoot: true,
          },
          select: {
            _id: true,
            nextSendAt: true,
            recurringInterval: true,
            sendFirstReportAt: true,
            timezone: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: BATCH_SIZE,
          skip: 0,
        });

      if (summariesToSend.length === 0) {
        break;
      }

      for (const summary of summariesToSend) {
        if (deadline.hasPassed()) {
          break;
        }

        try {
          /*
           * The schedule's first occurrence after now, counted from the first
           * summary on the clock of the summary's time zone
           * (WorkspaceSummaryScheduleUtil) - one interval on, normally, at
           * the same time of day there all year.
           */
          const nextSendAt: Date =
            WorkspaceSummaryScheduleUtil.getNextSendAfterDue({
              dueAt: summary.nextSendAt!,
              recurringInterval: summary.recurringInterval!,
              sendFirstReportAt: summary.sendFirstReportAt,
              timezone: summary.timezone,
              now: OneUptimeDate.getCurrentDate(),
            });

          // Update nextSendAt first to prevent double-sends
          await WorkspaceNotificationSummaryService.updateOneById({
            id: summary.id!,
            data: {
              nextSendAt: nextSendAt,
            },
            props: {
              isRoot: true,
            },
          });

          await WorkspaceNotificationSummaryService.sendSummary({
            summaryId: summary.id!,
          });

          logger.debug(
            `WorkspaceNotificationSummary:SendSummary: Sent summary ${summary.id?.toString()}`,
          );
        } catch (err) {
          if (err instanceof WorkspaceSummaryNotSendableException) {
            const reason: string = err.message.replace(/\.$/, "");

            logger.warn(
              `WorkspaceNotificationSummary:SendSummary: Did not send summary ${summary.id?.toString()}, as it cannot be sent as it is set up (${reason}). It is tried again at its next scheduled send.`,
            );

            continue;
          }

          logger.error(
            `WorkspaceNotificationSummary:SendSummary: Error sending summary ${summary.id?.toString()}`,
          );
          logger.error(err);

          // Roll back nextSendAt so it will be retried on the next cron run
          try {
            await WorkspaceNotificationSummaryService.updateOneById({
              id: summary.id!,
              data: {
                nextSendAt: summary.nextSendAt!,
              },
              props: {
                isRoot: true,
              },
            });

            logger.debug(
              `WorkspaceNotificationSummary:SendSummary: Rolled back nextSendAt for summary ${summary.id?.toString()} — will retry on next cron run`,
            );
          } catch (rollbackErr) {
            logger.error(
              `WorkspaceNotificationSummary:SendSummary: Failed to roll back nextSendAt for summary ${summary.id?.toString()}`,
            );
            logger.error(rollbackErr);
          }
        }
      }

      const lastId: string | undefined =
        summariesToSend[summariesToSend.length - 1]?.id?.toString() ||
        summariesToSend[summariesToSend.length - 1]?._id?.toString();

      if (summariesToSend.length < BATCH_SIZE || !lastId) {
        break;
      }

      afterId = lastId;
    }
  },
);
