import { AppVersion } from "../../EnvironmentConfig";
import logger from "../../Utils/Logger";
import {
  InstanceChangeQueryable,
  writeInstanceChangeEvent,
} from "../../Utils/InstanceHealth/InstanceChangeEventWrites";
import OneUptimeDate from "../../../Types/Date";
import {
  getInstanceChangeNames,
  getInstanceChangeSummary,
  InstanceChangeKind,
} from "../../../Types/InstallationHealth/InstanceChanges";

/*
 * THE SCHEMA MIGRATIONS THAT RAN, AS A CHANGE TO THIS SERVER (#12800).
 *
 * Once a process has applied pending migrations (PostgresDatabase), they
 * are recorded for OneUptime Health's History - written through the
 * connection that is open, as no service can be used before the database
 * is handed out. Never throws: the migrations ran, whatever happens to
 * their record.
 */
export async function recordSchemaMigrationsRan(data: {
  queryable: InstanceChangeQueryable;
  migrations: ReadonlyArray<string>;
  now?: Date | undefined;
}): Promise<void> {
  try {
    // None ran: nothing changed.
    if (!Array.isArray(data.migrations) || data.migrations.length === 0) {
      return;
    }

    const migrations: Array<string> = getInstanceChangeNames(data.migrations);

    await writeInstanceChangeEvent(data.queryable, {
      kind: InstanceChangeKind.MigrationsRan,
      occurredAt: data.now ?? OneUptimeDate.getCurrentDate(),
      appVersion: AppVersion,
      actorUserId: null,
      summary: getInstanceChangeSummary({
        kind: InstanceChangeKind.MigrationsRan,
        migrations: migrations,
        migrationCount: data.migrations.length,
      }),
      metadata: {
        migrations: migrations,
        migrationCount: data.migrations.length,
      },
      dedupeKey: null,
    });
  } catch (error) {
    logger.warn(
      `OneUptime Health could not record the schema migrations that ran: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );
  }
}
