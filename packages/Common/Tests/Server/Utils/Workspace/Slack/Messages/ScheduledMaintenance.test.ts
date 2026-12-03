import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import DatabaseConfig from "../../../../../../Server/DatabaseConfig";
import ScheduledMaintenanceService from "../../../../../../Server/Services/ScheduledMaintenanceService";
import SlackActionType from "../../../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import SlackScheduledMaintenanceMessages from "../../../../../../Server/Utils/Workspace/Slack/Messages/ScheduledMaintenance";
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

describe("SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks", () => {
  const projectId: ObjectID = ObjectID.generate();
  const scheduledMaintenanceId: ObjectID = ObjectID.generate();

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
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      );

    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toEqual({ _type: "WorkspacePayloadDivider" });
    expect(blocks[1]!._type).toBe("WorkspacePayloadButtons");
  });

  test("puts primary lifecycle actions first with Mark as Ongoing primary and secondary actions in a valid overflow menu", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      );
    const buttons: Array<WorkspaceMessagePayloadButton> = getButtons(blocks);
    const menu: Array<WorkspaceMessagePayloadButton> = getMenu(blocks);

    expect(
      buttons.map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, button.title, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [
        SlackActionType.MarkScheduledMaintenanceAsOngoing,
        "⌛ Mark as Ongoing",
        true,
      ],
      [
        SlackActionType.MarkScheduledMaintenanceAsComplete,
        "✅ Mark as Completed",
        false,
      ],
      [SlackActionType.ViewScheduledMaintenance, "🔗 View Event", false],
    ]);

    expect(
      menu.map((item: WorkspaceMessagePayloadButton) => {
        return [item.actionId, item.title];
      }),
    ).toEqual([
      [SlackActionType.ViewAddScheduledMaintenanceNote, "📄 Add Note"],
      [SlackActionType.ViewChangeScheduledMaintenanceState, "➡️ Change State"],
    ]);

    expect(menu.length).toBeGreaterThanOrEqual(2);
    expect(menu.length).toBeLessThanOrEqual(SLACK_OVERFLOW_MENU_MAX_ITEMS);
  });

  test("promotes Mark as Completed to primary when ongoing and hides lifecycle buttons when ended", async () => {
    const ongoingBlocks: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
          state: { isOngoing: true, isEnded: false },
        },
      );

    expect(
      getButtons(ongoingBlocks).map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [SlackActionType.MarkScheduledMaintenanceAsComplete, true],
      [SlackActionType.ViewScheduledMaintenance, false],
    ]);

    const endedBlocks: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
          state: { isOngoing: false, isEnded: true },
        },
      );

    expect(
      getButtons(endedBlocks).map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, Boolean(button.isPrimary)];
      }),
    ).toEqual([[SlackActionType.ViewScheduledMaintenance, false]]);
  });

  test("every button and menu item carries the scheduled maintenance id as its value", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      );
    const allButtons: Array<WorkspaceMessagePayloadButton> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ];

    expect(allButtons).toHaveLength(5);

    for (const button of allButtons) {
      expect(button._type).toBe("WorkspaceMessagePayloadButton");
      expect(button.value).toBe(scheduledMaintenanceId.toString());
      expect(button.value).not.toBe(projectId.toString());
    }
  });

  test("only the view button links to the scheduled maintenance page in the dashboard", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      );
    const allButtons: Array<WorkspaceMessagePayloadButton> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ];
    const view: WorkspaceMessagePayloadButton | undefined = allButtons.find(
      (button: WorkspaceMessagePayloadButton) => {
        return button.actionId === SlackActionType.ViewScheduledMaintenance;
      },
    );

    expect(view?.url?.toString()).toBe(
      `https://oneuptime.test/dashboard/${projectId.toString()}/scheduled-maintenance-events/${scheduledMaintenanceId.toString()}`,
    );

    for (const button of allButtons) {
      if (button.actionId !== SlackActionType.ViewScheduledMaintenance) {
        expect(button.url).toBeUndefined();
      }
    }
  });

  test("asks ScheduledMaintenanceService for the link with the project and scheduled maintenance ids", async () => {
    const linkSpy: jest.SpiedFunction<
      typeof ScheduledMaintenanceService.getScheduledMaintenanceLinkInDashboard
    > = jest.spyOn(
      ScheduledMaintenanceService,
      "getScheduledMaintenanceLinkInDashboard",
    );

    await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
      {
        scheduledMaintenanceId,
        projectId,
      },
    );

    expect(linkSpy).toHaveBeenCalledTimes(1);
    expect(linkSpy).toHaveBeenCalledWith(projectId, scheduledMaintenanceId);
  });

  test("throws BadDataException when the scheduled maintenance id is missing", async () => {
    const linkSpy: jest.SpiedFunction<
      typeof ScheduledMaintenanceService.getScheduledMaintenanceLinkInDashboard
    > = jest.spyOn(
      ScheduledMaintenanceService,
      "getScheduledMaintenanceLinkInDashboard",
    );

    await expect(
      SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId: undefined as unknown as ObjectID,
          projectId,
        },
      ),
    ).rejects.toThrow(
      new BadDataException("ScheduledMaintenance ID is required"),
    );

    expect(linkSpy).not.toHaveBeenCalled();
  });

  test("throws BadDataException when the project id is missing", async () => {
    await expect(
      SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId: undefined as unknown as ObjectID,
        },
      ),
    ).rejects.toThrow(new BadDataException("projectId is required"));
  });

  test("propagates a failure while building the dashboard link", async () => {
    jest
      .spyOn(
        ScheduledMaintenanceService,
        "getScheduledMaintenanceLinkInDashboard",
      )
      .mockRejectedValue(new Error("dashboard url unavailable"));

    await expect(
      SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      ),
    ).rejects.toThrow("dashboard url unavailable");
  });

  test("builds a fresh block list for each scheduled maintenance", async () => {
    const otherId: ObjectID = ObjectID.generate();

    const first: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      );
    const second: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId: otherId,
          projectId,
        },
      );

    expect(first).not.toBe(second);
    expect(getButtons(first)[0]!.value).toBe(scheduledMaintenanceId.toString());
    expect(getButtons(second)[0]!.value).toBe(otherId.toString());
    expect(getButtons(second)[2]!.url?.toString()).toContain(
      `/scheduled-maintenance-events/${otherId.toString()}`,
    );
  });

  test("does not offer on-call execution or acknowledge buttons", async () => {
    const blocks: Array<WorkspaceMessageBlock> =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId,
          projectId,
        },
      );

    const titles: Array<string> = [
      ...getButtons(blocks),
      ...getMenu(blocks),
    ].map((button: WorkspaceMessagePayloadButton) => {
      return button.title;
    });

    expect(
      titles.some((title: string) => {
        return title.includes("Execute On");
      }),
    ).toBe(false);
    expect(
      titles.some((title: string) => {
        return title.includes("Acknowledge");
      }),
    ).toBe(false);
  });
});
