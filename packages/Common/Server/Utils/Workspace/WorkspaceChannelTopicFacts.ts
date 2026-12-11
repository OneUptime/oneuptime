import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeRoleMember from "../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import IncidentMember from "../../../Models/DatabaseModels/IncidentMember";
import IncidentRole from "../../../Models/DatabaseModels/IncidentRole";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../Types/ObjectID";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import { WorkspaceChannelTopicFacts as TopicFacts } from "../../../Utils/Workspace/WorkspaceChannelTopicText";
import AlertEpisodeService from "../../Services/AlertEpisodeService";
import AlertService from "../../Services/AlertService";
import IncidentEpisodeRoleMemberService from "../../Services/IncidentEpisodeRoleMemberService";
import IncidentEpisodeService from "../../Services/IncidentEpisodeService";
import IncidentMemberService from "../../Services/IncidentMemberService";
import IncidentRoleService from "../../Services/IncidentRoleService";
import IncidentService from "../../Services/IncidentService";
import ScheduledMaintenanceService from "../../Services/ScheduledMaintenanceService";
import FeedPersonName from "../Feed/FeedPersonName";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceRecordChannels, {
  WorkspaceRecordChannelState,
} from "./WorkspaceRecordChannels";
import { WorkspaceRecord } from "./WorkspaceRecordPeople";

// A record whose own channels keep a topic: its kind and its id.
export interface WorkspaceChannelTopicRecord {
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  recordId: ObjectID;
}

// What a record's channel topics are read from, as the record is now.
export interface WorkspaceChannelTopicRecordFacts {
  projectId: ObjectID;
  eventType: NotificationRuleEventType;
  // The channels OneUptime created for it: empty when it has none.
  channels: Array<NotificationRuleWorkspaceChannel>;
  /*
   * Whether it is still going on: not resolved, not completed. A channel
   * its rule archives when it is over is not told it is over: it is
   * archived instead.
   */
  isOngoing: boolean;
  // What the topic says.
  facts: TopicFacts;
}

// The severity and state a record is in, by name.
interface SeverityAndState {
  severityName?: string | undefined;
  stateName?: string | undefined;
}

/*
 * WHAT A RECORD'S CHANNEL TOPIC SAYS, READ FROM THE RECORD (#13788).
 *
 * The record's own channels and whether it is still going on, as the rules
 * that open channels read them (WorkspaceRecordChannels), then what its
 * topic says (WorkspaceChannelTopicText): its severity, state and title,
 * and for an incident or an incident episode who holds the project's
 * primary incident role - its Incident Commander, by the role's own name -
 * named as every channel line names a person (FeedPersonName), never by an
 * email address. A record with no channel of its own is read no further.
 */
export default class WorkspaceChannelTopicFacts {
  // The record, as the record-wide readers take one.
  public static toWorkspaceRecord(
    record: WorkspaceChannelTopicRecord,
  ): WorkspaceRecord {
    switch (record.recordType) {
      case WorkspaceLiveMessageAnnouncementRecordType.Incident:
        return { incidentId: record.recordId };
      case WorkspaceLiveMessageAnnouncementRecordType.Alert:
        return { alertId: record.recordId };
      case WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode:
        return { incidentEpisodeId: record.recordId };
      case WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode:
        return { alertEpisodeId: record.recordId };
      case WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance:
        return { scheduledMaintenanceId: record.recordId };
    }
  }

  /*
   * The record a rule's channels are for, when it is one whose channels
   * keep a topic. Null for a monitor, an on-call policy and the rest.
   */
  public static fromWorkspaceRecord(
    record: WorkspaceRecord,
  ): WorkspaceChannelTopicRecord | null {
    if (record.incidentId) {
      return {
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: record.incidentId,
      };
    }

    if (record.alertId) {
      return {
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
        recordId: record.alertId,
      };
    }

    if (record.incidentEpisodeId) {
      return {
        recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        recordId: record.incidentEpisodeId,
      };
    }

    if (record.alertEpisodeId) {
      return {
        recordType: WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        recordId: record.alertEpisodeId,
      };
    }

    if (record.scheduledMaintenanceId) {
      return {
        recordType:
          WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
        recordId: record.scheduledMaintenanceId,
      };
    }

    return null;
  }

  /*
   * The record's channels and what their topic says. Null when the record
   * is not found.
   */
  @CaptureSpan()
  public static async read(
    record: WorkspaceChannelTopicRecord,
  ): Promise<WorkspaceChannelTopicRecordFacts | null> {
    const state: WorkspaceRecordChannelState | null =
      await WorkspaceRecordChannels.read(
        WorkspaceChannelTopicFacts.toWorkspaceRecord(record),
      );

    if (!state) {
      return null;
    }

    const channels: Array<NotificationRuleWorkspaceChannel> = (
      state.channels || []
    ).filter((channel: NotificationRuleWorkspaceChannel): boolean => {
      return Boolean(channel?.id && channel.workspaceType);
    });

    if (channels.length === 0) {
      return {
        projectId: state.projectId,
        eventType: state.eventType,
        channels: [],
        isOngoing: state.isOngoing,
        facts: { title: state.title },
      };
    }

    const severityAndState: SeverityAndState =
      await WorkspaceChannelTopicFacts.readSeverityAndState(record);

    const lead: { roleName: string; name: string } | null =
      await WorkspaceChannelTopicFacts.readLead({
        record: record,
        projectId: state.projectId,
      });

    return {
      projectId: state.projectId,
      eventType: state.eventType,
      channels: channels,
      isOngoing: state.isOngoing,
      facts: {
        severityName: severityAndState.severityName,
        stateName: severityAndState.stateName,
        ...(lead ? { leadRoleName: lead.roleName, leadName: lead.name } : {}),
        title: state.title,
      },
    };
  }

  private static async readSeverityAndState(
    record: WorkspaceChannelTopicRecord,
  ): Promise<SeverityAndState> {
    switch (record.recordType) {
      case WorkspaceLiveMessageAnnouncementRecordType.Incident: {
        const incident: Incident | null = await IncidentService.findOneById({
          id: record.recordId,
          select: {
            incidentSeverity: { name: true },
            currentIncidentState: { name: true },
          },
          props: { isRoot: true },
        });

        return {
          severityName: incident?.incidentSeverity?.name,
          stateName: incident?.currentIncidentState?.name,
        };
      }
      case WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode: {
        const episode: IncidentEpisode | null =
          await IncidentEpisodeService.findOneById({
            id: record.recordId,
            select: {
              incidentSeverity: { name: true },
              currentIncidentState: { name: true },
            },
            props: { isRoot: true },
          });

        return {
          severityName: episode?.incidentSeverity?.name,
          stateName: episode?.currentIncidentState?.name,
        };
      }
      case WorkspaceLiveMessageAnnouncementRecordType.Alert: {
        const alert: Alert | null = await AlertService.findOneById({
          id: record.recordId,
          select: {
            alertSeverity: { name: true },
            currentAlertState: { name: true },
          },
          props: { isRoot: true },
        });

        return {
          severityName: alert?.alertSeverity?.name,
          stateName: alert?.currentAlertState?.name,
        };
      }
      case WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode: {
        const episode: AlertEpisode | null =
          await AlertEpisodeService.findOneById({
            id: record.recordId,
            select: {
              alertSeverity: { name: true },
              currentAlertState: { name: true },
            },
            props: { isRoot: true },
          });

        return {
          severityName: episode?.alertSeverity?.name,
          stateName: episode?.currentAlertState?.name,
        };
      }
      case WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance: {
        const event: ScheduledMaintenance | null =
          await ScheduledMaintenanceService.findOneById({
            id: record.recordId,
            select: {
              currentScheduledMaintenanceState: { name: true },
            },
            props: { isRoot: true },
          });

        return {
          stateName: event?.currentScheduledMaintenanceState?.name,
        };
      }
    }
  }

  /*
   * Who leads an incident or an incident episode: whoever holds the
   * project's primary incident role on it (a primary role has one holder;
   * of rows from before that was held to, the first given it), with the
   * role's name. Null for any other record, a project without a primary
   * role, a record nobody holds it on, and a holder OneUptime has no name
   * for.
   */
  private static async readLead(data: {
    record: WorkspaceChannelTopicRecord;
    projectId: ObjectID;
  }): Promise<{ roleName: string; name: string } | null> {
    const isIncident: boolean =
      data.record.recordType ===
      WorkspaceLiveMessageAnnouncementRecordType.Incident;
    const isIncidentEpisode: boolean =
      data.record.recordType ===
      WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode;

    if (!isIncident && !isIncidentEpisode) {
      return null;
    }

    const role: IncidentRole | null = await IncidentRoleService.findOneBy({
      query: {
        projectId: data.projectId,
        isPrimaryRole: true,
      },
      select: {
        _id: true,
        name: true,
      },
      props: { isRoot: true },
    });

    if (!role?.id || !role.name?.trim()) {
      return null;
    }

    let userId: ObjectID | undefined = undefined;

    if (isIncident) {
      const member: IncidentMember | null = await IncidentMemberService.findOneBy(
        {
          query: {
            incidentId: data.record.recordId,
            incidentRoleId: role.id,
          },
          select: { userId: true },
          sort: { createdAt: SortOrder.Ascending },
          props: { isRoot: true },
        },
      );

      userId = member?.userId;
    } else {
      const member: IncidentEpisodeRoleMember | null =
        await IncidentEpisodeRoleMemberService.findOneBy({
          query: {
            incidentEpisodeId: data.record.recordId,
            incidentRoleId: role.id,
          },
          select: { userId: true },
          sort: { createdAt: SortOrder.Ascending },
          props: { isRoot: true },
        });

      userId = member?.userId;
    }

    if (!userId) {
      return null;
    }

    const name: string = await FeedPersonName.getText({
      userId: userId,
      projectId: data.projectId,
    });

    if (!name.trim()) {
      return null;
    }

    return { roleName: role.name, name: name };
  }
}
