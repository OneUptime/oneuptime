import BaseAPI from "../../../Server/API/BaseAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import ReadReplicaRouting from "../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import MonitorService, {
  Service as MonitorServiceType,
} from "../../../Server/Services/MonitorService";
import {
  NextFunction,
  OneUptimeRequest,
  OneUptimeResponse,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { CountByGroupResult } from "../../../Types/Database/CountByGroup";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import UserType from "../../../Types/UserType";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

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
    setNoCacheHeaders: jest.fn(),
  };
});

jest.mock("../../../Server/Utils/Logger");

/*
 * POST /<a table's path>/count-by-group (#12436): how many of the records a
 * query matches there are of each value of a few columns, in one read. The
 * Monitors list's strip of tiles asked one count a tile; it asks this once.
 *
 * Every table's CRUD API answers it beside /count, as /count is answered:
 * behind the same middleware, the count's own hook first, the query read
 * from the body as a count reads it, the caller's own props, the read
 * replica where a count may read from it. The columns are read from the
 * body before anything is asked of the service, and a list of them that is
 * not one is refused. DatabaseServiceCountByGroup holds the service's side.
 */

const ROUTE: string = "/monitor/count-by-group";

const PROJECT_ID: ObjectID = new ObjectID(
  "12436000-0000-4000-8000-000000000001",
);
const STATUS_ID: string = "12436000-0000-4000-8000-0000000000c1";

const RESULT: CountByGroupResult = {
  groups: [
    {
      values: {
        currentMonitorStatusId: STATUS_ID,
        disableActiveMonitoring: false,
      },
      count: 37,
    },
  ],
  hasMore: false,
};

describe("the grouped count's route", () => {
  let api: BaseAPI<Monitor, MonitorServiceType>;
  let request: OneUptimeRequest;
  let response: OneUptimeResponse;
  let next: jest.Mock;
  let props: DatabaseCommonInteractionProps;
  let countByGroup: jest.SpyInstance;

  async function post(body: unknown): Promise<void> {
    request.body = body;

    await mockRouter
      .match("post", ROUTE)
      .handlerFunction(request, response, next as unknown as NextFunction);
  }

  function routeAt(uri: string): { middlewares: Array<unknown> } | undefined {
    return mockRouter.routes.find(
      (candidate: { method: string; uri: string }): boolean => {
        return candidate.method === "POST" && candidate.uri === uri;
      },
    ) as { middlewares: Array<unknown> } | undefined;
  }

  beforeEach(() => {
    jest.clearAllMocks();
    mockRouter.routes.length = 0;

    api = new BaseAPI<Monitor, MonitorServiceType>(Monitor, MonitorService);

    props = {
      tenantId: PROJECT_ID,
      userId: ObjectID.generate(),
      userType: UserType.User,
    };

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockImplementation(async () => {
        return props;
      });

    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(false);

    countByGroup = jest
      .spyOn(MonitorService, "countByGroup")
      .mockResolvedValue(RESULT as never);

    request = { headers: {}, params: {} } as unknown as OneUptimeRequest;
    response = {
      send: jest.fn(),
      json: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as OneUptimeResponse;
    next = jest.fn();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("sits beside the count, under the table's own path, behind the same middleware", () => {
    const route: { middlewares: Array<unknown> } | undefined = routeAt(ROUTE);
    const count: { middlewares: Array<unknown> } | undefined =
      routeAt("/monitor/count");

    expect(route).toBeDefined();
    expect(count).toBeDefined();
    expect(route!.middlewares).toEqual(count!.middlewares);
    expect(route!.middlewares).toEqual([UserMiddleware.getUserMiddleware]);
  });

  it("hands the query and the columns to the service, as the caller, and answers the groups", async () => {
    const query: JSONObject = JSONFunctions.serialize({
      projectId: PROJECT_ID,
      isArchived: false,
    } as JSONObject) as JSONObject;

    await post({
      query: query,
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
    });

    expect(next).not.toHaveBeenCalled();
    expect(countByGroup).toHaveBeenCalledTimes(1);

    const asked: {
      query: JSONObject;
      groupBy: Array<string>;
      props: DatabaseCommonInteractionProps;
      useReadReplica?: boolean;
    } = countByGroup.mock.calls[0]![0];

    // The query as a count reads it: deserialized.
    expect(asked.query["projectId"]).toBeInstanceOf(ObjectID);
    expect(asked.query["projectId"]!.toString()).toBe(PROJECT_ID.toString());
    expect(asked.query["isArchived"]).toBe(false);
    expect(asked.groupBy).toEqual([
      "currentMonitorStatusId",
      "disableActiveMonitoring",
    ]);
    expect(asked.props).toBe(props);
    expect(asked.useReadReplica).toBeUndefined();

    expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
      request,
      response,
      {
        groups: [
          {
            values: {
              currentMonitorStatusId: STATUS_ID,
              disableActiveMonitoring: false,
            },
            count: 37,
          },
        ],
        hasMore: false,
      },
    );
  });

  it("asks the count's own hook first, as a count does", async () => {
    const order: Array<string> = [];

    jest
      .spyOn(
        api as unknown as { onBeforeCount: () => Promise<void> },
        "onBeforeCount",
      )
      .mockImplementation(async () => {
        order.push("onBeforeCount");
      });
    countByGroup.mockImplementation(async () => {
      order.push("countByGroup");
      return RESULT;
    });

    await post({ groupBy: ["monitorType"] });

    expect(order).toEqual(["onBeforeCount", "countByGroup"]);
  });

  it("counts every record the caller reads when the body names no query", async () => {
    await post({ groupBy: ["monitorType"] });

    expect(countByGroup.mock.calls[0]![0].query).toEqual({});
  });

  it("reads from the read replica where a count may", async () => {
    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(true);
    jest
      .spyOn(ReadReplicaRouting, "mayReadFromReplica")
      .mockResolvedValue(true as never);

    await post({ groupBy: ["monitorType"] });

    expect(countByGroup.mock.calls[0]![0].useReadReplica).toBe(true);
  });

  it.each([
    ["no columns", {}],
    ["a column not in a list", { groupBy: "monitorType" }],
    ["too many columns", { groupBy: ["a", "b", "c", "d"] }],
    ["a name that is SQL", { groupBy: ['monitorType" FROM x --'] }],
  ])(
    "refuses %s before anything is asked of the service",
    async (_what: string, body: JSONObject) => {
      await post(body);

      expect(countByGroup).not.toHaveBeenCalled();
      expect(next).toHaveBeenCalledTimes(1);
      expect(next.mock.calls[0]![0]).toBeInstanceOf(BadDataException);
      expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
    },
  );

  it("passes on what the service refuses", async () => {
    const refusal: BadDataException = new BadDataException(
      'Can\'t group by "name": group by a column with few values, such as a status, a kind, a flag or the id of another record.',
    );

    countByGroup.mockRejectedValue(refusal);

    await post({ groupBy: ["name"] });

    expect(next).toHaveBeenCalledWith(refusal);
  });

  it("is one of the routes every table's CRUD API registers, decided as reads are", () => {
    const baseAPI: string = fs.readFileSync(
      path.join(__dirname, "../../../Server/API/BaseAPI.ts"),
      "utf8",
    );

    expect(baseAPI).toContain(
      "`${new this.entityType().getCrudApiPath()?.toString()}${COUNT_BY_GROUP_ROUTE}`",
    );
  });
});
