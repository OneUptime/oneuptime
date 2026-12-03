import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import PermissionNamespace from "Common/Server/Types/Permission/PermissionNamespace";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";

/*
 * What a restore must not leave behind in Valkey: the permissions OneUptime
 * keeps for every signed-in user, for up to a day, built from the data
 * before the restore. That is each user's global set, which holds the
 * projects they belong to (user-<userId>), and their set in each project
 * (project-permissions-...). Left there, someone added to a project or a
 * team after the backup would keep the project in their list and the
 * access the restored data no longer gives them, and someone the restore
 * puts back would not see the project and stay locked out of it. They are
 * rebuilt from the restored data on the next request.
 *
 * Only those keys go: the job queues, sessions and locks in Valkey stay,
 * and so do the other keys that start with "user-" (user-last-active-...).
 */

const GLOBAL_PERMISSION_PREFIX: string = `${PermissionNamespace.GlobalPermission}-`;
const PROJECT_PERMISSION_PREFIX: string = `${PermissionNamespace.ProjectPermission}-`;

export const RESTORE_CLEARED_CACHE_PREFIXES: ReadonlyArray<string> = [
  GLOBAL_PERMISSION_PREFIX,
  PROJECT_PERMISSION_PREFIX,
];

// Whether a key in Valkey is one of the permission sets a restore clears.
export function isRestoreClearedCacheKey(key: string): boolean {
  if (key.startsWith(GLOBAL_PERMISSION_PREFIX)) {
    // A global set is user-<userId>, with nothing after the id.
    return ObjectID.isValidUUID(key.slice(GLOBAL_PERMISSION_PREFIX.length));
  }

  return key.startsWith(PROJECT_PERMISSION_PREFIX);
}

const SCAN_BATCH_SIZE: number = 500;

// Deletes the cached permissions; answers how many keys went.
export async function clearCachesAfterRestore(
  client: ClientType | null = Redis.getClient(),
): Promise<number> {
  if (!client) {
    logger.warn(
      "Backups: Valkey is not connected, so cached permissions were not cleared after the restore. They expire on their own within a day; restart OneUptime to clear them now.",
    );
    return 0;
  }

  let deleted: number = 0;

  for (const prefix of RESTORE_CLEARED_CACHE_PREFIXES) {
    let cursor: string = "0";

    do {
      const [next, keys]: [string, Array<string>] = await client.scan(
        cursor,
        "MATCH",
        `${prefix}*`,
        "COUNT",
        SCAN_BATCH_SIZE,
      );
      cursor = next;

      const cleared: Array<string> = keys.filter((key: string): boolean => {
        return isRestoreClearedCacheKey(key);
      });

      if (cleared.length > 0) {
        deleted += await client.unlink(...cleared);
      }
    } while (cursor !== "0");
  }

  return deleted;
}
