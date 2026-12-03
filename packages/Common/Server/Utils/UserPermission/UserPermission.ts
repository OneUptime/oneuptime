import { createHash } from "crypto";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import GlobalCache from "../../Infrastructure/GlobalCache";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import { PERMISSION_ROWS_VERSION } from "../../Infrastructure/Postgres/PermissionRowMigrations";
import PermissionNamespace from "../../Types/Permission/PermissionNamespace";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * What a member's cached permission set holds beside its own fields: the
 * version of the permission rows it was built from (PermissionRowMigrations).
 */
export const PERMISSION_ROWS_VERSION_FIELD: string = "permissionRowsVersion";

/*
 * Process-local L1 permission cache TTL (30s). Invalidated immediately across
 * all pods via RealtimeAccessChanges when permissions or memberships change.
 */
export const L1_PERMISSION_CACHE_TTL_MS: number = 30_000;

/*
 * How long a permission set is kept in Valkey: 18 hours, lengthened by up
 * to a quarter (permissionSetExpiresInSeconds) so sets written together -
 * every active member's, after Valkey restarts or a release changes
 * PERMISSION_ROWS_VERSION - do not all run out together: under a day,
 * whatever the jitter (#12180). It was 30 days, GlobalCache's default
 * then: a key for each member and project anyone had touched in a month.
 *
 * Nothing waits on it to see a change. Every change to a membership, a
 * team's permissions or a custom role deletes or rewrites the sets it
 * touches (AccessTokenService), and tells every server to drop its own
 * copy (RealtimeAccessChanges); and every reader (AccessTokenService
 * .getUserTenantAccessPermission(s), .getUserGlobalAccessPermission) builds
 * a set that is not there from the memberships, in one or two statements -
 * so one that ran out reads as one just deleted. All it bounds is how long a
 * set Valkey kept by mistake - a delete that failed - can still be served.
 */
export const PERMISSION_SET_TTL_SECONDS: number = 18 * 60 * 60;

/*
 * The expiry of one write of a set: PERMISSION_SET_TTL_SECONDS lengthened
 * by up to a quarter, drawn for each write, as GlobalCache.withJitter
 * draws it. Not through withJitter itself: the suites that stand in for
 * GlobalCache at its module give it only the reads and writes.
 */
export function permissionSetExpiresInSeconds(): number {
  return Math.ceil(PERMISSION_SET_TTL_SECONDS * (1 + Math.random() * 0.25));
}

export interface SerializedPermissionHash {
  serializedJson: string;
  sha256Hex: string;
}

export interface CachedSerializedPermission<T>
  extends SerializedPermissionHash {
  permission: T;
}

export default class UserPermissionUtil {
  private static globalPermissionL1Cache: InMemoryTTLCache<
    CachedSerializedPermission<UserGlobalAccessPermission>
  > = new InMemoryTTLCache<
    CachedSerializedPermission<UserGlobalAccessPermission>
  >(20_000);

  private static tenantPermissionL1Cache: InMemoryTTLCache<
    CachedSerializedPermission<UserTenantAccessPermission>
  > = new InMemoryTTLCache<
    CachedSerializedPermission<UserTenantAccessPermission>
  >(20_000);

  /*
   * Fast native OpenSSL SHA-256 hex digest matching HashedString.hashValue(v, null)
   * byte-for-byte without crypto-js per-request overhead on the auth hot path.
   */
  public static computeSha256Hex(value: string): string {
    if (!value) {
      return "";
    }

    return createHash("sha256").update(value, "utf8").digest("hex");
  }

  private static buildL1GlobalKey(userId: ObjectID | string): string {
    return userId.toString().toLowerCase();
  }

  private static buildL1TenantKey(
    userId: ObjectID | string,
    projectId: ObjectID | string,
  ): string {
    return `${userId.toString().toLowerCase()}:${projectId.toString().toLowerCase()}`;
  }

  private static buildSerializedPermission<T extends JSONObject>(
    permission: T,
  ): CachedSerializedPermission<T> {
    const serializedJson: string = JSON.stringify(
      JSONFunctions.serialize(permission),
    );
    const sha256Hex: string =
      UserPermissionUtil.computeSha256Hex(serializedJson);

    return {
      permission,
      serializedJson,
      sha256Hex,
    };
  }

  public static clearL1Cache(): void {
    this.globalPermissionL1Cache.clear();
    this.tenantPermissionL1Cache.clear();
  }

  public static forgetCachedGlobalPermission(userId: ObjectID | string): void {
    this.globalPermissionL1Cache.delete(this.buildL1GlobalKey(userId));
  }

  public static forgetCachedTenantPermission(
    userId: ObjectID | string,
    projectId: ObjectID | string,
  ): void {
    this.tenantPermissionL1Cache.delete(
      this.buildL1TenantKey(userId, projectId),
    );
  }

  public static forgetCachedPermissionsForUser(
    userId: ObjectID | string,
    projectId?: ObjectID | string | undefined,
  ): void {
    const userKey: string = this.buildL1GlobalKey(userId);
    this.globalPermissionL1Cache.delete(userKey);

    if (projectId) {
      this.tenantPermissionL1Cache.delete(
        this.buildL1TenantKey(userId, projectId),
      );
      return;
    }

    this.tenantPermissionL1Cache.deleteByPrefix(`${userKey}:`);
  }

  public static forgetCachedPermissionsForProject(
    projectId: ObjectID | string,
  ): void {
    const projectSuffix: string = `:${projectId.toString().toLowerCase()}`;

    this.tenantPermissionL1Cache.deleteWhere(
      (
        _value: CachedSerializedPermission<UserTenantAccessPermission>,
        key: string,
      ): boolean => {
        return key.endsWith(projectSuffix);
      },
    );
  }

  /*
   * Returns precomputed `{ serializedJson, sha256Hex }` from the L1 cache in O(1)
   * when `permission` is the same cached object reference; otherwise computes
   * it once using native SHA-256.
   */
  public static getSerializedGlobalPermission(
    userId: ObjectID | string,
    permission: UserGlobalAccessPermission,
  ): SerializedPermissionHash {
    const cached:
      | CachedSerializedPermission<UserGlobalAccessPermission>
      | undefined = this.globalPermissionL1Cache.get(
      this.buildL1GlobalKey(userId),
    );

    if (cached && cached.permission === permission) {
      return {
        serializedJson: cached.serializedJson,
        sha256Hex: cached.sha256Hex,
      };
    }

    const computed: CachedSerializedPermission<UserGlobalAccessPermission> =
      this.buildSerializedPermission(permission);

    return {
      serializedJson: computed.serializedJson,
      sha256Hex: computed.sha256Hex,
    };
  }

  public static getSerializedTenantPermission(
    userId: ObjectID | string,
    projectId: ObjectID | string,
    permission: UserTenantAccessPermission,
  ): SerializedPermissionHash {
    const cached:
      | CachedSerializedPermission<UserTenantAccessPermission>
      | undefined = this.tenantPermissionL1Cache.get(
      this.buildL1TenantKey(userId, projectId),
    );

    if (cached && cached.permission === permission) {
      return {
        serializedJson: cached.serializedJson,
        sha256Hex: cached.sha256Hex,
      };
    }

    const computed: CachedSerializedPermission<UserTenantAccessPermission> =
      this.buildSerializedPermission(permission);

    return {
      serializedJson: computed.serializedJson,
      sha256Hex: computed.sha256Hex,
    };
  }
  /*
   * Build the cache key for a (user, project) tenant-permission entry.
   * The previous shape was `userId.toString() + projectId.toString()`
   * with no separator — two distinct ObjectID pairs could in principle
   * collide because plain concatenation has no boundary marker. Use a
   * delimiter so the namespace is unambiguous, and route both the GET
   * (here) and the SET (in `AccessTokenService.refreshUserTenant
   * AccessPermission`) through this helper so they can't drift.
   */
  public static buildTenantPermissionCacheKey(
    userId: ObjectID,
    projectId: ObjectID,
  ): string {
    return `${userId.toString()}:${projectId.toString()}`;
  }

  /*
   * Adds the implicit `ProjectUser` grant to a member's permission set.
   *
   * `ProjectUser` is not stored on any TeamPermission row - it is what being a
   * member of the project means, and it is what shared workspace resources
   * (saved table views, labels, teams, member profiles) are read through. A
   * user whose teams only grant a domain role such as `MonitorViewer` holds no
   * project-wide role, so without this the dashboard refuses to render the very
   * pages that role exists to give them.
   *
   * Applied on the way out of the cache as well as at refresh time. A snapshot
   * written before this existed would otherwise keep a signed-in member locked
   * out until something invalidated it, and the cache entry lives for up to
   * PERMISSION_SET_TTL_SECONDS (30 days when this was written) unless a team
   * or membership change rewrites it first.
   *
   * Deliberately NOT part of `getDefaultUserTenantAccessPermission`: that is
   * also the permission set handed to a user who has not satisfied a project's
   * SSO requirement, and such a user is not yet a member for this purpose.
   */
  public static withProjectUserPermission(
    permission: UserTenantAccessPermission,
  ): UserTenantAccessPermission {
    const alreadyGranted: boolean = permission.permissions.some(
      (userPermission: UserPermission) => {
        return userPermission.permission === Permission.ProjectUser;
      },
    );

    if (alreadyGranted) {
      return permission;
    }

    /*
     * A new object rather than a push. The caller may be holding a snapshot
     * that came out of a cache and is shared with something else; appending in
     * place would grow that array once per read.
     */
    return {
      ...permission,
      permissions: [
        ...permission.permissions,
        {
          permission: Permission.ProjectUser,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
      ],
    };
  }

  /*
   * Whether the user's global permission lists the project among the ones they
   * are an accepted member of. No global permission, or one without a project
   * list, answers no.
   */
  public static isProjectInGlobalAccessPermission(
    userGlobalAccessPermission: UserGlobalAccessPermission | null | undefined,
    projectId: ObjectID,
  ): boolean {
    return (userGlobalAccessPermission?.projectIds || []).some(
      (memberProjectId: ObjectID) => {
        return memberProjectId.toString() === projectId.toString();
      },
    );
  }

  @CaptureSpan()
  public static async getUserTenantAccessPermissionFromCache(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<UserTenantAccessPermission | null> {
    const l1Key: string = this.buildL1TenantKey(userId, projectId);
    const l1Hit:
      | CachedSerializedPermission<UserTenantAccessPermission>
      | undefined = this.tenantPermissionL1Cache.get(l1Key);

    if (l1Hit) {
      return l1Hit.permission;
    }

    const key: string = this.buildTenantPermissionCacheKey(userId, projectId);
    const cached: JSONObject | null = await GlobalCache.getJSONObject(
      PermissionNamespace.ProjectPermission,
      key,
    );

    // Cached before a migration changed the rows it was built from: it goes.
    if (cached && !this.isCachedFromCurrentPermissionRows(cached)) {
      await this.forgetSetsCachedBeforePermissionRowsChanged([key]);
      return null;
    }

    const permission: UserTenantAccessPermission | null =
      this.readCachedTenantAccessPermission(cached);

    if (permission) {
      this.tenantPermissionL1Cache.set(
        l1Key,
        this.buildSerializedPermission(permission),
        L1_PERMISSION_CACHE_TTL_MS,
      );
    }

    return permission;
  }

  /*
   * getUserTenantAccessPermissionFromCache for several projects of one user,
   * in a single round trip to the cache (MGET): one entry per project, in
   * the order asked, each read as that method reads it.
   */
  @CaptureSpan()
  public static async getUserTenantAccessPermissionsFromCache(
    userId: ObjectID,
    projectIds: Array<ObjectID>,
  ): Promise<Array<UserTenantAccessPermission | null>> {
    if (projectIds.length === 0) {
      return [];
    }

    const results: Array<UserTenantAccessPermission | null> = new Array(
      projectIds.length,
    ).fill(null);
    const missedIndices: Array<number> = [];
    const missedKeys: Array<string> = [];

    for (let index: number = 0; index < projectIds.length; index++) {
      const projectId: ObjectID = projectIds[index]!;
      const l1Hit:
        | CachedSerializedPermission<UserTenantAccessPermission>
        | undefined = this.tenantPermissionL1Cache.get(
        this.buildL1TenantKey(userId, projectId),
      );

      if (l1Hit) {
        results[index] = l1Hit.permission;
      } else {
        missedIndices.push(index);
        missedKeys.push(this.buildTenantPermissionCacheKey(userId, projectId));
      }
    }

    if (missedKeys.length === 0) {
      return results;
    }

    const cached: Array<JSONObject | null> = await GlobalCache.getJSONObjects(
      PermissionNamespace.ProjectPermission,
      missedKeys,
    );

    const staleKeys: Array<string> = missedKeys.filter(
      (_key: string, index: number): boolean => {
        const json: JSONObject | null = cached[index] || null;
        return Boolean(json) && !this.isCachedFromCurrentPermissionRows(json!);
      },
    );

    if (staleKeys.length > 0) {
      await this.forgetSetsCachedBeforePermissionRowsChanged(staleKeys);
    }

    for (let missPos: number = 0; missPos < missedIndices.length; missPos++) {
      const originalIndex: number = missedIndices[missPos]!;
      const projectId: ObjectID = projectIds[originalIndex]!;
      const json: JSONObject | null = cached[missPos] || null;

      if (json && !this.isCachedFromCurrentPermissionRows(json)) {
        results[originalIndex] = null;
        continue;
      }

      const permission: UserTenantAccessPermission | null =
        this.readCachedTenantAccessPermission(json);

      if (permission) {
        this.tenantPermissionL1Cache.set(
          this.buildL1TenantKey(userId, projectId),
          this.buildSerializedPermission(permission),
          L1_PERMISSION_CACHE_TTL_MS,
        );
      }

      results[originalIndex] = permission;
    }

    return results;
  }

  /*
   * Deletes sets cached before a migration changed the permission rows they
   * were built from, the first time one is read: the caller rebuilds a
   * member's from the rows as they are now, and a set of someone who is no
   * longer a member is not left to be read, and rebuilt, until it expires.
   * A key that holds nothing is never deleted, so a plain miss costs no
   * write. Never throws: a set that stays is still never served.
   */
  private static async forgetSetsCachedBeforePermissionRowsChanged(
    keys: Array<string>,
  ): Promise<void> {
    try {
      await Promise.all(
        keys.map((key: string): Promise<void> => {
          return GlobalCache.deleteKey(
            PermissionNamespace.ProjectPermission,
            key,
          );
        }),
      );
    } catch (err) {
      logger.warn(
        "Could not delete permission sets cached before the permission rows changed; they are still never served.",
      );
      logger.warn(err);
    }
  }

  /*
   * Caches a member's permission set in a project, with the version of the
   * permission rows it was built from (PERMISSION_ROWS_VERSION), so it is
   * never served once a migration has changed those rows
   * (isCachedFromCurrentPermissionRows). Every write of a set goes through
   * here (AccessTokenService), kept for PERMISSION_SET_TTL_SECONDS.
   */
  @CaptureSpan()
  public static async cacheUserTenantAccessPermission(
    userId: ObjectID,
    projectId: ObjectID,
    permission: UserTenantAccessPermission,
  ): Promise<void> {
    await GlobalCache.setJSON(
      PermissionNamespace.ProjectPermission,
      this.buildTenantPermissionCacheKey(userId, projectId),
      this.toCachedTenantAccessPermission(permission),
      { expiresInSeconds: permissionSetExpiresInSeconds() },
    );

    const normalized: UserTenantAccessPermission =
      this.withProjectUserPermission(permission);

    this.tenantPermissionL1Cache.set(
      this.buildL1TenantKey(userId, projectId),
      this.buildSerializedPermission(normalized),
      L1_PERMISSION_CACHE_TTL_MS,
    );
  }

  @CaptureSpan()
  public static async cacheUserGlobalAccessPermission(
    userId: ObjectID,
    permission: UserGlobalAccessPermission,
  ): Promise<void> {
    await GlobalCache.setJSON(
      PermissionNamespace.GlobalPermission,
      userId.toString(),
      permission,
      { expiresInSeconds: permissionSetExpiresInSeconds() },
    );

    this.globalPermissionL1Cache.set(
      this.buildL1GlobalKey(userId),
      this.buildSerializedPermission(permission),
      L1_PERMISSION_CACHE_TTL_MS,
    );
  }

  // A member's set as it is cached: a copy, with the version of its rows.
  public static toCachedTenantAccessPermission(
    permission: UserTenantAccessPermission,
  ): JSONObject {
    return {
      ...permission,
      [PERMISSION_ROWS_VERSION_FIELD]: PERMISSION_ROWS_VERSION,
    };
  }

  /*
   * Whether a cached set was built from the permission rows as they are now:
   * cached with PERMISSION_ROWS_VERSION, or with a newer one - by a server
   * of a newer release, while both run, from the rows a newer migration
   * left. One cached with an older version, or with none (every set cached
   * before sets carried one), was built before a migration that changed
   * permission rows ran, and may hold a row it took away: it is read as
   * missing, so the caller rebuilds it from the rows (PermissionRowMigrations).
   */
  public static isCachedFromCurrentPermissionRows(cached: JSONObject): boolean {
    const version: unknown = cached[PERMISSION_ROWS_VERSION_FIELD];

    return (
      typeof version === "number" &&
      Number.isFinite(version) &&
      version >= PERMISSION_ROWS_VERSION
    );
  }

  /*
   * A cached permission set as a request may use it, or null to rebuild it.
   * The callers have read a set cached before the permission rows changed as
   * missing already; it is refused here too, so no caller can serve one.
   */
  private static readCachedTenantAccessPermission(
    cached: JSONObject | null,
  ): UserTenantAccessPermission | null {
    if (!cached || !this.isCachedFromCurrentPermissionRows(cached)) {
      return null;
    }

    // The set itself, without the version it was cached with.
    const json: UserTenantAccessPermission = {
      ...cached,
    } as UserTenantAccessPermission;
    delete json[PERMISSION_ROWS_VERSION_FIELD];

    json._type = "UserTenantAccessPermission";

    if (!json.permissions) {
      json.permissions = [];
    }

    // Rebuilt from the memberships, as if nothing were cached. See the helper.
    if (this.hasRowWithoutTeam(json)) {
      return null;
    }

    return this.withProjectUserPermission(json);
  }

  /*
   * Whether a cached permission set was written before each row named the
   * team it is granted on (UserPermission.teamId): an Owned row of it would
   * reach only what the user owns, and not what the team granting it owns,
   * and any other allow row would reach no private incident, alert or
   * episode at all - each team's permission reaches the private records
   * that team owns (PrivateRecordPermission), and a row that names no team
   * only the ones the user owns. Such a set is read as missing, so the
   * caller rebuilds it from the memberships (AccessTokenService
   * .getUserTenantAccessPermission) rather than serve it until it expires
   * (PERMISSION_SET_TTL_SECONDS). Only the rows every member holds without
   * a team (TEAMLESS_PERMISSIONS) name none.
   */
  public static hasRowWithoutTeam(
    permission: UserTenantAccessPermission,
  ): boolean {
    return (permission.permissions || []).some(
      (userPermission: UserPermission): boolean => {
        return (
          Boolean(userPermission) &&
          userPermission.isBlockPermission !== true &&
          !userPermission.teamId &&
          !UserPermissionUtil.TEAMLESS_PERMISSIONS.includes(
            userPermission.permission,
          )
        );
      },
    );
  }

  /*
   * The permissions a member's set holds on no team's behalf: the defaults
   * every signed-in user holds (getDefaultUserTenantAccessPermission) and
   * the project membership itself (withProjectUserPermission).
   */
  public static readonly TEAMLESS_PERMISSIONS: ReadonlyArray<Permission> = [
    Permission.CurrentUser,
    Permission.UnAuthorizedSsoUser,
    Permission.ProjectUser,
  ];

  @CaptureSpan()
  public static async getUserGlobalAccessPermissionFromCache(
    userId: ObjectID,
  ): Promise<UserGlobalAccessPermission | null> {
    const l1Key: string = this.buildL1GlobalKey(userId);
    const l1Hit:
      | CachedSerializedPermission<UserGlobalAccessPermission>
      | undefined = this.globalPermissionL1Cache.get(l1Key);

    if (l1Hit) {
      return l1Hit.permission;
    }

    const json: JSONObject | null = await GlobalCache.getJSONObject(
      PermissionNamespace.GlobalPermission,
      userId.toString(),
    );

    if (!json) {
      return null;
    }

    const accessPermission: UserGlobalAccessPermission =
      json as UserGlobalAccessPermission;

    accessPermission._type = "UserGlobalAccessPermission";

    this.globalPermissionL1Cache.set(
      l1Key,
      this.buildSerializedPermission(accessPermission),
      L1_PERMISSION_CACHE_TTL_MS,
    );

    return accessPermission;
  }

  @CaptureSpan()
  public static getDefaultUserTenantAccessPermission(
    projectId: ObjectID,
  ): UserTenantAccessPermission {
    const userPermissions: Array<UserPermission> = [];

    userPermissions.push({
      permission: Permission.CurrentUser,
      labelIds: [],
      isBlockPermission: false,
      _type: "UserPermission",
    });

    userPermissions.push({
      permission: Permission.UnAuthorizedSsoUser,
      labelIds: [],
      isBlockPermission: false,
      _type: "UserPermission",
    });

    const permission: UserTenantAccessPermission = {
      projectId,
      permissions: userPermissions,
      isBlockPermission: false,
      _type: "UserTenantAccessPermission",
    };

    return permission;
  }

  /*
   * THE SET OF A PROJECT WHOSE SSO REQUIREMENT THE SESSION HAS NOT MET, IN A
   * REQUEST ACROSS PROJECTS (#11653).
   *
   * A request in that one project is refused (SsoAuthorizationException).
   * Across projects, the project stays in the person's project list, so the
   * Dashboard and the mobile app can send them to sign in with SSO, and
   * answers nothing else. The set holds the SSO marker alone - not what
   * every signed-in user holds (Logged in User), not Project User - and is
   * weighed alone: none of the caller's global permissions (Public, User,
   * Logged in User) is added for this project
   * (DatabaseCommonInteractionPropsUtil.getUserPermissions). So the project
   * answers exactly what the lists that name Permission.UnAuthorizedSsoUser
   * read - its id, name and slug and its sign-in rules, and nothing a new
   * column or table adds (UnAuthorizedSsoUserReadsGuard) - and every other
   * read across projects leaves it out.
   */
  public static getSsoSignInAwaitedTenantAccessPermission(
    projectId: ObjectID,
  ): UserTenantAccessPermission {
    return {
      projectId,
      permissions: [
        {
          permission: Permission.UnAuthorizedSsoUser,
          labelIds: [],
          isBlockPermission: false,
          _type: "UserPermission",
        },
      ],
      isBlockPermission: false,
      isSsoSignInAwaited: true,
      _type: "UserTenantAccessPermission",
    };
  }

  // Whether a set is the one a project whose SSO requirement is unmet gets (see above).
  public static isSsoSignInAwaited(
    permission: UserTenantAccessPermission | null | undefined,
  ): boolean {
    return permission?.isSsoSignInAwaited === true;
  }
}
