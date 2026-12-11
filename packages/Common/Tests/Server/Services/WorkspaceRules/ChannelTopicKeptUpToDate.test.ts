import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentMember from "../../../../Models/DatabaseModels/IncidentMember";
import IncidentRole from "../../../../Models/DatabaseModels/IncidentRole";
import IncidentMemberService from "../../../../Server/Services/IncidentMemberService";
import IncidentRoleService from "../../../../Server/Services/IncidentRoleService";
import IncidentService from "../../../../Server/Services/IncidentService";
import FeedPersonName from "../../../../Server/Utils/Feed/FeedPersonName";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import SlackChannelTopic from "../../../../Server/Utils/Workspace/Slack/SlackChannelTopic";
import WorkspaceChannelTopic from "../../../../Server/Utils/Workspace/WorkspaceChannelTopic";
import { WorkspaceChannelTopicRecord } from "../../../../Server/Utils/Workspace/WorkspaceChannelTopicFacts";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import CreateChannelNotificationRule from "../../../../Types/Workspace/NotificationRules/CreateChannelNotificationRule";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceRuleWorld, {
  BOT_SLACK_USER_ID,
  COMMANDER,
  COMMANDER_ROLE_ID,
  INCIDENT_ID,
  makeRule,
  RULE_USER,
  SlackRequest,
} from "./WorkspaceRuleWorld";
import InMemoryLiveMessages from "../../Utils/Workspace/LiveMessages/InMemoryLiveMessages";

jest.mock("../../../../Server/Utils/Logger");

/*
 * AN INCIDENT'S SLACK CHANNEL SAYS IN ITS TOPIC WHERE THE INCIDENT STANDS
 * (#13788), THROUGH THE REAL CHANNEL SETUP.
 *
 * A customer: "When responders or stakeholders join an active incident
 * Slack channel partway through, they have to scroll back through the chat
 * history (or open OneUptime) to figure out the current severity, state,
 * incident title, and who the Incident Commander is."
 *
 * Driven through the real rule matching, channel creation, invites,
 * IncidentMemberService's hook, WorkspaceChannelTopic and SlackChannelTopic,
 * against WorkspaceRuleWorld's fake Slack API; only the database is in
 * memory. The fake keeps a topic set on its channel, with who set it, as
 * Slack does. A change waits for the changes that come with it in
 * production (refreshInBackground); here it runs as soon as it is asked for,
 * and the world waits for it.
 */

let world: WorkspaceRuleWorld;
let liveMessages: InMemoryLiveMessages;
// The name of INC-42's state, as the topic says it.
let stateName: string;

// Slack's channels, as the fake holds them.
function slackChannel(id: string): JSONObject {
  const channels: Array<JSONObject> = (
    world as unknown as { slackChannels: Array<JSONObject> }
  ).slackChannels;
  const found: JSONObject | undefined = channels.find(
    (channel: JSONObject): boolean => {
      return channel["id"] === id;
    },
  );

  expect(found).toBeDefined();

  return found!;
}

function incidentChannelId(): string {
  const channels: Array<{ id: string }> = world.incident.channels || [];
  expect(channels).toHaveLength(1);
  return channels[0]!.id;
}

// What OneUptime asked Slack to set each topic to, in order.
function topicsSet(): Array<string> {
  return world
    .slackRequestsOf("conversations.setTopic")
    .map((body: JSONObject): string => {
      return String(body["topic"]);
    });
}

function rule(
  fields: Partial<CreateChannelNotificationRule> = {},
): ReturnType<typeof makeRule> {
  const made: ReturnType<typeof makeRule> = makeRule({
    inviteUsers: [RULE_USER],
  });

  made.notificationRule = {
    ...(made.notificationRule as unknown as Record<string, unknown>),
    ...fields,
  } as never;

  return made;
}

beforeEach(() => {
  world = new WorkspaceRuleWorld();
  world.install();
  liveMessages = new InMemoryLiveMessages();
  liveMessages.install();
  stateName = "Identified";

  // Slack keeps the topic it is given on the channel, set by the app.
  world.onSlackRequest = (request: SlackRequest): void => {
    if (request.method === "conversations.setTopic") {
      slackChannel(String(request.body["channel"]))["topic"] = {
        value: String(request.body["topic"]),
        creator: BOT_SLACK_USER_ID,
      };
    }
  };

  // INC-42's severity and state, by their names.
  const incidentModel: () => Incident = world.incidentModel.bind(world);
  jest
    .spyOn(IncidentService, "findOneById")
    .mockImplementation((async (): Promise<Incident> => {
      const incident: Incident = incidentModel();
      incident.incidentSeverity!.name = "Critical Incident";
      incident.currentIncidentState!.name = stateName;
      return incident;
    }) as never);

  // The project's primary role, and who holds it on INC-42.
  jest
    .spyOn(IncidentRoleService, "findOneBy")
    .mockImplementation((async (): Promise<IncidentRole> => {
      const role: IncidentRole = new IncidentRole();
      role.id = COMMANDER_ROLE_ID;
      role.name = "Incident Commander";
      return role;
    }) as never);
  jest
    .spyOn(IncidentMemberService, "findOneBy")
    .mockImplementation((async (): Promise<IncidentMember | null> => {
      const userId: ObjectID | undefined = world.incidentMembers[0];

      if (!userId) {
        return null;
      }

      const member: IncidentMember = new IncidentMember();
      member.userId = userId;
      return member;
    }) as never);
  // Named as every channel line names them (FeedPersonName).
  jest.spyOn(FeedPersonName, "getText").mockResolvedValue("Jane Doe" as never);
  jest
    .spyOn(BlockedProjectNotifications, "isBlocked")
    .mockResolvedValue(false as never);

  // A change is said as soon as it is asked for; the world waits for it.
  jest
    .spyOn(WorkspaceChannelTopic, "refreshInBackground")
    .mockImplementation((record: WorkspaceChannelTopicRecord): void => {
      world.started.push(WorkspaceChannelTopic.refresh(record));
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an incident's channel keeps its topic up to date", () => {
  test("the new channel is given its topic before anybody is invited to it", async () => {
    world.rules = [rule()];

    await world.createIncidentChannels();

    const channelId: string = incidentChannelId();

    expect(world.slackRequestsOf("conversations.setTopic")).toEqual([
      {
        channel: channelId,
        topic: "Critical Incident · Identified · Checkout is down",
      },
    ]);

    const methods: Array<string> = world.slackMethods();

    expect(methods.indexOf("conversations.setTopic")).toBeGreaterThan(
      methods.indexOf("conversations.create"),
    );
    expect(methods.indexOf("conversations.setTopic")).toBeLessThan(
      methods.indexOf("conversations.invite"),
    );
    // The person the rule names joins it as before.
    expect(world.slackUsersInvitedTo(channelId)).toEqual(["U0RULE"]);
  });

  test("the commander assigned later is named in it, by name, never by address or mention", async () => {
    world.rules = [rule()];

    await world.createIncidentChannels();
    await world.assignCommander(COMMANDER);

    expect(topicsSet()).toEqual([
      "Critical Incident · Identified · Checkout is down",
      "Critical Incident · Identified · Incident Commander: Jane Doe · Checkout is down",
    ]);
    expect(topicsSet().join(" ")).not.toContain("@");
  });

  test("a change that says nothing new sends Slack nothing", async () => {
    world.rules = [rule()];

    await world.createIncidentChannels();
    const before: number = world.slackRequests.length;

    WorkspaceChannelTopic.refreshInBackground({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: INCIDENT_ID,
    });
    await world.settle();

    expect(world.slackRequests.length).toBe(before);
  });

  test("a topic somebody set in the channel is left as they set it", async () => {
    world.rules = [rule()];

    await world.createIncidentChannels();
    slackChannel(incidentChannelId())["topic"] = {
      value: "Bridge: https://meet.example.com/inc-42",
      creator: "U0SOMEBODY",
    };

    stateName = "Acknowledged";
    await world.assignCommander(COMMANDER);

    expect(topicsSet()).toHaveLength(1);
    expect(slackChannel(incidentChannelId())["topic"]).toEqual({
      value: "Bridge: https://meet.example.com/inc-42",
      creator: "U0SOMEBODY",
    });
  });

  test("a rule that leaves the topic to people sets none", async () => {
    world.rules = [rule({ keepChannelTopicUpToDate: false })];

    await world.createIncidentChannels();
    await world.assignCommander(COMMANDER);

    expect(world.slackMethods()).not.toContain("conversations.setTopic");
    expect(world.slackChannelsCreated()).toEqual(["inc-42"]);
    expect(world.slackUsersInvitedTo(incidentChannelId())).toContain("U0RULE");
  });

  test("a topic Slack refuses holds nothing up: the channel is set up as before", async () => {
    world.rules = [rule()];
    jest
      .spyOn(SlackChannelTopic, "write")
      .mockRejectedValue(new Error("restricted_action") as never);

    await world.createIncidentChannels();

    const channelId: string = incidentChannelId();

    expect(world.slackChannelsCreated()).toEqual(["inc-42"]);
    expect(world.slackUsersInvitedTo(channelId)).toEqual(["U0RULE"]);
  });
});
