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
import type { SpyInstance } from "jest-mock";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import logger from "../../../Server/Utils/Logger";
import WorkspaceBrokenState from "../../../Server/Utils/Workspace/WorkspaceBrokenState";
import WorkspaceProjectResolver from "../../../Server/Utils/Workspace/WorkspaceProjectResolution";
import {
  httpRequest,
  ProbeResponse,
  RunningApp,
  startApp,
} from "./WorkspaceOAuthTestHelpers";

/*
 * SLACK SAYING THE ONEUPTIME APP WAS UNINSTALLED, OR ITS BOT'S TOKEN
 * REVOKED (#12939).
 *
 * Slack posts app_uninstalled and tokens_revoked to the events route, once
 * the manifest subscribes to them. Each project connected through that
 * installation is marked as not working at once - its owners and admins
 * told - before an incident's post finds out; the connections and their
 * rules are kept, for connecting again. A person's own token revoked is
 * theirs, not the project's: nothing is marked.
 *
 * Through the real SlackAPI router; the connections read and the marking
 * itself are stood in for (WorkspaceBrokenState has its own tests).
 */

jest.mock("../../../Server/Middleware/SlackAuthorization", () => {
  return {
    __esModule: true,
    default: {
      // The signature check has its own tests; these drive what follows it.
      isAuthorizedSlackRequest: (
        _req: unknown,
        _res: unknown,
        next: () => void,
      ): void => {
        next();
      },
    },
  };
});

jest.mock("../../../Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: (
      jest.requireActual("./WorkspaceOAuthTestHelpers") as {
        createInMemoryGlobalCache: () => unknown;
      }
    ).createInMemoryGlobalCache(),
  };
});

const TEAM_ID: string = "T0ACME";
const ORG_ID: string = "E0ACMECORP";

function connection(projectId: string): WorkspaceProjectAuthToken {
  const row: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
  row.id = ObjectID.generate();
  row.projectId = new ObjectID(projectId);
  row.workspaceType = WorkspaceType.Slack;
  return row;
}

const ACME: WorkspaceProjectAuthToken = connection(
  "12939000-0000-4000-8000-0000000000a1",
);
const ACME_STAGING: WorkspaceProjectAuthToken = connection(
  "12939000-0000-4000-8000-0000000000a2",
);

// What Slack posts: the event in its event_callback envelope.
function slackEvent(data: {
  event: JSONObject;
  teamId?: string | null | undefined;
  enterpriseId?: string | undefined;
  isEnterpriseInstall?: boolean | undefined;
}): JSONObject {
  const teamId: string | null =
    data.teamId === undefined ? TEAM_ID : data.teamId;

  return {
    token: "verification-token",
    team_id: teamId,
    ...(data.enterpriseId ? { enterprise_id: data.enterpriseId } : {}),
    api_app_id: "A0ONEUPTIME",
    event: data.event,
    type: "event_callback",
    event_id: `Ev0${Math.random().toString(36).slice(2, 10).toUpperCase()}`,
    event_time: 1765000000,
    authorizations: [
      {
        enterprise_id: data.enterpriseId || null,
        team_id: data.isEnterpriseInstall ? null : teamId,
        user_id: "U0ONEUPTIMEBOT",
        is_bot: true,
        is_enterprise_install: Boolean(data.isEnterpriseInstall),
      },
    ],
  };
}

describe("Slack telling OneUptime it was uninstalled, over POST /slack/events", () => {
  let app: RunningApp;
  let findConnections: SpyInstance<
    typeof WorkspaceProjectResolver.findConnections
  >;
  let markConnectionsBroken: SpyInstance<
    typeof WorkspaceBrokenState.markConnectionsBroken
  >;
  // Resolved when the route marked the connections, after its 200.
  let marked: Promise<void>;

  beforeAll(async () => {
    const SlackAPI: any = (await import("../../../Server/API/SlackAPI"))
      .default;

    app = await startApp([new SlackAPI().getRouter()]);
  }, 600000);

  afterAll(async () => {
    await app.close();
  });

  beforeEach(() => {
    findConnections = jest
      .spyOn(WorkspaceProjectResolver, "findConnections")
      .mockImplementation((async (data: {
        workspaceId: Array<string>;
      }): Promise<Array<WorkspaceProjectAuthToken>> => {
        return data.workspaceId[0] === TEAM_ID
          ? [ACME, ACME_STAGING]
          : data.workspaceId[0] === ORG_ID
            ? [ACME_STAGING]
            : [];
      }) as never);

    marked = new Promise<void>((resolve: () => void) => {
      markConnectionsBroken = jest
        .spyOn(WorkspaceBrokenState, "markConnectionsBroken")
        .mockImplementation((async () => {
          resolve();
        }) as never);
    });

    jest.spyOn(logger, "debug").mockImplementation((() => {
      return undefined;
    }) as never);
    jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function deliver(payload: JSONObject): Promise<ProbeResponse> {
    return httpRequest({
      port: app.port,
      method: "POST",
      path: "/api/slack/events",
      body: payload,
      timeoutMs: 20000,
    });
  }

  // Waits, at most a few seconds, for the marking the route started after its 200.
  async function settled(): Promise<void> {
    await Promise.race([
      marked,
      new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 3000);
      }),
    ]);
  }

  test("app_uninstalled: Slack has its 200, and every project connected to the workspace is marked", async () => {
    const response: ProbeResponse = await deliver(
      slackEvent({ event: { type: "app_uninstalled" } }),
    );

    expect(response.status).toBe(200);
    await settled();

    expect(findConnections).toHaveBeenCalledWith({
      workspaceType: WorkspaceType.Slack,
      workspaceId: [TEAM_ID],
    });
    expect(markConnectionsBroken).toHaveBeenCalledTimes(1);
    expect(markConnectionsBroken.mock.calls[0]![0]).toEqual({
      workspaceType: WorkspaceType.Slack,
      connections: [ACME, ACME_STAGING],
      reason: "app_uninstalled",
    });
  });

  test("tokens_revoked for the bot: marked, in Slack's words", async () => {
    const response: ProbeResponse = await deliver(
      slackEvent({
        event: {
          type: "tokens_revoked",
          tokens: { oauth: ["U0ALICE"], bot: ["U0ONEUPTIMEBOT"] },
        },
      }),
    );

    expect(response.status).toBe(200);
    await settled();

    expect(markConnectionsBroken).toHaveBeenCalledTimes(1);
    expect(markConnectionsBroken.mock.calls[0]![0].reason).toBe(
      "tokens_revoked",
    );
  });

  test("tokens_revoked for a person's own token only: theirs, and nothing is marked", async () => {
    const response: ProbeResponse = await deliver(
      slackEvent({
        event: { type: "tokens_revoked", tokens: { oauth: ["U0ALICE"] } },
      }),
    );

    expect(response.status).toBe(200);
    await settled();

    expect(findConnections).not.toHaveBeenCalled();
    expect(markConnectionsBroken).not.toHaveBeenCalled();
  });

  test("the organization's own installation uninstalled: the projects connected to the whole organization", async () => {
    const response: ProbeResponse = await deliver(
      slackEvent({
        event: { type: "app_uninstalled" },
        teamId: null,
        enterpriseId: ORG_ID,
        isEnterpriseInstall: true,
      }),
    );

    expect(response.status).toBe(200);
    await settled();

    expect(findConnections).toHaveBeenCalledWith({
      workspaceType: WorkspaceType.Slack,
      workspaceId: [ORG_ID],
    });
    expect(markConnectionsBroken.mock.calls[0]![0].connections).toEqual([
      ACME_STAGING,
    ]);
  });

  test("a workspace's own installation in an organization: that workspace's projects, not the organization's", async () => {
    await deliver(
      slackEvent({
        event: { type: "app_uninstalled" },
        enterpriseId: ORG_ID,
        isEnterpriseInstall: false,
      }),
    );
    await settled();

    expect(findConnections).toHaveBeenCalledWith({
      workspaceType: WorkspaceType.Slack,
      workspaceId: [TEAM_ID],
    });
  });

  test("connections that cannot be read are logged; Slack had its 200 all the same", async () => {
    findConnections.mockRejectedValue(new Error("Postgres is away"));

    const response: ProbeResponse = await deliver(
      slackEvent({ event: { type: "app_uninstalled" } }),
    );

    expect(response.status).toBe(200);

    for (let attempt: number = 0; attempt < 300; attempt++) {
      if ((logger.error as unknown as SpyInstance).mock.calls.length > 0) {
        break;
      }

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 10);
      });
    }

    expect(logger.error).toHaveBeenCalled();
    expect(markConnectionsBroken).not.toHaveBeenCalled();
  });
});
