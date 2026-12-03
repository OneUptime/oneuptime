import CloudResourceAPI from "../../../Server/API/CloudResourceAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import AppPlatformsSummaryReader from "../../../Server/Utils/AppPlatforms/AppPlatformsSummary";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  APP_PLATFORMS_SUMMARY_ROUTE,
  AppPlatformsSummary,
  appPlatformsSummaryToJSON,
} from "../../../Types/Cloud/AppPlatformsSummary";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import UserType from "../../../Types/UserType";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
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
 * POST /cloud-resource/app-platforms-summary (#12437): what the strip on
 * App Platforms' Overview draws, in one request where it asked eleven.
 *
 * The route runs behind UserMiddleware, as a count does, and reads the
 * counts with the caller's own props (AppPlatformsSummaryReader, tested
 * with its reads in Tests/Server/Utils/AppPlatforms): what is under test
 * here is the wiring - the windows read from the body before anything is
 * asked, a request without a project refused, the reader asked with the
 * caller's props, and its answer sent as JSON.
 */

const ROUTE: string = "/cloud-resource/app-platforms-summary";

const PROJECT_ID: ObjectID = new ObjectID(
  "12437000-0000-4000-8000-000000000001",
);

const SUMMARY: AppPlatformsSummary = {
  liveWindowMinutes: 15,
  deploysWindowHours: 24,
  environments: 12437,
  connectedEnvironments: 9001,
  waitingEnvironments: 1436,
  disconnectedEnvironments: 2000,
  environmentsByProvider: { aws: 7000, gcp: 3000, azure: 2437 },
  liveInstances: 5120,
  apps: 25004,
  runningApps: 20017,
  deploys: 311,
};

describe("App Platforms' summary route", () => {
  let props: DatabaseCommonInteractionProps;
  let response: ExpressResponse;
  let next: jest.Mock;
  let getProps: jest.SpyInstance;
  let read: jest.SpyInstance;

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new CloudResourceAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    props = {
      tenantId: PROJECT_ID,
      userId: ObjectID.generate(),
      userType: UserType.User,
    };
    getProps = jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockImplementation(async (): Promise<DatabaseCommonInteractionProps> => {
        return props;
      });
    read = jest
      .spyOn(AppPlatformsSummaryReader, "read")
      .mockResolvedValue(SUMMARY);

    response = {
      cookie: jest.fn(),
      send: jest.fn(),
      json: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as ExpressResponse;
    next = jest.fn();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function post(body: unknown): Promise<ExpressRequest> {
    const request: ExpressRequest = {
      params: {},
      body,
      query: {},
      cookies: {},
      headers: {},
      socket: {},
      ips: [],
    } as unknown as ExpressRequest;

    await mockRouter
      .match("post", ROUTE)
      .handlerFunction(request, response, next as unknown as NextFunction);

    return request;
  }

  function passedOn(): unknown {
    expect(next).toHaveBeenCalledTimes(1);
    return next.mock.calls[0]?.[0];
  }

  describe("registration", () => {
    test("is the model's CRUD path and the route's own name, posted", () => {
      expect(new CloudResource().getCrudApiPath()?.toString()).toBe(
        "/cloud-resource",
      );
      expect(APP_PLATFORMS_SUMMARY_ROUTE).toBe("/app-platforms-summary");
      expect(mockRouter.match("post", ROUTE).method).toBe("POST");
      expect(() => {
        return mockRouter.match("get", ROUTE);
      }).toThrow();
    });

    test("runs behind UserMiddleware alone, as a count does", () => {
      expect(mockRouter.match("post", ROUTE).middlewares).toEqual([
        UserMiddleware.getUserMiddleware,
      ]);
    });

    test("keeps the table's CRUD routes, the grouped count among them", () => {
      for (const uri of [
        "/cloud-resource/get-list",
        "/cloud-resource/count",
        "/cloud-resource/count-by-group",
        "/cloud-resource/:id/get-item",
      ]) {
        expect(mockRouter.match("post", uri).method).toBe("POST");
      }
    });

    /*
     * Express answers a path with the first route that matches it, and the
     * CRUD routes come first: none of them may take the summary's path for
     * an id.
     */
    test("no route before it takes its path for another", () => {
      const before: Array<{ method: string; uri: string }> =
        mockRouter.routes.slice(
          0,
          mockRouter.routes.findIndex(
            (route: { method: string; uri: string }): boolean => {
              return route.method === "POST" && route.uri === ROUTE;
            },
          ),
        );

      expect(before.length).toBeGreaterThan(0);
      for (const route of before) {
        if (route.method !== "POST") {
          continue;
        }

        const pattern: RegExp = new RegExp(
          `^${route.uri.replace(/:[a-zA-Z]+/g, "[^/]+")}$`,
        );

        expect(pattern.test(ROUTE)).toBe(false);
      }
    });
  });

  describe("the answer", () => {
    test("is the summary, read with the caller's own props in the strip's windows", async () => {
      const request: ExpressRequest = await post({});

      expect(getProps).toHaveBeenCalledWith(request);
      expect(read).toHaveBeenCalledTimes(1);
      expect(read).toHaveBeenCalledWith({
        props,
        windows: { liveWindowMinutes: 15, deploysWindowHours: 24 },
      });
      expect((read.mock.calls[0]?.[0] as { props: unknown }).props).toBe(props);

      expect(Response.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
      const [sentRequest, sentResponse, body]: Array<unknown> = (
        Response.sendJsonObjectResponse as jest.Mock
      ).mock.calls[0] as Array<unknown>;

      expect(sentRequest).toBe(request);
      expect(sentResponse).toBe(response);
      expect(body).toEqual(appPlatformsSummaryToJSON(SUMMARY));
      expect((body as JSONObject)["environments"]).toBe(12437);
      expect(next).not.toHaveBeenCalled();
    });

    test("in the windows the request names", async () => {
      await post({ liveWindowMinutes: 60, deploysWindowHours: 168 });

      expect(read).toHaveBeenCalledWith({
        props,
        windows: { liveWindowMinutes: 60, deploysWindowHours: 168 },
      });
    });

    test.each([undefined, null, "", []])(
      "in the strip's windows for a body of %p",
      async (body: unknown) => {
        await post(body);

        expect(read).toHaveBeenCalledWith({
          props,
          windows: { liveWindowMinutes: 15, deploysWindowHours: 24 },
        });
      },
    );
  });

  describe("what it refuses", () => {
    test.each([
      [{ liveWindowMinutes: 0 }, "liveWindowMinutes"],
      [{ liveWindowMinutes: "15" }, "liveWindowMinutes"],
      [{ deploysWindowHours: 1.5 }, "deploysWindowHours"],
      [{ deploysWindowHours: 366 * 24 + 1 }, "deploysWindowHours"],
    ])(
      "a window named wrongly (%p), before anything is read",
      async (body: JSONObject, field: string) => {
        await post(body);

        const thrown: unknown = passedOn();

        expect(thrown).toBeInstanceOf(BadDataException);
        expect((thrown as Error).message).toContain(field);
        expect(getProps).not.toHaveBeenCalled();
        expect(read).not.toHaveBeenCalled();
        expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
      },
    );

    test("a request without a project: the summary is a project's", async () => {
      props = { userId: ObjectID.generate(), userType: UserType.User };

      await post({});

      const thrown: unknown = passedOn();

      expect(thrown).toBeInstanceOf(BadDataException);
      expect((thrown as Error).message).toContain("Project ID is required");
      expect(read).not.toHaveBeenCalled();
      expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
    });

    test("a request without credentials", async () => {
      props = { tenantId: PROJECT_ID };

      await post({});

      expect(passedOn()).toBeInstanceOf(NotAuthenticatedException);
      expect(read).not.toHaveBeenCalled();
    });

    test("a read that fails is passed on as it is, and nothing is sent", async () => {
      const failure: Error = new Error("No permission to read Cloud Apps.");
      read.mockRejectedValue(failure);

      await post({});

      expect(passedOn()).toBe(failure);
      expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
    });
  });

  describe("App/FeatureSet/BaseAPI/Index.ts", () => {
    // Common's tests cannot import App: the mount is read as text.
    const source: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "App",
        "FeatureSet",
        "BaseAPI",
        "Index.ts",
      ),
      "utf8",
    );

    test("mounts CloudResourceAPI once, under the app's prefix", () => {
      expect(source).toContain(
        'import CloudResourceAPI from "Common/Server/API/CloudResourceAPI";',
      );
      expect(
        source.match(/new CloudResourceAPI\(\)\.getRouter\(\)/g),
      ).toHaveLength(1);
      expect(source).toMatch(
        /app\.use\(\s*`\/\$\{APP_NAME\.toLocaleLowerCase\(\)\}`,\s*(\/\/[^\n]*\n\s*)?new CloudResourceAPI\(\)\.getRouter\(\),?\s*\)/,
      );
    });

    // CloudResourceAPI is the table's BaseAPI: a second would mount its CRUD twice.
    test("mounts no generic BaseAPI of CloudResource beside it", () => {
      expect(source).not.toMatch(/new BaseAPI<\s*CloudResource\s*,/);
    });
  });
});
