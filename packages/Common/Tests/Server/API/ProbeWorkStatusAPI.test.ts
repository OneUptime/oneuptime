import ProbeAPI, {
  PROBE_WORK_STATUS_ROUTE,
} from "../../../Server/API/ProbeAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProbeSchedulingFleetMetrics from "../../../Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import { JSONObject } from "../../../Types/JSON";
import {
  PROBE_WORK_REFUSED_PAGE_AFTER_MS,
  ProbeWorkRefusal,
  ProbeWorkRefusals,
} from "../../../Types/Probe/ProbeWorkRefusals";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * GET /probe/work-status: WHETHER ONEUPTIME HANDS THE PROBES THEIR WORK, FOR
 * A BEHIND PROBE'S PAGE (OneUptime issue #11322).
 *
 * Anyone signed in may ask: the page of every project's probe asks it. The
 * answer says since when the App replicas have answered most probe requests
 * for work busy - while one does, and for ten minutes after - and never
 * which replica, nor any count. With the replicas' views unreadable it
 * says that nothing is known.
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

const NOW: number = Date.parse("2026-11-27T16:00:00.000Z");

function refusal(data: Partial<ProbeWorkRefusal> = {}): ProbeWorkRefusal {
  return {
    replica: "oneuptime-app-7f9c5d8b4-x2kqp:1",
    since: "2026-11-27T04:09:46.000Z",
    lastRefusingAt: "2026-11-27T15:59:00.000Z",
    isRefusingNow: true,
    asked: 90000,
    refused: 89990,
    probes: 57,
    ...data,
  };
}

let response: ExpressResponse;
let next: NextFunction;

async function ask(
  refusals: ProbeWorkRefusals | null,
): Promise<JSONObject | undefined> {
  jest
    .spyOn(ProbeSchedulingFleetMetrics, "readWorkRefusals")
    .mockResolvedValue(refusals);

  await mockRouter
    .match("get", `/probe${PROBE_WORK_STATUS_ROUTE}`)
    .handlerFunction({} as ExpressRequest, response, next);

  const call: Array<unknown> | undefined = (
    Response.sendJsonObjectResponse as jest.Mock
  ).mock.calls[0] as Array<unknown> | undefined;

  return call?.[2] as JSONObject | undefined;
}

beforeEach(() => {
  new ProbeAPI();
  response = {} as ExpressResponse;
  next = jest.fn() as unknown as NextFunction;
  (Response.sendJsonObjectResponse as jest.Mock).mockClear();
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("GET /probe/work-status", () => {
  test("is for anyone signed in", () => {
    const route: { middlewares: Array<unknown> } = mockRouter.match(
      "get",
      `/probe${PROBE_WORK_STATUS_ROUTE}`,
    );

    expect(route.middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
    ]);
  });

  test("while a replica refuses: since when, and nothing else - no replica, no count", async () => {
    const answer: JSONObject | undefined = await ask({
      replicas: [refusal()],
      replicasReporting: 3,
    });

    expect(answer).toEqual({
      isKnown: true,
      refusedSince: "2026-11-27T04:09:46.000Z",
    });
    expect(JSON.stringify(answer)).not.toContain("x2kqp");
  });

  test("replicas that hand out the work: nothing refused", async () => {
    expect(await ask({ replicas: [], replicasReporting: 3 })).toEqual({
      isKnown: true,
      refusedSince: null,
    });
  });

  test("a replica that stopped refusing is said to for ten minutes, while probes catch up, and not after", async () => {
    const stoppedAgo: (ms: number) => ProbeWorkRefusals = (
      ms: number,
    ): ProbeWorkRefusals => {
      return {
        replicas: [
          refusal({
            isRefusingNow: false,
            lastRefusingAt: new Date(NOW - ms).toISOString(),
          }),
        ],
        replicasReporting: 3,
      };
    };

    expect(
      (await ask(stoppedAgo(PROBE_WORK_REFUSED_PAGE_AFTER_MS - 1000)))?.[
        "refusedSince"
      ],
    ).toBe("2026-11-27T04:09:46.000Z");

    (Response.sendJsonObjectResponse as jest.Mock).mockClear();

    expect(
      (await ask(stoppedAgo(PROBE_WORK_REFUSED_PAGE_AFTER_MS)))?.[
        "refusedSince"
      ],
    ).toBeNull();
  });

  test("with the replicas' views unreadable, nothing is known", async () => {
    expect(await ask(null)).toEqual({ isKnown: false, refusedSince: null });
  });

  test("a read that throws goes to the error handler", async () => {
    const error: Error = new Error("boom");

    jest
      .spyOn(ProbeSchedulingFleetMetrics, "readWorkRefusals")
      .mockRejectedValue(error);

    await mockRouter
      .match("get", `/probe${PROBE_WORK_STATUS_ROUTE}`)
      .handlerFunction({} as ExpressRequest, response, next);

    expect(next).toHaveBeenCalledWith(error);
  });
});
