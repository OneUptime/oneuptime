/*
 * PasswordHash carries a pre-existing TS5.9 diagnostic that fails any suite
 * whose runtime require graph reaches it (DatabaseService, the base class of
 * every concrete service, imports it). Nothing password-related is under
 * test here, so the module is replaced WITH A FACTORY - as
 * BaseAPIGetListParallel.test.ts does, whose harness this suite shares.
 */
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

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
  const DatabaseServiceMock: jest.Mock = jest.fn().mockImplementation(() => {
    return {
      countBy: jest.fn(),
      findBy: jest.fn(),
      findOneById: jest.fn(),
      deleteOneBy: jest.fn(),
      deleteOneById: jest.fn(),
      updateOneById: jest.fn(),
      updateOneBy: jest.fn(),
      create: jest.fn(),
      hardDeleteItemsOlderThanInDays: jest.fn(),
      keepRowsOnDeleteByQuery: jest.fn(),
      setDoNotAllowDelete: jest.fn(),
    };
  });

  function stockOnBeforeFind(findBy: unknown): Promise<unknown> {
    return Promise.resolve(findBy);
  }

  (
    DatabaseServiceMock as unknown as {
      prototype: { onBeforeFind: unknown };
    }
  ).prototype.onBeforeFind = stockOnBeforeFind;

  return DatabaseServiceMock;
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
        getListOrder: jest.fn().mockImplementation(() => {
          return null;
        }),
        createRecordPermissions: [],
        readRecordPermissions: [],
        updateRecordPermissions: [],
        deleteRecordPermissions: [],
      };
    });
  },
);

jest.mock("../../../Server/Services/ProjectService", () => {
  return {
    getCurrentPlan: () => {
      return {
        currentPlan: "Free",
        isSubscriptionUnpaid: false,
      };
    },
  };
});

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...jest.requireActual("../../../Server/EnvironmentConfig"),
    IsBillingEnabled: true,
    LogLevel: "INFO",
    DisableTelemetry: true,
  };
});

import BaseAPI from "../../../Server/API/BaseAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import ReadReplicaRouting from "../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import DatabaseService from "../../../Server/Services/DatabaseService";
import {
  ExpressResponse,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import GenericObject from "../../../Types/GenericObject";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * BaseAPI's reads and the read replica (#12186): with a replica, and only
 * where ReadReplicaRouting says the replica may serve, a list's count and
 * a count ask for it - and a list's page and a record by its id too, of a
 * table that only grows; a record the replica does not have is read again
 * from the primary. Without a replica nothing is asked and every read is
 * asked exactly as it was.
 */

// eslint-disable-next-line @typescript-eslint/typedef
const res = {
  status: jest.fn().mockReturnThis(),
  json: jest.fn().mockReturnThis(),
  send: jest.fn().mockReturnThis(),
} as any as ExpressResponse;

const PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID("bbbbbbbb-0000-4000-8000-000000000001"),
  tenantId: new ObjectID("aaaaaaaa-0000-4000-8000-000000000001"),
};

const RECORD_ID: string = "dddddddd-0000-4000-8000-000000000001";

type ServiceStub = {
  findBy: jest.Mock;
  countBy: jest.Mock;
  findOneById: jest.Mock;
};

function createServiceStub(): ServiceStub {
  const stub: ServiceStub = Object.create(
    (DatabaseService as unknown as { prototype: Record<string, unknown> })
      .prototype,
  ) as ServiceStub;
  stub.findBy = jest.fn(async () => {
    return [];
  });
  stub.countBy = jest.fn(async () => {
    return new PositiveNumber(3);
  });
  stub.findOneById = jest.fn(async () => {
    return { id: "mock" };
  });
  return stub;
}

// A model of the named table, through the mocked base model.
function modelOfTable(tableName: string): { new (): BaseModel } {
  return function (): BaseModel {
    return new (BaseModel as unknown as {
      new (init: GenericObject): BaseModel;
    })({
      tableName: tableName,
      // Its records have no Markdown to serve the pictures of (MarkdownFiles).
      getTenantColumn: (): string | null => {
        return null;
      },
    });
  } as unknown as { new (): BaseModel };
}

function createApi(
  service: ServiceStub,
  tableName: string,
): BaseAPI<BaseModel, DatabaseService<BaseModel>> {
  return new BaseAPI<BaseModel, DatabaseService<BaseModel>>(
    modelOfTable(tableName),
    service as unknown as DatabaseService<BaseModel>,
  );
}

function listRequest(body?: JSONObject): OneUptimeRequest {
  return {
    query: {},
    headers: {},
    ...(body ? { body } : {}),
  } as unknown as OneUptimeRequest;
}

function itemRequest(): OneUptimeRequest {
  return {
    query: {},
    headers: {},
    params: { id: RECORD_ID },
    body: { select: {} },
  } as unknown as OneUptimeRequest;
}

function argsOf(mock: jest.Mock, call: number = 0): Record<string, unknown> {
  return mock.mock.calls[call]?.[0] as Record<string, unknown>;
}

let hasReadReplica: boolean;
let mayReadFromReplica: boolean;
let mayReadFromReplicaSpy: jest.SpyInstance;

beforeEach(() => {
  hasReadReplica = true;
  mayReadFromReplica = true;

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation(async (): Promise<DatabaseCommonInteractionProps> => {
      return { ...PROPS };
    });
  jest
    .spyOn(ReadReplicaRouting, "hasReadReplica")
    .mockImplementation((): boolean => {
      return hasReadReplica;
    });
  mayReadFromReplicaSpy = jest
    .spyOn(ReadReplicaRouting, "mayReadFromReplica")
    .mockImplementation(async (): Promise<boolean> => {
      return mayReadFromReplica;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("BaseAPI reads and the read replica (#12186)", () => {
  describe("without a read replica", () => {
    beforeEach(() => {
      hasReadReplica = false;
    });

    it.each([["Incident"], ["IncidentFeed"]])(
      "the %s table's list, its count, a count and a record are asked as they always were - and nothing is asked of the routing",
      async (tableName: string) => {
        const service: ServiceStub = createServiceStub();
        const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
          service,
          tableName,
        );

        await api.getList(listRequest(), res);
        await api.count(listRequest(), res);
        await api.getItem(itemRequest(), res);

        for (const args of [
          argsOf(service.findBy),
          argsOf(service.countBy, 0),
          argsOf(service.countBy, 1),
          argsOf(service.findOneById),
        ]) {
          expect(Object.keys(args)).not.toContain("useReadReplica");
        }

        expect(argsOf(service.countBy, 1)).toEqual({
          query: {},
          props: PROPS,
        });
        expect(service.findOneById).toHaveBeenCalledTimes(1);
        expect(mayReadFromReplicaSpy).not.toHaveBeenCalled();
      },
    );
  });

  describe("with a read replica that may serve", () => {
    it("a list of a table people edit: its count from the replica, its page from the primary", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "Incident",
      );

      await api.getList(listRequest(), res);

      expect(argsOf(service.countBy)["useReadReplica"]).toBe(true);
      expect(Object.keys(argsOf(service.findBy))).not.toContain(
        "useReadReplica",
      );
      // Asked once for both reads, for the reader and this table.
      expect(mayReadFromReplicaSpy).toHaveBeenCalledTimes(1);
      expect(mayReadFromReplicaSpy).toHaveBeenCalledWith({
        props: PROPS,
        tableName: "Incident",
      });
      expect(Response.sendEntityArrayResponse).toHaveBeenCalledTimes(1);
    });

    it("a list of a table that only grows: its page and its count from the replica", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "IncidentFeed",
      );

      await api.getList(listRequest(), res);

      expect(argsOf(service.countBy)["useReadReplica"]).toBe(true);
      expect(argsOf(service.findBy)["useReadReplica"]).toBe(true);
      expect(mayReadFromReplicaSpy).toHaveBeenCalledTimes(1);
    });

    it("a list without its count, of a table people edit, asks nothing: neither read could be the replica's", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "Incident",
      );

      await api.getList(listRequest({ skipCount: true }), res);

      expect(service.countBy).not.toHaveBeenCalled();
      expect(Object.keys(argsOf(service.findBy))).not.toContain(
        "useReadReplica",
      );
      expect(mayReadFromReplicaSpy).not.toHaveBeenCalled();
    });

    it("a list without its count, of a table that only grows: its page from the replica", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "SmsLog",
      );

      await api.getList(listRequest({ skipCount: true }), res);

      expect(argsOf(service.findBy)["useReadReplica"]).toBe(true);
    });

    it("a count, of any table, from the replica", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "Monitor",
      );

      await api.count(listRequest({ query: { name: "api" } }), res);

      expect(argsOf(service.countBy)).toEqual({
        query: { name: "api" },
        props: PROPS,
        useReadReplica: true,
      });
      expect(Response.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        res,
        { count: 3 },
      );
    });

    it("a record of a table people edit: from the primary, and nothing asked", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "Incident",
      );

      await api.getItem(itemRequest(), res);

      expect(Object.keys(argsOf(service.findOneById))).not.toContain(
        "useReadReplica",
      );
      expect(mayReadFromReplicaSpy).not.toHaveBeenCalled();
    });

    it("a record of a table that only grows: from the replica", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "IncidentStateTimeline",
      );

      await api.getItem(itemRequest(), res);

      expect(service.findOneById).toHaveBeenCalledTimes(1);
      expect(argsOf(service.findOneById)).toEqual({
        id: new ObjectID(RECORD_ID),
        select: {},
        props: PROPS,
        useReadReplica: true,
      });
      expect(Response.sendEntityResponse).toHaveBeenCalledTimes(1);
    });

    it("a record the replica does not have yet is read again from the primary before it is answered", async () => {
      const service: ServiceStub = createServiceStub();
      service.findOneById
        .mockImplementationOnce(async () => {
          return null;
        })
        .mockImplementationOnce(async () => {
          return { id: "from-primary" };
        });

      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "IncidentFeed",
      );

      await api.getItem(itemRequest(), res);

      expect(service.findOneById).toHaveBeenCalledTimes(2);
      expect(argsOf(service.findOneById, 0)["useReadReplica"]).toBe(true);
      expect(argsOf(service.findOneById, 1)).toEqual({
        id: new ObjectID(RECORD_ID),
        select: {},
        props: PROPS,
      });
      expect(Response.sendEntityResponse).toHaveBeenCalledWith(
        expect.anything(),
        res,
        { id: "from-primary" },
        expect.anything(),
        { retiredColumns: [] },
      );
    });

    it("a record neither has is answered as missing (404), once each read", async () => {
      const service: ServiceStub = createServiceStub();
      service.findOneById.mockImplementation(async () => {
        return null;
      });

      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "IncidentFeed",
      );

      await expect(api.getItem(itemRequest(), res)).rejects.toBeInstanceOf(
        NotFoundException,
      );
      expect(service.findOneById).toHaveBeenCalledTimes(2);
    });
  });

  describe("with a read replica that may not serve (a recent write, no project, no one)", () => {
    beforeEach(() => {
      mayReadFromReplica = false;
    });

    it("every read is the primary's, asked as it always was", async () => {
      const service: ServiceStub = createServiceStub();
      const api: BaseAPI<BaseModel, DatabaseService<BaseModel>> = createApi(
        service,
        "IncidentFeed",
      );

      await api.getList(listRequest(), res);
      await api.count(listRequest(), res);
      await api.getItem(itemRequest(), res);

      for (const args of [
        argsOf(service.findBy),
        argsOf(service.countBy, 0),
        argsOf(service.countBy, 1),
        argsOf(service.findOneById),
      ]) {
        expect(Object.keys(args)).not.toContain("useReadReplica");
      }

      expect(service.findOneById).toHaveBeenCalledTimes(1);
    });
  });
});
