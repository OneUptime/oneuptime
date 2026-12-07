import { mockRouter } from "./Helpers";
import { customDomainCaller } from "./CustomDomainCallers";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import CloudCostGroupAPI, {
  CLOUD_COST_GROUP_SPEND_EXTRAS,
} from "../../../Server/API/CloudCostGroupAPI";
import CloudCostViewAPI from "../../../Server/API/CloudCostViewAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import CloudCostAllocation, {
  CLOUD_COST_ALLOCATION_ALL_EXTRAS,
} from "../../../Server/Utils/CloudCost/CloudCostAllocation";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import CloudCostGroup from "../../../Models/DatabaseModels/CloudCostGroup";
import CloudCostView from "../../../Models/DatabaseModels/CloudCostView";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  CloudCostAllocationGroupResult,
  CloudCostAllocationInterval,
  CloudCostAllocationResult,
} from "../../../Types/Cloud/CloudCostAllocation";
import { CloudCostBasis } from "../../../Types/Cloud/CloudCostBasis";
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
import { SpyInstance } from "jest-mock";

/*
 * WHAT A GROUP'S SPEND AND A VIEW'S ALLOCATION READ (#12255).
 *
 *   POST /cloud-cost-group/:groupId/spend
 *     sends the group's own entry - its figures, what its rules would
 *     match, its services, resources and accounts - with the read's
 *     window and currency, never the view's unallocated spend: so its read
 *     leaves the unallocated tops (and their tag ARRAY JOIN) out, and the
 *     JSON it sends is what it sent before.
 *   POST /cloud-cost-view/:viewId/allocation
 *     sends the whole allocation a view's page draws: its read works out
 *     all of it, as before.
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
    sendErrorResponse: jest.fn(),
  };
});

jest.mock("../../../Server/Utils/Logger");

const VIEW_PATH: string = new CloudCostView().getCrudApiPath()!.toString();
const GROUP_PATH: string = new CloudCostGroup().getCrudApiPath()!.toString();
const ALLOCATION_ROUTE: string = `${VIEW_PATH}/:viewId/allocation`;
const SPEND_ROUTE: string = `${GROUP_PATH}/:groupId/spend`;

const PROJECT_ID: ObjectID = new ObjectID(
  "12255000-0000-4000-8000-0000000000c1",
);
const VIEW_ID: ObjectID = new ObjectID("12255000-0000-4000-8000-0000000000c2");
const GROUP_ID: ObjectID = new ObjectID("12255000-0000-4000-8000-0000000000c3");

type Route = ReturnType<typeof mockRouter.match>;

const GROUP: CloudCostAllocationGroupResult = {
  id: GROUP_ID.toString(),
  name: "Payments",
  order: 1,
  isShared: false,
  cloud: 420,
  lineItems: 0,
  sharedIn: 0,
  sharedOut: 0,
  total: 420,
  previousTotal: 217,
  series: [420],
  wouldMatch: 420,
  topServices: [{ key: "Amazon EC2", amount: 420 }],
  topResources: [{ key: "i-0pay0api", amount: 300 }],
  topAccounts: [{ key: "0192f1a0-1100-7000-8000-00000000ac01", amount: 420 }],
} as CloudCostAllocationGroupResult;

const ALLOCATION: CloudCostAllocationResult = {
  viewId: VIEW_ID.toString(),
  viewName: "By team",
  currency: "USD",
  basis: CloudCostBasis.Billed,
  interval: CloudCostAllocationInterval.Month,
  start: "2026-11-01",
  lastDay: "2026-11-30",
  previousStart: "2026-10-01",
  previousLastDay: "2026-10-31",
  buckets: ["2026-11-01"],
  cloud: 2430,
  lineItems: 0,
  total: 2430,
  previousTotal: 1255.5,
  groups: [GROUP],
  unallocated: {
    cloud: 1650,
    lineItems: 0,
    total: 1650,
    previousTotal: 852.5,
    series: [1650],
    topServices: [],
    topAccounts: [],
    topTagValues: [],
    topOwnerTeams: [],
  },
  readAt: "2026-12-02T12:00:00.000Z",
} as CloudCostAllocationResult;

describe("what a group's spend and a view's allocation read", () => {
  let response: ExpressResponse;
  let readGroup: SpyInstance<typeof CloudCostAllocation.readGroup>;
  let read: SpyInstance<typeof CloudCostAllocation.read>;

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new CloudCostViewAPI();
    new CloudCostGroupAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    const caller: DatabaseCommonInteractionProps = {
      ...customDomainCaller({
        permissions: [Permission.ProjectAdmin],
        projectId: PROJECT_ID,
      }),
      ...ON_HIGHEST_PLAN,
    };

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(caller);
    readGroup = jest
      .spyOn(CloudCostAllocation, "readGroup")
      .mockResolvedValue({ allocation: ALLOCATION, group: GROUP });
    read = jest
      .spyOn(CloudCostAllocation, "read")
      .mockResolvedValue(ALLOCATION);

    response = {
      setHeader: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as ExpressResponse;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function runHandler(
    route: Route,
    params: Record<string, string>,
  ): Promise<Array<unknown>> {
    const handedOn: Array<unknown> = [];

    await route.handlerFunction(
      {
        params,
        query: {},
        headers: {},
        body: { startDate: "2026-11-01", endDate: "2026-11-30" },
      } as unknown as ExpressRequest,
      response,
      ((error?: unknown): void => {
        handedOn.push(error);
      }) as NextFunction,
    );

    return handedOn;
  }

  function sent(): JSONObject {
    const calls: Array<Array<unknown>> = (
      Response.sendJsonObjectResponse as unknown as {
        mock: { calls: Array<Array<unknown>> };
      }
    ).mock.calls;

    expect(calls).toHaveLength(1);

    return calls[0]![2] as JSONObject;
  }

  test("a group's spend reads its own entry, with what its rules would match, and none of the unallocated tops", async () => {
    expect(
      await runHandler(mockRouter.match("post", SPEND_ROUTE), {
        groupId: GROUP_ID.toString(),
      }),
    ).toEqual([]);

    expect(readGroup).toHaveBeenCalledTimes(1);
    expect(readGroup.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT_ID,
      groupId: GROUP_ID,
      extras: CLOUD_COST_GROUP_SPEND_EXTRAS,
    });
    expect(CLOUD_COST_GROUP_SPEND_EXTRAS).toEqual({
      unallocatedTops: false,
      wouldMatch: true,
      groupTops: ["service", "resourceId", "cloudAccountId"],
    });
    // What the group's page draws, unchanged: no unallocated spend in it.
    expect(sent()).toEqual({
      viewId: VIEW_ID.toString(),
      viewName: "By team",
      currency: "USD",
      basis: CloudCostBasis.Billed,
      interval: CloudCostAllocationInterval.Month,
      start: "2026-11-01",
      lastDay: "2026-11-30",
      previousStart: "2026-10-01",
      previousLastDay: "2026-10-31",
      buckets: ["2026-11-01"],
      readAt: "2026-12-02T12:00:00.000Z",
      group: GROUP,
    });
    expect(sent()).not.toHaveProperty("unallocated");
  });

  test("a view's allocation still works out all of it: its page shows every top", async () => {
    expect(
      await runHandler(mockRouter.match("post", ALLOCATION_ROUTE), {
        viewId: VIEW_ID.toString(),
      }),
    ).toEqual([]);

    expect(read).toHaveBeenCalledTimes(1);
    expect(read.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT_ID,
      viewId: VIEW_ID,
    });
    // Told nothing, a read works out all of it.
    expect(read.mock.calls[0]![0].extras).toBeUndefined();
    expect(sent()).toEqual(ALLOCATION);
    expect(CLOUD_COST_ALLOCATION_ALL_EXTRAS.unallocatedTops).toBe(true);
  });
});
