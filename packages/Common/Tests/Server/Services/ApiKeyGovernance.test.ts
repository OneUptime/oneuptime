import ApiKey from "../../../Models/DatabaseModels/ApiKey";
import ProjectMiddleware from "../../../Server/Middleware/ProjectAuthorization";
import ApiKeyService, {
  ResolvedApiKey,
} from "../../../Server/Services/ApiKeyService";
import ProjectService from "../../../Server/Services/ProjectService";
import APIKeyAccessPermission from "../../../Server/Utils/APIKey/AccessPermission";
import PlanCutoffCredentialAccess from "../../../Server/Utils/Billing/PlanCutoffCredentialAccess";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import {
  OneUptimeRequest,
  OneUptimeResponse,
} from "../../../Server/Utils/Express";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const API_KEY: ObjectID = new ObjectID("13000000-0000-4000-8000-000000000001");
const KEY_ID: ObjectID = new ObjectID("13000000-0000-4000-8000-000000000002");
const PROJECT_ID: ObjectID = new ObjectID(
  "13000000-0000-4000-8000-000000000003",
);

function buildKey(overrides?: Partial<ApiKey>): ApiKey {
  const key: ApiKey = new ApiKey();
  key.id = KEY_ID;
  key.projectId = PROJECT_ID;
  key.name = "CI Deploy Key";
  key.expiresAt = new Date(Date.now() + 60 * 60 * 1000);
  key.isEnabled = true;

  if (overrides) {
    Object.assign(key, overrides);
  }

  return key;
}

let now: number = Date.UTC(2026, 10, 29, 12, 0, 0);

beforeEach(() => {
  now = Date.UTC(2026, 10, 29, 12, 0, 0);
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });

  const internalService: {
    apiKeyCache: { clear: () => void };
    lastUsedWriteThrottle: { clear: () => void };
  } = ApiKeyService as unknown as {
    apiKeyCache: { clear: () => void };
    lastUsedWriteThrottle: { clear: () => void };
  };

  internalService.apiKeyCache.clear();
  internalService.lastUsedWriteThrottle.clear();

  jest
    .spyOn(ApiKeyService, "mayHoldKeysStoredAsWritten")
    .mockResolvedValue(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ApiKey governance (isEnabled kill-switch and throttled lastUsedAt)", () => {
  test("queries only enabled API keys and rejects a disabled row even when unexpired", async () => {
    const findOneBySpy: jest.SpiedFunction<typeof ApiKeyService.findOneBy> =
      jest
        .spyOn(ApiKeyService, "findOneBy")
        .mockResolvedValueOnce(buildKey({ isEnabled: false }) as never);

    const resolved: ResolvedApiKey | null =
      await ApiKeyService.findApiKey(API_KEY);

    expect(resolved).toBeNull();
    expect(findOneBySpy).toHaveBeenCalledTimes(1);
    const firstArg: {
      query: { isEnabled?: boolean };
    } = findOneBySpy.mock.calls[0]?.[0] as {
      query: { isEnabled?: boolean };
    };
    expect(firstArg.query.isEnabled).toBe(true);
  });

  test("clears the API key cache when a key is disabled via update so requests stop immediately", async () => {
    jest
      .spyOn(ApiKeyService, "findOneBy")
      .mockResolvedValueOnce(buildKey({ isEnabled: true }) as never)
      .mockResolvedValueOnce(null as never);

    const beforeDisable: ResolvedApiKey | null =
      await ApiKeyService.findApiKey(API_KEY);
    expect(beforeDisable?.id.toString()).toBe(KEY_ID.toString());

    // Simulate disabling the key (onUpdateSuccess clears apiKeyCache).
    await (
      ApiKeyService as unknown as {
        onUpdateSuccess: (onUpdate: unknown, ids: Array<ObjectID>) => unknown;
      }
    ).onUpdateSuccess({ updateBy: { data: { isEnabled: false } } }, [KEY_ID]);

    const afterDisable: ResolvedApiKey | null =
      await ApiKeyService.findApiKey(API_KEY);
    expect(afterDisable).toBeNull();
    expect(ApiKeyService.findOneBy).toHaveBeenCalledTimes(2);
  });

  test("markUsed stamps lastUsedAt without hooks, skips updatedAt, and throttles repeat writes for 5 minutes", async () => {
    const updateSpy: jest.SpiedFunction<
      typeof ApiKeyService.updateColumnsByIdWithoutHooks
    > = jest
      .spyOn(ApiKeyService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined);

    await ApiKeyService.markUsed(KEY_ID);
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith({
      id: KEY_ID,
      data: {
        lastUsedAt: expect.any(Date),
      },
      skipUpdateDateColumn: true,
    });

    // Repeated calls within the 5-minute throttle window do not hit Postgres.
    now += 2 * 60 * 1000;
    await ApiKeyService.markUsed(KEY_ID);
    expect(updateSpy).toHaveBeenCalledTimes(1);

    // Once the 5-minute window expires, the next call stamps lastUsedAt again.
    now += 4 * 60 * 1000;
    await ApiKeyService.markUsed(KEY_ID);
    expect(updateSpy).toHaveBeenCalledTimes(2);
  });

  test("markUsed swallows database errors so liveness tracking never breaks API authentication", async () => {
    jest
      .spyOn(ApiKeyService, "updateColumnsByIdWithoutHooks")
      .mockRejectedValueOnce(new Error("transient postgres error"));

    await expect(ApiKeyService.markUsed(KEY_ID)).resolves.toBeUndefined();
  });

  test("ProjectAuthorization middleware triggers ApiKeyService.markUsed on valid API key authentication", async () => {
    jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValue({
      id: KEY_ID,
      projectId: PROJECT_ID,
      name: "CI Deploy Key",
    });

    const markUsedSpy: jest.SpiedFunction<typeof ApiKeyService.markUsed> = jest
      .spyOn(ApiKeyService, "markUsed")
      .mockResolvedValue(undefined);

    jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
    jest
      .spyOn(PlanCutoffCredentialAccess, "getRefusal")
      .mockResolvedValue(null);

    const permissions: UserTenantAccessPermission = {
      projectId: PROJECT_ID,
      permissions: [
        {
          permission: Permission.ProjectAdmin,
          labelIds: [],
          _type: "Permission",
        },
      ],
      isBlockPermission: false,
      _type: "UserTenantAccessPermission",
    };

    jest
      .spyOn(APIKeyAccessPermission, "getDefaultApiGlobalPermission")
      .mockResolvedValue({
        projectIds: [PROJECT_ID],
        globalPermissions: [],
        _type: "UserGlobalAccessPermission",
      } as never);

    jest
      .spyOn(APIKeyAccessPermission, "getApiTenantAccessPermission")
      .mockResolvedValue(permissions);

    const req: OneUptimeRequest = {
      headers: {
        apikey: API_KEY.toString(),
      },
      query: {},
    } as unknown as OneUptimeRequest;

    const res: OneUptimeResponse = {} as unknown as OneUptimeResponse;
    const next: jest.Mock = jest.fn();

    await ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware(req, res, next);

    expect(markUsedSpy).toHaveBeenCalledTimes(1);
    expect(markUsedSpy).toHaveBeenCalledWith(KEY_ID);
    expect(next).toHaveBeenCalledTimes(1);
  });
});
