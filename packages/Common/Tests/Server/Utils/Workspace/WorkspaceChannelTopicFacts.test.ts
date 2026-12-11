import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../../Models/DatabaseModels/AlertState";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeRoleMember from "../../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import IncidentMember from "../../../../Models/DatabaseModels/IncidentMember";
import IncidentRole from "../../../../Models/DatabaseModels/IncidentRole";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../../Models/DatabaseModels/IncidentState";
import ScheduledMaintenance from "../../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../../Models/DatabaseModels/ScheduledMaintenanceState";
import AlertService from "../../../../Server/Services/AlertService";
import IncidentEpisodeRoleMemberService from "../../../../Server/Services/IncidentEpisodeRoleMemberService";
import IncidentEpisodeService from "../../../../Server/Services/IncidentEpisodeService";
import IncidentMemberService from "../../../../Server/Services/IncidentMemberService";
import IncidentRoleService from "../../../../Server/Services/IncidentRoleService";
import IncidentService from "../../../../Server/Services/IncidentService";
import ScheduledMaintenanceService from "../../../../Server/Services/ScheduledMaintenanceService";
import FeedPersonName from "../../../../Server/Utils/Feed/FeedPersonName";
import WorkspaceChannelTopicFacts, {
  WorkspaceChannelTopicRecordFacts,
} from "../../../../Server/Utils/Workspace/WorkspaceChannelTopicFacts";
import WorkspaceRecordChannels, {
  WorkspaceRecordChannelState,
} from "../../../../Server/Utils/Workspace/WorkspaceRecordChannels";
import URL from "../../../../Types/API/URL";
import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleWorkspaceChannel from "../../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";

/*
 * WHAT A RECORD'S CHANNEL TOPIC SAYS, READ FROM THE RECORD (#13788).
 *
 * The record's channels, then its severity, state and title - and for an
 * incident or an incident episode, whoever holds the project's primary
 * incident role on it, by the role's own name and the person's name as
 * every channel line says it (FeedPersonName), never an email address.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-2222-4333-8444-555555555555",
);
const RECORD_ID: ObjectID = new ObjectID(
  "22222222-3333-4444-8555-666666666666",
);
const ROLE_ID: ObjectID = new ObjectID("33333333-4444-4555-8666-777777777777");
const USER_ID: ObjectID = new ObjectID("44444444-5555-4666-8777-888888888888");

const CHANNEL: NotificationRuleWorkspaceChannel = {
  id: "C1",
  name: "inc-42",
  workspaceType: WorkspaceType.Slack,
  notificationRuleId: "rule-1",
};

function state(
  data: Partial<WorkspaceRecordChannelState>,
): WorkspaceRecordChannelState {
  return {
    projectId: PROJECT_ID,
    eventType: NotificationRuleEventType.Incident,
    channels: [CHANNEL],
    isSetUp: true,
    isOngoing: true,
    isPrivate: false,
    channelNameParts: { afterPrefix: "INC-42" } as never,
    displayName: "Incident INC-42",
    title: "Payment API latency spike",
    link: URL.fromString("https://oneuptime.test/dashboard/incidents/42"),
    ...data,
  };
}

function primaryRole(name: string = "Incident Commander"): IncidentRole {
  const role: IncidentRole = new IncidentRole();
  role.id = ROLE_ID;
  role.name = name;
  return role;
}

let channelState: WorkspaceRecordChannelState | null;
let readChannels: SpyInstance<typeof WorkspaceRecordChannels.read>;
let findRole: SpyInstance<typeof IncidentRoleService.findOneBy>;
let findMember: SpyInstance<typeof IncidentMemberService.findOneBy>;
let findEpisodeMember: SpyInstance<
  typeof IncidentEpisodeRoleMemberService.findOneBy
>;
let getText: SpyInstance<typeof FeedPersonName.getText>;

beforeEach(() => {
  channelState = state({});
  readChannels = jest
    .spyOn(WorkspaceRecordChannels, "read")
    .mockImplementation(async () => {
      return channelState;
    });

  const incident: Incident = new Incident();
  incident.incidentSeverity = new IncidentSeverity();
  incident.incidentSeverity.name = "Critical Incident";
  incident.currentIncidentState = new IncidentState();
  incident.currentIncidentState.name = "Acknowledged";
  jest
    .spyOn(IncidentService, "findOneById")
    .mockResolvedValue(incident as never);

  findRole = jest
    .spyOn(IncidentRoleService, "findOneBy")
    .mockResolvedValue(primaryRole() as never);

  const member: IncidentMember = new IncidentMember();
  member.userId = USER_ID;
  findMember = jest
    .spyOn(IncidentMemberService, "findOneBy")
    .mockResolvedValue(member as never);

  const episodeMember: IncidentEpisodeRoleMember =
    new IncidentEpisodeRoleMember();
  episodeMember.userId = USER_ID;
  findEpisodeMember = jest
    .spyOn(IncidentEpisodeRoleMemberService, "findOneBy")
    .mockResolvedValue(episodeMember as never);

  getText = jest
    .spyOn(FeedPersonName, "getText")
    .mockResolvedValue("Jane Doe" as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what an incident's channel topic says", () => {
  test("its severity, state, Incident Commander and title", async () => {
    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: RECORD_ID,
      });

    expect(facts).toEqual({
      projectId: PROJECT_ID,
      eventType: NotificationRuleEventType.Incident,
      channels: [CHANNEL],
      isOngoing: true,
      facts: {
        severityName: "Critical Incident",
        stateName: "Acknowledged",
        leadRoleName: "Incident Commander",
        leadName: "Jane Doe",
        title: "Payment API latency spike",
      },
    });

    expect(readChannels.mock.calls[0]![0]).toEqual({ incidentId: RECORD_ID });
  });

  test("names the commander as channel lines do, in the project", async () => {
    await WorkspaceChannelTopicFacts.read({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: RECORD_ID,
    });

    expect(getText).toHaveBeenCalledWith({
      userId: USER_ID,
      projectId: PROJECT_ID,
    });
  });

  test("asks for the project's primary role, and its first holder on the incident", async () => {
    await WorkspaceChannelTopicFacts.read({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: RECORD_ID,
    });

    expect((findRole.mock.calls[0]![0] as { query: unknown }).query).toEqual({
      projectId: PROJECT_ID,
      isPrimaryRole: true,
    });
    expect((findMember.mock.calls[0]![0] as { query: unknown }).query).toEqual({
      incidentId: RECORD_ID,
      incidentRoleId: ROLE_ID,
    });
  });

  test("names the role as the project does", async () => {
    findRole.mockResolvedValue(primaryRole("Incident Lead") as never);

    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: RECORD_ID,
      });

    expect(facts?.facts.leadRoleName).toBe("Incident Lead");
  });

  test("no commander while nobody holds the role, the project has none, or the person has no name", async () => {
    findMember.mockResolvedValue(null as never);
    expect(
      (
        await WorkspaceChannelTopicFacts.read({
          recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
          recordId: RECORD_ID,
        })
      )?.facts.leadName,
    ).toBeUndefined();

    const member: IncidentMember = new IncidentMember();
    member.userId = USER_ID;
    findMember.mockResolvedValue(member as never);
    findRole.mockResolvedValue(null as never);
    expect(
      (
        await WorkspaceChannelTopicFacts.read({
          recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
          recordId: RECORD_ID,
        })
      )?.facts.leadRoleName,
    ).toBeUndefined();

    findRole.mockResolvedValue(primaryRole() as never);
    getText.mockResolvedValue("" as never);
    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: RECORD_ID,
      });
    expect(facts?.facts.leadName).toBeUndefined();
    expect(facts?.facts.leadRoleName).toBeUndefined();
  });

  test("a record with no channel of its own is read no further", async () => {
    channelState = state({ channels: null });

    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: RECORD_ID,
      });

    expect(facts?.channels).toEqual([]);
    expect(findRole).not.toHaveBeenCalled();
    expect(IncidentService.findOneById).not.toHaveBeenCalled();
  });

  test("a record that is gone has no facts", async () => {
    channelState = null;

    expect(
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: RECORD_ID,
      }),
    ).toBeNull();
  });
});

describe("what other records' channel topics say", () => {
  test("an incident episode's: its commander from the episode's own roles", async () => {
    channelState = state({
      eventType: NotificationRuleEventType.IncidentEpisode,
    });
    const episode: IncidentEpisode = new IncidentEpisode();
    episode.incidentSeverity = new IncidentSeverity();
    episode.incidentSeverity.name = "Major Incident";
    episode.currentIncidentState = new IncidentState();
    episode.currentIncidentState.name = "Identified";
    jest
      .spyOn(IncidentEpisodeService, "findOneById")
      .mockResolvedValue(episode as never);

    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        recordId: RECORD_ID,
      });

    expect(facts?.facts).toEqual({
      severityName: "Major Incident",
      stateName: "Identified",
      leadRoleName: "Incident Commander",
      leadName: "Jane Doe",
      title: "Payment API latency spike",
    });
    expect(
      (findEpisodeMember.mock.calls[0]![0] as { query: unknown }).query,
    ).toEqual({ incidentEpisodeId: RECORD_ID, incidentRoleId: ROLE_ID });
    expect(readChannels.mock.calls[0]![0]).toEqual({
      incidentEpisodeId: RECORD_ID,
    });
  });

  test("an alert's: no commander", async () => {
    channelState = state({ eventType: NotificationRuleEventType.Alert });
    const alert: Alert = new Alert();
    alert.alertSeverity = new AlertSeverity();
    alert.alertSeverity.name = "High";
    alert.currentAlertState = new AlertState();
    alert.currentAlertState.name = "Created";
    jest.spyOn(AlertService, "findOneById").mockResolvedValue(alert as never);

    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
        recordId: RECORD_ID,
      });

    expect(facts?.facts).toEqual({
      severityName: "High",
      stateName: "Created",
      title: "Payment API latency spike",
    });
    expect(findRole).not.toHaveBeenCalled();
  });

  test("a maintenance event's: its state and title", async () => {
    channelState = state({
      eventType: NotificationRuleEventType.ScheduledMaintenance,
      title: "Database upgrade",
    });
    const event: ScheduledMaintenance = new ScheduledMaintenance();
    event.currentScheduledMaintenanceState = new ScheduledMaintenanceState();
    event.currentScheduledMaintenanceState.name = "Ongoing";
    jest
      .spyOn(ScheduledMaintenanceService, "findOneById")
      .mockResolvedValue(event as never);

    const facts: WorkspaceChannelTopicRecordFacts | null =
      await WorkspaceChannelTopicFacts.read({
        recordType:
          WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
        recordId: RECORD_ID,
      });

    expect(facts?.facts).toEqual({
      severityName: undefined,
      stateName: "Ongoing",
      title: "Database upgrade",
    });
  });
});

describe("which records' channels keep a topic", () => {
  test("incidents, alerts, episodes and maintenance events, both ways", () => {
    for (const recordType of [
      WorkspaceLiveMessageAnnouncementRecordType.Incident,
      WorkspaceLiveMessageAnnouncementRecordType.Alert,
      WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
      WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
      WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
    ]) {
      const record: {
        recordType: WorkspaceLiveMessageAnnouncementRecordType;
        recordId: ObjectID;
      } = { recordType, recordId: RECORD_ID };

      expect(
        WorkspaceChannelTopicFacts.fromWorkspaceRecord(
          WorkspaceChannelTopicFacts.toWorkspaceRecord(record),
        ),
      ).toEqual(record);
    }
  });

  test("not a monitor's, nor an on-call policy's", () => {
    expect(
      WorkspaceChannelTopicFacts.fromWorkspaceRecord({ monitorId: RECORD_ID }),
    ).toBeNull();
    expect(
      WorkspaceChannelTopicFacts.fromWorkspaceRecord({
        onCallDutyPolicyId: RECORD_ID,
      }),
    ).toBeNull();
    expect(WorkspaceChannelTopicFacts.fromWorkspaceRecord({})).toBeNull();
  });
});
