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

/*
 * What the restore says, in its log and in its step's note, when Valkey is
 * not connected and the sets stay: what clears them however Valkey runs. A
 * restart is no such thing. Valkey that keeps its data on disk (an
 * append-only file: VALKEY_APPEND_ONLY=yes, the chart's
 * valkey.master.persistence.enabled) loads them again, with the rest of
 * their day to run, and restarting OneUptime's own servers leaves Valkey as
 * it was.
 */
export const CACHES_NOT_CLEARED_MESSAGE: string =
  "Valkey was not connected, so the cached permissions were not cleared. They expire on their own within a day. To clear them sooner, delete them from Valkey: each key that starts with project-permissions-, and each user-<user id> key. Restarting Valkey clears them only when it keeps nothing on disk: with VALKEY_APPEND_ONLY=yes, or the chart's valkey.master.persistence.enabled, it loads them again.";

/*
 * Deletes the cached permissions; answers how many keys went, or null when
 * Valkey is not connected and none could go.
 */
export async function clearCachesAfterRestore(
  client: ClientType | null = Redis.getClient(),
): Promise<number | null> {
  if (!client) {
    logger.warn(`Backups: ${CACHES_NOT_CLEARED_MESSAGE}`);
    return null;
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
