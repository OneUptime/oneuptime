import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceMarkdownNotification,
  WorkspaceMarkdownNotificationOfMany,
} from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUtil from "../../../Server/Utils/Workspace/Workspace";
import { WorkspaceSendMessageResponse } from "../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceMessagePayload, {
  WorkspacePayloadMarkdown,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * MESSAGES ABOUT MANY RECORDS, EACH CHANNEL TOLD ONCE (#12330):
 * WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether.
 *
 * Each record's channels are worked out as for its own message; a channel
 * that hears of several records saying the same kind of thing, by one
 * author, gets one message about them; one that hears of one alone gets
 * that record's own message. Each record's Notification Logs list the
 * message that told each of its channels. What cannot be said with others
 * is posted alone, and what fails for one record or one channel leaves
 * the others told.
 *
 * Here the steps around the grouping are stubbed - each record's channels
 * (getMessageDestinationsWanting), the blocks, the post and the logs - to
 * see what is grouped and how; MonitorStatusChangesTogether drives the
 * real ones end to end.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-000000000001",
);
const ANA: ObjectID = new ObjectID("12330000-0000-4000-8000-0000000000c1");
const BEN: ObjectID = new ObjectID("12330000-0000-4000-8000-0000000000c2");

interface TestNotification extends WorkspaceMarkdownNotificationOfMany {
  name: string;
}

// Where each record's message goes, by workspace: its channels.
let channelsOf: Record<string, Partial<Record<WorkspaceType, Array<string>>>>;
let connectedTypes: Array<WorkspaceType>;
let posted: Array<Array<WorkspaceMessagePayload>>;
let logged: Array<{
  monitorId: string;
  channels: Array<string>;
  text: string;
  authorUserId: string | undefined;
}>;
let sentAlone: Array<string>;

function monitorIdOf(name: string): ObjectID {
  const n: number = Number(name.replace(/\D/g, "")) || 0;
  return new ObjectID(
    `12330000-0000-4000-a000-${n.toString().padStart(12, "0")}`,
  );
}

function nameOf(monitorId: ObjectID | undefined): string {
  return `M${Number(monitorId!.toString().split("-").pop())}`;
}

function entryOf(
  name: string,
  options?: {
    status?: string;
    author?: ObjectID;
    apiKeyName?: string;
    workspaceNotification?: Partial<
      WorkspaceMarkdownNotification["workspaceNotification"]
    >;
    notificationText?: string;
    markdownByWorkspaceType?: WorkspaceMarkdownNotification["markdownByWorkspaceType"];
  },
): TestNotification {
  return {
    name: name,
    sayTogetherAs: options?.status || "down",
    notification: {
      projectId: PROJECT_ID,
      notificationFor: { monitorId: monitorIdOf(name) },
      feedInfoInMarkdown: `${name} is ${options?.status || "down"}`,
      ...(options?.notificationText
        ? { notificationText: options.notificationText }
        : {}),
      ...(options?.markdownByWorkspaceType
        ? { markdownByWorkspaceType: options.markdownByWorkspaceType }
        : {}),
      workspaceNotification: {
        sendWorkspaceNotification: true,
        ...(options?.author ? { authorUserId: options.author } : {}),
        ...(options?.apiKeyName
          ? { authorApiKeyName: options.apiKeyName }
          : {}),
        ...(options?.workspaceNotification || {}),
      },
    },
  };
}

// What a channel that hears of several is sent: their names, in order.
function markdownOfMany(entries: Array<TestNotification>): string {
  return `${entries.length} are ${entries[0]!.sayTogetherAs}: ${entries
    .map((entry: TestNotification): string => {
      return entry.name;
    })
    .join(", ")}`;
}

async function sendTogether(entries: Array<TestNotification>): Promise<void> {
  await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether<TestNotification>(
    {
      projectId: PROJECT_ID,
      notifications: entries,
      getMarkdownOfMany: markdownOfMany,
    },
  );
}

// Each payload posted, as "<workspace>:<channels> <- <text>", in order.
function postsSent(): Array<string> {
  return posted.flat().map((payload: WorkspaceMessagePayload): string => {
    const text: string = payload.messageBlocks
      .map((block: unknown): string => {
        return (block as WorkspacePayloadMarkdown).text;
      })
      .join(" ");

    return `${payload.workspaceType}:${[...payload.channelNames].join(",")} <- ${text}`;
  });
}

beforeEach(() => {
  channelsOf = {};
  connectedTypes = [WorkspaceType.Slack];
  posted = [];
  logged = [];
  sentAlone = [];

  jest
    .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
    .mockImplementation((async (): Promise<
      Array<WorkspaceProjectAuthToken>
    > => {
      return connectedTypes.map(
        (workspaceType: WorkspaceType): WorkspaceProjectAuthToken => {
          const auth: WorkspaceProjectAuthToken =
            new WorkspaceProjectAuthToken();
          auth.projectId = PROJECT_ID;
          auth.workspaceType = workspaceType;
          auth.authToken = `token-${workspaceType}`;
          auth.workspaceProjectId = `team-${workspaceType}`;
          auth.miscData = {} as never;
          return auth;
        },
      );
    }) as never);

  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "createChannelsForRulesThatNowMatch",
    )
    .mockResolvedValue([]);

  jest
    .spyOn(WorkspaceNotificationRuleService, "getMessageDestinationsWanting")
    .mockImplementation((async (data: {
      notificationFor: { monitorId: ObjectID };
      workspaceType: WorkspaceType;
    }): Promise<Array<WorkspaceMessagePayload>> => {
      const name: string = nameOf(data.notificationFor.monitorId);
      const channels: Array<string> =
        channelsOf[name]?.[data.workspaceType] || [];

      if (channels.includes("!throw")) {
        throw new Error(`could not read where ${name}'s message goes`);
      }

      return channels.map((channel: string): WorkspaceMessagePayload => {
        return {
          _type: "WorkspaceMessagePayload",
          workspaceType: data.workspaceType,
          channelNames: [channel],
          channelIds: [],
          messageBlocks: [],
        };
      });
    }) as never);

  jest
    .spyOn(WorkspaceUtil, "getMessageBlocksByMarkdown")
    .mockImplementation((async (data: {
      markdown: string;
      userId?: ObjectID;
      apiKeyName?: string;
      workspaceTypes: Array<WorkspaceType>;
    }): Promise<Array<MessageBlocksByWorkspaceType>> => {
      if (data.markdown.includes("!blocks-fail")) {
        throw new Error("could not write the blocks");
      }

      const lead: string = data.userId
        ? `${nameOfPerson(data.userId)} says `
        : data.apiKeyName
          ? `${data.apiKeyName} says `
          : "";

      return data.workspaceTypes.map(
        (workspaceType: WorkspaceType): MessageBlocksByWorkspaceType => {
          return {
            workspaceType: workspaceType,
            messageBlocks: [
              {
                _type: "WorkspacePayloadMarkdown",
                text: `${lead}${data.markdown}`,
              } as WorkspacePayloadMarkdown,
            ],
          };
        },
      );
    }) as never);

  jest
    .spyOn(WorkspaceUtil, "postMessageToAllWorkspaceChannelsAsBot")
    .mockImplementation((async (data: {
      messagePayloadsByWorkspace: Array<WorkspaceMessagePayload>;
    }): Promise<Array<WorkspaceSendMessageResponse>> => {
      posted.push(data.messagePayloadsByWorkspace);

      return data.messagePayloadsByWorkspace.map(
        (payload: WorkspaceMessagePayload): WorkspaceSendMessageResponse => {
          return {
            workspaceType: payload.workspaceType,
            threads: payload.channelNames.map((channel: string) => {
              return {
                channel: {
                  id: channel,
                  name: channel,
                  workspaceType: payload.workspaceType,
                },
                threadId: `thread-${channel}`,
              };
            }),
          };
        },
      );
    }) as never);

  jest
    .spyOn(WorkspaceNotificationRuleService, "logSendResponses")
    .mockImplementation((async (data: {
      notificationFor: { monitorId: ObjectID };
      responses: Array<WorkspaceSendMessageResponse>;
      messageBlocksByWorkspaceTypes: Array<MessageBlocksByWorkspaceType>;
      authorUserId?: ObjectID;
    }): Promise<void> => {
      logged.push({
        monitorId: nameOf(data.notificationFor.monitorId),
        channels: data.responses.flatMap(
          (response: WorkspaceSendMessageResponse): Array<string> => {
            return response.threads.map(
              (thread: { channel: { name: string } }): string => {
                return `${response.workspaceType}:${thread.channel.name}`;
              },
            );
          },
        ),
        text: data.messageBlocksByWorkspaceTypes
          .flatMap((blocks: MessageBlocksByWorkspaceType) => {
            return blocks.messageBlocks.map((block: unknown): string => {
              return (block as WorkspacePayloadMarkdown).text;
            });
          })
          .join(" "),
        authorUserId: data.authorUserId?.toString(),
      });
    }) as never);

  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "sendWorkspaceMarkdownNotification",
    )
    .mockImplementation((async (
      notification: WorkspaceMarkdownNotification,
    ): Promise<void> => {
      sentAlone.push(nameOf(notification.notificationFor.monitorId));
    }) as never);

  jest.spyOn(WorkspaceCreatedMessageFirst, "keep").mockResolvedValue(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function nameOfPerson(userId: ObjectID): string {
  return userId.toString() === ANA.toString() ? "Ana" : "Ben";
}

describe("sendWorkspaceMarkdownNotificationsTogether", () => {
  test("a channel that hears of several is sent one message about them; one that hears of one, that record's own", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops", "m1-own"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops", "team-a"] },
    };

    await sendTogether([entryOf("M1"), entryOf("M2"), entryOf("M3")]);

    // All posted at once, in the order each channel first heard of one.
    expect(posted).toHaveLength(1);
    expect(postsSent()).toEqual([
      "Slack:ops <- 3 are down: M1, M2, M3",
      "Slack:m1-own <- M1 is down",
      "Slack:team-a <- M3 is down",
    ]);
  });

  test("each record's Notification Logs list each channel it was told in, with the message that told it", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops", "m1-own"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
    };

    await sendTogether([
      entryOf("M1", { author: ANA }),
      entryOf("M2", { author: ANA }),
    ]);

    expect(logged).toEqual([
      {
        monitorId: "M1",
        channels: ["Slack:ops"],
        text: "Ana says 2 are down: M1, M2",
        authorUserId: ANA.toString(),
      },
      {
        monitorId: "M2",
        channels: ["Slack:ops"],
        text: "Ana says 2 are down: M1, M2",
        authorUserId: ANA.toString(),
      },
      {
        monitorId: "M1",
        channels: ["Slack:m1-own"],
        text: "Ana says M1 is down",
        authorUserId: ANA.toString(),
      },
    ]);
  });

  test("records that say different things, in one channel, are told one message for each", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
    };

    await sendTogether([
      entryOf("M1", { status: "down" }),
      entryOf("M2", { status: "up" }),
      entryOf("M3", { status: "down" }),
    ]);

    expect(postsSent()).toEqual([
      "Slack:ops <- 2 are down: M1, M3",
      "Slack:ops <- M2 is up",
    ]);
  });

  test("each author leads their own message: never one person's name on another's change", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
      M4: { [WorkspaceType.Slack]: ["ops"] },
      M5: { [WorkspaceType.Slack]: ["ops"] },
    };

    await sendTogether([
      entryOf("M1", { author: ANA }),
      entryOf("M2", { author: BEN }),
      entryOf("M3", { author: ANA }),
      entryOf("M4", { apiKeyName: "Terraform" }),
      entryOf("M5"),
    ]);

    expect(postsSent()).toEqual([
      "Slack:ops <- Ana says 2 are down: M1, M3",
      "Slack:ops <- Ben says M2 is down",
      "Slack:ops <- Terraform says M4 is down",
      "Slack:ops <- M5 is down",
    ]);
  });

  test("each workspace is sent its own message, of the records it hears of", async () => {
    connectedTypes = [WorkspaceType.Slack, WorkspaceType.MicrosoftTeams];
    channelsOf = {
      M1: {
        [WorkspaceType.Slack]: ["ops"],
        [WorkspaceType.MicrosoftTeams]: ["Ops"],
      },
      M2: {
        [WorkspaceType.Slack]: ["ops"],
        [WorkspaceType.MicrosoftTeams]: ["Ops"],
      },
      M3: { [WorkspaceType.MicrosoftTeams]: ["Ops"] },
    };

    await sendTogether([entryOf("M1"), entryOf("M2"), entryOf("M3")]);

    expect(postsSent()).toEqual([
      "Slack:ops <- 2 are down: M1, M2",
      "MicrosoftTeams:Ops <- 3 are down: M1, M2, M3",
    ]);
    expect(
      WorkspaceUtil.getMessageBlocksByMarkdown as jest.Mock,
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        workspaceTypes: [WorkspaceType.MicrosoftTeams],
      }),
    );
  });

  test("what the notification shows: a record's own text alone, the start of the message about several", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops", "m1-own"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
    };

    await sendTogether([
      entryOf("M1", { notificationText: "M1 went down" }),
      entryOf("M2", { notificationText: "M2 went down" }),
    ]);

    const [ops, own] = posted[0]!;

    expect(own!.text).toBe("M1 went down");
    expect(ops!.text).toContain("2 are down");
  });

  test("a message that is more than one line said the same way everywhere is posted alone, as it always was", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
    };

    const cannotBeSaidTogether: Array<TestNotification> = [
      entryOf("M2", {
        workspaceNotification: {
          updateKinds: [NotificationRuleUpdateKind.StateChanges],
        },
      }),
      entryOf("M3", {
        markdownByWorkspaceType: { [WorkspaceType.Slack]: "M3 for Slack" },
      }),
      entryOf("M4", { workspaceNotification: { keepPostsAs: "live" } }),
      entryOf("M5", { workspaceNotification: { announcesRecord: true } }),
      entryOf("M6", { workspaceNotification: { mentioning: true } }),
      entryOf("M7", {
        workspaceNotification: {
          onPosted: (): void => {},
        },
      }),
      entryOf("M8", {
        workspaceNotification: {
          appendMessageBlocks: [
            { workspaceType: WorkspaceType.Slack, messageBlocks: [] },
          ],
        },
      }),
      // Its own channels only (#12682): never a channel it shares.
      entryOf("M9", { workspaceNotification: { onlyRecordChannels: true } }),
    ];

    await sendTogether([entryOf("M1"), ...cannotBeSaidTogether]);

    expect(sentAlone).toEqual(["M2", "M3", "M4", "M5", "M6", "M7", "M8", "M9"]);
    expect(postsSent()).toEqual(["Slack:ops <- M1 is down"]);
  });

  test("a record whose messages wait for its Created message is kept for it, and the others are told without it", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
    };

    const kept: Array<string> = [];

    jest
      .spyOn(WorkspaceCreatedMessageFirst, "keep")
      .mockImplementation((async (data: {
        record: { monitorId: ObjectID };
      }): Promise<boolean> => {
        if (nameOf(data.record.monitorId) === "M2") {
          kept.push("M2");
          return true;
        }

        return false;
      }) as never);

    await sendTogether([entryOf("M1"), entryOf("M2"), entryOf("M3")]);

    expect(kept).toEqual(["M2"]);
    expect(postsSent()).toEqual(["Slack:ops <- 2 are down: M1, M3"]);
  });

  test("a project with no workspace connected is sent nothing, and nothing is read for its records", async () => {
    connectedTypes = [];
    channelsOf = { M1: { [WorkspaceType.Slack]: ["ops"] } };

    await sendTogether([entryOf("M1"), entryOf("M2")]);

    expect(posted).toHaveLength(0);
    expect(
      WorkspaceNotificationRuleService.getMessageDestinationsWanting as jest.Mock,
    ).not.toHaveBeenCalled();
  });

  test("records with no channel to tell are sent nothing", async () => {
    await sendTogether([entryOf("M1"), entryOf("M2")]);

    expect(posted).toHaveLength(0);
    expect(logged).toHaveLength(0);
  });

  test("a record whose channels cannot be read is left out; the others are still told", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops"] },
      M2: { [WorkspaceType.Slack]: ["!throw"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
    };

    await sendTogether([entryOf("M1"), entryOf("M2"), entryOf("M3")]);

    expect(postsSent()).toEqual(["Slack:ops <- 2 are down: M1, M3"]);
  });

  test("a message that cannot be written leaves the others posted, and each logged by its own answer", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["broken"] },
      M2: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
    };

    const broken: TestNotification = entryOf("M1");
    broken.notification.feedInfoInMarkdown = "M1 !blocks-fail";

    await sendTogether([broken, entryOf("M2"), entryOf("M3")]);

    expect(postsSent()).toEqual(["Slack:ops <- 2 are down: M2, M3"]);
    expect(
      logged.map((row: { monitorId: string; channels: Array<string> }) => {
        return `${row.monitorId}@${row.channels.join(",")}`;
      }),
    ).toEqual(["M2@Slack:ops", "M3@Slack:ops"]);
  });

  test("a post that fails is logged as an error, never thrown", async () => {
    channelsOf = { M1: { [WorkspaceType.Slack]: ["ops"] } };

    jest
      .spyOn(WorkspaceUtil, "postMessageToAllWorkspaceChannelsAsBot")
      .mockRejectedValue(new Error("Slack is down"));

    await expect(sendTogether([entryOf("M1")])).resolves.toBeUndefined();
    expect(logged).toHaveLength(0);
  });

  test("a record whose message cannot be sent alone does not stop the others", async () => {
    channelsOf = {
      M1: { [WorkspaceType.Slack]: ["ops"] },
      M3: { [WorkspaceType.Slack]: ["ops"] },
    };

    jest
      .spyOn(
        WorkspaceNotificationRuleService,
        "sendWorkspaceMarkdownNotification",
      )
      .mockRejectedValue(new Error("could not post"));

    await sendTogether([
      entryOf("M1"),
      entryOf("M2", { workspaceNotification: { keepPostsAs: "live" } }),
      entryOf("M3"),
    ]);

    expect(postsSent()).toEqual(["Slack:ops <- 2 are down: M1, M3"]);
  });

  test("the channels a rule opens for a record are opened before its message goes", async () => {
    channelsOf = { M1: { [WorkspaceType.Slack]: ["ops"] } };

    await sendTogether([entryOf("M1")]);

    const opened: jest.Mock =
      WorkspaceNotificationRuleService.createChannelsForRulesThatNowMatch as jest.Mock;
    const read: jest.Mock =
      WorkspaceNotificationRuleService.getMessageDestinationsWanting as jest.Mock;

    expect(opened).toHaveBeenCalledTimes(1);
    expect(opened.mock.invocationCallOrder[0]!).toBeLessThan(
      read.mock.invocationCallOrder[0]!,
    );
  });
});
