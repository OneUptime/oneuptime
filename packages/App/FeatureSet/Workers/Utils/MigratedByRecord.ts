import { AppVersion } from "Common/Server/EnvironmentConfig";
import SchemaMigrationList from "Common/Server/Infrastructure/Postgres/SchemaMigrationList";
import DataMigrationService from "Common/Server/Services/DataMigrationService";
import {
  isRecordedVersion,
  migratedByRecordName,
  newestSchemaMigrationTimestamp,
} from "Common/Server/Utils/InstanceHealth/MigrationsAhead";
import logger from "Common/Server/Utils/Logger";
import DataMigration from "Common/Models/DatabaseModels/DataMigration";
import OneUptimeDate from "Common/Types/Date";

/*
 * WHICH VERSION RAN THE MIGRATIONS HERE, AND SINCE WHEN (#12775).
 *
 * Neither migrations table says when another version ran, so the first
 * time a version runs the migrations it records which version it is and
 * the newest schema migration it ships: a row of DataMigrations named
 * MigratedBy:<timestamp>:<version>, as the done markers of jobs are, its
 * executedAt the time. After a rollback, the older version finds the
 * records of the versions whose schema is ahead of its own, and the Health
 * page names the newest of them and since when it ran
 * (InstanceHealth/MigrationsAhead).
 *
 * One row per version, once: the runner read what ran already
 * (executedNames), so a boot that finds its record writes nothing and
 * asks nothing more. A build that does not know its version (APP_VERSION
 * unset) records nothing, and nothing here ever stops the migrations: a
 * record that cannot be written is said at debug level and left.
 */
export async function recordMigratedBy(data: {
  // What ran already, as the runner read it; null when it could not read it.
  executedNames: Set<string> | null;
  version?: string | undefined;
}): Promise<void> {
  const version: string =
    data.version === undefined ? AppVersion : data.version;

  if (!data.executedNames || !isRecordedVersion(version)) {
    return;
  }

  try {
    const name: string | null = migratedByRecordName({
      schemaTimestamp: newestSchemaMigrationTimestamp(
        await SchemaMigrationList.getNames(),
      ),
      version: version,
    });

    if (!name || data.executedNames.has(name)) {
      return;
    }

    const record: DataMigration = new DataMigration();
    record.name = name;
    record.executed = true;
    record.executedAt = OneUptimeDate.getCurrentDate();

    await DataMigrationService.create({
      data: record,
      props: {
        isRoot: true,
      },
    });
  } catch (err) {
    logger.debug(
      "Could not record which version ran the migrations; after a rollback the Health page then says how many migrations are ahead, not which version applied them.",
      { service: "workers" },
    );
    logger.debug(err, { service: "workers" });
  }
}
