import CommonAPI from "../../../Server/API/CommonAPI";
import ProbeAPI from "../../../Server/API/ProbeAPI";
import MasterAdminAuthorization from "../../../Server/Middleware/MasterAdminAuthorization";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProbeService from "../../../Server/Services/ProbeService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import ProbeRecentProblemsStore from "../../../Server/Utils/Probe/ProbeRecentProblemsStore";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import Probe from "../../../Models/DatabaseModels/Probe";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE,
  PROBE_RECENT_PROBLEMS_ROUTE,
  ProbeRecentLogLevel,
  ProbeRecentProblems,
  ProbeStallPhase,
} from "../../../Types/Probe/ProbeRecentProblems";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * GET /probe/:id/recent-problems AND /probe/:id/global-recent-problems:
 * WHAT WENT WRONG ON A PROBE, AND THE SETTINGS IT STARTED WITH (#12964).
 *
 * A probe's log lines can name what its monitors check, so a custom
 * probe's are read by its project's owners and admins only: a member who
 * is neither is refused, and the probe is read as they would read it, so
 * another project's probe, or a global probe, is refused too. A global
 * probe's are read by a master admin's session, for Health > Global
 * Probes. Neither reads Valkey for anyone it refuses.
 */

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
  };
});

jest.mock("../../../Server/Services/ProbeService");

const ROUTE: string = `/probe/:id${PROBE_RECENT_PROBLEMS_ROUTE}`;
const GLOBAL_ROUTE: string = `/probe/:id${GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE}`;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const USER_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

function propsHolding(
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps {
  return {
    tenantId: PROJECT_ID,
    userId: USER_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: permissions.map((permission: Permission) => {
          return {
            _type: "UserPermission",
            permission: permission,
            labelIds: [],
          };
        }),
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

const PROBLEMS: ProbeRecentProblems = {
  replicas: [
    {
      instanceId: "office-probe-0",
      hostname: "office-probe-0",
      receivedAt: "2026-12-04T10:13:00.000Z",
      startupSettings: '{\n  "proxy": {\n    "configured": false\n  }\n}',
      lines: [
        {
          time: "2026-12-04T10:02:45.000Z",
          level: ProbeRecentLogLevel.Error,
          message: "Request to the OneUptime server FAILED",
        },
      ],
      disconnections: [
        {
          from: "2026-12-04T10:02:00.000Z",
          to: "2026-12-04T10:12:00.000Z",
          failedRequestCount: 14,
          stalledAt: ProbeStallPhase.TcpConnect,
          error: "timeout of 45000ms exceeded",
          selfTest: null,
        },
      ],
    },
  ],
};

function probeOf(data: {
  projectId: ObjectID | null;
  isGlobalProbe?: boolean;
}): Probe {
  const probe: Probe = new Probe(PROBE_ID);

  if (data.projectId) {
    probe.projectId = data.projectId;
  }

  probe.isGlobalProbe = Boolean(data.isGlobalProbe);

  return probe;
}

let response: ExpressResponse;
let next: Mock;
let findOneById: Mock;
let readProblems: SpyInstance<typeof ProbeRecentProblemsStore.read>;
let props: DatabaseCommonInteractionProps;

async function ask(
  route: string,
  id: string = PROBE_ID.toString(),
): Promise<JSONObject | undefined> {
  await mockRouter
    .match("get", route)
    .handlerFunction(
      { params: { id: id } } as unknown as ExpressRequest,
      response,
      next as unknown as NextFunction,
    );

  const call: Array<unknown> | undefined = (
    Response.sendJsonObjectResponse as unknown as Mock
  ).mock.calls[0] as Array<unknown> | undefined;

  return call?.[2] as JSONObject | undefined;
}

beforeEach(() => {
  new ProbeAPI();
  response = {} as ExpressResponse;
  next = jest.fn();
  (Response.sendJsonObjectResponse as unknown as Mock).mockClear();

  props = propsHolding([Permission.ProjectAdmin]);

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation(async () => {
      return props;
    });
  jest
    .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
    .mockReturnValue(PROJECT_ID);

  findOneById = ProbeService.findOneById as unknown as Mock;
  findOneById.mockReset();
  findOneById.mockResolvedValue(probeOf({ projectId: PROJECT_ID }) as never);

  readProblems = jest
    .spyOn(ProbeRecentProblemsStore, "read")
    .mockResolvedValue(PROBLEMS);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GET /probe/:id/recent-problems", () => {
  test("is for someone signed in", () => {
    expect(mockRouter.match("get", ROUTE).middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
    ]);
  });

  test.each([
    ["a Project Admin", Permission.ProjectAdmin],
    ["a Project Owner", Permission.ProjectOwner],
  ])(
    "answers %s what the probe's replicas sent, the probe read as they read it",
    async (_label: string, permission: Permission) => {
      props = propsHolding([permission]);

      const answer: JSONObject | undefined = await ask(ROUTE);

      expect(next).not.toHaveBeenCalled();
      expect(
        (answer?.["replicas"] as Array<JSONObject>)[0]!["disconnections"],
      ).toEqual([
        {
          from: "2026-12-04T10:02:00.000Z",
          to: "2026-12-04T10:12:00.000Z",
          failedRequestCount: 14,
          stalledAt: "TcpConnect",
          error: "timeout of 45000ms exceeded",
          selfTest: null,
        },
      ]);
      expect(
        (answer?.["replicas"] as Array<JSONObject>)[0]!["startupSettings"],
      ).toBe(PROBLEMS.replicas[0]!.startupSettings);

      const findArgs: JSONObject = findOneById.mock.calls[0]![0] as JSONObject;
      expect((findArgs["id"] as ObjectID).toString()).toBe(PROBE_ID.toString());
      expect(findArgs["props"]).toBe(props);
      expect(readProblems.mock.calls[0]![0].toString()).toBe(
        PROBE_ID.toString(),
      );
    },
  );

  test("refuses a member who is neither an owner nor an admin, and never reads the probe or Valkey", async () => {
    props = propsHolding([
      Permission.ProjectMember,
      Permission.ReadProjectProbe,
    ]);

    expect(await ask(ROUTE)).toBeUndefined();
    expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
    expect(findOneById).not.toHaveBeenCalled();
    expect(readProblems).not.toHaveBeenCalled();
  });

  test.each([
    ["another project's probe", probeOf({ projectId: OTHER_PROJECT_ID })],
    ["a global probe", probeOf({ projectId: null, isGlobalProbe: true })],
    ["a probe they cannot read", null],
  ])(
    "refuses %s, and never reads what it sent",
    async (_label: string, probe: Probe | null) => {
      findOneById.mockResolvedValue(probe as never);

      expect(await ask(ROUTE)).toBeUndefined();
      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
      expect(readProblems).not.toHaveBeenCalled();
    },
  );

  test("refuses an id that is not one", async () => {
    expect(await ask(ROUTE, "not-an-id")).toBeUndefined();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Probe ID is not valid."),
    );
  });
});

describe("GET /probe/:id/global-recent-problems", () => {
  test("is for a master admin's session only", () => {
    expect(mockRouter.match("get", GLOBAL_ROUTE).middlewares).toEqual([
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    ]);
  });

  test("answers what a global probe's replicas sent, the probe read as OneUptime", async () => {
    findOneById.mockResolvedValue(
      probeOf({ projectId: null, isGlobalProbe: true }) as never,
    );

    const answer: JSONObject | undefined = await ask(GLOBAL_ROUTE);

    expect(next).not.toHaveBeenCalled();
    expect(answer?.["replicas"]).toHaveLength(1);

    const findArgs: JSONObject = findOneById.mock.calls[0]![0] as JSONObject;
    expect(findArgs["props"]).toEqual({ isRoot: true });
  });

  test.each([
    ["a project's probe", probeOf({ projectId: PROJECT_ID })],
    ["a probe that is not there", null],
  ])(
    "refuses %s, and never reads what it sent",
    async (_label: string, probe: Probe | null) => {
      findOneById.mockResolvedValue(probe as never);

      expect(await ask(GLOBAL_ROUTE)).toBeUndefined();
      expect(next).toHaveBeenCalledWith(
        new BadDataException("This is not a global probe."),
      );
      expect(readProblems).not.toHaveBeenCalled();
    },
  );
});
