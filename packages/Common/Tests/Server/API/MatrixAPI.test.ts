/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import MatrixAPI from "../../../Server/API/MatrixAPI";
import { DashboardClientUrl } from "../../../Server/EnvironmentConfig";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../Server/Services/WorkspaceUserAuthTokenService";
import MatrixUtil from "../../../Server/Utils/Workspace/Matrix/Matrix";
import MatrixActions from "../../../Server/Utils/Workspace/Matrix/MatrixActions";
import MatrixConnection, {
  MatrixConnectionData,
} from "../../../Server/Utils/Workspace/Matrix/MatrixConnection";
import WorkspaceActionAuthorization from "../../../Server/Utils/Workspace/WorkspaceActionAuthorization";
import WorkspaceOAuthState from "../../../Server/Utils/Workspace/WorkspaceOAuthState";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  ConnectCallbackError,
  ConnectProvider,
} from "../../../Types/Workspace/ConnectCallback";
import { WorkspacePayloadMarkdown } from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  ProbeResponse,
  RunningApp,
  TEST_PERMISSIONS_HEADER,
  TEST_USER_HEADER,
  cookieHeader,
  httpRequest,
  queryOf,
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

  /*
   * A member connecting their own Matrix account, from the link the bot
   * sends it to the callback that spends the link's state, held to what
   * Tests/Server/API/ConnectCallbacksAskAgain holds every connect callback
   * to: the project and the person come only from the one-use state the
   * start recorded, bound to the browser that asked; the member is asked
   * again whether they are still in the project before anything is read or
   * written; and every ending is answered on the page with a code, never
   * with what failed.
   */
  describe("connecting a member's own Matrix account", () => {
    const HOMESERVER: string = "https://matrix.internal.gov";
    const ALICE: string = "@alice:matrix.internal.gov";
    const COOKIE_NAME: string = WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME;

    let projectId: ObjectID;
    let userId: ObjectID;
    // Whether whoever asked for the link is still a member when they open it.
    let isStillMember: boolean;
    let findProjectAuth: SpyInstance<
      typeof WorkspaceProjectAuthTokenService.findOneBy
    >;
    let refreshUserAuth: SpyInstance<
      typeof WorkspaceUserAuthTokenService.refreshAuthToken
    >;
    let sendDirectMessage: SpyInstance<
      typeof MatrixUtil.sendDirectMessageToUser
    >;

    beforeEach(() => {
      projectId = ObjectID.generate();
      userId = ObjectID.generate();
      isStillMember = true;

      findProjectAuth = jest
        .spyOn(WorkspaceProjectAuthTokenService, "findOneBy")
        .mockResolvedValue({ workspaceProjectId: HOMESERVER } as never);
      refreshUserAuth = jest
        .spyOn(WorkspaceUserAuthTokenService, "refreshAuthToken")
        .mockResolvedValue(undefined);
      sendDirectMessage = jest
        .spyOn(MatrixUtil, "sendDirectMessageToUser")
        .mockResolvedValue(null);

      spies.push(
        findProjectAuth,
        refreshUserAuth,
        sendDirectMessage,
        jest
          .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
          .mockResolvedValue({
            workspaceType: WorkspaceType.Matrix,
            authToken: MatrixConnection.toAuthToken({
              homeserverUrl: HOMESERVER,
              accessToken: "syt_dm_token",
              botUserId: "@oneuptime-bot:matrix.internal.gov",
            }),
            workspaceProjectId: HOMESERVER,
          } as never),
        jest
          .spyOn(MatrixUtil, "getUsernameFromUserId")
          .mockResolvedValue("Alice"),
        jest
          .spyOn(ProjectService, "findOneById")
          .mockResolvedValue({ name: "Production" } as never),
        jest
          .spyOn(UserService, "findOneById")
          .mockResolvedValue({ name: "Alice Admin" } as never),
        jest
          .spyOn(WorkspaceActionAuthorization, "getProjectMemberProps")
          .mockImplementation(
            async (data: {
              userId: ObjectID;
              projectId: ObjectID;
            }): Promise<DatabaseCommonInteractionProps> => {
              if (!isStillMember) {
                throw new NotAuthorizedException(
                  WorkspaceActionAuthorization.NOT_A_PROJECT_MEMBER_MESSAGE,
                );
              }

              return {
                userId: data.userId,
                tenantId: data.projectId,
              } as DatabaseCommonInteractionProps;
            },
          ),
      );
    });

    /*
     * Asks for a link as the member, from a browser of its own: the cookie
     * the link's state is bound to, as a Cookie header.
     */
    async function askForLink(from?: string | undefined): Promise<string> {
      const res: ProbeResponse = await httpRequest({
        port: app.port,
        method: "POST",
        path: `/api/matrix/sign-in-link${from ? `?from=${from}` : ""}`,
        headers: {
          tenantid: projectId.toString(),
          [TEST_USER_HEADER]: userId.toString(),
          [TEST_PERMISSIONS_HEADER]: Permission.ProjectMember,
        },
        body: { matrixUserId: ALICE },
      });

      expect(res.status).toBe(200);
      expect(res.setCookies[COOKIE_NAME]).toBeTruthy();

      return cookieHeader({ [COOKIE_NAME]: res.setCookies[COOKIE_NAME]! });
    }

    // Where the link the bot sent leads, as the account reads it in its direct message.
    function sentLink(): string {
      const block: WorkspacePayloadMarkdown = sendDirectMessage.mock.calls[
        sendDirectMessage.mock.calls.length - 1
      ]![0].messageBlocks[0] as WorkspacePayloadMarkdown;
      const found: RegExpMatchArray | null = block.text.match(
        /\]\((http[^)\s]+\/matrix\/auth\/user\?state=[^)\s]+)\)/,
      );

      expect(found).not.toBeNull();

      const url: globalThis.URL = new globalThis.URL(found![1]!);

      return `/api${url.pathname.replace(/^.*?\/api/, "")}${url.search}`;
    }

    function openLink(
      path: string,
      browser?: string | undefined,
    ): Promise<ProbeResponse> {
      return httpRequest({
        port: app.port,
        method: "GET",
        path: path,
        headers: browser ? { cookie: browser } : {},
        timeoutMs: 10000,
      });
    }

    // The Matrix page of the member's project, in the settings the link was asked for from.
    function matrixPage(settings: string): string {
      return `${DashboardClientUrl.toString()}/${projectId.toString()}/${settings}/matrix-integration`;
    }

    test("the link, opened in the browser that asked, connects the account to the member who asked, in their project", async () => {
      const browser: string = await askForLink();

      const callback: ProbeResponse = await openLink(sentLink(), browser);

      expect(callback.status).toBe(302);
      expect(callback.location).toBe(matrixPage("settings"));
      expect(refreshUserAuth).toHaveBeenCalledTimes(1);
      expect(refreshUserAuth).toHaveBeenCalledWith({
        projectId: projectId,
        userId: userId,
        workspaceType: WorkspaceType.Matrix,
        authToken: "",
        workspaceUserId: ALICE,
        miscData: { userId: ALICE, displayName: "Alice" },
      });
    });

    test("a link asked for from User Settings sends the browser back there", async () => {
      const browser: string = await askForLink("user-settings");

      const callback: ProbeResponse = await openLink(sentLink(), browser);

      expect(callback.location).toBe(matrixPage("user-settings"));
      expect(refreshUserAuth).toHaveBeenCalledTimes(1);
    });

    test("a project or person added to the link is never read: the account goes to whoever asked, in their project", async () => {
      const browser: string = await askForLink();

      const callback: ProbeResponse = await openLink(
        `${sentLink()}&projectId=${ObjectID.generate().toString()}&userId=${ObjectID.generate().toString()}`,
        browser,
      );

      expect(callback.location).toBe(matrixPage("settings"));
      expect(refreshUserAuth).toHaveBeenCalledTimes(1);
      expect(refreshUserAuth.mock.calls[0]![0].projectId).toEqual(projectId);
      expect(refreshUserAuth.mock.calls[0]![0].userId).toEqual(userId);
    });

    test("the link opened in another browser connects nothing", async () => {
      await askForLink();

      const callback: ProbeResponse = await openLink(sentLink());

      expect(callback.status).toBe(302);
      expect(queryOf(callback.location!).get("provider")).toBe(
        ConnectProvider.Matrix,
      );
      expect(queryOf(callback.location!).get("error")).toBe(
        ConnectCallbackError.LinkInvalid,
      );
      expect(refreshUserAuth).not.toHaveBeenCalled();
    });

    test("the link works once", async () => {
      const browser: string = await askForLink();
      const link: string = sentLink();

      expect((await openLink(link, browser)).location).toBe(
        matrixPage("settings"),
      );

      const replayed: ProbeResponse = await openLink(link, browser);

      expect(queryOf(replayed.location!).get("error")).toBe(
        ConnectCallbackError.LinkInvalid,
      );
      expect(refreshUserAuth).toHaveBeenCalledTimes(1);
    });

    test("a member no longer in the project is told so on the page, and nothing is read or written", async () => {
      const browser: string = await askForLink();

      isStillMember = false;

      const callback: ProbeResponse = await openLink(sentLink(), browser);

      expect(callback.location).toBe(
        `${matrixPage("settings")}?error=${ConnectCallbackError.NotAMember}`,
      );
      expect(findProjectAuth).not.toHaveBeenCalled();
      expect(refreshUserAuth).not.toHaveBeenCalled();
    });

    test("a project connected to another homeserver since the link was sent connects nothing", async () => {
      const browser: string = await askForLink();

      findProjectAuth.mockResolvedValue({
        workspaceProjectId: "https://matrix.other.gov",
      } as never);

      const callback: ProbeResponse = await openLink(sentLink(), browser);

      expect(callback.location).toBe(
        `${matrixPage("settings")}?error=${ConnectCallbackError.MatrixNotConnected}`,
      );
      expect(refreshUserAuth).not.toHaveBeenCalled();
    });

    test("an error added to the link is answered with a code, never its words, and connects nothing", async () => {
      const browser: string = await askForLink();

      const callback: ProbeResponse = await openLink(
        `${sentLink()}&error=access_denied&error_description=${encodeURIComponent(
          "Sign in again at matrix.example",
        )}`,
        browser,
      );

      expect(callback.location).toBe(
        `${matrixPage("settings")}?error=${ConnectCallbackError.Cancelled}`,
      );
      expect(refreshUserAuth).not.toHaveBeenCalled();
    });

    test("a write that fails is answered on the page as could-not-finish, never with what failed", async () => {
      refreshUserAuth.mockRejectedValue(
        new Error("connection to postgres-primary:5432 refused"),
      );

      const browser: string = await askForLink();

      const callback: ProbeResponse = await openLink(sentLink(), browser);

      expect(callback.location).toBe(
        `${matrixPage("settings")}?error=${ConnectCallbackError.CouldNotFinish}`,
      );
    });

    test("somebody not signed in is sent no link, and no state is recorded for them", async () => {
      const res: ProbeResponse = await httpRequest({
        port: app.port,
        method: "POST",
        path: "/api/matrix/sign-in-link",
        headers: { tenantid: projectId.toString() },
        body: { matrixUserId: ALICE },
      });

      expect(res.status).toBeGreaterThanOrEqual(400);
      expect(res.setCookies[COOKIE_NAME]).toBeUndefined();
      expect(sendDirectMessage).not.toHaveBeenCalled();
    });
  });
});
