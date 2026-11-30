import WorkspaceNotificationLogService from "../../../../Server/Services/WorkspaceNotificationLogService";
import { NotificationRuleUpdateKind } from "../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import WorkspaceRuleWorld, { makeRule } from "./WorkspaceRuleWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A FAILED LOG WRITE AFTER POSTING MUST NOT MAKE THE SEND LOOK FAILED (#9094).
 *
 * WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification writes
 * Notification Logs rows after the workspace messages have already gone out.
 * Making logSendResponses best effort ensures callers see the send as
 * resolved rather than falling back and posting a duplicate line.
 */

const CHANNEL_ID: string = "C0ONCALL";

let world: WorkspaceRuleWorld;

beforeEach(() => {
  world = new WorkspaceRuleWorld();
  world.install();
  world.addSlackChannel({ id: CHANNEL_ID, name: "on-call" });
  world.rules = [
    makeRule({
      name: "Post to on-call",
      createsChannel: false,
      existingChannels: "on-call",
      updatesToPost: [NotificationRuleUpdateKind.StateChanges],
    }),
  ];
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("sendWorkspaceMarkdownNotification keeps a post resolved when logging fails (#9094)", () => {
  test("REGRESSION: a database error in logSendResponses after the post went out does not reject the send", async () => {
    jest
      .spyOn(WorkspaceNotificationLogService, "create")
      .mockRejectedValue(new Error("database write failed"));

    await expect(
      world.postAboutIncident("👀 Changed state to Acknowledged", [
        NotificationRuleUpdateKind.StateChanges,
      ]),
    ).resolves.toBeUndefined();

    // The message went out to Slack once and was not retried or lost.
    expect(world.slackMessagesIn(CHANNEL_ID)).toHaveLength(1);
    expect(world.slackMessagesIn(CHANNEL_ID)[0]).toContain(
      "Changed state to Acknowledged",
    );
  });
});
