import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12667) after
 * IncidentEpisodePublicNote gained, at the class, the index of the rows
 * still to tell of that every other note has (#12215):
 * ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS
 * NULL.
 *
 * The job that tells an episode's owners of a public note posted on it
 * comes in the same release (Workers IncidentEpisodeOwners
 * SendNotePostedNotification). It reads the published notes not told of
 * yet, oldest first, a page at a time (OwnerNotificationBacklog
 * .forEachToNotify), and the dispatcher looks for one of them each minute
 * (OwnerNotificationDispatch, #12153). #12215 dropped the flag's full index
 * and built none in its place, as no job read it then.
 *
 * Built after MarkIncidentEpisodePublicNotesAsTold marked the published
 * notes told, so it holds the notes still to tell of alone - those waiting
 * for approval, and the ones posted since - a few pages however many notes
 * were posted before.
 *
 * Online (Docs/migrations/README.md): CREATE INDEX CONCURRENTLY, outside a
 * transaction, blocking no read or write of the table. Safe to run again
 * after a stop part way. The name and definition are the generated ones, so
 * the drift check still matches.
 */

export class IndexIncidentEpisodePublicNotesStillToTell1809189250000
  implements MigrationInterface
{
  public name: string =
    "IndexIncidentEpisodePublicNotesStillToTell1809189250000";

  // CREATE and DROP INDEX CONCURRENTLY run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_33cade2e7aad302ea3b0174c25" ON "IncidentEpisodePublicNote" ("createdAt", "_id") WHERE "isOwnerNotified" = false AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_33cade2e7aad302ea3b0174c25"`,
    );
  }
}
