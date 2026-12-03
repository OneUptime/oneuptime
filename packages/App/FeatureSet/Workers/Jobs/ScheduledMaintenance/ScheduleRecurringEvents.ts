import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import ScheduledMaintenanceTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplate";
import ScheduledMaintenanceTemplateService from "Common/Server/Services/ScheduledMaintenanceTemplateService";
import ScheduledMaintenanceTemplateOwnerUserService from "Common/Server/Services/ScheduledMaintenanceTemplateOwnerUserService";
import ScheduledMaintenanceOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import ScheduledMaintenanceTemplateOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerUser";
import ScheduledMaintenanceOwnerTeamService from "Common/Server/Services/ScheduledMaintenanceOwnerTeamService";
import ScheduledMaintenanceTemplateOwnerTeamService from "Common/Server/Services/ScheduledMaintenanceTemplateOwnerTeamService";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceOwnerUserService from "Common/Server/Services/ScheduledMaintenanceOwnerUserService";
import ScheduledMaintenanceOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import logger from "Common/Server/Utils/Logger";
import CreatedNotificationHold, {
  OwnersAddedBy,
} from "Common/Server/Utils/Notification/CreatedNotificationHold";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import OwnerRuleAssignment from "Common/Server/Utils/Rules/OwnerRuleAssignment";
import MaintenanceTemplateSchedule, {
  MaintenanceTemplateDueEvent,
  MaintenanceTemplateEventTimes,
} from "Common/Types/ScheduledMaintenance/MaintenanceTemplateSchedule";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "Common/Server/Services/DatabaseService";
import CephClusterService from "Common/Server/Services/CephClusterService";
import CloudResourceService from "Common/Server/Services/CloudResourceService";
import DatabaseServerService from "Common/Server/Services/DatabaseServerService";
import DockerHostService from "Common/Server/Services/DockerHostService";
import DockerSwarmClusterService from "Common/Server/Services/DockerSwarmClusterService";
import HostService from "Common/Server/Services/HostService";
import IoTFleetService from "Common/Server/Services/IoTFleetService";
import KubernetesClusterService from "Common/Server/Services/KubernetesClusterService";
import LabelService from "Common/Server/Services/LabelService";
import MonitorService from "Common/Server/Services/MonitorService";
import NetworkSiteService from "Common/Server/Services/NetworkSiteService";
import OpenStackCloudService from "Common/Server/Services/OpenStackCloudService";
import PodmanHostService from "Common/Server/Services/PodmanHostService";
import ProxmoxClusterService from "Common/Server/Services/ProxmoxClusterService";
import ServiceService from "Common/Server/Services/ServiceService";
import StatusPageService from "Common/Server/Services/StatusPageService";
import StorageArrayService from "Common/Server/Services/StorageArrayService";
import VMwareVCenterService from "Common/Server/Services/VMwareVCenterService";
import XcpNgPoolService from "Common/Server/Services/XcpNgPoolService";
import ProjectScopedReferenceValidator from "Common/Server/Utils/Database/ProjectScopedReferenceValidator";
import ObjectID from "Common/Types/ObjectID";

/*
 * ScheduledMaintenanceService refuses a monitor, label, status page or
 * affected resource (host, cluster, service...) that belongs to another
 * project or no longer exists. Templates did not always have those lists
 * checked, so an older one can still hold such an id, and this job creates
 * every recurrence from them. Refusing here would skip the event on every run
 * (scheduleNextEventAt has already moved on by then), so keep what the
 * template's project can use and log the rest.
 */
async function getRecordsUsableInProject<
  TModel extends DatabaseBaseModel,
>(data: {
  template: ScheduledMaintenanceTemplate;
  records: Array<TModel> | undefined;
  modelName: string;
  service: DatabaseService<DatabaseBaseModel>;
}): Promise<Array<TModel> | undefined> {
  if (!data.records || data.records.length === 0) {
    return data.records;
  }

  const result: {
    usableIds: Array<ObjectID | string>;
    droppedIds: Array<ObjectID | string>;
  } = await ProjectScopedReferenceValidator.filterUsableInProject({
    projectId: data.template.projectId,
    ids: data.records
      .map((record: TModel) => {
        return record._id || "";
      })
      .filter((id: string) => {
        return Boolean(id);
      }),
    service: data.service,
  });

  if (result.droppedIds.length > 0) {
    logger.error(
      `ScheduledMaintenance:ScheduleRecurringEvents: Template ${data.template.id?.toString()} references ${data.modelName} ${result.droppedIds
        .map((id: ObjectID | string) => {
          return id.toString();
        })
        .join(
          ", ",
        )}, which does not exist in project ${data.template.projectId?.toString()}. Creating the event without it.`,
    );
  }

  const usableIds: Set<string> = new Set(
    result.usableIds.map((id: ObjectID | string) => {
      return id.toString().toLowerCase();
    }),
  );

  return data.records.filter((record: TModel) => {
    return usableIds.has((record._id || "").toLowerCase());
  });
}

export const SCHEDULE_RECURRING_EVENTS_JOB_NAME: string =
  "ScheduledMaintenance:ScheduleRecurringEvents";

/*
 * A run's time limit: with the 30 s it has past it to finish the template in
 * flight (JOB_DEADLINE_GRACE_MS), inside the minute to the next run. No
 * template is started once it has passed, and the templates still due are
 * the next run's, the longest due first. It was the 5-minute default, which
 * only marked a longer run failed while it went on, beside the next runs
 * (#12154).
 */
export const SCHEDULE_RECURRING_EVENTS_TIME_LIMIT_MS: number = 25 * 1000;

/*
 * The templates a run reads, the longest due first: more than a run can
 * make events from in its time limit, each read with every resource it
 * names. Those not read are still due, and are read by the next runs.
 */
export const RECURRING_TEMPLATES_PER_RUN: number = 200;

RunCron(
  SCHEDULE_RECURRING_EVENTS_JOB_NAME,
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    timeoutInMS: SCHEDULE_RECURRING_EVENTS_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    logger.debug("ScheduledMaintenance:ScheduleRecurringEvents  Running");

    // The templates whose next event is due, of all the projects.
    const recurringTemplates: Array<ScheduledMaintenanceTemplate> =
      await ScheduledMaintenanceTemplateService.findAllBy({
        query: {
          isRecurringEvent: true,
          scheduleNextEventAt: QueryHelper.lessThanEqualTo(
            OneUptimeDate.getCurrentDate(),
          ),
        },
        sort: {
          scheduleNextEventAt: SortOrder.Ascending,
        },
        limit: RECURRING_TEMPLATES_PER_RUN,
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          projectId: true,
          changeMonitorStatusToId: true,
          shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
          shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
          shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing: true,
          monitors: true,
          /*
           * The rest of the affected resources. Without these the
           * recurrence silently drops every host / cluster / service the
           * user attached to the template, so only the first event was
           * ever scoped correctly.
           */
          hosts: true,
          kubernetesClusters: true,
          dockerHosts: true,
          podmanHosts: true,
          proxmoxClusters: true,
          openStackClouds: true,
          vmwareVCenters: true,
          xcpNgPools: true,
          cephClusters: true,
          storageArrays: true,
          dockerSwarmClusters: true,
          iotFleets: true,
          databaseServers: true,
          cloudResources: true,
          networkSites: true,
          services: true,
          statusPages: true,
          scheduleNextEventAt: true,
          firstEventStartsAt: true,
          firstEventEndsAt: true,
          firstEventScheduledAt: true,
          title: true,
          description: true,
          labels: true,
          isRecurringEvent: true,
          recurringInterval: true,
          // The clock the schedule is read on (MaintenanceTemplateSchedule).
          timezone: true,
          sendSubscriberNotificationsOnBeforeTheEvent: true,
        },
      });

    let started: number = 0;

    for (const recurringTemplate of recurringTemplates) {
      /*
       * No template once the run's deadline has passed: the event of the one
       * in flight is finished, and those still due are the next run's.
       */
      if (deadline.hasPassed()) {
        logger.warn(
          `${SCHEDULE_RECURRING_EVENTS_JOB_NAME}: started ${started} of ${recurringTemplates.length} due template(s) before its deadline passed; its next run carries on with the rest.`,
        );
        break;
      }

      started++;

      try {
        logger.debug(
          `ScheduledMaintenance:ScheduleRecurringEvents: Updating event: ${recurringTemplate.id}`,
        );

        /*
         * The event whose time has come, and when the template creates its
         * next one: every event is the template's first one moved on whole
         * intervals of the template's own clock - its creation, its start
         * and its end alike - so a 02:00 window stays at 02:00 there when
         * the clocks change, and a monthly one on the 1st stays on the 1st.
         * Until #10037 the next time was the last one plus fixed
         * milliseconds, and each event started and ended fixed minutes
         * after it was created.
         */
        const dueEvent: MaintenanceTemplateDueEvent | undefined =
          MaintenanceTemplateSchedule.getDueEvent({
            columns: recurringTemplate,
            dueAt: recurringTemplate.scheduleNextEventAt!,
            now: OneUptimeDate.getCurrentDate(),
          });

        if (!dueEvent) {
          logger.error(
            `ScheduledMaintenance:ScheduleRecurringEvents: Template ${recurringTemplate.id?.toString()} recurs without a complete schedule (its first event's times and a recurring interval). No event is created from it.`,
          );
          continue;
        }

        // update the next scheduled time for this event.
        const nextScheduledTime: Date = dueEvent.nextEventAt;

        await ScheduledMaintenanceTemplateService.updateOneById({
          id: recurringTemplate.id!,
          data: {
            scheduleNextEventAt: nextScheduledTime,
          },
          props: {
            isRoot: true,
          },
        });

        /*
         * A time a template saved before it had a time zone still held,
         * whose own event on the calendar is still to come: that event is
         * created at its time instead.
         */
        if (!dueEvent.event) {
          continue;
        }

        const eventTimes: MaintenanceTemplateEventTimes = dueEvent.event;

        // get owner users for this template.
        const ownerUsers: Array<ScheduledMaintenanceTemplateOwnerUser> =
          await ScheduledMaintenanceTemplateOwnerUserService.findAllBy({
            query: {
              scheduledMaintenanceTemplateId: recurringTemplate.id!,
            },
            props: {
              isRoot: true,
            },
            select: {
              userId: true,
            },
          });

        // owner teams.
        const ownerTeams: Array<ScheduledMaintenanceOwnerTeam> =
          await ScheduledMaintenanceTemplateOwnerTeamService.findAllBy({
            query: {
              scheduledMaintenanceTemplateId: recurringTemplate.id!,
            },
            props: {
              isRoot: true,
            },
            select: {
              teamId: true,
            },
          });

        // now create a new scheduled maintenance event for this template.
        let scheduledMaintenanceEvent: ScheduledMaintenance =
          new ScheduledMaintenance();
        scheduledMaintenanceEvent.projectId = recurringTemplate.projectId!;
        scheduledMaintenanceEvent.changeMonitorStatusToId =
          recurringTemplate.changeMonitorStatusToId!;
        scheduledMaintenanceEvent.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded =
          recurringTemplate.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded!;
        scheduledMaintenanceEvent.shouldStatusPageSubscribersBeNotifiedOnEventCreated =
          recurringTemplate.shouldStatusPageSubscribersBeNotifiedOnEventCreated!;
        scheduledMaintenanceEvent.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing =
          recurringTemplate.shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing!;
        scheduledMaintenanceEvent.monitors = (await getRecordsUsableInProject({
          template: recurringTemplate,
          records: recurringTemplate.monitors,
          modelName: "monitor",
          service: MonitorService,
        }))!;
        scheduledMaintenanceEvent.hosts = (await getRecordsUsableInProject({
          template: recurringTemplate,
          records: recurringTemplate.hosts,
          modelName: "host",
          service: HostService,
        }))!;
        scheduledMaintenanceEvent.kubernetesClusters =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.kubernetesClusters,
            modelName: "Kubernetes cluster",
            service: KubernetesClusterService,
          }))!;
        scheduledMaintenanceEvent.dockerHosts =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.dockerHosts,
            modelName: "Docker host",
            service: DockerHostService,
          }))!;
        scheduledMaintenanceEvent.podmanHosts =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.podmanHosts,
            modelName: "Podman host",
            service: PodmanHostService,
          }))!;
        scheduledMaintenanceEvent.proxmoxClusters =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.proxmoxClusters,
            modelName: "Proxmox cluster",
            service: ProxmoxClusterService,
          }))!;
        scheduledMaintenanceEvent.openStackClouds =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.openStackClouds,
            modelName: "OpenStack cloud",
            service: OpenStackCloudService,
          }))!;
        scheduledMaintenanceEvent.vmwareVCenters =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.vmwareVCenters,
            modelName: "VMware vCenter",
            service: VMwareVCenterService,
          }))!;
        scheduledMaintenanceEvent.xcpNgPools = (await getRecordsUsableInProject(
          {
            template: recurringTemplate,
            records: recurringTemplate.xcpNgPools,
            modelName: "XCP-ng pool",
            service: XcpNgPoolService,
          },
        ))!;
        scheduledMaintenanceEvent.cephClusters =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.cephClusters,
            modelName: "Ceph cluster",
            service: CephClusterService,
          }))!;
        scheduledMaintenanceEvent.storageArrays =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.storageArrays,
            modelName: "storage array",
            service: StorageArrayService,
          }))!;
        scheduledMaintenanceEvent.dockerSwarmClusters =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.dockerSwarmClusters,
            modelName: "Docker Swarm cluster",
            service: DockerSwarmClusterService,
          }))!;
        scheduledMaintenanceEvent.iotFleets = (await getRecordsUsableInProject({
          template: recurringTemplate,
          records: recurringTemplate.iotFleets,
          modelName: "IoT fleet",
          service: IoTFleetService,
        }))!;
        scheduledMaintenanceEvent.databaseServers =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.databaseServers,
            modelName: "database",
            service: DatabaseServerService,
          }))!;
        scheduledMaintenanceEvent.cloudResources =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.cloudResources,
            modelName: "cloud resource",
            service: CloudResourceService,
          }))!;
        scheduledMaintenanceEvent.networkSites =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.networkSites,
            modelName: "network site",
            service: NetworkSiteService,
          }))!;
        scheduledMaintenanceEvent.services = (await getRecordsUsableInProject({
          template: recurringTemplate,
          records: recurringTemplate.services,
          modelName: "service",
          service: ServiceService,
        }))!;
        scheduledMaintenanceEvent.statusPages =
          (await getRecordsUsableInProject({
            template: recurringTemplate,
            records: recurringTemplate.statusPages,
            modelName: "status page",
            service: StatusPageService,
          }))!;
        scheduledMaintenanceEvent.title = recurringTemplate.title!;
        scheduledMaintenanceEvent.description = recurringTemplate.description!;
        scheduledMaintenanceEvent.labels = (await getRecordsUsableInProject({
          template: recurringTemplate,
          records: recurringTemplate.labels,
          modelName: "label",
          service: LabelService,
        }))!;
        scheduledMaintenanceEvent.sendSubscriberNotificationsOnBeforeTheEvent =
          recurringTemplate.sendSubscriberNotificationsOnBeforeTheEvent!;

        // set the scheduled time for this event.
        scheduledMaintenanceEvent.createdAt = eventTimes.scheduledAt;
        scheduledMaintenanceEvent.startsAt = eventTimes.startsAt;
        scheduledMaintenanceEvent.endsAt = eventTimes.endsAt;

        // now create this event.

        const createBy: CreateBy<ScheduledMaintenance> = {
          data: scheduledMaintenanceEvent,
          props: {
            isRoot: true,
          },
        };

        /*
         * The template's owners are added once the event exists, right
         * after its create returns: its notification rules wait a moment
         * for them before they are matched, so a rule that asks who owns a
         * maintenance event posts its "Scheduled Maintenance Created", and
         * their own lines follow it (WorkspaceRuleOwnersOnCreate). Told
         * once they are in - also when the create or an owner fails.
         */
        const isAddingOwnersAfter: boolean =
          ownerUsers.length > 0 || ownerTeams.length > 0;

        if (isAddingOwnersAfter) {
          CreatedNotificationHold.willAddOwners(createBy, OwnersAddedBy.Caller);
        }

        try {
          scheduledMaintenanceEvent =
            await ScheduledMaintenanceService.create(createBy);

          // now add owners and teams to this event.

          for (const ownerUser of ownerUsers) {
            const scheduledMaintenanceOwnerUser: ScheduledMaintenanceOwnerUser =
              new ScheduledMaintenanceOwnerUser();
            scheduledMaintenanceOwnerUser.scheduledMaintenanceId =
              scheduledMaintenanceEvent.id!;
            scheduledMaintenanceOwnerUser.projectId =
              scheduledMaintenanceEvent.projectId!;
            scheduledMaintenanceOwnerUser.userId = ownerUser.userId!;
            await OwnerRuleAssignment.createOwner({
              ownerService: ScheduledMaintenanceOwnerUserService,
              owner: scheduledMaintenanceOwnerUser,
              props: {
                isRoot: true,
              },
            });
          }

          // now do the same for owner teams.

          for (const ownerTeam of ownerTeams) {
            const scheduledMaintenanceOwnerTeam: ScheduledMaintenanceOwnerTeam =
              new ScheduledMaintenanceOwnerTeam();
            scheduledMaintenanceOwnerTeam.scheduledMaintenanceId =
              scheduledMaintenanceEvent.id!;
            scheduledMaintenanceOwnerTeam.projectId =
              scheduledMaintenanceEvent.projectId!;
            scheduledMaintenanceOwnerTeam.teamId = ownerTeam.teamId!;
            await OwnerRuleAssignment.createOwner({
              ownerService: ScheduledMaintenanceOwnerTeamService,
              owner: scheduledMaintenanceOwnerTeam,
              props: {
                isRoot: true,
              },
            });
          }
        } finally {
          if (isAddingOwnersAfter) {
            await CreatedNotificationHold.ownersAreIn(
              createBy,
              OwnersAddedBy.Caller,
            );
          }
        }

        logger.debug(
          `ScheduledMaintenance:ScheduleRecurringEvents: Created event: ${scheduledMaintenanceEvent.id}`,
        );
      } catch (e) {
        logger.error(
          `ScheduledMaintenance:ScheduleRecurringEvents: Error creating event for template: ${recurringTemplate.id}`,
        );
        logger.error(e);
      }
    }
  },
);
