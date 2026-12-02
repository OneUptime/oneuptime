import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import DatabaseConfig from "../../../../../../Server/DatabaseConfig";
import AlertService from "../../../../../../Server/Services/AlertService";
import MicrosoftTeamsUtil from "../../../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackActionType from "../../../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import SlackAlertMessages from "../../../../../../Server/Utils/Workspace/Slack/Messages/Alert";
import SlackUtil from "../../../../../../Server/Utils/Workspace/Slack/Slack";
import { SLACK_OVERFLOW_MENU_ACTION_ID } from "../../../../../../Server/Utils/Workspace/Slack/SlackOverflowMenu";
import Hostname from "../../../../../../Types/API/Hostname";
import Protocol from "../../../../../../Types/API/Protocol";
import BadDataException from "../../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import {
  SLACK_OVERFLOW_MENU_MAX_ITEMS,
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
} from "../../../../../../Types/Workspace/WorkspaceMessagePayload";

const getButtons: (
  blocks: Array<WorkspaceMessageBlock>,
) => Array<WorkspaceMessagePayloadButton> = (
  blocks: Array<WorkspaceMessageBlock>,
): Array<WorkspaceMessagePayloadButton> => {
  return (blocks[1] as WorkspacePayloadButtons).buttons;
};

const getMenu: (
  blocks: Array<WorkspaceMessageBlock>,
) => Array<WorkspaceMessagePayloadButton> = (
  blocks: Array<WorkspaceMessageBlock>,
): Array<WorkspaceMessagePayloadButton> => {
  return (blocks[1] as WorkspacePayloadButtons).menuButtons || [];
};

describe("SlackAlertMessages.getAlertCreateMessageBlocks", () => {
  const projectId: ObjectID = ObjectID.generate();
  const alertId: ObjectID = ObjectID.generate();

  beforeEach(() => {
    jest
      .spyOn(DatabaseConfig, "getHost")
      .mockResolvedValue(new Hostname("oneuptime.test"));
    jest
      .spyOn(DatabaseConfig, "getHttpProtocol")
      .mockResolvedValue(Protocol.HTTPS);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns a divider followed by a single buttons block", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      });

    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toEqual({ _type: "WorkspacePayloadDivider" });
    expect(blocks[1]!._type).toBe("WorkspacePayloadButtons");
  });

  test("puts top responder actions first with Acknowledge primary and secondary actions in overflow menu", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      });
    const buttons: Array<WorkspaceMessagePayloadButton> = getButtons(blocks);
    const menu: Array<WorkspaceMessagePayloadButton> = getMenu(blocks);

    expect(
      buttons.map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, button.title, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [SlackActionType.AcknowledgeAlert, "👀 Acknowledge Alert", true],
      [SlackActionType.ResolveAlert, "✅ Resolve Alert", false],
      [SlackActionType.ViewAddAlertNote, "📄 Add Note", false],
      [SlackActionType.ViewAlert, "🔗 View Alert", false],
    ]);

    expect(
      menu.map((item: WorkspaceMessagePayloadButton) => {
        return [item.actionId, item.title];
      }),
    ).toEqual([
      [
        SlackActionType.ViewExecuteAlertOnCallPolicy,
        "📞 Execute On-Call Policy",
      ],
      [SlackActionType.ViewChangeAlertState, "➡️ Change Alert State"],
    ]);

    expect(menu.length).toBeGreaterThanOrEqual(2);
    expect(menu.length).toBeLessThanOrEqual(SLACK_OVERFLOW_MENU_MAX_ITEMS);
  });

  test("renders Slack style: primary and overflow menu, and Teams style: positive with secondary overflow", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      });

    const slackBlocks: Array<JSONObject> =
      SlackUtil.getBlocksFromWorkspaceMessagePayload({
        messageBlocks: blocks,
      });
    const elements: Array<JSONObject> = (slackBlocks[1] as JSONObject)[
      "elements"
    ] as Array<JSONObject>;

    expect(elements[0]!["style"]).toBe("primary");
    expect(elements[1]!["style"]).toBeUndefined();
    expect(elements[4]).toEqual({
      type: "overflow",
      action_id: SLACK_OVERFLOW_MENU_ACTION_ID,
      options: [
        {
          text: {
            type: "plain_text",
            text: "📞 Execute On-Call Policy",
            emoji: true,
          },
          value: `${SlackActionType.ViewExecuteAlertOnCallPolicy}:${alertId.toString()}`,
        },
        {
          text: {
            type: "plain_text",
            text: "➡️ Change Alert State",
            emoji: true,
          },
          value: `${SlackActionType.ViewChangeAlertState}:${alertId.toString()}`,
        },
      ],
    });

    const teamsCard: JSONObject =
      MicrosoftTeamsUtil.buildAdaptiveCardFromMessageBlocks({
        messageBlocks: blocks,
      });
    const actions: Array<JSONObject> = teamsCard[
      "actions"
    ] as Array<JSONObject>;

    expect(actions[0]!["style"]).toBe("positive");
    expect(actions[1]!["style"]).toBeUndefined();
    expect(actions[4]!["mode"]).toBe("secondary");
    expect(actions[5]!["mode"]).toBe("secondary");
  });

  test("promotes Resolve to primary when acknowledged and hides Acknowledge/Resolve when resolved", async () => {
    const ackBlocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
        state: { isAcknowledged: true, isResolved: false },
      });

    expect(
      getButtons(ackBlocks).map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [SlackActionType.ResolveAlert, true],
      [SlackActionType.ViewAddAlertNote, false],
      [SlackActionType.ViewAlert, false],
    ]);

    const resolvedBlocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
        state: { isAcknowledged: true, isResolved: true },
      });

    expect(
      getButtons(resolvedBlocks).map(
        (button: WorkspaceMessagePayloadButton) => {
          return [button.actionId, Boolean(button.isPrimary)];
        },
      ),
    ).toEqual([
      [SlackActionType.ViewAddAlertNote, false],
      [SlackActionType.ViewAlert, false],
    ]);
  });

  test("every button and menu item carries the alert id as its value", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      });
    const allButtons: Array<WorkspaceMessagePayloadButton> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ];

    expect(allButtons).toHaveLength(6);

    for (const button of allButtons) {
      expect(button._type).toBe("WorkspaceMessagePayloadButton");
      expect(button.value).toBe(alertId.toString());
      expect(button.value).not.toBe(projectId.toString());
    }
  });

  test("only the view button links to the alert page in the dashboard", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      });
    const allButtons: Array<WorkspaceMessagePayloadButton> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ];
    const view: WorkspaceMessagePayloadButton | undefined = allButtons.find(
      (button: WorkspaceMessagePayloadButton) => {
        return button.actionId === SlackActionType.ViewAlert;
      },
    );

    expect(view?.url?.toString()).toBe(
      `https://oneuptime.test/dashboard/${projectId.toString()}/alerts/${alertId.toString()}`,
    );

    for (const button of allButtons) {
      if (button.actionId !== SlackActionType.ViewAlert) {
        expect(button.url).toBeUndefined();
      }
    }
  });

  test("asks AlertService for the link with the project and alert ids", async () => {
    const linkSpy: jest.SpiedFunction<
      typeof AlertService.getAlertLinkInDashboard
    > = jest.spyOn(AlertService, "getAlertLinkInDashboard");

    await SlackAlertMessages.getAlertCreateMessageBlocks({
      alertId,
      projectId,
    });

    expect(linkSpy).toHaveBeenCalledTimes(1);
    expect(linkSpy).toHaveBeenCalledWith(projectId, alertId);
  });

  test("throws BadDataException when the alert id is missing", async () => {
    const linkSpy: jest.SpiedFunction<
      typeof AlertService.getAlertLinkInDashboard
    > = jest.spyOn(AlertService, "getAlertLinkInDashboard");

    await expect(
      SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId: undefined as unknown as ObjectID,
        projectId,
      }),
    ).rejects.toThrow(new BadDataException("Alert ID is required"));

    expect(linkSpy).not.toHaveBeenCalled();
  });

  test("throws when the project id is missing (no dashboard link can be built)", async () => {
    await expect(
      SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId: undefined as unknown as ObjectID,
      }),
    ).rejects.toThrow();
  });

  test("propagates a failure while building the dashboard link", async () => {
    jest
      .spyOn(AlertService, "getAlertLinkInDashboard")
      .mockRejectedValue(new Error("dashboard url unavailable"));

    await expect(
      SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      }),
    ).rejects.toThrow("dashboard url unavailable");
  });

  test("builds a fresh block list for each alert", async () => {
    const otherId: ObjectID = ObjectID.generate();

    const first: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId,
        projectId,
      });
    const second: Array<WorkspaceMessageBlock> =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId: otherId,
        projectId,
      });

    expect(first).not.toBe(second);
    expect(getButtons(first)[0]!.value).toBe(alertId.toString());
    expect(getButtons(second)[0]!.value).toBe(otherId.toString());
    expect(getButtons(second)[3]!.url?.toString()).toContain(
      `/alerts/${otherId.toString()}`,
    );
  });
});
