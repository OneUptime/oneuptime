import CommonAPI from "../../../Server/API/CommonAPI";
import ProbeAPI from "../../../Server/API/ProbeAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProbeService from "../../../Server/Services/ProbeService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import ProbeKeyRefusals from "../../../Server/Utils/Probe/ProbeKeyRefusals";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import Probe from "../../../Models/DatabaseModels/Probe";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  PROBE_KEY_REFUSAL_ROUTE,
  ProbeKeyRefusal,
  ProbeKeyRefusalReason,
} from "../../../Types/Probe/ProbeKeyRefusal";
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
 * GET /probe/:id/key-refusal: THE LAST TIME A CUSTOM PROBE WAS REFUSED FOR
 * A WRONG KEY, FOR ITS PAGE (#12958).
 *
 * For a member of the probe's own project who can read its probes. The
 * probe is read as they would read it, so a probe of another project - or a
 * global probe, no project's row - is refused, and its refusal is never
 * read for them. No refusal answers { refusal: null }.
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

const ROUTE: string = `/probe/:id${PROBE_KEY_REFUSAL_ROUTE}`;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: new ObjectID("33333333-3333-4333-8333-333333333333"),
};

const REFUSAL: ProbeKeyRefusal = {
  refusedAt: "2026-12-04T10:32:00.000Z",
  reason: ProbeKeyRefusalReason.KeyReset,
  clientAddress: "203.0.113.5",
  sentVersion: "10.0.1",
  keyResetAt: "2026-12-04T10:15:00.000Z",
};

function probeOf(projectId: ObjectID | null): Probe {
  const probe: Probe = new Probe(PROBE_ID);

  if (projectId) {
    probe.projectId = projectId;
  }

  return probe;
}

let response: ExpressResponse;
let next: Mock;
let findOneById: Mock;
let readRefusal: SpyInstance<typeof ProbeKeyRefusals.readRefusal>;
let canReadTable: SpyInstance<typeof CommonAPI.assertCanReadTable>;

async function ask(
  id: string = PROBE_ID.toString(),
): Promise<JSONObject | undefined> {
  await mockRouter
    .match("get", ROUTE)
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

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockResolvedValue(PROPS);
  jest
    .spyOn(CommonAPI, "assertAuthenticatedProjectMember")
    .mockReturnValue(PROJECT_ID);
  canReadTable = jest
    .spyOn(CommonAPI, "assertCanReadTable")
    .mockImplementation(() => {
      return undefined;
    });

  findOneById = ProbeService.findOneById as unknown as Mock;
  findOneById.mockReset();
  findOneById.mockResolvedValue(probeOf(PROJECT_ID) as never);

  readRefusal = jest
    .spyOn(ProbeKeyRefusals, "readRefusal")
    .mockResolvedValue(REFUSAL);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GET /probe/:id/key-refusal", () => {
  test("is for someone signed in", () => {
    expect(mockRouter.match("get", ROUTE).middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
    ]);
  });

  test("answers the probe's last refusal, the probe read as its member reads it", async () => {
    expect(await ask()).toEqual({
      refusal: {
        refusedAt: "2026-12-04T10:32:00.000Z",
        reason: ProbeKeyRefusalReason.KeyReset,
        clientAddress: "203.0.113.5",
        sentVersion: "10.0.1",
        keyResetAt: "2026-12-04T10:15:00.000Z",
      },
    });
    expect(next).not.toHaveBeenCalled();

    const findArgs: JSONObject = findOneById.mock.calls[0]![0] as JSONObject;
    expect((findArgs["id"] as ObjectID).toString()).toBe(PROBE_ID.toString());
    expect(findArgs["props"]).toBe(PROPS);
    expect(findArgs["select"]).toEqual({ projectId: true });

    expect(readRefusal.mock.calls[0]![0].toString()).toBe(PROBE_ID.toString());
    expect(
      canReadTable.mock.calls.map((call: Array<unknown>) => {
        return (call[0] as { modelType: unknown }).modelType;
      }),
    ).toEqual([Probe]);
  });

  test("a probe not refused answers none", async () => {
    readRefusal.mockResolvedValue(null);

    expect(await ask()).toEqual({ refusal: null });
  });

  test.each([
    ["another project's probe", probeOf(OTHER_PROJECT_ID)],
    ["a global probe", probeOf(null)],
    ["a probe the member cannot read", null],
  ])(
    "refuses %s, and never reads its refusal",
    async (_label: string, probe: Probe | null) => {
      findOneById.mockResolvedValue(probe as never);

      expect(await ask()).toBeUndefined();
      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
      expect(readRefusal).not.toHaveBeenCalled();
    },
  );

  test("refuses an id that is not one", async () => {
    expect(await ask("not-an-id")).toBeUndefined();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Probe ID is not valid."),
    );
  });
});
