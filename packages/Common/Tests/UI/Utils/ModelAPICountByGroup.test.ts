import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { CountByGroupResult } from "../../../Types/Database/CountByGroup";
import Dictionary from "../../../Types/Dictionary";
import UnreadableAnswerException from "../../../Types/Exception/UnreadableAnswerException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import type { SpyInstance } from "jest-mock";

/*
 * THE BROWSER ASKS A GROUPED COUNT (#12436).
 *
 * ModelAPI.countByGroup is how a strip of tiles asks POST
 * <path>/count-by-group: the query as a count sends it, the columns by
 * their names on the model, the project's headers - and it reads back the
 * groups, or says plainly that the answer could not be read. A refusal is
 * thrown, as a count's is.
 */

const PROJECT_ID: string = "12436000-0000-4000-8000-0000000000d1";
const STATUS_ID: string = "12436000-0000-4000-8000-0000000000d2";

interface Sent {
  method: HTTPMethod;
  url: URL;
  data: JSONObject;
  headers: Dictionary<string>;
}

let fetchSpy: SpyInstance;

function sent(): Sent {
  expect(fetchSpy).toHaveBeenCalledTimes(1);
  return fetchSpy.mock.calls[0]![0] as unknown as Sent;
}

beforeEach(() => {
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));

  fetchSpy = jest.spyOn(API, "fetch").mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      {
        groups: [
          {
            values: {
              currentMonitorStatusId: STATUS_ID,
              disableActiveMonitoring: false,
            },
            count: 12,
          },
          {
            values: {
              currentMonitorStatusId: STATUS_ID,
              disableActiveMonitoring: true,
            },
            count: 3,
          },
        ],
        hasMore: false,
      },
      {},
    ) as never,
  ) as unknown as SpyInstance;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ModelAPI.countByGroup", () => {
  test("posts the query and the columns to the model's count-by-group route, with the project's headers, and reads the groups", async () => {
    const result: CountByGroupResult = await ModelAPI.countByGroup<Monitor>({
      modelType: Monitor,
      query: {
        projectId: new ObjectID(PROJECT_ID),
        isArchived: false,
      },
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
    });

    const request: Sent = sent();

    expect(request.method).toBe(HTTPMethod.POST);
    expect(request.url.toString()).toMatch(/\/monitor\/count-by-group$/);
    expect(request.data).toEqual({
      query: {
        projectId: { _type: "ObjectID", value: PROJECT_ID },
        isArchived: false,
      },
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
    });
    expect(request.headers["tenantid"]).toBe(PROJECT_ID);
    expect(request.headers["is-multi-tenant-query"]).toBeUndefined();

    expect(result).toEqual({
      groups: [
        {
          values: {
            currentMonitorStatusId: STATUS_ID,
            disableActiveMonitoring: false,
          },
          count: 12,
        },
        {
          values: {
            currentMonitorStatusId: STATUS_ID,
            disableActiveMonitoring: true,
          },
          count: 3,
        },
      ],
      hasMore: false,
    });
  });

  test("asks across the reader's projects when told to, and at the address it is given", async () => {
    const elsewhere: URL = URL.fromString(
      "https://oneuptime.example.com/api/monitor/count-by-group",
    );

    await ModelAPI.countByGroup<Monitor>({
      modelType: Monitor,
      query: {},
      groupBy: ["monitorType"],
      requestOptions: {
        isMultiTenantRequest: true,
        overrideRequestUrl: elsewhere,
      },
    });

    const request: Sent = sent();

    expect(request.url.toString()).toBe(elsewhere.toString());
    expect(request.headers["is-multi-tenant-query"]).toBe("true");
  });

  test("says an answer it cannot read is one, never a guess", async () => {
    fetchSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, { count: 15 }, {}) as never,
    );

    await expect(
      ModelAPI.countByGroup<Monitor>({
        modelType: Monitor,
        query: {},
        groupBy: ["monitorType"],
      }),
    ).rejects.toBeInstanceOf(UnreadableAnswerException);
  });

  test("throws a refusal, as a count does", async () => {
    const refusal: HTTPErrorResponse = new HTTPErrorResponse(
      400,
      {
        message:
          'Can\'t group by "name": group by a column with few values, such as a status, a kind, a flag or the id of another record.',
      },
      {},
    );

    fetchSpy.mockResolvedValue(refusal as never);

    await expect(
      ModelAPI.countByGroup<Monitor>({
        modelType: Monitor,
        query: {},
        groupBy: ["name"],
      }),
    ).rejects.toBe(refusal);
  });
});
