import ProbeAPI from "../../../Server/API/ProbeAPI";
import MasterAdminAuthorization from "../../../Server/Middleware/MasterAdminAuthorization";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import GlobalProbeMonitorMove from "../../../Server/Utils/Probe/GlobalProbeMonitorMove";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import GlobalProbeMonitorMoveUtil, {
  GLOBAL_PROBE_MOVE_MONITORS_ROUTE,
  GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD,
} from "../../../Types/Probe/GlobalProbeMonitorMove";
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
 * POST /probe/:id/move-monitors: MOVE MONITORS, FOR A MASTER ADMIN (#12952).
 *
 * A global probe that came back under a new key left its monitors on its
 * old row, and only a master admin may move every monitor of one global
 * probe, in every project, to another - with their own session, never the
 * master API key. The route checks the two ids before it moves anything,
 * names the admin who asked, and answers with how many moved.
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

const ROUTE: string = `/probe/:id${GLOBAL_PROBE_MOVE_MONITORS_ROUTE}`;
const FROM_ID: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const TO_ID: string = "bbbbbbbb-0000-4000-8000-0000000000bb";
const ADMIN_ID: string = "cccccccc-0000-4000-8000-0000000000cc";

let response: ExpressResponse;
let next: Mock;
let move: SpyInstance<typeof GlobalProbeMonitorMove.move>;

async function ask(data: {
  id?: string | undefined;
  body?: unknown;
}): Promise<JSONObject | undefined> {
  await mockRouter.match("post", ROUTE).handlerFunction(
    {
      params: { id: data.id ?? FROM_ID },
      body:
        data.body === undefined
          ? { [GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD]: TO_ID }
          : data.body,
    } as unknown as ExpressRequest,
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

  jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
    kind: "user",
    session: { userId: new ObjectID(ADMIN_ID) },
  } as never);

  move = jest.spyOn(GlobalProbeMonitorMove, "move").mockResolvedValue({
    movedMonitorCount: 12,
    alreadyOnTargetMonitorCount: 2,
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("POST /probe/:id/move-monitors", () => {
  test("is for a master admin's own session", () => {
    expect(mockRouter.match("post", ROUTE).middlewares).toEqual([
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    ]);
  });

  test("moves the monitors, names the admin who asked, and answers how many moved", async () => {
    const answer: JSONObject | undefined = await ask({});

    expect(next).not.toHaveBeenCalled();
    expect(move).toHaveBeenCalledTimes(1);

    const asked: {
      fromProbeId: ObjectID;
      toProbeId: ObjectID;
      movedByUserId?: ObjectID | undefined;
    } = move.mock.calls[0]![0];
    expect(asked.fromProbeId.toString()).toBe(FROM_ID);
    expect(asked.toProbeId.toString()).toBe(TO_ID);
    expect(asked.movedByUserId?.toString()).toBe(ADMIN_ID);

    expect(GlobalProbeMonitorMoveUtil.fromJSON(answer!)).toEqual({
      movedMonitorCount: 12,
      alreadyOnTargetMonitorCount: 2,
    });
  });

  test.each([
    ["no probe to move to", {}],
    ["a probe to move to that is not an id", { toProbeId: "Probe-2" }],
    ["a probe to move to that is not text", { toProbeId: { $ne: "" } }],
    ["no body", null],
  ])("refuses %s, and moves nothing", async (_label: string, body: unknown) => {
    await ask({ body: body });

    expect(move).not.toHaveBeenCalled();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Pick the global probe to move the monitors to."),
    );
  });

  test("refuses a probe to move from that is not an id, and moves nothing", async () => {
    await ask({ id: "not-an-id" });

    expect(move).not.toHaveBeenCalled();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Probe ID is not valid."),
    );
  });

  test("hands on what the move refused", async () => {
    move.mockRejectedValue(
      new BadDataException(
        "The probe to move monitors to is not a global probe.",
      ),
    );

    await ask({});

    expect(next).toHaveBeenCalledWith(
      new BadDataException(
        "The probe to move monitors to is not a global probe.",
      ),
    );
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});
