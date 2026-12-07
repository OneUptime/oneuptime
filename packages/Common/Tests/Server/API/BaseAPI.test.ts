/* eslint-disable no-loop-func */
import BaseAPI from "../../../Server/API/BaseAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import DatabaseService from "../../../Server/Services/DatabaseService";
import ProjectService from "../../../Server/Services/ProjectService";
import Express, {
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import SelectPermission from "../../../Server/Types/Database/Permissions/SelectPermission";
import { mockRouter } from "./Helpers";
import { describe, expect, it } from "@jest/globals";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import BadDataException from "../../../Types/Exception/BadDataException";
import BadRequestException from "../../../Types/Exception/BadRequestException";
import GenericObject from "../../../Types/GenericObject";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";
import getJestMockFunction, { MockFunction } from "../../MockType";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
    sendJsonObjectResponse: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn().mockImplementation((...args: []) => {
      return args;
    }),
  };
});

jest.mock("../../../Server/Services/DatabaseService", () => {
  return jest.fn().mockImplementation(() => {
    return {
      countBy: () => {
        return new PositiveNumber(42);
      },
      findBy: () => {
        return [{ id: "mock" }];
      },
      findOneById: jest.fn().mockImplementation(() => {
        return { id: "mock" };
      }),
      deleteOneBy: jest.fn(),
      deleteOneById: jest.fn(),
      updateOneById: jest.fn(),
      updateOneBy: jest.fn(),
      create: jest.fn().mockImplementation((...args: []) => {
        return args;
      }),
      hardDeleteItemsOlderThanInDays: jest.fn(),
      keepRowsOnDeleteByQuery: jest.fn(),
      setDoNotAllowDelete: jest.fn(),
    };
  });
});

jest.mock(
  "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel",
  () => {
    return jest.fn().mockImplementation((initObject: GenericObject) => {
      return {
        ...initObject,
        getCrudApiPath: jest.fn().mockImplementation(() => {
          return "/mock";
        }),
        getTableColumnMetadata: jest.fn().mockImplementation(() => {
          return null;
        }),
        /*
         * BaseAPI asks every model whether its rows make up an ordered list
         * (Types/Database/MoveInList) before it adds the move route. This
         * table's make up none, so it has no move route.
         */
        getListOrder: jest.fn().mockImplementation(() => {
          return null;
        }),
        /*
         * BaseAPI's updateItem asks every model for its lists of related
         * records, whose entries an update may add and take off one at a
         * time (Server/Utils/Database/ListEntries). This table has no
         * columns, so it has no lists, and an update writes its data whole.
         */
        getTableColumns: jest.fn().mockImplementation(() => {
          return { columns: [] };
        }),
        /*
         * Modules BaseAPI loads read a model's permission lists when they
         * load: Data Security's issue groups take who may read them from
         * DataSecurityIssue's read list (DataSecurityIssueGroups), and Ask
         * AI's Data Security actions take who may apply a decision to
         * similar findings from DataStoreFinding's update list
         * (DataSecurityButtons) and who may change a store's owners from
         * its owner rows' create and delete lists
         * (DataSecurityStoreActionTools). This table's lists name no one.
         */
        createRecordPermissions: [],
        readRecordPermissions: [],
        updateRecordPermissions: [],
        deleteRecordPermissions: [],
      };
    });
  },
);

/*
 * Shaped like the real module: the service is its default export.
 * CallerPlan reads the plan through require("…/ProjectService").default,
 * so a mock without one gives CommonAPI no service to ask.
 */
jest.mock("../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getCurrentPlan: () => {
        return {
          plan: "Free",
          isSubscriptionUnpaid: false,
        };
      },
    },
  };
});

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...jest.requireActual("../../../Server/EnvironmentConfig"),
    IsBillingEnabled: true,
    LogLevel: "INFO", // Use string literal instead of ConfigLogLevel.INFO
    DisableTelemetry: true,
  };
});

// eslint-disable-next-line @typescript-eslint/typedef
const res = {
  status: jest.fn().mockReturnThis(),
  json: jest.fn().mockReturnThis(),
  send: jest.fn().mockReturnThis(),
} as any as ExpressResponse;

// Valid UUIDs for test fixtures
const TEST_DELETE_ID: string = "550e8400-e29b-41d4-a716-446655440001";
const TEST_COUNT_ID: string = "550e8400-e29b-41d4-a716-446655440002";
const TEST_GET_ID: string = "550e8400-e29b-41d4-a716-446655440003";
const TEST_UPDATE_ID: string = "550e8400-e29b-41d4-a716-446655440004";

const deleteRequest: OneUptimeRequest = {
  params: { id: TEST_DELETE_ID },
  headers: {},
} as unknown as OneUptimeRequest;

const countRequest: OneUptimeRequest = {
  body: { query: { id: TEST_COUNT_ID } },
  headers: {},
} as unknown as OneUptimeRequest;

const getRequest: OneUptimeRequest = {
  params: { id: TEST_GET_ID },
  headers: {},
} as unknown as OneUptimeRequest;

const next: NextFunction = jest.fn();

const TestService: DatabaseService<BaseModel> = new DatabaseService(BaseModel);
let emptyDatabaseCommonInteractionProps: DatabaseCommonInteractionProps = {};

describe("BaseAPI", () => {
  let baseApiInstance: BaseAPI<BaseModel, DatabaseService<BaseModel>>;
  let emptyRequest: OneUptimeRequest = {
    query: {},
    headers: {},
  } as OneUptimeRequest;

  beforeAll(async () => {
    mockRouter.routes.length = 0;
    mockRouter.post.mockClear();
    mockRouter.get.mockClear();
    mockRouter.put.mockClear();
    mockRouter.delete.mockClear();

    baseApiInstance = new BaseAPI(BaseModel, TestService);
    emptyDatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(emptyRequest);
  });

  afterEach(() => {
    jest.clearAllMocks();

    emptyRequest = {
      query: {},
      headers: {},
    } as OneUptimeRequest;
  });

  describe("constructor", () => {
    it("should construct and set up routes", () => {
      expect(Express.getRouter().post).toHaveBeenCalledWith(
        "/mock",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().post).toHaveBeenCalledWith(
        "/mock/get-list",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().get).toHaveBeenCalledWith(
        "/mock/get-list",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().post).toHaveBeenCalledWith(
        "/mock/count",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().post).toHaveBeenCalledWith(
        "/mock/:id/get-item",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().put).toHaveBeenCalledWith(
        "/mock/:id",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().post).toHaveBeenCalledWith(
        "/mock/:id/update-item",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().delete).toHaveBeenCalledWith(
        "/mock/:id",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );

      expect(Express.getRouter().post).toHaveBeenCalledWith(
        "/mock/:id/delete-item",
        UserMiddleware.getUserMiddleware,
        expect.any(Function),
      );
    });

    it("does not register state-changing GET aliases", () => {
      const registeredGetPaths: Array<string> = mockRouter.routes
        .filter((route: { method: string }) => {
          return route.method === "GET";
        })
        .map((route: { uri: string }) => {
          return route.uri;
        });

      expect(registeredGetPaths).not.toContain("/mock/:id/update-item");
      expect(registeredGetPaths).not.toContain("/mock/:id/delete-item");
    });

    it("keeps read-only GET compatibility routes", () => {
      const registeredGetPaths: Array<string> = mockRouter.routes
        .filter((route: { method: string }) => {
          return route.method === "GET";
        })
        .map((route: { uri: string }) => {
          return route.uri;
        });

      expect(registeredGetPaths).toContain("/mock/get-list");
      expect(registeredGetPaths).toContain("/mock/:id/get-item");
    });
  });

  describe("routes", () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const checkRoutes = [
      ["POST", "/mock", "createItem"],
      ["POST", "/mock/get-list", "getList"],
      ["GET", "/mock/get-list", "getList"],
      ["POST", "/mock/count", "count"],
      ["POST", "/mock/:id/get-item", "getItem"],
      ["GET", "/mock/:id/get-item", "getItem"],
      ["PUT", "/mock/:id", "updateItem"],
      ["POST", "/mock/:id/update-item", "updateItem"],
      ["DELETE", "/mock/:id", "deleteItem"],
      ["POST", "/mock/:id/delete-item", "deleteItem"],
    ] as [string, string, string][];

    for (const [method, uri, shouldBeCalled] of checkRoutes) {
      describe(`${method} ${uri}`, () => {
        it(`should call ${shouldBeCalled}`, async () => {
          const spy: jest.SpyInstance = jest.spyOn(
            baseApiInstance as any,
            shouldBeCalled as any,
          );
          await mockRouter
            .match(method, uri)
            .handlerFunction(emptyRequest, res, next);
          expect(spy).toHaveBeenCalledWith(emptyRequest, res);
        });

        it("should call next(err) on exception", async () => {
          const error: Error = new Error("Mocked Error");
          jest
            .spyOn(baseApiInstance as any, shouldBeCalled as any)
            .mockImplementationOnce(() => {
              throw error;
            });
          const next: MockFunction = getJestMockFunction();
          await mockRouter
            .match(method, uri)
            .handlerFunction(emptyRequest, res, next);
          expect(next).toHaveBeenCalledWith(error);
        });
      });
    }
  });

  describe("getTenantId", () => {
    it("should return null if there is no tennatId", () => {
      expect(baseApiInstance.getTenantId(emptyRequest)).toEqual(null);
    });

    it("should return ObjectID if tennantId is passed", () => {
      const tenantId: ObjectID = new ObjectID("123");
      const tenantRequest: OneUptimeRequest = {
        tenantId,
      } as OneUptimeRequest;
      expect(baseApiInstance.getTenantId(tenantRequest)).toEqual(tenantId);
    });
  });

  describe("getDatabaseCommonInteractionProps", () => {
    let request: OneUptimeRequest;

    beforeEach(() => {
      request = {
        userType: undefined,
        userAuthorization: undefined,
        userGlobalAccessPermission: undefined,
        userTenantAccessPermission: undefined,
        tenantId: undefined,
        headers: {},
      } as unknown as OneUptimeRequest;
    });

    it("should initialize props with undefined values", async () => {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props).toEqual(
        expect.objectContaining({
          tenantId: undefined,
          userGlobalAccessPermission: undefined,
          userTenantAccessPermission: undefined,
          userId: undefined,
          userType: undefined,
          isMultiTenantRequest: undefined,
        }),
      );
    });

    it("should set userId if userAuthorization is present", async () => {
      request.userAuthorization = { userId: new ObjectID("123") } as any;
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props.userId).toEqual(new ObjectID("123"));
    });

    it("should set userGlobalAccessPermission if present in the request", async () => {
      request.userGlobalAccessPermission = { canEdit: true } as any;
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props.userGlobalAccessPermission).toEqual({ canEdit: true });
    });

    it("should set userTenantAccessPermission if present in the request", async () => {
      request.userTenantAccessPermission = { canView: true } as any;
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props.userTenantAccessPermission).toEqual({ canView: true });
    });

    it("should set tenantId if present in the request", async () => {
      request.tenantId = new ObjectID("456");
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props.tenantId).toEqual(new ObjectID("456"));
    });

    it("should set isMultiTenantRequest based on headers", async () => {
      request.headers["is-multi-tenant-query"] = "true";
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props.isMultiTenantRequest).toBe(true);
    });

    describe("when billing is enabled", () => {
      it("should set currentPlan and isSubscriptionUnpaid if tenantId is present", async () => {
        request.tenantId = new ObjectID("789");
        // eslint-disable-next-line @typescript-eslint/typedef
        const plan = {
          plan: "Free" as PlanType,
          isSubscriptionUnpaid: false,
        };
        jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue(plan);

        const props: DatabaseCommonInteractionProps =
          await CommonAPI.getDatabaseCommonInteractionProps(request);
        expect(props.currentPlan).toBe("Free");
        expect(props.isSubscriptionUnpaid).toBe(false);
      });

      it("should set currentPlan and isSubscriptionUnpaid to undefined if tenantId is not present", async () => {
        const props: DatabaseCommonInteractionProps =
          await CommonAPI.getDatabaseCommonInteractionProps(request);
        expect(props.currentPlan).toBeUndefined();
        expect(props.isSubscriptionUnpaid).toBeUndefined();
      });
    });

    it("should set isMasterAdmin if userType is MasterAdmin", async () => {
      request.userType = UserType.MasterAdmin;
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(request);
      expect(props.isMasterAdmin).toBe(true);
    });
  });

  describe("getList", () => {
    it("should call onBeforeList", async () => {
      const onBeforeListSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance as any,
        "onBeforeList",
      );
      await baseApiInstance.getList(emptyRequest, res);
      expect(onBeforeListSpy).toHaveBeenCalledWith(emptyRequest, res);
    });

    it("should call service.findBy with the correct parameters", async () => {
      const findBySpy: jest.SpyInstance = jest.spyOn(TestService, "findBy");
      await baseApiInstance.getList(emptyRequest, res);
      expect(findBySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          skip: expect.any(PositiveNumber),
          limit: expect.any(PositiveNumber),
          query: {},
          select: {},
          sort: {},
          props: emptyDatabaseCommonInteractionProps,
        }),
      );
    });

    it("should call service.count with the correct parameters", async () => {
      const findBySpy: jest.SpyInstance = jest.spyOn(TestService, "countBy");
      await baseApiInstance.getList(emptyRequest, res);
      expect(findBySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          query: {},
          props: emptyDatabaseCommonInteractionProps,
        }),
      );
    });

    it("should return values retrieved from service", async () => {
      const result: [
        Request,
        Response,
        GenericObject,
        PositiveNumber,
        GenericObject,
      ] = (await baseApiInstance.getList(emptyRequest, res)) as any;
      expect(result[2]).toEqual([{ id: "mock" }]);
      expect(result[3]).toEqual(new PositiveNumber(42));
    });

    it("should parse query, select, sort from body", async () => {
      emptyRequest.body = {
        query: { skip: 10, limit: 10, query: "query" },
        select: { id: ["selected"] },
        sort: { _id: "Descending" },
      };
      const findBySpy: jest.SpyInstance = jest.spyOn(TestService, "findBy");
      await baseApiInstance.getList(emptyRequest, res);
      expect(findBySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          skip: expect.any(PositiveNumber),
          limit: expect.any(PositiveNumber),
          query: { limit: 10, query: "query", skip: 10 },
          select: { id: ["selected"] },
          sort: { _id: "Descending" },
          props: emptyDatabaseCommonInteractionProps,
        }),
      );
    });

    it("should throw BadRequestException if limit is greater than LIMIT_PER_PROJECT", async () => {
      emptyRequest.query["limit"] = (LIMIT_PER_PROJECT + 1).toString();
      await expect(baseApiInstance.getList(emptyRequest, res)).rejects.toThrow(
        BadRequestException,
      );
    });

    it("should throw BadDataException if limit is less than 0", async () => {
      emptyRequest.query["limit"] = "-1";
      await expect(baseApiInstance.getList(emptyRequest, res)).rejects.toThrow(
        BadDataException,
      );
    });

    /*
     * A read that asks for only the columns its caller may read
     * (readableColumnsOnly, #12183) is read without the others: the select
     * SelectPermission.withoutUnreadableColumns leaves it.
     */
    it("reads the select without the columns its caller may not read, when it asks", async () => {
      const without: jest.SpyInstance = jest
        .spyOn(SelectPermission, "withoutUnreadableColumns")
        .mockReturnValue({ _id: true } as never);
      const findBySpy: jest.SpyInstance = jest.spyOn(TestService, "findBy");

      try {
        emptyRequest.body = {
          select: { _id: true, name: true },
          readableColumnsOnly: true,
        };
        await baseApiInstance.getList(emptyRequest, res);

        expect(without).toHaveBeenCalledWith(
          BaseModel,
          { _id: true, name: true },
          emptyDatabaseCommonInteractionProps,
        );
        expect(findBySpy).toHaveBeenCalledWith(
          expect.objectContaining({ select: { _id: true } }),
        );
      } finally {
        without.mockRestore();
      }
    });

    it("reads the select as it came when the read does not ask", async () => {
      const without: jest.SpyInstance = jest.spyOn(
        SelectPermission,
        "withoutUnreadableColumns",
      );
      const findBySpy: jest.SpyInstance = jest.spyOn(TestService, "findBy");

      try {
        emptyRequest.body = { select: { _id: true, name: true } };
        await baseApiInstance.getList(emptyRequest, res);

        expect(without).not.toHaveBeenCalled();
        expect(findBySpy).toHaveBeenCalledWith(
          expect.objectContaining({ select: { _id: true, name: true } }),
        );
      } finally {
        without.mockRestore();
      }
    });

    it("should use DEFAULT_LIMIT when limit is 0 (falsy value fallback)", async () => {
      /*
       * When limit is 0, parseInt("0", 10) returns 0 which is falsy,
       * so the code falls back to DEFAULT_LIMIT via || operator
       */
      emptyRequest.query["limit"] = "0";
      // This should NOT throw since limit=0 is converted to DEFAULT_LIMIT
      await expect(
        baseApiInstance.getList(emptyRequest, res),
      ).resolves.toBeDefined();
    });
  });

  describe("getCount", () => {
    it("should call onBeforeCount lifecycle method", async () => {
      const onBeforeCountSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance as any,
        "onBeforeCount",
      );

      await baseApiInstance.count(emptyRequest, res);
      expect(onBeforeCountSpy).toHaveBeenCalledWith(emptyRequest, res);
    });

    it("should process empty query if no body is provided", async () => {
      const countBySpy: jest.SpyInstance = jest.spyOn(TestService, "countBy");
      await baseApiInstance.count(emptyRequest, res);
      expect(countBySpy).toHaveBeenCalledWith({
        query: {},
        props: emptyDatabaseCommonInteractionProps,
      });
    });

    it("should process provided query", async () => {
      const countBySpy: jest.SpyInstance = jest.spyOn(TestService, "countBy");
      await baseApiInstance.count(countRequest, res);
      expect(countBySpy).toHaveBeenCalledWith({
        query: { id: TEST_COUNT_ID },
        props: emptyDatabaseCommonInteractionProps,
      });
    });

    it("should call the countBy method of the service with the correct parameters", async () => {
      const findBySpy: jest.SpyInstance = jest.spyOn(TestService, "countBy");
      await baseApiInstance.count(countRequest, res);
      expect(findBySpy).toHaveBeenCalledWith({
        query: { id: TEST_COUNT_ID },
        props: emptyDatabaseCommonInteractionProps,
      });
    });

    it("should send a json response with the count", async () => {
      await baseApiInstance.count(emptyRequest, res);
      expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
        emptyRequest,
        res,
        {
          count: 42,
        },
      );
    });
  });

  describe("getItem", () => {
    it("should call onBeforeGet lifecycle method", async () => {
      const onBeforeGetSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance as any,
        "onBeforeGet",
      );
      await baseApiInstance.getItem(getRequest, res);
      expect(onBeforeGetSpy).toHaveBeenCalledWith(getRequest, res);
    });

    it("should call service.findOneById", async () => {
      const findOneByIdSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "findOneById",
      );
      await baseApiInstance.getItem(getRequest, res);
      expect(findOneByIdSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: new ObjectID(TEST_GET_ID),
          props: emptyDatabaseCommonInteractionProps,
          select: {},
        }),
      );
    });

    it("should interpret body.select", async () => {
      const findOneByIdSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "findOneById",
      );
      const getRequestWithSelect: OneUptimeRequest = {
        ...getRequest,
        ...{ body: { select: { id: true } } },
      } as unknown as OneUptimeRequest;

      await baseApiInstance.getItem(getRequestWithSelect, res);
      expect(findOneByIdSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: new ObjectID(TEST_GET_ID),
          props: emptyDatabaseCommonInteractionProps,
          select: { id: true },
        }),
      );
    });

    // Asked in the query string, as a GET of one record asks it (#12183).
    it("reads the select without the columns its caller may not read, when it asks", async () => {
      const without: jest.SpyInstance = jest
        .spyOn(SelectPermission, "withoutUnreadableColumns")
        .mockReturnValue({ _id: true } as never);
      const findOneByIdSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "findOneById",
      );

      try {
        await baseApiInstance.getItem(
          {
            ...getRequest,
            query: { readableColumnsOnly: "true" },
            body: { select: { _id: true, name: true } },
          } as unknown as OneUptimeRequest,
          res,
        );

        expect(without).toHaveBeenCalledWith(
          BaseModel,
          { _id: true, name: true },
          emptyDatabaseCommonInteractionProps,
        );
        expect(findOneByIdSpy).toHaveBeenCalledWith(
          expect.objectContaining({
            id: new ObjectID(TEST_GET_ID),
            select: { _id: true },
          }),
        );
      } finally {
        without.mockRestore();
      }
    });

    it("should return EntityResponse", async () => {
      const sendEntityResponseSpy: jest.SpyInstance = jest.spyOn(
        Response as any,
        "sendEntityResponse",
      );
      await baseApiInstance.getItem(getRequest, res);
      expect(sendEntityResponseSpy).toHaveBeenCalledWith(
        getRequest,
        res,
        { id: "mock" },
        BaseModel,
        // The select names no retired column (BaseAPIRetiredColumns.test.ts).
        { retiredColumns: [] },
      );
    });
  });

  describe("deleteItem", () => {
    it("should call onBeforeDelete lifecycle method", async () => {
      const onBeforeDeleteSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance as any,
        "onBeforeDelete",
      );
      await baseApiInstance.deleteItem(deleteRequest, res);
      expect(onBeforeDeleteSpy).toHaveBeenCalledWith(deleteRequest, res);
    });

    it("should convert request param id to query", async () => {
      const deleteOneBySpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "deleteOneById",
      );

      await baseApiInstance.deleteItem(deleteRequest, res);

      expect(deleteOneBySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: new ObjectID(TEST_DELETE_ID),
          props: emptyDatabaseCommonInteractionProps,
        }),
      );
    });

    it("should send empty response on success", async () => {
      await baseApiInstance.deleteItem(deleteRequest, res);
      const sendEmptyResponseSpy: jest.SpyInstance = jest.spyOn(
        Response as any,
        "sendEmptySuccessResponse",
      );
      expect(sendEmptyResponseSpy).toHaveBeenCalledWith(deleteRequest, res);
    });
  });

  describe("updateItem", () => {
    let updateRequest: OneUptimeRequest;
    let updateResponse: ExpressResponse;
    let emptyProps: DatabaseCommonInteractionProps;

    beforeEach(() => {
      updateRequest = {
        params: { id: TEST_UPDATE_ID },
        body: { data: { name: "updatedName" } },
        headers: {},
      } as unknown as OneUptimeRequest;

      updateResponse = {
        status: jest.fn().mockReturnThis(),
        json: jest.fn().mockReturnThis(),
        send: jest.fn().mockReturnThis(),
      } as unknown as ExpressResponse;

      emptyProps = {};
    });

    it("should call onBeforeUpdate lifecycle method", async () => {
      const onBeforeUpdateSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance as any,
        "onBeforeUpdate",
      );
      await baseApiInstance.updateItem(updateRequest, updateResponse);
      expect(onBeforeUpdateSpy).toHaveBeenCalledWith(
        updateRequest,
        updateResponse,
      );
    });

    it("should remove forbidden fields from the item", async () => {
      // eslint-disable-next-line @typescript-eslint/typedef
      const itemWithForbiddenFields = {
        _id: "should-be-removed",
        createdAt: "should-be-removed",
        updatedAt: "should-be-removed",
        name: "updatedName",
      };

      updateRequest.body.data = itemWithForbiddenFields;

      const updateOneByIdSpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "updateOneById",
      );

      await baseApiInstance.updateItem(updateRequest, updateResponse);

      expect(updateOneByIdSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          data: { name: "updatedName" },
        }),
      );
    });

    it("should convert request param id to ObjectID for query", async () => {
      await baseApiInstance.updateItem(updateRequest, updateResponse);

      const updateOneBySpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "updateOneById",
      );

      expect(updateOneBySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: new ObjectID(TEST_UPDATE_ID),
        }),
      );
    });

    it("should call the updateOneBy method of the service with correct parameters", async () => {
      await baseApiInstance.updateItem(updateRequest, updateResponse);
      const updateOneBySpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "updateOneById",
      );
      /*
       * A body without miscDataProps still hands the service an empty
       * object, the way createItem always has (BaseAPIUpdateMiscDataProps
       * covers the non-empty cases). The props are the request's: this one
       * names no user, project or permission, and where it came from - the
       * address, place and device every request's props carry for the
       * security emails a write sends (4da45410a15, RequestOriginUtil) - is
       * not known.
       */
      expect(updateOneBySpy).toHaveBeenCalledWith({
        id: new ObjectID(TEST_UPDATE_ID),
        data: { name: "updatedName" },
        miscDataProps: {},
        props: {
          ...emptyProps,
          requestOrigin: {
            ipAddress: undefined,
            location: undefined,
            device: undefined,
          },
        },
      });
    });

    /*
     * A write's hooks send the security emails ("Your password was
     * changed") from the props the route hands the service, so they say
     * which device the change came from only when the route hands it on.
     */
    it("should hand the service where the request came from", async () => {
      updateRequest.headers = { "user-agent": "curl/8.4.0" };

      await baseApiInstance.updateItem(updateRequest, updateResponse);
      const updateOneBySpy: jest.SpyInstance = jest.spyOn(
        baseApiInstance.service,
        "updateOneById",
      );

      expect(updateOneBySpy).toHaveBeenCalledWith(
        expect.objectContaining({
          props: expect.objectContaining({
            requestOrigin: expect.objectContaining({ device: "curl" }),
          }),
        }),
      );
    });

    it("should send empty response on success", async () => {
      await baseApiInstance.updateItem(updateRequest, updateResponse);
      const sendEmptyResponseSpy: jest.SpyInstance = jest.spyOn(
        Response as any,
        "sendEmptySuccessResponse",
      );
      expect(sendEmptyResponseSpy).toHaveBeenCalledWith(
        updateRequest,
        updateResponse,
      );
    });
  });

  /*
   * describe('createItem', () => {
   *     let createRequest: OneUptimeRequest;
   *     let createResponse: ExpressResponse;
   *     let savedItem: BaseModel;
   */

  /*
   *     beforeEach(() => {
   *         createRequest = {
   *             body: {
   *                 data: { version: '1' },
   *                 miscDataProps: { additional: 'info' },
   *             },
   *             headers: {},
   *         } as unknown as OneUptimeRequest;
   */

  /*
   *         createResponse = {
   *             status: jest.fn().mockReturnThis(),
   *             json: jest.fn().mockReturnThis(),
   *             send: jest.fn().mockReturnThis(),
   *         } as unknown as ExpressResponse;
   */

  /*
   *         savedItem = new BaseModel();
   *     });
   */

  /*
   *     it('should call onBeforeCreate lifecycle method', async () => {
   *         const onBeforeCreateSpy: jest.SpyInstance = jest.spyOn(
   *             baseApiInstance as any,
   *             'onBeforeCreate'
   *         );
   *         await baseApiInstance.createItem(createRequest, createResponse);
   *         expect(onBeforeCreateSpy).toHaveBeenCalledWith(
   *             createRequest,
   *             createResponse
   *         );
   *     });
   */

  /*
   *     it('should return EntityResponse with the saved item', async () => {
   *         jest.spyOn(baseApiInstance.service, 'create').mockResolvedValue(
   *             savedItem
   *         );
   *         await baseApiInstance.createItem(createRequest, createResponse);
   *         const sendEntityResponseSpy: jest.SpyInstance = jest.spyOn(
   *             Response as any,
   *             'sendEntityResponse'
   *         );
   *         expect(sendEntityResponseSpy).toHaveBeenCalledWith(
   *             createRequest,
   *             createResponse,
   *             savedItem,
   *             BaseModel
   *         );
   *     });
   * });
   */

  describe("getRouter", () => {
    it("should return an ExpressRouter instance", () => {
      const router: ExpressRouter = baseApiInstance.getRouter();
      expect(router).toBeDefined();
    });
  });

  describe("getEntityName", () => {
    it("should return the name of the entity", () => {
      const entityName: string = baseApiInstance.getEntityName();
      expect(entityName).toBe("mockConstructor");
    });
  });
});
