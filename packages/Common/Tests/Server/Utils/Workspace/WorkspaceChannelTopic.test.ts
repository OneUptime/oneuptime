import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import WorkspaceNotificationRule from "../../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../../Server/Services/WorkspaceProjectAuthTokenService";
import logger from "../../../../Server/Utils/Logger";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import WorkspaceLiveMessages from "../../../../Server/Utils/Workspace/LiveMessages/WorkspaceLiveMessages";
import WorkspaceChannelTopic, {
  WorkspaceChannelTopicOutcome,
} from "../../../../Server/Utils/Workspace/WorkspaceChannelTopic";
import WorkspaceChannelTopicFacts, {
  WorkspaceChannelTopicRecordFacts,
} from "../../../../Server/Utils/Workspace/WorkspaceChannelTopicFacts";
import {
  WorkspaceChannelTopicNow,
  WorkspaceChannelTopicProvider,
} from "../../../../Server/Utils/Workspace/WorkspaceChannelTopicProvider";
import ObjectID from "../../../../Types/ObjectID";
import CreateChannelNotificationRule from "../../../../Types/Workspace/NotificationRules/CreateChannelNotificationRule";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleWorkspaceChannel from "../../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageDestinationType,
} from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import {
  PLAIN_TOPIC_TEXT,
  WorkspaceChannelTopicFacts as TopicFacts,
} from "../../../../Utils/Workspace/WorkspaceChannelTopicText";
import InMemoryLiveMessages from "./LiveMessages/InMemoryLiveMessages";

/*
 * A RECORD'S OWN CHANNELS SAY IN THEIR TOPIC WHERE IT STANDS (#13788).
 *
 * A new channel gets its topic before anybody is invited. After that the
 * topic changes when what it says does - the record's severity, state,
 * Incident Commander or title - and only then: Slack, Mattermost and Matrix
 * each note every change of a topic in the channel. A topic somebody set in
 * the channel is left as they set it. A channel its rule archives when the
 * record is over is not told it is over. Nothing here ever throws.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-2222-4333-8444-555555555555",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-3333-4444-8555-666666666666",
);
const RULE_ID: ObjectID = new ObjectID("33333333-4444-4555-8666-777777777777");
const OTHER_RULE_ID: ObjectID = new ObjectID(
  "44444444-5555-4666-8777-888888888888",
);

const INCIDENT: {
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  recordId: ObjectID;
} = {
  recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
  recordId: INCIDENT_ID,
};

const KEY: string = WorkspaceLiveMessageKey.forChannelTopic(
  WorkspaceLiveMessageAnnouncementRecordType.Incident,
  INCIDENT_ID,
);

const IDENTIFIED: TopicFacts = {
  severityName: "Critical Incident",
  stateName: "Identified",
  title: "Payment API latency spike",
};

const ACKNOWLEDGED: TopicFacts = {
  ...IDENTIFIED,
  stateName: "Acknowledged",
  leadRoleName: "Incident Commander",
  leadName: "Jane Doe",
};

const IDENTIFIED_TOPIC: string =
  "Critical Incident · Identified · Payment API latency spike";
const ACKNOWLEDGED_TOPIC: string =
  "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike";

function channel(
  id: string,
  workspaceType: WorkspaceType = WorkspaceType.Slack,
  ruleIds: Array<ObjectID> = [RULE_ID],
): NotificationRuleWorkspaceChannel {
  return {
    id: id,
    name: `inc-42-${id.toLowerCase()}`,
    workspaceType: workspaceType,
    notificationRuleId: ruleIds[0]!.toString(),
    notificationRuleIds: ruleIds.map((ruleId: ObjectID): string => {
      return ruleId.toString();
    }),
  };
}

function rule(
  id: ObjectID,
  notificationRule: Partial<CreateChannelNotificationRule>,
): WorkspaceNotificationRule {
  const row: WorkspaceNotificationRule = new WorkspaceNotificationRule();
  row.id = id;
  row.notificationRule = {
    shouldCreateNewChannel: true,
    ...notificationRule,
  } as never;
  return row;
}

function projectAuth(
  workspaceType: WorkspaceType = WorkspaceType.Slack,
): WorkspaceProjectAuthToken {
  const auth: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
  auth.projectId = PROJECT_ID;
  auth.workspaceType = workspaceType;
  auth.authToken = `${workspaceType}-token`;
  auth.miscData = { botUserId: "U0BOT00001" } as never;
  return auth;
}

/*
 * The workspace's channels, as their topics stand: what OneUptime read and
 * set in each, and who set each topic. A topic a person sets is said to be
 * theirs only where the workspace says who set it (`saysWhoSetIt`, as
 * Slack does); elsewhere OneUptime tells by the topic it remembers.
 */
class FakeChannels {
  public topics: Map<string, { topic: string; byOneUptime: boolean }> =
    new Map();
  public archived: Set<string> = new Set();
  public refusing: Set<string> = new Set();
  public unreadable: Set<string> = new Set();
  public reads: Array<string> = [];
  public writes: Array<{ channelId: string; topic: string }> = [];
  public saysWhoSetIt: boolean = false;

  public setByPerson(channelId: string, topic: string): void {
    this.topics.set(channelId, { topic: topic, byOneUptime: false });
  }

  public topicOf(channelId: string): string {
    return this.topics.get(channelId)?.topic || "";
  }

  public provider(): WorkspaceChannelTopicProvider {
    return {
      format: { maxLength: 250, escape: PLAIN_TOPIC_TEXT },
      normalize: (topic: string): string => {
        return (topic || "").trim();
      },
      read: async (data: {
        authToken: string;
        channelId: string;
      }): Promise<WorkspaceChannelTopicNow | null> => {
        this.reads.push(data.channelId);

        if (this.unreadable.has(data.channelId)) {
          throw new Error("The workspace could not be reached.");
        }

        if (this.archived.has(data.channelId)) {
          return null;
        }

        const now: { topic: string; byOneUptime: boolean } | undefined =
          this.topics.get(data.channelId);

        return {
          topic: now?.topic || "",
          ...(this.saysWhoSetIt && now?.topic
            ? { isSetByOneUptime: now.byOneUptime }
            : {}),
        };
      },
      write: async (data: {
        authToken: string;
        channelId: string;
        topic: string;
      }): Promise<void> => {
        if (this.refusing.has(data.channelId)) {
          throw new Error("not_in_channel");
        }

        this.writes.push({ channelId: data.channelId, topic: data.topic });
        this.topics.set(data.channelId, {
          topic: data.topic,
          byOneUptime: true,
        });
      },
    };
  }
}

let table: InMemoryLiveMessages;
let fake: FakeChannels;
let facts: WorkspaceChannelTopicRecordFacts | null;
let rules: Array<WorkspaceNotificationRule>;
let auths: Map<WorkspaceType, WorkspaceProjectAuthToken | null>;
let isBlocked: boolean;
let warn: SpyInstance<typeof logger.warn>;

function recordFacts(
  data: Partial<WorkspaceChannelTopicRecordFacts>,
): WorkspaceChannelTopicRecordFacts {
  return {
    projectId: PROJECT_ID,
    eventType: NotificationRuleEventType.Incident,
    channels: [channel("C1")],
    isOngoing: true,
    facts: IDENTIFIED,
    ...data,
  };
}

beforeEach(() => {
  table = new InMemoryLiveMessages();
  table.install();
  fake = new FakeChannels();
  facts = recordFacts({});
  rules = [rule(RULE_ID, {})];
  auths = new Map<WorkspaceType, WorkspaceProjectAuthToken | null>([
    [WorkspaceType.Slack, projectAuth(WorkspaceType.Slack)],
    [WorkspaceType.Mattermost, projectAuth(WorkspaceType.Mattermost)],
    [WorkspaceType.Matrix, projectAuth(WorkspaceType.Matrix)],
  ]);
  isBlocked = false;

  jest
    .spyOn(WorkspaceChannelTopic, "getProvider")
    .mockImplementation(
      (
        workspaceType: WorkspaceType | undefined,
      ): WorkspaceChannelTopicProvider | null => {
        return workspaceType === WorkspaceType.MicrosoftTeams || !workspaceType
          ? null
          : fake.provider();
      },
    );
  jest
    .spyOn(WorkspaceChannelTopicFacts, "read")
    .mockImplementation(async () => {
      return facts;
    });
  jest
    .spyOn(WorkspaceLiveMessages, "withLock")
    .mockImplementation(
      async <T>(_key: string, work: () => Promise<T>): Promise<T> => {
        return await work();
      },
    );
  jest
    .spyOn(BlockedProjectNotifications, "isBlocked")
    .mockImplementation(async () => {
      return isBlocked;
    });
  jest
    .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
    .mockImplementation((async (data: {
      workspaceType: WorkspaceType;
    }): Promise<WorkspaceProjectAuthToken | null> => {
      return auths.get(data.workspaceType) || null;
    }) as never);
  jest
    .spyOn(WorkspaceNotificationRuleService, "findBy")
    .mockImplementation((async (): Promise<
      Array<WorkspaceNotificationRule>
    > => {
      return rules;
    }) as never);
  warn = jest.spyOn(logger, "warn").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "error").mockImplementation((() => {}) as never);
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("a record's channels keep their topic up to date", () => {
  test("a channel with no topic is given one, and OneUptime remembers it", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toEqual([{ channelId: "C1", topic: IDENTIFIED_TOPIC }]);

    const rows: Array<WorkspaceLiveMessage> = table.forKey(KEY);

    expect(rows).toHaveLength(1);
    expect(rows[0]!.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(rows[0]!.workspaceType).toBe(WorkspaceType.Slack);
    expect(rows[0]!.channelId).toBe("C1");
    expect(rows[0]!.destinationType).toBe(
      WorkspaceLiveMessageDestinationType.Channel,
    );
    // A channel's topic is no message: it has no message id.
    expect(rows[0]!.messageId).toBe("");
    expect(rows[0]!.messageData?.topic).toBe(IDENTIFIED_TOPIC);
    expect(rows[0]!.contentHash).toMatch(/^[0-9a-f]{64}$/);
  });

  test("a topic that would say the same is not changed, nor even read", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);
    fake.reads = [];
    fake.writes = [];

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual([]);
    expect(fake.writes).toEqual([]);
  });

  test("changes with what it says: the state and the Incident Commander, in one change", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);

    facts = recordFacts({ facts: ACKNOWLEDGED });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toEqual([
      { channelId: "C1", topic: IDENTIFIED_TOPIC },
      { channelId: "C1", topic: ACKNOWLEDGED_TOPIC },
    ]);
    expect(table.forKey(KEY)).toHaveLength(1);
    expect(table.forKey(KEY)[0]!.messageData?.topic).toBe(ACKNOWLEDGED_TOPIC);
  });

  test("a topic somebody set in the channel is left as they set it", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);
    fake.setByPerson("C1", "Bridge: https://zoom.us/j/123 - ask Sam");

    facts = recordFacts({ facts: ACKNOWLEDGED });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.topicOf("C1")).toBe("Bridge: https://zoom.us/j/123 - ask Sam");
    expect(fake.writes).toHaveLength(1);
    // What OneUptime remembers setting is what it last set.
    expect(table.forKey(KEY)[0]!.messageData?.topic).toBe(IDENTIFIED_TOPIC);
  });

  test("a topic that was there before OneUptime kept one is left alone too", async () => {
    fake.setByPerson("C1", "Our own words");

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toEqual([]);
    expect(table.forKey(KEY)).toEqual([]);
  });

  test("a topic somebody cleared is OneUptime's to fill again", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);
    fake.setByPerson("C1", "Our own words");
    facts = recordFacts({ facts: ACKNOWLEDGED });
    await WorkspaceChannelTopic.refresh(INCIDENT);
    expect(fake.topicOf("C1")).toBe("Our own words");

    fake.setByPerson("C1", "");
    facts = recordFacts({
      facts: { ...ACKNOWLEDGED, stateName: "Resolved" },
    });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.topicOf("C1")).toBe(
      "Critical Incident · Resolved · Incident Commander: Jane Doe · Payment API latency spike",
    );
  });

  test("where the workspace says who set a topic (Slack), it says whose it is", async () => {
    fake.saysWhoSetIt = true;
    // OneUptime set it, but no longer remembers doing so.
    fake.topics.set("C1", { topic: "Something older", byOneUptime: true });

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.topicOf("C1")).toBe(IDENTIFIED_TOPIC);

    // A person sets the very topic OneUptime last set: it is theirs now.
    fake.setByPerson("C1", IDENTIFIED_TOPIC);
    facts = recordFacts({ facts: ACKNOWLEDGED });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.topicOf("C1")).toBe(IDENTIFIED_TOPIC);
  });

  test("a topic that already says it is taken as OneUptime's, and remembered", async () => {
    fake.setByPerson("C1", IDENTIFIED_TOPIC);

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toEqual([]);
    expect(table.forKey(KEY)[0]!.messageData?.topic).toBe(IDENTIFIED_TOPIC);
  });

  test("a rule whose switch is off leaves its channel's topic to people", async () => {
    rules = [rule(RULE_ID, { keepChannelTopicUpToDate: false })];

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual([]);
    expect(fake.writes).toEqual([]);
  });

  test("a channel two rules share keeps its topic only if neither turned it off", async () => {
    facts = recordFacts({
      channels: [
        channel("C1", WorkspaceType.Slack, [RULE_ID, OTHER_RULE_ID]),
        channel("C2", WorkspaceType.Slack, [RULE_ID]),
      ],
    });
    rules = [
      rule(RULE_ID, {}),
      rule(OTHER_RULE_ID, { keepChannelTopicUpToDate: false }),
    ];

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toEqual([{ channelId: "C2", topic: IDENTIFIED_TOPIC }]);
  });

  test("a channel archived when the record is over is not told it is over", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);
    rules = [rule(RULE_ID, { archiveChannelAutomatically: true })];
    facts = recordFacts({
      isOngoing: false,
      facts: { ...IDENTIFIED, stateName: "Resolved" },
    });

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toHaveLength(1);
  });

  test("a channel that stays open says the record is over", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);
    facts = recordFacts({
      isOngoing: false,
      facts: { ...IDENTIFIED, stateName: "Resolved" },
    });

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.topicOf("C1")).toBe(
      "Critical Incident · Resolved · Payment API latency spike",
    );
  });

  test("an archived or deleted channel is not set, nor remembered", async () => {
    fake.archived.add("C1");

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual(["C1"]);
    expect(fake.writes).toEqual([]);
    expect(table.forKey(KEY)).toEqual([]);
  });

  test("a Microsoft Teams channel has no topic to keep", async () => {
    facts = recordFacts({
      channels: [channel("19:abc@thread.tacv2", WorkspaceType.MicrosoftTeams)],
    });

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual([]);
    expect(fake.writes).toEqual([]);
  });

  test("each workspace's channels are kept, with that workspace's connection", async () => {
    facts = recordFacts({
      channels: [
        channel("C1", WorkspaceType.Slack),
        channel("4xp9fdt77pncbef59f4k1qe83o", WorkspaceType.Mattermost),
        channel("!room:example.com", WorkspaceType.Matrix),
      ],
    });

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(
      fake.writes.map((write: { channelId: string }) => {
        return write.channelId;
      }),
    ).toEqual(["C1", "4xp9fdt77pncbef59f4k1qe83o", "!room:example.com"]);
    expect(
      table
        .forKey(KEY)
        .map((row: WorkspaceLiveMessage): string => {
          return `${row.workspaceType}:${row.channelId}`;
        })
        .sort(),
    ).toEqual(
      [
        `${WorkspaceType.Matrix}:!room:example.com`,
        `${WorkspaceType.Mattermost}:4xp9fdt77pncbef59f4k1qe83o`,
        `${WorkspaceType.Slack}:C1`,
      ].sort(),
    );
  });

  test("a workspace the project is no longer connected to is skipped", async () => {
    auths.set(WorkspaceType.Slack, null);

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual([]);
  });

  test("a blocked project's channels are not changed", async () => {
    isBlocked = true;

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual([]);
  });

  test("a record with nothing to say, or no channel, changes nothing", async () => {
    facts = recordFacts({ facts: {} });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    facts = recordFacts({ channels: [] });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    facts = null;
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.reads).toEqual([]);
    expect(fake.writes).toEqual([]);
  });

  test("a channel the workspace refuses is logged, and the next one is still kept", async () => {
    facts = recordFacts({ channels: [channel("C1"), channel("C2")] });
    fake.refusing.add("C1");

    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.writes).toEqual([{ channelId: "C2", topic: IDENTIFIED_TOPIC }]);
    expect(warn).toHaveBeenCalled();
    // Not remembered: the next change tries it again.
    expect(
      table.forKey(KEY).map((row: WorkspaceLiveMessage) => {
        return row.channelId;
      }),
    ).toEqual(["C2"]);

    fake.refusing.clear();
    facts = recordFacts({
      channels: [channel("C1"), channel("C2")],
      facts: ACKNOWLEDGED,
    });
    await WorkspaceChannelTopic.refresh(INCIDENT);

    expect(fake.topicOf("C1")).toBe(ACKNOWLEDGED_TOPIC);
    expect(fake.topicOf("C2")).toBe(ACKNOWLEDGED_TOPIC);
  });

  test("never throws, whatever fails", async () => {
    fake.unreadable.add("C1");
    await expect(WorkspaceChannelTopic.refresh(INCIDENT)).resolves.toBe(
      undefined,
    );

    (
      WorkspaceChannelTopicFacts.read as unknown as SpyInstance<
        typeof WorkspaceChannelTopicFacts.read
      >
    ).mockRejectedValue(new Error("The database is away."));
    await expect(WorkspaceChannelTopic.refresh(INCIDENT)).resolves.toBe(
      undefined,
    );
  });
});

describe("a new channel's topic", () => {
  function setOnNew(
    data: Partial<Parameters<typeof WorkspaceChannelTopic.setOnNewChannels>[0]>,
  ): Promise<void> {
    return WorkspaceChannelTopic.setOnNewChannels({
      projectId: PROJECT_ID,
      notificationFor: { incidentId: INCIDENT_ID },
      workspaceType: WorkspaceType.Slack,
      projectAuth: projectAuth(WorkspaceType.Slack),
      channels: [channel("C1")],
      rules: rules,
      ...data,
    });
  }

  test("is set as the channel is created, without reading it first, and remembered", async () => {
    await setOnNew({});

    expect(fake.reads).toEqual([]);
    expect(fake.writes).toEqual([{ channelId: "C1", topic: IDENTIFIED_TOPIC }]);
    expect(table.forKey(KEY)[0]!.messageData?.topic).toBe(IDENTIFIED_TOPIC);

    // The next change finds it as OneUptime set it.
    facts = recordFacts({ facts: ACKNOWLEDGED });
    await WorkspaceChannelTopic.refresh(INCIDENT);
    expect(fake.topicOf("C1")).toBe(ACKNOWLEDGED_TOPIC);
  });

  test("is not set where the channel's rule leaves it to people", async () => {
    await setOnNew({
      channels: [
        channel("C1"),
        channel("C2", WorkspaceType.Slack, [OTHER_RULE_ID]),
      ],
      rules: [
        rule(RULE_ID, {}),
        rule(OTHER_RULE_ID, { keepChannelTopicUpToDate: false }),
      ],
    });

    expect(fake.writes).toEqual([{ channelId: "C1", topic: IDENTIFIED_TOPIC }]);
  });

  test("is not set for a blocked project: a topic change shows in the channel, as the bot", async () => {
    isBlocked = true;

    await setOnNew({});

    expect(fake.writes).toEqual([]);
    expect(table.forKey(KEY)).toEqual([]);
  });

  test("is not set in Microsoft Teams, nor for a monitor's or an on-call policy's channel", async () => {
    await setOnNew({ workspaceType: WorkspaceType.MicrosoftTeams });
    await setOnNew({ notificationFor: { monitorId: ObjectID.generate() } });
    await setOnNew({
      notificationFor: { onCallDutyPolicyId: ObjectID.generate() },
    });

    expect(fake.writes).toEqual([]);
  });

  test("a channel refused is logged, the others are still set, and nothing is thrown", async () => {
    fake.refusing.add("C1");

    await expect(
      setOnNew({ channels: [channel("C1"), channel("C2")] }),
    ).resolves.toBe(undefined);

    expect(fake.writes).toEqual([{ channelId: "C2", topic: IDENTIFIED_TOPIC }]);
    expect(warn).toHaveBeenCalled();
  });

  test("a record that cannot be read leaves the channels as they are, and nothing is thrown", async () => {
    (
      WorkspaceChannelTopicFacts.read as unknown as SpyInstance<
        typeof WorkspaceChannelTopicFacts.read
      >
    ).mockRejectedValue(new Error("The database is away."));

    await expect(setOnNew({})).resolves.toBe(undefined);
    expect(fake.writes).toEqual([]);

    // Nor when what it is handed is not what it expects.
    await expect(setOnNew({ rules: undefined as never })).resolves.toBe(
      undefined,
    );
    await expect(setOnNew({ projectAuth: undefined as never })).resolves.toBe(
      undefined,
    );
  });

  test("is not set again where a refresh got there first", async () => {
    await WorkspaceChannelTopic.refresh(INCIDENT);
    expect(fake.writes).toHaveLength(1);

    await setOnNew({});

    expect(fake.writes).toHaveLength(1);
    expect(table.forKey(KEY)).toHaveLength(1);
  });
});

describe("whether a channel's topic is OneUptime's to change", () => {
  test("empty, saying what OneUptime would say, set by OneUptime, or what it last set", () => {
    const wanted: string = ACKNOWLEDGED_TOPIC;

    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: "",
        wanted,
        isSetByOneUptime: false,
        lastSet: undefined,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: wanted,
        wanted,
        isSetByOneUptime: false,
        lastSet: undefined,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: IDENTIFIED_TOPIC,
        wanted,
        isSetByOneUptime: true,
        lastSet: undefined,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: IDENTIFIED_TOPIC,
        wanted,
        isSetByOneUptime: undefined,
        lastSet: IDENTIFIED_TOPIC,
      }),
    ).toBe(true);
  });

  test("anything else somebody set", () => {
    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: "Bridge open",
        wanted: ACKNOWLEDGED_TOPIC,
        isSetByOneUptime: undefined,
        lastSet: IDENTIFIED_TOPIC,
      }),
    ).toBe(false);
    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: IDENTIFIED_TOPIC,
        wanted: ACKNOWLEDGED_TOPIC,
        isSetByOneUptime: false,
        lastSet: IDENTIFIED_TOPIC,
      }),
    ).toBe(false);
    expect(
      WorkspaceChannelTopic.isOneUptimes({
        current: "Bridge open",
        wanted: ACKNOWLEDGED_TOPIC,
        isSetByOneUptime: undefined,
        lastSet: undefined,
      }),
    ).toBe(false);
  });

  test("keepTopic says what it did", async () => {
    const provider: WorkspaceChannelTopicProvider = fake.provider();
    const keep: (
      row?: WorkspaceLiveMessage,
    ) => Promise<WorkspaceChannelTopicOutcome> = (
      row?: WorkspaceLiveMessage,
    ): Promise<WorkspaceChannelTopicOutcome> => {
      return WorkspaceChannelTopic.keepTopic({
        projectId: PROJECT_ID,
        key: KEY,
        workspaceType: WorkspaceType.Slack,
        provider: provider,
        projectAuth: projectAuth(),
        channel: channel("C1"),
        topic: IDENTIFIED_TOPIC,
        row: row,
      });
    };

    expect(await keep()).toBe(WorkspaceChannelTopicOutcome.Set);
    expect(await keep(table.forKey(KEY)[0])).toBe(
      WorkspaceChannelTopicOutcome.Unchanged,
    );

    fake.setByPerson("C1", "Ours");
    const row: WorkspaceLiveMessage = table.forKey(KEY)[0]!;
    row.messageData = { topic: "What OneUptime set before" };
    expect(await keep(row)).toBe(WorkspaceChannelTopicOutcome.LeftToPeople);

    fake.archived.add("C1");
    expect(await keep(row)).toBe(WorkspaceChannelTopicOutcome.NoChannel);

    fake.archived.clear();
    fake.unreadable.add("C1");
    expect(await keep(row)).toBe(WorkspaceChannelTopicOutcome.Failed);
  });
});

describe("when a topic is changed", () => {
  test("an edit of the title or the severity changes it; an edit of anything else does not", () => {
    const keys: Array<string> = ["incidentSeverityId", "incidentSeverity"];

    expect(
      WorkspaceChannelTopic.isTopicInputWritten({
        written: { title: "New title" },
        severityKeys: keys,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopic.isTopicInputWritten({
        written: { incidentSeverityId: ObjectID.generate() },
        severityKeys: keys,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopic.isTopicInputWritten({
        written: { incidentSeverity: { _id: "x" } },
        severityKeys: keys,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopic.isTopicInputWritten({
        written: { description: "More words", labels: [] },
        severityKeys: keys,
      }),
    ).toBe(false);
    expect(
      WorkspaceChannelTopic.isTopicInputWritten({
        written: undefined,
        severityKeys: keys,
      }),
    ).toBe(false);
  });

  test("an edit that changes it refreshes each record it wrote, in the background", () => {
    const refreshInBackground: SpyInstance<
      typeof WorkspaceChannelTopic.refreshInBackground
    > = jest
      .spyOn(WorkspaceChannelTopic, "refreshInBackground")
      .mockImplementation(() => {});
    const ids: Array<ObjectID> = [ObjectID.generate(), ObjectID.generate()];

    WorkspaceChannelTopic.refreshAfterUpdate({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
      recordIds: ids,
      written: { alertSeverityId: ObjectID.generate() },
      severityKeys: ["alertSeverityId", "alertSeverity"],
    });

    expect(refreshInBackground).toHaveBeenCalledTimes(2);
    expect(refreshInBackground.mock.calls[0]![0]).toEqual({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
      recordId: ids[0],
    });

    refreshInBackground.mockClear();

    WorkspaceChannelTopic.refreshAfterUpdate({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
      recordIds: ids,
      written: { rootCause: "A bad deploy" },
      severityKeys: ["alertSeverityId", "alertSeverity"],
    });

    expect(refreshInBackground).not.toHaveBeenCalled();
  });

  test("changes made together are said in one change, once they settle", async () => {
    jest.useFakeTimers();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    const refresh: SpyInstance<typeof WorkspaceChannelTopic.refresh> = jest
      .spyOn(WorkspaceChannelTopic, "refresh")
      .mockResolvedValue(undefined as never);
    const record: {
      recordType: WorkspaceLiveMessageAnnouncementRecordType;
      recordId: ObjectID;
    } = {
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: ObjectID.generate(),
    };

    // Acknowledged, and its first responder made Incident Commander.
    WorkspaceChannelTopic.refreshInBackground(record);
    WorkspaceChannelTopic.refreshInBackground(record);
    WorkspaceChannelTopic.refreshInBackground(record);

    jest.advanceTimersByTime(WorkspaceChannelTopic.SETTLE_TIME_IN_MS - 1);
    expect(refresh).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    await Promise.resolve();
    await Promise.resolve();

    expect(refresh).toHaveBeenCalledTimes(1);
    expect(refresh.mock.calls[0]![0]).toEqual(record);

    // A change after that is said again, read as the record is then.
    WorkspaceChannelTopic.refreshInBackground(record);
    jest.advanceTimersByTime(WorkspaceChannelTopic.SETTLE_TIME_IN_MS);
    await Promise.resolve();
    await Promise.resolve();

    expect(refresh).toHaveBeenCalledTimes(2);
  });

  test("nothing is planned without a database", () => {
    jest.useFakeTimers();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);
    const refresh: SpyInstance<typeof WorkspaceChannelTopic.refresh> = jest
      .spyOn(WorkspaceChannelTopic, "refresh")
      .mockResolvedValue(undefined as never);

    WorkspaceChannelTopic.refreshInBackground({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: ObjectID.generate(),
    });
    jest.advanceTimersByTime(WorkspaceChannelTopic.SETTLE_TIME_IN_MS * 2);

    expect(refresh).not.toHaveBeenCalled();
  });

  test("a server changes a few records' topics at a time, in the order they came", async () => {
    const started: Array<number> = [];
    const finishers: Array<() => void> = [];
    let running: number = 0;
    let mostAtOnce: number = 0;

    const works: Array<Promise<number>> = [0, 1, 2, 3, 4, 5].map(
      (index: number): Promise<number> => {
        return WorkspaceChannelTopic.runInTurn(async (): Promise<number> => {
          started.push(index);
          running++;
          mostAtOnce = Math.max(mostAtOnce, running);
          await new Promise<void>((resolve: () => void) => {
            finishers[index] = resolve;
          });
          running--;
          return index;
        });
      },
    );

    await Promise.resolve();
    expect(started).toEqual([0, 1, 2, 3]);

    finishers[1]!();
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
    expect(started).toEqual([0, 1, 2, 3, 4]);

    for (const index of [0, 2, 3, 4]) {
      finishers[index]!();
    }
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
    finishers[5]!();

    expect(await Promise.all(works)).toEqual([0, 1, 2, 3, 4, 5]);
    expect(mostAtOnce).toBe(WorkspaceChannelTopic.MAX_REFRESHES_AT_ONCE);
  });
});
