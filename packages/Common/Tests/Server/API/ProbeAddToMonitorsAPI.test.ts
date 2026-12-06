import ProbeAPI from "../../../Server/API/ProbeAPI";
import MasterAdminAuthorization from "../../../Server/Middleware/MasterAdminAuthorization";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import GlobalProbeAddToMonitors from "../../../Server/Utils/Probe/GlobalProbeAddToMonitors";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import GlobalProbeAddToMonitorsUtil, {
  GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE,
} from "../../../Types/Probe/GlobalProbeAddToMonitors";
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
 * /probe/:id/add-to-existing-monitors: ADD TO EXISTING MONITORS, FOR A
 * MASTER ADMIN (#12954).
 *
 * A global probe goes on the monitors of every project that adds global
 * probes to new monitors, so only a master admin may ask how many monitors
 * that is (GET) and add it (POST) - with their own session, never the master
 * API key. Both check the probe's id before they read or write anything; the
 * add names the admin who asked, and answers with how many monitors got it.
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

const ROUTE: string = `/probe/:id${GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE}`;
const PROBE_ID: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const ADMIN_ID: string = "cccccccc-0000-4000-8000-0000000000cc";

let response: ExpressResponse;
let next: Mock;
let count: SpyInstance<typeof GlobalProbeAddToMonitors.count>;
let add: SpyInstance<typeof GlobalProbeAddToMonitors.add>;

async function ask(
  method: "get" | "post",
  id: string = PROBE_ID,
): Promise<JSONObject | undefined> {
  await mockRouter.match(method, ROUTE).handlerFunction(
    {
      params: { id: id },
      body: {},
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

  count = jest.spyOn(GlobalProbeAddToMonitors, "count").mockResolvedValue({
    monitorCount: 340,
  });
  add = jest.spyOn(GlobalProbeAddToMonitors, "add").mockResolvedValue({
    addedMonitorCount: 338,
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GET /probe/:id/add-to-existing-monitors", () => {
  test("is for a master admin's own session", () => {
    expect(mockRouter.match("get", ROUTE).middlewares).toEqual([
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    ]);
  });

  test("answers how many monitors the probe would be added to, and adds it to none", async () => {
    const answer: JSONObject | undefined = await ask("get");

    expect(next).not.toHaveBeenCalled();
    expect(count).toHaveBeenCalledTimes(1);
    expect(count.mock.calls[0]![0].probeId.toString()).toBe(PROBE_ID);
    expect(add).not.toHaveBeenCalled();
    expect(GlobalProbeAddToMonitorsUtil.previewFromJSON(answer!)).toEqual({
      monitorCount: 340,
    });
  });

  test("refuses a probe that is not an id, and counts nothing", async () => {
    await ask("get", "Probe-1");

    expect(count).not.toHaveBeenCalled();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Probe ID is not valid."),
    );
  });

  test("hands on what the count refused", async () => {
    count.mockRejectedValue(
      new BadDataException(
        "Only a global probe can be added to the monitors of every project.",
      ),
    );

    await ask("get");

    expect(next).toHaveBeenCalledWith(
      new BadDataException(
        "Only a global probe can be added to the monitors of every project.",
      ),
    );
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});

describe("POST /probe/:id/add-to-existing-monitors", () => {
  test("is for a master admin's own session", () => {
    expect(mockRouter.match("post", ROUTE).middlewares).toEqual([
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    ]);
  });

  test("adds the probe, names the admin who asked, and answers to how many monitors", async () => {
    const answer: JSONObject | undefined = await ask("post");

    expect(next).not.toHaveBeenCalled();
    expect(add).toHaveBeenCalledTimes(1);

    const asked: {
      probeId: ObjectID;
      addedByUserId?: ObjectID | undefined;
    } = add.mock.calls[0]![0];
    expect(asked.probeId.toString()).toBe(PROBE_ID);
    expect(asked.addedByUserId?.toString()).toBe(ADMIN_ID);

    expect(GlobalProbeAddToMonitorsUtil.resultFromJSON(answer!)).toEqual({
      addedMonitorCount: 338,
    });
  });

  test("refuses a probe that is not an id, and adds nothing", async () => {
    await ask("post", "not-an-id");

    expect(add).not.toHaveBeenCalled();
    expect(next).toHaveBeenCalledWith(
      new BadDataException("Probe ID is not valid."),
    );
  });

  test("hands on what adding refused", async () => {
    add.mockRejectedValue(
      new BadDataException(
        "Only a global probe can be added to the monitors of every project.",
      ),
    );

    await ask("post");

    expect(next).toHaveBeenCalledWith(
      new BadDataException(
        "Only a global probe can be added to the monitors of every project.",
      ),
    );
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});
