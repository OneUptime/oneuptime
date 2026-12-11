import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import WorkspaceLiveMessage from "../../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import WorkspaceNotificationRule from "../../../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceLiveMessageService from "../../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceNotificationLogService from "../../../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService, {
  WorkspaceMarkdownNotification,
} from "../../../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../../../Server/Services/WorkspaceProjectAuthTokenService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import WorkspaceLiveMessages, {
  WorkspaceLiveMessageEdit,
} from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceLiveMessages";
import WorkspaceRecordAnnouncementCard from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceRecordThreads from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordThreads";
import OnCallPolicyRunMessage from "../../../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessage";
import { OnCallPolicyRunOutcome } from "../../../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessageView";
import WorkspaceUtil from "../../../../../Server/Utils/Workspace/Workspace";
import { WorkspaceSendMessageResponse } from "../../../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspaceCreatedMessageFirst from "../../../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceMarkdownNotificationJSON from "../../../../../Server/Utils/Workspace/WorkspaceMarkdownNotificationJSON";
import SlackUtil from "../../../../../Server/Utils/Workspace/Slack/Slack";
import SlackRefusal from "../../../../../Server/Utils/Workspace/Slack/SlackRefusal";
import MattermostUtil, {
  MattermostRequestError,
} from "../../../../../Server/Utils/Workspace/Mattermost/Mattermost";
import MattermostConnection from "../../../../../Server/Utils/Workspace/Mattermost/MattermostConnection";
import MatrixUtil from "../../../../../Server/Utils/Workspace/Matrix/Matrix";
import MatrixConnection from "../../../../../Server/Utils/Workspace/Matrix/MatrixConnection";
import MicrosoftTeamsUtil from "../../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import API from "../../../../../Utils/API";
import HTTPResponse from "../../../../../Types/API/HTTPResponse";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import FilterCondition from "../../../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../../Types/Workspace/NotificationRules/EventType";
import BaseNotificationRule from "../../../../../Types/Workspace/NotificationRules/BaseNotificationRule";
import IncidentNotificationRule from "../../../../../Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import { NotificationRuleUpdateKind } from "../../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageDestinationType,
} from "../../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceMessagePayload, {
  WorkspaceMessageBlock,
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SECOND_INCIDENT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const ALERT_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const MONITOR_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const EXEC_LOG_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);

const MATTERMOST_CHANNEL_ID: string = "a".repeat(26);
const MATTERMOST_ROOT_ID: string = "b".repeat(26);
const MATTERMOST_REPLY_ID: string = "c".repeat(26);
const MATTERMOST_FALLBACK_ID: string = "d".repeat(26);
const MATTERMOST_TEAM_ID: string = "e".repeat(26);

function makeRule(data: {
  id?: ObjectID;
  workspaceType?: WorkspaceType;
  eventType?: NotificationRuleEventType;
  rule: Partial<IncidentNotificationRule> | Partial<BaseNotificationRule>;
}): WorkspaceNotificationRule {
  const row: WorkspaceNotificationRule = new WorkspaceNotificationRule();
  row.id = data.id || ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.workspaceType = data.workspaceType || WorkspaceType.Slack;
  row.eventType = data.eventType || NotificationRuleEventType.Incident;
  row.notificationRule = {
    _type: "IncidentNotificationRule",
    filterCondition: FilterCondition.All,
    filters: [],
    shouldPostToExistingChannel: true,
    existingChannelNames: "#incidents",
    shouldCreateNewChannel: false,
    ...data.rule,
  } as IncidentNotificationRule;
  return row;
}

function makeAnnouncementRow(data: {
  workspaceType?: WorkspaceType;
  channelId: string;
  channelName?: string;
  messageId: string;
  recordType?: WorkspaceLiveMessageAnnouncementRecordType;
  recordId?: ObjectID;
  leadBlocks?: Array<WorkspaceMessageBlock>;
  threadRootMessageId?: string;
}): WorkspaceLiveMessage {
  const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
  row.id = ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.workspaceType = data.workspaceType || WorkspaceType.Slack;
  row.messageKey = WorkspaceLiveMessageKey.forRecordAnnouncement(
    data.recordType || WorkspaceLiveMessageAnnouncementRecordType.Incident,
    data.recordId || INCIDENT_ID,
  );
  row.destinationType = WorkspaceLiveMessageDestinationType.Channel;
  row.channelId = data.channelId;
  row.channelName = data.channelName || "incidents";
  row.messageId = data.messageId;
  row.contentHash = "hash";
  row.messageData = {
    ...(data.leadBlocks ? { leadBlocks: data.leadBlocks } : {}),
    ...(data.threadRootMessageId
      ? { threadRootMessageId: data.threadRootMessageId }
      : {}),
  };
  return row;
}

describe("WorkspaceRecordThreads & threaded record updates (#12997)", () => {
  beforeEach(() => {
    jest
      .spyOn(WorkspaceLiveMessages, "withLock")
      .mockImplementation(
        async <T>(_key: string, work: () => Promise<T>): Promise<T> => {
          return await work();
        },
      );
    jest
      .spyOn(WorkspaceNotificationLogService, "create")
      .mockResolvedValue({} as never);
    jest
      .spyOn(
        WorkspaceNotificationRuleService,
        "createChannelsForRulesThatNowMatch",
      )
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("WorkspaceLiveMessageKey.parseRecordAnnouncement & WorkspaceRecordThreads helpers", () => {
    test("round-trips every announcement record type and rejects non-announcement keys", () => {
      for (const recordType of Object.values(
        WorkspaceLiveMessageAnnouncementRecordType,
      )) {
        const key: string = WorkspaceLiveMessageKey.forRecordAnnouncement(
          recordType,
          INCIDENT_ID,
        );
        const parsed: {
          recordType: WorkspaceLiveMessageAnnouncementRecordType;
          recordId: ObjectID;
        } | null = WorkspaceLiveMessageKey.parseRecordAnnouncement(key);

        expect(parsed).not.toBeNull();
        expect(parsed!.recordType).toBe(recordType);
        expect(parsed!.recordId.toString()).toBe(INCIDENT_ID.toString());
      }

      expect(
        WorkspaceLiveMessageKey.parseRecordAnnouncement(
          WorkspaceLiveMessageKey.forOnCallPolicyRun(EXEC_LOG_ID),
        ),
      ).toBeNull();
      expect(
        WorkspaceLiveMessageKey.parseRecordAnnouncement(
          "RecordAnnouncement:unknown:1234",
        ),
      ).toBeNull();
      expect(
        WorkspaceLiveMessageKey.parseRecordAnnouncement(undefined),
      ).toBeNull();
    });

    test("getAnnouncementKey maps lifecycle records and returns null for monitors/on-call/security cases", () => {
      expect(
        WorkspaceRecordThreads.getAnnouncementKey({ incidentId: INCIDENT_ID }),
      ).toBe(
        WorkspaceLiveMessageKey.forRecordAnnouncement(
          WorkspaceLiveMessageAnnouncementRecordType.Incident,
          INCIDENT_ID,
        ),
      );
      expect(
        WorkspaceRecordThreads.getAnnouncementKey({ alertId: ALERT_ID }),
      ).toBe(
        WorkspaceLiveMessageKey.forRecordAnnouncement(
          WorkspaceLiveMessageAnnouncementRecordType.Alert,
          ALERT_ID,
        ),
      );
      expect(
        WorkspaceRecordThreads.getAnnouncementKey({ monitorId: MONITOR_ID }),
      ).toBeNull();
      expect(
        WorkspaceRecordThreads.getAnnouncementKey({
          onCallDutyPolicyId: ObjectID.generate(),
        }),
      ).toBeNull();
      expect(
        WorkspaceRecordThreads.getAnnouncementKey({
          securityCaseId: ObjectID.generate(),
        }),
      ).toBeNull();
    });

    test("getThreadRootId prefers fallback threadRootMessageId over deleted original messageId", () => {
      expect(
        WorkspaceRecordThreads.getThreadRootId({
          messageId: "1000.001",
          messageData: {},
        }),
      ).toBe("1000.001");
      expect(
        WorkspaceRecordThreads.getThreadRootId({
          messageId: "1000.001",
          messageData: { threadRootMessageId: "2000.002" },
        }),
      ).toBe("2000.002");
    });
  });

  describe("routing, precedence, filtering orthogonality, and dedicated channels", () => {
    function setupRoutingMocks(data: {
      rules: Array<WorkspaceNotificationRule>;
      recordChannels?: Array<{
        id: string;
        name: string;
        workspaceType: WorkspaceType;
        notificationRuleId?: string;
      }>;
      announcements?: Array<WorkspaceLiveMessage>;
      workspaceTypes?: Array<WorkspaceType>;
    }): {
      postedPayloads: Array<WorkspaceMessagePayload>;
      liveFindSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.findByMessageKey
      >;
      liveCreateSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.create
      >;
      liveUpdateSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.updateOneById
      >;
    } {
      const workspaceTypes: Array<WorkspaceType> = data.workspaceTypes || [
        WorkspaceType.Slack,
      ];
      const postedPayloads: Array<WorkspaceMessagePayload> = [];
      const storedAnnouncements: Array<WorkspaceLiveMessage> = [
        ...(data.announcements || []),
      ];

      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
        .mockResolvedValue(
          workspaceTypes.map((wt: WorkspaceType) => {
            const auth: WorkspaceProjectAuthToken =
              new WorkspaceProjectAuthToken();
            auth.projectId = PROJECT_ID;
            auth.workspaceType = wt;
            auth.authToken = "xoxb-test";
            return auth;
          }),
        );

      jest
        .spyOn(WorkspaceNotificationRuleService, "getMatchingNotificationRules")
        .mockImplementation(async (args: { workspaceType: WorkspaceType }) => {
          return data.rules.filter((r: WorkspaceNotificationRule) => {
            return r.workspaceType === args.workspaceType;
          });
        });

      jest
        .spyOn(WorkspaceNotificationRuleService, "findBy")
        .mockImplementation(async (args: any) => {
          return data.rules.filter((r: WorkspaceNotificationRule) => {
            return r.workspaceType === args?.query?.workspaceType;
          });
        });

      jest
        .spyOn(IncidentService, "getWorkspaceChannelForIncident")
        .mockImplementation(
          async (
            args: Parameters<
              typeof IncidentService.getWorkspaceChannelForIncident
            >[0],
          ) => {
          return (data.recordChannels || []).filter(
            (c: {
              id: string;
              name: string;
              workspaceType: WorkspaceType;
              notificationRuleId?: string;
            }) => {
              return c.workspaceType === args.workspaceType;
            },
          );
        });

      jest
        .spyOn(WorkspaceUtil, "getMessageBlocksByMarkdown")
        .mockImplementation(
          async (
            args: Parameters<
              typeof WorkspaceUtil.getMessageBlocksByMarkdown
            >[0],
          ) => {
            return (args.workspaceTypes || workspaceTypes).map(
              (wt: WorkspaceType) => {
                return {
                  workspaceType: wt,
                  messageBlocks: [
                    {
                      _type: "WorkspacePayloadMarkdown",
                      text: args.markdown || "",
                    } as WorkspacePayloadMarkdown,
                  ],
                };
              },
            );
          },
        );

      const liveFindSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.findByMessageKey
      > = jest
        .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
        .mockImplementation(
          async (
            args: Parameters<
              typeof WorkspaceLiveMessageService.findByMessageKey
            >[0],
          ) => {
            return storedAnnouncements.filter((row: WorkspaceLiveMessage) => {
              return row.messageKey === args.messageKey;
            });
          },
        );

      const liveCreateSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.create
      > = jest
        .spyOn(WorkspaceLiveMessageService, "create")
        .mockImplementation(
          async (
            args: Parameters<typeof WorkspaceLiveMessageService.create>[0],
          ) => {
            const created: WorkspaceLiveMessage = args.data;
            created.id = ObjectID.generate();
            storedAnnouncements.push(created);
            return created;
          },
        );

      const liveUpdateSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.updateOneById
      > = jest
        .spyOn(WorkspaceLiveMessageService, "updateOneById")
        .mockImplementation(
          async (
            args: Parameters<
              typeof WorkspaceLiveMessageService.updateOneById
            >[0],
          ) => {
            const target: WorkspaceLiveMessage | undefined =
              storedAnnouncements.find((row: WorkspaceLiveMessage) => {
                return row.id?.toString() === args.id.toString();
              });
            if (target && args.data.messageData) {
              target.messageData = args.data
                .messageData as WorkspaceLiveMessage["messageData"];
            }
            // updateOneById answers how many rows it updated.
            return target ? 1 : 0;
          },
        );

      let postCounter: number = 1;
      jest
        .spyOn(WorkspaceUtil, "postMessageToAllWorkspaceChannelsAsBot")
        .mockImplementation(
          async (
            args: Parameters<
              typeof WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot
            >[0],
          ) => {
            return args.messagePayloadsByWorkspace.map(
              (payload: WorkspaceMessagePayload) => {
                postedPayloads.push(payload);
                const channelName: string =
                  payload.channelNames[0] ||
                  payload.channelIds[0] ||
                  "incidents";
                const channelId: string =
                  payload.channelIds[0] ||
                  `C_${channelName.replace(/^#/, "").toUpperCase()}`;
                return {
                  workspaceType: payload.workspaceType,
                  threads: [
                    {
                      channel: {
                        id: channelId,
                        name: channelName.replace(/^#/, ""),
                        workspaceType: payload.workspaceType,
                      },
                      threadId: `170000000${postCounter++}.000100`,
                    },
                  ],
                  errors: [],
                };
              },
            );
          },
        );

      return { postedPayloads, liveFindSpy, liveCreateSpy, liveUpdateSpy };
    }

    test("default off leaves existing rules unchanged and does zero thread-root lookups", async () => {
      const { postedPayloads, liveFindSpy } = setupRoutingMocks({
        rules: [makeRule({ rule: {} })],
      });

      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Owner added",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.Owners],
        },
      });

      expect(postedPayloads).toHaveLength(1);
      expect(postedPayloads[0]!.replyToMessageIdByChannelId).toBeUndefined();
      expect(postedPayloads[0]!.replyBroadcast).toBeUndefined();
      expect(liveFindSpy).not.toHaveBeenCalled();
    });

    test("threads follow-up updates under Created card while keeping Created card top-level", async () => {
      const announcement: WorkspaceLiveMessage = makeAnnouncementRow({
        channelId: "C_INCIDENTS",
        messageId: "1700000000.000001",
        leadBlocks: [
          {
            _type: "WorkspacePayloadMarkdown",
            text: "Incident #42 declared",
          } as WorkspacePayloadMarkdown,
        ],
      });

      const { postedPayloads } = setupRoutingMocks({
        rules: [
          makeRule({
            rule: {
              shouldPostUpdatesInThread: true,
              shouldBroadcastKeyUpdatesInChannel: true,
            },
          }),
        ],
        announcements: [announcement],
      });

      // 1. Created announcement itself is never threaded.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Incident #42 declared",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          announcesRecord: true,
          updateKinds: [NotificationRuleUpdateKind.Created],
        },
      });

      expect(postedPayloads[0]!.replyToMessageIdByChannelId).toBeUndefined();
      expect(postedPayloads[0]!.replyBroadcast).toBeUndefined();

      // 2. Routine update (PrivateNotes) -> threaded, NOT broadcast.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Investigating DB pool",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.PrivateNotes],
        },
      });

      expect(postedPayloads[1]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });
      expect(postedPayloads[1]!.replyBroadcast).toBeUndefined();

      // 3. Key update (ResolvedAndReopened) -> threaded AND broadcast.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Incident resolved",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
        },
      });

      expect(postedPayloads[2]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });
      expect(postedPayloads[2]!.replyBroadcast).toBe(true);

      // 4. On-call alarm (broadcastInThread: true) -> threaded AND broadcast.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "On-call policy reached nobody",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.Paging],
          broadcastInThread: true,
        },
      });

      expect(postedPayloads[3]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });
      expect(postedPayloads[3]!.replyBroadcast).toBe(true);

      // 5. Video call started -> threaded AND broadcast.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Video call started",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.VideoCallStarted],
        },
      });

      expect(postedPayloads[4]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });
      expect(postedPayloads[4]!.replyBroadcast).toBe(true);
    });

    test("filtering stays orthogonal to threading: excluded updates are dropped, not dumped in thread", async () => {
      const { postedPayloads } = setupRoutingMocks({
        rules: [
          makeRule({
            rule: {
              updatesToPost: [NotificationRuleUpdateKind.ResolvedAndReopened],
              shouldPostUpdatesInThread: true,
            },
          }),
        ],
        announcements: [
          makeAnnouncementRow({
            channelId: "C_INCIDENTS",
            messageId: "1700000000.000001",
          }),
        ],
      });

      // PrivateNotes is excluded by updatesToPost -> never sent anywhere.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Internal debug note",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.PrivateNotes],
        },
      });
      expect(postedPayloads).toHaveLength(0);

      // ResolvedAndReopened is chosen -> sent inside the thread.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Resolved",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
        },
      });
      expect(postedPayloads).toHaveLength(1);
      expect(postedPayloads[0]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });
      expect(postedPayloads[0]!.replyBroadcast).toBeUndefined();
    });

    test("dedicated per-record channel never threads even when same rule threads existing channel", async () => {
      const rule: WorkspaceNotificationRule = makeRule({
        rule: {
          shouldPostToExistingChannel: true,
          existingChannelNames: "#incidents",
          shouldCreateNewChannel: true,
          shouldPostUpdatesInThread: true,
        },
      });

      const { postedPayloads } = setupRoutingMocks({
        rules: [rule],
        recordChannels: [
          {
            id: "C_INC_42",
            name: "inc-42",
            workspaceType: WorkspaceType.Slack,
            notificationRuleId: rule.id!.toString(),
          },
        ],
        announcements: [
          makeAnnouncementRow({
            channelId: "C_INCIDENTS",
            messageId: "1700000000.000001",
          }),
          makeAnnouncementRow({
            channelId: "C_INC_42",
            channelName: "inc-42",
            messageId: "1700000000.000002",
          }),
        ],
      });

      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Owner added",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.Owners],
        },
      });

      expect(postedPayloads).toHaveLength(2);
      const dedicatedPayload: WorkspaceMessagePayload | undefined =
        postedPayloads.find((p: WorkspaceMessagePayload) => {
          return p.channelIds.includes("C_INC_42");
        });
      const sharedPayload: WorkspaceMessagePayload | undefined =
        postedPayloads.find((p: WorkspaceMessagePayload) => {
          return p.channelNames.includes("#incidents");
        });

      expect(dedicatedPayload!.replyToMessageIdByChannelId).toBeUndefined();
      expect(sharedPayload!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
        C_INC_42: "1700000000.000002",
      });
    });

    test("multi-rule precedence: flat rule wins visibility when both want an update; threaded rule still threads updates only it wants", async () => {
      const threadedEveryRule: WorkspaceNotificationRule = makeRule({
        rule: {
          existingChannelNames: "#incidents",
          shouldPostUpdatesInThread: true,
        },
      });
      const flatKeyRule: WorkspaceNotificationRule = makeRule({
        rule: {
          existingChannelNames: "#incidents",
          updatesToPost: [NotificationRuleUpdateKind.ResolvedAndReopened],
          shouldPostUpdatesInThread: false,
        },
      });

      const { postedPayloads } = setupRoutingMocks({
        rules: [threadedEveryRule, flatKeyRule],
        announcements: [
          makeAnnouncementRow({
            channelId: "C_INCIDENTS",
            messageId: "1700000000.000001",
          }),
        ],
      });

      // PrivateNotes: only threadedEveryRule wants it -> posted once, threaded.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Private note",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.PrivateNotes],
        },
      });
      expect(postedPayloads).toHaveLength(1);
      expect(postedPayloads[0]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });

      // ResolvedAndReopened: both rules want it, flatKeyRule wants top-level -> posted once, flat.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Incident resolved",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
        },
      });
      expect(postedPayloads).toHaveLength(2);
      expect(postedPayloads[1]!.replyToMessageIdByChannelId).toBeUndefined();
    });

    test("late-matching rule on existing channel records first update as root without leadBlocks so announcement refresh never overwrites it", async () => {
      const { postedPayloads, liveCreateSpy } = setupRoutingMocks({
        rules: [
          makeRule({
            rule: {
              existingChannelNames: "#sev1",
              shouldPostUpdatesInThread: true,
            },
          }),
        ],
        announcements: [],
      });

      // 1st update after severity raised -> no prior announcement in #sev1 -> lands top-level & stores root.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Severity raised to Critical",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.SeverityChanges],
        },
      });

      expect(postedPayloads[0]!.replyToMessageIdByChannelId).toEqual({});
      expect(liveCreateSpy).toHaveBeenCalledTimes(1);
      const savedRoot: WorkspaceLiveMessage =
        liveCreateSpy.mock.calls[0]![0].data;
      expect(savedRoot.channelId).toBe("C_SEV1");
      expect(savedRoot.messageId).toBe("1700000001.000100");
      expect(savedRoot.messageData?.leadBlocks).toBeUndefined();

      // 2nd update -> threads cleanly under the 1st update's messageId.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Root cause found",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.PrivateNotes],
        },
      });

      expect(postedPayloads[1]!.replyToMessageIdByChannelId).toEqual({
        C_SEV1: "1700000001.000100",
      });
      // Fast path: no extra DB create on second post.
      expect(liveCreateSpy).toHaveBeenCalledTimes(1);

      // Announcement card refresh must NOT edit the late-matching update row (no leadBlocks).
      const updateKeptSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessages.updateKept
      > = jest
        .spyOn(WorkspaceLiveMessages, "updateKept")
        .mockResolvedValue(WorkspaceLiveMessageEdit.Updated);
      jest
        .spyOn(WorkspaceRecordAnnouncementCard, "getAppendedBlocks")
        .mockResolvedValue([]);

      await WorkspaceRecordAnnouncementCard.refresh({
        projectId: PROJECT_ID,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: INCIDENT_ID,
        stateName: "Resolved",
        isResolved: true,
      });

      expect(updateKeptSpy).not.toHaveBeenCalled();
    });

    test("batched multi-record notifications strip threading when 2+ records merge, and keep threading for 1 record", async () => {
      const { postedPayloads } = setupRoutingMocks({
        rules: [
          makeRule({
            rule: {
              existingChannelNames: "#incidents",
              shouldPostUpdatesInThread: true,
              shouldBroadcastKeyUpdatesInChannel: true,
            },
          }),
        ],
        announcements: [
          makeAnnouncementRow({
            channelId: "C_INCIDENTS",
            recordId: INCIDENT_ID,
            messageId: "1700000000.000001",
          }),
          makeAnnouncementRow({
            channelId: "C_INCIDENTS",
            recordId: SECOND_INCIDENT_ID,
            messageId: "1700000000.000002",
          }),
        ],
      });

      // 2 records merged into one message -> must go top-level (no thread_ts).
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether(
        {
          projectId: PROJECT_ID,
          notifications: [
            {
              sayTogetherAs: "resolved",
              notification: {
                projectId: PROJECT_ID,
                notificationFor: { incidentId: INCIDENT_ID },
                feedInfoInMarkdown: "Incident 1 resolved",
                workspaceNotification: {
                  sendWorkspaceNotification: true,
                  updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
                },
              },
            },
            {
              sayTogetherAs: "resolved",
              notification: {
                projectId: PROJECT_ID,
                notificationFor: { incidentId: SECOND_INCIDENT_ID },
                feedInfoInMarkdown: "Incident 2 resolved",
                workspaceNotification: {
                  sendWorkspaceNotification: true,
                  updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
                },
              },
            },
          ],
          getMarkdownOfMany: () => {
            return "2 incidents resolved";
          },
        },
      );

      expect(postedPayloads).toHaveLength(1);
      expect(postedPayloads[0]!.replyToMessageIdByChannelId).toBeUndefined();
      expect(postedPayloads[0]!.replyBroadcast).toBeUndefined();

      // 1 record alone -> preserves threading + broadcast.
      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether(
        {
          projectId: PROJECT_ID,
          notifications: [
            {
              sayTogetherAs: "resolved",
              notification: {
                projectId: PROJECT_ID,
                notificationFor: { incidentId: INCIDENT_ID },
                feedInfoInMarkdown: "Incident 1 resolved",
                workspaceNotification: {
                  sendWorkspaceNotification: true,
                  updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
                },
              },
            },
          ],
          getMarkdownOfMany: () => {
            return "unused";
          },
        },
      );

      expect(postedPayloads).toHaveLength(2);
      expect(postedPayloads[1]!.replyToMessageIdByChannelId).toEqual({
        C_INCIDENTS: "1700000000.000001",
      });
      expect(postedPayloads[1]!.replyBroadcast).toBe(true);
    });
  });

  describe("long/chunked Created cards in WorkspaceLiveMessages.keepPosts", () => {
    test("keeps firstThreadId without leadBlocks for oversized RecordAnnouncement cards, while skipping oversized non-announcement live messages", async () => {
      const createdRows: Array<WorkspaceLiveMessage> = [];
      jest
        .spyOn(WorkspaceLiveMessageService, "create")
        .mockImplementation(
          async (
            args: Parameters<typeof WorkspaceLiveMessageService.create>[0],
          ) => {
            createdRows.push(args.data);
            return args.data;
          },
        );

      const manyBlocks: Array<WorkspaceMessageBlock> = Array.from(
        { length: WorkspaceLiveMessages.MAX_BLOCKS_IN_ONE_POST + 5 },
        (_v: unknown, i: number): WorkspacePayloadMarkdown => {
          return {
            _type: "WorkspacePayloadMarkdown",
            text: `Block ${i}`,
          };
        },
      );

      const payload: WorkspaceMessagePayload = {
        _type: "WorkspaceMessagePayload",
        workspaceType: WorkspaceType.Slack,
        channelNames: ["#incidents"],
        channelIds: [],
        messageBlocks: manyBlocks,
      };
      const response: WorkspaceSendMessageResponse = {
        workspaceType: WorkspaceType.Slack,
        threads: [
          {
            channel: {
              id: "C_INCIDENTS",
              name: "incidents",
              workspaceType: WorkspaceType.Slack,
            },
            threadId: "1700000000.000002",
            firstThreadId: "1700000000.000001",
          },
        ],
        errors: [],
      };
      const leadMap: Map<WorkspaceType, Array<WorkspaceMessageBlock>> = new Map<
        WorkspaceType,
        Array<WorkspaceMessageBlock>
      >([[WorkspaceType.Slack, [manyBlocks[0]!]]]);

      // Oversized RecordAnnouncement -> stored with firstThreadId and no leadBlocks!
      await WorkspaceLiveMessages.keepPosts({
        projectId: PROJECT_ID,
        messageKey: WorkspaceLiveMessageKey.forRecordAnnouncement(
          WorkspaceLiveMessageAnnouncementRecordType.Incident,
          INCIDENT_ID,
        ),
        payloads: [payload],
        responses: [response],
        leadBlocksByWorkspaceType: leadMap,
      });

      expect(createdRows).toHaveLength(1);
      expect(createdRows[0]!.messageId).toBe("1700000000.000001");
      expect(createdRows[0]!.messageData?.leadBlocks).toBeUndefined();

      // Oversized non-announcement (RemediationFix) -> still skipped.
      await WorkspaceLiveMessages.keepPosts({
        projectId: PROJECT_ID,
        messageKey: WorkspaceLiveMessageKey.forRemediationFix(
          ObjectID.generate(),
        ),
        payloads: [payload],
        responses: [response],
        leadBlocksByWorkspaceType: leadMap,
      });

      expect(createdRows).toHaveLength(1);
    });
  });

  describe("provider thread replies & deleted-root fallback", () => {
    test("Slack sends thread_ts, broadcasts only first chunk on split replies, and falls back to top-level on thread_not_found", async () => {
      jest.spyOn(SlackUtil, "getWorkspaceChannelByName").mockResolvedValue({
        id: "C_INCIDENTS",
        name: "incidents",
        workspaceType: WorkspaceType.Slack,
      });
      jest.spyOn(SlackUtil, "isUserInChannel").mockResolvedValue(true);

      const postBodies: Array<JSONObject> = [];
      let callCount: number = 0;

      jest
        .spyOn(API, "post")
        .mockImplementation(async (args: Parameters<typeof API.post>[0]) => {
          postBodies.push(args.data as JSONObject);
          callCount++;
          return new HTTPResponse<JSONObject>(
            200,
            {
              ok: true,
              channel: "C_INCIDENTS",
              ts: `170000000${callCount}.000100`,
            },
            {},
          );
        });

      // Split message (> 50 Slack blocks) with replyBroadcast: true.
      const splitBlocks: Array<WorkspaceMessageBlock> = Array.from(
        { length: 55 },
        (_v: unknown, i: number): WorkspacePayloadMarkdown => {
          return {
            _type: "WorkspacePayloadMarkdown",
            text: `Line ${i}`,
          };
        },
      );

      const splitRes: WorkspaceSendMessageResponse =
        await SlackUtil.sendMessage({
          authToken: "xoxb-test",
          userId: "U_BOT",
          projectId: PROJECT_ID,
          workspaceMessagePayload: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.Slack,
            channelNames: ["#incidents"],
            channelIds: [],
            messageBlocks: splitBlocks,
            replyToMessageIdByChannelId: { C_INCIDENTS: "1700000000.000001" },
            replyBroadcast: true,
          },
        });

      expect(postBodies).toHaveLength(2);
      expect(postBodies[0]!["thread_ts"]).toBe("1700000000.000001");
      expect(postBodies[0]!["reply_broadcast"]).toBe(true);
      expect(postBodies[1]!["thread_ts"]).toBe("1700000000.000001");
      expect(postBodies[1]!["reply_broadcast"]).toBeUndefined();
      expect(splitRes.threads[0]!.firstThreadId).toBe("1700000001.000100");
      expect(splitRes.threads[0]!.threadId).toBe("1700000002.000100");

      // Deleted thread root -> Slack answers thread_not_found -> retries top-level.
      postBodies.length = 0;
      let attempt: number = 0;
      jest
        .spyOn(API, "post")
        .mockImplementation(async (args: Parameters<typeof API.post>[0]) => {
          postBodies.push(args.data as JSONObject);
          attempt++;
          if (attempt === 1) {
            return new HTTPResponse<JSONObject>(
              200,
              { ok: false, error: "thread_not_found" },
              {},
            );
          }
          return new HTTPResponse<JSONObject>(
            200,
            { ok: true, channel: "C_INCIDENTS", ts: "1700000099.000100" },
            {},
          );
        });

      const fallbackRes: WorkspaceSendMessageResponse =
        await SlackUtil.sendMessage({
          authToken: "xoxb-test",
          userId: "U_BOT",
          projectId: PROJECT_ID,
          workspaceMessagePayload: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.Slack,
            channelNames: ["#incidents"],
            channelIds: [],
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: "Update after deleted card",
              } as WorkspacePayloadMarkdown,
            ],
            replyToMessageIdByChannelId: { C_INCIDENTS: "1700000000.000001" },
            replyBroadcast: true,
          },
        });

      expect(postBodies).toHaveLength(2);
      expect(postBodies[0]!["thread_ts"]).toBe("1700000000.000001");
      expect(postBodies[1]!["thread_ts"]).toBeUndefined();
      expect(postBodies[1]!["reply_broadcast"]).toBeUndefined();
      expect(fallbackRes.threads[0]!.threadId).toBe("1700000099.000100");
      expect(fallbackRes.threads[0]!.fellBackFromDeletedThread).toBe(true);

      // Verify WorkspaceRecordThreads saves threadRootMessageId without clobbering leadBlocks.
      const existingRow: WorkspaceLiveMessage = makeAnnouncementRow({
        channelId: "C_INCIDENTS",
        messageId: "1700000000.000001",
        leadBlocks: [
          {
            _type: "WorkspacePayloadMarkdown",
            text: "Original lead",
          } as WorkspacePayloadMarkdown,
        ],
      });
      jest
        .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
        .mockResolvedValue([existingRow]);
      const updateSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.updateOneById
      > = jest
        .spyOn(WorkspaceLiveMessageService, "updateOneById")
        .mockResolvedValue(1);

      await WorkspaceRecordThreads.recordRootsAfterSend({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        payloads: [
          {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.Slack,
            channelNames: ["#incidents"],
            channelIds: [],
            messageBlocks: [],
            replyToMessageIdByChannelId: { C_INCIDENTS: "1700000000.000001" },
          },
        ],
        responses: [fallbackRes],
      });

      expect(updateSpy).toHaveBeenCalledTimes(1);
      expect(updateSpy.mock.calls[0]![0].data.messageData).toEqual({
        leadBlocks: existingRow.messageData!.leadBlocks,
        threadRootMessageId: "1700000099.000100",
      });
    });

    test("SlackUtil.isThreadNotFoundError recognizes thread_not_found and message_not_found only", () => {
      expect(
        SlackUtil.isThreadNotFoundError(
          SlackRefusal.fromAnswer({ ok: false, error: "thread_not_found" }),
        ),
      ).toBe(true);
      expect(
        SlackUtil.isThreadNotFoundError(
          SlackRefusal.fromAnswer({ ok: false, error: "message_not_found" }),
        ),
      ).toBe(true);
      expect(
        SlackUtil.isThreadNotFoundError(
          SlackRefusal.fromAnswer({ ok: false, error: "channel_not_found" }),
        ),
      ).toBe(false);
    });

    test("Mattermost sends root_id and falls back to top-level when root post was deleted", async () => {
      const authToken: string = MattermostConnection.toAuthToken({
        serverUrl: "https://mattermost.example.com",
        accessToken: "mm-token",
        teamId: MATTERMOST_TEAM_ID,
        botUserId: "f".repeat(26),
      });

      jest.spyOn(MattermostUtil, "findChannelByName").mockResolvedValue({
        id: MATTERMOST_CHANNEL_ID,
        name: "incidents",
        displayName: "Incidents",
        teamId: MATTERMOST_TEAM_ID,
        type: "O",
        workspaceType: WorkspaceType.Mattermost,
      });

      const postedBodies: Array<JSONObject> = [];
      let callCount: number = 0;
      jest
        .spyOn(
          MattermostUtil as unknown as {
            callServer: (args: { body: JSONObject }) => Promise<JSONObject>;
          },
          "callServer",
        )
        .mockImplementation(async (args: { body: JSONObject }) => {
          postedBodies.push(args.body);
          callCount++;
          if (callCount === 2) {
            throw new MattermostRequestError({
              statusCode: 400,
              errorId: "api.post.create_post.root_id.app_error",
              message: "Invalid root_id",
            });
          }
          return {
            id: callCount === 1 ? MATTERMOST_REPLY_ID : MATTERMOST_FALLBACK_ID,
          };
        });

      // Normal reply sets root_id.
      const replyRes: WorkspaceSendMessageResponse =
        await MattermostUtil.sendMessage({
          authToken: authToken,
          userId: "f".repeat(26),
          projectId: PROJECT_ID,
          workspaceMessagePayload: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.Mattermost,
            channelNames: ["incidents"],
            channelIds: [],
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: "Note added",
              } as WorkspacePayloadMarkdown,
            ],
            replyToMessageIdByChannelId: {
              [MATTERMOST_CHANNEL_ID]: MATTERMOST_ROOT_ID,
            },
          },
        });

      expect(postedBodies[0]!["root_id"]).toBe(MATTERMOST_ROOT_ID);
      expect(replyRes.threads[0]!.threadId).toBe(MATTERMOST_REPLY_ID);
      expect(replyRes.threads[0]!.fellBackFromDeletedThread).toBeUndefined();

      // Deleted root_id -> retries without root_id and marks fellBackFromDeletedThread.
      const fallbackRes: WorkspaceSendMessageResponse =
        await MattermostUtil.sendMessage({
          authToken: authToken,
          userId: "f".repeat(26),
          projectId: PROJECT_ID,
          workspaceMessagePayload: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.Mattermost,
            channelNames: ["incidents"],
            channelIds: [],
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: "Note after delete",
              } as WorkspacePayloadMarkdown,
            ],
            replyToMessageIdByChannelId: {
              [MATTERMOST_CHANNEL_ID]: MATTERMOST_ROOT_ID,
            },
          },
        });

      expect(postedBodies[1]!["root_id"]).toBe(MATTERMOST_ROOT_ID);
      expect(postedBodies[2]!["root_id"]).toBeUndefined();
      expect(fallbackRes.threads[0]!.threadId).toBe(MATTERMOST_FALLBACK_ID);
      expect(fallbackRes.threads[0]!.fellBackFromDeletedThread).toBe(true);
    });

    test("Matrix adds m.thread relation and falls back on deleted root event", async () => {
      const authToken: string = MatrixConnection.toAuthToken({
        homeserverUrl: "https://matrix.example.com",
        accessToken: "matrix-token",
        botUserId: "@oneuptime:matrix.example.com",
      });
      const roomId: string = "!incidents:matrix.example.com";
      const rootEventId: string = "$rootEvent123";

      const body: JSONObject = MatrixUtil.toMatrixEventBody({
        blocks: MatrixUtil.getBlocksFromWorkspaceMessagePayload({
          messageBlocks: [
            {
              _type: "WorkspacePayloadMarkdown",
              text: "Owner assigned",
            } as WorkspacePayloadMarkdown,
          ],
        }),
        replyToMessageId: rootEventId,
      });

      expect(body["m.relates_to"]).toEqual({
        rel_type: "m.thread",
        event_id: rootEventId,
        is_falling_back: true,
        "m.in_reply_to": {
          event_id: rootEventId,
        },
      });

      const sendSpy: jest.SpiedFunction<
        typeof MatrixUtil.sendPayloadBlocksToChannel
      > = jest
        .spyOn(MatrixUtil, "sendPayloadBlocksToChannel")
        .mockRejectedValueOnce(new Error("M_NOT_FOUND"))
        .mockResolvedValueOnce({
          channel: {
            id: roomId,
            name: roomId,
            workspaceType: WorkspaceType.Matrix,
          },
          threadId: "$fallbackEvent456",
        });
      jest.spyOn(MatrixUtil, "isMessageGoneError").mockReturnValue(true);

      const res: WorkspaceSendMessageResponse = await MatrixUtil.sendMessage({
        authToken: authToken,
        userId: "@oneuptime:matrix.example.com",
        projectId: PROJECT_ID,
        workspaceMessagePayload: {
          _type: "WorkspaceMessagePayload",
          workspaceType: WorkspaceType.Matrix,
          channelNames: [],
          channelIds: [roomId],
          messageBlocks: [
            {
              _type: "WorkspacePayloadMarkdown",
              text: "Update",
            } as WorkspacePayloadMarkdown,
          ],
          replyToMessageIdByChannelId: { [roomId]: rootEventId },
        },
      });

      expect(sendSpy).toHaveBeenCalledTimes(2);
      expect(sendSpy.mock.calls[0]![0].replyToMessageId).toBe(rootEventId);
      expect(sendSpy.mock.calls[1]![0].replyToMessageId).toBeUndefined();
      expect(res.threads[0]!.threadId).toBe("$fallbackEvent456");
      expect(res.threads[0]!.fellBackFromDeletedThread).toBe(true);
    });

    test("Microsoft Teams replies under channel;messageid=root, falls back on deleted root, and uses parentMessageId on updateMessage", async () => {
      const channelId: string = "19:abc123@thread.tacv2";
      jest
        .spyOn(MicrosoftTeamsUtil, "getWorkspaceChannelByName")
        .mockResolvedValue({
          id: channelId,
          name: "Incidents",
          workspaceType: WorkspaceType.MicrosoftTeams,
          teamId: "team-1",
        });

      const sendCardSpy: jest.SpiedFunction<
        typeof MicrosoftTeamsUtil.sendAdaptiveCardToChannel
      > = jest
        .spyOn(MicrosoftTeamsUtil, "sendAdaptiveCardToChannel")
        .mockResolvedValueOnce({
          channel: {
            id: channelId,
            name: "Incidents",
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: "team-1",
          },
          threadId: "reply-msg-2",
        })
        .mockRejectedValueOnce(new Error("404 NotFound"))
        .mockResolvedValueOnce({
          channel: {
            id: channelId,
            name: "Incidents",
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: "team-1",
          },
          threadId: "fallback-msg-3",
        });
      jest
        .spyOn(MicrosoftTeamsUtil, "isMessageGoneError")
        .mockReturnValue(true);

      const replyRes: WorkspaceSendMessageResponse =
        await MicrosoftTeamsUtil.sendMessage({
          authToken: "teams-token",
          userId: "bot",
          projectId: PROJECT_ID,
          workspaceMessagePayload: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: "team-1",
            channelNames: ["Incidents"],
            channelIds: [],
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: "Note added",
              } as WorkspacePayloadMarkdown,
            ],
            replyToMessageIdByChannelId: { [channelId]: "root-msg-1" },
          },
        });

      expect(sendCardSpy.mock.calls[0]![0].replyToMessageId).toBe("root-msg-1");
      expect(replyRes.threads[0]!.threadId).toBe("reply-msg-2");

      const fallbackRes: WorkspaceSendMessageResponse =
        await MicrosoftTeamsUtil.sendMessage({
          authToken: "teams-token",
          userId: "bot",
          projectId: PROJECT_ID,
          workspaceMessagePayload: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: "team-1",
            channelNames: ["Incidents"],
            channelIds: [],
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: "Note after delete",
              } as WorkspacePayloadMarkdown,
            ],
            replyToMessageIdByChannelId: { [channelId]: "root-msg-1" },
          },
        });

      expect(sendCardSpy.mock.calls[1]![0].replyToMessageId).toBe("root-msg-1");
      expect(sendCardSpy.mock.calls[2]![0].replyToMessageId).toBeUndefined();
      expect(fallbackRes.threads[0]!.fellBackFromDeletedThread).toBe(true);
    });
  });

  describe("OnCallPolicyRunMessage Created-first hold, alarms, and threaded live edits", () => {
    test("defers first on-call run post while WorkspaceCreatedMessageFirst holds the incident, then broadcasts initial alarm in thread", async () => {
      const readRunSpy: jest.SpiedFunction<
        typeof OnCallPolicyRunMessage.readRun
      > = jest.spyOn(OnCallPolicyRunMessage, "readRun").mockResolvedValue({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        hasStarted: true,
        run: {
          policyName: "Primary On-Call",
          policyUrl: "https://oneuptime.test/on-call",
          runUrl: "https://oneuptime.test/on-call/run/1",
          recordLabel: "Incident INC-42",
          recordUrl: "https://oneuptime.test/incidents/42",
          outcome: OnCallPolicyRunOutcome.Failed,
          outcomeDetail: "No escalation rules configured",
          ruleCount: 0,
          escalateAfterInMinutes: 5,
          repeatNumber: 0,
          repeatsAllowed: 0,
          paged: [],
          notPaged: [],
        },
      });

      jest
        .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
        .mockResolvedValue([]);

      const postEverywhereSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessages.postEverywhere
      > = jest
        .spyOn(WorkspaceLiveMessages, "postEverywhere")
        .mockResolvedValue([]);

      // Hold the incident while Created announcement is being sent.
      await WorkspaceCreatedMessageFirst.hold({ incidentId: INCIDENT_ID });

      try {
        await OnCallPolicyRunMessage.syncRun(EXEC_LOG_ID);
        // Must NOT have posted yet while incident is held.
        expect(postEverywhereSpy).not.toHaveBeenCalled();

        // Release hold (simulates Incident Created having been posted).
        await WorkspaceCreatedMessageFirst.postHeld({
          incidentId: INCIDENT_ID,
        });

        expect(readRunSpy).toHaveBeenCalledTimes(2);
        expect(postEverywhereSpy).toHaveBeenCalledTimes(1);
        expect(postEverywhereSpy.mock.calls[0]![0].updateKinds).toEqual([
          NotificationRuleUpdateKind.Paging,
        ]);
        expect(postEverywhereSpy.mock.calls[0]![0].broadcastInThread).toBe(
          true,
        );
      } finally {
        await WorkspaceCreatedMessageFirst.postHeld({
          incidentId: INCIDENT_ID,
        });
      }
    });

    test("WorkspaceLiveMessages.postAndKeep remembers parentMessageId and updateKept passes it to updateMessage and reposts", async () => {
      jest
        .spyOn(WorkspaceUtil, "postMessageToAllWorkspaceChannelsAsBot")
        .mockResolvedValue([
          {
            workspaceType: WorkspaceType.MicrosoftTeams,
            threads: [
              {
                channel: {
                  id: "19:abc@thread.tacv2",
                  name: "Incidents",
                  workspaceType: WorkspaceType.MicrosoftTeams,
                  teamId: "team-1",
                },
                threadId: "reply-run-1",
              },
            ],
            errors: [],
          },
        ]);

      let savedRow: WorkspaceLiveMessage | null = null;
      jest
        .spyOn(WorkspaceLiveMessageService, "create")
        .mockImplementation(
          async (
            args: Parameters<typeof WorkspaceLiveMessageService.create>[0],
          ) => {
            savedRow = args.data;
            savedRow.id = ObjectID.generate();
            return savedRow;
          },
        );

      const kept: WorkspaceLiveMessage | null =
        await WorkspaceLiveMessages.postAndKeep({
          projectId: PROJECT_ID,
          messageKey: WorkspaceLiveMessageKey.forOnCallPolicyRun(EXEC_LOG_ID),
          destination: {
            _type: "WorkspaceMessagePayload",
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: "team-1",
            channelNames: ["Incidents"],
            channelIds: [],
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: "Paging Alice",
              } as WorkspacePayloadMarkdown,
            ],
            replyToMessageIdByChannelId: {
              "19:abc@thread.tacv2": "root-card-1",
            },
          },
          messageData: { alarms: [] },
        });

      expect(kept).not.toBeNull();
      expect(kept!.messageData?.parentMessageId).toBe("root-card-1");

      // Now verify updateKept forwards parentMessageId to updateMessage.
      const auth: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
      auth.authToken = "teams-token";
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue(auth);
      const updateMsgSpy: jest.SpiedFunction<
        typeof MicrosoftTeamsUtil.updateMessage
      > = jest.spyOn(MicrosoftTeamsUtil, "updateMessage").mockResolvedValue();
      const updateOneSpy: jest.SpiedFunction<
        typeof WorkspaceLiveMessageService.updateOneById
      > = jest
        .spyOn(WorkspaceLiveMessageService, "updateOneById")
        .mockResolvedValue(1);

      await WorkspaceLiveMessages.updateKept({
        keptMessage: kept!,
        messageBlocks: [
          {
            _type: "WorkspacePayloadMarkdown",
            text: "Alice acknowledged",
          } as WorkspacePayloadMarkdown,
        ],
        messageData: {
          alarms: ["nobody-reached"],
        },
      });

      expect(updateMsgSpy).toHaveBeenCalledTimes(1);
      expect(updateMsgSpy.mock.calls[0]![0].location.parentMessageId).toBe(
        "root-card-1",
      );
      expect(updateMsgSpy.mock.calls[0]![0].messageId).toBe("reply-run-1");
      // Passing messageData without parentMessageId must preserve parentMessageId.
      expect(kept!.messageData?.parentMessageId).toBe("root-card-1");
      expect(kept!.messageData?.alarms).toEqual(["nobody-reached"]);
      expect(updateOneSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          data: expect.objectContaining({
            messageData: expect.objectContaining({
              parentMessageId: "root-card-1",
              alarms: ["nobody-reached"],
            }),
          }),
        }),
      );
    });
  });

  describe("service validation & Valkey JSON serialization", () => {
    test("WorkspaceNotificationRuleService rejects invalid thread/broadcast combinations on create", async () => {
      const invokeBeforeCreate: (
        rule: WorkspaceNotificationRule,
      ) => Promise<void> = async (
        rule: WorkspaceNotificationRule,
      ): Promise<void> => {
        await (
          WorkspaceNotificationRuleService as unknown as {
            onBeforeCreate: (arg: unknown) => Promise<unknown>;
          }
        ).onBeforeCreate({
          data: rule,
          props: { isRoot: true },
        });
      };

      // Valid Slack Incident rule with both flags.
      await expect(
        invokeBeforeCreate(
          makeRule({
            workspaceType: WorkspaceType.Slack,
            eventType: NotificationRuleEventType.Incident,
            rule: {
              shouldPostUpdatesInThread: true,
              shouldBroadcastKeyUpdatesInChannel: true,
            },
          }),
        ),
      ).resolves.toBeUndefined();

      // Valid Mattermost Incident rule with threading (no broadcast).
      await expect(
        invokeBeforeCreate(
          makeRule({
            workspaceType: WorkspaceType.Mattermost,
            eventType: NotificationRuleEventType.Incident,
            rule: {
              shouldPostUpdatesInThread: true,
            },
          }),
        ),
      ).resolves.toBeUndefined();

      // Invalid: broadcast on Mattermost.
      await expect(
        invokeBeforeCreate(
          makeRule({
            workspaceType: WorkspaceType.Mattermost,
            eventType: NotificationRuleEventType.Incident,
            rule: {
              shouldPostUpdatesInThread: true,
              shouldBroadcastKeyUpdatesInChannel: true,
            },
          }),
        ),
      ).rejects.toThrow(BadDataException);

      // Invalid: threading on Monitor rule.
      await expect(
        invokeBeforeCreate(
          makeRule({
            workspaceType: WorkspaceType.Slack,
            eventType: NotificationRuleEventType.Monitor,
            rule: {
              shouldPostUpdatesInThread: true,
            } as Partial<BaseNotificationRule>,
          }),
        ),
      ).rejects.toThrow(BadDataException);
    });

    test("WorkspaceMarkdownNotificationJSON round-trips broadcastInThread", () => {
      const json: JSONObject = WorkspaceMarkdownNotificationJSON.toJSON({
        projectId: PROJECT_ID,
        notificationFor: { incidentId: INCIDENT_ID },
        feedInfoInMarkdown: "Alarm: nobody acknowledged",
        workspaceNotification: {
          sendWorkspaceNotification: true,
          updateKinds: [NotificationRuleUpdateKind.Paging],
          broadcastInThread: true,
        },
      });

      const restored: WorkspaceMarkdownNotification =
        WorkspaceMarkdownNotificationJSON.fromJSON(json);
      expect(restored.workspaceNotification.broadcastInThread).toBe(true);
    });
  });
});
