import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12720) after
 * CloudApp.lastSeenAt lost its own index.
 *
 * The ingest marks an App Platforms app as sending once per kind of
 * telemetry in each five-minute fence window (CloudAppService.recordApp):
 * up to three writes of its row a window, each moving lastSeenAt. With
 * lastSeenAt indexed, none of them could be HOT: each wrote an entry into
 * every one of the table's five indexes and left a dead one in each for
 * vacuum, to say "still sending".
 *
 * What reads it reads an environment's or a project's apps by an index of
 * theirs, and checks lastSeenAt on the row: the age-out of an environment's
 * apps that stopped sending (deleteUnseenForResource) by ("cloudResourceId"),
 * the App Platforms summary's count of the apps heard from in its live
 * window and the apps table's Last Seen filter by ("projectId",
 * "cloudResourceId", "appKey").
 *
 * Measured with the service's own code (CloudAppLastSeenWritesPostgres):
 * 120 apps sending traces, logs and metrics, each kind every five minutes
 * for an hour, no vacuum. With lastSeenAt indexed, 0 of the 4,320 writes
 * were HOT; without, all 4,320 were, 360 of 360 in every window - at the
 * default fillfactor, as each write is a statement of its own, so the page
 * is pruned between them. Past 20,000 apps of 400 other projects, the
 * age-out read the lastSeenAt index across every project's apps and now
 * reads the environment's own; the summary's count read the project's
 * index either way, and the Last Seen filter now reads it alone where it
 * read it with lastSeenAt's.
 *
 * Online, outside a transaction: the ingest writes the table all the time.
 * Safe to run again after a stop part way.
 */
export class DropCloudAppLastSeenIndex1809189440000
  implements MigrationInterface
{
  public name: string = "DropCloudAppLastSeenIndex1809189440000";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3559fd131c468d3c10e62f6c30"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so the build
   * is a plain one.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_3559fd131c468d3c10e62f6c30" ON "CloudApp" ("lastSeenAt") `,
    );
  }
}
