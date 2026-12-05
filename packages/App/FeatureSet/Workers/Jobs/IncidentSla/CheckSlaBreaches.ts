import RunCron from "../../Utils/Cron";
import { forEachKeysetPage } from "../../Utils/BatchedWork";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import IncidentSlaService from "Common/Server/Services/IncidentSlaService";
import IncidentSla from "Common/Models/DatabaseModels/IncidentSla";
import IncidentSlaStatus from "Common/Types/Incident/IncidentSlaStatus";
import OneUptimeDate from "Common/Types/Date";
import logger from "Common/Server/Utils/Logger";
import IncidentService from "Common/Server/Services/IncidentService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import SharedReads from "Common/Server/Utils/SharedReads";
import ProjectService from "Common/Server/Services/ProjectService";
import User from "Common/Models/DatabaseModels/User";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSlaBreachNotice, {
  IncidentSlaBreachFacts,
  IncidentSlaBreachMessages,
  IncidentSlaBreachType,
} from "Common/Server/Utils/Incident/IncidentSlaBreachNotice";
import IncidentSlaDue, {
  IncidentSlaBreachCheck,
} from "Common/Server/Utils/Incident/IncidentSlaDue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";

/**
 * This job checks SLAs for breach conditions and updates their status:
 * - OnTrack -> AtRisk: when elapsed time >= (deadline * atRiskThresholdInPercentage/100)
 * - OnTrack/AtRisk -> Breached: when current time > deadline
 * Runs every minute.
 *
 * It reads only the open SLAs with something due, and every one of them: a
 * page of their ids at a time, in _id order, each page after the last id of
 * the one before (IncidentSlaService.findIdsDueForBreachCheck, #12331). It
 * used to read up to 10,000 open SLAs, newest first, every minute, so past
 * that many the oldest were never checked. Each SLA is then decided as it
 * always was (IncidentSlaDue.getBreachCheck).
 */

const CHECK_SLA_BREACHES_JOB_NAME: string = "IncidentSla:CheckSlaBreaches";

// How many due SLAs a page reads.
const CHECK_SLA_BREACHES_PAGE_SIZE: number = 500;

RunCron(
  CHECK_SLA_BREACHES_JOB_NAME,
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    const now: Date = OneUptimeDate.getCurrentDate();

    await forEachKeysetPage<ObjectID>({
      jobName: CHECK_SLA_BREACHES_JOB_NAME,
      pageSize: CHECK_SLA_BREACHES_PAGE_SIZE,
      deadline: deadline,
      readPage: (afterId: ObjectID | null): Promise<Array<ObjectID>> => {
        return IncidentSlaService.findIdsDueForBreachCheck({
          now: now,
          afterId: afterId,
          limit: CHECK_SLA_BREACHES_PAGE_SIZE,
        });
      },
      getId: (id: ObjectID): ObjectID => {
        return id;
      },
      onPage: async (ids: Array<ObjectID>): Promise<void> => {
        // The SLAs of the page still open and On Track or At Risk.
        const slasToCheck: Array<IncidentSla> =
          await IncidentSlaService.getSlasNeedingBreachCheck({ ids: ids });

        for (const sla of slasToCheck) {
          // Once the run's time is up, the rest are left to the next run: they are due still.
          if (deadline.hasPassed()) {
            return;
          }

          await checkSla({ sla: sla, now: now });
        }
      },
    });
  },
);

// Moves an SLA on, and tells of a breach. Never throws.
async function checkSla(data: { sla: IncidentSla; now: Date }): Promise<void> {
  const { sla, now } = data;

  if (!sla.id || !sla.slaStartedAt) {
    return;
  }

  try {
    const check: IncidentSlaBreachCheck | null = IncidentSlaDue.getBreachCheck({
      sla: sla,
      now: now,
    });

    // Update status if changed
    if (!check) {
      return;
    }

    const newStatus: IncidentSlaStatus = check.newStatus;
    const breachType: IncidentSlaBreachType | null = check.breachType;

    const updateData: {
      status: IncidentSlaStatus;
      breachNotificationSentAt?: Date;
    } = {
      status: newStatus,
    };

    // If breached, mark notification as being sent now
    if (
      (newStatus === IncidentSlaStatus.ResponseBreached ||
        newStatus === IncidentSlaStatus.ResolutionBreached) &&
      !sla.breachNotificationSentAt
    ) {
      updateData.breachNotificationSentAt = now;
    }

    await IncidentSlaService.updateOneById({
      id: sla.id,
      data: updateData,
      props: {
        isRoot: true,
      },
    });

    logger.info(
      `SLA ${sla.id} status changed from ${sla.status} to ${newStatus}`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );

    // Send breach notification if breached
    if (
      breachType &&
      (newStatus === IncidentSlaStatus.ResponseBreached ||
        newStatus === IncidentSlaStatus.ResolutionBreached)
    ) {
      await sendBreachNotification({
        sla,
        breachType,
      });
    }
  } catch (error) {
    logger.error(`Error checking SLA breach for ${sla.id}: ${error}`, {
      projectId: sla.projectId?.toString(),
      incidentId: sla.incidentId?.toString(),
    });
  }
}

/*
 * Tells the incident's owners - the project's owners when it has none -
 * that its SLA was breached, on every channel each of them has on for
 * "Incident SLA breached" (IncidentSlaBreachNotice words it). Never throws:
 * a breach is recorded whether or not anyone could be told.
 */
async function sendBreachNotification(data: {
  sla: IncidentSla;
  breachType: IncidentSlaBreachType;
}): Promise<void> {
  const { sla, breachType } = data;

  if (!sla.incidentId || !sla.projectId) {
    return;
  }

  try {
    const incident: Incident | null = await IncidentService.findOneById({
      id: sla.incidentId,
      select: {
        _id: true,
        title: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        projectId: true,
        declaredAt: true,
        createdAt: true,
        project: {
          name: true,
        },
        currentIncidentState: {
          name: true,
          color: true,
        },
        incidentSeverity: {
          name: true,
          color: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident) {
      return;
    }

    let owners: Array<User> = await IncidentService.findOwners(sla.incidentId);
    const hasOwners: boolean = owners.length > 0;

    if (!hasOwners) {
      // The project's owners, for an incident with none.
      owners = await ProjectService.getOwners(sla.projectId);
    }

    if (owners.length === 0) {
      return;
    }

    const incidentViewLink: string = (
      await IncidentService.getIncidentLinkInDashboard(
        incident.projectId!,
        incident.id!,
      )
    ).toString();

    const facts: IncidentSlaBreachFacts = {
      breachType: breachType,
      deadline:
        breachType === "response"
          ? sla.responseDeadline
          : sla.resolutionDeadline,
      slaRuleName: sla.incidentSlaRule?.name,
      incidentTitle: incident.title || "",
      incidentNumber: incident.incidentNumber,
      incidentNumberWithPrefix: incident.incidentNumberWithPrefix,
      projectName: incident.project?.name || "",
      currentStateName: incident.currentIncidentState?.name,
      currentStateColor: incident.currentIncidentState?.color,
      severityName: incident.incidentSeverity?.name,
      severityColor: incident.incidentSeverity?.color,
      openedAt: incident.declaredAt || incident.createdAt,
      incidentViewLink: incidentViewLink,
      now: OneUptimeDate.getCurrentDate(),
    };
    const projectId: ObjectID = sla.projectId;

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: owners.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(async (): Promise<void> => {
      for (const user of owners) {
        if (!user.id) {
          continue;
        }

        const messages: IncidentSlaBreachMessages =
          IncidentSlaBreachNotice.getMessages({
            facts: facts,
            recipient: {
              timezone: user.timezone,
              clockFormat: user.clockFormat,
              isOwner: hasOwners,
            },
          });

        /*
         * Nothing is sent for an event a person has no setting for. Somebody
         * who joined before SLA breaches had a setting of their own gets one
         * now, on the channels they had on for "Incident created", which
         * breaches were sent through before.
         */
        try {
          await UserNotificationSettingService.addIncidentSlaBreachedNotificationSettings(
            user.id,
            projectId,
          );
        } catch (err) {
          logger.debug(
            `Could not make sure of a user's SLA breach notification setting: ${err}`,
            {
              projectId: sla.projectId?.toString(),
              incidentId: sla.incidentId?.toString(),
            },
          );
        }

        await UserNotificationSettingService.sendUserNotification({
          userId: user.id,
          projectId: projectId,
          emailEnvelope: messages.emailEnvelope,
          smsMessage: messages.smsMessage,
          callRequestMessage: messages.callRequestMessage,
          pushNotificationMessage: messages.pushNotificationMessage,
          whatsAppMessage: messages.whatsAppMessage,
          incidentId: sla.incidentId,
          /*
           * Never coalesced into a rollup: the event is one of
           * NEVER_ROLLED_UP_EVENT_TYPES - an SLA breach is a deadline that has
           * already passed.
           */
          eventType: messages.eventType,
        });
      }
    });

    logger.info(
      `Sent SLA ${breachType} breach notification for incident ${sla.incidentId}`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );
  } catch (error) {
    logger.error(
      `Error sending SLA breach notification for incident ${sla.incidentId}: ${error}`,
      {
        projectId: sla.projectId?.toString(),
        incidentId: sla.incidentId?.toString(),
      },
    );
  }
}
