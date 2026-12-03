import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import DatabaseConfig from "../../../../../../Server/DatabaseConfig";
import IncidentEpisodeService from "../../../../../../Server/Services/IncidentEpisodeService";
import SlackActionType from "../../../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import SlackIncidentEpisodeMessages from "../../../../../../Server/Utils/Workspace/Slack/Messages/IncidentEpisode";
import Hostname from "../../../../../../Types/API/Hostname";
import Protocol from "../../../../../../Types/API/Protocol";
import BadDataException from "../../../../../../Types/Exception/BadDataException";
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

describe("SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks", () => {
  const projectId: ObjectID = ObjectID.generate();
  const incidentEpisodeId: ObjectID = ObjectID.generate();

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
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
      });

    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toEqual({ _type: "WorkspacePayloadDivider" });
    expect(blocks[1]!._type).toBe("WorkspacePayloadButtons");
  });

  test("puts top responder actions first with Acknowledge primary and secondary actions in overflow menu", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
      });
    const buttons: Array<WorkspaceMessagePayloadButton> = getButtons(blocks);
    const menu: Array<WorkspaceMessagePayloadButton> = getMenu(blocks);

    expect(
      buttons.map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, button.title, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [
        SlackActionType.AcknowledgeIncidentEpisode,
        "👀 Acknowledge Episode",
        true,
      ],
      [SlackActionType.ResolveIncidentEpisode, "✅ Resolve Episode", false],
      [SlackActionType.ViewAddIncidentEpisodeNote, "📄 Add Note", false],
      [SlackActionType.ViewIncidentEpisode, "🔗 View Episode", false],
    ]);

    expect(
      menu.map((item: WorkspaceMessagePayloadButton) => {
        return [item.actionId, item.title];
      }),
    ).toEqual([
      [
        SlackActionType.ViewExecuteIncidentEpisodeOnCallPolicy,
        "📞 Execute On-Call Policy",
      ],
      [
        SlackActionType.ViewChangeIncidentEpisodeState,
        "➡️ Change Episode State",
      ],
    ]);

    expect(menu.length).toBeGreaterThanOrEqual(2);
    expect(menu.length).toBeLessThanOrEqual(SLACK_OVERFLOW_MENU_MAX_ITEMS);
  });

  test("promotes Resolve to primary when acknowledged and hides Acknowledge/Resolve when resolved", async () => {
    const ackBlocks: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
        state: { isAcknowledged: true, isResolved: false },
      });

    expect(
      getButtons(ackBlocks).map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [SlackActionType.ResolveIncidentEpisode, true],
      [SlackActionType.ViewAddIncidentEpisodeNote, false],
      [SlackActionType.ViewIncidentEpisode, false],
    ]);

    const resolvedBlocks: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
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
      [SlackActionType.ViewAddIncidentEpisodeNote, false],
      [SlackActionType.ViewIncidentEpisode, false],
    ]);
  });

  test("every button and menu item carries the incident episode id as its value", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
      });
    const allButtons: Array<WorkspaceMessagePayloadButton> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ];

    expect(allButtons).toHaveLength(6);

    for (const button of allButtons) {
      expect(button._type).toBe("WorkspaceMessagePayloadButton");
      expect(button.value).toBe(incidentEpisodeId.toString());
      expect(button.value).not.toBe(projectId.toString());
    }
  });

  test("only the view button links to the incident episode page in the dashboard", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
      });
    const allButtons: Array<WorkspaceMessagePayloadButton> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ];
    const view: WorkspaceMessagePayloadButton | undefined = allButtons.find(
      (button: WorkspaceMessagePayloadButton) => {
        return button.actionId === SlackActionType.ViewIncidentEpisode;
      },
    );

    expect(view?.url?.toString()).toBe(
      `https://oneuptime.test/dashboard/${projectId.toString()}/incidents/episodes/${incidentEpisodeId.toString()}`,
    );

    for (const button of allButtons) {
      if (button.actionId !== SlackActionType.ViewIncidentEpisode) {
        expect(button.url).toBeUndefined();
      }
    }
  });

  test("asks IncidentEpisodeService for the link with the project and incident episode ids", async () => {
    const linkSpy: jest.SpiedFunction<
      typeof IncidentEpisodeService.getEpisodeLinkInDashboard
    > = jest.spyOn(IncidentEpisodeService, "getEpisodeLinkInDashboard");

    await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
      incidentEpisodeId,
      projectId,
    });

    expect(linkSpy).toHaveBeenCalledTimes(1);
    expect(linkSpy).toHaveBeenCalledWith(projectId, incidentEpisodeId);
  });

  test("throws BadDataException when the incident episode id is missing", async () => {
    const linkSpy: jest.SpiedFunction<
      typeof IncidentEpisodeService.getEpisodeLinkInDashboard
    > = jest.spyOn(IncidentEpisodeService, "getEpisodeLinkInDashboard");

    await expect(
      SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId: undefined as unknown as ObjectID,
        projectId,
      }),
    ).rejects.toThrow(new BadDataException("Incident Episode ID is required"));

    expect(linkSpy).not.toHaveBeenCalled();
  });

  test("throws when the project id is missing (no dashboard link can be built)", async () => {
    await expect(
      SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId: undefined as unknown as ObjectID,
      }),
    ).rejects.toThrow();
  });

  test("propagates a failure while building the dashboard link", async () => {
    jest
      .spyOn(IncidentEpisodeService, "getEpisodeLinkInDashboard")
      .mockRejectedValue(new Error("dashboard url unavailable"));

    await expect(
      SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
      }),
    ).rejects.toThrow("dashboard url unavailable");
  });

  test("builds a fresh block list for each incident episode", async () => {
    const otherId: ObjectID = ObjectID.generate();

    const first: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId,
        projectId,
      });
    const second: Array<WorkspaceMessageBlock> =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId: otherId,
        projectId,
      });

    expect(first).not.toBe(second);
    expect(getButtons(first)[0]!.value).toBe(incidentEpisodeId.toString());
    expect(getButtons(second)[0]!.value).toBe(otherId.toString());
    expect(getButtons(second)[3]!.url?.toString()).toContain(
      `/incidents/episodes/${otherId.toString()}`,
    );
  });
});
