import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import UserMiddleware from "../../../../Server/Middleware/UserAuthorization";
import AccessTokenService from "../../../../Server/Services/AccessTokenService";
import UserPermissionUtil, {
  SerializedPermissionHash,
} from "../../../../Server/Utils/UserPermission/UserPermission";
import RealtimeAccessChanges, {
  RealtimeAccessChangeKind,
} from "../../../../Server/Utils/Realtime/RealtimeAccessChanges";
import HashedString from "../../../../Types/HashedString";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";

describe("UserPermissionUtil L1 native-SHA256 cache", () => {
  beforeEach(() => {
    UserPermissionUtil.clearL1Cache();
    jest.restoreAllMocks();
  });

  afterEach(() => {
    UserPermissionUtil.clearL1Cache();
    jest.restoreAllMocks();
  });

  it("produces byte-for-byte identical SHA-256 hex digests to HashedString.hashValue(v, null)", async () => {
    const samples: Array<string> = [
      "",
      '{"_type":"UserGlobalAccessPermission","projectIds":[]}',
      "hello-world-unicode-\u00e9-\u2603-\uD83D\uDE80",
    ];

    for (const sample of samples) {
      const nativeDigest: string = UserPermissionUtil.computeSha256Hex(sample);
      const legacyDigest: string = await HashedString.hashValue(sample, null);
      expect(nativeDigest).toBe(legacyDigest);
    }
  });

  it("serves warm L1 hits without hitting GlobalCache and reuses precomputed serializedJson + sha256Hex", async () => {
    const userId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const teamId: ObjectID = ObjectID.generate();

    const globalPerm: UserGlobalAccessPermission = {
      projectIds: [projectId],
      globalPermissions: [
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
      ],
      _type: "UserGlobalAccessPermission",
    };

    const tenantPerm: UserTenantAccessPermission = {
      projectId,
      permissions: [
        {
          permission: Permission.ProjectMember,
          labelIds: [],
          isBlockPermission: false,
          teamId,
          _type: "UserPermission",
        },
        {
          permission: Permission.ProjectUser,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
      ],
      isBlockPermission: false,
      _type: "UserTenantAccessPermission",
    };

    const getJsonSpy: jest.SpyInstance = jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(
        async (namespace: string): Promise<JSONObject | null> => {
          if (namespace === "user") {
            return globalPerm;
          }
          return UserPermissionUtil.toCachedTenantAccessPermission(tenantPerm);
        },
      );

    // Cold reads hit Redis once each.
    const firstGlobal: UserGlobalAccessPermission | null =
      await UserPermissionUtil.getUserGlobalAccessPermissionFromCache(userId);
    const firstTenant: UserTenantAccessPermission | null =
      await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
        userId,
        projectId,
      );
    expect(firstGlobal).not.toBeNull();
    expect(firstTenant).not.toBeNull();
    expect(getJsonSpy).toHaveBeenCalledTimes(2);

    // Warm reads hit L1 with zero Redis calls.
    const secondGlobal: UserGlobalAccessPermission | null =
      await UserPermissionUtil.getUserGlobalAccessPermissionFromCache(userId);
    const secondTenant: UserTenantAccessPermission | null =
      await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
        userId,
        projectId,
      );
    expect(secondGlobal).toBe(firstGlobal);
    expect(secondTenant).toBe(firstTenant);
    expect(getJsonSpy).toHaveBeenCalledTimes(2);

    /*
     * Precomputed serializedJson & sha256Hex match legacy serialization & hashing
     * WITHOUT calling JSONFunctions.serialize again on L1 hit.
     */
    const serializeSpy: jest.SpyInstance = jest.spyOn(
      JSONFunctions,
      "serialize",
    );
    const globalOut: SerializedPermissionHash =
      UserPermissionUtil.getSerializedGlobalPermission(userId, secondGlobal!);
    const tenantOut: SerializedPermissionHash =
      UserPermissionUtil.getSerializedTenantPermission(
        userId,
        projectId,
        secondTenant!,
      );
    expect(serializeSpy).not.toHaveBeenCalled();

    serializeSpy.mockRestore();

    const expectedGlobalJson: string = JSON.stringify(
      JSONFunctions.serialize(firstGlobal!),
    );
    const expectedTenantJson: string = JSON.stringify(
      JSONFunctions.serialize(firstTenant!),
    );
    expect(globalOut.serializedJson).toBe(expectedGlobalJson);
    expect(globalOut.sha256Hex).toBe(
      await HashedString.hashValue(expectedGlobalJson, null),
    );
    expect(tenantOut.serializedJson).toBe(expectedTenantJson);
    expect(tenantOut.sha256Hex).toBe(
      await HashedString.hashValue(expectedTenantJson, null),
    );

    // Multi-project MGET also satisfies warm keys from L1 with zero Redis MGET calls.
    const getObjectsSpy: jest.SpyInstance = jest.spyOn(
      GlobalCache,
      "getJSONObjects",
    );
    const batchResult: Array<UserTenantAccessPermission | null> =
      await UserPermissionUtil.getUserTenantAccessPermissionsFromCache(userId, [
        projectId,
      ]);
    expect(batchResult).toEqual([firstTenant]);
    expect(getObjectsSpy).not.toHaveBeenCalled();
  });

  it("evicts L1 entries on RealtimeAccessChanges PermissionsChanged (both user-scoped and project-scoped)", async () => {
    const userA: ObjectID = ObjectID.generate();
    const userB: ObjectID = ObjectID.generate();
    const projectA: ObjectID = ObjectID.generate();
    const projectB: ObjectID = ObjectID.generate();
    const teamId: ObjectID = ObjectID.generate();

    const makeTenantPerm: (
      projectId: ObjectID,
    ) => UserTenantAccessPermission = (
      projectId: ObjectID,
    ): UserTenantAccessPermission => {
      return {
        projectId,
        permissions: [
          {
            permission: Permission.ProjectMember,
            labelIds: [],
            isBlockPermission: false,
            teamId,
            _type: "UserPermission",
          },
          {
            permission: Permission.ProjectUser,
            labelIds: [],
            isBlockPermission: false,
            _type: "UserPermission",
          },
        ],
        isBlockPermission: false,
        _type: "UserTenantAccessPermission",
      };
    };

    jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined);
    const getJsonSpy: jest.SpyInstance = jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockResolvedValue(null);

    await UserPermissionUtil.cacheUserTenantAccessPermission(
      userA,
      projectA,
      makeTenantPerm(projectA),
    );
    await UserPermissionUtil.cacheUserTenantAccessPermission(
      userB,
      projectA,
      makeTenantPerm(projectA),
    );
    await UserPermissionUtil.cacheUserTenantAccessPermission(
      userB,
      projectB,
      makeTenantPerm(projectB),
    );

    /*
     * Project-scoped PermissionsChanged invalidates projectA for BOTH users,
     * while leaving projectB warm in L1.
     */
    RealtimeAccessChanges.apply({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      projectId: projectA.toString(),
    });

    await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
      userA,
      projectA,
    );
    await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
      userB,
      projectA,
    );
    expect(getJsonSpy).toHaveBeenCalledTimes(2);

    // userB in projectB is still served from L1 without touching Redis.
    const stillWarm: UserTenantAccessPermission | null =
      await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
        userB,
        projectB,
      );
    expect(stillWarm).not.toBeNull();
    expect(getJsonSpy).toHaveBeenCalledTimes(2);

    // User-scoped PermissionsChanged invalidates userB in projectB too.
    RealtimeAccessChanges.apply({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      userId: userB.toString(),
    });

    await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
      userB,
      projectB,
    );
    expect(getJsonSpy).toHaveBeenCalledTimes(3);
  });

  it("evicts L1 entries when AccessTokenService.invalidateUserTenantAccessPermissions runs", async () => {
    const userId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const teamId: ObjectID = ObjectID.generate();

    jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
    const getJsonSpy: jest.SpyInstance = jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockResolvedValue(null);

    await UserPermissionUtil.cacheUserTenantAccessPermission(
      userId,
      projectId,
      {
        projectId,
        permissions: [
          {
            permission: Permission.ProjectMember,
            labelIds: [],
            isBlockPermission: false,
            teamId,
            _type: "UserPermission",
          },
          {
            permission: Permission.ProjectUser,
            labelIds: [],
            isBlockPermission: false,
            _type: "UserPermission",
          },
        ],
        isBlockPermission: false,
        _type: "UserTenantAccessPermission",
      },
    );

    expect(
      await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
        userId,
        projectId,
      ),
    ).not.toBeNull();
    expect(getJsonSpy).not.toHaveBeenCalled();

    await AccessTokenService.invalidateUserTenantAccessPermissions([
      { userId, projectId },
    ]);

    expect(
      await UserPermissionUtil.getUserTenantAccessPermissionFromCache(
        userId,
        projectId,
      ),
    ).toBeNull();
    expect(getJsonSpy).toHaveBeenCalledTimes(1);
    expect(UserMiddleware).toBeDefined();
  });
});
