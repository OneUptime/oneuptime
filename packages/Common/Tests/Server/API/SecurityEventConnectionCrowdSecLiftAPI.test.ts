import SecurityEventConnectionAPI, {
  LIFT_CROWDSEC_BAN_REFUSED_MESSAGE,
} from "../../../Server/API/SecurityEventConnectionAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import Response from "../../../Server/Utils/Response";
import CrowdSecOwnAddressBans from "../../../Server/Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecOwnAddressBans";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * LIFT CROWDSEC'S BAN OF ONE OF THE PROJECT'S OWN ADDRESSES, FROM ITS CASE
 * (#11519): POST /security-event-connection/:connectionId/crowdsec/lift-ban.
 * It changes CrowdSec through the connection, so it asks for what changing
 * the connection asks for (the connection's update roles) and says who may
 * when it refuses; it hands the lift the project, the connection, the
 * address, the case it is lifted from and who lifted it. What a lift does,
 * and when it refuses one, is CrowdSecOwnAddressBans.test.ts's.
 */

type Handler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>;

const recordedRoutes: Array<{ uri: string; handlers: Array<Handler> }> = [];

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return {
        post: (uri: string, ...handlers: Array<Handler>): void => {
          recordedRoutes.push({ uri, handlers });
        },
        get: jest.fn(),
        put: jest.fn(),
        delete: jest.fn(),
      };
    },
  };
});
jest.mock("../../../Server/Utils/Response", () => {
  return { sendJsonObjectResponse: jest.fn() };
});

const LIFT_ROUTE: string =
  "/security-event-connection/:connectionId/crowdsec/lift-ban";
const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const USER: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const CASE: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const PROXY: string = "203.0.113.10";

let handler: Handler;
let props: DatabaseCommonInteractionProps;
let next: NextFunction;
const res: ExpressResponse = {} as ExpressResponse;

function setPermission(permission: Permission): void {
  props.userTenantAccessPermission = {
    [PROJECT.toString()]: {
      _type: "UserTenantAccessPermission",
      projectId: PROJECT,
      permissions: [
        {
          _type: "UserPermission",
          permission,
          labelIds: [],
          isBlockPermission: false,
        },
      ],
    },
  };
}

async function call(data: {
  connectionId?: string;
  body?: unknown;
}): Promise<void> {
  await handler(
    {
      params: { connectionId: data.connectionId ?? CONNECTION.toString() },
      body: data.body,
    } as unknown as ExpressRequest,
    res,
    next,
  );
}

function sent(): JSONObject | null {
  const calls: Array<Array<unknown>> = (
    Response.sendJsonObjectResponse as jest.Mock
  ).mock.calls;

  return calls.length ? (calls[0]![2] as JSONObject) : null;
}

function refusal(): string | null {
  const calls: Array<Array<unknown>> = (next as unknown as jest.Mock).mock
    .calls;

  return calls.length ? (calls[0]![0] as Error).message : null;
}

beforeAll(() => {
  new SecurityEventConnectionAPI();
  handler = recordedRoutes
    .find((route: { uri: string }): boolean => {
      return route.uri === LIFT_ROUTE;
    })!
    .handlers.slice(-1)[0]!;
});

beforeEach(() => {
  props = { userId: USER, tenantId: PROJECT };
  next = jest.fn() as unknown as NextFunction;
  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation(async () => {
      return props;
    });
  jest.spyOn(CrowdSecOwnAddressBans, "lift").mockResolvedValue({ ended: 2 });
});

afterEach(() => {
  jest.restoreAllMocks();
  (Response.sendJsonObjectResponse as jest.Mock).mockClear();
});

describe("POST /security-event-connection/:connectionId/crowdsec/lift-ban", () => {
  test.each([
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.SecurityAdmin,
  ])(
    "a %s lifts it through the connection, from the case, and is told how many decisions ended",
    async (permission: Permission) => {
      setPermission(permission);

      await call({
        body: { value: PROXY, securityCaseId: CASE.toString() },
      });

      expect(refusal()).toBeNull();
      expect(CrowdSecOwnAddressBans.lift).toHaveBeenCalledTimes(1);
      expect(
        (CrowdSecOwnAddressBans.lift as jest.Mock).mock.calls[0]![0],
      ).toEqual({
        projectId: PROJECT,
        connectionId: CONNECTION,
        value: PROXY,
        securityCaseId: CASE,
        userId: USER,
      });
      expect(sent()).toEqual({ ended: 2 });
    },
  );

  test.each([Permission.SecurityMember, Permission.SecurityViewer])(
    "a %s, who may not change the connection, is refused with who may, and nothing is lifted",
    async (permission: Permission) => {
      setPermission(permission);

      await call({ body: { value: PROXY } });

      expect(refusal()).toBe(LIFT_CROWDSEC_BAN_REFUSED_MESSAGE);
      expect(CrowdSecOwnAddressBans.lift).not.toHaveBeenCalled();
      expect(sent()).toBeNull();
    },
  );

  test("a connection that is no ID is refused before anything is lifted", async () => {
    setPermission(Permission.SecurityAdmin);

    await call({ connectionId: "not-an-id", body: { value: PROXY } });

    expect(refusal()).toBe("A valid connection ID is required.");
    expect(CrowdSecOwnAddressBans.lift).not.toHaveBeenCalled();
  });

  test("a case that is no ID, or no body at all, names no case, and the lift says what is missing", async () => {
    setPermission(Permission.SecurityAdmin);

    await call({ body: { value: PROXY, securityCaseId: "CASE-12" } });
    await call({ body: "not an object" });

    const calls: Array<Array<unknown>> = (
      CrowdSecOwnAddressBans.lift as jest.Mock
    ).mock.calls;

    expect(calls[0]![0]).toEqual(
      expect.objectContaining({ value: PROXY, securityCaseId: undefined }),
    );
    // The lift refuses an empty value with what to name (CrowdSecOwnAddressBans.lift).
    expect(calls[1]![0]).toEqual(
      expect.objectContaining({ value: "", securityCaseId: undefined }),
    );
  });

  test("a refusal from the lift itself is answered as it says it", async () => {
    setPermission(Permission.SecurityAdmin);
    (CrowdSecOwnAddressBans.lift as jest.Mock).mockImplementation(async () => {
      throw new Error(
        `OneUptime lifts CrowdSec's bans of your own addresses only, and 192.0.2.99 is not one of them. Run sudo cscli decisions delete --ip 192.0.2.99 on the CrowdSec host.`,
      );
    });

    await call({ body: { value: "192.0.2.99" } });

    expect(refusal()).toContain(
      "OneUptime lifts CrowdSec's bans of your own addresses only",
    );
    expect(sent()).toBeNull();
  });
});
