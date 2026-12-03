import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import UserPermissionUtil, {
  PERMISSION_SET_TTL_SECONDS,
  permissionSetExpiresInSeconds,
} from "../../../../Server/Utils/UserPermission/UserPermission";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";

/*
 * HOW LONG A CACHED PERMISSION SET IS KEPT (#12180).
 *
 * Every member's set in every project, and every user's global set, was
 * written with GlobalCache's default of 30 days: a key for each member and
 * project anyone had touched in a month. A set is now kept
 * PERMISSION_SET_TTL_SECONDS, lengthened by up to a quarter
 * (permissionSetExpiresInSeconds) so sets written together - every active
 * member's, after Valkey restarts - do not all run out together: under a
 * day, whatever the jitter. PermissionRowsVersionValkey.test.ts checks the
 * same against a real Valkey, and what a set that ran out is read as.
 */

const SECONDS_IN_A_DAY: number = 24 * 60 * 60;

function tenantSet(projectId: ObjectID): UserTenantAccessPermission {
  return {
    projectId: projectId,
    permissions: [
      {
        permission: Permission.ProjectMember,
        labelIds: [],
        isBlockPermission: false,
        teamId: ObjectID.generate(),
        _type: "UserPermission",
      },
    ],
    _type: "UserTenantAccessPermission",
  };
}

function globalSet(projectIds: Array<ObjectID>): UserGlobalAccessPermission {
  return {
    projectIds: projectIds,
    globalPermissions: [Permission.Public, Permission.User],
    _type: "UserGlobalAccessPermission",
  };
}

// The expiry each write of a set asked for, in the order written.
function expiriesWritten(setJson: jest.SpyInstance): Array<number> {
  return setJson.mock.calls.map((call: Array<unknown>): number => {
    return (call[3] as { expiresInSeconds: number }).expiresInSeconds;
  });
}

describe("a cached permission set runs out within a day (#12180)", () => {
  let setJson: jest.SpyInstance;

  beforeEach(() => {
    UserPermissionUtil.clearL1Cache();
    setJson = jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    UserPermissionUtil.clearL1Cache();
  });

  test("18 hours before the jitter: under a day even lengthened by a quarter", () => {
    expect(PERMISSION_SET_TTL_SECONDS).toBe(18 * 60 * 60);
    expect(Math.ceil(PERMISSION_SET_TTL_SECONDS * 1.25)).toBeLessThan(
      SECONDS_IN_A_DAY,
    );

    // The jitter as GlobalCache.withJitter draws it, from the same number.
    for (const random of [0, 0.25, 0.5, 0.999_999]) {
      jest.spyOn(Math, "random").mockReturnValue(random);
      expect(permissionSetExpiresInSeconds()).toBe(
        GlobalCache.withJitter(PERMISSION_SET_TTL_SECONDS),
      );
    }
  });

  test.each([
    ["no jitter", 0],
    ["half the jitter there can be", 0.5],
    ["the most jitter there can be", 0.999_999],
  ])(
    "a member's set and a user's global set, with %s, are kept PERMISSION_SET_TTL_SECONDS and under a day",
    async (_label: string, random: number) => {
      jest.spyOn(Math, "random").mockReturnValue(random);
      const userId: ObjectID = ObjectID.generate();
      const projectId: ObjectID = ObjectID.generate();

      await UserPermissionUtil.cacheUserTenantAccessPermission(
        userId,
        projectId,
        tenantSet(projectId),
      );
      await UserPermissionUtil.cacheUserGlobalAccessPermission(
        userId,
        globalSet([projectId]),
      );

      const expected: number = Math.ceil(
        PERMISSION_SET_TTL_SECONDS * (1 + random * 0.25),
      );

      expect(expiriesWritten(setJson)).toEqual([expected, expected]);
      expect(expected).toBeGreaterThanOrEqual(PERMISSION_SET_TTL_SECONDS);
      expect(expected).toBeLessThanOrEqual(SECONDS_IN_A_DAY);
    },
  );

  test("each set draws its own jitter, so sets written together run out apart", async () => {
    const draws: Array<number> = [0.1, 0.3, 0.5, 0.7, 0.9];
    let next: number = 0;
    jest.spyOn(Math, "random").mockImplementation((): number => {
      return draws[next++ % draws.length]!;
    });
    const userId: ObjectID = ObjectID.generate();

    for (let i: number = 0; i < draws.length; i++) {
      const projectId: ObjectID = ObjectID.generate();
      await UserPermissionUtil.cacheUserTenantAccessPermission(
        userId,
        projectId,
        tenantSet(projectId),
      );
    }

    const expiries: Array<number> = expiriesWritten(setJson);

    expect(new Set<number>(expiries).size).toBe(draws.length);
    expect(Math.max(...expiries) - Math.min(...expiries)).toBeGreaterThan(
      2 * 60 * 60,
    );
  });
});
