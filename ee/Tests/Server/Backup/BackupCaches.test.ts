import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  CACHES_NOT_CLEARED_MESSAGE,
  clearCachesAfterRestore,
  isRestoreClearedCacheKey,
  RESTORE_CLEARED_CACHE_PREFIXES,
} from "../../../Server/Backup/BackupCaches";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import UserPermissionUtil, {
  PERMISSION_SET_TTL_SECONDS,
} from "Common/Server/Utils/UserPermission/UserPermission";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";

/*
 * After a restore, the permissions OneUptime keeps in Valkey for every
 * signed-in user were built from the data before it: each user's global
 * set (the projects they belong to) and their set in each project. They
 * go, and are rebuilt from the restored data on the next request. Nothing
 * else in Valkey goes - the job queues, sessions and locks stay, and so do
 * the other keys that start with "user-".
 */

class FakeValkey {
  public keys: Set<string>;
  public scans: number = 0;
  /*
   * What a scan walks: the keys as they were when it started. SCAN hands
   * out every key there for the whole scan, whatever is deleted between its
   * pages - its cursor is a position in the hash table, not in what is left.
   */
  private walks: Map<string, Array<string>> = new Map<string, Array<string>>();

  public constructor(keys: Array<string>) {
    this.keys = new Set<string>(keys);
  }

  // SET key value EX seconds: how GlobalCache writes a permission set.
  public async set(key: string): Promise<"OK"> {
    this.keys.add(key);
    return "OK";
  }

  // SCAN cursor MATCH pattern COUNT n: two keys a page.
  public async scan(
    cursor: string,
    _match: string,
    pattern: string,
    _count: string,
    _size: number,
  ): Promise<[string, Array<string>]> {
    this.scans++;

    const prefix: string = pattern.endsWith("*")
      ? pattern.slice(0, -1)
      : pattern;

    if (cursor === "0") {
      this.walks.set(
        pattern,
        Array.from(this.keys)
          .filter((key: string): boolean => {
            return key.startsWith(prefix);
          })
          .sort(),
      );
    }

    const walk: Array<string> = this.walks.get(pattern) || [];
    const start: number = Number(cursor);
    const page: Array<string> = walk.slice(start, start + 2);
    const next: number = start + 2;

    return [next >= walk.length ? "0" : String(next), page];
  }

  public async unlink(...keys: Array<string>): Promise<number> {
    let removed: number = 0;

    for (const key of keys) {
      if (this.keys.delete(key)) {
        removed++;
      }
    }

    return removed;
  }
}

const USER_1: string = "8f14e45f-ceea-467a-9575-0d2b6f5c1e01";
const USER_2: string = "c9f0f895-fb98-4b91-8f5c-2a3d4e5f6a02";
const USER_3: string = "45c48cce-2e2d-4fbd-9a1b-7c8d9e0f1a03";
const PROJECT_1: string = "d3d94468-02a4-4b8a-9c1d-3e4f5a6b7c04";

describe("clearCachesAfterRestore", () => {
  beforeEach(() => {
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("clears the cached global and project permissions, every page of them, and nothing else", async () => {
    const valkey: FakeValkey = new FakeValkey([
      `user-${USER_1}`,
      `user-${USER_2}`,
      `user-${USER_3}`,
      `project-permissions-${USER_1}:${PROJECT_1}`,
      `project-permissions-${USER_2}:${PROJECT_1}`,
      `user-last-active-${USER_1}`,
      "user-override-times-limit",
      "user-",
      "bull:Workers:id",
      "session-abc",
      "semaphore-backups-runner",
    ]);

    expect(await clearCachesAfterRestore(valkey as unknown as ClientType)).toBe(
      5,
    );
    expect(Array.from(valkey.keys).sort()).toEqual([
      "bull:Workers:id",
      "semaphore-backups-runner",
      "session-abc",
      "user-",
      `user-last-active-${USER_1}`,
      "user-override-times-limit",
    ]);
  });

  test("names exactly the permission caches: of the keys that start with user-, only a user's id after it", () => {
    expect([...RESTORE_CLEARED_CACHE_PREFIXES].sort()).toEqual([
      "project-permissions-",
      "user-",
    ]);

    expect(isRestoreClearedCacheKey(`user-${USER_1}`)).toBe(true);
    expect(isRestoreClearedCacheKey(`user-${USER_1.toUpperCase()}`)).toBe(true);
    expect(
      isRestoreClearedCacheKey(`project-permissions-${USER_1}:${PROJECT_1}`),
    ).toBe(true);

    expect(isRestoreClearedCacheKey(`user-last-active-${USER_1}`)).toBe(false);
    expect(isRestoreClearedCacheKey(`user-${USER_1}-extra`)).toBe(false);
    expect(isRestoreClearedCacheKey("user-")).toBe(false);
    expect(isRestoreClearedCacheKey(`session-${USER_1}`)).toBe(false);
  });

  test("a user's global set and project set, as UserPermissionUtil caches them, are both gone after a restore", async () => {
    const valkey: FakeValkey = new FakeValkey(["bull:Workers:id"]);

    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey as unknown as ClientType);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const userId: ObjectID = new ObjectID(USER_1);
    const projectId: ObjectID = new ObjectID(PROJECT_1);

    await UserPermissionUtil.cacheUserGlobalAccessPermission(userId, {
      projectIds: [projectId],
      globalPermissions: [Permission.CurrentUser],
      _type: "UserGlobalAccessPermission",
    });
    await UserPermissionUtil.cacheUserTenantAccessPermission(
      userId,
      projectId,
      {
        projectId: projectId,
        permissions: [],
        _type: "UserTenantAccessPermission",
      },
    );

    // Both sets were written to Valkey, beside the queue's key.
    expect(valkey.keys.size).toBe(3);

    expect(await clearCachesAfterRestore()).toBe(2);
    expect(Array.from(valkey.keys)).toEqual(["bull:Workers:id"]);
  });

  test("with Valkey not connected, clears nothing, answers null rather than none cleared, and says what clears them", async () => {
    const warned: jest.SpiedFunction<typeof logger.warn> = jest.spyOn(
      logger,
      "warn",
    );

    expect(await clearCachesAfterRestore(null)).toBeNull();
    expect(String(warned.mock.calls[0]![0])).toBe(
      `Backups: ${CACHES_NOT_CLEARED_MESSAGE}`,
    );
  });

  /*
   * What clears them however Valkey runs: their expiry, or deleting them. A
   * restart is not it: with VALKEY_APPEND_ONLY=yes (compose's valkey,
   * restarted, or recreated on its volume, as docker compose up recreates
   * it), both sets came back with their expiry running, and only with no
   * did a restart empty them.
   */
  test("what it says clears them: their expiry within a day, or deleting the keys it deletes, not a restart", () => {
    const hoursASetIsKept: number =
      (PERMISSION_SET_TTL_SECONDS * 1.25) / 60 / 60;

    expect(hoursASetIsKept).toBeLessThan(24);
    expect(CACHES_NOT_CLEARED_MESSAGE).toContain(
      "They expire on their own within a day.",
    );

    // The keys it names are the ones a connected restore deletes.
    expect(CACHES_NOT_CLEARED_MESSAGE).toContain(
      `each key that starts with ${RESTORE_CLEARED_CACHE_PREFIXES[1]}, and each ${RESTORE_CLEARED_CACHE_PREFIXES[0]}<user id> key`,
    );
    expect(
      isRestoreClearedCacheKey(`${RESTORE_CLEARED_CACHE_PREFIXES[0]}${USER_1}`),
    ).toBe(true);

    expect(CACHES_NOT_CLEARED_MESSAGE).not.toContain("restart OneUptime");
    expect(CACHES_NOT_CLEARED_MESSAGE).toContain(
      "Restarting Valkey clears them only when it keeps nothing on disk: with VALKEY_APPEND_ONLY=yes",
    );
  });
});
