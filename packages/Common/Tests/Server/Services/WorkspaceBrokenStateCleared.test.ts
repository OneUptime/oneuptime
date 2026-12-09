import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import logger from "../../../Server/Utils/Logger";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A WORKSPACE REFUSED, FORGOTTEN WHEN IT IS PUT RIGHT (#12939).
 *
 * A connection marked as not working is cleared when a Project Admin
 * connects the workspace again - the connect flows say so with
 * isConnecting - and not by the writes that only keep the connection's
 * data. A notification rule marked for its channel is cleared when the
 * rule itself is written again, another channel picked, say: the next post
 * says how the channels it names now do.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12939000-0000-4000-8000-000000000001",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "12939000-0000-4000-8000-0000000000c1",
);
const RULE_ID: ObjectID = new ObjectID("12939000-0000-4000-8000-0000000000e1");

afterEach(() => {
  jest.restoreAllMocks();
});

describe("WorkspaceProjectAuthTokenService.refreshAuthToken", () => {
  let updateOneById: SpyInstance<
    typeof WorkspaceProjectAuthTokenService.updateOneById
  >;

  beforeEach(() => {
    const stored: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
    stored.id = CONNECTION_ID;
    stored.workspaceProjectId = "T0ACME";

    jest
      .spyOn(WorkspaceProjectAuthTokenService, "findOneBy")
      .mockResolvedValue(stored);

    updateOneById = jest
      .spyOn(WorkspaceProjectAuthTokenService, "updateOneById")
      .mockResolvedValue(undefined as never);
  });

  async function refresh(isConnecting?: boolean | undefined): Promise<void> {
    await WorkspaceProjectAuthTokenService.refreshAuthToken({
      projectId: PROJECT_ID,
      workspaceType: WorkspaceType.Slack,
      authToken: "xoxb-new-token",
      workspaceProjectId: "T0ACME",
      miscData: { teamId: "T0ACME" } as never,
      ...(isConnecting === undefined ? {} : { isConnecting: isConnecting }),
    });
  }

  test("connecting again clears what the workspace refused", async () => {
    await refresh(true);

    expect(updateOneById).toHaveBeenCalledTimes(1);
    expect(updateOneById.mock.calls[0]![0].data).toMatchObject({
      authToken: "xoxb-new-token",
      brokenSince: null,
      brokenReason: null,
    });
  });

  test("a write that only keeps the connection's data leaves it as it is", async () => {
    await refresh();

    expect(updateOneById).toHaveBeenCalledTimes(1);
    expect(updateOneById.mock.calls[0]![0].data).not.toHaveProperty(
      "brokenSince",
    );
    expect(updateOneById.mock.calls[0]![0].data).not.toHaveProperty(
      "brokenReason",
    );
  });
});

describe("WorkspaceNotificationRuleService, a rule written again", () => {
  let clear: SpyInstance<
    typeof WorkspaceNotificationRuleService.updateColumnsByIdWithoutHooks
  >;

  beforeEach(() => {
    clear = jest
      .spyOn(WorkspaceNotificationRuleService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
  });

  async function updated(data: Record<string, unknown>): Promise<void> {
    await (
      WorkspaceNotificationRuleService as unknown as {
        onUpdateSuccess: (
          onUpdate: OnUpdate<WorkspaceNotificationRule>,
          updatedItemIds: Array<ObjectID>,
        ) => Promise<OnUpdate<WorkspaceNotificationRule>>;
      }
    ).onUpdateSuccess(
      {
        updateBy: {
          query: { _id: RULE_ID.toString() },
          data: data,
          props: { isRoot: true },
        },
        carryForward: null,
      } as unknown as OnUpdate<WorkspaceNotificationRule>,
      [RULE_ID],
    );
  }

  test("its channels written again: what its channel refused is forgotten", async () => {
    await updated({
      notificationRule: {
        _type: "IncidentNotificationRule",
        shouldPostToExistingChannel: true,
        existingChannelNames: "incidents-2026",
      },
    });

    expect(clear).toHaveBeenCalledTimes(1);
    expect(clear.mock.calls[0]![0].id.toString()).toBe(RULE_ID.toString());
    expect(clear.mock.calls[0]![0].data).toEqual({
      brokenSince: null,
      brokenReason: null,
    });
    expect(clear.mock.calls[0]![0].skipUpdateDateColumn).toBe(true);
  });

  test("only its name or description written: kept", async () => {
    await updated({ name: "Incidents" });

    expect(clear).not.toHaveBeenCalled();
  });

  test("a clear that fails is logged, and the update stands", async () => {
    clear.mockRejectedValue(new Error("Postgres is away"));
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    await expect(
      updated({ notificationRule: { existingChannelNames: "incidents" } }),
    ).resolves.toBeUndefined();
    expect(warn).toHaveBeenCalled();
  });
});
