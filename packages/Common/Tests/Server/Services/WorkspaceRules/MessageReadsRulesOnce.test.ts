import IncidentService from "../../../../Server/Services/IncidentService";
import MonitorService from "../../../../Server/Services/MonitorService";
import UserService from "../../../../Server/Services/UserService";
import WorkspaceNotificationLogService from "../../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../../Server/Services/WorkspaceUserAuthTokenService";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import MicrosoftTeamsUtil from "../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import { WorkspaceSendMessageResponse } from "../../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspacePostReads from "../../../../Server/Utils/Workspace/WorkspacePostReads";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleCondition, {
  ConditionType,
  NotificationRuleConditionCheckOn,
} from "../../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import IncidentNotificationRule from "../../../../Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import { NotificationRuleUpdateKind } from "../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import NotificationRuleWorkspaceChannel from "../../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceMessagePayload from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceRuleWorld, {
  ACKNOWLEDGED_STATE_ID,
  COMMANDER,
  INCIDENT_ID,
  makeRule,
  OTHER_RULE_ID,
  PROJECT_ID,
  RULE_ID,
  TEAMS_TEAM_ID,
} from "./WorkspaceRuleWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * ONE MESSAGE ABOUT A RECORD MATCHES ITS RULES ONCE, AND ONLY FOR THE
 * WORKSPACES THE PROJECT HAS CONNECTED (#12322).
 *
 * A feed entry of an incident posted to Slack read the project's rules and
 * the incident - with its labels and monitors - once to open a channel a
 * rule asks for now, then again for each of Slack, Microsoft Teams and
 * Mattermost, connected or not, and once more for Teams chats: the rules
 * and the record five to seven times, the project's connections twice,
 * the record's channels once per workspace and per way a hand-off is said.
 * An incident makes ten to thirty such messages in its life, all on the
 * path that creates and updates it.
 *
 * Now a message reads what it needs once (WorkspacePostReads), and only
 * for the workspaces connected. Driven through the real rule matching,
 * channel opening and posting against a fake Slack and Microsoft Teams;
 * only the database is in memory (WorkspaceRuleWorld), and every read of
 * it is counted here.
 */

// The incident's own Slack channel, which its rule opened when it was created.
const INCIDENT_CHANNEL: NotificationRuleWorkspaceChannel = {
  id: "C0INC42",
  name: "inc-42",
  workspaceType: WorkspaceType.Slack,
  notificationRuleId: RULE_ID.toString(),
  notificationRuleIds: [RULE_ID.toString()],
};

// An existing Slack channel a rule names.
const INCIDENTS_CHANNEL_ID: string = "C0INCIDENTS";
const THIRD_RULE_ID: ObjectID = new ObjectID(
  "e7000000-0000-4000-8000-000000000013",
);

const ACKNOWLEDGED: NotificationRuleCondition = {
  checkOn: NotificationRuleConditionCheckOn.IncidentState,
  conditionType: ConditionType.ContainsAny,
  value: [ACKNOWLEDGED_STATE_ID.toString()],
};

let world: WorkspaceRuleWorld;
let teamsSent: Array<WorkspaceMessagePayload>;

beforeEach(() => {
  world = new WorkspaceRuleWorld();
  world.install();
  world.addSlackChannel({ id: INCIDENTS_CHANNEL_ID, name: "incidents" });

  // Cached per server, and not what this is about.
  jest.spyOn(BlockedProjectNotifications, "isBlocked").mockResolvedValue(false);

  teamsSent = [];
  jest
    .spyOn(MicrosoftTeamsUtil, "sendMessage")
    .mockImplementation((async (data: {
      workspaceMessagePayload: WorkspaceMessagePayload;
    }): Promise<WorkspaceSendMessageResponse> => {
      teamsSent.push(data.workspaceMessagePayload);
      return {
        workspaceType: WorkspaceType.MicrosoftTeams,
        threads: [
          ...data.workspaceMessagePayload.channelNames,
          ...(data.workspaceMessagePayload.chatIds || []),
        ].map((name: string) => {
          return {
            channel: {
              id: name,
              name: name,
              workspaceType: WorkspaceType.MicrosoftTeams,
            },
            threadId: `${name}-post`,
          };
        }),
        errors: [],
      };
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

// The world's fakes of the database, as spies whose calls are counted.
function spyOf(object: unknown, method: string): SpyInstance {
  return jest.spyOn(object as never, method as never) as unknown as SpyInstance;
}

// The workspace each call of a spy asked about, as its query or its data names it.
function workspacesAskedOf(spy: SpyInstance): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>): string => {
    const data: JSONObject = (call[0] || {}) as JSONObject;
    const query: JSONObject = (data["query"] || {}) as JSONObject;
    return String(query["workspaceType"] || data["workspaceType"]);
  });
}

interface Reads {
  // The project's connections, all of them.
  projectAuths: number;
  // One connection, by its workspace.
  projectAuth: number;
  // The project's rules, by the workspace asked for.
  rulesBy: Record<string, number>;
  // The incident's own fields, as its rules match them.
  incidentValues: number;
  // Its monitors' labels: a read when it has monitors.
  monitorLabels: number;
  // Its channels in a workspace, as a message's destinations are found.
  incidentChannels: number;
  // Everything else read of the incident (its channels' state, its owners).
  incidentOther: number;
  // Refusals of channels, the author's accounts and name.
  other: number;
  total: number;
}

// Every read of the database since the counts were last cleared.
function reads(): Reads {
  const rulesBy: Record<string, number> = {};

  for (const call of spyOf(WorkspaceNotificationRuleService, "findBy").mock
    .calls) {
    const query: JSONObject = ((call[0] as JSONObject)?.["query"] ||
      {}) as JSONObject;
    const key: string = String(query["workspaceType"] || "every workspace");
    rulesBy[key] = (rulesBy[key] || 0) + 1;
  }

  let incidentValues: number = 0;
  let incidentChannels: number = 0;
  let incidentOther: number = 0;

  for (const call of [
    ...spyOf(IncidentService, "findOneById").mock.calls,
    ...spyOf(IncidentService, "findOneBy").mock.calls,
  ]) {
    const select: JSONObject = ((call[0] as JSONObject)?.["select"] ||
      {}) as JSONObject;

    if (select["labels"] && select["monitors"]) {
      incidentValues++;
    } else if (
      Object.keys(select).length === 1 &&
      select["postUpdatesToWorkspaceChannels"]
    ) {
      incidentChannels++;
    } else {
      incidentOther++;
    }
  }

  const monitorLabels: number = spyOf(
    MonitorService,
    "getLabelsForMonitors",
  ).mock.calls.filter((call: Array<unknown>): boolean => {
    return (
      (((call[0] as JSONObject)?.["monitorIds"] as Array<unknown>) || [])
        .length > 0
    );
  }).length;

  const projectAuths: number = spyOf(
    WorkspaceProjectAuthTokenService,
    "getProjectAuths",
  ).mock.calls.length;
  const projectAuth: number =
    spyOf(WorkspaceProjectAuthTokenService, "getProjectAuth").mock.calls
      .length +
    spyOf(WorkspaceProjectAuthTokenService, "findOneBy").mock.calls.length;

  const other: number =
    spyOf(WorkspaceNotificationLogService, "findOneBy").mock.calls.length +
    spyOf(WorkspaceUserAuthTokenService, "findOneBy").mock.calls.length +
    spyOf(UserService, "getUserMarkdownString").mock.calls.length;

  const rules: number = Object.values(rulesBy).reduce(
    (sum: number, count: number): number => {
      return sum + count;
    },
    0,
  );

  return {
    projectAuths,
    projectAuth,
    rulesBy,
    incidentValues,
    monitorLabels,
    incidentChannels,
    incidentOther,
    other,
    total:
      projectAuths +
      projectAuth +
      rules +
      incidentValues +
      monitorLabels +
      incidentChannels +
      incidentOther +
      other,
  };
}

// Counting starts now: what setting the world up read is not the message's.
function startCounting(): void {
  for (const [object, method] of [
    [WorkspaceNotificationRuleService, "findBy"],
    [IncidentService, "findOneById"],
    [IncidentService, "findOneBy"],
    [MonitorService, "getLabelsForMonitors"],
    [WorkspaceProjectAuthTokenService, "getProjectAuths"],
    [WorkspaceProjectAuthTokenService, "getProjectAuth"],
    [WorkspaceProjectAuthTokenService, "findOneBy"],
    [WorkspaceNotificationLogService, "findOneBy"],
    [WorkspaceUserAuthTokenService, "findOneBy"],
    [UserService, "getUserMarkdownString"],
  ] as Array<[unknown, string]>) {
    spyOf(object, method).mockClear();
  }
}

// The incident's channel opened when it was created, by the rule RULE_ID.
function incidentHasItsChannel(): void {
  world.incident.channels = [{ ...INCIDENT_CHANNEL }];
  world.addSlackChannel({
    id: INCIDENT_CHANNEL.id,
    name: INCIDENT_CHANNEL.name,
  });
}

function teamsRule(data: {
  id: ObjectID;
  channel: string;
  chatIds?: Array<string>;
}): ReturnType<typeof makeRule> {
  const rule: ReturnType<typeof makeRule> = makeRule({
    id: data.id,
    name: "Teams incidents",
    workspaceType: WorkspaceType.MicrosoftTeams,
    createsChannel: false,
    existingChannels: data.channel,
  });

  const notificationRule: IncidentNotificationRule =
    rule.notificationRule as IncidentNotificationRule;
  notificationRule.existingTeam = TEAMS_TEAM_ID;

  if (data.chatIds) {
    notificationRule.shouldPostToExistingChat = true;
    notificationRule.existingChatIds = data.chatIds;
  }

  return rule;
}

describe("a project with only Slack connected", () => {
  test("REGRESSION: one rule naming one channel - the message reads six things, and nothing of Microsoft Teams or Mattermost", async () => {
    world.rules = [
      makeRule({
        id: RULE_ID,
        name: "All incidents",
        createsChannel: false,
        existingChannels: "incidents",
      }),
    ];
    world.incident.channels = [];

    startCounting();
    await world.postAboutIncident("👀 Changed state to Acknowledged");

    // Posted where its rule says, as before.
    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)).toHaveLength(1);
    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)[0]).toContain(
      "Changed state to Acknowledged",
    );

    const counted: Reads = reads();

    // No workspace the project has not connected is asked about.
    expect(counted.rulesBy).toEqual({ [WorkspaceType.Slack]: 1 });
    expect(counted.projectAuths).toBe(1);
    expect(counted.incidentValues).toBe(1);
    expect(counted.incidentChannels).toBe(1);
    /*
     * And sending it: the connection for the message, and the channel's
     * id from the connection's channel list (SlackUtil).
     */
    expect(counted.projectAuth).toBe(2);
    expect(counted.total).toBeLessThanOrEqual(6);
  });

  test("a Microsoft Teams or Mattermost rule left from a workspace since disconnected is not read, matched or sent", async () => {
    world.rules = [
      makeRule({
        id: RULE_ID,
        createsChannel: false,
        existingChannels: "incidents",
      }),
      teamsRule({ id: OTHER_RULE_ID, channel: "teams-incidents" }),
    ];
    world.incident.channels = [];

    const findBy: SpyInstance = spyOf(
      WorkspaceNotificationRuleService,
      "findBy",
    );
    const matching: SpyInstance = jest.spyOn(
      WorkspaceNotificationRuleService,
      "getMatchingNotificationRules",
    ) as SpyInstance;
    const channelsOfIncident: SpyInstance = jest.spyOn(
      IncidentService,
      "getWorkspaceChannelForIncident",
    ) as SpyInstance;

    startCounting();
    await world.postAboutIncident("📢 Public note: we are investigating");

    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)).toHaveLength(1);
    expect(teamsSent).toEqual([]);

    // Slack's rules, matches and channels, each once; no other workspace's.
    expect(workspacesAskedOf(findBy)).toEqual([WorkspaceType.Slack]);
    expect(workspacesAskedOf(matching)).toEqual([WorkspaceType.Slack]);
    expect(workspacesAskedOf(channelsOfIncident)).toEqual([
      WorkspaceType.Slack,
    ]);
  });

  test("the author's name is looked up in Slack only", async () => {
    world.rules = [
      makeRule({
        id: RULE_ID,
        createsChannel: false,
        existingChannels: "incidents",
      }),
    ];
    world.incident.channels = [];

    const userAccounts: SpyInstance = spyOf(
      WorkspaceUserAuthTokenService,
      "findOneBy",
    );

    startCounting();
    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
      projectId: PROJECT_ID,
      notificationFor: { incidentId: INCIDENT_ID },
      feedInfoInMarkdown: "📢 added a public note",
      workspaceNotification: {
        sendWorkspaceNotification: true,
        authorUserId: COMMANDER,
      },
    });

    // Their Slack account, and no other workspace's.
    expect(workspacesAskedOf(userAccounts)).toEqual([WorkspaceType.Slack]);

    // Led by who they are in Slack, as before.
    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)[0]).toContain(
      "added a public note",
    );
  });

  test("a workspace with no rule for the record: the record is not read to match none", async () => {
    world.rules = [];
    incidentHasItsChannel();

    startCounting();
    await world.postAboutIncident("🔒 Private note: checking the primary");

    // Its own channel hears it, as every message.
    expect(world.slackMessagesIn(INCIDENT_CHANNEL.id)).toHaveLength(1);

    const counted: Reads = reads();
    expect(counted.rulesBy).toEqual({ [WorkspaceType.Slack]: 1 });
    expect(counted.incidentValues).toBe(0);
    expect(counted.incidentChannels).toBe(1);
  });
});

describe("a project with Slack and Microsoft Teams connected, and three rules", () => {
  beforeEach(() => {
    world.connected = [WorkspaceType.Slack, WorkspaceType.MicrosoftTeams];
    world.rules = [
      // Opened the incident's channel when it was created.
      makeRule({ id: RULE_ID, name: "Incident channels" }),
      makeRule({
        id: OTHER_RULE_ID,
        name: "All incidents",
        createsChannel: false,
        existingChannels: "incidents",
      }),
      teamsRule({
        id: THIRD_RULE_ID,
        channel: "teams-incidents",
        chatIds: ["19:leads@thread.v2"],
      }),
    ];
    incidentHasItsChannel();
  });

  test("REGRESSION: each workspace's rules are read once, the incident once, the connections once", async () => {
    startCounting();
    await world.postAboutIncident("👀 Changed state to Acknowledged");

    // Every place it went before.
    expect(world.slackMessagesIn(INCIDENT_CHANNEL.id)).toHaveLength(1);
    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)).toHaveLength(1);
    expect(
      teamsSent.map((payload: WorkspaceMessagePayload) => {
        return {
          channelNames: payload.channelNames,
          chatIds: payload.chatIds || [],
          teamId: payload.teamId,
        };
      }),
    ).toEqual([
      {
        channelNames: ["teams-incidents"],
        chatIds: [],
        teamId: TEAMS_TEAM_ID,
      },
      { channelNames: [], chatIds: ["19:leads@thread.v2"], teamId: undefined },
    ]);

    const counted: Reads = reads();

    expect(counted.rulesBy).toEqual({
      [WorkspaceType.Slack]: 1,
      [WorkspaceType.MicrosoftTeams]: 1,
    });
    expect(counted.incidentValues).toBe(1);
    expect(counted.projectAuths).toBe(1);
    // The incident's channels, once in each workspace.
    expect(counted.incidentChannels).toBe(2);
  });

  test("the rules are matched once per workspace, whoever asks", async () => {
    const matching: SpyInstance = jest.spyOn(
      WorkspaceNotificationRuleService,
      "getMatchingNotificationRules",
    ) as SpyInstance;

    await world.postAboutIncident("👀 Changed state to Acknowledged");

    expect(
      matching.mock.calls
        .map((call: Array<unknown>): string => {
          return String((call[0] as JSONObject)["workspaceType"]);
        })
        .sort(),
    ).toEqual([WorkspaceType.MicrosoftTeams, WorkspaceType.Slack]);
  });

  test("a second message reads again: a rule added between two messages is followed", async () => {
    world.rules = world.rules.filter(
      (rule: ReturnType<typeof makeRule>): boolean => {
        return rule.id?.toString() !== OTHER_RULE_ID.toString();
      },
    );

    await world.postAboutIncident("🔒 Private note: first");
    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)).toEqual([]);

    world.rules.push(
      makeRule({
        id: OTHER_RULE_ID,
        createsChannel: false,
        existingChannels: "incidents",
      }),
    );

    startCounting();
    await world.postAboutIncident("🔒 Private note: second");

    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)).toHaveLength(1);
    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)[0]).toContain("second");
    expect(reads().rulesBy).toEqual({
      [WorkspaceType.Slack]: 1,
      [WorkspaceType.MicrosoftTeams]: 1,
    });
  });
});

describe("a channel a rule opens as the message is posted", () => {
  test("is where the message goes too: the record's channels are read after it opened", async () => {
    world.rules = [
      makeRule({
        id: RULE_ID,
        name: "Acknowledged incidents",
        filters: [ACKNOWLEDGED],
      }),
    ];
    // Set up when created, with no channel: no rule matched then.
    world.incident.channels = [];
    world.incident.stateId = ACKNOWLEDGED_STATE_ID;

    startCounting();
    await world.postAboutIncident("👀 Changed state to Acknowledged");

    expect(world.slackChannelsCreated()).toEqual(["inc-42"]);
    const channelId: string = world.incident.channels![0]!.id;

    const messages: Array<string> = world.slackMessagesIn(channelId);
    // Its introduction, then the message that opened it.
    expect(messages).toHaveLength(2);
    expect(messages[1]).toContain("Changed state to Acknowledged");

    // Matched once, for opening the channel and posting the message both.
    expect(reads().rulesBy).toEqual({ [WorkspaceType.Slack]: 1 });
  });
});

describe("the project's connections could not be read", () => {
  test("every workspace is asked about and the message still goes out, as before", async () => {
    world.rules = [
      makeRule({
        id: RULE_ID,
        createsChannel: false,
        existingChannels: "incidents",
      }),
    ];
    world.incident.channels = [];

    let failed: boolean = false;
    const getProjectAuths: SpyInstance = spyOf(
      WorkspaceProjectAuthTokenService,
      "getProjectAuths",
    );
    const read: (...args: Array<unknown>) => unknown =
      getProjectAuths.getMockImplementation() as (
        ...args: Array<unknown>
      ) => unknown;
    getProjectAuths.mockImplementation(((...args: Array<unknown>) => {
      if (!failed) {
        failed = true;
        return Promise.reject(new Error("connection reset"));
      }

      return read(...args);
    }) as never);

    const findBy: SpyInstance = spyOf(
      WorkspaceNotificationRuleService,
      "findBy",
    );
    findBy.mockClear();

    await world.postAboutIncident("👀 Changed state to Acknowledged");

    expect(world.slackMessagesIn(INCIDENTS_CHANNEL_ID)).toHaveLength(1);

    /*
     * Not known which are connected: each workspace is asked, as before -
     * Matrix too, since #13453.
     */
    expect(Array.from(new Set(workspacesAskedOf(findBy))).sort()).toEqual(
      [
        WorkspaceType.Matrix,
        WorkspaceType.Mattermost,
        WorkspaceType.MicrosoftTeams,
        WorkspaceType.Slack,
      ].sort(),
    );
  });
});

describe("an on-call hand-off, said several ways in one workspace", () => {
  const { OnCallNow, OnCallNext } = NotificationRuleUpdateKind;

  function handoffRule(data: {
    id: ObjectID;
    channel: string;
    updatesToPost: Array<NotificationRuleUpdateKind>;
    mention?: boolean;
  }): ReturnType<typeof makeRule> {
    const rule: ReturnType<typeof makeRule> = makeRule({
      id: data.id,
      createsChannel: false,
      existingChannels: data.channel,
      updatesToPost: data.updatesToPost,
    });

    if (data.mention) {
      (
        rule.notificationRule as IncidentNotificationRule & {
          shouldMentionWhoIsOnCall?: boolean;
        }
      ).shouldMentionWhoIsOnCall = true;
    }

    return rule;
  }

  // Where each way of saying it goes, worked out with and without a message's reads.
  async function destinationsOf(
    post: WorkspacePostReads | undefined,
  ): Promise<Array<Array<string>>> {
    const ways: Array<{
      updateKinds: Array<NotificationRuleUpdateKind>;
      alsoWantedUpdateKinds?: Array<NotificationRuleUpdateKind>;
      notWantedUpdateKinds?: Array<NotificationRuleUpdateKind>;
      mentioning?: boolean;
    }> = [
      { updateKinds: [OnCallNow], alsoWantedUpdateKinds: [OnCallNext] },
      { updateKinds: [OnCallNow], notWantedUpdateKinds: [OnCallNext] },
      { updateKinds: [OnCallNext], notWantedUpdateKinds: [OnCallNow] },
      { updateKinds: [OnCallNow], mentioning: true },
      { updateKinds: [OnCallNow], mentioning: false },
    ];

    const result: Array<Array<string>> = [];

    for (const way of ways) {
      const destinations: Array<WorkspaceMessagePayload> =
        await WorkspaceNotificationRuleService.getMessageDestinationsWanting({
          projectId: PROJECT_ID,
          notificationFor: { incidentId: INCIDENT_ID },
          workspaceType: WorkspaceType.Slack,
          ...way,
          post: post,
        });

      result.push(
        destinations.map((destination: WorkspaceMessagePayload): string => {
          return [...destination.channelNames, ...destination.channelIds].join(
            ",",
          );
        }),
      );
    }

    return result;
  }

  test("each way goes where it went before, from the rules and the incident read once", async () => {
    world.rules = [
      handoffRule({
        id: RULE_ID,
        channel: "now-and-next",
        updatesToPost: [OnCallNow, OnCallNext],
      }),
      handoffRule({
        id: OTHER_RULE_ID,
        channel: "now-only",
        updatesToPost: [OnCallNow],
        mention: true,
      }),
      handoffRule({
        id: THIRD_RULE_ID,
        channel: "next-only",
        updatesToPost: [OnCallNext],
      }),
    ];
    world.incident.channels = [];

    const asBefore: Array<Array<string>> = await destinationsOf(undefined);

    startCounting();
    const withReadsOnce: Array<Array<string>> = await destinationsOf(
      new WorkspacePostReads(PROJECT_ID),
    );

    expect(withReadsOnce).toEqual(asBefore);
    expect(asBefore).toEqual([
      ["now-and-next"],
      ["now-only"],
      ["next-only"],
      ["now-only"],
      ["now-and-next"],
    ]);

    // Five ways, ten questions of the rules (thirty reads before): read once.
    const counted: Reads = reads();
    expect(counted.rulesBy).toEqual({ [WorkspaceType.Slack]: 1 });
    expect(counted.incidentValues).toBe(1);
    expect(counted.incidentChannels).toBe(1);
  });
});

describe("a message's reads are of its own record", () => {
  test("REGRESSION: passed with another record, they are not that record's - each is read and matched for itself", async () => {
    world.rules = [
      makeRule({
        id: RULE_ID,
        name: "Acknowledged incidents",
        createsChannel: false,
        existingChannels: "incidents",
        filters: [ACKNOWLEDGED],
      }),
    ];
    world.incident.channels = [];

    const OTHER_INCIDENT_ID: ObjectID = new ObjectID(
      "e7000000-0000-4000-8000-000000000099",
    );
    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);

    function matching(incidentId: ObjectID): Promise<Array<string>> {
      return WorkspaceNotificationRuleService.getMatchingNotificationRules({
        projectId: PROJECT_ID,
        workspaceType: WorkspaceType.Slack,
        notificationRuleEventType: NotificationRuleEventType.Incident,
        notificationFor: { incidentId: incidentId },
        post: post,
      }).then((rules: Array<ReturnType<typeof makeRule>>): Array<string> => {
        return rules.map((rule: ReturnType<typeof makeRule>): string => {
          return rule.id!.toString();
        });
      });
    }

    startCounting();

    // The first record is not acknowledged: its rule does not match it.
    expect(await matching(INCIDENT_ID)).toEqual([]);

    // The other is: read for itself, not answered from the first.
    world.incident.stateId = ACKNOWLEDGED_STATE_ID;
    expect(await matching(OTHER_INCIDENT_ID)).toEqual([RULE_ID.toString()]);

    const counted: Reads = reads();
    expect(counted.incidentValues).toBe(2);
    // The project's rules are the project's: read once for both.
    expect(counted.rulesBy).toEqual({ [WorkspaceType.Slack]: 1 });
  });
});
