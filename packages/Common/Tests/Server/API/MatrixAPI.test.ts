/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import MatrixAPI from "../../../Server/API/MatrixAPI";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../Server/Services/WorkspaceUserAuthTokenService";
import MatrixUtil from "../../../Server/Utils/Workspace/Matrix/Matrix";
import MatrixActions from "../../../Server/Utils/Workspace/Matrix/MatrixActions";
import MatrixConnection, {
  MatrixConnectionData,
} from "../../../Server/Utils/Workspace/Matrix/MatrixConnection";
import WorkspaceOAuthState from "../../../Server/Utils/Workspace/WorkspaceOAuthState";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  ProbeResponse,
  RunningApp,
  TEST_PERMISSIONS_HEADER,
  TEST_USER_HEADER,
  httpRequest,
  startApp,
} from "./WorkspaceOAuthTestHelpers";

jest.mock("../../../Server/Middleware/UserAuthorization", () => {
  return {
    __esModule: true,
    default: {
      getUserMiddleware: (...args: Array<any>) => {
        return (
          jest.requireActual("./WorkspaceOAuthTestHelpers") as any
        ).fakeGetUserMiddleware(...args);
      },
    },
  };
});

jest.mock("../../../Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: (
      jest.requireActual("./WorkspaceOAuthTestHelpers") as any
    ).createInMemoryGlobalCache(),
  };
});

/*
 * A self-hosted server, which these tests were written for: not whatever
 * config.env says of billing, which Common Test's test-setup.sh turns on.
 * With billing on, a signed-in route first reads its project's plan
 * (CallerPlan.withPlan, ProjectService.getCurrentPlan) from a database this
 * suite has none of, and answers 500 before it asks anything of its own.
 */
jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

describe("MatrixAPI over HTTP", () => {
  let app: RunningApp;
  const spies: Array<SpyInstance<(...args: Array<any>) => any>> = [];

  const PROJECT_ID: string = "00000000-0000-4000-8000-000000000901";
  const USER_ID: string = "00000000-0000-4000-8000-000000000902";

  beforeAll(async () => {
    app = await startApp([new MatrixAPI().getRouter()]);
  });

  afterEach(() => {
    for (const spy of spies) {
      spy.mockRestore();
    }
    spies.length = 0;
  });

  afterAll(async () => {
    await app.close();
  });

  test("POST /matrix/test verifies bot credentials via whoAmI without persisting", async () => {
    const whoAmISpy: SpyInstance<typeof MatrixUtil.whoAmI> = jest
      .spyOn(MatrixUtil, "whoAmI")
      .mockResolvedValue({
        userId: "@oneuptime-bot:matrix.internal.gov",
        deviceId: "BOTDEV",
        displayName: "OneUptime",
      });
    const roomsSpy: SpyInstance<typeof MatrixUtil.getJoinedRoomIds> = jest
      .spyOn(MatrixUtil, "getJoinedRoomIds")
      .mockResolvedValue(["!ops:matrix.internal.gov"]);
    const refreshSpy: SpyInstance<
      typeof WorkspaceProjectAuthTokenService.refreshAuthToken
    > = jest
      .spyOn(WorkspaceProjectAuthTokenService, "refreshAuthToken")
      .mockResolvedValue(undefined);
    spies.push(whoAmISpy, roomsSpy, refreshSpy);

    const res: ProbeResponse = await httpRequest({
      port: app.port,
      method: "POST",
      path: "/api/matrix/test",
      headers: {
        tenantid: PROJECT_ID,
        [TEST_USER_HEADER]: USER_ID,
        [TEST_PERMISSIONS_HEADER]: Permission.ProjectAdmin,
      },
      body: {
        homeserverUrl: "https://matrix.internal.gov",
        accessToken: "syt_test_token_1234",
      },
    });

    expect(res.status).toBe(200);
    expect(res.body).toEqual({
      homeserverUrl: "https://matrix.internal.gov",
      botUserId: "@oneuptime-bot:matrix.internal.gov",
      botDisplayName: "OneUptime",
      roomCount: 1,
    });
    expect(refreshSpy).not.toHaveBeenCalled();
  });

  /*
   * A check of the connect form's credentials, not a test send: it asks what
   * connecting asks (/matrix/connect), so somebody who may not connect the
   * project is refused before OneUptime calls the homeserver they typed.
   */
  test("POST /matrix/test is refused to a Viewer, who may not connect the project, before the homeserver is asked", async () => {
    const whoAmISpy: SpyInstance<typeof MatrixUtil.whoAmI> = jest
      .spyOn(MatrixUtil, "whoAmI")
      .mockResolvedValue({
        userId: "@oneuptime-bot:matrix.internal.gov",
        displayName: "OneUptime",
      });
    const roomsSpy: SpyInstance<typeof MatrixUtil.getJoinedRoomIds> = jest
      .spyOn(MatrixUtil, "getJoinedRoomIds")
      .mockResolvedValue([]);
    spies.push(whoAmISpy, roomsSpy);

    const res: ProbeResponse = await httpRequest({
      port: app.port,
      method: "POST",
      path: "/api/matrix/test",
      headers: {
        tenantid: PROJECT_ID,
        [TEST_USER_HEADER]: USER_ID,
        [TEST_PERMISSIONS_HEADER]: Permission.Viewer,
      },
      body: {
        homeserverUrl: "https://matrix.internal.gov",
        accessToken: "syt_test_token_1234",
      },
    });

    expect(res.status).toBeGreaterThanOrEqual(400);
    expect((res.body as { message?: string })?.message).toBe(
      "You do not have permission to connect this project to Matrix. Ask a Project Admin to connect it.",
    );
    expect(whoAmISpy).not.toHaveBeenCalled();
    expect(roomsSpy).not.toHaveBeenCalled();
  });

  test("POST /matrix/connect validates bot credentials and saves packed auth token", async () => {
    spies.push(
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue(null),
    );
    spies.push(
      jest.spyOn(MatrixUtil, "whoAmI").mockResolvedValue({
        userId: "@oneuptime-bot:matrix.internal.gov",
        displayName: "OneUptime",
      }),
    );
    const refreshSpy: SpyInstance<
      typeof WorkspaceProjectAuthTokenService.refreshAuthToken
    > = jest
      .spyOn(WorkspaceProjectAuthTokenService, "refreshAuthToken")
      .mockResolvedValue(undefined);
    spies.push(refreshSpy);

    const res: ProbeResponse = await httpRequest({
      port: app.port,
      method: "POST",
      path: "/api/matrix/connect",
      headers: {
        tenantid: PROJECT_ID,
        [TEST_USER_HEADER]: USER_ID,
        [TEST_PERMISSIONS_HEADER]: Permission.ProjectOwner,
      },
      body: {
        homeserverUrl: "https://matrix.internal.gov/",
        accessToken: "syt_saved_bot_token_5678",
        defaultRoomVisibility: "private",
        webClientUrl: "https://element.internal.gov",
        appserviceHsToken: "hs_token_secret_1234",
      },
    });

    expect(res.status).toBe(200);
    expect(refreshSpy).toHaveBeenCalledTimes(1);

    const savedArg:
      | Parameters<typeof WorkspaceProjectAuthTokenService.refreshAuthToken>[0]
      | undefined = refreshSpy.mock.calls[0]?.[0];
    expect(savedArg?.workspaceType).toBe(WorkspaceType.Matrix);
    expect(savedArg?.projectId.toString()).toBe(PROJECT_ID);

    const unpacked: MatrixConnectionData = MatrixConnection.fromAuthToken(
      savedArg!.authToken,
    );
    expect(unpacked).toEqual({
      homeserverUrl: "https://matrix.internal.gov",
      accessToken: "syt_saved_bot_token_5678",
      botUserId: "@oneuptime-bot:matrix.internal.gov",
      defaultRoomVisibility: "private",
      webClientUrl: "https://element.internal.gov",
      appserviceHsToken: "hs_token_secret_1234",
    });

    // miscData must contain ONLY non-secret metadata.
    const miscJson: string = JSON.stringify(savedArg?.miscData);
    expect(miscJson).not.toContain("syt_saved_bot_token_5678");
    expect(miscJson).not.toContain("hs_token_secret_1234");
    expect(savedArg?.miscData).toEqual({
      homeserverUrl: "https://matrix.internal.gov",
      botUserId: "@oneuptime-bot:matrix.internal.gov",
      botDisplayName: "OneUptime",
      defaultRoomVisibility: "private",
      webClientUrl: "https://element.internal.gov",
      appserviceConfigured: true,
    });
  });

  test("POST /matrix/sign-in-link sends a single-use DM link bound to browser state", async () => {
    const authToken: string = MatrixConnection.toAuthToken({
      homeserverUrl: "https://matrix.internal.gov",
      accessToken: "syt_dm_token",
      botUserId: "@oneuptime-bot:matrix.internal.gov",
    });

    spies.push(
      jest
        .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
        .mockResolvedValue({
          projectId: new ObjectID(PROJECT_ID),
          workspaceType: WorkspaceType.Matrix,
          authToken: authToken,
        } as never),
    );
    spies.push(
      jest.spyOn(WorkspaceOAuthState, "create").mockResolvedValue({
        state: "state-token-xyz",
      }),
    );
    const dmSpy: SpyInstance<typeof MatrixUtil.sendDirectMessageToUser> = jest
      .spyOn(MatrixUtil, "sendDirectMessageToUser")
      .mockResolvedValue(null);
    spies.push(dmSpy);

    const res: ProbeResponse = await httpRequest({
      port: app.port,
      method: "POST",
      path: "/api/matrix/sign-in-link",
      headers: {
        tenantid: PROJECT_ID,
        [TEST_USER_HEADER]: USER_ID,
        [TEST_PERMISSIONS_HEADER]: Permission.ProjectMember,
      },
      body: {
        matrixUserId: "@alice:matrix.internal.gov",
      },
    });

    expect(res.status).toBe(200);
    expect(dmSpy).toHaveBeenCalledTimes(1);
    expect(res.body).toEqual({
      matrixUserId: "@alice:matrix.internal.gov",
      displayName: "alice",
    });
  });

  test("Appservice PUT endpoints return {} on valid transaction and 401 on invalid hs_token", async () => {
    const handleSpy: SpyInstance<typeof MatrixActions.handleTransaction> = jest
      .spyOn(MatrixActions, "handleTransaction")
      .mockResolvedValue({
        processedEvents: 1,
        executedCommands: 1,
        duplicate: false,
      });
    spies.push(handleSpy);

    const okRes: ProbeResponse = await httpRequest({
      port: app.port,
      method: "PUT",
      path: `/api/matrix/appservice/${PROJECT_ID}/_matrix/app/v1/transactions/txn-42`,
      headers: {
        Authorization: "Bearer valid_hs_token",
      },
      body: {
        events: [
          {
            type: "m.room.message",
            room_id: "!ops:matrix.internal.gov",
            sender: "@alice:matrix.internal.gov",
            content: { msgtype: "m.text", body: "!ack" },
          },
        ],
      },
    });

    expect(okRes.status).toBe(200);
    expect(okRes.body).toEqual({
      duplicate: false,
      executed: 1,
      processed: 1,
    });
    expect(handleSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        txnId: "txn-42",
        providedHsToken: "valid_hs_token",
      }),
    );

    // Also test legacy /transactions/:txnId path rejecting invalid token with 401.
    handleSpy.mockRejectedValueOnce(
      new NotAuthorizedException("Invalid Appservice hs_token."),
    );

    const badRes: ProbeResponse = await httpRequest({
      port: app.port,
      method: "PUT",
      path: `/api/matrix/appservice/${PROJECT_ID}/transactions/txn-43?access_token=bad_token`,
      body: { events: [] },
    });

    expect(badRes.status).toBe(401);
  });

  test("GET /matrix/auth/user does not link without valid state", async () => {
    const refreshUserSpy: SpyInstance<
      typeof WorkspaceUserAuthTokenService.refreshAuthToken
    > = jest
      .spyOn(WorkspaceUserAuthTokenService, "refreshAuthToken")
      .mockResolvedValue(undefined);
    spies.push(refreshUserSpy);

    const res: ProbeResponse = await httpRequest({
      port: app.port,
      method: "GET",
      path: "/api/matrix/auth/user?state=nonexistent",
    });

    expect(res.status).toBeGreaterThanOrEqual(300);
    expect(refreshUserSpy).not.toHaveBeenCalled();
  });
});
