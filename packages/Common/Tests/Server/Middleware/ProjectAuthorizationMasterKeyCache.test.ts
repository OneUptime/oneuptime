import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import User from "../../../Models/DatabaseModels/User";
import ProjectMiddleware from "../../../Server/Middleware/ProjectAuthorization";
import ApiKeyService from "../../../Server/Services/ApiKeyService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import UserService from "../../../Server/Services/UserService";
import MasterApiKey from "../../../Server/Utils/MasterApiKey";
import RealtimeAccessChanges, {
  RealtimeAccessChangeKind,
} from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import Email from "../../../Types/Email";
import HashedString from "../../../Types/HashedString";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import UserType from "../../../Types/UserType";

describe("ProjectMiddleware 60s Master API Key & Master-Admin User cache", () => {
  const MASTER_KEY: string = "8e1a3a52-6d64-4f1f-9a2e-5f0f9c1d2b34";
  const ROTATED_KEY: string = "1c9d7f40-2b83-4a55-8e70-6d4b9a0c3e12";

  const makeConfig: (data: {
    key: string;
    enabled: boolean;
  }) => GlobalConfig = (data: {
    key: string;
    enabled: boolean;
  }): GlobalConfig => {
    const config: GlobalConfig = new GlobalConfig();
    config._id = ObjectID.getZeroObjectID().toString();
    config.isMasterApiKeyEnabled = data.enabled;
    config.masterApiKey = new HashedString(MasterApiKey.hash(data.key), true);
    return config;
  };

  const makeMasterAdmin: (email: string) => User = (email: string): User => {
    const user: User = new User();
    user._id = ObjectID.generate().toString();
    user.email = new Email(email);
    user.name = new Name("Master Admin");
    user.isMasterAdmin = true;
    return user;
  };

  beforeEach(() => {
    ProjectMiddleware.clearMasterApiKeyCache();
    jest.restoreAllMocks();
  });

  afterEach(() => {
    ProjectMiddleware.clearMasterApiKeyCache();
    jest.restoreAllMocks();
  });

  it("caches GlobalConfig master API key lookup across repeated requests and invalidates on forgetMasterApiKeyConfig", async () => {
    const findConfigSpy: jest.SpyInstance = jest
      .spyOn(GlobalConfigService, "findOneBy")
      .mockResolvedValue(makeConfig({ key: MASTER_KEY, enabled: true }));

    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(MASTER_KEY)),
    ).toBe(true);
    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(ROTATED_KEY)),
    ).toBe(false);
    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(MASTER_KEY)),
    ).toBe(true);

    // Only one Postgres read across all three checks.
    expect(findConfigSpy).toHaveBeenCalledTimes(1);

    // Rotate key + invalidate -> immediate pick-up of new key.
    findConfigSpy.mockResolvedValue(
      makeConfig({ key: ROTATED_KEY, enabled: true }),
    );
    ProjectMiddleware.forgetMasterApiKeyConfig();

    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(MASTER_KEY)),
    ).toBe(false);
    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(ROTATED_KEY)),
    ).toBe(true);
    expect(findConfigSpy).toHaveBeenCalledTimes(2);
  });

  it("caches both GlobalConfig and Master-Admin User lookups in isValidProjectIdAndApiKeyMiddleware", async () => {
    const admin1: User = makeMasterAdmin("admin1@example.test");
    const admin2: User = makeMasterAdmin("admin2@example.test");

    jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValue(null);
    const findConfigSpy: jest.SpyInstance = jest
      .spyOn(GlobalConfigService, "findOneBy")
      .mockResolvedValue(makeConfig({ key: MASTER_KEY, enabled: true }));
    const findUserSpy: jest.SpyInstance = jest
      .spyOn(UserService, "findOneBy")
      .mockResolvedValue(admin1);

    const runAuth: () => Promise<OneUptimeRequest> =
      async (): Promise<OneUptimeRequest> => {
        const req: Partial<ExpressRequest> = {
          headers: { apikey: MASTER_KEY },
        };
        const next: NextFunction = jest.fn();
        await ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware(
          req as ExpressRequest,
          {} as ExpressResponse,
          next,
        );
        expect(next).toHaveBeenCalledWith();
        return req as OneUptimeRequest;
      };

    const firstReq: OneUptimeRequest = await runAuth();
    const secondReq: OneUptimeRequest = await runAuth();

    expect(firstReq.userType).toBe(UserType.MasterAdmin);
    expect(firstReq.userAuthorization?.email.toString()).toBe(
      "admin1@example.test",
    );
    expect(secondReq.userAuthorization?.email.toString()).toBe(
      "admin1@example.test",
    );
    expect(findConfigSpy).toHaveBeenCalledTimes(1);
    expect(findUserSpy).toHaveBeenCalledTimes(1);

    /*
     * UserService.forgetAccountStanding (invoked on AccountChanged / master admin edits)
     * invalidates the cached master admin user immediately.
     */
    findUserSpy.mockResolvedValue(admin2);
    UserService.forgetAccountStanding(admin1.id!);

    const thirdReq: OneUptimeRequest = await runAuth();
    expect(thirdReq.userAuthorization?.email.toString()).toBe(
      "admin2@example.test",
    );
    expect(findConfigSpy).toHaveBeenCalledTimes(1);
    expect(findUserSpy).toHaveBeenCalledTimes(2);
  });

  it("invalidates cached master API key config from GlobalConfigService.createMasterApiKey", async () => {
    const findConfigSpy: jest.SpyInstance = jest
      .spyOn(GlobalConfigService, "findOneBy")
      .mockResolvedValue(makeConfig({ key: MASTER_KEY, enabled: true }));

    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(MASTER_KEY)),
    ).toBe(true);
    expect(findConfigSpy).toHaveBeenCalledTimes(1);

    jest.spyOn(GlobalConfigService, "updateOneById").mockResolvedValue(1);
    const createdKey: string = await GlobalConfigService.createMasterApiKey();

    findConfigSpy.mockResolvedValue(
      makeConfig({ key: createdKey, enabled: true }),
    );
    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(createdKey)),
    ).toBe(true);
    expect(findConfigSpy).toHaveBeenCalledTimes(2);
  });

  it("evicts cached master API key config across pods on RealtimeAccessChanges MasterApiKeyChanged", async () => {
    const findConfigSpy: jest.SpyInstance = jest
      .spyOn(GlobalConfigService, "findOneBy")
      .mockResolvedValue(makeConfig({ key: MASTER_KEY, enabled: true }));

    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(MASTER_KEY)),
    ).toBe(true);
    expect(findConfigSpy).toHaveBeenCalledTimes(1);

    // Simulates another pod turning off the master API key and broadcasting the change.
    findConfigSpy.mockResolvedValue(
      makeConfig({ key: MASTER_KEY, enabled: false }),
    );
    RealtimeAccessChanges.apply({
      kind: RealtimeAccessChangeKind.MasterApiKeyChanged,
    });

    expect(
      await ProjectMiddleware.isMasterApiKey(new ObjectID(MASTER_KEY)),
    ).toBe(false);
    expect(findConfigSpy).toHaveBeenCalledTimes(2);
  });
});
